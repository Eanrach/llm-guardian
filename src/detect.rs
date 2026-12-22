//! Game-mode detection: process rules + fullscreen + GPU heuristics.
//!
//! The state machine is a pure `evaluate` method so hysteresis and
//! confirmation logic can be unit-tested without a display or a game.

use crate::config::{Config, DetectionConfig};
use crate::scanner::normalize_dir;
use crate::util::now_epoch_secs;
use crate::win::{self, ForegroundInfo, ProcEntry};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::Instant;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct GameProcess {
    pub pid: u32,
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ForegroundStatus {
    pub pid: u32,
    pub title: String,
    pub process_name: String,
    pub coverage_pct: f32,
    pub has_caption: bool,
    pub d3d_fullscreen: bool,
    pub fullscreen_eligible: bool,
    pub allowlisted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DetectionStatus {
    pub gaming: bool,
    pub source: String,
    pub reason: String,
    pub detected_games: Vec<GameProcess>,
    pub foreground: Option<ForegroundStatus>,
    pub fullscreen_samples: u32,
    pub gpu_only_samples: u32,
    pub gpu_utilization_pct: Option<f32>,
    pub soft_allowed: bool,
    pub cooldown_remaining_seconds: f64,
}

pub struct GameRules {
    pub dirs: Vec<String>,
    pub extra_names: HashSet<String>,
    pub exclude_names: HashSet<String>,
    pub exclude_substrings: Vec<String>,
    pub fullscreen_allowlist: HashSet<String>,
}

impl GameRules {
    pub fn from_config(cfg: &Config) -> Self {
        let mut dirs: Vec<String> = Vec::new();
        if cfg.game_watch.include_steam_libraries {
            for d in crate::scanner::discover_steam_common_dirs() {
                if !dirs.contains(&d) { dirs.push(d); }
            }
        }
        for d in &cfg.game_watch.extra_dirs {
            if d.trim().is_empty() { continue; }
            let n = normalize_dir(d);
            if !dirs.contains(&n) { dirs.push(n); }
        }
        let lower_set = |v: &[String]| -> HashSet<String> {
            v.iter().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect()
        };
        Self {
            dirs,
            extra_names: lower_set(&cfg.game_watch.extra_process_names),
            exclude_names: lower_set(&cfg.game_watch.exclude_names),
            exclude_substrings: cfg.game_watch.exclude_substrings.iter().map(|s| s.to_lowercase()).collect(),
            fullscreen_allowlist: lower_set(&cfg.game_watch.fullscreen_allowlist),
        }
    }

    pub fn matches_hard(&self, name: &str, path: Option<&str>) -> bool {
        let ln = name.to_lowercase();
        if ln.is_empty() || self.exclude_names.contains(&ln) { return false; }
        for sub in &self.exclude_substrings {
            if !sub.is_empty() && ln.contains(sub) { return false; }
        }
        if self.extra_names.contains(&ln) { return true; }
        if let Some(p) = path {
            let lp = normalize_dir(p);
            for d in &self.dirs {
                if lp.starts_with(d.as_str()) { return true; }
            }
        }
        false
    }

    pub fn fullscreen_allowed(&self, name: &str) -> bool {
        let ln = name.to_lowercase();
        if ln.is_empty() || self.fullscreen_allowlist.contains(&ln) { return false; }
        if self.exclude_names.contains(&ln) { return false; }
        for sub in &self.exclude_substrings {
            if !sub.is_empty() && ln.contains(sub) { return false; }
        }
        true
    }

    pub fn match_processes(&self, processes: &[ProcEntry]) -> Vec<GameProcess> {
        let mut found: Vec<GameProcess> = processes
            .iter()
            .filter(|p| self.matches_hard(&p.name, p.path.as_deref()))
            .map(|p| GameProcess {
                pid: p.pid,
                name: p.name.clone(),
                path: p.path.clone().unwrap_or_default(),
            })
            .collect();
        found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.pid.cmp(&b.pid)));
        found
    }
}

pub struct GameDetector {
    pub rules: GameRules,
    pub gaming: bool,
    pub source: String,
    pub reason: String,
    fs_count: u32,
    gpu_only_count: u32,
    normal_since: Option<Instant>,
}

impl GameDetector {
    pub fn new(cfg: &Config) -> Self {
        Self {
            rules: GameRules::from_config(cfg),
            gaming: false,
            source: String::new(),
            reason: String::new(),
            fs_count: 0,
            gpu_only_count: 0,
            normal_since: None,
        }
    }

    fn foreground_status(&self, cfg: &Config, fg: &ForegroundInfo, processes: &[ProcEntry]) -> ForegroundStatus {
        let proc = processes.iter().find(|p| p.pid == fg.pid);
        let process_name = proc.map(|p| p.name.clone()).unwrap_or_default();
        let allowlisted = self.rules.fullscreen_allowlist.contains(&process_name.to_lowercase());
        let fullscreen_eligible = !process_name.is_empty()
            && fg.coverage_pct >= cfg.detection.min_fullscreen_coverage_pct
            && self.rules.fullscreen_allowed(&process_name);
        ForegroundStatus {
            pid: fg.pid,
            title: fg.title.clone(),
            process_name,
            coverage_pct: fg.coverage_pct,
            has_caption: fg.has_caption,
            d3d_fullscreen: fg.d3d_fullscreen,
            fullscreen_eligible,
            allowlisted,
        }
    }

    /// Gather OS state and advance the state machine.
    pub fn tick(
        &mut self,
        cfg: &Config,
        now: Instant,
        override_val: Option<bool>,
        gpu_util: Option<f32>,
        soft_allowed: bool,
        cooldown_remaining_seconds: f64,
    ) -> DetectionStatus {
        let processes = win::list_processes();
        let hard = self.rules.match_processes(&processes);
        let fg = win::foreground_info().map(|f| self.foreground_status(cfg, &f, &processes));
        self.evaluate(cfg, now, hard, fg, gpu_util, soft_allowed, override_val, cooldown_remaining_seconds)
    }

    /// Pure state-machine step; tests call this directly.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate(
        &mut self,
        cfg: &Config,
        now: Instant,
        hard: Vec<GameProcess>,
        foreground: Option<ForegroundStatus>,
        gpu_util: Option<f32>,
        soft_allowed: bool,
        override_val: Option<bool>,
        cooldown_remaining_seconds: f64,
    ) -> DetectionStatus {
        let det = &cfg.detection;
        let grace = cfg.game_watch.exit_grace_seconds.max(0.0);
        let fg_ok = foreground.as_ref().map(|f| f.fullscreen_eligible).unwrap_or(false);
        let gpu_ok_fs = gpu_util.map(|u| u >= det.gpu_util_threshold_pct).unwrap_or(false) && soft_allowed;
        // A whitelisted full-screen app (browser video, player, presentation)
        // must not be misclassified through the GPU-only fallback just because
        // it happens to use the GPU heavily.
        let fg_known_nongame_fullscreen = foreground.as_ref()
            .map(|f| f.allowlisted && f.coverage_pct >= det.min_fullscreen_coverage_pct)
            .unwrap_or(false);
        let gpu_ok_only = gpu_util.map(|u| u >= det.gpu_only_util_threshold_pct).unwrap_or(false)
            && soft_allowed && !fg_known_nongame_fullscreen;

        // Manual override is the highest priority.
        match override_val {
            Some(true) => {
                if !self.gaming {
                    log_gaming_change(true, "manual_override", "manual override: gaming mode ON");
                }
                self.gaming = true;
                self.source = "manual_override".into();
                self.reason = "manual override ON".into();
                self.normal_since = None;
                self.fs_count = 0;
                self.gpu_only_count = 0;
                return self.status(hard, foreground, gpu_util, soft_allowed, cooldown_remaining_seconds);
            }
            Some(false) => {
                if self.gaming {
                    log_gaming_change(false, "manual_override_off", "manual override: gaming mode OFF");
                }
                self.gaming = false;
                self.source = "manual_override_off".into();
                self.reason = "manual override OFF".into();
                self.normal_since = None;
                self.fs_count = 0;
                self.gpu_only_count = 0;
                return self.status(hard, foreground, gpu_util, soft_allowed, cooldown_remaining_seconds);
            }
            None => {}
        }

        // Advance per-tick confirmation counters.
        let fs_entry_ok = det.use_fullscreen && fg_ok && (!det.fullscreen_requires_gpu || gpu_ok_fs);
        if fs_entry_ok { self.fs_count = self.fs_count.saturating_add(1); } else { self.fs_count = 0; }
        if det.use_gpu_only && gpu_ok_only { self.gpu_only_count = self.gpu_only_count.saturating_add(1); } else { self.gpu_only_count = 0; }

        if self.gaming {
            let hard_evidence = !hard.is_empty();
            // Once gaming was confirmed, a full-screen candidate keeps holding
            // gaming while it remains the foreground app (GPU utilisation can
            // legitimately dip in menus/loading screens).
            let fs_stay = det.use_fullscreen && fg_ok;
            let gpu_stay = det.use_gpu_only && gpu_ok_only;
            let evidence = hard_evidence || fs_stay || gpu_stay;
            if evidence {
                self.normal_since = None;
                if !hard_evidence && fs_stay {
                    self.source = if det.fullscreen_requires_gpu { "fullscreen_gpu".into() } else { "fullscreen".into() };
                }
                self.reason = describe_evidence(&hard, foreground.as_ref(), gpu_util, gpu_ok_only, false);
            } else {
                let since = *self.normal_since.get_or_insert(now);
                let elapsed = now.duration_since(since).as_secs_f64();
                if elapsed >= grace {
                    log_gaming_change(false, "exit_grace", &format!("no game evidence for {:.1}s; gaming OFF", elapsed));
                    self.gaming = false;
                    self.source.clear();
                    self.reason = "no evidence for exit grace".into();
                    self.normal_since = None;
                    self.fs_count = 0;
                    self.gpu_only_count = 0;
                } else {
                    self.reason = format!("no evidence; exiting in {:.1}s unless a signal returns", grace - elapsed);
                }
            }
        } else {
            self.normal_since = None;
            if !hard.is_empty() {
                self.gaming = true;
                self.source = "process_rule".into();
                self.reason = describe_evidence(&hard, foreground.as_ref(), gpu_util, gpu_ok_only, true);
                self.fs_count = 0;
                self.gpu_only_count = 0;
                log_gaming_change(true, "process_rule", &self.reason);
            } else if det.use_fullscreen && fs_entry_ok && self.fs_count >= det.fullscreen_confirm_samples.max(1) {
                self.gaming = true;
                self.source = if det.fullscreen_requires_gpu { "fullscreen_gpu".into() } else { "fullscreen".into() };
                self.reason = describe_evidence(&hard, foreground.as_ref(), gpu_util, gpu_ok_only, true);
                log_gaming_change(true, &self.source, &self.reason);
            } else if det.use_gpu_only && self.gpu_only_count >= det.gpu_only_confirm_samples.max(1) {
                self.gaming = true;
                self.source = "gpu_only".into();
                self.reason = describe_evidence(&hard, foreground.as_ref(), gpu_util, gpu_ok_only, true);
                log_gaming_change(true, &self.source, &self.reason);
            } else if !hard.is_empty() {
                // unreachable (hard check above) – keeps the structure obvious
            } else {
                if hard.is_empty() {
                    // Helpful status when candidates are being confirmed.
                    if det.use_fullscreen && fg_ok {
                        self.reason = format!("fullscreen candidate ({}/{})", self.fs_count, det.fullscreen_confirm_samples.max(1));
                    } else if det.use_gpu_only && gpu_ok_only {
                        self.reason = format!("GPU workload candidate ({}/{})", self.gpu_only_count, det.gpu_only_confirm_samples.max(1));
                    } else {
                        self.reason.clear();
                    }
                }
            }
        }
        self.status(hard, foreground, gpu_util, soft_allowed, cooldown_remaining_seconds)
    }

    fn status(
        &self,
        hard: Vec<GameProcess>,
        foreground: Option<ForegroundStatus>,
        gpu_util: Option<f32>,
        soft_allowed: bool,
        cooldown_remaining_seconds: f64,
    ) -> DetectionStatus {
        DetectionStatus {
            gaming: self.gaming,
            source: self.source.clone(),
            reason: self.reason.clone(),
            detected_games: hard,
            foreground,
            fullscreen_samples: self.fs_count,
            gpu_only_samples: self.gpu_only_count,
            gpu_utilization_pct: gpu_util,
            soft_allowed,
            cooldown_remaining_seconds: cooldown_remaining_seconds.max(0.0),
        }
    }
}

fn describe_evidence(hard: &[GameProcess], fg: Option<&ForegroundStatus>, gpu_util: Option<f32>, gpu_only: bool, entering: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !hard.is_empty() {
        parts.push(format!("process: {}", hard.iter().take(4).map(|g| g.name.clone()).collect::<Vec<_>>().join(", ")));
    }
    if let Some(f) = fg {
        if f.fullscreen_eligible {
            parts.push(format!("fullscreen: {} \"{}\" ({:.0}%)", f.process_name, f.title, f.coverage_pct));
        }
    }
    if let Some(u) = gpu_util {
        parts.push(format!("GPU {:.0}%{}", u, if gpu_only { " (gpu-only threshold)" } else { "" }));
    }
    if parts.is_empty() {
        if entering { "detected".into() } else { "holding".into() }
    } else {
        parts.join("; ")
    }
}

fn log_gaming_change(gaming: bool, source: &str, reason: &str) {
    if gaming {
        crate::logger::info(format!("GAMING ON source={} reason={}", source, reason));
    } else {
        crate::logger::info(format!("GAMING OFF source={} reason={}", source, reason));
    }
    let _ = now_epoch_secs();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn cfg_for_tests() -> Config {
        let mut c = Config::default();
        c.game_watch.include_steam_libraries = false;
        c.game_watch.extra_dirs = Vec::new();
        c.game_watch.extra_process_names = vec!["mygame.exe".into()];
        c.game_watch.exclude_substrings = vec!["crash".into()];
        c.game_watch.fullscreen_allowlist = vec!["chrome.exe".into()];
        c.detection = DetectionConfig::default();
        c.detection.use_fullscreen = true;
        c.detection.fullscreen_requires_gpu = true;
        c.detection.fullscreen_confirm_samples = 2;
        c.detection.use_gpu_only = true;
        c.detection.gpu_only_util_threshold_pct = 65.0;
        c.detection.gpu_only_confirm_samples = 3;
        c.detection.gpu_util_threshold_pct = 45.0;
        c.game_watch.exit_grace_seconds = 2.0;
        c
    }

    fn fg(eligible: bool) -> ForegroundStatus {
        ForegroundStatus { pid: 1234, title: "Some Game".into(), process_name: "newgame.exe".into(),
            coverage_pct: 100.0, has_caption: false, d3d_fullscreen: true,
            fullscreen_eligible: eligible, allowlisted: false }
    }

    fn hard(name: &str) -> Vec<GameProcess> {
        vec![GameProcess { pid: 1, name: name.into(), path: String::new() }]
    }

    #[test]
    fn process_rule_enters_immediately() {
        let cfg = cfg_for_tests();
        let mut d = GameDetector::new(&cfg);
        let t = Instant::now();
        let s = d.evaluate(&cfg, t, hard("MyGame.exe"), None, None, false, None, 0.0);
        assert!(s.gaming);
        assert_eq!(s.source, "process_rule");
    }

    #[test]
    fn fullscreen_needs_confirm_and_gpu() {
        let cfg = cfg_for_tests();
        let mut d = GameDetector::new(&cfg);
        let t = Instant::now();
        // GPU below threshold -> no trigger, counter resets.
        let s = d.evaluate(&cfg, t, vec![], Some(fg(true)), Some(20.0), true, None, 0.0);
        assert!(!s.gaming);
        let s = d.evaluate(&cfg, t + Duration::from_secs(2), vec![], Some(fg(true)), Some(60.0), true, None, 0.0);
        assert!(!s.gaming);
        assert_eq!(s.fullscreen_samples, 1);
        let s = d.evaluate(&cfg, t + Duration::from_secs(4), vec![], Some(fg(true)), Some(60.0), true, None, 0.0);
        assert!(s.gaming);
        assert_eq!(s.source, "fullscreen_gpu");
    }

    #[test]
    fn fullscreen_allowlisted_does_not_trigger() {
        let cfg = cfg_for_tests();
        let mut d = GameDetector::new(&cfg);
        let t = Instant::now();
        let mut f = fg(false);
        f.allowlisted = true;
        for i in 0..10 {
            let s = d.evaluate(&cfg, t + Duration::from_secs(i), vec![], Some(f.clone()), Some(90.0), true, None, 0.0);
            assert!(!s.gaming);
        }
    }

    #[test]
    fn self_cooldown_blocks_soft_signals() {
        let cfg = cfg_for_tests();
        let mut d = GameDetector::new(&cfg);
        let t = Instant::now();
        for i in 0..10 {
            let s = d.evaluate(&cfg, t + Duration::from_secs(i), vec![], Some(fg(true)), Some(90.0), false, None, 5.0);
            assert!(!s.gaming);
        }
        // Hard process evidence ignores the cooldown.
        let s = d.evaluate(&cfg, t + Duration::from_secs(12), hard("MyGame.exe"), None, None, false, None, 5.0);
        assert!(s.gaming);
    }

    #[test]
    fn gpu_only_requires_sustained_high_util() {
        let cfg = cfg_for_tests();
        let mut d = GameDetector::new(&cfg);
        let t = Instant::now();
        let s1 = d.evaluate(&cfg, t, vec![], None, Some(70.0), true, None, 0.0);
        assert!(!s1.gaming);
        let s2 = d.evaluate(&cfg, t + Duration::from_secs(2), vec![], None, Some(70.0), true, None, 0.0);
        assert!(!s2.gaming);
        // Dip breaks the streak.
        let s3 = d.evaluate(&cfg, t + Duration::from_secs(4), vec![], None, Some(20.0), true, None, 0.0);
        assert!(!s3.gaming);
        let s4 = d.evaluate(&cfg, t + Duration::from_secs(6), vec![], None, Some(70.0), true, None, 0.0);
        assert!(!s4.gaming);
        let s5 = d.evaluate(&cfg, t + Duration::from_secs(8), vec![], None, Some(70.0), true, None, 0.0);
        assert!(!s5.gaming);
        let s6 = d.evaluate(&cfg, t + Duration::from_secs(10), vec![], None, Some(70.0), true, None, 0.0);
        assert!(s6.gaming);
        assert_eq!(s6.source, "gpu_only");
    }

    #[test]
    fn exit_requires_grace_without_evidence() {
        let cfg = cfg_for_tests();
        let mut d = GameDetector::new(&cfg);
        let t = Instant::now();
        let _ = d.evaluate(&cfg, t, hard("MyGame.exe"), None, None, true, None, 0.0);
        assert!(d.gaming);
        // The grace clock starts when evidence first disappears (t+1s).
        let s = d.evaluate(&cfg, t + Duration::from_secs(1), vec![], None, None, true, None, 0.0);
        assert!(s.gaming, "still within exit grace");
        let s = d.evaluate(&cfg, t + Duration::from_secs(2) + Duration::from_millis(500), vec![], None, None, true, None, 0.0);
        assert!(s.gaming, "1.5s after evidence vanished -> still within 2s grace");
        let s = d.evaluate(&cfg, t + Duration::from_secs(3) + Duration::from_millis(200), vec![], None, None, true, None, 0.0);
        assert!(!s.gaming, "grace elapsed");
    }

    #[test]
    fn fullscreen_holds_gaming_after_process_rule_trigger() {
        let cfg = cfg_for_tests();
        let mut d = GameDetector::new(&cfg);
        let t = Instant::now();
        let _ = d.evaluate(&cfg, t, hard("MyGame.exe"), Some(fg(true)), Some(60.0), true, None, 0.0);
        // Process disappeared and GPU util dropped, but fullscreen game is still foreground.
        let s = d.evaluate(&cfg, t + Duration::from_secs(5), vec![], Some(fg(true)), None, true, None, 0.0);
        assert!(s.gaming);
        assert_eq!(s.source, "fullscreen_gpu");
    }

    #[test]
    fn manual_override_on_and_off() {
        let cfg = cfg_for_tests();
        let mut d = GameDetector::new(&cfg);
        let t = Instant::now();
        let s = d.evaluate(&cfg, t, vec![], None, None, true, Some(true), 0.0);
        assert!(s.gaming);
        assert_eq!(s.source, "manual_override");
        let s = d.evaluate(&cfg, t + Duration::from_secs(1), vec![], None, None, true, Some(false), 0.0);
        assert!(!s.gaming);
        assert_eq!(s.source, "manual_override_off");
    }

    #[test]
    fn process_only_preset_disables_soft_signals() {
        let mut cfg = cfg_for_tests();
        assert!(crate::config::apply_detection_preset(&mut cfg, "process_only"));
        let mut d = GameDetector::new(&cfg);
        let t = Instant::now();
        for i in 0..20 {
            let s = d.evaluate(&cfg, t + Duration::from_secs(i), vec![], Some(fg(true)), Some(99.0), true, None, 0.0);
            assert!(!s.gaming);
        }
    }
}
