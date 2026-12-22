//! Pure model-selection policy ported from the Python version.

use crate::config::Config;
use crate::gpu::GpuStats;
use std::collections::{HashMap, HashSet};

pub fn normalize_preference(cfg: &Config, raw: &str) -> Option<String> {
    let text = raw.trim().to_lowercase();
    let is_auto = text.is_empty() || cfg.auto_model_ids.iter().any(|x| x.to_lowercase() == text);
    if is_auto { return None; }
    for tier in ["quality", "balanced", "cpu"] {
        let spec = cfg.model(tier).unwrap();
        if text == spec.name.to_lowercase() || text == tier {
            return Some(tier.to_string());
        }
    }
    if text == "qwen3.5:latest" || text == "qwen3.5" {
        return Some("quality".into());
    }
    // Unknown model names are treated as auto so generic OpenAI clients work.
    None
}

pub fn threshold_for(cfg: &Config, tier: &str) -> f64 {
    match tier {
        "quality" => cfg.policy.quality_min_available_gib,
        _ => cfg.policy.balanced_min_available_gib,
    }
}

/// Return ordered candidate tiers and a human-readable reason.
pub fn choose_candidates(
    cfg: &Config,
    pref: Option<&str>,
    gaming: bool,
    loaded: &HashSet<String>,
    available_gib: Option<f64>,
) -> (Vec<String>, String) {
    if gaming { return (vec!["cpu".into()], "gaming_mode_cpu_only".into()); }
    if pref == Some("cpu") { return (vec!["cpu".into()], "explicit_cpu".into()); }
    let tiers = ["quality", "balanced", "cpu"];

    let start_idx: usize;
    let mut reason: String;
    if let Some(p) = pref {
        if let Some(i) = tiers.iter().position(|t| *t == p) {
            if p == "cpu" { return (vec!["cpu".into()], "explicit_cpu".into()); }
            start_idx = i;
            reason = format!("explicit_{p}");
        } else {
            start_idx = pick_start(cfg, gaming, loaded, available_gib);
            reason = auto_reason(cfg, gaming, loaded, available_gib);
        }
    } else {
        start_idx = pick_start(cfg, gaming, loaded, available_gib);
        reason = auto_reason(cfg, gaming, loaded, available_gib);
    }

    let mut out: Vec<String> = Vec::new();
    for tier in &tiers[start_idx..] {
        let spec = cfg.model(tier).unwrap();
        // CPU-only plans mark every tier as non-GPU (`gpu: false`); those
        // tiers must remain selectable without a GPU telemetry value.
        if *tier == "cpu" || !spec.gpu || loaded.contains(&spec.name) {
            out.push((*tier).into());
            continue;
        }
        if let Some(avail) = available_gib {
            if avail >= threshold_for(cfg, tier) { out.push((*tier).into()); }
        }
    }
    if !out.iter().any(|t| t == "cpu") { out.push("cpu".into()); }
    if reason.is_empty() { reason = "auto".into(); }
    (out, reason)
}

fn pick_start(cfg: &Config, _gaming: bool, loaded: &HashSet<String>, available_gib: Option<f64>) -> usize {
    if available_gib.is_none() {
        for (i, tier) in ["quality", "balanced", "cpu"].iter().enumerate() {
            if loaded.contains(&cfg.model(tier).unwrap().name) { return i; }
        }
        if !cfg.models.quality.gpu { return 0; }
        return 2;
    }
    let avail = available_gib.unwrap();
    if avail >= cfg.policy.quality_min_available_gib { 0 }
    else if avail >= cfg.policy.balanced_min_available_gib { 1 }
    else { 2 }
}

fn auto_reason(cfg: &Config, _gaming: bool, loaded: &HashSet<String>, available_gib: Option<f64>) -> String {
    match available_gib {
        Some(a) => format!("auto_available_{a:.2}GiB"),
        None => {
            for tier in ["quality", "balanced", "cpu"] {
                if loaded.contains(&cfg.model(tier).unwrap().name) {
                    return format!("no_gpu_telemetry_reuse_{tier}");
                }
            }
            "no_gpu_telemetry_cpu".into()
        }
    }
}

/// free VRAM plus VRAM of currently loaded local models (they would be
/// unloaded before loading a different model).
pub fn compute_available_gib(gpu: Option<&GpuStats>, loaded_vram_bytes: f64) -> Option<f64> {
    gpu.map(|g| (g.free_mib + loaded_vram_bytes / (1024.0 * 1024.0)) / 1024.0)
}

pub fn tier_for_model<'a>(cfg: &'a Config, model: &str) -> Option<&'a str> {
    for tier in ["quality", "balanced", "cpu"] {
        if cfg.model(tier).unwrap().name == model { return Some(tier); }
    }
    None
}

/// Parse the loaded-model map from Ollama's /api/ps into the set of names.
pub fn loaded_names(ps: &serde_json::Value) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Some(arr) = ps.get("models").and_then(|m| m.as_array()) {
        for m in arr {
            if let Some(name) = m.get("name").or_else(|| m.get("model")).and_then(|n| n.as_str()) {
                out.insert(name.to_string());
            }
        }
    }
    out
}

pub fn loaded_map(ps: &serde_json::Value) -> HashMap<String, serde_json::Value> {
    let mut out = HashMap::new();
    if let Some(arr) = ps.get("models").and_then(|m| m.as_array()) {
        for m in arr {
            if let Some(name) = m.get("name").or_else(|| m.get("model")).and_then(|n| n.as_str()) {
                out.insert(name.to_string(), m.clone());
            }
        }
    }
    out
}

pub fn loaded_vram_bytes(ps: &serde_json::Value) -> f64 {
    ps.get("models").and_then(|m| m.as_array()).map(|arr| {
        arr.iter().filter_map(|m| m.get("size_vram").and_then(|v| v.as_f64())).sum::<f64>()
    }).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        let mut c = Config::default();
        c.policy.quality_min_available_gib = 8.5;
        c.policy.balanced_min_available_gib = 5.5;
        c
    }

    #[test]
    fn auto_quality_when_ample() {
        let c = cfg();
        let (cands, r) = choose_candidates(&c, None, false, &HashSet::new(), Some(11.75));
        assert_eq!(cands, vec!["quality", "balanced", "cpu"]);
        assert!(r.contains("auto_available"));
    }

    #[test]
    fn auto_balanced_and_cpu_thresholds() {
        let c = cfg();
        assert_eq!(choose_candidates(&c, None, false, &HashSet::new(), Some(7.0)).0, vec!["balanced", "cpu"]);
        assert_eq!(choose_candidates(&c, None, false, &HashSet::new(), Some(4.0)).0, vec!["cpu"]);
    }

    #[test]
    fn gaming_forces_cpu() {
        let c = cfg();
        let loaded: HashSet<String> = ["qwen3.5:9b".to_string()].into();
        let (cands, r) = choose_candidates(&c, Some("quality"), true, &loaded, Some(12.0));
        assert_eq!(cands, vec!["cpu"]);
        assert_eq!(r, "gaming_mode_cpu_only");
    }

    #[test]
    fn explicit_and_fallbacks() {
        let c = cfg();
        assert_eq!(choose_candidates(&c, Some("cpu"), false, &HashSet::new(), Some(40.0)).0, vec!["cpu"]);
        assert_eq!(choose_candidates(&c, Some("balanced"), false, &HashSet::new(), Some(4.0)).0, vec!["cpu"]);
        assert_eq!(choose_candidates(&c, Some("quality"), false, &HashSet::new(), Some(6.0)).0, vec!["balanced", "cpu"]);
        assert_eq!(choose_candidates(&c, Some("quality"), false, &HashSet::new(), Some(4.0)).0, vec!["cpu"]);
    }

    #[test]
    fn loaded_quality_is_reused() {
        let c = cfg();
        let loaded: HashSet<String> = ["qwen3.5:9b".to_string()].into();
        let (cands, _) = choose_candidates(&c, None, false, &loaded, Some(10.62));
        assert_eq!(cands[0], "quality");
    }

    #[test]
    fn loaded_balanced_upgrades_when_room() {
        let c = cfg();
        let loaded: HashSet<String> = ["qwen3.5:4b".to_string()].into();
        let (cands, _) = choose_candidates(&c, None, false, &loaded, Some(10.9));
        assert_eq!(cands[0], "quality");
    }

    #[test]
    fn no_telemetry_reuses_loaded_or_cpu() {
        let c = cfg();
        assert_eq!(choose_candidates(&c, None, false, &HashSet::new(), None).0, vec!["cpu"]);
        let loaded: HashSet<String> = ["qwen3.5:4b".to_string()].into();
        assert_eq!(choose_candidates(&c, None, false, &loaded, None).0[0], "balanced");
    }

    #[test]
    fn cpu_only_plan_uses_best_cpu_tier() {
        let mut c = cfg();
        c.models.quality.name = "qwen3.5:4b-cpu".into();
        c.models.quality.gpu = false;
        c.models.balanced.name = "qwen3.5:2b-cpu".into();
        c.models.balanced.gpu = false;
        c.models.cpu.name = "qwen3.5:0.8b-cpu".into();
        c.models.cpu.gpu = false;
        let (cands, _) = choose_candidates(&c, None, false, &HashSet::new(), None);
        assert_eq!(cands, vec!["quality", "balanced", "cpu"]);
        // gaming still forces the smallest CPU tier
        let (g, _) = choose_candidates(&c, None, true, &HashSet::new(), None);
        assert_eq!(g, vec!["cpu"]);
    }

    #[test]
    fn normalize_preference_works() {
        let c = cfg();
        assert_eq!(normalize_preference(&c, "auto"), None);
        assert_eq!(normalize_preference(&c, "gpt-4o-mini"), None);
        assert_eq!(normalize_preference(&c, "qwen3.5:9b").as_deref(), Some("quality"));
        assert_eq!(normalize_preference(&c, "QWEN3.5:4B").as_deref(), Some("balanced"));
        assert_eq!(normalize_preference(&c, "cpu").as_deref(), Some("cpu"));
        assert_eq!(normalize_preference(&c, "qwen3.5:latest").as_deref(), Some("quality"));
    }

    #[test]
    fn available_gib_adds_back_loaded_vram() {
        let g = GpuStats { free_mib: 5315.0, ..Default::default() };
        let avail = compute_available_gib(Some(&g), 5828646010.0).unwrap();
        assert!((avail - 10.58).abs() < 0.05, "{avail}");
    }
}
