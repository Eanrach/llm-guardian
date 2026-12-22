#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

fn parse_home() -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--home" && i + 1 < args.len() {
            return Some(PathBuf::from(&args[i + 1]));
        }
        i += 1;
    }
    None
}

fn main() {
    let home = llm_guardian::config::app_home(parse_home().as_deref().and_then(|p| p.to_str()));
    llm_guardian::logger::init(&home);
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            llm_guardian::logger::error(format!("failed to create tokio runtime: {e}"));
            return;
        }
    };
    let result = rt.block_on(llm_guardian::daemon::run_daemon(home.clone()));
    if let Err(e) = result {
        llm_guardian::logger::error(format!("daemon exited with error: {e:#}"));
    }
}
