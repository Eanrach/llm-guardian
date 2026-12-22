//! Windows logon autostart: two per-user Scheduled Tasks (daemon + tray UI).
//! Implemented by generating a PowerShell script and invoking the built-in
//! Windows PowerShell; the app itself stays pure Rust.

use std::path::Path;
use std::process::Command;

pub const DAEMON_TASK: &str = "LLM Guardian";
pub const TRAY_TASK: &str = "LLM Guardian Tray";

/// Written by the installer after it successfully registered autostart. The
/// wizard trusts this marker so it does not need Task Scheduler/registry
/// permissions again from a possibly restricted UI process.
pub fn mark_installed(home: &Path, mechanism: &str) {
    let dir = home.join("state");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("autostart.json"), format!("{{\"installed\":true,\"mechanism\":\"{mechanism}\"}}"));
}

pub fn marker_installed(home: &Path) -> bool {
    std::fs::read_to_string(home.join("state").join("autostart.json"))
        .map(|s| s.contains("\"installed\":true"))
        .unwrap_or(false)
}

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x08000000;

fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn run_powershell(script: &str, scratch_home: Option<&Path>) -> Result<String, String> {
    let dir = match scratch_home {
        Some(h) => {
            let d = h.join("logs");
            let _ = std::fs::create_dir_all(&d);
            d
        }
        None => std::env::temp_dir(),
    };
    let path = dir.join(format!("llmguardian_autostart_{}.ps1", std::process::id()));
    std::fs::write(&path, script.as_bytes()).map_err(|e| format!("write temp ps1: {e}"))?;
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&path);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().map_err(|e| format!("run powershell: {e}"))?;
    let _ = std::fs::remove_file(&path);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() {
        return Err(format!("powershell failed ({}) {}", out.status, stderr.trim()));
    }
    Ok(stdout)
}

/// Register (or update) the daemon and tray tasks for logon. The tray task
/// uses `--tray` so normal logons are silent in the notification area.
pub fn install_autostart(home: &Path, daemon_exe: &Path, tray_exe: &Path) -> Result<String, String> {
    let home_s = home.to_string_lossy().to_string();
    let daemon_s = daemon_exe.to_string_lossy().to_string();
    let tray_s = tray_exe.to_string_lossy().to_string();
    let workdir = daemon_exe.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    // `-Execute` already names the executable; only pass switches as arguments.
    let daemon_args = format!("--home \"{}\"", home_s);
    let tray_args = format!("--tray --home \"{}\"", home_s);
    let script = format!(r#"
$ErrorActionPreference = 'Stop'
Import-Module ScheduledTasks -ErrorAction Stop
$uid = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
function Register-One([string]$TaskName, [string]$Exe, [string]$ArgLine, [string]$WorkDir, [string]$Desc) {{
    $action = New-ScheduledTaskAction -Execute $Exe -Argument $ArgLine -WorkingDirectory $WorkDir
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $uid
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
    $principal = New-ScheduledTaskPrincipal -UserId $uid -LogonType Interactive -RunLevel Limited
    Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $trigger -Settings $settings -Principal $principal -Description $Desc -Force | Out-Null
}}
Register-One {daemon_task} {daemon_exe} {daemon_args} {workdir} 'LLM Guardian daemon - local LLM proxy and game-aware VRAM guard'
Register-One {tray_task} {tray_exe} {tray_args} {workdir} 'LLM Guardian tray front-end - dark control panel'
try {{ Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'LLMGuardian' -ErrorAction SilentlyContinue }} catch {{}}
Write-Output 'autostart installed'
"#,
        daemon_task = ps_quote(DAEMON_TASK),
        tray_task = ps_quote(TRAY_TASK),
        daemon_exe = ps_quote(&daemon_s),
        tray_exe = ps_quote(&tray_s),
        daemon_args = ps_quote(&daemon_args),
        tray_args = ps_quote(&tray_args),
        workdir = ps_quote(&workdir),
    );
    match run_powershell(&script, Some(home)) {
        Ok(_) => {
            // Clean up any fallback values from an earlier attempt.
            let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", "LLMGuardianDaemon", "/f"]).output();
            let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", "LLMGuardianTray", "/f"]).output();
            let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", "LLMGuardian", "/f"]).output();
            mark_installed(home, "scheduled_task");
            Ok("scheduled_task".into())
        }
        Err(task_err) => {
            crate::logger::warn(format!("Scheduled Task registration failed ({task_err}); falling back to HKCU Run"));
            let daemon_run = format!("\"{daemon_s}\" --home \"{home_s}\"");
            let tray_run = format!("\"{tray_s}\" --tray --home \"{home_s}\"");
            add_run_value("LLMGuardianDaemon", &daemon_run)?;
            add_run_value("LLMGuardianTray", &tray_run)?;
            mark_installed(home, "run_key");
            Ok("run_key".into())
        }
    }
}

const RUN_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";

fn add_run_value(name: &str, value: &str) -> Result<(), String> {
    let mut cmd = Command::new("reg.exe");
    cmd.args(["add", RUN_KEY, "/v", name, "/t", "REG_SZ", "/d", value, "/f"]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().map_err(|e| format!("run reg add: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("reg add {name} failed: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

pub fn remove_autostart() -> Result<(), String> {
    let script = format!(r#"
Import-Module ScheduledTasks -ErrorAction SilentlyContinue
foreach ($n in @({}, {})) {{
    try {{ Unregister-ScheduledTask -TaskName $n -Confirm:$false -ErrorAction SilentlyContinue }} catch {{}}
}}
try {{ Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'LLMGuardian' -ErrorAction SilentlyContinue }} catch {{}}
Write-Output 'autostart removed'
"#, ps_quote(DAEMON_TASK), ps_quote(TRAY_TASK));
    run_powershell(&script, None)?;
    for name in ["LLMGuardianDaemon", "LLMGuardianTray", "LLMGuardian"] {
        let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", name, "/f"]).output();
    }
    Ok(())
}

pub fn tasks_installed() -> bool {
    let mut cmd = Command::new("schtasks.exe");
    cmd.args(["/Query", "/TN", DAEMON_TASK]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let ok1 = cmd.output().map(|o| o.status.success()).unwrap_or(false);
    let mut cmd2 = Command::new("schtasks.exe");
    cmd2.args(["/Query", "/TN", TRAY_TASK]);
    #[cfg(windows)]
    cmd2.creation_flags(CREATE_NO_WINDOW);
    let ok2 = cmd2.output().map(|o| o.status.success()).unwrap_or(false);
    if ok1 && ok2 { return true; }
    // Fallback mode: both HKCU Run values exist.
    let mut r1 = Command::new("reg.exe");
    r1.args(["query", RUN_KEY, "/v", "LLMGuardianDaemon"]);
    #[cfg(windows)]
    r1.creation_flags(CREATE_NO_WINDOW);
    let run1 = r1.output().map(|o| o.status.success()).unwrap_or(false);
    let mut r2 = Command::new("reg.exe");
    r2.args(["query", RUN_KEY, "/v", "LLMGuardianTray"]);
    #[cfg(windows)]
    r2.creation_flags(CREATE_NO_WINDOW);
    let run2 = r2.output().map(|o| o.status.success()).unwrap_or(false);
    run1 && run2
}
