// Compile the Windows icon resource and link it into the executables so
// Explorer / the taskbar / Alt+Tab use the LLM Guardian shield instead of the
// generic default application icon. If rc.exe is unavailable we leave a
// warning and rely on the runtime WM_SETICON fallback in the UI.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    if let Ok(rc) = env::var("RC") {
        let p = PathBuf::from(rc);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    // vcvars may not put rc.exe on PATH; use the Windows SDK env vars.
    if let Ok(sdk) = env::var("WindowsSdkDir") {
        let version = env::var("WindowsSDKVersion").unwrap_or_default();
        let p = Path::new(&sdk)
            .join("bin")
            .join(version.trim_end_matches('\\'))
            .join("x64")
            .join("rc.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    // Last resort: scan the standard Windows Kits directory and pick the newest x64 rc.exe.
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(kits).ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("x64").join("rc.exe").is_file())
        .collect();
    versions.sort();
    versions.pop().map(|p| p.join("x64").join("rc.exe"))
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let resources = manifest.join("resources");
    let rc_file = resources.join("app.rc");
    let ico_file = resources.join("llmguardian.ico");
    println!("cargo:rerun-if-changed={}", rc_file.display());
    println!("cargo:rerun-if-changed={}", ico_file.display());

    let Some(rc) = find_rc() else {
        println!("cargo:warning=rc.exe not found; exe icon resource was skipped (runtime WM_SETICON still applies)");
        return;
    };
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let out_res = out_dir.join("llmguardian_icon.res");
    let status = Command::new(&rc)
        .current_dir(&resources)
        .args(["/nologo", "/fo"])
        .arg(&out_res)
        .arg("app.rc")
        .status();
    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={}", out_res.display());
        }
        Ok(s) => println!("cargo:warning=rc.exe exited with {s}; exe icon resource was skipped"),
        Err(e) => println!("cargo:warning=failed to run rc.exe ({e}); exe icon resource was skipped"),
    }
}
