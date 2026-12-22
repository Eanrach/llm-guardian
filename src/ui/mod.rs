//! Rust tray front-end (egui/eframe) with a default dark theme.
//!
//! Windows behaviour:
//!   LLMGuardian.exe --tray       silent at logon, window parked off-screen
//!   LLMGuardian.exe --open       open the control panel
//!   LLMGuardian.exe --first-run  onboarding wizard (also automatic until done)

pub mod theme;

use crate::autostart;
use crate::config::{
    app_home, apply_detection_preset, load_config, load_ui_state, save_config, save_ui_state, Config, UiState,
};
use crate::deploy;
use crate::scanner::{self, ScanResult};
use crate::status::StatusSnapshot;
use crate::tools;
use crate::logger;
use crate::models;
use eframe::egui::{self, Align, Color32, Layout, RichText, ScrollArea, Ui};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

static SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
static EGUI_CTX: OnceLock<egui::Context> = OnceLock::new();
const UI_CONTROL_PORT: u16 = 11441;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StartMode { Tray, Open, FirstRun }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page { Overview, Detection, Backend, Install, Logs }

#[derive(Default, Clone)]
struct PollState {
    status: Option<Arc<StatusSnapshot>>,
    error: Option<String>,
    updated: Option<Instant>,
}

#[derive(Default)]
struct ScanUi {
    busy: bool,
    result: Option<ScanResult>,
    selected: Vec<bool>,
}

struct WizardState {
    step: usize,
    install_ollama: bool,
    finished: bool,
}

enum WorkerMsg {
    Log(String),
    JobDone { kind: &'static str, ok: bool, message: String },
    ScanDone(Result<ScanResult, String>),
    ActionDone { ok: bool, message: String },
}

struct TrayState {
    _icon: tray_icon::TrayIcon,
    id_open: tray_icon::menu::MenuId,
    id_game_on: tray_icon::menu::MenuId,
    id_game_auto: tray_icon::menu::MenuId,
    id_unload: tray_icon::menu::MenuId,
    id_quit: tray_icon::menu::MenuId,
    /// HICON used for our own Shell_NotifyIconW registration (kept alive for
    /// the whole process lifetime; the shell reads it asynchronously).
    hicon: usize,
    registered: bool,
    last_icon_check: Instant,
    attempts: u32,
}

pub struct App {
    home: PathBuf,
    exe_dir: PathBuf,
    cfg: Config,
    ui_state: UiState,
    page: Page,
    wizard: Option<WizardState>,
    dark: bool,
    main_visible: bool,
    restore_pos: Option<egui::Pos2>,
    quit_requested: bool,
    tray: Option<TrayState>,
    tx: Sender<WorkerMsg>,
    rx: Receiver<WorkerMsg>,
    poll: Arc<Mutex<PollState>>,
    scan: ScanUi,
    job_running: Option<&'static str>,
    job_log: Vec<String>,
    extra_names_text: String,
    toast: Option<(String, Instant, bool)>,
    autostart_installed: bool,
    log_text: String,
    log_last_read: Option<Instant>,
    first_frame: bool,
    hw: models::DeviceProfile,
    plans: Vec<models::Plan>,
    plan_idx: usize,
    extra_models: Vec<String>,
}

// ---------------------------------------------------------------------------
// single instance / show signal
// ---------------------------------------------------------------------------

fn control_addr() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], UI_CONTROL_PORT))
}

fn signal_existing() -> bool {
    for _ in 0..12 {
        if let Ok(mut s) = TcpStream::connect_timeout(&control_addr(), Duration::from_millis(120)) {
            let _ = s.write_all(b"show\n");
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn ensure_ui_instance() -> bool {
    if signal_existing() { return false; }
    match TcpListener::bind(control_addr()) {
        Ok(listener) => {
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() { handle_control(stream); }
            });
            true
        }
        Err(_) => {
            if let Ok(mut s) = TcpStream::connect_timeout(&control_addr(), Duration::from_millis(200)) {
                let _ = s.write_all(b"show\n");
            }
            false
        }
    }
}

fn handle_control(mut s: TcpStream) {
    let mut buf = [0u8; 64];
    if let Ok(n) = s.read(&mut buf) {
        let cmd = String::from_utf8_lossy(&buf[..n]);
        if cmd.contains("quit") {
            QUIT_REQUESTED.store(true, Ordering::SeqCst);
            if let Some(ctx) = EGUI_CTX.get() { ctx.request_repaint(); }
        } else if cmd.contains("show") {
            SHOW_REQUESTED.store(true, Ordering::SeqCst);
            if let Some(ctx) = EGUI_CTX.get() { ctx.request_repaint(); }
        }
    }
}

// ---------------------------------------------------------------------------
// icons & tray
// ---------------------------------------------------------------------------

fn in_poly(x: f32, y: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi) { inside = !inside; }
        j = i;
    }
    inside
}

/// Generate a crisp RGBA shield icon with teal→indigo gradient (no assets).
fn icon_rgba(size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let c = (size as f32 - 1.0) / 2.0;
    let shield = [(0.0f32, -0.58f32), (0.48, -0.34), (0.48, 0.08), (0.0, 0.62), (-0.48, 0.08), (-0.48, -0.34)];
    let tick = [(-0.20f32, 0.0f32), (-0.04, 0.17), (0.26, -0.18)];
    for y in 0..size {
        for x in 0..size {
            let nx = (x as f32 - c) / c;
            let ny = (y as f32 - c) / c;
            let r = (nx.abs().powf(6.0) + ny.abs().powf(6.0)).powf(1.0 / 6.0);
            let idx = ((y * size + x) * 4) as usize;
            if r > 0.93 { continue; }
            let t = ((nx + ny + 2.0) / 4.0).clamp(0.0, 1.0);
            let lerp = |a: f32, b: f32| (a + (b - a) * t) as u8;
            let mut rgb = [lerp(45.0, 99.0), lerp(212.0, 102.0), lerp(191.0, 241.0)];
            if in_poly(nx, ny, &shield) {
                // A check mark inside the shield.
                let (x1, y1) = tick[0];
                let (x2, y2) = tick[1];
                let (x3, y3) = tick[2];
                let d1 = ((nx - x1).powi(2) + (ny - y1).powi(2)).sqrt();
                let d2 = ((nx - x2).powi(2) + (ny - y2).powi(2)).sqrt();
                let d3 = ((nx - x3).powi(2) + (ny - y3).powi(2)).sqrt();
                // Dark check mark on a light shield reads clearly at 16–32 px
                // (white-on-light was nearly invisible in the taskbar).
                let on = (d1 + d2 < 0.25) || (d2 + d3 < 0.19);
                if on { rgb = [15, 23, 42]; } else { rgb = [236, 242, 250]; }
            }
            out[idx..idx + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    out
}

const TRAY_TOOLTIP: &str = "LLM Guardian · 本地 LLM 守护";

#[cfg(windows)]
fn apply_main_window_icon() {
    // The executables embed `resources/llmguardian.ico` (build.rs). Explicitly
    // push that icon into the main window as ICON_BIG/ICON_SMALL too, so the
    // taskbar, Alt+Tab and window switcher never fall back to the Windows
    // default application icon regardless of eframe/winit ordering.
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HINSTANCE, LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetSystemMetrics, LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL,
        IMAGE_ICON, LR_DEFAULTCOLOR, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
    };
    use windows::core::w;
    unsafe {
        let Ok(hwnd) = FindWindowW(w!("Window Class"), w!("LLM Guardian")) else { return; };
        if hwnd.0.is_null() { return; }
        let Ok(hinst) = GetModuleHandleW(None) else { return; };
        let hinst = HINSTANCE(hinst.0);
        // Resource id 1 is the first (and only) icon group in resources/app.rc.
        let big = LoadImageW(Some(hinst), PCWSTR(1 as _), IMAGE_ICON,
            GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON), LR_DEFAULTCOLOR);
        let small = LoadImageW(Some(hinst), PCWSTR(1 as _), IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR);
        if let Ok(h) = big {
            SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(h.0 as isize)));
        }
        if let Ok(h) = small {
            SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(h.0 as isize)));
        }
    }
}

/// Build an HICON from the same generated shield RGBA used by the window icon.
/// `tray-icon` 0.26.1 builds a valid hidden message window here but its
/// initial `Shell_NotifyIconW(NIM_ADD)` can silently fail during eframe start
/// (the crate ignores the return value and only retries on TaskbarCreated).
/// We therefore (re)register the icon ourselves on its window and keep doing
/// so until it succeeds and whenever it disappears.
fn native_tray_hicon() -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::Win32::UI::WindowsAndMessaging::{CreateIcon, LoadIconW, IDI_APPLICATION};
    let size = 32u32;
    let rgba = icon_rgba(size);
    let count = (size * size) as usize;
    let mut bgra = vec![0u8; count * 4];
    let mut and_mask = vec![0u8; count];
    for i in 0..count {
        let r = rgba[i * 4];
        let g = rgba[i * 4 + 1];
        let b = rgba[i * 4 + 2];
        let a = rgba[i * 4 + 3];
        bgra[i * 4] = b;
        bgra[i * 4 + 1] = g;
        bgra[i * 4 + 2] = r;
        bgra[i * 4 + 3] = a;
        and_mask[i] = a.wrapping_sub(255);
    }
    let made = unsafe {
        CreateIcon(None, size as i32, size as i32, 1, 32, and_mask.as_ptr(), bgra.as_ptr())
    };
    if let Ok(h) = made {
        return Some(h);
    }
    unsafe { LoadIconW(None, IDI_APPLICATION).ok() }
}

#[cfg(windows)]
fn current_process_tray_window() -> Option<usize> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowThreadProcessId};

    struct Search { pid: u32, found: Option<HWND> }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == ctx.pid {
            let mut buf = [0u16; 64];
            let n = GetClassNameW(hwnd, &mut buf);
            if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == "tray_icon_app" {
                ctx.found = Some(hwnd);
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut ctx = Search { pid: unsafe { GetCurrentProcessId() }, found: None };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut Search as isize));
    }
    ctx.found.map(|h| h.0 as usize)
}

#[cfg(windows)]
fn existing_tray_icon(hwnd: usize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
    let h = HWND(hwnd as *mut core::ffi::c_void);
    for uid in 1..=8u32 {
        let mut id: NOTIFYICONIDENTIFIER = unsafe { std::mem::zeroed() };
        id.cbSize = std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32;
        id.hWnd = h;
        id.uID = uid;
        if unsafe { Shell_NotifyIconGetRect(&id) }.is_ok() {
            return true;
        }
    }
    false
}

impl TrayState {
    /// Heartbeat: confirms our icon exists (NIM_MODIFY), re-adds it if missing
    /// (NIM_ADD). Fast retries while not yet registered, then every 3 seconds.
    fn ensure_native_icon(&mut self) -> bool {
        let interval = if self.registered { Duration::from_secs(3) } else { Duration::from_millis(600) };
        if self.last_icon_check.elapsed() < interval {
            return self.registered;
        }
        let was_registered = self.registered;
        self.last_icon_check = Instant::now();
        #[cfg(windows)]
        unsafe {
            use windows::Win32::UI::Shell::{
                Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NOTIFYICONDATAW,
            };
            use windows::Win32::UI::WindowsAndMessaging::HICON;
            let Some(hwnd) = current_process_tray_window() else { return false; };
            // The only reliable existence probe is Shell_NotifyIconGetRect
            // (NIM_MODIFY returned false even when tray-icon's icon existed,
            // which previously led to a second, duplicate icon). Any existing
            // icon on this hidden window already has tray-icon's tooltip,
            // menu and event wiring — reuse it and do not add another.
            if existing_tray_icon(hwnd) {
                if !was_registered {
                    logger::info("tray icon already registered by tray-icon; reusing it (no duplicate add)");
                }
                self.registered = true;
                return true;
            }
            if self.hicon == 0 {
                self.hicon = native_tray_hicon().map(|h| h.0 as usize).unwrap_or(0);
            }
            if self.hicon == 0 {
                return false;
            }
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
            nid.uID = 1; // first/only tray-icon instance in this process
            nid.hIcon = HICON(self.hicon as *mut core::ffi::c_void);
            // tray-icon's own wndproc expects this callback message (WM_USER+6002).
            nid.uCallbackMessage = 6002;
            for (i, unit) in TRAY_TOOLTIP.encode_utf16().take(127).enumerate() {
                nid.szTip[i] = unit;
            }
            // No icon exists (tray-icon's own registration failed, e.g. in a
            // Low-integrity process, or explorer restarted). Add our fallback
            // icon using the same hwnd + uID=1 and tray-icon's callback message.
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            let ok = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
            self.attempts = self.attempts.saturating_add(1);
            if self.attempts <= 3 {
                logger::info(format!(
                    "tray fallback register attempt={} hwnd={:#x} hicon={:#x} cbSize={} uid={} flags={:#x} msg={} tip0={:#x} add={} last_err={:?}",
                    self.attempts, hwnd, self.hicon, nid.cbSize, nid.uID, nid.uFlags.0, nid.uCallbackMessage, nid.szTip[0], ok, windows::Win32::Foundation::GetLastError()
                ));
            }
            if ok {
                if !was_registered && self.attempts > 1 {
                    logger::info("native tray icon registered (self-healing heartbeat)");
                }
                self.registered = true;
            } else if self.attempts <= 3 || self.attempts % 20 == 0 {
                logger::warn("tray icon registration still failing; will retry");
            }
            ok
        }
        #[cfg(not(windows))]
        { true }
    }
}

fn create_tray() -> Option<TrayState> {
    use tray_icon::menu::{Menu, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIconBuilder};
    let rgba = icon_rgba(32);
    let icon = Icon::from_rgba(rgba, 32, 32).ok()?;
    let menu = Menu::new();
    let id_open = MenuId::new("llmguardian.open");
    let id_game_on = MenuId::new("llmguardian.game_on");
    let id_game_auto = MenuId::new("llmguardian.game_auto");
    let id_unload = MenuId::new("llmguardian.unload");
    let id_quit = MenuId::new("llmguardian.quit");
    let item_open = MenuItem::with_id(id_open.clone(), "打开控制台", true, None);
    let item_game_on = MenuItem::with_id(id_game_on.clone(), "手动进入游戏模式（走 CPU 4B）", true, None);
    let item_game_auto = MenuItem::with_id(id_game_auto.clone(), "恢复自动检测", true, None);
    let item_unload = MenuItem::with_id(id_unload.clone(), "立即卸载已加载模型", true, None);
    let item_quit = MenuItem::with_id(id_quit.clone(), "退出托盘（守护继续运行）", true, None);
    menu.append(&item_open).ok()?;
    menu.append(&PredefinedMenuItem::separator()).ok()?;
    menu.append(&item_game_on).ok()?;
    menu.append(&item_game_auto).ok()?;
    menu.append(&item_unload).ok()?;
    menu.append(&PredefinedMenuItem::separator()).ok()?;
    menu.append(&item_quit).ok()?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        // Left click = open the control console (handled from TrayIconEvent);
        // right click = context menu. Default tray-icon behaviour shows the
        // menu on both buttons, which made "left click" look unresponsive.
        .with_menu_on_left_click(false)
        .with_tooltip("LLM Guardian · 本地 LLM 守护")
        .with_icon(icon)
        .build().ok()?;
    let mut state = TrayState {
        _icon: tray, id_open, id_game_on, id_game_auto, id_unload, id_quit,
        hicon: 0, registered: false, last_icon_check: Instant::now() - Duration::from_secs(10), attempts: 0,
    };
    state.ensure_native_icon();
    Some(state)
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn api_base(cfg: &Config) -> String {
    let host = if cfg.listen_host == "0.0.0.0" || cfg.listen_host.is_empty() { "127.0.0.1" } else { &cfg.listen_host };
    format!("http://{host}:{}", cfg.listen_port)
}

fn http_client_short() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new())
}

fn post_admin(cfg: &Config, path: &str, body: serde_json::Value) -> Result<String, String> {
    let client = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())?;
    let url = format!("{}{}", api_base(cfg), path);
    let resp = client.post(&url).header("X-Guardian-Admin", "1").json(&body).send().map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    if status.is_success() { Ok(text) } else { Err(format!("HTTP {status}: {}", text.chars().take(300).collect::<String>())) }
}

fn spawn_action(tx: Sender<WorkerMsg>, cfg: Config, path: &'static str, body: serde_json::Value, label: &'static str) {
    std::thread::spawn(move || {
        let result = post_admin(&cfg, path, body);
        let _ = tx.send(WorkerMsg::ActionDone {
            ok: result.is_ok(),
            message: match result { Ok(_) => format!("{label}：已发送"), Err(e) => format!("{label} 失败：{e}") },
        });
    });
}

fn spawn_scan(tx: Sender<WorkerMsg>, cfg: Config) {
    std::thread::spawn(move || {
        let res = std::panic::catch_unwind(|| scanner::scan_games(&cfg))
            .map_err(|_| "扫描过程出现内部错误".to_string());
        let _ = tx.send(WorkerMsg::ScanDone(res));
    });
}

fn spawn_setup_job(tx: Sender<WorkerMsg>, home: PathBuf, cfg: Config, install_ollama: bool, tiers: Vec<String>) {
    std::thread::spawn(move || {
        let tx_log = tx.clone();
        let log = move |m: String| { let _ = tx_log.send(WorkerMsg::Log(m)); };
        let result: Result<(), String> = (|| {
            if install_ollama {
                deploy::install_ollama(&cfg, &log)?;
            }
            if !tiers.is_empty() {
                deploy::deploy_models(&cfg, &home, &tiers, &log)?;
            }
            Ok(())
        })();
        let _ = tx.send(WorkerMsg::JobDone {
            kind: "setup",
            ok: result.is_ok(),
            message: match result { Ok(()) => "安装/部署完成".into(), Err(e) => format!("失败：{e}") },
        });
    });
}

fn spawn_autostart_job(tx: Sender<WorkerMsg>, home: PathBuf) {
    std::thread::spawn(move || {
        let exe = std::env::current_exe().unwrap_or_default();
        let dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let daemon = dir.join("llmguardian-daemon.exe");
        let result = autostart::install_autostart(&home, &daemon, &exe);
        let _ = tx.send(WorkerMsg::JobDone {
            kind: "autostart",
            ok: result.is_ok(),
            message: match result { Ok(_) => "登录自启动已注册/修复".into(), Err(e) => format!("注册自启动失败：{e}") },
        });
    });
}

fn spawn_restart_daemon(tx: Sender<WorkerMsg>, home: PathBuf, exe_dir: PathBuf, cfg: Config) {
    std::thread::spawn(move || {
        let log = |m: String| { let _ = tx.send(WorkerMsg::Log(m)); };
        let health_pid = |base: &str| -> Option<u32> {
            http_client_short().get(format!("{base}/health")).send().ok()
                .filter(|r| r.status().is_success())
                .and_then(|r| r.json::<serde_json::Value>().ok())
                .and_then(|v| v.get("pid").and_then(|p| p.as_u64()))
                .map(|p| p as u32)
        };
        let base = api_base(&cfg);
        let host = if cfg.listen_host.is_empty() || cfg.listen_host == "0.0.0.0" {
            "127.0.0.1".to_string()
        } else {
            cfg.listen_host.clone()
        };
        let sock = format!("{host}:{}", cfg.listen_port).parse::<SocketAddr>().ok();
        let port_open = || sock.map(|a| TcpStream::connect_timeout(&a, Duration::from_millis(250)).is_ok()).unwrap_or(false);
        let old_pid = health_pid(&base);
        if old_pid.is_some() || port_open() {
            if let Some(pid) = old_pid {
                log(format!("正在停止旧守护服务（pid={pid}）…"));
                let _ = post_admin(&cfg, "/admin/shutdown", serde_json::json!({}));
            } else {
                log("监听端口仍被占用但健康检查未通过；等待旧进程释放端口…".into());
            }
            // The old daemon keeps its listener bound until shutdown really
            // completes (it may be finishing an in-flight inference). Starting
            // a new daemon before that causes bind 11435 failed (the previous
            // bug: UI only waited 15s and never retried). Wait for the port to
            // be released, with a forced kill as a last resort.
            let mut released = false;
            for i in 0..160 {
                std::thread::sleep(Duration::from_millis(250));
                if health_pid(&base).is_none() && !port_open() { released = true; break; }
                if i > 0 && i % 16 == 0 {
                    log(format!("仍在等待旧守护完全退出并释放端口…（{}s）", (i + 1) / 4));
                }
            }
            if !released {
                if let Some(pid) = old_pid {
                    log(format!("旧守护 {pid} 超过 40 秒未退出，正在强制结束…"));
                    kill_pid_tree(pid);
                    for _ in 0..20 {
                        std::thread::sleep(Duration::from_millis(250));
                        if !port_open() { released = true; break; }
                    }
                }
                if !released {
                    let _ = tx.send(WorkerMsg::JobDone { kind: "restart", ok: false, message: "旧守护进程未释放监听端口；请稍后重试或查看 logs/guardian.log".into() });
                    return;
                }
            }
            log("旧守护已退出，端口已释放。".into());
        }
        let daemon = exe_dir.join("llmguardian-daemon.exe");
        if !daemon.is_file() {
            let _ = tx.send(WorkerMsg::JobDone { kind: "restart", ok: false, message: format!("找不到守护程序：{}", daemon.display()) });
            return;
        }
        let mut last_err = String::new();
        for attempt in 1..=4 {
            let mut cmd = Command::new(&daemon);
            cmd.arg("--home").arg(&home).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            match cmd.spawn() {
                Ok(mut child) => {
                    log(format!("已启动守护进程 pid={}，等待就绪…（第 {attempt}/4 次）", child.id()));
                    let deadline = Instant::now() + Duration::from_secs(60);
                    let mut exited: Option<String> = None;
                    while Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(250));
                        if health_pid(&base).is_some() {
                            let _ = tx.send(WorkerMsg::JobDone { kind: "restart", ok: true, message: "守护服务已就绪".into() });
                            return;
                        }
                        if let Ok(Some(status)) = child.try_wait() {
                            exited = Some(status.to_string());
                            break;
                        }
                    }
                    if let Some(st) = exited {
                        last_err = format!("新守护进程提前退出（{st}）；请查看 logs/guardian.log（例如端口冲突）");
                        log(last_err.clone());
                    } else {
                        let _ = tx.send(WorkerMsg::JobDone { kind: "restart", ok: false, message: "等待新守护服务就绪超时（60 秒），请查看 logs/guardian.log".into() });
                        return;
                    }
                }
                Err(e) => {
                    last_err = format!("启动守护进程失败：{e}");
                    log(last_err.clone());
                }
            }
            // Wait for any half-bound listener before retrying.
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(250));
                if !port_open() { break; }
            }
        }
        let _ = tx.send(WorkerMsg::JobDone { kind: "restart", ok: false, message: format!("多次尝试后仍无法启动守护进程：{last_err}") });
    });
}

fn kill_pid_tree(pid: u32) {
    let mut cmd = Command::new("taskkill.exe");
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let _ = cmd.status();
}

fn spawn_status_poller(base: String, poll: Arc<Mutex<PollState>>) {
    std::thread::spawn(move || {
        let client = http_client_short();
        loop {
            let res = client.get(format!("{base}/status")).send().and_then(|r| r.error_for_status()).and_then(|r| r.json::<StatusSnapshot>());
            if let Ok(mut g) = poll.lock() {
                match res {
                    Ok(st) => { g.status = Some(Arc::new(st)); g.error = None; g.updated = Some(Instant::now()); }
                    Err(e) => { g.status = None; g.error = Some(format!("{e}")); g.updated = Some(Instant::now()); }
                }
            }
            std::thread::sleep(Duration::from_millis(1000));
        }
    });
}

fn read_log_tail(path: &std::path::Path, lines: usize) -> String {
    let Ok(text) = std::fs::read_to_string(path) else { return "（暂无日志）".into(); };
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    all[start..].join("\n")
}

fn preset_label(p: &str) -> &'static str {
    match p {
        "process_only" => "仅进程规则（最保守）",
        "balanced" => "均衡（推荐）",
        "aggressive" => "激进（更敏感）",
        _ => "自定义",
    }
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

// ---------------------------------------------------------------------------
// run entry
// ---------------------------------------------------------------------------

pub fn run_ui(home_override: Option<String>, mode: StartMode) -> Result<(), String> {
    let home = app_home(home_override.as_deref());
    logger::init(&home);
    if !ensure_ui_instance() { return Ok(()); }
    let cfg = match load_config(&home) {
        Ok(c) => c,
        Err(e) => {
            let default_cfg = Config::default();
            let _ = save_config(&home, &default_cfg);
            logger::warn(format!("config missing/invalid ({e}); created default config"));
            default_cfg
        }
    };
    let state = load_ui_state(&home);
    let actual_mode = if !state.onboarding_completed { StartMode::FirstRun } else { mode };
    let mut vb = egui::ViewportBuilder::default()
        .with_title("LLM Guardian")
        .with_inner_size([1160.0, 790.0])
        .with_min_inner_size([940.0, 640.0])
        .with_icon(egui::IconData { rgba: icon_rgba(64), width: 64, height: 64 })
        .with_taskbar(true);
    if actual_mode == StartMode::Tray {
        // Start hidden: no taskbar button and no on-screen flash at logon.
        // The tray icon (and --show / control socket) will bring it back.
        vb = vb.with_visible(false);
    } else {
        vb = vb.with_position(egui::pos2(110.0, 60.0));
    }
    let options = eframe::NativeOptions { viewport: vb, ..Default::default() };
    let home_for_app = home.clone();
    eframe::run_native(
        "LLM Guardian",
        options,
        Box::new(move |cc| {
            let _ = EGUI_CTX.set(cc.egui_ctx.clone());
            Ok(Box::new(App::new(cc, home_for_app, actual_mode, cfg, state)))
        }),
    ).map_err(|e| format!("eframe: {e}"))
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, home: PathBuf, mode: StartMode, mut cfg: Config, ui_state: UiState) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        let dark = ui_state.theme != "light";
        theme::apply(&cc.egui_ctx, dark);
        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|x| x.to_path_buf())).unwrap_or_default();
        let wizard = if mode == StartMode::FirstRun || !ui_state.onboarding_completed {
            Some(WizardState {
                step: 0,
                install_ollama: cfg.resolve_ollama_exe().is_none(),
                finished: false,
            })
        } else { None };
        // Device-aware recommendation: a first-run wizard starts from the plan
        // recommended for this GPU/RAM/CPU. Existing installs keep their
        // current tier configuration until the user explicitly applies a plan.
        let hw = models::detect(&cfg, &home);
        let mut plans = models::plans_for(&hw);
        // Restore per-plan custom model selections saved in ui_state.json.
        for p in plans.iter_mut() {
            if let Some(v) = ui_state.plan_models.get(p.id) {
                if v.len() == 3 && v.iter().all(|s| !s.trim().is_empty()) {
                    p.set_models(&v[0], &v[1], &v[2]);
                }
            }
        }
        logger::info(format!("device profile: {} | {} | disk={:?}", hw.gpu_summary(), hw.mem_summary(), hw.disk_free_gib));
        if wizard.is_some() {
            if let Some(p) = plans.first() { p.apply_to_config(&mut cfg); }
        }
        let plan_idx = if wizard.is_some() { 0 } else {
            models::select_plan_index(&plans, &cfg, ui_state.selected_plan.as_deref())
        };
        if let Some(p) = plans.get(plan_idx) {
            logger::info(format!("selected model plan: {} -> quality={} balanced={} cpu={}", p.label, p.quality, p.balanced, p.cpu));
        }
        let (tx, rx) = mpsc::channel();
        let poll = Arc::new(Mutex::new(PollState::default()));
        spawn_status_poller(api_base(&cfg), poll.clone());
        let main_visible = mode != StartMode::Tray;
        let scan = ScanUi::default();
        let autostart_installed = autostart::tasks_installed();
        let extra_names_text = cfg.game_watch.extra_process_names.join("\n");
        if wizard.is_some() {
            spawn_scan(tx.clone(), cfg.clone());
        }
        let mut app = Self {
            home, exe_dir, cfg: cfg.clone(),
            ui_state, page: Page::Overview, wizard, dark, main_visible,
            restore_pos: None, quit_requested: false,
            tray: create_tray(), tx, rx, poll,
            scan, job_running: None, job_log: Vec::new(), extra_names_text,
            toast: None, autostart_installed, log_text: String::new(), log_last_read: None,
            first_frame: true, hw, plans, plan_idx, extra_models: Vec::new(),
        };
        app.scan.busy = app.wizard.is_some();
        app.toast = Some(("LLM Guardian 已启动".into(), Instant::now(), false));
        app
    }

    fn notify(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some((text.into(), Instant::now(), error));
    }

    fn current_plan(&self) -> models::Plan {
        if let Some(p) = self.plans.get(self.plan_idx) { return p.clone(); }
        if let Some(p) = self.plans.first() { return p.clone(); }
        models::plans_for(&self.hw).into_iter().next().unwrap()
    }

    fn apply_current_plan(&mut self) -> bool {
        let plan = self.current_plan();
        if plan.distinct_model_count() < 2 {
            self.notify("每个方案至少需要选择 2 个不同模型（质量/均衡 + 游戏/CPU）", true);
            return false;
        }
        plan.apply_to_config(&mut self.cfg);
        self.extra_models.retain(|id| models::model(id).is_some());
        self.ui_state.selected_plan = Some(self.current_plan().id.to_string());
        true
    }

    fn persist_plan_models(&mut self) {
        self.ui_state.plan_models = self.plans.iter().map(|p| {
            (p.id.to_string(), vec![p.quality.clone(), p.balanced.clone(), p.cpu.clone()])
        }).collect();
        if let Err(e) = save_ui_state(&self.home, &self.ui_state) {
            self.notify(format!("保存方案模型选择失败：{e}"), true);
        }
    }

    /// Save both config.json and the per-plan model draft. Used on the install
    /// page so every plan/model change is already in effect for the next
    /// restart, no matter which restart button the user presses.
    fn persist_plan_config(&mut self) {
        self.persist_plan_models();
        if let Err(e) = save_config(&self.home, &self.cfg) {
            self.notify(format!("保存配置失败：{e}"), true);
        }
    }

    fn selected_downloads(&self) -> Vec<String> {
        let plan = self.current_plan();
        plan.downloads_with_extras(&self.extra_models)
    }

    /// Device summary + device-specific plan selector + expanded Qwen3.5
    /// catalog with fit badges and download checkboxes. Used by both the
    /// first-run wizard and the “安装与修复” page.
    fn draw_model_recommendations(&mut self, ui: &mut Ui, apply_immediately: bool, save_on_change: bool) {
        let hw = self.hw.clone();
        let plans = self.plans.clone();
        let tuned_present = models::tuned_qwen4_present(&self.cfg);
        card(ui, |ui| {
            ui.label(RichText::new("设备评估与推荐模型").strong());
            ui.label(RichText::new(format!("图形：{}", hw.gpu_summary())).color(theme::TEXT));
            ui.label(theme::muted(hw.mem_summary()));
            if let Some(d) = hw.disk_summary() { ui.label(theme::muted(d)); }
            ui.add_space(6.0);
            let before = self.plan_idx;
            ui.horizontal(|ui| {
                ui.label(RichText::new("方案（仅表示场景倾向）：").strong());
                egui::ComboBox::from_id_salt("model_plan_combo")
                    .selected_text(plans.get(self.plan_idx).map(plan_title).unwrap_or_default())
                    .width(420.0)
                    .show_ui(ui, |ui| {
                        for (i, p) in plans.iter().enumerate() {
                            let title = plan_title(p);
                            let text = if p.recommended { format!("★ {title}") } else { title };
                            ui.selectable_value(&mut self.plan_idx, i, text);
                        }
                    });
            });
            if self.plan_idx != before && apply_immediately {
                if self.apply_current_plan() {
                    if save_on_change { self.persist_plan_config(); }
                    let title = plan_title(&self.current_plan());
                    self.notify(if save_on_change {
                        format!("已切换方案并保存配置：{title}（重启守护后生效）")
                    } else {
                        format!("已选择方案：{title}")
                    }, false);
                }
            }
            ui.add_space(6.0);
            ui.separator();
            ui.label(RichText::new("实际使用的模型（唯一生效来源）").strong().color(theme::GREEN));
            ui.add(egui::Label::new(theme::muted("方案名称只表示适用场景，不再写死模型；真正写入配置并决定加载的是下面三个模型。质量与均衡可共用同一模型（2 个模型），或各选不同（3 个模型）。")).wrap());
            ui.add_space(2.0);
            let idx = self.plan_idx.min(self.plans.len().saturating_sub(1));
            let (mut q, mut b, mut c) = {
                let p = &self.plans[idx];
                (p.quality.clone(), p.balanced.clone(), p.cpu.clone())
            };
            let gpu_opts = models::plan_gpu_model_options(tuned_present, &q);
            let bal_opts = models::plan_gpu_model_options(tuned_present, &b);
            let cpu_opts = models::plan_cpu_model_options(&c);
            let mut models_changed = false;
            ui.horizontal(|ui| {
                ui.label("质量档");
                egui::ComboBox::from_id_salt(("plan_quality_model", idx))
                    .selected_text(option_label(&gpu_opts, &q))
                    .width(520.0)
                    .show_ui(ui, |ui| {
                        for (id, label) in &gpu_opts {
                            if ui.selectable_value(&mut q, id.clone(), label.clone()).changed() { models_changed = true; }
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.label("均衡档");
                egui::ComboBox::from_id_salt(("plan_balanced_model", idx))
                    .selected_text(option_label(&bal_opts, &b))
                    .width(520.0)
                    .show_ui(ui, |ui| {
                        for (id, label) in &bal_opts {
                            if ui.selectable_value(&mut b, id.clone(), label.clone()).changed() { models_changed = true; }
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.label("游戏/CPU 回退档");
                egui::ComboBox::from_id_salt(("plan_cpu_model", idx))
                    .selected_text(option_label(&cpu_opts, &c))
                    .width(520.0)
                    .show_ui(ui, |ui| {
                        for (id, label) in &cpu_opts {
                            if ui.selectable_value(&mut c, id.clone(), label.clone()).changed() { models_changed = true; }
                        }
                    });
            });
            if models_changed {
                if let Some(p) = self.plans.get_mut(idx) {
                    p.set_models(&q, &b, &c);
                }
                self.persist_plan_models();
                if apply_immediately {
                    if self.apply_current_plan() {
                        if save_on_change { self.persist_plan_config(); }
                        let title = plan_title(&self.current_plan());
                        self.notify(if save_on_change {
                            format!("已保存方案模型：{title}（重启守护后生效）")
                        } else {
                            format!("已更新方案模型：{title}")
                        }, false);
                    }
                }
            }
            let plan = self.current_plan();
            ui.label(RichText::new(format!("将应用：质量 = {} ｜ 均衡 = {} ｜ 游戏/CPU = {}　·　共 {} 个不同模型", plan.quality, plan.balanced, plan.cpu, plan.distinct_model_count())).strong().color(theme::CYAN));
            ui.label(theme::muted(format!("显存阈值：质量档 ≥ {:.1} GiB 可用；均衡档 ≥ {:.1} GiB 可用（按所选模型自动重算；可用 = 空闲显存 + 将卸载的已加载模型显存）", plan.quality_min_available_gib, plan.balanced_min_available_gib)));
            if plan.quality == models::TUNED_QWEN4_ID || plan.balanced == models::TUNED_QWEN4_ID {
                ui.add(egui::Label::new(RichText::new("本地 Qwen4 调优版会占用约 15.5GB 显存（16GB 卡接近上限）；运行期间请尽量关闭其他占显存应用。").size(12.0).color(theme::AMBER)).wrap());
            }
            ui.label(theme::muted(if save_on_change {
                "以上方案/模型改动会立即保存到配置；重启守护后生效（可点下方“应用所选方案并重启守护”，或左侧“启动/重启守护”）。"
            } else {
                "首次启动向导会立即应用所选模型。"
            }));
            ui.add_space(8.0);
            ui.label(RichText::new("下载模型目录（勾选只影响部署/下载，不是方案模型）").strong());
            ui.add(egui::Label::new(theme::muted("方案实际使用以上方三个下拉为准；这里只用于下载模型或额外勾选要安装的模型。")).wrap());
            let plan_bases = plan.base_ids();
            for m in models::CATALOG {
                let required = plan_bases.iter().any(|b| b == m.id);
                let fits = hw.can_run(m);
                let mut selected = required || self.extra_models.iter().any(|x| x == m.id);
                ui.horizontal(|ui| {
                    ui.push_id(("model_choice", m.id), |ui| {
                        if required {
                            let mut checked = true;
                            ui.add_enabled(false, egui::Checkbox::new(&mut checked, ""));
                        } else if ui.checkbox(&mut selected, "").changed() {
                            if selected {
                                if !self.extra_models.iter().any(|x| x == m.id) { self.extra_models.push(m.id.to_string()); }
                            } else {
                                self.extra_models.retain(|x| x != m.id);
                            }
                        }
                    });
                    ui.label(RichText::new(format!("{}（{}）· {} · {}", m.label, m.params, m.vendor, m.category)).strong());
                    let (badge, color) = if required { ("已选入方案", theme::CYAN) }
                        else if fits { ("可选 · 适合本机", theme::GREEN) }
                        else { ("当前设备不推荐", theme::AMBER) };
                    ui.label(RichText::new(badge).size(12.0).color(color));
                });
                ui.label(theme::muted(format!("    下载约 {:.1} GB · 建议总显存 {:.0} GB+ · {}", m.download_gb, m.total_vram_gib, m.tagline)));
                ui.add(egui::Label::new(RichText::new(format!("    {}", m.detail)).size(12.0).color(theme::MUTED)).wrap());
            }
            ui.add_space(4.0);
            ui.label(theme::muted("纯 CPU 别名（qwen3.5:4b-cpu / 2b-cpu / 0.8b-cpu 等）会在部署时从对应基础模型自动派生，不额外下载权重。"));
            let dl = plan.downloads_with_extras(&self.extra_models);
            ui.label(theme::muted(format!("部署下载清单（方案模型 + 额外勾选）：{}", dl.join("、"))));
        });
    }

    fn sync_text_fields(&mut self) {
        self.extra_names_text = self.cfg.game_watch.extra_process_names.join("\n");
    }

    fn apply_extra_names(&mut self) {
        let mut names = Vec::new();
        for part in self.extra_names_text.split(|c: char| c == '\n' || c == ',' || c == ';') {
            let s = part.trim();
            if !s.is_empty() && !names.iter().any(|n: &String| n.eq_ignore_ascii_case(s)) {
                names.push(s.to_string());
            }
        }
        self.cfg.game_watch.extra_process_names = names;
    }

    fn apply_scan_selection(&mut self) {
        let Some(res) = self.scan.result.clone() else { return; };
        if self.scan.selected.len() != res.candidates.len() { return; }
        let mut dirs: Vec<String> = Vec::new();
        for (i, c) in res.candidates.iter().enumerate() {
            if self.scan.selected.get(i).copied().unwrap_or(false) {
                let n = scanner::normalize_dir(&c.path);
                if !dirs.iter().any(|d| scanner::normalize_dir(d) == n) { dirs.push(c.path.clone()); }
            }
        }
        for d in &self.cfg.game_watch.extra_dirs {
            let n = scanner::normalize_dir(d);
            if !res.candidates.iter().any(|c| scanner::normalize_dir(&c.path) == n) { dirs.push(d.clone()); }
        }
        self.cfg.game_watch.extra_dirs = dirs;
    }

    fn apply_wizard_edits(&mut self) {
        self.apply_scan_selection();
    }

    fn poll_status(&self) -> (Option<Arc<StatusSnapshot>>, Option<String>) {
        let g = self.poll.lock().unwrap_or_else(|e| e.into_inner());
        (g.status.clone(), g.error.clone())
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        if let Some(rect) = ctx.input(|i| i.viewport().outer_rect) {
            if rect.min.x > -30000.0 { self.restore_pos = Some(rect.min); }
        }
        // Really hide the window so its taskbar button disappears. The old
        // "park off-screen" trick left an empty taskbar button behind once
        // taskbar integration was enabled.
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.main_visible = false;
    }

    fn show_main(&mut self, ctx: &egui::Context) {
        self.main_visible = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        if let Some(pos) = self.restore_pos.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
        } else if let Some(cmd) = egui::ViewportCommand::center_on_screen(ctx) {
            ctx.send_viewport_cmd(cmd);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn handle_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                WorkerMsg::Log(line) => {
                    if self.job_log.len() > 400 { self.job_log.drain(0..100); }
                    self.job_log.push(line);
                }
                WorkerMsg::ScanDone(res) => {
                    self.scan.busy = false;
                    match res {
                        Ok(r) => {
                            self.scan.selected = r.candidates.iter().map(|c| c.monitored || c.selected).collect();
                            self.job_log.push(format!("扫描完成：{}，候选 {} 个；Steam 游戏 {} 个", r.scanned_at, r.candidates.len(), r.steam_games.len()));
                            self.scan.result = Some(r);
                        }
                        Err(e) => { self.notify(format!("扫描失败：{e}"), true); }
                    }
                }
                WorkerMsg::JobDone { kind, ok, message } => {
                    self.job_running = None;
                    self.job_log.push(format!("[{}] {}", if ok { "完成" } else { "失败" }, message));
                    if kind == "autostart" && ok { self.autostart_installed = true; }
                    self.notify(message, !ok);
                }
                WorkerMsg::ActionDone { ok, message } => {
                    self.notify(message, !ok);
                }
            }
        }
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        let Some(tray) = self.tray.as_ref() else { return; };
        let (id_open, id_game_on, id_game_auto, id_unload, id_quit) = (
            tray.id_open.clone(), tray.id_game_on.clone(), tray.id_game_auto.clone(), tray.id_unload.clone(), tray.id_quit.clone(),
        );
        let mut open_clicked = false;
        while let Ok(ev) = tray_icon::TrayIconEvent::receiver().try_recv() {
            if let tray_icon::TrayIconEvent::Click { button: tray_icon::MouseButton::Left, .. } = ev { open_clicked = true; }
        }
        if open_clicked { self.show_main(ctx); }
        while let Ok(ev) = tray_icon::menu::MenuEvent::receiver().try_recv() {
            let id = ev.id;
            if id == id_open { self.show_main(ctx); }
            else if id == id_game_on {
                spawn_action(self.tx.clone(), self.cfg.clone(), "/admin/game", serde_json::json!({"gaming": true}), "进入游戏模式");
            } else if id == id_game_auto {
                spawn_action(self.tx.clone(), self.cfg.clone(), "/admin/game", serde_json::json!({"gaming": null}), "恢复自动检测");
            } else if id == id_unload {
                spawn_action(self.tx.clone(), self.cfg.clone(), "/admin/unload", serde_json::json!({}), "卸载模型");
            } else if id == id_quit {
                self.quit_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn save_and_restart(&mut self) {
        self.apply_extra_names();
        self.apply_scan_selection();
        if let Err(e) = save_config(&self.home, &self.cfg) {
            self.notify(format!("保存配置失败：{e}"), true);
            return;
        }
        if let Err(e) = save_ui_state(&self.home, &self.ui_state) {
            self.notify(format!("保存界面状态失败：{e}"), true);
        }
        self.job_running = Some("restart");
        self.job_log.push("配置已保存，正在重启守护服务…".into());
        spawn_restart_daemon(self.tx.clone(), self.home.clone(), self.exe_dir.clone(), self.cfg.clone());
    }

    fn finish_onboarding(&mut self, ctx: &egui::Context) -> Result<(), String> {
        self.apply_wizard_edits();
        self.apply_extra_names();
        if !self.apply_current_plan() {
            return Err("每个方案至少需要选择 2 个不同模型（质量/均衡 + 游戏/CPU）".into());
        }
        save_config(&self.home, &self.cfg).map_err(|e| format!("保存配置失败：{e}"))?;
        let daemon = self.exe_dir.join("llmguardian-daemon.exe");
        let tray = std::env::current_exe().unwrap_or_default();
        // The installer normally registers autostart before the first wizard
        // opens. Only attempt it here if it is not registered yet (portable
        // runs, manual launching of the debug binary, or a failed install step).
        if !autostart::marker_installed(&self.home) && !autostart::tasks_installed() {
            autostart::install_autostart(&self.home, &daemon, &tray)
                .map_err(|e| format!("注册登录自启动失败：{e}"))?;
        }
        self.autostart_installed = true;
        self.ui_state.onboarding_completed = true;
        self.ui_state.last_scan_epoch = crate::util::now_epoch_secs();
        save_ui_state(&self.home, &self.ui_state).map_err(|e| format!("保存界面状态失败：{e}"))?;
        self.wizard = None;
        self.page = Page::Overview;
        self.job_running = Some("restart");
        self.job_log.push("登录自启动已注册，正在启动守护服务…".into());
        spawn_restart_daemon(self.tx.clone(), self.home.clone(), self.exe_dir.clone(), self.cfg.clone());
        self.notify("配置完成，守护服务正在启动", false);
        self.show_main(ctx);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// shared widgets
// ---------------------------------------------------------------------------

fn section_title(ui: &mut Ui, title: &str, subtitle: &str) {
    ui.label(theme::heading(title));
    if !subtitle.is_empty() { ui.label(theme::muted(subtitle)); }
    ui.add_space(4.0);
}

fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    theme::dark_card().show(ui, add).inner
}

fn status_color(active: bool) -> Color32 { if active { theme::RED } else { theme::GREEN } }

fn toast_show(app: &mut App, ui: &mut Ui) {
    if let Some((text, at, error)) = app.toast.clone() {
        if at.elapsed() > Duration::from_secs(5) { app.toast = None; }
        else {
            let color = if error { theme::RED } else { theme::GREEN };
            ui.horizontal(|ui| {
                ui.label(RichText::new(if error { "✖" } else { "✔" }).color(color));
                ui.label(RichText::new(text).color(color));
            });
        }
    }
}

impl App {
    fn draw_scan_panel(&mut self, ui: &mut Ui, show_names: bool) {
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.scan.busy, egui::Button::new(if self.scan.busy { "正在扫描…" } else { "重新扫描" })).clicked() {
                self.scan.busy = true;
                self.scan.result = None;
                self.scan.selected.clear();
                spawn_scan(self.tx.clone(), self.cfg.clone());
            }
            if ui.button("添加目录…").clicked() {
                if let Some(p) = rfd::FileDialog::new().set_title("选择要纳入监控的游戏目录").pick_folder() {
                    let path = p.to_string_lossy().to_string();
                    self.add_extra_dir(path);
                }
            }
            if let Some(res) = &self.scan.result {
                ui.label(theme::muted(format!("Steam 自动监控库 {} 个 · Steam 游戏 {} 个", res.steam_library_dirs.len(), res.steam_games.len())));
            }
        });
        if self.scan.busy && self.scan.result.is_none() {
            ui.add_space(8.0);
            ui.label(theme::muted("正在扫描 Steam / Epic 清单、常见游戏目录与已配置目录…"));
            ui.add_space(4.0);
            ui.spinner();
        }
        if let Some(res) = self.scan.result.clone() {
            ui.add_space(6.0);
            if !res.steam_games.is_empty() {
                ui.collapsing(format!("Steam 库（自动纳入，无需勾选）：{} 个游戏", res.steam_games.len()), |ui| {
                    ui.label(theme::muted(res.steam_games.iter().take(120).cloned().collect::<Vec<_>>().join(" · ")));
                    ui.label(theme::muted(format!("游戏库目录：{}", res.steam_library_dirs.join("  ;  "))));
                });
            }
            let mut changed = false;
            if res.candidates.is_empty() {
                ui.label(theme::muted("没有发现额外的候选目录。可以用‘添加目录…’手动补充游戏安装目录。"));
            } else {
                ui.label(theme::muted("勾选要纳入监控的游戏目录；取消勾选已配置目录可将其从自定义监控中移除（保存后生效）。"));
                ScrollArea::vertical().id_salt("scan_candidates_scroll").max_height(250.0).show(ui, |ui| {
                    for (i, c) in res.candidates.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let sel = self.scan.selected.get_mut(i);
                            if let Some(sel) = sel {
                                changed |= ui.push_id(("scan_candidate", i), |ui| ui.checkbox(sel, "").changed()).inner;
                            }
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&c.name).strong());
                                    ui.label(theme::pill(&c.source, if c.monitored { theme::GREEN } else { theme::CYAN }));
                                    if c.monitored { ui.label(theme::pill("已配置", theme::MUTED)); }
                                    if !c.reason.is_empty() { ui.label(theme::muted(&c.reason)); }
                                });
                                ui.label(theme::muted(&c.path));
                            });
                        });
                        ui.separator();
                    }
                });
            }
            if changed { self.apply_scan_selection(); }
        } else if !self.scan.busy {
            if self.cfg.game_watch.extra_dirs.is_empty() {
                ui.label(theme::muted("尚未配置额外的游戏目录（Steam 库若启用会自动识别）。点击‘重新扫描’或‘添加目录…’。"));
            } else {
                ui.label(theme::muted("当前监控的游戏目录："));
                let mut remove: Option<usize> = None;
                for (i, d) in self.cfg.game_watch.extra_dirs.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("• {d}"));
                        if ui.small_button("移除").clicked() { remove = Some(i); }
                    });
                }
                if let Some(i) = remove {
                    self.cfg.game_watch.extra_dirs.remove(i);
                }
            }
        }
        if show_names {
            ui.add_space(8.0);
            ui.label(RichText::new("额外进程名（每行一个，可留空）").strong());
            ui.add(egui::TextEdit::multiline(&mut self.extra_names_text).desired_rows(3).desired_width(f32::INFINITY));
            ui.label(theme::muted("用于不在游戏目录中、但希望被识别为游戏的进程（如 League of Legends.exe）。通用排除词（helper/crash/launcher 等）仍然生效。"));
        }
    }

    fn add_extra_dir(&mut self, path: String) {
        let norm = scanner::normalize_dir(&path);
        if self.scan.result.is_some() {
            if let Some(res) = self.scan.result.as_mut() {
                if !res.candidates.iter().any(|c| scanner::normalize_dir(&c.path) == norm) {
                    let name = std::path::Path::new(&path).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| path.clone());
                    res.candidates.push(scanner::ScanCandidate {
                        path, name, source: "手动添加".into(), selected: true, monitored: false, reason: "手动".into(),
                    });
                    self.scan.selected.push(true);
                }
            }
        } else if !self.cfg.game_watch.extra_dirs.iter().any(|d| scanner::normalize_dir(d) == norm) {
            self.cfg.game_watch.extra_dirs.push(path);
        }
    }

    fn draw_strategy_widgets(&mut self, ui: &mut Ui) {
        let presets = [
            ("process_only", "仅进程规则", "只按游戏 exe / 目录匹配。最保守、误判最少，但未收录的新游戏可能漏判。"),
            ("balanced", "均衡（推荐）", "进程规则 + 全屏应用与 GPU 持续高占用确认；另对持续很高的 GPU 占用兜底。GPU 确认需约 6 秒。"),
            ("aggressive", "激进", "全屏候选立即判定，GPU 单信号阈值更低；更灵敏，也可能把渲染/编码等重负载误判为游戏。"),
        ];
        let mut preset = self.cfg.detection.preset.clone();
        ui.horizontal_wrapped(|ui| {
            for (id, label, desc) in presets {
                let selected = preset == id;
                let btn = egui::Button::new(RichText::new(label).strong()).selected(selected);
                if ui.add(btn).on_hover_text(desc).clicked() {
                    preset = id.to_string();
                    apply_detection_preset(&mut self.cfg, id);
                }
                ui.label(theme::muted(id));
                ui.add_space(12.0);
            }
        });
        if preset != self.cfg.detection.preset { self.cfg.detection.preset = preset; }
        if let Some((_, _, desc)) = presets.iter().find(|(id, _, _)| *id == self.cfg.detection.preset) {
            ui.label(theme::muted(*desc));
        } else {
            ui.label(theme::muted("当前为自定义策略：可调整下方阈值。"));
        }

        ui.add_space(6.0);
        let mut changed = false;
        ui.collapsing("高级参数（改动后会变成自定义策略）", |ui| {
            egui::Grid::new("detection_advanced").num_columns(3).spacing([18.0, 8.0]).show(ui, |ui| {
                changed |= ui.checkbox(&mut self.cfg.detection.use_fullscreen, "启用全屏应用识别").changed();
                ui.label(theme::muted("前台窗口覆盖整个显示器且不在白名单中"));
                ui.end_row();
                changed |= ui.checkbox(&mut self.cfg.detection.fullscreen_requires_gpu, "全屏判定还需 GPU 高占用").changed();
                ui.add(egui::DragValue::new(&mut self.cfg.detection.gpu_util_threshold_pct).range(0.0..=100.0).speed(1.0).suffix(" %"));
                ui.label(theme::muted("GPU 利用率达到该值"));
                ui.end_row();
                ui.label("全屏确认次数");
                changed |= ui.add(egui::DragValue::new(&mut self.cfg.detection.fullscreen_confirm_samples).range(1..=20).speed(1)).changed();
                ui.label(theme::muted(format!("约 {:.1} 秒", self.cfg.detection.fullscreen_confirm_samples as f64 * self.cfg.game_watch.poll_seconds)));
                ui.end_row();
                changed |= ui.checkbox(&mut self.cfg.detection.use_gpu_only, "启用 GPU 单信号兜底（无全屏匹配时）").changed();
                ui.add(egui::DragValue::new(&mut self.cfg.detection.gpu_only_util_threshold_pct).range(0.0..=100.0).speed(1.0).suffix(" %"));
                ui.label(theme::muted("GPU 单独阈值"));
                ui.end_row();
                ui.label("GPU 单信号确认次数");
                changed |= ui.add(egui::DragValue::new(&mut self.cfg.detection.gpu_only_confirm_samples).range(1..=30).speed(1)).changed();
                ui.label(theme::muted(format!("约 {:.1} 秒", self.cfg.detection.gpu_only_confirm_samples as f64 * self.cfg.game_watch.poll_seconds)));
                ui.end_row();
                ui.label("自身推理冷却");
                changed |= ui.add(egui::DragValue::new(&mut self.cfg.detection.self_cooldown_seconds).range(0.0..=120.0).speed(1.0).suffix(" s")).changed();
                ui.label(theme::muted("刚生成完/正在生成时忽略 GPU 证据，避免把自己判成游戏"));
                ui.end_row();
                ui.label("退出游戏宽限");
                changed |= ui.add(egui::DragValue::new(&mut self.cfg.game_watch.exit_grace_seconds).range(0.0..=120.0).speed(1.0).suffix(" s")).changed();
                ui.label(theme::muted("所有证据消失后保持游戏模式的时间"));
                ui.end_row();
                ui.label("轮询间隔");
                changed |= ui.add(egui::DragValue::new(&mut self.cfg.game_watch.poll_seconds).range(0.2..=10.0).speed(0.1).suffix(" s")).changed();
                ui.label(theme::muted("检测间隔"));
                ui.end_row();
            });
        });
        if changed && !self.cfg.detection.preset.is_empty() && self.cfg.detection.preset != "custom" {
            self.cfg.detection.preset = "custom".into();
        }
        ui.label(theme::muted("当前检测到游戏后的行为固定为：立即卸载 GPU 模型，游戏期间请求走 qwen3.5:4b-cpu，空闲 TTL 缩短。"));
    }

    fn draw_wizard(&mut self, root: &mut egui::Ui, wiz: &mut WizardState) {
        let frame = egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::same(26));
        let mut go_finish = false;
        egui::CentralPanel::default().frame(frame).show(root, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("LLM Guardian 初始设置").size(26.0).strong().color(theme::ACCENT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(theme::muted("可关闭窗口到托盘，稍后从托盘继续"));
                });
            });
            ui.add_space(4.0);
            let steps = ["① 游戏目录", "② 识别策略", "③ 可选安装", "④ 完成"];
            ui.horizontal(|ui| {
                for (i, label) in steps.iter().enumerate() {
                    let color = if i == wiz.step { theme::CYAN } else if i < wiz.step { theme::GREEN } else { theme::MUTED };
                    ui.label(RichText::new(*label).color(color).strong());
                    if i + 1 < steps.len() { ui.label(theme::muted("›")); }
                }
            });
            ui.separator();
            let footer_reserve = 58.0;
            let scroll_height = (ui.available_height() - footer_reserve).max(120.0);
            ScrollArea::vertical().id_salt("wizard_body_scroll").auto_shrink([false, false]).max_height(scroll_height).show(ui, |ui| {
                match wiz.step {
                    0 => {
                        section_title(ui, "自动扫描游戏目录", "第一次启动会自动扫描游戏库和常见目录。请检查结果，勾选要监控的目录，不需要的可以取消。");
                        ui.label(RichText::new("Steam 游戏库会自动被纳入监控；非 Steam 游戏由下面的候选目录/进程补充。").color(theme::MUTED));
                        ui.add_space(6.0);
                        self.draw_scan_panel(ui, false);
                        ui.add_space(10.0);
                        ui.collapsing("补充：按进程名添加不在这些目录中的游戏", |ui| {
                            ui.add(egui::TextEdit::multiline(&mut self.extra_names_text).desired_rows(3).desired_width(f32::INFINITY));
                        });
                    }
                    1 => {
                        section_title(ui, "选择游戏模式识别策略", "你随时可以回到控制台的‘游戏识别’页调整这些选项。");
                        self.draw_strategy_widgets(ui);
                    }
                    2 => {
                        section_title(ui, "可选：安装 Ollama 并部署推荐模型", "这一步完全可选。如果你已经装好 Ollama/模型可以跳过；不启用也能只使用你自己配置的其他后端。");
                        let ollama = self.cfg.resolve_ollama_exe();
                        match &ollama {
                            Some(p) => { ui.label(RichText::new(format!("✔ 已检测到 Ollama：{}", p.display())).color(theme::GREEN)); }
                            None => { ui.label(RichText::new("未检测到 Ollama。可以保持下方勾选并点击按钮自动安装。").color(theme::AMBER)); }
                        }
                        ui.add_space(4.0);
                        ui.checkbox(&mut wiz.install_ollama, "安装 / 修复 Ollama（如果已安装则跳过）");
                        ui.add_space(8.0);
                        self.draw_model_recommendations(ui, true, false);
                        ui.add_space(8.0);
                        let busy = self.job_running.is_some();
                        if ui.add_enabled(!busy, egui::Button::new("开始安装 / 部署所选项")).clicked() {
                            let models = self.selected_downloads();
                            self.job_running = Some("setup");
                            self.job_log.clear();
                            self.job_log.push(format!("开始安装/部署任务：{}", models.join("、")));
                            spawn_setup_job(self.tx.clone(), self.home.clone(), self.cfg.clone(), wiz.install_ollama, models);
                        }
                        let dl = self.selected_downloads();
                        ui.add(egui::Label::new(theme::muted(format!("将部署：{}（方案包含的模型 + 你额外勾选的模型）", dl.join("、")))).wrap());
                        ui.label(theme::muted("也可以什么都不做，直接下一步；之后可在‘安装与修复’页再执行。"));
                        job_log_show(self, ui, 180.0);
                    }
                    _ => {
                        section_title(ui, "完成初始设置", "确认后会把守护服务和托盘程序注册为登录自启动，并启动守护服务。");
                        let dir_count = self.cfg.game_watch.extra_dirs.len();
                        if let Some(res) = &self.scan.result {
                            let sel = self.scan.selected.iter().filter(|x| **x).count();
                            ui.label(format!("游戏目录：扫描到 {} 个候选，当前勾选 {} 个（另有 Steam 自动库 {} 个）", res.candidates.len(), sel, res.steam_library_dirs.len()));
                        } else {
                            ui.label(format!("游戏目录：{dir_count} 个自定义目录（Steam 库自动识别）"));
                        }
                        ui.label(format!("识别策略：{}（{}）", preset_label(&self.cfg.detection.preset), self.cfg.detection.preset));
                        ui.label(format!("Ollama：{}", self.cfg.resolve_ollama_exe().map(|p| p.display().to_string()).unwrap_or_else(|| "未安装（稍后可选安装）".into())));
                        ui.label(format!("登录自启动：{}", if self.autostart_installed { "已注册" } else { "完成后注册" }));
                        ui.add_space(8.0);
                        ui.label(theme::muted("之后程序会在系统托盘静默运行；右键托盘图标可打开控制台、手动切换游戏模式、立即卸载模型。"));
                        if self.job_running.is_some() {
                            ui.add_space(6.0);
                            ui.label(theme::muted("守护服务/安装任务正在后台运行…"));
                        }
                        job_log_show(self, ui, 120.0);
                    }
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                if wiz.step > 0 {
                    if ui.button("上一步").clicked() { wiz.step -= 1; }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match wiz.step {
                        0 => { if ui.button("应用目录并下一步").clicked() { self.apply_wizard_edits(); wiz.step = 1; } }
                        1 => { if ui.button("策略确认，下一步").clicked() { wiz.step = 2; } }
                        2 => {
                            if ui.add_enabled(self.job_running.is_none(), egui::Button::new("跳过 / 下一步")).clicked() { wiz.step = 3; }
                        }
                        _ => { if ui.button("完成并启用守护").clicked() { go_finish = true; } }
                    }
                });
            });
            if wiz.step == 0 && self.scan.busy { ui.label(theme::muted("提示：正在后台扫描，完成后结果会自动出现在上面。")); }
        });
        if go_finish { wiz.finished = true; }
    }

    fn draw_sidebar(&mut self, root: &mut egui::Ui) {
        let panel_fill = if self.dark { theme::PANEL } else { Color32::from_rgb(248, 250, 253) };
        egui::Panel::left("guardian_sidebar").resizable(false).exact_size(205.0).show_separator_line(false).frame(egui::Frame::new().fill(panel_fill).inner_margin(egui::Margin::same(16))).show(root, |ui| {
            ui.label(RichText::new("LLM Guardian").size(22.0).strong().color(theme::ACCENT));
            ui.label(theme::muted("本地模型 · 游戏感知守护"));
            ui.add_space(14.0);
            for (page, label) in [
                (Page::Overview, "概览"),
                (Page::Detection, "游戏识别"),
                (Page::Backend, "模型与后端"),
                (Page::Install, "安装与修复"),
                (Page::Logs, "日志"),
            ] {
                let selected = self.page == page;
                let text = RichText::new(label).size(15.0).color(if selected { Color32::WHITE } else { if self.dark { theme::TEXT } else { Color32::from_rgb(30, 41, 59) } });
                if ui.add(egui::Button::new(text).fill(if selected { Color32::from_rgb(79, 70, 229) } else { Color32::TRANSPARENT }).min_size(egui::vec2(170.0, 34.0))).clicked() {
                    self.page = page;
                }
            }
            ui.add_space(16.0);
            ui.separator();
            if ui.button(if self.dark { "切换到浅色主题" } else { "切换到暗色主题" }).clicked() {
                self.dark = !self.dark;
                self.ui_state.theme = if self.dark { "dark".into() } else { "light".into() };
                let _ = save_ui_state(&self.home, &self.ui_state);
            }
            if ui.button("启动/重启守护").clicked() {
                self.job_running = Some("restart");
                self.job_log.push("正在启动/重启守护服务…".into());
                spawn_restart_daemon(self.tx.clone(), self.home.clone(), self.exe_dir.clone(), self.cfg.clone());
            }
            if ui.button("打开诊断仪表盘").clicked() {
                let url = format!("{}/", api_base(&self.cfg));
                let _ = Command::new("cmd").args(["/C", "start", "", &url]).spawn();
            }
            ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                ui.label(theme::muted(format!("Rust · v{}", crate::config::APP_VERSION)));
                ui.label(theme::muted(format!("端口 {}", self.cfg.listen_port)));
            });
        });
    }

    fn ui_overview(&mut self, ui: &mut Ui) {
        let (status, err) = self.poll_status();
        section_title(ui, "概览", "实时状态来自本机守护服务；每 1 秒刷新一次。");
        toast_show(self, ui);
        let Some(s) = status else {
            ui.add_space(12.0);
            card(ui, |ui| {
                ui.label(RichText::new("守护服务当前未运行").size(18.0).color(theme::AMBER));
                ui.label(theme::muted(err.unwrap_or_else(|| "无法连接状态端点".into())));
                if ui.button("启动守护服务").clicked() {
                    self.job_running = Some("restart");
                    self.job_log.push("正在启动守护服务…".into());
                    spawn_restart_daemon(self.tx.clone(), self.home.clone(), self.exe_dir.clone(), self.cfg.clone());
                }
                ui.label(theme::muted("首次设置完成后会自动启动；也可以点上面的按钮。"));
            });
            job_log_show(self, ui, 160.0);
            return;
        };
        let g = s.gpu.as_ref();
        ui.horizontal_wrapped(|ui| {
            stat_card(ui, "游戏模式", if s.gaming.active { "游戏中" } else { "未游戏" }, if s.gaming.active { theme::RED } else { theme::GREEN },
                if s.gaming.source.is_empty() { "按识别策略自动判断".into() } else { format!("{} · {}", s.gaming.source, s.gaming.reason) });
            stat_card(ui, "显卡显存", &format!("{:.1} / {:.1} GiB", g.map(|x| x.used_gib).unwrap_or(0.0), g.map(|x| x.total_gib).unwrap_or(0.0)), theme::TEXT,
                g.map(|x| format!("空闲 {:.1} GiB · 利用率 {}% · {:.0}°C · {} W", x.free_gib, x.utilization_pct.unwrap_or(0.0), x.temperature_c.unwrap_or(0.0), x.power_w.unwrap_or(0.0))).unwrap_or_else(|| "无法读取 nvidia-smi".into()));
            if let Some(m) = s.loaded.first() {
                stat_card(ui, "当前已加载模型", &format!("{} · {}", m.name, m.tier.as_deref().unwrap_or("?")), theme::CYAN,
                    format!("VRAM {:.2} GiB · ctx {} · 闲置 {:.0}s / 剩余 {:.0}s", m.size_vram_gib.unwrap_or(0.0), m.context_length.unwrap_or(0), m.idle_seconds.unwrap_or(0.0), m.remaining_seconds.unwrap_or(0.0)));
            } else {
                stat_card(ui, "当前已加载模型", "无（空闲已卸载）", theme::MUTED, "有请求时自动启动；空闲超时自动卸载".into());
            }
            stat_card(ui, "请求队列", &format!("等待 {} · {}", s.queue.pending, if s.queue.busy { "处理中" } else { "空闲" }), theme::TEXT,
                format!("普通 TTL {}s · 游戏 TTL {}s", s.policy.ttl_normal_seconds, s.policy.ttl_gaming_seconds));
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button("立即卸载模型").clicked() { spawn_action(self.tx.clone(), self.cfg.clone(), "/admin/unload", serde_json::json!({}), "卸载模型"); }
            if ui.button("手动：游戏模式 ON").clicked() { spawn_action(self.tx.clone(), self.cfg.clone(), "/admin/game", serde_json::json!({"gaming": true}), "进入游戏模式"); }
            if ui.button("恢复自动检测").clicked() { spawn_action(self.tx.clone(), self.cfg.clone(), "/admin/game", serde_json::json!({"gaming": null}), "恢复自动检测"); }
            if ui.button("强制 OFF").clicked() { spawn_action(self.tx.clone(), self.cfg.clone(), "/admin/game", serde_json::json!({"gaming": false}), "强制普通模式"); }
        });
        ui.add_space(8.0);
        ui.columns(2, |cols| {
            card(&mut cols[0], |ui| {
                ui.label(RichText::new("识别证据").strong());
                ui.label(theme::muted(format!("策略：{}（{}）", preset_label(&self.cfg.detection.preset), self.cfg.detection.preset)));
                ui.label(theme::muted(format!("当前触发来源：{}", if s.gaming.source.is_empty() { "无（未进入游戏模式）" } else { &s.gaming.source })));
                let names: Vec<String> = s.gaming.detected.iter().map(|g| format!("{} (PID {})", g.name, g.pid)).collect();
                ui.label(format!("游戏进程：{}", if names.is_empty() { "未匹配到".into() } else { names.join("、") }));
                if let Some(f) = &s.gaming.foreground {
                    ui.label(format!("前台窗口：{} · {} · 覆盖 {:.0}% · {}", f.process_name, f.title, f.coverage_pct, if f.fullscreen_eligible { "全屏候选" } else { "非候选" }));
                } else { ui.label("前台窗口：无/不可读"); }
                ui.label(format!("全屏确认计数：{} · GPU 单信号计数：{} · GPU 利用率：{} · 自身推理冷却：{:.0}s", s.gaming.fullscreen_samples, s.gaming.gpu_only_samples, s.gaming.gpu_utilization_pct.map(|x| format!("{x:.0}%")).unwrap_or("—".into()), s.gaming.cooldown_remaining_seconds));
                if let Some(ov) = s.gaming.override_value { ui.label(RichText::new(format!("手动覆盖：{}", if ov { "强制游戏模式" } else { "强制普通模式" })).color(theme::AMBER)); }
                ui.label(theme::muted(format!("自动识别预设：{}", s.gaming.reason)));
            });
            card(&mut cols[1], |ui| {
                ui.label(RichText::new("自动选模").strong());
                ui.label(format!("下次 auto：{}", s.policy.next_auto_candidates.join(" → ")));
                ui.label(theme::muted(&s.policy.next_auto_reason));
                ui.label(format!("阈值：9B ≥ {:.1} GiB 可用；4B ≥ {:.1} GiB 可用（含将卸载模型的 VRAM）", s.policy.quality_min_available_gib, s.policy.balanced_min_available_gib));
                if let Some(sel) = &s.last_selection {
                    ui.add_space(4.0);
                    ui.label(format!("上次请求：{} → {} ({})", sel.requested_model, sel.model, sel.tier));
                    ui.label(theme::muted(format!("加载 {:.1}s · 排队 {:.1}s · 选择原因：{}", sel.load_seconds, sel.queue_wait_seconds, sel.reason)));
                }
                ui.label(theme::muted(format!("统计：接收 {} · 完成 {} · 失败 {} · 加载失败 {} · 空闲卸载 {}", s.stats["requests_received"], s.stats["requests_completed"], s.stats["requests_failed"], s.stats["load_failures"], s.stats["idle_unloads"])));
            });
        });
        ui.add_space(8.0);
        ui.label(theme::muted(format!("OpenAI 兼容地址 http://127.0.0.1:{}/v1 · 模型名 auto · 守护 pid {} · 后端 {}", s.listen.rsplit(':').next().unwrap_or(""), s.pid, s.backend_mode)));
        job_log_show(self, ui, 120.0);
    }

    fn ui_detection(&mut self, ui: &mut Ui) {
        section_title(ui, "游戏识别", "当前只靠进程规则会漏判新游戏；均衡策略用全屏 + GPU 持续占用确认补充。所有改动都需要点击底部的‘保存并应用’。");
        toast_show(self, ui);
        card(ui, |ui| { self.draw_strategy_widgets(ui); });
        ui.add_space(8.0);
        card(ui, |ui| {
            ui.label(RichText::new("游戏目录与进程").strong());
            ui.label(theme::muted("首次使用会自动扫描；你也可以随时重新扫描。勾选会加入监控，取消现有目录会移除。"));
            self.draw_scan_panel(ui, true);
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("保存并应用（重启守护）").clicked() { self.save_and_restart(); }
            if ui.button("重新加载已保存配置").clicked() {
                match load_config(&self.home) { Ok(c) => { self.cfg = c; self.sync_text_fields(); self.scan.result = None; self.notify("已重新载入配置", false); }, Err(e) => self.notify(format!("读取配置失败：{e}"), true) }
            }
            if self.job_running.is_some() { ui.spinner(); ui.label(theme::muted("后台任务运行中…")); }
        });
        job_log_show(self, ui, 120.0);
    }

    fn ui_backend(&mut self, ui: &mut Ui) {
        section_title(ui, "模型与后端", "Ollama 与 llama.cpp 由守护进程完整托管；LM Studio / Jan / KoboldCpp / vLLM / LocalAI 通过外部 OpenAI 兼容入口接入。");
        toast_show(self, ui);
        card(ui, |ui| {
            ui.label(RichText::new("当前推理后端").strong());
            egui::ComboBox::from_id_salt("backend_mode")
                .selected_text(match self.cfg.backend_mode() { "ollama" => "Ollama（完整托管、推荐）", "llama_cpp" => "llama.cpp · llama-server（完整托管）", "external_openai" => "外部 OpenAI 兼容服务", _ => "Ollama" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.cfg.backend_mode, "ollama".into(), "Ollama（完整托管、推荐）");
                    ui.selectable_value(&mut self.cfg.backend_mode, "llama_cpp".into(), "llama.cpp · llama-server（完整托管）");
                    ui.selectable_value(&mut self.cfg.backend_mode, "external_openai".into(), "外部 OpenAI 兼容服务");
                });
            ui.add_space(4.0);
            match self.cfg.backend_mode() {
                "ollama" => {
                    let detected = self.cfg.resolve_ollama_exe();
                    ui.label(match &detected { Some(p) => format!("已检测到：{}", p.display()), None => "未检测到 Ollama：可到‘安装与修复’一键安装".into() });
                    ui.horizontal(|ui| {
                        ui.label("ollama.exe 路径（留空自动检测）");
                        ui.add(egui::TextEdit::singleline(&mut self.cfg.upstream.ollama_exe).desired_width(420.0).hint_text("留空 = 自动探测"));
                    });
                    ui.label(theme::muted(format!("私有上游 {} · 模型目录（留空用 Ollama 默认）：{}", self.cfg.upstream_url(), if self.cfg.upstream.models_dir.is_empty() { "默认" } else { &self.cfg.upstream.models_dir })));
                    for tier in ["quality", "balanced", "cpu"] {
                        let s = self.cfg.model(tier).unwrap();
                        ui.label(format!("{}：{}  ·  {}  ·  ctx {}  ·  {}", tier, s.name, if s.gpu { "GPU" } else { "CPU only" }, s.num_ctx, if tier == "quality" { "高质量" } else if tier == "balanced" { "均衡" } else { "游戏/显存不足时" }));
                    }
                }
                "llama_cpp" => {
                    ui.label(theme::muted("需要自备 llama-server.exe（llama.cpp Windows CUDA/Vulkan 发行版）和每个档位的 GGUF 文件路径。守护进程会按需启动/结束 llama-server。"));
                    ui.horizontal(|ui| {
                        ui.label("llama-server.exe");
                        ui.add(egui::TextEdit::singleline(&mut self.cfg.llama_cpp.server_exe).desired_width(520.0).hint_text("例如 D:\\llama.cpp\\llama-server.exe"));
                        if ui.button("选择…").clicked() {
                            if let Some(p) = rfd::FileDialog::new().add_filter("exe", &["exe"]).pick_file() { self.cfg.llama_cpp.server_exe = p.to_string_lossy().to_string(); }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("监听"); ui.label(&self.cfg.llama_cpp.host);
                        ui.label("端口"); ui.add(egui::DragValue::new(&mut self.cfg.llama_cpp.port).range(1024..=65535));
                        ui.label(format!("状态：{}", if self.cfg.resolve_llama_server_exe().is_some() { "已找到 llama-server" } else { "未找到" }));
                    });
                    for tier in ["quality", "balanced", "cpu"] {
                        ui.horizontal(|ui| {
                            ui.label(format!("{tier} GGUF"));
                            let entry = self.cfg.llama_cpp.tiers.entry(tier.to_string()).or_default();
                            ui.add(egui::TextEdit::singleline(&mut entry.model_path).desired_width(480.0).hint_text("选择 .gguf 模型文件"));
                            if ui.button("选择…").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("GGUF", &["gguf"]).pick_file() { entry.model_path = p.to_string_lossy().to_string(); }
                            }
                        });
                    }
                    ui.label(theme::muted("启动参数由守护进程生成：-m <GGUF> --host <host> --port <port> -c <num_ctx>；GPU 档用 -ngl 99，CPU 档用 -ngl 0。"));
                }
                "external_openai" => {
                    ui.label(theme::muted("用于已经自行运行的 OpenAI 兼容服务。可提供启动/停止命令让守护进程在游戏时停止、下次请求时启动；不提供命令则不会自动换出显存。"));
                    ui.label("可选预设：");
                    ui.horizontal_wrapped(|ui| {
                        for (name, url, key, start, stop) in [
                            ("LM Studio", "http://127.0.0.1:1234/v1", "lm-studio", "lms server start", "lms unload --all"),
                            ("Jan", "http://127.0.0.1:6767/v1", "local", "", ""),
                            ("KoboldCpp", "http://127.0.0.1:5001/v1", "local", "", ""),
                            ("vLLM (WSL2)", "http://127.0.0.1:8000/v1", "local", "", ""),
                            ("LocalAI", "http://127.0.0.1:8080/v1", "local", "", ""),
                        ] {
                            if ui.button(name).clicked() {
                                self.cfg.external_openai.base_url = url.into();
                                self.cfg.external_openai.api_key = key.into();
                                if !start.is_empty() { self.cfg.external_openai.start_command = start.into(); }
                                if !stop.is_empty() { self.cfg.external_openai.stop_command = stop.into(); }
                            }
                        }
                    });
                    egui::Grid::new("external_fields").num_columns(2).spacing([14.0, 8.0]).show(ui, |ui| {
                        ui.label("Base URL"); ui.add(egui::TextEdit::singleline(&mut self.cfg.external_openai.base_url).desired_width(520.0)); ui.end_row();
                        ui.label("API Key"); ui.add(egui::TextEdit::singleline(&mut self.cfg.external_openai.api_key).desired_width(520.0)); ui.end_row();
                        ui.label("模型 ID（留空取 /v1/models 第一个）"); ui.add(egui::TextEdit::singleline(&mut self.cfg.external_openai.model).desired_width(520.0)); ui.end_row();
                        ui.label("启动命令（可留空）"); ui.add(egui::TextEdit::singleline(&mut self.cfg.external_openai.start_command).desired_width(520.0).hint_text("例如 lms server start")); ui.end_row();
                        ui.label("停止命令（可留空）"); ui.add(egui::TextEdit::singleline(&mut self.cfg.external_openai.stop_command).desired_width(520.0).hint_text("例如 lms unload --all")); ui.end_row();
                    });
                }
                _ => {}
            }
        });
        ui.add_space(8.0);
        card(ui, |ui| {
            ui.label(RichText::new("资源与超时策略").strong());
            egui::Grid::new("resource_policy").num_columns(3).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("9B 可用显存阈值"); ui.add(egui::DragValue::new(&mut self.cfg.policy.quality_min_available_gib).range(0.0..=64.0).speed(0.1).suffix(" GiB")); ui.end_row();
                ui.label("4B 可用显存阈值"); ui.add(egui::DragValue::new(&mut self.cfg.policy.balanced_min_available_gib).range(0.0..=64.0).speed(0.1).suffix(" GiB")); ui.end_row();
                ui.label("普通空闲卸载 TTL"); ui.add(egui::DragValue::new(&mut self.cfg.ttl.normal_idle_seconds).range(10..=86400).speed(10).suffix(" 秒")); ui.end_row();
                ui.label("游戏空闲卸载 TTL"); ui.add(egui::DragValue::new(&mut self.cfg.ttl.gaming_idle_seconds).range(5..=86400).speed(5).suffix(" 秒")); ui.end_row();
                ui.label("最多排队请求数"); ui.add(egui::DragValue::new(&mut self.cfg.queue.max_pending).range(1..=1024).speed(1)); ui.end_row();
            });
        });
        ui.add_space(8.0);
        card(ui, |ui| {
            ui.label(RichText::new("其他本地 LLM 工具/服务一览").strong());
            ui.label(theme::muted("点击展开查看接入方式与说明；“已检测”表示找到了对应可执行文件。"));
            let catalog = tools::tool_catalog(&self.cfg);
            for t in catalog {
                let title = format!("{}  ·  {}", t.name, if t.detected { "已检测到" } else { "未检测到" });
                ui.collapsing(title, |ui| {
                    ui.label(&t.description);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(theme::muted(&t.integration));
                    });
                    ui.label(theme::muted(format!("默认地址：{}  ·  官网：{}", t.base_url, t.homepage)));
                    if let Some(p) = &t.detected_path { ui.label(theme::muted(format!("路径：{p}"))); }
                    ui.label(theme::muted(&t.notes));
                });
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("保存并应用（重启守护）").clicked() { self.save_and_restart(); }
            if ui.button("重新载入已保存配置").clicked() {
                if let Ok(c) = load_config(&self.home) { self.cfg = c; self.sync_text_fields(); self.notify("已重新载入", false); }
            }
            if self.job_running.is_some() { ui.spinner(); ui.label(theme::muted("后台任务运行中…")); }
        });
        job_log_show(self, ui, 120.0);
    }

    fn ui_install(&mut self, ui: &mut Ui) {
        section_title(ui, "安装与修复", "可选择是否让前台程序安装 Ollama 并部署推荐模型；已有模型会跳过下载。");
        toast_show(self, ui);
        card(ui, |ui| {
            ui.label(RichText::new("Ollama 与推荐模型").strong());
            match self.cfg.resolve_ollama_exe() {
                Some(p) => { ui.label(RichText::new(format!("✔ 已安装：{}", p.display())).color(theme::GREEN)); }
                None => { ui.label(RichText::new("未检测到 Ollama").color(theme::AMBER)); }
            }
            ui.label(theme::muted(format!("当前配置中保存的模型：质量 {} ｜ 均衡 {} ｜ 游戏/CPU {}", self.cfg.models.quality.name, self.cfg.models.balanced.name, self.cfg.models.cpu.name)));
            ui.label(theme::muted("方案名称仅表示场景倾向；下方“实际使用的模型”三个下拉是唯一生效来源。改动会立即保存到配置，重启守护后生效。"));
            ui.add_space(6.0);
            self.draw_model_recommendations(ui, true, true);
            ui.add_space(8.0);
            let busy = self.job_running.is_some();
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(!busy, egui::Button::new("应用所选方案并重启守护")).clicked() {
                    if self.apply_current_plan() {
                        let label = plan_title(&self.current_plan());
                        if let Err(e) = save_config(&self.home, &self.cfg) {
                            self.notify(format!("保存配置失败：{e}"), true);
                        } else if let Err(e) = save_ui_state(&self.home, &self.ui_state) {
                            self.notify(format!("保存界面状态失败：{e}"), true);
                        } else {
                            self.job_running = Some("restart");
                            self.job_log.push(format!("已应用方案：{label}"));
                            spawn_restart_daemon(self.tx.clone(), self.home.clone(), self.exe_dir.clone(), self.cfg.clone());
                            self.notify(format!("已应用方案并重启守护：{label}"), false);
                        }
                    }
                }
                if ui.add_enabled(!busy, egui::Button::new("安装 / 修复 Ollama")).clicked() {
                    self.job_running = Some("setup"); self.job_log.clear(); self.job_log.push("正在安装/修复 Ollama…".into());
                    spawn_setup_job(self.tx.clone(), self.home.clone(), self.cfg.clone(), true, Vec::new());
                }
                if ui.add_enabled(!busy, egui::Button::new("部署推荐 + 所选模型")).clicked() {
                    let models = self.selected_downloads();
                    self.job_running = Some("setup"); self.job_log.clear();
                    self.job_log.push(format!("开始部署：{}", models.join("、")));
                    spawn_setup_job(self.tx.clone(), self.home.clone(), self.cfg.clone(), false, models);
                }
                if ui.add_enabled(!busy, egui::Button::new("一键：安装 Ollama + 部署所选")).clicked() {
                    let models = self.selected_downloads();
                    self.job_running = Some("setup"); self.job_log.clear();
                    self.job_log.push(format!("开始一键安装/部署：{}", models.join("、")));
                    spawn_setup_job(self.tx.clone(), self.home.clone(), self.cfg.clone(), true, models);
                }
            });
            ui.label(theme::muted("“应用所选方案”会更新三档模型与显存阈值并重启守护；“部署”只下载模型，不改配置。可以完全跳过此功能，使用其它后端。部署会使用现有的 11434 官方服务或临时启动 11436 私有服务。"));
        });
        ui.add_space(8.0);
        card(ui, |ui| {
            ui.label(RichText::new("登录自启动与守护服务").strong());
            ui.label(format!("计划任务：{}（LLM Guardian 守护服务 / LLM Guardian Tray 托盘）", if self.autostart_installed { "已安装" } else { "未安装或未检测到" }));
            ui.horizontal_wrapped(|ui| {
                if ui.button("注册 / 修复登录自启动").clicked() {
                    self.job_running = Some("autostart"); self.job_log.push("正在注册登录自启动…".into());
                    spawn_autostart_job(self.tx.clone(), self.home.clone());
                }
                if ui.button("启动 / 重启守护服务").clicked() {
                    self.job_running = Some("restart"); self.job_log.push("正在重启守护服务…".into());
                    spawn_restart_daemon(self.tx.clone(), self.home.clone(), self.exe_dir.clone(), self.cfg.clone());
                }
                if ui.button("打开配置目录").clicked() { let _ = Command::new("explorer.exe").arg(&self.home).spawn(); }
            });
            ui.label(theme::muted(format!("数据目录：{}", self.home.display())));
        });
        job_log_show(self, ui, 240.0);
    }

    fn ui_logs(&mut self, ui: &mut Ui) {
        section_title(ui, "日志", "logs/guardian.log 的最后 260 行（守护进程与托盘共用）。");
        toast_show(self, ui);
        let log_path = self.home.join("logs").join("guardian.log");
        let need = self.log_last_read.map(|t| t.elapsed() > Duration::from_secs(2)).unwrap_or(true);
        if need {
            self.log_text = read_log_tail(&log_path, 260);
            self.log_last_read = Some(Instant::now());
        }
        ui.horizontal(|ui| {
            if ui.button("立即刷新").clicked() { self.log_text = read_log_tail(&log_path, 260); self.log_last_read = Some(Instant::now()); }
            if ui.button("打开日志目录").clicked() { let _ = Command::new("explorer.exe").arg(self.home.join("logs")).spawn(); }
            ui.label(theme::muted(log_path.display().to_string()));
        });
        egui::Frame::new().fill(theme::BG).stroke(egui::Stroke::new(1.0, theme::BORDER)).corner_radius(egui::CornerRadius::same(10)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
            ScrollArea::vertical().id_salt("logs_page_scroll").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(self.log_text.clone()).monospace().size(12.0).color(if self.dark { theme::TEXT } else { Color32::from_rgb(15, 23, 42) })).wrap());
            });
        });
        ui.add_space(6.0);
        ui.label(theme::muted("当前后台任务输出："));
        job_log_show(self, ui, 150.0);
    }
}

fn job_log_show(app: &mut App, ui: &mut Ui, max_height: f32) {
    if app.job_log.is_empty() && app.job_running.is_none() { return; }
    ui.add_space(8.0);
    egui::Frame::new().fill(theme::PANEL).stroke(egui::Stroke::new(1.0, theme::BORDER)).corner_radius(egui::CornerRadius::same(10)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("后台任务日志").strong());
            if let Some(kind) = app.job_running { ui.spinner(); ui.label(theme::muted(format!("运行中：{kind}"))); }
            if !app.job_log.is_empty() && app.job_running.is_none() {
                if ui.small_button("清除").clicked() { app.job_log.clear(); }
            }
        });
        ScrollArea::vertical().id_salt("job_log_scroll").max_height(max_height).stick_to_bottom(true).show(ui, |ui| {
            for line in app.job_log.iter().rev().take(80) {
                ui.add(egui::Label::new(RichText::new(line).monospace().size(12.0).color(theme::MUTED)).wrap());
            }
        });
    });
}

fn stat_card(ui: &mut Ui, title: &str, value: &str, color: Color32, subtitle: String) {
    ui.scope(|ui| {
        ui.set_width(212.0);
        theme::dark_card().show(ui, |ui| {
            ui.set_width(184.0);
            ui.label(theme::muted(title));
            ui.label(RichText::new(value).size(19.0).strong().color(color));
            ui.add_space(2.0);
            ui.label(RichText::new(subtitle).size(12.0).color(theme::MUTED));
        });
    });
}

impl eframe::App for App {
    fn ui(&mut self, root_ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root_ui.ctx().clone();
        theme::apply(&ctx, self.dark);
        self.handle_messages();
        if let Some(tray) = self.tray.as_mut() {
            tray.ensure_native_icon();
        }
        self.handle_tray(&ctx);
        if SHOW_REQUESTED.swap(false, Ordering::SeqCst) && !self.main_visible {
            self.show_main(&ctx);
        }
        if QUIT_REQUESTED.swap(false, Ordering::SeqCst) && !self.quit_requested {
            self.quit_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.first_frame {
            self.first_frame = false;
            #[cfg(windows)]
            apply_main_window_icon();
            if !self.main_visible { self.hide_to_tray(&ctx); }
        }
        // window close -> park in tray unless the user explicitly chose Quit.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(&ctx);
            if self.toast.is_none() { self.notify("已隐藏到系统托盘；右键托盘图标可重新打开。", false); }
        }
        if let Some(mut wiz) = self.wizard.take() {
            self.draw_wizard(root_ui, &mut wiz);
            if wiz.finished {
                if let Err(e) = self.finish_onboarding(&ctx) {
                    logger::warn(format!("finish_onboarding failed: {e}"));
                    self.notify(e, true);
                    wiz.finished = false;
                    self.wizard = Some(wiz);
                }
            } else { self.wizard = Some(wiz); }
        } else {
            self.draw_sidebar(root_ui);
            let frame = egui::Frame::new().fill(if self.dark { theme::BG } else { Color32::from_rgb(244, 247, 252) }).inner_margin(egui::Margin::same(22));
            egui::CentralPanel::default().frame(frame).show(root_ui, |ui| {
                ScrollArea::vertical().id_salt("main_page_scroll").auto_shrink([false, false]).show(ui, |ui| {
                    match self.page {
                        Page::Overview => self.ui_overview(ui),
                        Page::Detection => self.ui_detection(ui),
                        Page::Backend => self.ui_backend(ui),
                        Page::Install => self.ui_install(ui),
                        Page::Logs => self.ui_logs(ui),
                    }
                    ui.add_space(24.0);
                });
            });
        }
        ctx.request_repaint_after(Duration::from_millis(800));
    }
}

fn option_label(options: &[(String, String)], id: &str) -> String {
    options.iter()
        .find(|(x, _)| x == id)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| id.to_string())
}

/// The UI shows only a role/scenario title for a plan; the concrete models are
/// always the three selectors under "实际使用的模型（唯一生效来源）".
fn plan_title(p: &models::Plan) -> String {
    p.label.split('：').next().unwrap_or(&p.label).trim().to_string()
}
