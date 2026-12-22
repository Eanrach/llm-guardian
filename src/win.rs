//! Windows-specific probes: process snapshot, foreground fullscreen window,
//! single-instance mutex. All FFI lives here so the rest of the core stays
//! testable.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ProcEntry {
    pub pid: u32,
    pub name: String,
    pub path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ForegroundInfo {
    pub pid: u32,
    pub title: String,
    pub covers_monitor: bool,
    pub coverage_pct: f32,
    pub has_caption: bool,
    pub d3d_fullscreen: bool,
    pub window_rect: [i32; 4],
    pub monitor_rect: [i32; 4],
}

/// Pure geometry helper: how much of the monitor rectangle the window covers.
pub fn coverage_pct(window: [i32; 4], monitor: [i32; 4]) -> f32 {
    let (wl, wt, wr, wb) = (window[0], window[1], window[2], window[3]);
    let (ml, mt, mr, mb) = (monitor[0], monitor[1], monitor[2], monitor[3]);
    let mon_area = ((mr - ml).max(0) as f64) * ((mb - mt).max(0) as f64);
    if mon_area <= 0.0 { return 0.0; }
    let il = wl.max(ml);
    let it = wt.max(mt);
    let ir = wr.min(mr);
    let ib = wb.min(mb);
    let iw = (ir - il).max(0) as f64;
    let ih = (ib - it).max(0) as f64;
    ((iw * ih) / mon_area * 100.0) as f32
}

#[cfg(windows)]
mod imp {
    use super::{ForegroundInfo, ProcEntry};
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE, HWND, RECT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible, GWL_STYLE, WS_CAPTION,
    };

    pub fn list_processes() -> Vec<ProcEntry> {
        let mut out = Vec::new();
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return out;
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
            let my_pid = GetCurrentProcessId();
            while more {
                let pid = entry.th32ProcessID;
                if pid != 0 && pid != my_pid && pid != 4 {
                    let end = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    let path = process_path(pid);
                    out.push(ProcEntry { pid, name, path });
                }
                more = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
        out
    }

    unsafe fn process_path(pid: u32) -> Option<String> {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let res = unsafe {
            QueryFullProcessImageNameW(handle, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len)
        };
        let _ = unsafe { CloseHandle(handle) };
        if res.is_ok() && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }

    pub fn foreground_info() -> Option<ForegroundInfo> {
        unsafe {
            let hwnd: HWND = GetForegroundWindow();
            if hwnd.0.is_null() { return None; }
            if !IsWindowVisible(hwnd).as_bool() { return None; }
            let mut pid: u32 = 0;
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32));
            if pid == 0 { return None; }

            let mut win = RECT::default();
            if GetWindowRect(hwnd, &mut win).is_err() { return None; }
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(mon, &mut mi).as_bool() { return None; }
            let mr = mi.rcMonitor;
            let window_rect = [win.left, win.top, win.right, win.bottom];
            let monitor_rect = [mr.left, mr.top, mr.right, mr.bottom];
            let cov = super::coverage_pct(window_rect, monitor_rect);
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let has_caption = (style & WS_CAPTION.0) == WS_CAPTION.0;

            let mut title = String::new();
            let len = GetWindowTextLengthW(hwnd);
            if len > 0 {
                let mut buf = vec![0u16; len as usize + 1];
                let n = GetWindowTextW(hwnd, &mut buf);
                if n > 0 { title = String::from_utf16_lossy(&buf[..n as usize]); }
            }
            let d3d_fullscreen = SHQueryUserNotificationState()
                .map(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN)
                .unwrap_or(false);

            Some(ForegroundInfo {
                pid,
                title,
                covers_monitor: cov >= 98.0,
                coverage_pct: cov,
                has_caption,
                d3d_fullscreen,
                window_rect,
                monitor_rect,
            })
        }
    }

    /// Returns true when this process became the sole owner of the named mutex.
    /// The handle is intentionally kept alive for the process lifetime.
    pub fn acquire_single_instance(name: &str) -> bool {
        use windows::core::PCWSTR;
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = windows::Win32::Foundation::SetLastError(ERROR_SUCCESS);
            let res: windows::core::Result<HANDLE> = CreateMutexW(None, true, PCWSTR(wide.as_ptr()));
            match res {
                Ok(_handle) => windows::Win32::Foundation::GetLastError() != ERROR_ALREADY_EXISTS,
                Err(_) => true,
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{acquire_single_instance, foreground_info, list_processes};

#[cfg(not(windows))]
pub fn list_processes() -> Vec<ProcEntry> { Vec::new() }
#[cfg(not(windows))]
pub fn foreground_info() -> Option<ForegroundInfo> { None }
#[cfg(not(windows))]
pub fn acquire_single_instance(_name: &str) -> bool { true }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_full_monitor() {
        assert!((coverage_pct([0, 0, 2560, 1440], [0, 0, 2560, 1440]) - 100.0).abs() < 0.01);
    }

    #[test]
    fn coverage_excludes_taskbar() {
        let cov = coverage_pct([0, 0, 2560, 1392], [0, 0, 2560, 1440]);
        assert!(cov > 96.0 && cov < 97.0);
    }
}
