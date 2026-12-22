#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use llm_guardian::config::app_home;
use llm_guardian::ui::{run_ui, StartMode};

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = if args.iter().any(|a| a == "--first-run") {
        StartMode::FirstRun
    } else if args.iter().any(|a| a == "--tray") {
        StartMode::Tray
    } else {
        StartMode::Open
    };
    let home_override = arg_value(&args, "--home");
    let home_for_error = app_home(home_override.as_deref());
    llm_guardian::logger::init(&home_for_error);
    if let Err(e) = run_ui(home_override, mode) {
        llm_guardian::logger::error(format!("tray UI exited with error: {e}"));
        let _ = rfd::MessageDialog::new()
            .set_title("LLM Guardian")
            .set_description(format!("LLM Guardian 无法启动界面：\n{e}\n\n日志：{}", home_for_error.join("logs").join("guardian.log").display()))
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}
