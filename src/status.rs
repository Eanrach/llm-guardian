//! Serialisable snapshot shared by the daemon's `/status` endpoint and the
//! Rust tray UI.

use crate::detect::{ForegroundStatus, GameProcess};
use crate::gpu::GpuStats;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SelectionInfo {
    pub id: String,
    pub time: String,
    pub requested_model: String,
    pub preference: Option<String>,
    pub model: String,
    pub tier: String,
    pub reason: String,
    pub gaming: bool,
    pub gpu: bool,
    pub loaded_now: bool,
    pub load_seconds: f64,
    pub queue_wait_seconds: f64,
    pub vram_free_gib: Option<f64>,
    pub available_if_unloaded_gib: Option<f64>,
    pub size_vram_bytes: u64,
    pub context_length: Option<u32>,
    pub ttl_seconds: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LastResult {
    pub id: String,
    pub model: String,
    pub tier: String,
    pub success: bool,
    pub finished_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GpuView {
    pub total_gib: f64,
    pub used_gib: f64,
    pub free_gib: f64,
    pub utilization_pct: Option<f32>,
    pub temperature_c: Option<f32>,
    pub power_w: Option<f32>,
}

impl From<&GpuStats> for GpuView {
    fn from(g: &GpuStats) -> Self {
        Self {
            total_gib: g.total_gib(),
            used_gib: g.used_gib(),
            free_gib: g.free_gib(),
            utilization_pct: g.utilization_pct,
            temperature_c: g.temperature_c,
            power_w: g.power_w,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UpstreamStatus {
    pub url: String,
    pub healthy: bool,
    pub managed_pid: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GamingStatus {
    pub active: bool,
    pub override_value: Option<bool>,
    pub source: String,
    pub reason: String,
    pub detected: Vec<GameProcess>,
    pub detected_count: usize,
    pub foreground: Option<ForegroundStatus>,
    pub fullscreen_samples: u32,
    pub gpu_only_samples: u32,
    pub gpu_utilization_pct: Option<f32>,
    pub soft_allowed: bool,
    pub cooldown_remaining_seconds: f64,
    pub game_dir_count: usize,
    pub game_dirs: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PolicyView {
    pub ttl_normal_seconds: u64,
    pub ttl_gaming_seconds: u64,
    pub active_ttl_seconds: u64,
    pub quality_min_available_gib: f64,
    pub balanced_min_available_gib: f64,
    pub next_auto_candidates: Vec<String>,
    pub next_auto_reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ModelListView {
    pub tier: String,
    pub name: String,
    pub gpu: bool,
    pub num_ctx: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LoadedModelView {
    pub name: String,
    pub tier: Option<String>,
    pub gpu: Option<bool>,
    pub size_gib: Option<f64>,
    pub size_vram_gib: Option<f64>,
    pub context_length: Option<u32>,
    pub expires_at: Option<String>,
    pub idle_seconds: Option<f64>,
    pub ttl_seconds: u64,
    pub remaining_seconds: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct QueueView {
    pub pending: usize,
    pub max_pending: usize,
    pub busy: bool,
    pub inflight_request_id: Option<String>,
    pub max_wait_seconds: u64,
    pub max_age_seconds: u64,
    pub discarded: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct StatusSnapshot {
    pub service: String,
    pub version: String,
    pub pid: u32,
    pub time: String,
    pub uptime_seconds: f64,
    pub listen: String,
    pub backend_mode: String,
    pub upstream: UpstreamStatus,
    pub gaming: GamingStatus,
    pub gpu: Option<GpuView>,
    pub available_if_unloaded_gib: Option<f64>,
    pub policy: PolicyView,
    pub models: Vec<ModelListView>,
    pub loaded: Vec<LoadedModelView>,
    pub queue: QueueView,
    pub last_selection: Option<SelectionInfo>,
    pub last_result: Option<LastResult>,
    pub stats: serde_json::Value,
}
