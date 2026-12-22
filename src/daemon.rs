//! Rust daemon: HTTP proxy, FIFO queue actor, model lifecycle and game watcher.

use crate::config::*;
use crate::detect::*;
use crate::gpu;
use crate::logger;
use crate::policy;
use crate::status::*;
use crate::util;
use anyhow::{anyhow, Result};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use http::header::{HeaderName, HeaderValue, CONTENT_LENGTH, CONTENT_TYPE};
use http::{HeaderMap, Method, Response, StatusCode};
use http_body_util::{combinators::UnsyncBoxBody, BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::fs::OpenOptions;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch, Semaphore};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;

const HTML_DASHBOARD: &str = include_str!("../static/index.html");

type RespBody = UnsyncBoxBody<Bytes, std::io::Error>;

// ---------------------------------------------------------------------------
// shared state
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct Stats {
    pub requests_received: AtomicU64,
    pub requests_completed: AtomicU64,
    pub requests_failed: AtomicU64,
    pub load_failures: AtomicU64,
    pub prepare_failed: AtomicU64,
    pub game_mode_entries: AtomicU64,
    pub game_mode_exits: AtomicU64,
    pub idle_unloads: AtomicU64,
    pub unloads: AtomicU64,
    pub manual_unloads: AtomicU64,
    pub upstream_starts: AtomicU64,
    pub queue_rejected: AtomicU64,
    pub queue_discarded: AtomicU64,
}

impl Stats {
    pub fn to_json(&self) -> Value {
        let g = |a: &AtomicU64| a.load(Ordering::SeqCst);
        json!({
            "requests_received": g(&self.requests_received),
            "requests_completed": g(&self.requests_completed),
            "requests_failed": g(&self.requests_failed),
            "load_failures": g(&self.load_failures),
            "prepare_failed": g(&self.prepare_failed),
            "game_mode_entries": g(&self.game_mode_entries),
            "game_mode_exits": g(&self.game_mode_exits),
            "idle_unloads": g(&self.idle_unloads),
            "unloads": g(&self.unloads),
            "manual_unloads": g(&self.manual_unloads),
            "upstream_starts": g(&self.upstream_starts),
            "queue_rejected": g(&self.queue_rejected),
            "queue_discarded": g(&self.queue_discarded),
        })
    }
}

pub enum Control {
    Evict,
    Unload(oneshot::Sender<Vec<String>>),
    Shutdown(oneshot::Sender<()>),
}

pub struct Shared {
    pub home: PathBuf,
    pub cfg: Arc<Config>,
    pub start_epoch: u64,
    pub gaming: AtomicBool,
    pub game_override: Mutex<Option<bool>>,
    pub busy: AtomicBool,
    pub pending: AtomicUsize,
    pub last_inference_epoch: AtomicU64,
    pub last_used_epoch: Mutex<HashMap<String, u64>>,
    pub detection: Mutex<DetectionStatus>,
    pub game_dirs: Mutex<Vec<String>>,
    pub active_tier: Mutex<Option<String>>,
    pub inflight_id: Mutex<Option<String>>,
    pub stats: Stats,
    pub last_selection: Mutex<Option<SelectionInfo>>,
    pub last_result: Mutex<Option<LastResult>>,
    pub control_tx: mpsc::UnboundedSender<Control>,
    pub http: reqwest::Client,
    pub queue_permits: Arc<Semaphore>,
    pub shutdown_tx: Arc<watch::Sender<bool>>,
    pub managed_pid: AtomicU32,
    pub next_ticket: AtomicU64,
    pub watch_stop: AtomicBool,
}

impl Shared {
    pub fn ttl_active(&self) -> u64 {
        if self.gaming.load(Ordering::SeqCst) {
            self.cfg.ttl.gaming_idle_seconds
        } else {
            self.cfg.ttl.normal_idle_seconds
        }
    }
}

struct Ticket {
    id: String,
    endpoint: String,
    native: bool,
    requested_model: String,
    preference: Option<String>,
    stream_requested: bool,
    enqueued_at: Instant,
    ready_tx: oneshot::Sender<Result<SelectionInfo, String>>,
    done_rx: oneshot::Receiver<bool>,
    cancelled: Arc<AtomicBool>,
    stats_permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

const QUEUE_EXPIRED_ERR: &str = "queue_expired";
const QUEUE_CANCELLED_ERR: &str = "queue_cancelled";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueueDiscard {
    ClientClosed,
    TooOld,
}

impl QueueDiscard {
    fn as_str(self) -> &'static str {
        match self {
            QueueDiscard::ClientClosed => "client_closed",
            QueueDiscard::TooOld => "too_old",
        }
    }
}

/// Decide whether a queued ticket must be dropped before doing any work.
/// A disconnected/cancelled source request wins over the age check.
fn queue_discard_reason(cancelled: bool, age_secs: f64, max_age_secs: u64) -> Option<QueueDiscard> {
    if cancelled {
        return Some(QueueDiscard::ClientClosed);
    }
    if max_age_secs > 0 && age_secs > max_age_secs as f64 {
        return Some(QueueDiscard::TooOld);
    }
    None
}

/// Marks the queued request as cancelled if the HTTP handler future is
/// dropped while waiting for the model (client closed the connection).
struct ClientCancelGuard {
    flag: Arc<AtomicBool>,
    armed: bool,
}

impl ClientCancelGuard {
    fn new(flag: Arc<AtomicBool>) -> Self {
        Self { flag, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ClientCancelGuard {
    fn drop(&mut self) {
        if self.armed && !self.flag.swap(true, Ordering::SeqCst) {
            logger::info("client request closed while waiting in queue; marked cancelled");
        }
    }
}

// ---------------------------------------------------------------------------
// Dispatcher / model lifecycle
// ---------------------------------------------------------------------------

struct Dispatcher {
    cfg: Arc<Config>,
    shared: Arc<Shared>,
    client: reqwest::Client,
    managed_child: Option<Child>,
}

impl Dispatcher {
    fn base(&self) -> String { self.cfg.upstream_url() }

    async fn upstream_healthy(&self) -> bool {
        let url = format!("{}/api/version", self.base());
        match self.client.get(url).timeout(Duration::from_millis(1500)).send().await {
            Ok(r) => r.status().is_success(),
            Err(_) => false,
        }
    }

    async fn ps_models(&self) -> Result<Value, String> {
        let url = format!("{}/api/ps", self.base());
        let r = self.client.get(url).timeout(Duration::from_secs(10)).send().await
            .map_err(|e| format!("GET /api/ps: {e}"))?;
        if !r.status().is_success() {
            return Err(format!("GET /api/ps -> HTTP {}", r.status()));
        }
        r.json::<Value>().await.map_err(|e| format!("parse /api/ps: {e}"))
    }

    async fn ensure_upstream(&mut self, reason: &str) -> Result<(), String> {
        if self.cfg.backend_mode() != "ollama" {
            return Err(format!("backend '{}' is not wired yet", self.cfg.backend_mode()));
        }
        if self.upstream_healthy().await { return Ok(()); }
        let exe = self.cfg.resolve_ollama_exe().ok_or_else(|| "找不到 ollama.exe，请先安装 Ollama 或在设置中指定路径".to_string())?;
        let log_path = self.shared.home.join("logs").join("ollama-upstream.log");
        let file = OpenOptions::new().create(true).append(true).open(&log_path)
            .map_err(|e| format!("open {}: {e}", log_path.display()))?;
        let file2 = file.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&exe);
        cmd.arg("serve").current_dir(&self.shared.home).stdin(Stdio::null()).stdout(Stdio::from(file)).stderr(Stdio::from(file2));
        for (k, v) in self.cfg.effective_upstream_env() { cmd.env(k, v); }
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        let child = cmd.spawn().map_err(|e| format!("spawn ollama serve: {e}"))?;
        let pid = child.id();
        logger::info(format!("starting private Ollama upstream pid={pid} reason={reason} url={}", self.base()));
        self.shared.managed_pid.store(pid, Ordering::SeqCst);
        self.managed_child = Some(child);
        self.shared.stats.upstream_starts.fetch_add(1, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(self.cfg.upstream.start_timeout_seconds.max(5));
        loop {
            if let Some(child) = self.managed_child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(format!("Ollama upstream exited early: {status}"));
                }
            }
            if self.upstream_healthy().await {
                logger::info(format!("private Ollama upstream ready pid={pid}"));
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!("timed out waiting for Ollama upstream at {}", self.base()));
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }

    fn placement_ok(spec: &ModelSpec, info: &Value) -> bool {
        let size = info.get("size").and_then(Value::as_f64).unwrap_or(0.0);
        let vram = info.get("size_vram").and_then(Value::as_f64).unwrap_or(0.0);
        if spec.gpu {
            size > 0.0 && vram >= size * 0.90
        } else {
            vram <= (256.0 * 1024.0 * 1024.0_f64).max(size * 0.05)
        }
    }

    async fn warmup(&mut self, tier: &str) -> Result<Value, String> {
        let spec = self.cfg.model(tier).unwrap();
        let name = spec.name.clone();
        let ttl = self.shared.ttl_active();
        let body = json!({
            "model": name.clone(),
            "keep_alive": ttl + 60,
            "think": self.cfg.default_think,
            "options": {"num_ctx": spec.num_ctx},
        });
        let timeout = self.cfg.request.load_timeout_seconds.max(10);
        logger::info(format!("loading model name={} tier={} ctx={} timeout_s={}", name, tier, spec.num_ctx, timeout));
        let url = format!("{}/api/generate", self.base());
        let resp = self.client.post(url).timeout(Duration::from_secs(timeout)).json(&body).send().await
            .map_err(|e| format!("warmup request: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("warmup HTTP {}: {}", status, snippet(&text, 400)));
        }
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(err) = v.get("error").and_then(Value::as_str) {
                return Err(format!("warmup error: {err}"));
            }
        }
        let mut info_opt: Option<Value> = None;
        for _ in 0..25 {
            if let Ok(ps) = self.ps_models().await {
                if let Some(i) = policy::loaded_map(&ps).get(&name) {
                    info_opt = Some(i.clone());
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let info = info_opt.ok_or_else(|| "model is not listed in /api/ps after warmup".to_string())?;
        if !Self::placement_ok(spec, &info) {
            return Err(format!(
                "wrong placement: size_vram={} size={} expected_gpu={}",
                info.get("size_vram").unwrap_or(&Value::Null), info.get("size").unwrap_or(&Value::Null), spec.gpu
            ));
        }
        Ok(info)
    }

    async fn unload_model(&mut self, name: &str, reason: &str) -> bool {
        if self.cfg.backend_mode() == "llama_cpp" {
            return self.stop_llama_server(reason);
        }
        if self.cfg.backend_mode() == "external_openai" {
            return self.stop_external(reason).await;
        }
        let url = format!("{}/api/generate", self.base());
        let wait = self.cfg.request.unload_wait_seconds.max(1);
        let timeout = (wait + 20).max(30);
        let body = json!({"model": name, "keep_alive": 0});
        let _ = self.client.post(url).timeout(Duration::from_secs(timeout)).json(&body).send().await;
        let deadline = Instant::now() + Duration::from_secs(wait);
        let mut gone = false;
        while Instant::now() < deadline {
            if let Ok(ps) = self.ps_models().await {
                if !policy::loaded_map(&ps).contains_key(name) { gone = true; break; }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if gone {
            logger::info(format!("model unloaded name={} reason={}", name, reason));
            self.shared.stats.unloads.fetch_add(1, Ordering::SeqCst);
        } else {
            logger::warn(format!("model still present after unload request name={} reason={}", name, reason));
        }
        gone
    }

    async fn unload_all_loaded(&mut self, reason: &str) -> Vec<String> {
        if self.cfg.backend_mode() == "llama_cpp" {
            let tier = self.shared.active_tier.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut out = Vec::new();
            if let Some(t) = tier {
                if let Some(spec) = self.cfg.model(&t) { out.push(spec.name.clone()); }
                self.stop_llama_server(reason);
            }
            return out;
        }
        if self.cfg.backend_mode() == "external_openai" {
            let name = self.selected_external_model_name();
            if self.stop_external(reason).await {
                return if name.is_empty() { Vec::new() } else { vec![name] };
            }
            return Vec::new();
        }
        let mut unloaded = Vec::new();
        if let Ok(ps) = self.ps_models().await {
            let names: Vec<String> = policy::loaded_map(&ps).keys().cloned().collect();
            for name in names {
                self.unload_model(&name, reason).await;
                unloaded.push(name);
            }
        }
        unloaded
    }

    async fn ensure_target_loaded(&mut self, tier: &str) -> Result<(Value, bool), String> {
        let spec = self.cfg.model(tier).unwrap();
        let name = spec.name.clone();
        let ps = self.ps_models().await?;
        let loaded = policy::loaded_map(&ps);
        if let Some(info) = loaded.get(&name) {
            if Self::placement_ok(spec, info) {
                let others: Vec<String> = loaded.keys().filter(|k| **k != name).cloned().collect();
                for other in others { self.unload_model(&other, "switch_model").await; }
                return Ok((info.clone(), false));
            }
        }
        for other in loaded.keys().cloned().collect::<Vec<_>>() {
            self.unload_model(&other, "switch_model").await;
        }
        let info = self.warmup(tier).await?;
        Ok((info, true))
    }

    async fn prepare(&mut self, ticket: &Ticket) -> Result<SelectionInfo, String> {
        if self.cfg.backend_mode() == "llama_cpp" {
            return self.prepare_llama_cpp(ticket).await;
        }
        if self.cfg.backend_mode() == "external_openai" {
            return self.prepare_external(ticket).await;
        }
        let t0 = Instant::now();
        if !self.upstream_healthy().await {
            self.ensure_upstream("request").await?;
        }
        let ps = self.ps_models().await?;
        let loaded = policy::loaded_map(&ps);
        let names: HashSet<String> = loaded.keys().cloned().collect();
        let gpu_stats = gpu::query_gpu(&self.cfg);
        let available = policy::compute_available_gib(gpu_stats.as_ref(), policy::loaded_vram_bytes(&ps));
        let gaming = self.shared.gaming.load(Ordering::SeqCst);
        let (candidates, reason) = policy::choose_candidates(
            &self.cfg, ticket.preference.as_deref(), gaming, &names, available,
        );
        logger::info(format!(
            "SELECT id={} requested={} preference={} gaming={} vram_free={:?} available_if_unloaded={:?} loaded={:?} candidates={:?} reason={}",
            ticket.id, ticket.requested_model, ticket.preference.as_deref().unwrap_or("auto"), gaming,
            gpu_stats.as_ref().map(|g| g.free_gib()), available.map(|a| (a * 100.0).round() / 100.0),
            names, candidates, reason
        ));
        let mut tried: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for tier in &candidates {
            tried.push(tier.clone());
            let spec = self.cfg.model(tier).unwrap().clone();
            match self.ensure_target_loaded(tier).await {
                Ok((info, loaded_now)) => {
                    let elapsed = t0.elapsed().as_secs_f64();
                    let now_ep = util::now_epoch_secs();
                    self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).insert(spec.name.clone(), now_ep);
                    let gaming_now = self.shared.gaming.load(Ordering::SeqCst);
                    let ttl = if gaming_now { self.cfg.ttl.gaming_idle_seconds } else { self.cfg.ttl.normal_idle_seconds };
                    let size_vram = info.get("size_vram").and_then(Value::as_f64).unwrap_or(0.0);
                    let selection = SelectionInfo {
                        id: ticket.id.clone(),
                        time: util::local_timestamp(),
                        requested_model: ticket.requested_model.clone(),
                        preference: ticket.preference.clone(),
                        model: spec.name.clone(),
                        tier: tier.clone(),
                        reason: if tried.len() == 1 { reason.clone() } else { format!("{};fallback_after={}", reason, errors.join(" | ")) },
                        gaming: gaming_now,
                        gpu: spec.gpu,
                        loaded_now,
                        load_seconds: (elapsed * 100.0).round() / 100.0,
                        queue_wait_seconds: 0.0,
                        vram_free_gib: gpu_stats.as_ref().map(|g| (g.free_gib() * 100.0).round() / 100.0),
                        available_if_unloaded_gib: available.map(|a| (a * 100.0).round() / 100.0),
                        size_vram_bytes: size_vram as u64,
                        context_length: info.get("context_length").and_then(Value::as_u64).map(|v| v as u32),
                        ttl_seconds: ttl,
                    };
                    *self.shared.last_selection.lock().unwrap_or_else(|e| e.into_inner()) = Some(selection.clone());
                    logger::info(format!(
                        "LOADED id={} model={} tier={} loaded_now={} elapsed_s={:.2} size_vram={} ctx={:?} ttl={}",
                        ticket.id, selection.model, tier, loaded_now, elapsed, size_vram, selection.context_length, ttl
                    ));
                    return Ok(selection);
                }
                Err(e) => {
                    logger::warn(format!("could not load tier={} model={}: {}", tier, spec.name, e));
                    errors.push(format!("{tier}: {e}"));
                    self.shared.stats.load_failures.fetch_add(1, Ordering::SeqCst);
                    let _ = self.unload_model(&spec.name, "load_failed").await;
                }
            }
        }
        Err(format!("所有候选模型都加载失败: {}", errors.join(" | ")))
    }

    async fn after_request(&mut self, sel: &SelectionInfo, success: bool) {
        let now = util::now_epoch_secs();
        self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).insert(sel.model.clone(), now);
        if success { self.shared.stats.requests_completed.fetch_add(1, Ordering::SeqCst); }
        else { self.shared.stats.requests_failed.fetch_add(1, Ordering::SeqCst); }
        *self.shared.last_result.lock().unwrap_or_else(|e| e.into_inner()) = Some(LastResult {
            id: sel.id.clone(), model: sel.model.clone(), tier: sel.tier.clone(), success,
            finished_at: util::local_timestamp(),
        });
        self.shared.last_inference_epoch.store(now, Ordering::SeqCst);
        let gaming = self.shared.gaming.load(Ordering::SeqCst);
        if gaming && sel.gpu {
            logger::info(format!("game active after request: unloading GPU model={}", sel.model));
            if self.unload_model(&sel.model, "gaming_after_request").await {
                self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).remove(&sel.model);
            }
        }
    }

    async fn reap_idle(&mut self) {
        if self.cfg.backend_mode() != "ollama" {
            self.reap_idle_other().await;
            return;
        }
        let Ok(ps) = self.ps_models().await else { return; };
        let loaded = policy::loaded_map(&ps);
        if loaded.is_empty() { return; }
        let now = util::now_epoch_secs();
        let gaming = self.shared.gaming.load(Ordering::SeqCst);
        let ttl = if gaming { self.cfg.ttl.gaming_idle_seconds } else { self.cfg.ttl.normal_idle_seconds };
        for name in loaded.keys().cloned().collect::<Vec<_>>() {
            let last = self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).get(&name).copied().unwrap_or(now);
            let idle = now.saturating_sub(last);
            if idle >= ttl {
                logger::info(format!("idle timeout: unloading model={} idle_s={} ttl_s={} gaming={}", name, idle, ttl, gaming));
                self.shared.stats.idle_unloads.fetch_add(1, Ordering::SeqCst);
                self.unload_model(&name, "idle_timeout").await;
                self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).remove(&name);
            }
        }
    }

    fn finish_busy(&self) {
        self.shared.busy.store(false, Ordering::SeqCst);
        *self.shared.inflight_id.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    async fn handle_ticket(&mut self, ticket: Ticket) {
        let queue_wait = ticket.enqueued_at.elapsed().as_secs_f64();
        let max_age = {
            let a = self.cfg.queue.max_age_seconds;
            if a > 0 { a } else { self.cfg.queue.max_wait_seconds }
        };
        if let Some(reason) = queue_discard_reason(
            ticket.cancelled.load(Ordering::SeqCst), queue_wait, max_age,
        ) {
            // Drop before loading any model or touching GPU/upstream state.
            self.shared.pending.fetch_sub(1, Ordering::SeqCst);
            self.shared.stats.queue_discarded.fetch_add(1, Ordering::SeqCst);
            logger::info(format!(
                "DISCARD queued request id={} reason={} age_s={:.2} max_age_s={}",
                ticket.id, reason.as_str(), queue_wait, max_age
            ));
            let _ = ticket.ready_tx.send(Err(match reason {
                QueueDiscard::TooOld => QUEUE_EXPIRED_ERR.to_string(),
                QueueDiscard::ClientClosed => QUEUE_CANCELLED_ERR.to_string(),
            }));
            return;
        }
        self.shared.pending.fetch_sub(1, Ordering::SeqCst);
        self.shared.busy.store(true, Ordering::SeqCst);
        *self.shared.inflight_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(ticket.id.clone());
        match self.prepare(&ticket).await {
            Ok(mut sel) => {
                sel.queue_wait_seconds = (queue_wait * 100.0).round() / 100.0;
                *self.shared.last_selection.lock().unwrap_or_else(|e| e.into_inner()) = Some(sel.clone());
                if ticket.cancelled.load(Ordering::SeqCst) {
                    logger::info(format!("request id={} cancelled before forwarding; releasing", ticket.id));
                    self.after_request(&sel, false).await;
                    self.finish_busy();
                    return;
                }
                if ticket.ready_tx.send(Ok(sel.clone())).is_err() {
                    logger::info(format!("request id={} abandoned while loading; releasing", ticket.id));
                    self.after_request(&sel, false).await;
                    self.finish_busy();
                    return;
                }
                drop(ticket.stats_permit);
                let success = ticket.done_rx.await.unwrap_or(false);
                logger::info(format!("DONE id={} success={} model={}", ticket.id, success, sel.model));
                self.after_request(&sel, success).await;
            }
            Err(e) => {
                logger::warn(format!("PREPARE FAILED id={} error={}", ticket.id, e));
                self.shared.stats.prepare_failed.fetch_add(1, Ordering::SeqCst);
                let _ = ticket.ready_tx.send(Err(e));
            }
        }
        self.finish_busy();
    }

    async fn run(
        mut self,
        mut ticket_rx: mpsc::UnboundedReceiver<Ticket>,
        mut ctrl_rx: mpsc::UnboundedReceiver<Control>,
    ) {
        logger::info(format!("dispatcher starting backend={} upstream={}", self.cfg.backend_mode(), self.base()));
        if self.cfg.backend_mode() == "ollama" {
            if let Err(e) = self.ensure_upstream("startup").await {
                logger::warn(format!("upstream unavailable at startup (will retry on demand): {e}"));
            } else {
                self.unload_all_loaded("startup_cleanup").await;
            }
        } else {
            logger::info(format!("backend {} selected; no server is started while idle", self.cfg.backend_mode()));
        }
        let interval = Duration::from_secs_f64(self.cfg.ttl.reaper_interval_seconds.max(0.3));
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                ctrl = ctrl_rx.recv() => {
                    match ctrl {
                        Some(Control::Evict) => {
                            logger::info("EVICT requested by game watcher");
                            self.unload_all_loaded("game_start").await;
                            self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).clear();
                        }
                        Some(Control::Unload(ack)) => {
                            let names = self.unload_all_loaded("manual_unload").await;
                            self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).clear();
                            self.shared.stats.manual_unloads.fetch_add(1, Ordering::SeqCst);
                            let _ = ack.send(names);
                        }
                        Some(Control::Shutdown(ack)) => {
                            logger::info("dispatcher shutting down");
                            self.unload_all_loaded("guardian_shutdown").await;
                            self.stop_managed_child();
                            let _ = ack.send(());
                            break;
                        }
                        None => break,
                    }
                }
                maybe_ticket = ticket_rx.recv() => {
                    match maybe_ticket {
                        Some(ticket) => self.handle_ticket(ticket).await,
                        None => break,
                    }
                }
                _ = ticker.tick() => {
                    self.reap_idle().await;
                }
            }
        }
        logger::info("dispatcher stopped");
    }

    fn stop_managed_child(&mut self) {
        if let Some(mut child) = self.managed_child.take() {
            logger::info(format!("stopping private Ollama upstream pid={}", child.id()));
            let _ = child.kill();
            let _ = child.wait();
            self.shared.managed_pid.store(0, Ordering::SeqCst);
        }
    }

    // -- llama.cpp managed backend -----------------------------------------
    const GIB_F: f64 = 1024.0 * 1024.0 * 1024.0;

    fn llama_estimate_bytes(tier: &str) -> f64 {
        match tier { "quality" => 7.0 * Self::GIB_F, "balanced" => 4.5 * Self::GIB_F, _ => 0.0 }
    }

    async fn llama_healthy(&self) -> bool {
        let url = format!("{}/health", self.cfg.upstream_url());
        self.client.get(url).timeout(Duration::from_millis(1200)).send().await
            .map(|r| r.status().is_success()).unwrap_or(false)
    }

    fn stop_llama_server(&mut self, reason: &str) -> bool {
        let tier = self.shared.active_tier.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut child) = self.managed_child.take() {
            logger::info(format!("stopping llama-server pid={} reason={}", child.id(), reason));
            let _ = child.kill();
            let _ = child.wait();
            self.shared.managed_pid.store(0, Ordering::SeqCst);
            self.shared.stats.unloads.fetch_add(1, Ordering::SeqCst);
            return true;
        }
        tier.is_some()
    }

    async fn ensure_llama_target(&mut self, tier: &str) -> Result<(Value, bool), String> {
        let spec = self.cfg.model(tier).unwrap().clone();
        let active = self.shared.active_tier.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if active.as_deref() == Some(tier) && self.llama_healthy().await {
            return Ok((Value::Null, false));
        }
        let tier_cfg = self.cfg.llama_cpp.tiers.get(tier).cloned().unwrap_or_default();
        if tier_cfg.model_path.trim().is_empty() {
            return Err(format!("{tier} 档还没有配置 GGUF 模型路径"));
        }
        if !std::path::Path::new(&tier_cfg.model_path).is_file() {
            return Err(format!("GGUF 文件不存在：{}", tier_cfg.model_path));
        }
        let exe = self.cfg.resolve_llama_server_exe()
            .ok_or_else(|| "未找到 llama-server.exe，请在‘模型与后端’页设置路径".to_string())?;
        if self.managed_child.is_some() || self.llama_healthy().await {
            self.stop_llama_server("switch_model");
            for _ in 0..25 {
                if !self.llama_healthy().await { break; }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        if self.llama_healthy().await {
            return Err("端口上已有其他 llama-server 在运行，当前守护进程无法接管它；请先结束旧进程".into());
        }
        let log_path = self.shared.home.join("logs").join("llama-server.log");
        let file = OpenOptions::new().create(true).append(true).open(&log_path).map_err(|e| format!("open {}: {e}", log_path.display()))?;
        let file2 = file.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&exe);
        cmd.arg("-m").arg(&tier_cfg.model_path)
            .arg("--host").arg(&self.cfg.llama_cpp.host)
            .arg("--port").arg(self.cfg.llama_cpp.port.to_string())
            .arg("-c").arg(spec.num_ctx.to_string());
        if spec.gpu { cmd.arg("-ngl").arg("99"); } else { cmd.arg("-ngl").arg("0"); }
        cmd.args(&tier_cfg.extra_args);
        cmd.stdin(Stdio::null()).stdout(Stdio::from(file)).stderr(Stdio::from(file2));
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        let child = cmd.spawn().map_err(|e| format!("启动 llama-server 失败：{e}"))?;
        let pid = child.id();
        self.shared.managed_pid.store(pid, Ordering::SeqCst);
        self.managed_child = Some(child);
        logger::info(format!("starting llama-server pid={pid} tier={tier} model={} ctx={} gpu={}", tier_cfg.model_path, spec.num_ctx, spec.gpu));
        let deadline = Instant::now() + Duration::from_secs(self.cfg.llama_cpp.startup_timeout_seconds.max(10));
        loop {
            if let Some(child) = self.managed_child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    self.shared.managed_pid.store(0, Ordering::SeqCst);
                    self.managed_child = None;
                    return Err(format!("llama-server exited early: {status}（查看 logs/llama-server.log）"));
                }
            }
            if self.llama_healthy().await { break; }
            if Instant::now() >= deadline {
                self.stop_llama_server("start_timeout");
                return Err("等待 llama-server 就绪超时".into());
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        *self.shared.active_tier.lock().unwrap_or_else(|e| e.into_inner()) = Some(tier.to_string());
        logger::info(format!("llama-server ready pid={pid} tier={tier} ctx={}", spec.num_ctx));
        Ok((Value::Null, true))
    }

    async fn prepare_llama_cpp(&mut self, ticket: &Ticket) -> Result<SelectionInfo, String> {
        let t0 = Instant::now();
        let gpu_stats = gpu::query_gpu(&self.cfg);
        let up = self.llama_healthy().await;
        if !up {
            let mut g = self.shared.active_tier.lock().unwrap_or_else(|e| e.into_inner());
            if g.is_some() { logger::warn("llama-server is not healthy; clearing active tier"); }
            *g = None;
        }
        let active = if up { self.shared.active_tier.lock().unwrap_or_else(|e| e.into_inner()).clone() } else { None };
        let mut loaded_names: HashSet<String> = HashSet::new();
        let mut loaded_bytes = 0.0;
        if let Some(t) = &active {
            if let Some(spec) = self.cfg.model(t) {
                loaded_names.insert(spec.name.clone());
                loaded_bytes = Self::llama_estimate_bytes(t);
            }
        }
        let available = policy::compute_available_gib(gpu_stats.as_ref(), loaded_bytes);
        let gaming = self.shared.gaming.load(Ordering::SeqCst);
        let (candidates, reason) = policy::choose_candidates(&self.cfg, ticket.preference.as_deref(), gaming, &loaded_names, available);
        logger::info(format!(
            "SELECT id={} backend=llama_cpp requested={} preference={} gaming={} vram_free={:?} available_if_unloaded={:?} loaded={:?} candidates={:?} reason={}",
            ticket.id, ticket.requested_model, ticket.preference.as_deref().unwrap_or("auto"), gaming,
            gpu_stats.as_ref().map(|g| g.free_gib()), available.map(|a| (a * 100.0).round() / 100.0), loaded_names, candidates, reason
        ));
        let mut tried: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for tier in &candidates {
            tried.push(tier.clone());
            let spec = self.cfg.model(tier).unwrap().clone();
            match self.ensure_llama_target(tier).await {
                Ok((_, loaded_now)) => {
                    let elapsed = t0.elapsed().as_secs_f64();
                    let now_ep = util::now_epoch_secs();
                    self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).insert(spec.name.clone(), now_ep);
                    let gaming_now = self.shared.gaming.load(Ordering::SeqCst);
                    let ttl = if gaming_now { self.cfg.ttl.gaming_idle_seconds } else { self.cfg.ttl.normal_idle_seconds };
                    let est = Self::llama_estimate_bytes(tier);
                    let selection = SelectionInfo {
                        id: ticket.id.clone(), time: util::local_timestamp(),
                        requested_model: ticket.requested_model.clone(), preference: ticket.preference.clone(),
                        model: spec.name.clone(), tier: tier.clone(),
                        reason: if tried.len() == 1 { reason.clone() } else { format!("{};fallback_after={}", reason, errors.join(" | ")) },
                        gaming: gaming_now, gpu: spec.gpu, loaded_now, load_seconds: (elapsed * 100.0).round() / 100.0,
                        queue_wait_seconds: 0.0,
                        vram_free_gib: gpu_stats.as_ref().map(|g| (g.free_gib() * 100.0).round() / 100.0),
                        available_if_unloaded_gib: available.map(|a| (a * 100.0).round() / 100.0),
                        size_vram_bytes: est as u64, context_length: Some(spec.num_ctx), ttl_seconds: ttl,
                    };
                    *self.shared.last_selection.lock().unwrap_or_else(|e| e.into_inner()) = Some(selection.clone());
                    logger::info(format!("LOADED id={} backend=llama_cpp model={} tier={} loaded_now={} elapsed_s={:.2} ttl={}", ticket.id, selection.model, tier, loaded_now, elapsed, ttl));
                    return Ok(selection);
                }
                Err(e) => {
                    logger::warn(format!("could not load llama.cpp tier={} model={}: {}", tier, spec.name, e));
                    errors.push(format!("{tier}: {e}"));
                    self.shared.stats.load_failures.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        Err(format!("所有候选模型都加载失败: {}", errors.join(" | ")))
    }

    // -- external OpenAI-compatible backend --------------------------------
    fn selected_external_model_name(&self) -> String {
        if !self.cfg.external_openai.model.trim().is_empty() {
            return self.cfg.external_openai.model.trim().to_string();
        }
        self.shared.last_selection.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|s| s.model.clone()).unwrap_or_default()
    }

    async fn external_healthy(&self) -> bool {
        let url = format!("{}/v1/models", self.cfg.upstream_url());
        let mut req = self.client.get(url).timeout(Duration::from_millis(1800));
        let key = self.cfg.external_openai.api_key.trim();
        if !key.is_empty() { req = req.header("Authorization", format!("Bearer {key}")); }
        req.send().await.map(|r| r.status().is_success()).unwrap_or(false)
    }

    async fn ensure_external_running(&mut self) -> Result<(), String> {
        if self.external_healthy().await { return Ok(()); }
        let cmd = self.cfg.external_openai.start_command.trim().to_string();
        if cmd.is_empty() {
            return Err(format!("外部后端未运行（{}），且没有配置启动命令", self.cfg.upstream_url()));
        }
        logger::info(format!("running external start_command: {cmd}"));
        run_shell_command(cmd, "start").await?;
        let deadline = Instant::now() + Duration::from_secs(self.cfg.external_openai.startup_timeout_seconds.max(5));
        loop {
            if self.external_healthy().await { logger::info("external OpenAI backend is ready"); return Ok(()); }
            if Instant::now() >= deadline { return Err(format!("等待外部后端就绪超时：{}", self.cfg.upstream_url())); }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }

    async fn stop_external(&mut self, reason: &str) -> bool {
        let cmd = self.cfg.external_openai.stop_command.trim().to_string();
        if cmd.is_empty() {
            logger::info(format!("external backend has no stop_command; cannot unload automatically ({reason})"));
            return false;
        }
        match run_shell_command(cmd, "stop").await {
            Ok(_) => {
                self.shared.stats.unloads.fetch_add(1, Ordering::SeqCst);
                logger::info(format!("external backend stop_command executed reason={reason}"));
                true
            }
            Err(e) => { logger::warn(format!("external stop_command failed: {e}")); false }
        }
    }

    async fn prepare_external(&mut self, ticket: &Ticket) -> Result<SelectionInfo, String> {
        let t0 = Instant::now();
        self.ensure_external_running().await?;
        let mut model = self.cfg.external_openai.model.trim().to_string();
        if model.is_empty() {
            let url = format!("{}/v1/models", self.cfg.upstream_url());
            let mut req = self.client.get(url).timeout(Duration::from_secs(5));
            let key = self.cfg.external_openai.api_key.trim();
            if !key.is_empty() { req = req.header("Authorization", format!("Bearer {key}")); }
            let resp = req.send().await.map_err(|e| format!("读取外部后端模型列表失败: {e}"))?;
            let v: Value = resp.json().await.map_err(|e| format!("解析外部后端模型列表失败: {e}"))?;
            model = v.get("data").and_then(Value::as_array).and_then(|a| a.first()).and_then(|m| m.get("id")).and_then(Value::as_str).unwrap_or("").to_string();
            if model.is_empty() { return Err("外部后端没有可用模型，请在‘模型与后端’页填写模型 ID".into()); }
        }
        let now_ep = util::now_epoch_secs();
        let gaming = self.shared.gaming.load(Ordering::SeqCst);
        let ttl = if gaming { self.cfg.ttl.gaming_idle_seconds } else { self.cfg.ttl.normal_idle_seconds };
        self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).insert(model.clone(), now_ep);
        let selection = SelectionInfo {
            id: ticket.id.clone(), time: util::local_timestamp(),
            requested_model: ticket.requested_model.clone(), preference: ticket.preference.clone(),
            model: model.clone(), tier: "external".into(), reason: "external_openai_backend".into(),
            gaming, gpu: !self.cfg.external_openai.stop_command.trim().is_empty(), loaded_now: false,
            load_seconds: (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0,
            queue_wait_seconds: 0.0, vram_free_gib: None, available_if_unloaded_gib: None,
            size_vram_bytes: 0, context_length: None, ttl_seconds: ttl,
        };
        *self.shared.last_selection.lock().unwrap_or_else(|e| e.into_inner()) = Some(selection.clone());
        logger::info(format!("READY id={} backend=external_openai model={} ttl={}", ticket.id, model, ttl));
        Ok(selection)
    }

    async fn reap_idle_other(&mut self) {
        let now = util::now_epoch_secs();
        let gaming = self.shared.gaming.load(Ordering::SeqCst);
        let ttl = if gaming { self.cfg.ttl.gaming_idle_seconds } else { self.cfg.ttl.normal_idle_seconds };
        if self.cfg.backend_mode() == "llama_cpp" {
            let tier = self.shared.active_tier.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let Some(t) = tier else { return; };
            let Some(spec) = self.cfg.model(&t) else { return; };
            if !self.llama_healthy().await { return; }
            let name = spec.name.clone();
            let last = self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).get(&name).copied().unwrap_or(now);
            let idle = now.saturating_sub(last);
            if idle >= ttl {
                logger::info(format!("idle timeout: stopping llama-server tier={} idle_s={} ttl_s={} gaming={}", t, idle, ttl, gaming));
                self.shared.stats.idle_unloads.fetch_add(1, Ordering::SeqCst);
                self.stop_llama_server("idle_timeout");
                self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).remove(&name);
            }
        } else if self.cfg.backend_mode() == "external_openai" {
            if self.cfg.external_openai.stop_command.trim().is_empty() { return; }
            if !self.external_healthy().await { return; }
            let expired = {
                let last_map = self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner());
                last_map.iter().find(|(_, last)| now.saturating_sub(**last) >= ttl).map(|(name, _)| name.clone())
            };
            if let Some(name) = expired {
                logger::info(format!("idle timeout: stopping external backend model={} ttl_s={} gaming={}", name, ttl, gaming));
                if self.stop_external("idle_timeout").await {
                    self.shared.stats.idle_unloads.fetch_add(1, Ordering::SeqCst);
                    self.shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).clear();
                }
            }
        }
    }
}

async fn run_shell_command(cmd: String, label: &str) -> Result<(), String> {
    let result = tokio::task::spawn_blocking(move || {
        let mut c = Command::new("cmd.exe");
        c.args(["/C", &cmd]);
        #[cfg(windows)]
        c.creation_flags(CREATE_NO_WINDOW);
        c.output()
    }).await.map_err(|e| format!("{label} task join: {e}"))?
      .map_err(|e| format!("{label} command spawn: {e}"))?;
    if result.status.success() {
        Ok(())
    } else {
        Err(format!("{label} command failed: {}", snippet(&String::from_utf8_lossy(&result.stderr), 300)))
    }
}

fn snippet(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max { out.push('…'); }
    out
}

// ---------------------------------------------------------------------------
// Backend adaptation hooks (implemented in backend.rs)
// ---------------------------------------------------------------------------

pub(crate) mod hook_exports {
    // Placeholder so backend.rs can refer to Dispatcher fields through the
    // crate-private accessors below if needed.
}

pub(crate) fn dispatcher_cfg(d: &Dispatcher) -> &Arc<Config> { &d.cfg }
pub(crate) fn dispatcher_shared(d: &Dispatcher) -> &Arc<Shared> { &d.shared }
pub(crate) fn dispatcher_client(d: &Dispatcher) -> &reqwest::Client { &d.client }
pub(crate) fn dispatcher_managed_child_mut(d: &mut Dispatcher) -> &mut Option<Child> { &mut d.managed_child }
pub(crate) fn dispatcher_base(d: &Dispatcher) -> String { d.base() }

// ---------------------------------------------------------------------------
// Game watcher thread
// ---------------------------------------------------------------------------

fn run_game_watcher(shared: Arc<Shared>) {
    let cfg = shared.cfg.clone();
    let mut detector = GameDetector::new(&cfg);
    *shared.game_dirs.lock().unwrap_or_else(|e| e.into_inner()) = detector.rules.dirs.clone();
    logger::info(format!(
        "game watcher started preset={} dirs={} allowlist={} poll={}s grace={}s",
        cfg.detection.preset, detector.rules.dirs.len(), detector.rules.fullscreen_allowlist.len(),
        cfg.game_watch.poll_seconds, cfg.game_watch.exit_grace_seconds
    ));
    let poll = Duration::from_secs_f64(cfg.game_watch.poll_seconds.clamp(0.2, 30.0));
    let mut last_reason_log = String::new();
    loop {
        if shared.watch_stop.load(Ordering::SeqCst) { break; }
        let now = Instant::now();
        let gpu_now = gpu::query_gpu(&cfg);
        let util = gpu_now.as_ref().and_then(|g| g.utilization_pct);
        let busy = shared.busy.load(Ordering::SeqCst);
        let last = shared.last_inference_epoch.load(Ordering::SeqCst);
        let now_ep = util::now_epoch_secs();
        let cooldown = if last == 0 { 0.0 } else {
            (cfg.detection.self_cooldown_seconds - now_ep.saturating_sub(last) as f64).max(0.0)
        };
        let current_gaming = detector.gaming;
        let soft_allowed = cfg.game_watch.enabled && (current_gaming || (!busy && cooldown <= 0.0));
        let override_val = *shared.game_override.lock().unwrap_or_else(|e| e.into_inner());
        let status = if cfg.game_watch.enabled || override_val.is_some() {
            detector.tick(&cfg, now, override_val, util, soft_allowed, cooldown)
        } else {
            // Detection disabled and no manual override: force off.
            detector.evaluate(&cfg, now, Vec::new(), None, util, false, Some(false), 0.0)
        };
        let was_gaming = shared.gaming.swap(status.gaming, Ordering::SeqCst);
        *shared.detection.lock().unwrap_or_else(|e| e.into_inner()) = status.clone();
        if status.gaming != was_gaming {
            if status.gaming {
                shared.stats.game_mode_entries.fetch_add(1, Ordering::SeqCst);
                logger::info(format!("GAMING MODE ON source={} reason={}", status.source, status.reason));
                let _ = shared.control_tx.send(Control::Evict);
            } else {
                shared.stats.game_mode_exits.fetch_add(1, Ordering::SeqCst);
                logger::info(format!("GAMING MODE OFF source={} reason={}", status.source, status.reason));
            }
        }
        if status.reason != last_reason_log && !status.gaming {
            // Log promising candidates once, but avoid a line every poll.
            if status.reason.contains("candidate") {
                logger::info(format!("detector candidate: {}", status.reason));
            }
            last_reason_log = status.reason.clone();
        }
        std::thread::sleep(poll);
    }
    logger::info("game watcher stopped");
}

// ---------------------------------------------------------------------------
// Status snapshot
// ---------------------------------------------------------------------------

pub async fn build_status(shared: &Arc<Shared>) -> StatusSnapshot {
    let cfg = &shared.cfg;
    let now_ep = util::now_epoch_secs();
    let gpu_stats = gpu::query_gpu(cfg);
    let base = cfg.upstream_url();
    let mode = cfg.backend_mode().to_string();
    let healthy: bool;
    let mut loaded_map: HashMap<String, Value> = HashMap::new();
    let available: Option<f64>;
    if mode == "ollama" {
        healthy = match shared.http.get(format!("{base}/api/version")).timeout(Duration::from_millis(1500)).send().await {
            Ok(r) => r.status().is_success(),
            Err(_) => false,
        };
        let mut ps = json!({"models": []});
        if healthy {
            if let Ok(r) = shared.http.get(format!("{base}/api/ps")).timeout(Duration::from_secs(6)).send().await {
                if r.status().is_success() {
                    if let Ok(v) = r.json::<Value>().await { ps = v; }
                }
            }
        }
        loaded_map = policy::loaded_map(&ps);
        available = policy::compute_available_gib(gpu_stats.as_ref(), policy::loaded_vram_bytes(&ps));
    } else if mode == "llama_cpp" {
        healthy = shared.http.get(format!("{base}/health")).timeout(Duration::from_millis(1200)).send().await
            .map(|r| r.status().is_success()).unwrap_or(false);
        let active = shared.active_tier.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if healthy {
            if let Some(t) = active.as_deref() {
                if let Some(spec) = cfg.model(t) {
                    loaded_map.insert(spec.name.clone(), json!({
                        "size_vram": Dispatcher::llama_estimate_bytes(t),
                        "context_length": spec.num_ctx,
                        "_llama_tier": t,
                    }));
                }
            }
        }
        let loaded_est = if healthy { active.as_deref().map(Dispatcher::llama_estimate_bytes).unwrap_or(0.0) } else { 0.0 };
        available = policy::compute_available_gib(gpu_stats.as_ref(), loaded_est);
    } else {
        let key = cfg.external_openai.api_key.trim();
        let mut req = shared.http.get(format!("{base}/v1/models")).timeout(Duration::from_millis(1500));
        if !key.is_empty() { req = req.header("Authorization", format!("Bearer {key}")); }
        healthy = req.send().await.map(|r| r.status().is_success()).unwrap_or(false);
        if healthy {
            let model = if !cfg.external_openai.model.trim().is_empty() {
                cfg.external_openai.model.trim().to_string()
            } else {
                shared.last_selection.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|s| s.model.clone()).unwrap_or_default()
            };
            if !model.is_empty() { loaded_map.insert(model, json!({"_external": true})); }
        }
        available = policy::compute_available_gib(gpu_stats.as_ref(), 0.0);
    }
    let loaded_names: HashSet<String> = loaded_map.keys().cloned().collect();
    let det = shared.detection.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let override_val = *shared.game_override.lock().unwrap_or_else(|e| e.into_inner());
    let game_dirs = shared.game_dirs.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let gaming = shared.gaming.load(Ordering::SeqCst);
    let active_ttl = if gaming { cfg.ttl.gaming_idle_seconds } else { cfg.ttl.normal_idle_seconds };
    let last_used = shared.last_used_epoch.lock().unwrap_or_else(|e| e.into_inner()).clone();

    let gaming_status = GamingStatus {
        active: gaming,
        override_value: override_val,
        source: det.source.clone(),
        reason: det.reason.clone(),
        detected: det.detected_games.clone(),
        detected_count: det.detected_games.len(),
        foreground: det.foreground.clone(),
        fullscreen_samples: det.fullscreen_samples,
        gpu_only_samples: det.gpu_only_samples,
        gpu_utilization_pct: det.gpu_utilization_pct,
        soft_allowed: det.soft_allowed,
        cooldown_remaining_seconds: det.cooldown_remaining_seconds,
        game_dir_count: game_dirs.len(),
        game_dirs,
    };

    let mut loaded_out: Vec<LoadedModelView> = Vec::new();
    for (name, info) in &loaded_map {
        let tier = policy::tier_for_model(cfg, name).map(|s| s.to_string())
            .or_else(|| if info.get("_external").is_some() { Some("external".into()) } else { None });
        let last = last_used.get(name).copied().unwrap_or(now_ep);
        let idle = now_ep.saturating_sub(last) as f64;
        loaded_out.push(LoadedModelView {
            name: name.clone(),
            gpu: tier.as_deref().and_then(|t| cfg.model(t)).map(|s| s.gpu).or_else(|| if tier.as_deref() == Some("external") { Some(false) } else { None }),
            tier,
            size_gib: info.get("size").and_then(Value::as_f64).map(|b| (b / (1024.0 * 1024.0 * 1024.0) * 100.0).round() / 100.0),
            size_vram_gib: info.get("size_vram").and_then(Value::as_f64).map(|b| (b / (1024.0 * 1024.0 * 1024.0) * 100.0).round() / 100.0),
            context_length: info.get("context_length").and_then(Value::as_u64).map(|v| v as u32),
            expires_at: info.get("expires_at").and_then(Value::as_str).map(|s| s.to_string()),
            idle_seconds: Some((idle * 10.0).round() / 10.0),
            ttl_seconds: active_ttl,
            remaining_seconds: Some(((active_ttl as f64 - idle).max(0.0) * 10.0).round() / 10.0),
        });
    }
    loaded_out.sort_by(|a, b| a.name.cmp(&b.name));

    let (next_candidates, next_reason) = if mode == "external_openai" {
        if healthy { (vec!["external".to_string()], "external_openai".into()) } else { (Vec::new(), "external_down".into()) }
    } else if healthy || mode == "llama_cpp" {
        policy::choose_candidates(cfg, None, gaming, &loaded_names, available)
    } else {
        (Vec::new(), "upstream_down".into())
    };

    let stats = shared.stats.to_json();
    let last_selection = shared.last_selection.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let last_result = shared.last_result.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let inflight = shared.inflight_id.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let managed_pid = match shared.managed_pid.load(Ordering::SeqCst) { 0 => None, p => Some(p) };
    let pending = shared.pending.load(Ordering::SeqCst);

    StatusSnapshot {
        service: APP_NAME.to_string(),
        version: APP_VERSION.to_string(),
        pid: std::process::id(),
        time: util::local_timestamp(),
        uptime_seconds: now_ep.saturating_sub(shared.start_epoch) as f64,
        listen: format!("http://{}:{}", cfg.listen_host, cfg.listen_port),
        backend_mode: cfg.backend_mode().to_string(),
        upstream: UpstreamStatus {
            url: base,
            healthy,
            managed_pid,
        },
        gaming: gaming_status,
        gpu: gpu_stats.as_ref().map(GpuView::from),
        available_if_unloaded_gib: available.map(|a| (a * 100.0).round() / 100.0),
        policy: PolicyView {
            ttl_normal_seconds: cfg.ttl.normal_idle_seconds,
            ttl_gaming_seconds: cfg.ttl.gaming_idle_seconds,
            active_ttl_seconds: active_ttl,
            quality_min_available_gib: cfg.policy.quality_min_available_gib,
            balanced_min_available_gib: cfg.policy.balanced_min_available_gib,
            next_auto_candidates: next_candidates,
            next_auto_reason: next_reason,
        },
        models: ["quality", "balanced", "cpu"].iter().map(|t| {
            let s = cfg.model(t).unwrap();
            ModelListView { tier: (*t).into(), name: s.name.clone(), gpu: s.gpu, num_ctx: s.num_ctx }
        }).collect(),
        loaded: loaded_out,
        queue: QueueView {
            pending,
            max_pending: cfg.queue.max_pending,
            busy: shared.busy.load(Ordering::SeqCst),
            inflight_request_id: inflight,
            max_wait_seconds: cfg.queue.max_wait_seconds,
            max_age_seconds: {
                let a = cfg.queue.max_age_seconds;
                if a > 0 { a } else { cfg.queue.max_wait_seconds }
            },
            discarded: shared.stats.queue_discarded.load(Ordering::SeqCst),
        },
        last_selection,
        last_result,
        stats,
    }
}

// ---------------------------------------------------------------------------
// HTTP response helpers
// ---------------------------------------------------------------------------

fn empty_body() -> RespBody {
    Full::new(Bytes::new()).map_err(|never: Infallible| -> std::io::Error { match never {} }).boxed_unsync()
}

fn full_body(data: impl Into<Bytes>) -> RespBody {
    Full::new(data.into()).map_err(|never: Infallible| -> std::io::Error { match never {} }).boxed_unsync()
}

fn add_cors(resp: &mut Response<RespBody>) {
    let h = resp.headers_mut();
    h.insert(HeaderName::from_static("access-control-allow-origin"), HeaderValue::from_static("*"));
    h.insert(HeaderName::from_static("access-control-allow-headers"),
             HeaderValue::from_static("Authorization, Content-Type, X-Guardian-Think, X-Guardian-Mode"));
    h.insert(HeaderName::from_static("access-control-allow-methods"), HeaderValue::from_static("GET, POST, OPTIONS"));
    h.insert(HeaderName::from_static("access-control-expose-headers"),
             HeaderValue::from_static("X-Guardian-Model, X-Guardian-Tier, X-Guardian-Reason"));
}

fn json_response(status: StatusCode, value: Value, cors: bool) -> Response<RespBody> {
    let data = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .header(CONTENT_LENGTH, data.len().to_string())
        .header("cache-control", "no-store")
        .body(full_body(data))
        .unwrap_or_else(|_| Response::new(empty_body()));
    if cors { add_cors(&mut resp); }
    resp
}

fn error_json(status: StatusCode, message: &str, err_type: &str, code: Option<&str>, cors: bool) -> Response<RespBody> {
    let mut err = json!({"message": message, "type": err_type});
    if let Some(c) = code { err["code"] = Value::String(c.to_string()); }
    json_response(status, json!({"error": err}), cors)
}

fn sanitize_header_value(value: &str) -> String {
    value.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '?' }).take(220).collect()
}

fn add_guardian_headers(resp: &mut Response<RespBody>, sel: &SelectionInfo) {
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&sanitize_header_value(&sel.model)) {
        h.insert(HeaderName::from_static("x-guardian-model"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&sanitize_header_value(&sel.tier)) {
        h.insert(HeaderName::from_static("x-guardian-tier"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&sanitize_header_value(&sel.reason)) {
        h.insert(HeaderName::from_static("x-guardian-reason"), v);
    }
}

fn is_admin(headers: &HeaderMap) -> bool {
    headers.get("x-guardian-admin").and_then(|v| v.to_str().ok()) == Some("1")
}

// ---------------------------------------------------------------------------
// HTTP server
// ---------------------------------------------------------------------------

pub async fn run_daemon(home: PathBuf) -> Result<()> {
    let cfg = load_config(&home)?;
    let cfg = Arc::new(cfg);
    let listener = TcpListener::bind((cfg.listen_host.as_str(), cfg.listen_port)).await
        .map_err(|e| anyhow!("bind {}:{} failed: {e}", cfg.listen_host, cfg.listen_port))?;
    let (control_tx, control_rx) = mpsc::unbounded_channel::<Control>();
    let (ticket_tx, ticket_rx) = mpsc::unbounded_channel::<Ticket>();
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let http = reqwest::Client::builder().no_proxy().build()?;
    let shared = Arc::new(Shared {
        home: home.clone(),
        cfg: cfg.clone(),
        start_epoch: util::now_epoch_secs(),
        gaming: AtomicBool::new(false),
        game_override: Mutex::new(None),
        busy: AtomicBool::new(false),
        pending: AtomicUsize::new(0),
        last_inference_epoch: AtomicU64::new(0),
        last_used_epoch: Mutex::new(HashMap::new()),
        detection: Mutex::new(DetectionStatus::default()),
        game_dirs: Mutex::new(Vec::new()),
        active_tier: Mutex::new(None),
        inflight_id: Mutex::new(None),
        stats: Stats::default(),
        last_selection: Mutex::new(None),
        last_result: Mutex::new(None),
        control_tx,
        http: http.clone(),
        queue_permits: Arc::new(Semaphore::new(cfg.queue.max_pending.max(1))),
        shutdown_tx: Arc::new(shutdown_tx),
        managed_pid: AtomicU32::new(0),
        next_ticket: AtomicU64::new(0),
        watch_stop: AtomicBool::new(false),
    });
    logger::info(format!("starting Rust LLM Guardian v{} pid={} listen={}:{} backend={} upstream={}",
        APP_VERSION, std::process::id(), cfg.listen_host, cfg.listen_port, cfg.backend_mode(), cfg.upstream_url()));

    let dispatcher = Dispatcher { cfg: cfg.clone(), shared: shared.clone(), client: http, managed_child: None };
    let mut dispatcher_handle = tokio::spawn(dispatcher.run(ticket_rx, control_rx));
    let watcher_shared = shared.clone();
    std::thread::Builder::new().name("game-watcher".into()).spawn(move || run_game_watcher(watcher_shared)).ok();

    // Accept loop.
    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => { if changed.is_err() || *shutdown_rx.borrow() { break; } }
            sig = tokio::signal::ctrl_c() => {
                if sig.is_ok() { logger::info("CTRL+C received"); let _ = shared.shutdown_tx.send(true); break; }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        let shared_conn = shared.clone();
                        let ticket_tx_conn = ticket_tx.clone();
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let service = service_fn(move |req: hyper::Request<Incoming>| {
                                let shared = shared_conn.clone();
                                let tx = ticket_tx_conn.clone();
                                async move { Ok::<_, Infallible>(handle_request(req, shared, tx).await) }
                            });
                            if let Err(e) = hyper::server::conn::http1::Builder::new().serve_connection(io, service).await {
                                logger::warn(format!("http connection ended: {e}"));
                            }
                        });
                    }
                    Err(e) => { logger::error(format!("accept failed: {e}")); tokio::time::sleep(Duration::from_millis(200)).await; }
                }
            }
        }
    }
    drop(ticket_tx);
    shared.watch_stop.store(true, Ordering::SeqCst);
    let (ack_tx, ack_rx) = oneshot::channel();
    // Explicit restart/shutdown must not wait for a long in-flight inference.
    // Give the dispatcher 6 seconds to finish gracefully (unload + stop its
    // managed upstream), then abort and terminate the managed child ourselves
    // so it cannot become an orphan. Keep the listener bound until just before
    // returning: a replacing daemon must only start after this process exits.
    let mut graceful = false;
    if shared.control_tx.send(Control::Shutdown(ack_tx)).is_ok() {
        if tokio::time::timeout(Duration::from_secs(6), ack_rx).await.is_ok() {
            graceful = true;
        }
    }
    if graceful {
        if tokio::time::timeout(Duration::from_secs(2), &mut dispatcher_handle).await.is_err() {
            logger::warn("shutdown: dispatcher still running after ack; aborting");
            dispatcher_handle.abort();
            let pid = shared.managed_pid.swap(0, Ordering::SeqCst);
            if pid != 0 {
                logger::info(format!("shutdown: terminating managed upstream pid={pid}"));
                terminate_pid_tree(pid);
            }
        }
    } else {
        logger::warn("shutdown: in-flight work did not finish in time; forcing exit");
        dispatcher_handle.abort();
        let pid = shared.managed_pid.swap(0, Ordering::SeqCst);
        if pid != 0 {
            logger::info(format!("shutdown: terminating managed upstream pid={pid}"));
            terminate_pid_tree(pid);
        }
    }
    logger::info("daemon stopped");
    Ok(())
}

/// Terminate a managed upstream process and its children (Ollama spawns a
/// llama-server runner child). Used only when graceful shutdown timed out.
fn terminate_pid_tree(pid: u32) {
    let mut cmd = Command::new("taskkill.exe");
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd.status();
}

async fn handle_request(req: hyper::Request<Incoming>, shared: Arc<Shared>, ticket_tx: mpsc::UnboundedSender<Ticket>) -> Response<RespBody> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let headers = req.headers().clone();
    let cors = !path.starts_with("/admin/");

    if method == Method::OPTIONS {
        let mut resp = Response::builder().status(StatusCode::NO_CONTENT).body(empty_body()).unwrap();
        if cors { add_cors(&mut resp); }
        return resp;
    }
    if method == Method::GET {
        match path.as_str() {
            "/" | "/index.html" => {
                return Response::builder().status(StatusCode::OK)
                    .header(CONTENT_TYPE, "text/html; charset=utf-8")
                    .header("cache-control", "no-store")
                    .body(full_body(HTML_DASHBOARD)).unwrap();
            }
            "/health" => {
                return json_response(StatusCode::OK, json!({
                    "status": "ok", "service": APP_NAME, "version": APP_VERSION,
                    "pid": std::process::id(), "time": util::local_timestamp()
                }), true);
            }
            "/status" => {
                let st = build_status(&shared).await;
                let val = serde_json::to_value(st).unwrap_or_else(|_| json!({}));
                return json_response(StatusCode::OK, val, true);
            }
            "/v1/models" => {
                let now = util::now_epoch_secs();
                let mut data = vec![json!({"id": "auto", "object": "model", "created": now, "owned_by": "llm-guardian", "root": "auto", "parent": null, "permission": []})];
                for tier in ["quality", "balanced", "cpu"] {
                    let s = shared.cfg.model(tier).unwrap();
                    data.push(json!({"id": s.name, "object": "model", "created": now, "owned_by": "llm-guardian",
                        "root": s.name, "parent": null, "permission": [], "guardian_tier": tier, "guardian_device": if s.gpu {"gpu"} else {"cpu"}}));
                }
                return json_response(StatusCode::OK, json!({"object": "list", "data": data}), true);
            }
            _ if path.starts_with("/api/") => {
                let mut url = format!("{}{}", shared.cfg.upstream_url(), path);
                if !query.is_empty() { url.push('?'); url.push_str(&query); }
                match shared.http.get(url).timeout(Duration::from_secs(30)).send().await {
                    Ok(r) => {
                        let status = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
                        let ctype = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/json").to_string();
                        let bytes = r.bytes().await.unwrap_or_default();
                        let mut resp = Response::builder().status(status).header(CONTENT_TYPE, ctype)
                            .header(CONTENT_LENGTH, bytes.len().to_string()).body(full_body(bytes)).unwrap();
                        add_cors(&mut resp);
                        return resp;
                    }
                    Err(e) => return error_json(StatusCode::BAD_GATEWAY, &format!("upstream unavailable: {e}"), "upstream_error", None, true),
                }
            }
            _ => return error_json(StatusCode::NOT_FOUND, "not found", "not_found", None, true),
        }
    }
    if method == Method::POST {
        return match path.as_str() {
            "/v1/chat/completions" | "/v1/completions" | "/api/chat" | "/api/generate" => {
                handle_inference(path, shared, ticket_tx, req.into_body()).await
            }
            "/admin/game" | "/admin/override" => handle_admin_game(headers, req.into_body(), shared).await,
            "/admin/unload" => handle_admin_unload(headers, shared).await,
            "/admin/shutdown" => handle_admin_shutdown(headers, shared).await,
            _ => error_json(StatusCode::NOT_FOUND, "not found", "not_found", None, true),
        };
    }
    error_json(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", "method_not_allowed", None, true)
}

async fn read_json_body(body: Incoming, shared: &Shared) -> Result<Value, Response<RespBody>> {
    let collected = body.collect().await.map_err(|e| error_json(StatusCode::BAD_REQUEST, &format!("read body: {e}"), "invalid_request_error", None, true))?;
    let bytes = collected.to_bytes();
    if bytes.len() > shared.cfg.request.max_body_bytes {
        return Err(error_json(StatusCode::PAYLOAD_TOO_LARGE, "request body too large", "invalid_request_error", None, true));
    }
    if bytes.is_empty() {
        return Err(error_json(StatusCode::BAD_REQUEST, "empty JSON body", "invalid_request_error", None, true));
    }
    serde_json::from_slice::<Value>(&bytes)
        .map_err(|e| error_json(StatusCode::BAD_REQUEST, &format!("invalid JSON: {e}"), "invalid_request_error", None, true))
}

fn parse_override_value(v: &Value) -> Result<Option<bool>, String> {
    match v {
        Value::Null => Ok(None),
        Value::Bool(b) => Ok(Some(*b)),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "auto" | "none" | "null" | "" => Ok(None),
            "true" | "on" | "1" => Ok(Some(true)),
            "false" | "off" | "0" => Ok(Some(false)),
            _ => Err("gaming must be true, false or null".into()),
        },
        _ => Err("gaming must be true, false or null".into()),
    }
}

async fn handle_admin_game(headers: HeaderMap, body: Incoming, shared: Arc<Shared>) -> Response<RespBody> {
    if !is_admin(&headers) {
        return error_json(StatusCode::FORBIDDEN, "admin endpoints require header X-Guardian-Admin: 1", "forbidden", None, false);
    }
    let value = match read_json_body(body, &shared).await { Ok(v) => v, Err(r) => return r };
    let Some(gaming) = value.get("gaming") else {
        return error_json(StatusCode::BAD_REQUEST, "body must contain gaming: true|false|null", "invalid_request", None, false);
    };
    let val = match parse_override_value(gaming) { Ok(v) => v, Err(e) => return error_json(StatusCode::BAD_REQUEST, &e, "invalid_request", None, false) };
    *shared.game_override.lock().unwrap_or_else(|e| e.into_inner()) = val;
    logger::info(format!("manual game override set to {:?}", val));
    json_response(StatusCode::OK, json!({"ok": true, "override": val}), false)
}

async fn handle_admin_unload(headers: HeaderMap, shared: Arc<Shared>) -> Response<RespBody> {
    if !is_admin(&headers) {
        return error_json(StatusCode::FORBIDDEN, "admin endpoints require header X-Guardian-Admin: 1", "forbidden", None, false);
    }
    let (tx, rx) = oneshot::channel();
    if shared.control_tx.send(Control::Unload(tx)).is_err() {
        return error_json(StatusCode::SERVICE_UNAVAILABLE, "dispatcher not running", "internal_error", None, false);
    }
    match tokio::time::timeout(Duration::from_secs(60), rx).await {
        Ok(Ok(names)) => json_response(StatusCode::OK, json!({"ok": true, "loaded": names}), false),
        Ok(Err(_)) => error_json(StatusCode::INTERNAL_SERVER_ERROR, "dispatcher closed", "internal_error", None, false),
        Err(_) => error_json(StatusCode::GATEWAY_TIMEOUT, "unload timed out", "timeout", None, false),
    }
}

async fn handle_admin_shutdown(headers: HeaderMap, shared: Arc<Shared>) -> Response<RespBody> {
    if !is_admin(&headers) {
        return error_json(StatusCode::FORBIDDEN, "admin endpoints require header X-Guardian-Admin: 1", "forbidden", None, false);
    }
    let tx = shared.shutdown_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(180)).await;
        let _ = tx.send(true);
    });
    json_response(StatusCode::OK, json!({"ok": true, "message": "shutting down"}), false)
}

fn rewrite_body(cfg: &Config, path: &str, body: Value, sel: &SelectionInfo) -> Value {
    let mut b = match body { Value::Object(m) => m, other => return other };
    if cfg.backend_mode() == "external_openai" {
        b.insert("model".into(), Value::String(sel.model.clone()));
        return Value::Object(b);
    }
    if cfg.backend_mode() == "llama_cpp" {
        b.insert("model".into(), Value::String(sel.model.clone()));
        b.remove("keep_alive");
        return Value::Object(b);
    }
    b.insert("model".into(), Value::String(sel.model.clone()));
    b.insert("keep_alive".into(), json!(sel.ttl_seconds + 60));
    if path.starts_with("/api/") {
        b.entry("think".to_string()).or_insert(Value::Bool(cfg.default_think));
        let max_ctx = cfg.model(&sel.tier).map(|s| s.num_ctx).unwrap_or(8192);
        let opts = b.entry("options".to_string()).or_insert_with(|| json!({}));
        if !opts.is_object() { *opts = json!({}); }
        if let Some(obj) = opts.as_object_mut() {
            let requested = obj.get("num_ctx").and_then(Value::as_i64).unwrap_or(max_ctx as i64);
            let use_ctx = if requested <= 0 || requested > max_ctx as i64 { max_ctx as i64 } else { requested };
            obj.insert("num_ctx".into(), json!(use_ctx));
        }
    } else {
        let client_think = b.remove("think");
        if !b.contains_key("reasoning_effort") {
            match client_think {
                Some(Value::Bool(false)) => { b.insert("reasoning_effort".into(), Value::String("none".into())); }
                None if !cfg.default_think => { b.insert("reasoning_effort".into(), Value::String("none".into())); }
                _ => {}
            }
        }
    }
    Value::Object(b)
}

async fn handle_inference(path: String, shared: Arc<Shared>, ticket_tx: mpsc::UnboundedSender<Ticket>, body: Incoming) -> Response<RespBody> {
    let body_value = match read_json_body(body, &shared).await { Ok(v) => v, Err(r) => return r };
    let native = path.starts_with("/api/");
    if path == "/v1/chat/completions" || path == "/api/chat" {
        if !body_value.get("messages").map(|m| m.is_array()).unwrap_or(false) {
            return error_json(StatusCode::BAD_REQUEST, "messages must be a list", "invalid_request_error", None, true);
        }
    } else if !body_value.get("prompt").is_some() {
        return error_json(StatusCode::BAD_REQUEST, "prompt is required", "invalid_request_error", None, true);
    }
    let requested_model = body_value.get("model").and_then(Value::as_str).unwrap_or("auto").to_string();
    let preference = policy::normalize_preference(&shared.cfg, &requested_model);
    let stream_requested = body_value.get("stream").and_then(Value::as_bool).unwrap_or(native);

    let permit = match shared.queue_permits.clone().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => {
            shared.stats.queue_rejected.fetch_add(1, Ordering::SeqCst);
            return error_json(StatusCode::SERVICE_UNAVAILABLE, "请求队列已满，请稍后重试", "queue_full", Some("queue_full"), true);
        }
    };
    let (ready_tx, mut ready_rx) = oneshot::channel::<Result<SelectionInfo, String>>();
    let (done_tx, done_rx) = oneshot::channel::<bool>();
    let cancelled = Arc::new(AtomicBool::new(false));
    // If this handler future is dropped while awaiting the dispatcher (source
    // connection closed), mark the already-queued ticket as cancelled so it is
    // discarded instead of loading/running a model for a dead client.
    let mut cancel_guard = ClientCancelGuard::new(cancelled.clone());
    let id = format!("r{}", shared.next_ticket.fetch_add(1, Ordering::SeqCst) + 1);
    let ticket = Ticket {
        id: id.clone(), endpoint: path.clone(), native, requested_model: requested_model.clone(),
        preference: preference.clone(), stream_requested, enqueued_at: Instant::now(),
        ready_tx, done_rx, cancelled: cancelled.clone(), stats_permit: None,
    };
    shared.pending.fetch_add(1, Ordering::SeqCst);
    if ticket_tx.send(ticket).is_err() {
        shared.pending.fetch_sub(1, Ordering::SeqCst);
        return error_json(StatusCode::SERVICE_UNAVAILABLE, "dispatcher stopped", "internal_error", None, true);
    }
    shared.stats.requests_received.fetch_add(1, Ordering::SeqCst);
    logger::info(format!("QUEUED id={} endpoint={} requested={} preference={} depth={} stream={}",
        id, path, requested_model, preference.as_deref().unwrap_or("auto"), shared.pending.load(Ordering::SeqCst), stream_requested));

    let wait_s = shared.cfg.queue.max_wait_seconds;
    let ready_res: Result<Result<SelectionInfo, String>, &'static str> = if wait_s > 0 {
        match tokio::time::timeout(Duration::from_secs(wait_s), &mut ready_rx).await {
            Ok(v) => v.map_err(|_| "channel closed"),
            Err(_) => Err("timeout"),
        }
    } else {
        (&mut ready_rx).await.map_err(|_| "channel closed")
    };
    cancel_guard.disarm();
    let selection = match ready_res {
        Ok(Ok(sel)) => sel,
        Ok(Err(e)) => {
            if e == QUEUE_EXPIRED_ERR {
                return error_json(StatusCode::GATEWAY_TIMEOUT, "排队时间过久，请求已丢弃", "queue_expired", Some("queue_expired"), true);
            }
            if e == QUEUE_CANCELLED_ERR {
                return error_json(StatusCode::REQUEST_TIMEOUT, "请求已取消或客户端已断开", "queue_cancelled", Some("queue_cancelled"), true);
            }
            return error_json(StatusCode::SERVICE_UNAVAILABLE, &format!("无法启动本地模型: {e}"), "model_unavailable", Some("model_unavailable"), true);
        }
        Err(why) => {
            cancelled.store(true, Ordering::SeqCst);
            let _ = ready_rx.close();
            if why == "timeout" {
                return error_json(StatusCode::GATEWAY_TIMEOUT, "排队等待模型启动超时", "queue_timeout", Some("queue_timeout"), true);
            }
            return error_json(StatusCode::SERVICE_UNAVAILABLE, "request queue closed", "internal_error", None, true);
        }
    };

    let payload = rewrite_body(&shared.cfg, &path, body_value, &selection);
    forward_inference(shared, path, payload, selection, done_tx, Some(permit)).await
}

struct FinishedStream {
    inner: Pin<Box<dyn Stream<Item = Result<Frame<Bytes>, std::io::Error>> + Send>>,
    done: Option<oneshot::Sender<bool>>,
    _permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl Stream for FinishedStream {
    type Item = Result<Frame<Bytes>, std::io::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(f))) => Poll::Ready(Some(Ok(f))),
            Poll::Ready(Some(Err(e))) => {
                if let Some(tx) = self.done.take() { let _ = tx.send(false); }
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                if let Some(tx) = self.done.take() { let _ = tx.send(true); }
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for FinishedStream {
    fn drop(&mut self) {
        if let Some(tx) = self.done.take() { let _ = tx.send(false); }
    }
}

async fn forward_inference(
    shared: Arc<Shared>,
    path: String,
    payload: Value,
    selection: SelectionInfo,
    done_tx: oneshot::Sender<bool>,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
) -> Response<RespBody> {
    let timeout = Duration::from_secs(shared.cfg.request.inference_timeout_seconds.max(30));
    let url = format!("{}{}", shared.cfg.upstream_url(), path);
    let mut builder = shared.http.post(url).timeout(timeout).json(&payload);
    if shared.cfg.backend_mode() == "external_openai" {
        let key = shared.cfg.external_openai.api_key.trim();
        if !key.is_empty() { builder = builder.header("Authorization", format!("Bearer {key}")); }
    }
    let result = builder.send().await;
    let resp = match result {
        Ok(r) => r,
        Err(e) => {
            let _ = done_tx.send(false);
            logger::warn(format!("upstream request failed id={} error={}", selection.id, e));
            return error_json(StatusCode::BAD_GATEWAY, &format!("Ollama 上游请求失败: {e}"), "upstream_error", None, true).tap_headers(|r| add_guardian_headers(r, &selection));
        }
    };
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/json").to_string();
    let ctype_low = ctype.to_lowercase();
    let streaming = status.is_success() && (ctype_low.contains("text/event-stream") || ctype_low.contains("ndjson"));
    if !streaming {
        let bytes = match resp.bytes().await { Ok(b) => b, Err(e) => {
            let _ = done_tx.send(false);
            return error_json(StatusCode::BAD_GATEWAY, &format!("upstream body read failed: {e}"), "upstream_error", None, true);
        }};
        let _ = done_tx.send(status.is_success());
        drop(permit);
        logger::info(format!("RESPONSE id={} status={} model={} tier={} nonstream bytes={}", selection.id, status.as_u16(), selection.model, selection.tier, bytes.len()));
        let mut out = Response::builder().status(status).header(CONTENT_TYPE, ctype)
            .header(CONTENT_LENGTH, bytes.len().to_string()).body(full_body(bytes)).unwrap();
        add_guardian_headers(&mut out, &selection);
        add_cors(&mut out);
        return out;
    }
    let done_guard = FinishedStream {
        inner: Box::pin(resp.bytes_stream().map(|r| r.map(Frame::data).map_err(|e| std::io::Error::other(e.to_string())))),
        done: Some(done_tx),
        _permit: permit,
    };
    let body = BodyExt::boxed_unsync(StreamBody::new(done_guard));
    let mut out = Response::builder().status(status)
        .header(CONTENT_TYPE, ctype)
        .header("cache-control", "no-cache")
        .body(body).unwrap_or_else(|_| Response::new(empty_body()));
    add_guardian_headers(&mut out, &selection);
    add_cors(&mut out);
    logger::info(format!("RESPONSE id={} status={} model={} tier={} streaming", selection.id, status.as_u16(), selection.model, selection.tier));
    out
}

trait TapHeaders {
    fn tap_headers(self, f: impl FnOnce(&mut Self)) -> Self;
}
impl TapHeaders for Response<RespBody> {
    fn tap_headers(mut self, f: impl FnOnce(&mut Self)) -> Self { f(&mut self); self }
}

// ---------------------------------------------------------------------------
// misc helpers used by backend modules
// ---------------------------------------------------------------------------

pub(crate) fn shared_cfg(shared: &Arc<Shared>) -> Arc<Config> { shared.cfg.clone() }
pub(crate) fn log_guardian_event(kind: &str, fields: Value) {
    logger::info(format!("EVENT {} {}", kind, fields));
}

#[cfg(test)]
mod queue_discard_tests {
    use super::*;

    #[test]
    fn cancelled_source_is_discarded_even_when_fresh() {
        assert_eq!(queue_discard_reason(true, 0.1, 600), Some(QueueDiscard::ClientClosed));
        assert_eq!(queue_discard_reason(true, 10_000.0, 600), Some(QueueDiscard::ClientClosed));
    }

    #[test]
    fn stale_ticket_is_discarded() {
        assert_eq!(queue_discard_reason(false, 600.01, 600), Some(QueueDiscard::TooOld));
        assert_eq!(queue_discard_reason(false, 599.99, 600), None);
    }

    #[test]
    fn zero_max_age_disables_age_based_discard() {
        assert_eq!(queue_discard_reason(false, 99_999.0, 0), None);
        assert_eq!(queue_discard_reason(true, 1.0, 0), Some(QueueDiscard::ClientClosed));
    }
}
