//! Configuration, persisted UI state and small path/URL helpers.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const APP_NAME: &str = "LLM Guardian";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub listen_host: String,
    pub listen_port: u16,
    pub gpu: GpuConfig,
    pub upstream: UpstreamConfig,
    pub models: ModelsConfig,
    pub auto_model_ids: Vec<String>,
    pub default_think: bool,
    pub policy: PolicyConfig,
    pub ttl: TtlConfig,
    pub queue: QueueConfig,
    pub request: RequestConfig,
    pub game_watch: GameWatchConfig,
    pub detection: DetectionConfig,
    pub backend_mode: String,
    pub llama_cpp: LlamaCppConfig,
    pub external_openai: ExternalOpenAiConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen_host: "127.0.0.1".into(),
            listen_port: 11435,
            gpu: GpuConfig::default(),
            upstream: UpstreamConfig::default(),
            models: ModelsConfig::default(),
            auto_model_ids: vec!["auto".into(), "local-auto".into(), "guardian/auto".into()],
            default_think: false,
            policy: PolicyConfig::default(),
            ttl: TtlConfig::default(),
            queue: QueueConfig::default(),
            request: RequestConfig::default(),
            game_watch: GameWatchConfig::default(),
            detection: DetectionConfig::default(),
            backend_mode: "ollama".into(),
            llama_cpp: LlamaCppConfig::default(),
            external_openai: ExternalOpenAiConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GpuConfig {
    pub nvidia_smi: String,
}

impl Default for GpuConfig {
    fn default() -> Self {
        Self { nvidia_smi: String::new() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UpstreamConfig {
    pub url: String,
    pub ollama_exe: String,
    pub models_dir: String,
    pub start_timeout_seconds: u64,
    pub env: BTreeMap<String, String>,
}

impl Default for UpstreamConfig {
    fn default() -> Self {
        Self {
            url: "http://127.0.0.1:11436".into(),
            ollama_exe: String::new(),
            models_dir: String::new(),
            start_timeout_seconds: 90,
            env: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelsConfig {
    pub quality: ModelSpec,
    pub balanced: ModelSpec,
    pub cpu: ModelSpec,
}

impl Default for ModelsConfig {
    fn default() -> Self {
        Self {
            quality: ModelSpec { name: "qwen3.5:9b".into(), gpu: true, num_ctx: 8192 },
            balanced: ModelSpec { name: "qwen3.5:4b".into(), gpu: true, num_ctx: 8192 },
            cpu: ModelSpec { name: "qwen3.5:4b-cpu".into(), gpu: false, num_ctx: 8192 },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelSpec {
    pub name: String,
    pub gpu: bool,
    pub num_ctx: u32,
}

impl Default for ModelSpec {
    fn default() -> Self {
        Self { name: String::new(), gpu: true, num_ctx: 8192 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PolicyConfig {
    pub quality_min_available_gib: f64,
    pub balanced_min_available_gib: f64,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self { quality_min_available_gib: 8.5, balanced_min_available_gib: 5.5 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TtlConfig {
    pub normal_idle_seconds: u64,
    pub gaming_idle_seconds: u64,
    pub reaper_interval_seconds: f64,
}

impl Default for TtlConfig {
    fn default() -> Self {
        Self { normal_idle_seconds: 1800, gaming_idle_seconds: 180, reaper_interval_seconds: 2.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct QueueConfig {
    pub max_pending: usize,
    pub max_wait_seconds: u64,
    /// Queued requests older than this are dropped before any model loading.
    /// 0 means "fall back to max_wait_seconds".
    pub max_age_seconds: u64,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self { max_pending: 64, max_wait_seconds: 1800, max_age_seconds: 600 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RequestConfig {
    pub load_timeout_seconds: u64,
    pub inference_timeout_seconds: u64,
    pub max_body_bytes: usize,
    pub unload_wait_seconds: u64,
}

impl Default for RequestConfig {
    fn default() -> Self {
        Self {
            load_timeout_seconds: 420,
            inference_timeout_seconds: 600,
            max_body_bytes: 16 * 1024 * 1024,
            unload_wait_seconds: 12,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GameWatchConfig {
    pub enabled: bool,
    pub poll_seconds: f64,
    pub exit_grace_seconds: f64,
    pub include_steam_libraries: bool,
    pub extra_dirs: Vec<String>,
    pub extra_process_names: Vec<String>,
    pub exclude_names: Vec<String>,
    pub exclude_substrings: Vec<String>,
    pub fullscreen_allowlist: Vec<String>,
}

impl Default for GameWatchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            poll_seconds: 2.0,
            exit_grace_seconds: 15.0,
            include_steam_libraries: true,
            extra_dirs: Vec::new(),
            extra_process_names: vec![
                "League of Legends.exe".into(), "VALORANT-Win64-Shipping.exe".into(),
                "GenshinImpact.exe".into(), "YuanShen.exe".into(), "StarRail.exe".into(),
                "ZenlessZoneZero.exe".into(), "WutheringWave.exe".into(), "GTA5.exe".into(),
                "RDR2.exe".into(), "Cyberpunk2077.exe".into(), "eldenring.exe".into(),
                "MonsterHunterWilds.exe".into(), "tslgame.exe".into(), "r5apex.exe".into(),
                "overwatch.exe".into(), "cs2.exe".into(), "dota2.exe".into(),
                "Minecraft.Windows.exe".into(),
            ],
            exclude_names: vec![
                "steam.exe".into(), "steamwebhelper.exe".into(), "steamservice.exe".into(),
                "steamerrorreporter.exe".into(), "epicgameslauncher.exe".into(),
                "epicwebhelper.exe".into(), "wallpaper_engine.exe".into(), "wallpaper32.exe".into(),
                "wallpaper64.exe".into(), "losslessscaling.exe".into(), "blender.exe".into(),
                "vpet.exe".into(), "unins000.exe".into(), "unins001.exe".into(),
                "gamelaunchhelper.exe".into(), "unitycrashhandler32.exe".into(),
                "unitycrashhandler64.exe".into(), "unicrashreporter.exe".into(),
                "crashreportclient.exe".into(), "crashreporter.exe".into(),
            ],
            exclude_substrings: vec![
                "crash".into(), "redist".into(), "unins".into(), "setup".into(),
                "installer".into(), "updater".into(), "helper".into(), "launcher".into(),
                "overlay".into(), "webhelper".into(), "benchmark".into(), "reporter".into(),
                "config".into(), "settings".into(),
            ],
            fullscreen_allowlist: default_fullscreen_allowlist(),
        }
    }
}

pub fn default_fullscreen_allowlist() -> Vec<String> {
    vec![
        "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe",
        "vlc.exe", "mpv.exe", "potplayermini64.exe", "potplayer.exe", "obs64.exe", "obs32.exe",
        "powerpnt.exe", "winword.exe", "excel.exe", "explorer.exe", "dwm.exe",
        "applicationframehost.exe", "searchhost.exe", "startmenuexperiencehost.exe",
        "shellexperiencehost.exe", "textinputhost.exe", "lockapp.exe", "systemsettings.exe",
        "taskmgr.exe", "steam.exe", "steamwebhelper.exe", "llmguardian.exe", "llmguardian-daemon.exe",
    ].into_iter().map(String::from).collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DetectionConfig {
    /// process_only | balanced | aggressive | custom
    pub preset: String,
    pub use_fullscreen: bool,
    pub fullscreen_requires_gpu: bool,
    pub fullscreen_confirm_samples: u32,
    pub use_gpu_only: bool,
    pub gpu_only_util_threshold_pct: f32,
    pub gpu_only_confirm_samples: u32,
    pub gpu_util_threshold_pct: f32,
    pub self_cooldown_seconds: f64,
    pub min_fullscreen_coverage_pct: f32,
}

impl Default for DetectionConfig {
    fn default() -> Self {
        Self {
            preset: "balanced".into(),
            use_fullscreen: true,
            fullscreen_requires_gpu: true,
            fullscreen_confirm_samples: 3,
            use_gpu_only: true,
            gpu_only_util_threshold_pct: 65.0,
            gpu_only_confirm_samples: 5,
            gpu_util_threshold_pct: 45.0,
            self_cooldown_seconds: 15.0,
            min_fullscreen_coverage_pct: 98.0,
        }
    }
}

/// Apply one of the three built-in detection presets. Returns false for an
/// unknown preset name. `custom` is accepted as a no-op marker.
pub fn apply_detection_preset(cfg: &mut Config, name: &str) -> bool {
    match name {
        "process_only" => {
            cfg.detection = DetectionConfig {
                preset: "process_only".into(),
                use_fullscreen: false,
                fullscreen_requires_gpu: true,
                fullscreen_confirm_samples: 1,
                use_gpu_only: false,
                gpu_only_util_threshold_pct: 65.0,
                gpu_only_confirm_samples: 5,
                gpu_util_threshold_pct: 45.0,
                self_cooldown_seconds: 15.0,
                min_fullscreen_coverage_pct: 98.0,
            };
            cfg.game_watch.poll_seconds = 2.0;
            cfg.game_watch.exit_grace_seconds = 8.0;
            true
        }
        "balanced" => {
            cfg.detection = DetectionConfig::default();
            cfg.game_watch.poll_seconds = 2.0;
            cfg.game_watch.exit_grace_seconds = 15.0;
            true
        }
        "aggressive" => {
            cfg.detection = DetectionConfig {
                preset: "aggressive".into(),
                use_fullscreen: true,
                fullscreen_requires_gpu: false,
                fullscreen_confirm_samples: 1,
                use_gpu_only: true,
                gpu_only_util_threshold_pct: 45.0,
                gpu_only_confirm_samples: 4,
                gpu_util_threshold_pct: 35.0,
                self_cooldown_seconds: 10.0,
                min_fullscreen_coverage_pct: 95.0,
            };
            cfg.game_watch.poll_seconds = 1.0;
            cfg.game_watch.exit_grace_seconds = 10.0;
            true
        }
        "custom" => true,
        _ => false,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LlamaCppConfig {
    pub server_exe: String,
    pub host: String,
    pub port: u16,
    pub startup_timeout_seconds: u64,
    pub tiers: BTreeMap<String, LlamaCppTier>,
}

impl Default for LlamaCppConfig {
    fn default() -> Self {
        Self {
            server_exe: String::new(),
            host: "127.0.0.1".into(),
            port: 11436,
            startup_timeout_seconds: 180,
            tiers: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LlamaCppTier {
    pub model_path: String,
    pub extra_args: Vec<String>,
}

impl Default for LlamaCppTier {
    fn default() -> Self {
        Self { model_path: String::new(), extra_args: Vec::new() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ExternalOpenAiConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub start_command: String,
    pub stop_command: String,
    pub startup_timeout_seconds: u64,
}

impl Default for ExternalOpenAiConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:1234/v1".into(),
            api_key: "lm-studio".into(),
            model: String::new(),
            start_command: String::new(),
            stop_command: String::new(),
            startup_timeout_seconds: 60,
        }
    }
}

impl Config {
    pub fn backend_mode(&self) -> &str {
        let mode = self.backend_mode.as_str();
        if mode.is_empty() { "ollama" } else { mode }
    }

    pub fn upstream_url(&self) -> String {
        match self.backend_mode() {
            "llama_cpp" => format!("http://{}:{}", self.llama_cpp.host, self.llama_cpp.port),
            "external_openai" => {
                let mut s = self.external_openai.base_url.trim_end_matches('/').to_string();
                if s.ends_with("/v1") { s.truncate(s.len() - 3); }
                s
            }
            _ => self.upstream.url.clone(),
        }
    }

    pub fn model(&self, tier: &str) -> Option<&ModelSpec> {
        match tier {
            "quality" => Some(&self.models.quality),
            "balanced" => Some(&self.models.balanced),
            "cpu" => Some(&self.models.cpu),
            _ => None,
        }
    }

    pub fn model_tiers() -> [&'static str; 3] { ["quality", "balanced", "cpu"] }

    /// Resolve an Ollama executable path: explicit config first, then PATH-like
    /// standard locations used by the official Windows installer.
    pub fn resolve_ollama_exe(&self) -> Option<PathBuf> {
        if !self.upstream.ollama_exe.trim().is_empty() {
            let p = PathBuf::from(self.upstream.ollama_exe.trim());
            if p.is_file() { return Some(p); }
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(&local).join("Programs\\Ollama\\ollama.exe"));
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            candidates.push(PathBuf::from(&pf).join("Ollama\\ollama.exe"));
        }
        for p in candidates { if p.is_file() { return Some(p); } }
        if let Ok(path) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path) {
                let p = dir.join("ollama.exe");
                if p.is_file() { return Some(p); }
            }
        }
        None
    }

    pub fn resolve_nvidia_smi(&self) -> PathBuf {
        if !self.gpu.nvidia_smi.trim().is_empty() {
            let p = PathBuf::from(self.gpu.nvidia_smi.trim());
            if p.is_file() { return p; }
        }
        if let Ok(system_root) = std::env::var("SystemRoot") {
            let p = PathBuf::from(&system_root).join("System32\\nvidia-smi.exe");
            if p.is_file() { return p; }
        }
        PathBuf::from("nvidia-smi.exe")
    }

    pub fn resolve_llama_server_exe(&self) -> Option<PathBuf> {
        if self.llama_cpp.server_exe.trim().is_empty() { return None; }
        let p = PathBuf::from(self.llama_cpp.server_exe.trim());
        if p.is_file() { Some(p) } else { None }
    }

    pub fn effective_upstream_env(&self) -> BTreeMap<String, String> {
        let mut env = self.upstream.env.clone();
        let (host, port) = split_host_port(&self.upstream_url());
        env.insert("OLLAMA_HOST".into(), format!("{host}:{port}"));
        if !self.upstream.models_dir.trim().is_empty() {
            env.insert("OLLAMA_MODELS".into(), self.upstream.models_dir.clone());
        }
        env.entry("OLLAMA_MAX_LOADED_MODELS".into()).or_insert_with(|| "1".into());
        env.entry("OLLAMA_NUM_PARALLEL".into()).or_insert_with(|| "1".into());
        env.entry("OLLAMA_KEEP_ALIVE".into()).or_insert_with(|| "40m".into());
        env.entry("OLLAMA_CONTEXT_LENGTH".into()).or_insert_with(|| "8192".into());
        env
    }
}

pub fn split_host_port(url: &str) -> (String, u16) {
    let trimmed = url.trim().trim_start_matches("http://").trim_start_matches("https://");
    let hostport = trimmed.split('/').next().unwrap_or(trimmed);
    match hostport.rsplit_once(':') {
        Some((host, port)) => (host.to_string(), port.parse().unwrap_or(80)),
        None => (hostport.to_string(), 80),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    pub onboarding_completed: bool,
    pub theme: String,
    pub last_scan_epoch: u64,
    pub start_with_windows: bool,
    /// Per-plan custom model assignment: plan id -> [quality, balanced, cpu].
    /// Empty/missing means use the plan's built-in defaults.
    pub plan_models: BTreeMap<String, Vec<String>>,
    /// Plan explicitly selected/applied by the user; restored on the next UI
    /// start even if another plan happens to share the same models.
    pub selected_plan: Option<String>,
}

impl Default for UiState {
    fn default() -> Self {
        Self { onboarding_completed: false, theme: "dark".into(), last_scan_epoch: 0, start_with_windows: true, plan_models: BTreeMap::new(), selected_plan: None }
    }
}

pub fn app_home(explicit: Option<&str>) -> PathBuf {
    if let Some(s) = explicit {
        if !s.trim().is_empty() { return PathBuf::from(s); }
    }
    if let Ok(s) = std::env::var("LLM_GUARDIAN_HOME") {
        if !s.trim().is_empty() { return PathBuf::from(s); }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path(home: &Path) -> PathBuf { home.join("config.json") }
pub fn ui_state_path(home: &Path) -> PathBuf { home.join("ui_state.json") }

pub fn load_config(home: &Path) -> Result<Config> {
    let p = config_path(home);
    let text = fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
    let cfg: Config = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .with_context(|| format!("parsing {}", p.display()))?;
    Ok(cfg)
}

pub fn save_config(home: &Path, cfg: &Config) -> Result<()> {
    fs::create_dir_all(home).ok();
    let p = config_path(home);
    let tmp = home.join("config.json.tmp");
    let text = serde_json::to_string_pretty(cfg)?;
    fs::write(&tmp, text)?;
    replace_file(&tmp, &p).with_context(|| format!("replacing {}", p.display()))?;
    Ok(())
}

pub fn load_ui_state(home: &Path) -> UiState {
    let p = ui_state_path(home);
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default()
}

pub fn save_ui_state(home: &Path, state: &UiState) -> Result<()> {
    fs::create_dir_all(home).ok();
    let p = ui_state_path(home);
    let tmp = home.join("ui_state.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(state)?)?;
    replace_file(&tmp, &p)?;
    Ok(())
}

/// Windows `rename` refuses to replace an existing destination. Remove the old
/// file first, then move the freshly written temp file into place.
fn replace_file(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    match fs::rename(tmp, dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            if dest.exists() {
                let _ = fs::remove_file(dest);
            }
            fs::rename(tmp, dest)
        }
    }
}
