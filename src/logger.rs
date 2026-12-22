//! Tiny append-only file logger shared by daemon and tray UI.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

struct LogState {
    file: Option<File>,
    path: PathBuf,
}

static LOG: OnceLock<Mutex<LogState>> = OnceLock::new();

pub fn init(home: &Path) {
    let dir = home.join("logs");
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("guardian.log");
    rotate_if_big(&path);
    let file = OpenOptions::new().create(true).append(true).open(&path).ok();
    let state = LogState { file, path };
    let _ = LOG.set(Mutex::new(state));
}

fn rotate_if_big(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() > 8 * 1024 * 1024 {
            let old = path.with_extension("log.old");
            let _ = fs::rename(path, old);
        }
    }
}

pub fn log_path(home: &Path) -> PathBuf {
    home.join("logs").join("guardian.log")
}

fn write_line(level: &str, msg: &str) {
    let line = format!("{} {} [{}] {}\n", crate::util::local_timestamp(), level, std::process::id(), msg);
    let in_debug = cfg!(debug_assertions) && std::env::var("LLM_GUARDIAN_QUIET").is_err();
    if in_debug {
        eprint!("{line}");
    }
    if let Some(lock) = LOG.get() {
        if let Ok(mut state) = lock.lock() {
            if let Some(file) = state.file.as_mut() {
                let _ = file.write_all(line.as_bytes());
                let _ = file.flush();
            }
        }
    } else if let Ok(mut file) = OpenOptions::new().create(true).append(true).open("guardian.log") {
        let _ = file.write_all(line.as_bytes());
    }
}

pub fn info<S: AsRef<str>>(msg: S) { write_line("INFO ", msg.as_ref()); }
pub fn warn<S: AsRef<str>>(msg: S) { write_line("WARN ", msg.as_ref()); }
pub fn error<S: AsRef<str>>(msg: S) { write_line("ERROR", msg.as_ref()); }
