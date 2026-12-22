//! Small time formatting helpers (local time via Win32).

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(windows)]
pub fn local_timestamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

#[cfg(not(windows))]
pub fn local_timestamp() -> String {
    format!("{}", now_epoch_secs())
}

#[cfg(windows)]
pub fn local_hms() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

#[cfg(not(windows))]
pub fn local_hms() -> String {
    format!("{}", now_epoch_secs())
}

/// Turn a bytes value into a human-readable GiB number.
pub fn gib(bytes: f64) -> f64 {
    bytes / 1024.0 / 1024.0 / 1024.0
}

pub fn short_path(p: &str, max_chars: usize) -> String {
    let count = p.chars().count();
    if count <= max_chars { return p.to_string(); }
    let head = max_chars.saturating_mul(1) / 3;
    let tail = max_chars.saturating_sub(head + 1);
    let prefix: String = p.chars().take(head).collect();
    let suffix: String = p.chars().skip(count - tail).collect();
    format!("{prefix}…{suffix}")
}
