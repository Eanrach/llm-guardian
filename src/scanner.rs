//! Game directory discovery / first-run scan.
//!
//! Sources: existing configured dirs, Steam manifests + libraryfolders.vdf,
//! Epic Games manifests, and a shallow heuristic scan of common game folders
//! on fixed drives. The scan never changes config; the front-end lets the
//! player review and tick what to monitor.

use crate::config::Config;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ScanCandidate {
    pub path: String,
    pub name: String,
    pub source: String,
    pub selected: bool,
    pub monitored: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ScanResult {
    pub candidates: Vec<ScanCandidate>,
    pub steam_library_dirs: Vec<String>,
    pub steam_games: Vec<String>,
    pub scanned_at: String,
    pub notes: Vec<String>,
}

pub fn normalize_dir(path: &str) -> String {
    let p = Path::new(path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    let mut s = abs.to_string_lossy().replace('/', "\\");
    while s.ends_with('\\') { s.pop(); }
    format!("{}\\", s.to_lowercase())
}

pub fn discover_steam_libraries() -> Vec<PathBuf> {
    let mut libs: Vec<PathBuf> = Vec::new();
    let mut push_lib = |p: PathBuf| {
        if p.is_dir() {
            let key = p.to_string_lossy().to_lowercase();
            if !libs.iter().any(|x| x.to_string_lossy().to_lowercase() == key) {
                libs.push(p);
            }
        }
    };
    let mut steam_paths: Vec<PathBuf> = Vec::new();
    if let Some(s) = steam_path_from_registry() {
        steam_paths.push(PathBuf::from(s.replace('/', "\\")));
    }
    for env in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(v) = std::env::var(env) {
            let p = PathBuf::from(v).join("Steam");
            if p.is_dir() { steam_paths.push(p); }
        }
    }
    for steam in steam_paths {
        push_lib(steam.clone());
        let vdf = steam.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = fs::read_to_string(&vdf) {
            for raw in all_quoted_values_after(&text, "\"path\"") {
                push_lib(PathBuf::from(raw));
            }
        }
    }
    libs
}

/// Read HKCU\Software\Valve\Steam\SteamPath via the built-in reg.exe. This
/// avoids an extra registry crate so the build stays within the offline cache.
fn steam_path_from_registry() -> Option<String> {
    let mut cmd = std::process::Command::new("reg");
    cmd.args(["query", "HKCU\\Software\\Valve\\Steam", "/v", "SteamPath"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() { return None; }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if line.contains("SteamPath") {
            if let Some(pos) = line.find("REG_SZ") {
                let p = line[pos + "REG_SZ".len()..].trim();
                if !p.is_empty() { return Some(p.to_string()); }
            }
        }
    }
    None
}

pub fn discover_steam_common_dirs() -> Vec<String> {
    discover_steam_libraries()
        .into_iter()
        .map(|lib| lib.join("steamapps").join("common"))
        .filter(|p| p.is_dir())
        .map(|p| normalize_dir(&p.to_string_lossy()))
        .collect()
}

/// Steam games: (name, install path, library root)
pub fn discover_steam_games() -> Vec<(String, PathBuf)> {
    let mut games = Vec::new();
    for lib in discover_steam_libraries() {
        let steamapps = lib.join("steamapps");
        if let Ok(rd) = fs::read_dir(&steamapps) {
            for entry in rd.flatten() {
                let p = entry.path();
                let fname = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                if !(fname.starts_with("appmanifest_") && fname.ends_with(".acf")) { continue; }
                let Ok(text) = fs::read_to_string(&p) else { continue; };
                let name = quoted_value_after(&text, "\"name\"").unwrap_or_default();
                let dir = quoted_value_after(&text, "\"installdir\"").unwrap_or_default();
                if name.is_empty() || dir.is_empty() { continue; }
                let path = steamapps.join("common").join(dir);
                if path.is_dir() {
                    games.push((name, path));
                }
            }
        }
    }
    games.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    games
}

fn discover_epic_games() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Some(program_data) = std::env::var_os("ProgramData") else { return out; };
    let dir = PathBuf::from(program_data)
        .join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests");
    let Ok(rd) = fs::read_dir(&dir) else { return out; };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("item") { continue; }
        let Ok(text) = fs::read_to_string(&p) else { continue; };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue; };
        let name = v.get("DisplayName").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let loc = v.get("InstallLocation").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if !name.is_empty() && !loc.is_empty() && Path::new(&loc).is_dir() {
            out.push((name, PathBuf::from(loc)));
        }
    }
    out
}

fn quoted_value_after(text: &str, key: &str) -> Option<String> {
    let start = text.find(key)? + key.len();
    let rest = &text[start..];
    let first = rest.find('"')? + 1;
    let after = &rest[first..];
    let end = after.find('"')?;
    Some(after[..end].replace("\\\\", "\\"))
}

fn all_quoted_values_after(text: &str, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find(key) {
        let tail = &rest[pos + key.len()..];
        if let Some(first) = tail.find('"') {
            let after = &tail[first + 1..];
            if let Some(end) = after.find('"') {
                out.push(after[..end].replace("\\\\", "\\"));
                rest = &after[end + 1..];
                continue;
            }
        }
        break;
    }
    out
}

fn is_prefix_monitored(path: &str, monitored: &[String]) -> bool {
    let norm = normalize_dir(path);
    monitored.iter().any(|m| norm.starts_with(m))
}

fn has_exe_shallow(dir: &Path, depth: u32) -> bool {
    if depth == 0 { return false; }
    let Ok(rd) = fs::read_dir(dir) else { return false; };
    let mut subdirs = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.is_file() {
            if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                if ext.eq_ignore_ascii_case("exe") {
                    let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                    if !(n.contains("unins") || n.contains("crash") || n.contains("redist")
                        || n.contains("setup") || n.contains("vcredist") || n.contains("dxsetup")
                        || n.contains("helper")) {
                        return true;
                    }
                }
            }
        } else if p.is_dir() && depth > 1 {
            let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            if n != "redist" && n != "_commonredist" && n != "support" {
                subdirs.push(p);
            }
        }
    }
    for d in subdirs.into_iter().take(16) {
        if has_exe_shallow(&d, depth - 1) { return true; }
    }
    false
}

fn top_level_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for c in b'C'..=b'Z' {
        let root = format!("{}:\\", c as char);
        let rp = Path::new(&root);
        if !rp.is_dir() { continue; }
        let Ok(rd) = fs::read_dir(rp) else { continue; };
        for e in rd.flatten() {
            if e.path().is_dir() { out.push(e.path()); }
        }
    }
    out
}

/// Read-only scan. Returns candidates + informational Steam lists.
pub fn scan_games(cfg: &Config) -> ScanResult {
    let mut result = ScanResult { scanned_at: crate::util::local_timestamp(), ..Default::default() };
    let mut seen: HashSet<String> = HashSet::new();
    let mut monitored: Vec<String> = Vec::new();

    if cfg.game_watch.include_steam_libraries {
        result.steam_library_dirs = discover_steam_common_dirs();
        monitored.extend(result.steam_library_dirs.iter().cloned());
    }
    let mut steam_game_names: Vec<String> = discover_steam_games().into_iter().map(|(n, _)| n).collect();
    steam_game_names.sort();
    steam_game_names.dedup();
    result.steam_games = steam_game_names;

    for d in &cfg.game_watch.extra_dirs {
        if d.trim().is_empty() { continue; }
        let norm = normalize_dir(d);
        if !seen.insert(norm.clone()) { continue; }
        let exists = Path::new(d).is_dir();
        monitored.push(norm.clone());
        result.candidates.push(ScanCandidate {
            path: d.clone(),
            name: Path::new(d).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| d.clone()),
            source: "已配置".into(), selected: true, monitored: true,
            reason: if exists { "当前配置中".into() } else { "目录不存在".into() },
        });
    }

    for (name, path) in discover_epic_games() {
        let s = path.to_string_lossy().to_string();
        let norm = normalize_dir(&s);
        if seen.contains(&norm) || is_prefix_monitored(&s, &monitored) { continue; }
        seen.insert(norm);
        result.candidates.push(ScanCandidate {
            path: s, name, source: "Epic".into(), selected: true, monitored: false,
            reason: "Epic 清单".into(),
        });
    }

    // Shallow heuristic scan of common game folders.
    let mut added = 0usize;
    let scan = top_level_dirs();
    let system_names = ["windows", "program files", "program files (x86)", "programdata", "users",
        "$recycle.bin", "system volume information", "recovery", "perflogs", "config.msi", "msocache",
        "intel", "amd", "nvidia", "onedrive", "boot", "documents and settings"];
    let game_root_keywords = ["game", "steam", "epic", "wegame", "riot", "battle.net", "blizzard", "xbox"];
    for dir in &scan {
        let lname = dir.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if system_names.contains(&lname.as_str()) { continue; }
        let is_game_root = game_root_keywords.iter().any(|k| lname == *k || lname == format!("{k}s")
            || lname.ends_with("games") || lname == format!("{k}library"));
        if is_game_root {
            let mut children = Vec::new();
            if let Ok(rd) = fs::read_dir(dir) {
                for e in rd.flatten() { if e.path().is_dir() { children.push(e.path()); } }
            }
            for child in children.into_iter().take(80) {
                if added >= 80 { break; }
                let s = child.to_string_lossy().to_string();
                let norm = normalize_dir(&s);
                if seen.contains(&norm) || is_prefix_monitored(&s, &monitored) { continue; }
                if !has_exe_shallow(&child, 3) { continue; }
                seen.insert(norm);
                added += 1;
                result.candidates.push(ScanCandidate {
                    path: s,
                    name: child.file_name().unwrap_or_default().to_string_lossy().to_string(),
                    source: "磁盘扫描".into(), selected: true, monitored: false,
                    reason: "常见游戏目录下的子目录，含可执行文件".into(),
                });
            }
        } else {
            // Never recommend arbitrary top-level folders merely because they
            // contain an exe (C:\Python314, tool folders, ...). Only strong
            // engine markers are treated as game candidates here; anything
            // else can still be added manually via “添加目录…”.
            let unity = dir.join("UnityPlayer.dll").is_file()
                || dir.join("GameAssembly.dll").is_file()
                || dir.join("UnityCrashHandler64.exe").is_file();
            let unreal = (dir.join("Engine").is_dir() && dir.join("Binaries").is_dir())
                || (dir.join("Binaries").join("Win64").is_dir() && dir.join("Content").is_dir());
            if !(unity || unreal) || !has_exe_shallow(dir, 3) { continue; }
            let s = dir.to_string_lossy().to_string();
            let norm = normalize_dir(&s);
            if seen.contains(&norm) || is_prefix_monitored(&s, &monitored) { continue; }
            if added < 80 {
                seen.insert(norm);
                added += 1;
                result.candidates.push(ScanCandidate {
                    path: s, name: lname, source: "磁盘扫描".into(), selected: true, monitored: false,
                    reason: "顶层目录含 Unity/Unreal 游戏特征".into(),
                });
            }
        }
    }
    result.notes.push(format!("已配置/自动监控目录 {} 个，候选 {} 个", monitored.len(), result.candidates.len()));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_vdf_helpers() {
        let text = "\"path\"\t\t\"D:\\\\SteamLibrary\"\n\"path\" \"D:\\\\Games\"";
        let vals = all_quoted_values_after(text, "\"path\"");
        assert_eq!(vals, vec!["D:\\SteamLibrary".to_string(), "D:\\Games".to_string()]);
        assert_eq!(quoted_value_after("\"name\" \"My Game\"", "\"name\"").as_deref(), Some("My Game"));
    }

    #[test]
    fn normalized_dirs_end_with_slash() {
        let n = normalize_dir("D:\\Some Game");
        assert!(n.ends_with('\\'));
        assert!(n.to_lowercase().contains("some game"));
    }
}
