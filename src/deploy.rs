//! Optional runtime installation for the front-end:
//!   * install Ollama (winget first, official setup download as fallback)
//!   * pull recommended qwen3.5 models into an available local Ollama server
//!   * create the qwen3.5:4b-cpu derived model
//!
//! All functions are blocking and intended to be called from a background
//! thread by the tray UI; progress text is sent through a callback.

use crate::config::{self, Config};
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn check_base(base: &str) -> bool {
    let Ok(client) = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(2)).build() else {
        return false;
    };
    client.get(format!("{base}/api/version")).send().map(|r| r.status().is_success()).unwrap_or(false)
}

/// Find a usable Ollama API for pulls: configured private upstream, the
/// official default server, or start a temporary private one.
pub fn ensure_deploy_server(cfg: &Config, home: &Path, log: &dyn Fn(String)) -> Result<String, String> {
    let candidates = [cfg.upstream_url(), "http://127.0.0.1:11434".to_string()];
    for base in &candidates {
        if check_base(base) {
            log(format!("使用 Ollama 服务：{base}"));
            return Ok(base.clone());
        }
    }
    let exe = cfg.resolve_ollama_exe().ok_or_else(|| "未找到 Ollama，请先安装 Ollama".to_string())?;
    let base = cfg.upstream_url();
    log(format!("Ollama 未运行，启动临时服务：{base}"));
    let log_path = home.join("logs").join("ollama-deploy.log");
    let _ = std::fs::create_dir_all(home.join("logs"));
    let file = OpenOptions::new().create(true).append(true).open(&log_path).map_err(|e| e.to_string())?;
    let file2 = file.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&exe);
    cmd.arg("serve").stdin(Stdio::null()).stdout(Stdio::from(file)).stderr(Stdio::from(file2));
    for (k, v) in cfg.effective_upstream_env() { cmd.env(k, v); }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW | 0x00000200);
    let child = cmd.spawn().map_err(|e| format!("启动 Ollama 失败：{e}"))?;
    log(format!("已启动临时 Ollama 进程 pid={}", child.id()));
    // Deliberately let the child keep running: the guardian daemon will attach
    // to it on its next request. Dropping std::process::Child does not kill it.
    let deadline = Instant::now() + Duration::from_secs(cfg.upstream.start_timeout_seconds.max(10));
    while Instant::now() < deadline {
        if check_base(&base) { return Ok(base); }
        std::thread::sleep(Duration::from_millis(400));
    }
    Err(format!("等待 Ollama 服务启动超时：{base}"))
}

pub fn existing_tags(base: &str) -> Vec<String> {
    let Ok(client) = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(10)).build() else {
        return Vec::new();
    };
    match client.get(format!("{base}/api/tags")).send().and_then(|r| r.json::<Value>()) {
        Ok(v) => v.get("models").and_then(Value::as_array).map(|arr| {
            arr.iter().filter_map(|m| m.get("name").and_then(Value::as_str).map(|s| s.to_string())).collect()
        }).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn pull_one(base: &str, name: &str, log: &dyn Fn(String), timeout: Duration) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder().no_proxy().timeout(timeout).build().map_err(|e| e.to_string())?;
    log(format!("开始拉取 {name}（已有 blob 会被复用）…"));
    let resp = client.post(format!("{base}/api/pull"))
        .json(&json!({"model": name, "stream": true}))
        .send().map_err(|e| format!("请求 /api/pull 失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("{name}: /api/pull HTTP {}", resp.status()));
    }
    let mut reader = BufReader::new(resp);
    let mut line = String::new();
    let mut last_log = Instant::now() - Duration::from_secs(10);
    let mut last_status = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| format!("读取拉取流失败：{e}"))?;
        if n == 0 { break; }
        let trimmed = line.trim();
        if trimmed.is_empty() { continue; }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else { continue; };
        if let Some(err) = v.get("error").and_then(Value::as_str) {
            return Err(format!("{name}: {err}"));
        }
        let status = v.get("status").and_then(Value::as_str).unwrap_or("");
        if status == "success" {
            log(format!("{name} 拉取完成"));
            return Ok(());
        }
        if last_log.elapsed() >= Duration::from_secs(1) || status != last_status {
            let total = v.get("total").and_then(Value::as_u64);
            let completed = v.get("completed").and_then(Value::as_u64);
            let pct = match (total, completed) {
                (Some(t), Some(c)) if t > 0 => format!(" {:.1}%", (c as f64) * 100.0 / t as f64),
                _ => String::new(),
            };
            log(format!("{name}: {status}{pct}"));
            last_log = Instant::now();
            last_status = status.to_string();
        }
    }
    // Some Ollama versions close the stream without an explicit success line.
    if existing_tags(base).iter().any(|n| n == name) {
        log(format!("{name} 已出现在 /api/tags"));
        Ok(())
    } else {
        Err(format!("{name}: 拉取流结束但 /api/tags 中未找到模型"))
    }
}

/// `qwen3.5:4b-cpu` → `qwen3.5:4b`; names without that suffix are ordinary tags.
fn cpu_alias_base(name: &str) -> Option<&str> {
    name.strip_suffix("-cpu").filter(|s| !s.is_empty())
}

/// Derive a CPU-only alias (num_gpu 0) from any base model. The CPU-specific
/// tier and any alternative plan (2B-CPU, 0.8B-CPU, …) can all be built this
/// way without downloading extra weights.
fn create_cpu_alias(
    cfg: &Config, home: &Path, base: &str, alias: &str, source: &str, num_ctx: u32,
    log: &dyn Fn(String),
) -> Result<(), String> {
    if existing_tags(base).iter().any(|n| n == alias) {
        log(format!("{alias} 已存在，跳过创建"));
        return Ok(());
    }
    let exe = cfg.resolve_ollama_exe().ok_or_else(|| "未找到 Ollama".to_string())?;
    let safe: String = alias.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    let modelfile = home.join(format!("Modelfile.{safe}"));
    let content = format!("FROM {source}\nPARAMETER num_gpu 0\nPARAMETER num_ctx {num_ctx}\n");
    std::fs::write(&modelfile, &content).map_err(|e| format!("写入 Modelfile 失败：{e}"))?;
    let (host, port) = config::split_host_port(base);
    let host_value = format!("http://{host}:{port}");
    log(format!("创建 {alias}（仅 CPU；来源 {source}，上下文 {num_ctx}）…"));
    let mut cmd = Command::new(&exe);
    cmd.args(["create", alias, "-f"]).arg(&modelfile).env("OLLAMA_HOST", &host_value);
    if !cfg.upstream.models_dir.trim().is_empty() { cmd.env("OLLAMA_MODELS", &cfg.upstream.models_dir); }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().map_err(|e| format!("运行 ollama create 失败：{e}"))?;
    if !out.status.success() {
        return Err(format!("创建 {alias} 失败：{}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    log(format!("{alias} 创建完成"));
    Ok(())
}

/// Deploy selected tier keys (e.g. ["quality","balanced","cpu"]), exact model
/// names (e.g. ["qwen3.5:9b", "qwen3.5:2b-cpu"]) or plan-required models. Any
/// `*-cpu` alias is created locally from its base tag after the base is present.
pub fn deploy_models(cfg: &Config, home: &Path, models: &[String], log: &dyn Fn(String)) -> Result<(), String> {
    let base = ensure_deploy_server(cfg, home, log)?;
    let mut requested: Vec<String> = Vec::new();
    for m in models {
        let name = if let Some(spec) = cfg.model(m) { spec.name.clone() } else { m.clone() };
        if !requested.contains(&name) { requested.push(name); }
    }
    // Pull/create any CPU alias's base model before the alias itself.
    let mut ordered: Vec<String> = Vec::new();
    for name in requested {
        if let Some(src) = cpu_alias_base(&name) {
            let src = src.to_string();
            if !ordered.contains(&src) { ordered.push(src); }
        }
        if !ordered.contains(&name) { ordered.push(name); }
    }

    let timeout = Duration::from_secs(3 * 3600);
    for name in &ordered {
        if existing_tags(&base).iter().any(|n| n == name) {
            log(format!("{name} 已安装，跳过下载"));
            continue;
        }
        if let Some(src) = cpu_alias_base(name) {
            let ctx = if name == &cfg.models.cpu.name { cfg.models.cpu.num_ctx } else { 8192 };
            create_cpu_alias(cfg, home, &base, name, src, ctx, log)?;
        } else {
            pull_one(&base, name, log, timeout)?;
        }
    }
    log("模型部署完成".to_string());
    Ok(())
}

pub fn install_ollama(cfg: &Config, log: &dyn Fn(String)) -> Result<PathBuf, String> {
    if let Some(p) = cfg.resolve_ollama_exe() {
        log(format!("已检测到 Ollama：{}", p.display()));
        return Ok(p);
    }
    log("未检测到 Ollama，尝试用 winget 安装（Ollama.Ollama）…".to_string());
    let mut installed = false;
    let mut cmd = Command::new("winget.exe");
    cmd.args(["install", "--id", "Ollama.Ollama", "--exact", "--silent",
        "--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    if let Ok(out) = cmd.output() {
        if out.status.success() {
            log("winget 安装 Ollama 完成".to_string());
            installed = true;
        } else {
            log(format!("winget 安装失败（退出码 {}），改用官方安装包", out.status.code().unwrap_or(-1)));
        }
    } else {
        log("未找到 winget，改用官方安装包".to_string());
    }
    if !installed {
        let setup = std::env::temp_dir().join("OllamaSetup.exe");
        log("下载官方 OllamaSetup.exe（约 1GB）…".to_string());
        let mut curl = Command::new("curl.exe");
        curl.args(["-L", "--fail", "--show-error", "--silent", "-o"]).arg(&setup).arg("https://ollama.com/download/OllamaSetup.exe");
        #[cfg(windows)]
        curl.creation_flags(CREATE_NO_WINDOW);
        let status = curl.status().map_err(|e| format!("运行 curl 失败：{e}"))?;
        if !status.success() { return Err("下载 Ollama 安装包失败".into()); }
        log("运行 Ollama 安装程序（静默安装）…".to_string());
        let mut run = Command::new(&setup);
        run.args(["/VERYSILENT", "/NORESTART", "/SUPPRESSMSGBOXES"]);
        let st = run.status().map_err(|e| format!("运行 Ollama 安装程序失败：{e}"))?;
        if !st.success() { return Err("Ollama 安装程序返回错误".into()); }
    }
    for _ in 0..30 {
        if let Some(p) = cfg.resolve_ollama_exe() {
            log(format!("Ollama 安装完成：{}", p.display()));
            return Ok(p);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Err("安装结束后仍未找到 Ollama，可稍后在界面中手动指定 ollama.exe 路径".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_alias_base_handles_expanded_models() {
        assert_eq!(cpu_alias_base("qwen3.5:4b-cpu"), Some("qwen3.5:4b"));
        assert_eq!(cpu_alias_base("qwen3.5:2b-cpu"), Some("qwen3.5:2b"));
        assert_eq!(cpu_alias_base("qwen3.5:0.8b-cpu"), Some("qwen3.5:0.8b"));
        assert_eq!(cpu_alias_base("qwen3.5:35b-a3b-cpu"), Some("qwen3.5:35b-a3b"));
        assert_eq!(cpu_alias_base("qwen3.5:9b"), None);
        assert_eq!(cpu_alias_base("qwen3.5:9b-cpu"), Some("qwen3.5:9b"));
    }
}
