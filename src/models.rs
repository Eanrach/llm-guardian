//! Device-aware model catalog and recommendation plans.
//!
//! The daemon keeps three policy slots (`quality`, `balanced`, `cpu`). This
//! module expands the recommendation surface: a catalog of Qwen3.5 models
//! (0.8B → 35B-A3B) plus a hardware probe (NVIDIA VRAM, system RAM, CPU and
//! model-disk free space). `plans_for()` turns the probe into a small set of
//! fitting three-tier plans; the first plan is the recommended default.

use crate::config::{Config, ModelSpec};
use crate::gpu;
use std::path::Path;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Locally imported, tuned Qwen4 35B-A3B (Unsloth UD-IQ2_S + 32K ctx) in Ollama.
/// Not in the public Ollama library; created via `ollama create ... -f Modelfile`.
pub const TUNED_QWEN4_ID: &str = "qwen4-35b-a3b-tuned:iq2s";

#[derive(Clone, Copy, Debug)]
pub struct ModelInfo {
    pub id: &'static str,
    pub label: &'static str,
    /// Vendor / family badge shown in the UI.
    pub vendor: &'static str,
    pub params: &'static str,
    /// Short use-case category (通用 / 推理 / 多模态 / Agent / 轻量…).
    pub category: &'static str,
    /// Approximate download size shown by `ollama list` (decimal GB).
    pub download_gb: f32,
    /// Recommended minimum total GPU VRAM for a comfortable 8K-context load.
    pub total_vram_gib: f64,
    /// Available-VRAM threshold used by the runtime selection policy.
    pub min_available_vram_gib: f64,
    pub min_ram_gib: f32,
    pub cpu_capable: bool,
    pub tagline: &'static str,
    pub detail: &'static str,
}

/// Qwen3.5 family available from the Ollama library (tags verified 2026-12).
/// Sizes are the Q4_K_M defaults; 35B-A3B is the MoE variant (~3B active).
/// Multi-vendor catalog. Every tag and size was checked against the Ollama
/// library in December 2026. Sizes are the default Q4/MXFP4 tags; the
/// "run threshold" is the available-VRAM threshold used by the runtime policy.
pub const CATALOG: &[ModelInfo] = &[
    // ---- Alibaba Qwen3.5 (verified tags: 0.8b, 2b, 4b, 9b, 27b, 35b-a3b) ----
    ModelInfo {
        id: "qwen3.5:0.8b", label: "Qwen3.5 0.8B", vendor: "阿里 Qwen", params: "0.8B", category: "轻量通用",
        download_gb: 1.3, total_vram_gib: 3.0, min_available_vram_gib: 2.0, min_ram_gib: 4.0, cpu_capable: true,
        tagline: "极轻量 · 低配/纯 CPU 也能流畅",
        detail: "约 1.3 GB · 适合低显存核显、纯 CPU、快速翻译/分类/摘要等轻任务。",
    },
    ModelInfo {
        id: "qwen3.5:2b", label: "Qwen3.5 2B", vendor: "阿里 Qwen", params: "2B", category: "轻量通用",
        download_gb: 3.1, total_vram_gib: 5.0, min_available_vram_gib: 3.6, min_ram_gib: 6.0, cpu_capable: true,
        tagline: "轻量 · 小显存与日常问答",
        detail: "约 3.1 GB · 4–6GB 显存档或轻度使用；速度与质量平衡，也可做 CPU 回退。",
    },
    ModelInfo {
        id: "qwen3.5:4b", label: "Qwen3.5 4B", vendor: "阿里 Qwen", params: "4B", category: "通用均衡",
        download_gb: 4.0, total_vram_gib: 7.0, min_available_vram_gib: 5.5, min_ram_gib: 8.0, cpu_capable: true,
        tagline: "均衡 · 8GB 级显卡首选",
        detail: "约 4.0 GB · 7–10GB 显卡的均衡/质量档；游戏时自动派生 CPU 专用版。",
    },
    ModelInfo {
        id: "qwen3.5:9b", label: "Qwen3.5 9B", vendor: "阿里 Qwen", params: "9B", category: "通用均衡",
        download_gb: 7.6, total_vram_gib: 10.0, min_available_vram_gib: 8.5, min_ram_gib: 16.0, cpu_capable: false,
        tagline: "高质量 · 12–16GB 显卡主力",
        detail: "约 7.6 GB · 10GB+ 显存可作质量档；当前 16GB 级别显卡的推荐主力模型。",
    },
    ModelInfo {
        id: "qwen3.5:27b", label: "Qwen3.5 27B", vendor: "阿里 Qwen", params: "27B", category: "通用旗舰",
        download_gb: 20.0, total_vram_gib: 24.0, min_available_vram_gib: 21.0, min_ram_gib: 32.0, cpu_capable: false,
        tagline: "旗舰 · 24GB+ 显存",
        detail: "约 20 GB · 24GB+ 显存旗舰质量档；16GB 显卡不建议（会严重降速或无法全量加载）。",
    },
    ModelInfo {
        id: "qwen3.5:35b-a3b", label: "Qwen3.5 35B-A3B", vendor: "阿里 Qwen", params: "35B MoE", category: "高速 MoE",
        download_gb: 22.0, total_vram_gib: 24.0, min_available_vram_gib: 23.0, min_ram_gib: 32.0, cpu_capable: false,
        tagline: "高速 MoE · 24GB+ 显存（激活仅约 3B）",
        detail: "约 22 GB · 稀疏 MoE，每个 token 仅激活约 3B 参数；24GB+ 显存下推理速度远快于同规模密集模型，建议 32GB 更宽松。",
    },
    // ---- Alibaba Qwen4 (official Ollama only ships 35B-A3B; ~37GB Q4) ----
    ModelInfo {
        id: "qwen4:35b-a3b", label: "Qwen4 35B-A3B", vendor: "阿里 Qwen", params: "35B MoE", category: "旗舰 · Agent/1M",
        download_gb: 37.0, total_vram_gib: 48.0, min_available_vram_gib: 40.0, min_ram_gib: 64.0, cpu_capable: false,
        tagline: "Qwen4 最新 · 原生 1M 上下文 · 工具/视觉/思考",
        detail: "约 37 GB · Qwen4 稀疏 MoE（仅约 3B 激活），1M 上下文、视觉/工具/四档思考，面向编码与 Agent 长任务；24GB 显卡无法全量加载，需 48GB+ 显存（大内存混合推理会很慢）。当前 16GB 设备不推荐。",
    },
    // ---- OpenAI gpt-oss (official: 20b 14GB, 120b 65GB) ----
    ModelInfo {
        id: "gpt-oss:20b", label: "gpt-oss 20B", vendor: "OpenAI", params: "20B MoE", category: "推理 · Agent/工具",
        download_gb: 14.0, total_vram_gib: 18.0, min_available_vram_gib: 14.0, min_ram_gib: 24.0, cpu_capable: false,
        tagline: "OpenAI 开源推理 · 128K · 工具调用",
        detail: "约 14 GB MXFP4 · 推理、Agent 工具调用、结构化输出见长。16GB 显卡较紧（需关闭其他显存占用），24GB+ 更宽松；本机 16GB 不列入默认方案，但可作为额外模型手动下载。",
    },
    ModelInfo {
        id: "gpt-oss:120b", label: "gpt-oss 120B", vendor: "OpenAI", params: "120B MoE", category: "旗舰推理 · Agent",
        download_gb: 65.0, total_vram_gib: 80.0, min_available_vram_gib: 70.0, min_ram_gib: 96.0, cpu_capable: false,
        tagline: "OpenAI 大参数开源推理 · 80GB+ 显存",
        detail: "约 65 GB MXFP4 · 面向单卡 80GB 或大内存工作站；桌面 16–24GB 显卡不推荐。",
    },
    // ---- Google Gemma 3 (4b 3.4GB, 12b 8.2GB, 27b 17GB; multimodal 128K) ----
    ModelInfo {
        id: "gemma3:4b", label: "Gemma 3 4B", vendor: "Google", params: "4B", category: "多模态 · 轻量",
        download_gb: 3.4, total_vram_gib: 6.0, min_available_vram_gib: 5.0, min_ram_gib: 8.0, cpu_capable: true,
        tagline: "Google 多模态轻量 · 文本+图像 · 128K",
        detail: "约 3.4 GB · Gemma 3 多模态（图像输入）、140+ 语言、128K 上下文；6GB+ 显存或 CPU 可用。",
    },
    ModelInfo {
        id: "gemma3:12b", label: "Gemma 3 12B", vendor: "Google", params: "12B", category: "多模态 · 均衡",
        download_gb: 8.2, total_vram_gib: 12.0, min_available_vram_gib: 10.0, min_ram_gib: 16.0, cpu_capable: false,
        tagline: "Google 多模态均衡 · 128K",
        detail: "约 8.2 GB · 文本+图像、140+ 语言，质量高于 4B；16GB 显卡可全量加载，是 Qwen3.5 9B 之外的多模态/通用替代。",
    },
    ModelInfo {
        id: "gemma3:27b", label: "Gemma 3 27B", vendor: "Google", params: "27B", category: "多模态 · 旗舰",
        download_gb: 17.0, total_vram_gib: 24.0, min_available_vram_gib: 20.0, min_ram_gib: 32.0, cpu_capable: false,
        tagline: "Google 多模态旗舰 · 24GB+ 显存",
        detail: "约 17 GB · 24GB+ 显存的多模态旗舰（128K、140+ 语言）；16GB 显卡不推荐。",
    },
    // ---- DeepSeek-R1 distills (1.5b 1.1GB, 8b 5.2GB, 14b 9.0GB, 32b 20GB; thinking) ----
    ModelInfo {
        id: "deepseek-r1:8b", label: "DeepSeek-R1 8B", vendor: "DeepSeek", params: "8B", category: "推理 · 轻量",
        download_gb: 5.2, total_vram_gib: 8.0, min_available_vram_gib: 7.0, min_ram_gib: 12.0, cpu_capable: true,
        tagline: "DeepSeek 推理蒸馏 · 128K · 输出思考链",
        detail: "约 5.2 GB · DeepSeek-R1-0528 蒸馏 8B，适合数学/代码/逻辑推理；会输出思考链，响应比通用模型慢。",
    },
    ModelInfo {
        id: "deepseek-r1:14b", label: "DeepSeek-R1 14B", vendor: "DeepSeek", params: "14B", category: "推理 · 均衡",
        download_gb: 9.0, total_vram_gib: 12.0, min_available_vram_gib: 10.0, min_ram_gib: 16.0, cpu_capable: false,
        tagline: "DeepSeek 推理蒸馏 · 14B · 128K",
        detail: "约 9.0 GB · 14B 蒸馏模型，数学/代码/逻辑推理质量更高；16GB 显卡可全量加载，会输出思考链。",
    },
    ModelInfo {
        id: "deepseek-r1:32b", label: "DeepSeek-R1 32B", vendor: "DeepSeek", params: "32B", category: "推理 · 旗舰",
        download_gb: 20.0, total_vram_gib: 24.0, min_available_vram_gib: 21.0, min_ram_gib: 32.0, cpu_capable: false,
        tagline: "DeepSeek 推理旗舰 · 24GB+ 显存",
        detail: "约 20 GB · 32B 蒸馏，推理能力更强；24GB+ 显存全量加载，输出思考链。",
    },
    // ---- Meta Llama 3.2 (3b 2.0GB; tools; 128K) ----
    ModelInfo {
        id: "llama3.2:3b", label: "Llama 3.2 3B", vendor: "Meta", params: "3B", category: "轻量通用 · 工具",
        download_gb: 2.0, total_vram_gib: 4.0, min_available_vram_gib: 3.0, min_ram_gib: 6.0, cpu_capable: true,
        tagline: "Meta 轻量通用 · 工具调用 · 128K",
        detail: "约 2.0 GB · 3B 轻量通用模型，支持工具调用/128K 上下文；低显存与 CPU 场景可用。",
    },
    // ---- Mistral Small 3.2 (24b 15GB; vision/tools/function calling) ----
    ModelInfo {
        id: "mistral-small3.2:24b", label: "Mistral Small 3.2 24B", vendor: "Mistral", params: "24B", category: "通用 · 多模态/工具",
        download_gb: 15.0, total_vram_gib: 20.0, min_available_vram_gib: 16.0, min_ram_gib: 24.0, cpu_capable: false,
        tagline: "Mistral 24B · 视觉/工具/函数调用",
        detail: "约 15 GB · Mistral Small 3.2 24B（Instruct-2506），视觉、工具调用与函数调用见长；20GB+ 显存推荐。",
    },
];

pub fn model(id: &str) -> Option<&'static ModelInfo> {
    CATALOG.iter().find(|m| m.id == id)
}

/// `qwen3.5:4b-cpu` → `qwen3.5:4b`
pub fn base_id(name: &str) -> &str {
    name.strip_suffix("-cpu").unwrap_or(name)
}

/// `qwen3.5:4b` → `qwen3.5:4b-cpu`
pub fn cpu_alias_for(base: &str) -> String {
    if base.ends_with("-cpu") { base.to_string() } else { format!("{base}-cpu") }
}

#[derive(Clone, Debug, Default)]
pub struct DeviceProfile {
    pub gpu_name: Option<String>,
    pub vram_total_gib: f64,
    pub vram_free_gib: f64,
    pub ram_total_gib: f64,
    pub ram_available_gib: f64,
    pub cpu_name: String,
    pub cpu_threads: usize,
    pub disk_free_gib: Option<f64>,
    pub models_dir: String,
}

impl DeviceProfile {
    pub fn has_nvidia_gpu(&self) -> bool { self.vram_total_gib >= 1.0 }

    /// Whether a catalog model is a sensible fit for this device (full GPU fit,
    /// or CPU-capable with enough system RAM).
    pub fn can_run(&self, m: &ModelInfo) -> bool {
        if self.has_nvidia_gpu() && self.vram_total_gib + 0.05 >= m.total_vram_gib { return true; }
        m.cpu_capable && self.ram_total_gib + 0.05 >= m.min_ram_gib as f64
    }

    pub fn gpu_summary(&self) -> String {
        if self.has_nvidia_gpu() {
            format!("{} · 显存 {:.1} GiB（当前可用 {:.1} GiB）",
                self.gpu_name.as_deref().unwrap_or("NVIDIA GPU"), self.vram_total_gib, self.vram_free_gib)
        } else if let Some(name) = &self.gpu_name {
            format!("{name} · 未检测到可用 NVIDIA 显存")
        } else {
            "未检测到 NVIDIA GPU / nvidia-smi".to_string()
        }
    }

    pub fn mem_summary(&self) -> String {
        let cpu = if self.cpu_name.is_empty() { "CPU".to_string() } else { self.cpu_name.clone() };
        format!("内存 {:.1} GiB（可用 {:.1} GiB） · {} · {} 线程",
            self.ram_total_gib, self.ram_available_gib, cpu, self.cpu_threads)
    }

    pub fn disk_summary(&self) -> Option<String> {
        self.disk_free_gib.map(|g| format!("模型目录 {} 可用 {:.1} GiB", self.models_dir, g))
    }
}

#[cfg(windows)]
fn query_gpu_name(cfg: &Config) -> Option<String> {
    let exe = cfg.resolve_nvidia_smi();
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["--query-gpu=name", "--format=csv,noheader"]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().ok()?;
    if !out.status.success() { return None; }
    let first = String::from_utf8_lossy(&out.stdout).lines().next()?.trim().trim_end_matches(',').trim().to_string();
    if first.is_empty() { None } else { Some(first) }
}

#[cfg(windows)]
fn system_memory() -> (f64, f64) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut ms = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GlobalMemoryStatusEx(&mut ms).is_ok() };
    if ok { (ms.ullTotalPhys as f64 / GIB, ms.ullAvailPhys as f64 / GIB) } else { (0.0, 0.0) }
}

#[cfg(windows)]
fn cpu_name_from_registry() -> String {
    let mut cmd = std::process::Command::new("reg.exe");
    cmd.args(["query", r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0", "/v", "ProcessorNameString"]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let Ok(out) = cmd.output() else { return String::new(); };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if line.contains("ProcessorNameString") {
            if let Some(pos) = line.find("REG_SZ") {
                let name = line[pos + 6..].trim().trim_end_matches(',').trim();
                if !name.is_empty() { return name.to_string(); }
            }
        }
    }
    String::new()
}

#[cfg(windows)]
fn disk_free_gib(path: &str) -> Option<f64> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None)
    };
    if ok.is_ok() && free > 0 { Some(free as f64 / GIB) } else { None }
}

/// Probe the current device. Safe to call from UI startup; nvidia-smi is the
/// only moderately slow call (a few hundred ms at most).
pub fn detect(cfg: &Config, home: &Path) -> DeviceProfile {
    let stats = gpu::query_gpu(cfg);
    let (vram_total_gib, vram_free_gib) = stats.as_ref()
        .map(|g| (g.total_gib(), g.free_gib()))
        .unwrap_or((0.0, 0.0));
    let gpu_name = if vram_total_gib >= 1.0 { query_gpu_name(cfg) } else { None };
    let (ram_total_gib, ram_available_gib) = {
        #[cfg(windows)] { system_memory() }
        #[cfg(not(windows))] { (0.0, 0.0) }
    };
    let cpu_name = {
        #[cfg(windows)] { cpu_name_from_registry() }
        #[cfg(not(windows))] { String::new() }
    };
    let cpu_threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
    let models_dir = if cfg.upstream.models_dir.trim().is_empty() {
        home.join("models").to_string_lossy().to_string()
    } else { cfg.upstream.models_dir.clone() };
    let disk_target = if !cfg.upstream.models_dir.trim().is_empty() && Path::new(cfg.upstream.models_dir.trim()).exists() {
        cfg.upstream.models_dir.trim().to_string()
    } else { home.to_string_lossy().to_string() };
    let disk_free_gib = {
        #[cfg(windows)] { disk_free_gib(&disk_target) }
        #[cfg(not(windows))] { None }
    };
    DeviceProfile {
        gpu_name, vram_total_gib, vram_free_gib, ram_total_gib, ram_available_gib,
        cpu_name, cpu_threads, disk_free_gib, models_dir,
    }
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub id: &'static str,
    pub label: String,
    pub detail: String,
    pub note: String,
    /// True for the default recommendation for the current device.
    pub recommended: bool,
    pub quality: String,
    pub balanced: String,
    pub cpu: String,
    pub quality_min_available_gib: f64,
    pub balanced_min_available_gib: f64,
}

impl Plan {
    pub fn matches_config(&self, cfg: &Config) -> bool {
        cfg.models.quality.name == self.quality
            && cfg.models.balanced.name == self.balanced
            && cfg.models.cpu.name == self.cpu
    }

    /// Catalog base models needed by this plan (CPU aliases stripped).
    pub fn base_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in [&self.quality, &self.balanced, &self.cpu] {
            let base = base_id(name);
            if model(base).is_some() && !out.iter().any(|x| x == base) {
                out.push(base.to_string());
            }
        }
        out
    }

    /// Names to hand to `deploy::deploy_models` (tier model names including
    /// CPU aliases). Deploy expands every `-cpu` alias into its base model.
    pub fn required_downloads(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in [&self.quality, &self.balanced, &self.cpu] {
            // The tuned Qwen4 is a local import (not downloadable from the
            // Ollama registry); never include it in "download" lists.
            if name == TUNED_QWEN4_ID { continue; }
            if !out.iter().any(|x| x == name) { out.push(name.clone()); }
        }
        out
    }

    /// Plan-required models plus user-selected catalog extras.
    pub fn downloads_with_extras(&self, extras: &[String]) -> Vec<String> {
        let mut out = self.required_downloads();
        for extra in extras {
            if !out.iter().any(|x| x == extra) { out.push(extra.clone()); }
        }
        out
    }

    /// Replace the plan's three tier models (e.g. user picked 2–3 models in the
    /// UI) and recompute VRAM thresholds from the selected models.
    pub fn set_models(&mut self, quality: &str, balanced: &str, cpu: &str) {
        self.quality = quality.to_string();
        self.balanced = balanced.to_string();
        self.cpu = cpu.to_string();
        self.recompute_thresholds();
    }

    pub fn recompute_thresholds(&mut self) {
        self.quality_min_available_gib = min_available_for_model(&self.quality);
        self.balanced_min_available_gib = min_available_for_model(&self.balanced);
    }

    /// Number of distinct models used by the three tiers: 2 = quality/balanced
    /// share one GPU model plus a CPU fallback; 3 = three different models.
    pub fn distinct_model_count(&self) -> usize {
        let mut v = vec![self.quality.as_str(), self.balanced.as_str(), self.cpu.as_str()];
        v.sort_unstable();
        v.dedup();
        v.len()
    }

    pub fn apply_to_config(&self, cfg: &mut Config) {
        let mk = |name: &str, force_cpu: bool| ModelSpec {
            name: name.to_string(),
            gpu: if force_cpu { false } else { !name.ends_with("-cpu") },
            // The locally tuned Qwen4 runs with 32K context; everything else
            // (and every CPU alias) keeps the conservative 8K default.
            num_ctx: if name == TUNED_QWEN4_ID { 32768 } else { 8192 },
        };
        cfg.models.quality = mk(&self.quality, false);
        cfg.models.balanced = mk(&self.balanced, false);
        cfg.models.cpu = mk(&self.cpu, true);
        cfg.policy.quality_min_available_gib = self.quality_min_available_gib;
        cfg.policy.balanced_min_available_gib = self.balanced_min_available_gib;
    }
}

fn min_available_for_model(name: &str) -> f64 {
    if name == TUNED_QWEN4_ID {
        8.5
    } else {
        model(base_id(name)).map(|m| m.min_available_vram_gib).unwrap_or(0.0)
    }
}

fn make_plan(id: &'static str, label: &str, quality: &str, balanced: &str, cpu: &str,
             detail: &str, note: &str, recommended: bool) -> Plan {
    let qmin = min_available_for_model(quality);
    let bmin = min_available_for_model(balanced);
    Plan {
        id, label: label.to_string(), detail: detail.to_string(), note: note.to_string(), recommended,
        quality: quality.to_string(), balanced: balanced.to_string(), cpu: cpu.to_string(),
        quality_min_available_gib: qmin, balanced_min_available_gib: bmin,
    }
}

/// Detect whether the tuned Qwen4 has been imported into Ollama. The current
/// config already naming it counts as present (so the model option is visible even if
/// the server is still starting); otherwise probe the official Ollama and the
/// configured upstream for `/api/tags`.
pub fn tuned_qwen4_present(cfg: &Config) -> bool {
    if cfg.models.quality.name == TUNED_QWEN4_ID || cfg.models.balanced.name == TUNED_QWEN4_ID {
        return true;
    }
    let mut urls: Vec<String> = Vec::new();
    for u in [cfg.upstream_url(), "http://127.0.0.1:11434".to_string()] {
        let u = u.trim_end_matches('/').to_string();
        if !urls.contains(&u) { urls.push(u); }
    }
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(700)).no_proxy().build() {
        Ok(c) => c,
        Err(_) => return false,
    };
    for base in urls {
        let url = format!("{base}/api/tags");
        if let Ok(resp) = client.get(&url).send() {
            if let Ok(v) = resp.json::<serde_json::Value>() {
                if v.get("models").and_then(|m| m.as_array()).map(|a| {
                    a.iter().any(|m| m.get("name").and_then(|n| n.as_str()) == Some(TUNED_QWEN4_ID))
                }).unwrap_or(false) {
                    return true;
                }
            }
        }
    }
    false
}

/// Dropdown options for a plan's quality or balanced (GPU) slot.
pub fn plan_gpu_model_options(tuned_present: bool, current: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    if tuned_present {
        out.push((TUNED_QWEN4_ID.to_string(), "本地调优 · Qwen4 35B-A3B（IQ2_S · 32K · 非思考）".into()));
    }
    for m in CATALOG {
        out.push((m.id.to_string(), format!("{} · {}（{}）", m.label, m.vendor, m.id)));
    }
    if !out.iter().any(|(id, _)| id == current) {
        out.insert(0, (current.to_string(), format!("{current}（当前）")));
    }
    out
}

/// Dropdown options for a plan's game/CPU slot. CPU aliases are derived from
/// the corresponding base model during deployment (no extra weight download).
pub fn plan_cpu_model_options(current: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for m in CATALOG {
        if m.cpu_capable {
            let alias = cpu_alias_for(m.id);
            out.push((alias.clone(), format!("{} · CPU 专用（{}）", m.label, alias)));
        }
    }
    if !out.iter().any(|(id, _)| id == current) {
        out.insert(0, (current.to_string(), format!("{current}（当前）")));
    }
    out
}

/// Resolve which plan index the UI should restore:
/// 1. the plan explicitly saved by the last apply/selection (survives restart),
/// 2. otherwise the plan whose models match the current config,
/// 3. otherwise the first plan.
pub fn select_plan_index(plans: &[Plan], cfg: &Config, saved_plan_id: Option<&str>) -> usize {
    saved_plan_id
        .and_then(|id| plans.iter().position(|p| p.id == id))
        .or_else(|| plans.iter().position(|p| p.matches_config(cfg)))
        .unwrap_or(0)
}

/// Generate plans that actually fit the detected hardware. The first plan is
/// always the recommended default; remaining entries are alternatives.
pub fn plans_for(hw: &DeviceProfile) -> Vec<Plan> {
    let v = hw.vram_total_gib;
    let mut plans: Vec<Plan> = Vec::new();
    if v >= 48.0 {
        plans.push(make_plan("qwen4",
            "Qwen4 旗舰：Qwen4 35B-A3B + Qwen3.5 9B + 4B-CPU", "qwen4:35b-a3b", "qwen3.5:9b", "qwen3.5:4b-cpu",
            "质量档 Qwen4 35B-A3B（约 37GB，1M 上下文/视觉/工具/思考）· 均衡档 Qwen3.5 9B · 游戏/CPU 档 4B-CPU。适合 48GB+ 显存，Agent/编码/长上下文优先。",
            "Qwen4 官方仅提供 35B-A3B（约 37GB）；24GB 显卡无法全量加载，48GB+ 才能舒适运行。", true));
        plans.push(make_plan("gpt_oss_120b",
            "OpenAI 旗舰：gpt-oss 120B + 20B + 4B-CPU", "gpt-oss:120b", "gpt-oss:20b", "qwen3.5:4b-cpu",
            "质量档 OpenAI gpt-oss 120B（约 65GB，强推理/Agent）· 均衡档 gpt-oss 20B · 游戏/CPU 档 4B-CPU。适合 80GB+ 显存。", "", false));
        plans.push(make_plan("flagship",
            "旗舰质量：Qwen3.5 27B + 9B + 4B-CPU", "qwen3.5:27b", "qwen3.5:9b", "qwen3.5:4b-cpu",
            "质量档 Qwen3.5 27B（约 20GB）· 均衡档 9B · 游戏/CPU 档 4B-CPU。质量优先的通用方案。", "", false));
        plans.push(make_plan("moe",
            "高速 MoE：Qwen3.5 35B-A3B + 9B + 4B-CPU", "qwen3.5:35b-a3b", "qwen3.5:9b", "qwen3.5:4b-cpu",
            "质量档 Qwen3.5 35B-A3B（约 22GB，仅 ~3B 激活）· 均衡档 9B · 游戏/CPU 档 4B-CPU。追求更高吞吐。", "", false));
        plans.push(make_plan("deepseek",
            "推理增强：DeepSeek-R1 32B + 14B + 4B-CPU", "deepseek-r1:32b", "deepseek-r1:14b", "qwen3.5:4b-cpu",
            "质量档 DeepSeek-R1 32B（约 20GB）· 均衡档 DeepSeek-R1 14B。数学/代码/逻辑推理；会输出思考链。", "", false));
        plans.push(make_plan("gemma",
            "多模态：Gemma 3 27B + 12B + 4B-CPU", "gemma3:27b", "gemma3:12b", "qwen3.5:4b-cpu",
            "质量档 Gemma 3 27B（约 17GB）· 均衡档 Gemma 3 12B。文本+图像、140+ 语言、128K 上下文。", "", false));
        plans.push(make_plan("mistral",
            "通用工具：Mistral Small 3.2 24B + 9B + 4B-CPU", "mistral-small3.2:24b", "qwen3.5:9b", "qwen3.5:4b-cpu",
            "质量档 Mistral Small 3.2 24B（约 15GB，视觉/工具/函数调用）· 均衡档 Qwen3.5 9B。", "", false));
        plans.push(gpt_oss_plan());
        plans.push(make_plan("balanced",
            "均衡推荐：Qwen3.5 9B + 4B + 4B-CPU", "qwen3.5:9b", "qwen3.5:4b", "qwen3.5:4b-cpu",
            "质量档 9B · 均衡档 4B · 游戏/CPU 档 4B-CPU。", "", false));
        plans.push(make_plan("light",
            "轻量快速：Qwen3.5 4B + 2B + 2B-CPU", "qwen3.5:4b", "qwen3.5:2b", "qwen3.5:2b-cpu",
            "质量档 4B · 均衡档 2B · 游戏/CPU 档 2B-CPU。", "", false));
        plans.push(make_plan("ultra",
            "极轻量：Qwen3.5 2B + 0.8B + 0.8B-CPU", "qwen3.5:2b", "qwen3.5:0.8b", "qwen3.5:0.8b-cpu",
            "质量档 2B · 均衡档 0.8B · 游戏/CPU 档 0.8B-CPU。", "", false));
    } else if v >= 24.0 {
        plans.push(make_plan("flagship",
            "旗舰质量：Qwen3.5 27B + 9B + 4B-CPU", "qwen3.5:27b", "qwen3.5:9b", "qwen3.5:4b-cpu",
            "质量档 Qwen3.5 27B（约 20GB）· 均衡档 9B · 游戏/CPU 档 4B-CPU。适合 24GB+ 显存，质量优先。",
            "已检测到 ≥24GB 显存；27B 全量 GPU 加载，若同时跑大型游戏/渲染可能需回退到均衡档。", true));
        plans.push(make_plan("moe",
            "高速 MoE：Qwen3.5 35B-A3B + 9B + 4B-CPU", "qwen3.5:35b-a3b", "qwen3.5:9b", "qwen3.5:4b-cpu",
            "质量档 Qwen3.5 35B-A3B（约 22GB，仅 ~3B 激活）· 均衡档 9B · 游戏/CPU 档 4B-CPU。追求更高吞吐。",
            "35B-A3B 稀疏 MoE 速度明显快于同规模密集模型；24GB 显存较紧，建议关闭其他显存占用。", false));
        plans.push(make_plan("deepseek",
            "推理增强：DeepSeek-R1 32B + 14B + 4B-CPU", "deepseek-r1:32b", "deepseek-r1:14b", "qwen3.5:4b-cpu",
            "质量档 DeepSeek-R1 32B（约 20GB）· 均衡档 DeepSeek-R1 14B。数学/代码/逻辑推理；会输出思考链。", "", false));
        plans.push(make_plan("gemma",
            "多模态：Gemma 3 27B + 12B + 4B-CPU", "gemma3:27b", "gemma3:12b", "qwen3.5:4b-cpu",
            "质量档 Gemma 3 27B（约 17GB）· 均衡档 Gemma 3 12B。文本+图像、140+ 语言、128K。", "", false));
        plans.push(make_plan("mistral",
            "通用工具：Mistral Small 3.2 24B + 9B + 4B-CPU", "mistral-small3.2:24b", "qwen3.5:9b", "qwen3.5:4b-cpu",
            "质量档 Mistral Small 3.2 24B（约 15GB，视觉/工具/函数调用）· 均衡档 Qwen3.5 9B。", "", false));
        plans.push(gpt_oss_plan());
        plans.push(make_plan("balanced",
            "均衡推荐：Qwen3.5 9B + 4B + 4B-CPU", "qwen3.5:9b", "qwen3.5:4b", "qwen3.5:4b-cpu",
            "质量档 9B · 均衡档 4B · 游戏/CPU 档 4B-CPU。", "", false));
        plans.push(make_plan("light",
            "轻量快速：Qwen3.5 4B + 2B + 2B-CPU", "qwen3.5:4b", "qwen3.5:2b", "qwen3.5:2b-cpu",
            "质量档 4B · 均衡档 2B · 游戏/CPU 档 2B-CPU。", "", false));
        plans.push(make_plan("ultra",
            "极轻量：Qwen3.5 2B + 0.8B + 0.8B-CPU", "qwen3.5:2b", "qwen3.5:0.8b", "qwen3.5:0.8b-cpu",
            "质量档 2B · 均衡档 0.8B · 游戏/CPU 档 0.8B-CPU。", "", false));
    } else if v >= 10.0 {
        plans.push(make_plan("balanced",
            "均衡推荐：Qwen3.5 9B + 4B + 4B-CPU", "qwen3.5:9b", "qwen3.5:4b", "qwen3.5:4b-cpu",
            "质量档 Qwen3.5 9B（约 7.6GB）· 均衡档 4B · 游戏/CPU 档 4B-CPU。适合 10–23GB 显存；你的显卡可全量加载 9B。",
            "当前显存可流畅运行 9B 档；27B/35B-A3B 需 24GB+、Qwen4 需 48GB+ 显存，不在本机推荐范围。", true));
        plans.push(make_plan("deepseek",
            "推理增强：DeepSeek-R1 14B + 8B + 4B-CPU", "deepseek-r1:14b", "deepseek-r1:8b", "qwen3.5:4b-cpu",
            "质量档 DeepSeek-R1 14B（约 9GB）· 均衡档 R1 8B · 游戏/CPU 档 4B-CPU。数学/代码/逻辑推理优先；会输出思考链。",
            "16GB 显存可全量加载 14B；若你不需要深度推理，默认 Qwen3.5 9B 响应更快。", false));
        plans.push(make_plan("gemma",
            "多模态：Gemma 3 12B + 4B + 4B-CPU", "gemma3:12b", "gemma3:4b", "qwen3.5:4b-cpu",
            "质量档 Gemma 3 12B（约 8.2GB，文本+图像）· 均衡档 Gemma 3 4B · 游戏/CPU 档 4B-CPU。128K 上下文、140+ 语言。",
            "16GB 显存可全量加载 12B；适合图片理解/多语言/通用问答。", false));
        plans.push(make_plan("light",
            "轻量快速：Qwen3.5 4B + 2B + 2B-CPU", "qwen3.5:4b", "qwen3.5:2b", "qwen3.5:2b-cpu",
            "质量档 4B · 均衡档 2B · 游戏/CPU 档 2B-CPU。若你想更快响应、更少显存占用可选。", "", false));
        plans.push(make_plan("ultra",
            "极轻量：Qwen3.5 2B + 0.8B + 0.8B-CPU", "qwen3.5:2b", "qwen3.5:0.8b", "qwen3.5:0.8b-cpu",
            "质量档 2B · 均衡档 0.8B · 游戏/CPU 档 0.8B-CPU。下载最小、资源占用最低。", "", false));
    } else if v >= 7.0 {
        plans.push(make_plan("light",
            "均衡轻量：Qwen3.5 4B + 2B + 2B-CPU", "qwen3.5:4b", "qwen3.5:2b", "qwen3.5:2b-cpu",
            "质量档 4B · 均衡档 2B · 游戏/CPU 档 2B-CPU。适合 7–9GB 显存；9B 需要 10GB+ 显存暂不推荐。",
            "你的显存适合 4B 档；如需更轻量可选择极轻量方案。", true));
        plans.push(make_plan("gemma",
            "多模态轻量：Gemma 3 4B + Qwen3.5 2B + 2B-CPU", "gemma3:4b", "qwen3.5:2b", "qwen3.5:2b-cpu",
            "质量档 Gemma 3 4B（约 3.4GB，文本+图像）· 均衡档 Qwen3.5 2B · 游戏/CPU 档 2B-CPU。", "", false));
        plans.push(make_plan("deepseek",
            "推理轻量：DeepSeek-R1 8B + Qwen3.5 2B + 2B-CPU", "deepseek-r1:8b", "qwen3.5:2b", "qwen3.5:2b-cpu",
            "质量档 DeepSeek-R1 8B（约 5.2GB）· 均衡档 Qwen3.5 2B · 游戏/CPU 档 2B-CPU。会输出思考链。", "", false));
        plans.push(make_plan("ultra",
            "极轻量：Qwen3.5 2B + 0.8B + 0.8B-CPU", "qwen3.5:2b", "qwen3.5:0.8b", "qwen3.5:0.8b-cpu",
            "质量档 2B · 均衡档 0.8B · 游戏/CPU 档 0.8B-CPU。", "", false));
    } else if v >= 5.0 {
        plans.push(make_plan("ultra",
            "极轻量：Qwen3.5 2B + 0.8B + 0.8B-CPU", "qwen3.5:2b", "qwen3.5:0.8b", "qwen3.5:0.8b-cpu",
            "质量档 2B · 均衡档 0.8B · 游戏/CPU 档 0.8B-CPU。适合 5–6GB 小显存。",
            "你的显存较小，建议使用 2B/0.8B；9B/27B 不推荐。", true));
    } else {
        // No usable NVIDIA GPU (or <5GB VRAM): CPU-only plan driven by RAM.
        if hw.ram_total_gib >= 16.0 {
            plans.push(make_plan("cpu_balanced",
                "纯 CPU 均衡：4B-CPU + 2B-CPU + 0.8B-CPU", "qwen3.5:4b-cpu", "qwen3.5:2b-cpu", "qwen3.5:0.8b-cpu",
                "未检测到 ≥5GB NVIDIA 显存。按 16GB+ 内存选择：质量/均衡档 4B-CPU，游戏档 0.8B-CPU（保持游戏流畅）。",
                "CPU 推理速度取决于处理器；建议上下文保持 8192。", true));
        } else if hw.ram_total_gib >= 8.0 {
            plans.push(make_plan("cpu_light",
                "纯 CPU 轻量：2B-CPU + 0.8B-CPU", "qwen3.5:2b-cpu", "qwen3.5:2b-cpu", "qwen3.5:0.8b-cpu",
                "按 8–15GB 内存选择：2B-CPU 日常，游戏档 0.8B-CPU。", "CPU 推理；大模型会明显变慢。", true));
            plans.push(make_plan("cpu_llama",
                "纯 CPU 通用替代：Llama 3.2 3B-CPU + Qwen3.5 2B-CPU + 0.8B-CPU", "llama3.2:3b-cpu", "qwen3.5:2b-cpu", "qwen3.5:0.8b-cpu",
                "Meta Llama 3.2 3B-CPU（约 2GB）作质量档、Qwen3.5 2B-CPU 作均衡档；工具调用/128K。", "", false));
        } else {
            plans.push(make_plan("cpu_ultra",
                "纯 CPU 极轻量：0.8B-CPU", "qwen3.5:0.8b-cpu", "qwen3.5:0.8b-cpu", "qwen3.5:0.8b-cpu",
                "内存较少，使用 0.8B-CPU；它能运行但能力有限。", "建议至少 8GB 内存；有 NVIDIA 显卡时可选 GPU 方案。", true));
        }
    }
    if plans.is_empty() {
        plans.push(make_plan("balanced",
            "均衡推荐：Qwen3.5 9B + 4B + 4B-CPU", "qwen3.5:9b", "qwen3.5:4b", "qwen3.5:4b-cpu",
            "默认 Qwen3.5 方案。", "", true));
    }
    plans
}

/// OpenAI gpt-oss 20B plan for ≥24GB VRAM machines.
fn gpt_oss_plan() -> Plan {
    make_plan("gpt_oss",
        "OpenAI gpt-oss：20B + Qwen3.5 4B + 4B-CPU", "gpt-oss:20b", "qwen3.5:4b", "qwen3.5:4b-cpu",
        "质量档 OpenAI gpt-oss 20B（约 14GB，强推理/Agent/工具）· 均衡档 Qwen3.5 4B · 游戏/CPU 档 4B-CPU。24GB+ 显存更宽松。",
        "16GB 显存较紧且需关闭其他显存占用；24GB+ 可舒适运行。", false)
}

/// Extra informational note about the current device / plan coverage.
pub fn device_advice(hw: &DeviceProfile) -> Vec<String> {
    let mut out = Vec::new();
    if hw.has_nvidia_gpu() {
        out.push(format!("图形设备：{}（总显存 {:.1} GiB，当前可用 {:.1} GiB）", hw.gpu_name.as_deref().unwrap_or("NVIDIA GPU"), hw.vram_total_gib, hw.vram_free_gib));
        if hw.vram_total_gib >= 48.0 {
            out.push("显存 ≥48GB：可选用 Qwen4 35B-A3B、gpt-oss 120B、Qwen3.5 27B、DeepSeek-R1 32B、Gemma 3 27B 等旗舰方案。".into());
        } else if hw.vram_total_gib >= 24.0 {
            out.push("显存 ≥24GB：可选用 Qwen3.5 27B / 35B-A3B、DeepSeek-R1 32B、Gemma 3 27B、Mistral 24B、gpt-oss 20B；Qwen4 约 37GB 需 48GB+ 显存。".into());
        } else if hw.vram_total_gib >= 10.0 {
            out.push(format!("显存 {:.0}GB 级：推荐 Qwen3.5 9B/4B/4B-CPU；可切换 DeepSeek-R1 14B 或 Gemma 3 12B 方案；27B/35B-A3B 需 24GB+、Qwen4 需 48GB+，当前不推荐。", hw.vram_total_gib));
        } else if hw.vram_total_gib >= 7.0 {
            out.push(format!("显存 {:.0}GB 级：推荐 4B 质量档 + 2B 均衡档 + 2B-CPU 游戏档；9B 需要 10GB+，当前不推荐。", hw.vram_total_gib));
        } else {
            out.push(format!("显存 {:.0}GB 级：推荐 2B/0.8B 极轻量方案；更大的模型会明显变慢或无法全量加载。", hw.vram_total_gib));
        }
        if hw.vram_free_gib + 1.0 < hw.vram_total_gib {
            out.push(format!("注意：当前可用显存仅 {:.1}/{:.1} GiB（被其他程序占用）；守护会在请求时按可用显存自动降级。", hw.vram_free_gib, hw.vram_total_gib));
        }
    } else {
        out.push("未检测到可用的 NVIDIA GPU：将使用纯 CPU 方案（按系统内存选择模型）。".into());
    }
    if hw.ram_total_gib > 0.0 {
        out.push(format!("系统内存 {:.1} GiB（可用 {:.1} GiB）· {} · {} 线程", hw.ram_total_gib, hw.ram_available_gib, if hw.cpu_name.is_empty() { "CPU" } else { &hw.cpu_name }, hw.cpu_threads));
    }
    if let Some(d) = hw.disk_summary() { out.push(d); }
    if let Some(first) = plans_for(hw).first() {
        out.push(format!("推荐方案：{}（{}）", first.label, first.detail));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(vram: f64, ram: f64) -> DeviceProfile {
        DeviceProfile { gpu_name: Some("Test GPU".into()), vram_total_gib: vram, vram_free_gib: vram * 0.8,
            ram_total_gib: ram, ram_available_gib: ram * 0.6, cpu_name: "Test CPU".into(), cpu_threads: 16,
            disk_free_gib: Some(200.0), models_dir: "X".into() }
    }

    #[test]
    fn catalog_covers_qwen4_and_multiple_vendors() {
        let ids: Vec<&str> = CATALOG.iter().map(|m| m.id).collect();
        for want in ["qwen3.5:0.8b", "qwen3.5:2b", "qwen3.5:4b", "qwen3.5:9b", "qwen3.5:27b", "qwen3.5:35b-a3b",
                     "qwen4:35b-a3b", "gpt-oss:20b", "gpt-oss:120b", "gemma3:4b", "gemma3:12b", "gemma3:27b",
                     "deepseek-r1:8b", "deepseek-r1:14b", "deepseek-r1:32b", "llama3.2:3b", "mistral-small3.2:24b"] {
            assert!(ids.contains(&want), "missing {want}");
        }
        let mut vendors: Vec<&str> = CATALOG.iter().map(|m| m.vendor).collect();
        vendors.sort(); vendors.dedup();
        assert!(vendors.len() >= 6, "expected at least 6 vendors, got {vendors:?}");
        assert!(CATALOG.iter().all(|m| !m.vendor.is_empty() && !m.category.is_empty() && !m.detail.is_empty()));
    }

    #[test]
    fn plans_adapt_to_vram_and_vendors() {
        let p16 = plans_for(&profile(16.0, 62.0));
        assert_eq!(p16[0].quality, "qwen3.5:9b");
        assert_eq!(p16[0].balanced, "qwen3.5:4b");
        assert_eq!(p16[0].cpu, "qwen3.5:4b-cpu");
        assert!(p16.iter().any(|p| p.id == "light"));
        assert!(p16.iter().any(|p| p.quality == "deepseek-r1:14b"));
        assert!(p16.iter().any(|p| p.quality == "gemma3:12b"));
        assert!(!p16.iter().any(|p| p.quality == "qwen4:35b-a3b"), "16GB must not recommend Qwen4");
        assert!(!p16.iter().any(|p| p.quality == "qwen3.5:27b"), "16GB must not recommend 27B");

        let p8 = plans_for(&profile(8.0, 16.0));
        assert_eq!(p8[0].quality, "qwen3.5:4b");
        assert_eq!(p8[0].balanced, "qwen3.5:2b");
        assert_eq!(p8[0].cpu, "qwen3.5:2b-cpu");
        assert!(p8[0].required_downloads().contains(&"qwen3.5:2b-cpu".to_string()));
        assert!(p8.iter().any(|p| p.quality == "gemma3:4b"));
        assert!(p8.iter().any(|p| p.quality == "deepseek-r1:8b"));

        let p24 = plans_for(&profile(24.0, 64.0));
        assert_eq!(p24[0].quality, "qwen3.5:27b");
        assert!(p24.iter().any(|p| p.quality == "qwen3.5:35b-a3b"));
        assert!(p24.iter().any(|p| p.quality == "deepseek-r1:32b"));
        assert!(p24.iter().any(|p| p.quality == "gemma3:27b"));
        assert!(p24.iter().any(|p| p.quality == "mistral-small3.2:24b"));
        assert!(p24.iter().any(|p| p.quality == "gpt-oss:20b"));
        assert!(!p24.iter().any(|p| p.quality == "qwen4:35b-a3b"), "Qwen4 needs 48GB+");

        let p48 = plans_for(&profile(48.0, 128.0));
        assert_eq!(p48[0].quality, "qwen4:35b-a3b");
        assert_eq!(p48[0].balanced, "qwen3.5:9b");
        assert!(p48.iter().any(|p| p.quality == "gpt-oss:120b"));
        assert!(p48.iter().any(|p| p.quality == "qwen3.5:27b"));

        let cpu = plans_for(&profile(0.0, 32.0));
        assert_eq!(cpu[0].quality, "qwen3.5:4b-cpu");
        assert_eq!(cpu[0].cpu, "qwen3.5:0.8b-cpu");
        assert!(cpu.iter().all(|p| p.downloads_with_extras(&[]).iter().all(|n| n.ends_with("-cpu"))));
    }

    #[test]
    fn plan_extras_and_base_ids() {
        let p = plans_for(&profile(16.0, 62.0)).remove(0);
        assert_eq!(p.base_ids(), vec!["qwen3.5:9b".to_string(), "qwen3.5:4b".to_string()]);
        let dl = p.downloads_with_extras(&["qwen3.5:2b".to_string(), "gemma3:12b".to_string()]);
        assert_eq!(dl, vec!["qwen3.5:9b", "qwen3.5:4b", "qwen3.5:4b-cpu", "qwen3.5:2b", "gemma3:12b"]);
        assert_eq!(base_id("qwen3.5:2b-cpu"), "qwen3.5:2b");
        assert_eq!(base_id("qwen4:35b-a3b"), "qwen4:35b-a3b");
        assert_eq!(cpu_alias_for("qwen3.5:2b"), "qwen3.5:2b-cpu");
    }

    #[test]
    fn cpu_plan_applies_to_config() {
        let hw = profile(0.0, 32.0);
        let mut c = Config::default();
        plans_for(&hw)[0].apply_to_config(&mut c);
        assert_eq!(c.models.quality.name, "qwen3.5:4b-cpu");
        assert!(!c.models.quality.gpu);
        assert_eq!(c.models.balanced.name, "qwen3.5:2b-cpu");
        assert_eq!(c.models.cpu.name, "qwen3.5:0.8b-cpu");
    }

    #[test]
    fn tuned_qwen4_is_available_without_a_dedicated_plan() {
        let hw = profile(16.0, 62.0);
        let plans = plans_for(&hw);
        assert!(!plans.iter().any(|p| p.id == "qwen4_local"), "no dedicated local-tuned plan");
        assert!(plan_gpu_model_options(true, "qwen3.5:9b").iter().any(|(id, _)| id == TUNED_QWEN4_ID));
        let mut c = Config::default();
        c.models.quality.name = TUNED_QWEN4_ID.into();
        assert!(tuned_qwen4_present(&c), "config naming the tuned model counts as present");
    }

    #[test]
    fn saved_plan_id_wins_over_config_match() {
        let hw = profile(16.0, 62.0);
        let plans = plans_for(&hw);
        let mut c = Config::default();
        plans[0].apply_to_config(&mut c);
        // "balanced" is plans[0] on 16GB; customize it to Qwen4 (two models).
        let mut custom = plans[0].clone();
        custom.set_models(TUNED_QWEN4_ID, TUNED_QWEN4_ID, "qwen3.5:4b-cpu");
        let mut plan_list = plans.clone();
        plan_list[0] = custom.clone();
        custom.apply_to_config(&mut c);
        // Both "balanced" (customized) and "light" could match after setup in
        // theory; the explicitly saved plan id must select the right one.
        let idx = select_plan_index(&plan_list, &c, Some("balanced"));
        assert_eq!(plan_list[idx].id, "balanced");
        assert_eq!(plan_list[idx].quality, TUNED_QWEN4_ID);
        // Unknown saved id falls back to config match / first.
        let idx_unknown = select_plan_index(&plan_list, &c, Some("removed-plan"));
        assert_eq!(plan_list[idx_unknown].id, "balanced");
        let idx_none = select_plan_index(&plan_list, &c, None);
        assert_eq!(plan_list[idx_none].id, "balanced");
        let idx_saved_other = select_plan_index(&plan_list, &c, Some("light"));
        assert_eq!(plan_list[idx_saved_other].id, "light", "explicit saved plan id wins even if config matches another plan");
    }

    #[test]
    fn plan_models_are_customizable_and_thresholds_recompute() {
        let hw = profile(16.0, 62.0);
        let mut p = plans_for(&hw).remove(0);
        assert_eq!(p.quality, "qwen3.5:9b");
        assert_eq!(p.balanced, "qwen3.5:4b");
        assert_eq!(p.distinct_model_count(), 3);

        // Three distinct user-picked models.
        p.set_models("deepseek-r1:14b", "gemma3:12b", "qwen3.5:4b-cpu");
        assert_eq!(p.distinct_model_count(), 3);
        let mut c = Config::default();
        p.apply_to_config(&mut c);
        assert_eq!(c.models.quality.name, "deepseek-r1:14b");
        assert_eq!(c.models.balanced.name, "gemma3:12b");
        assert_eq!(c.models.cpu.name, "qwen3.5:4b-cpu");
        assert_eq!(c.models.quality.num_ctx, 8192);
        assert!((c.policy.quality_min_available_gib - 10.0).abs() < 0.01);
        assert!((c.policy.balanced_min_available_gib - 10.0).abs() < 0.01);

        // Two distinct models: tuned Qwen4 shared by quality/balanced + CPU fallback.
        p.set_models(TUNED_QWEN4_ID, TUNED_QWEN4_ID, "qwen3.5:4b-cpu");
        assert_eq!(p.distinct_model_count(), 2);
        p.apply_to_config(&mut c);
        assert_eq!(c.models.quality.name, TUNED_QWEN4_ID);
        assert_eq!(c.models.balanced.name, TUNED_QWEN4_ID);
        assert_eq!(c.models.quality.num_ctx, 32768);
        assert_eq!(c.models.balanced.num_ctx, 32768);
        assert_eq!(c.models.cpu.num_ctx, 8192);
        assert!(!c.models.cpu.gpu);
        assert!((c.policy.quality_min_available_gib - 8.5).abs() < 0.01);
        assert!((c.policy.balanced_min_available_gib - 8.5).abs() < 0.01);
    }

    #[test]
    fn plan_model_options_include_tuned_and_cpu_aliases() {
        let gpu = plan_gpu_model_options(true, "qwen3.5:9b");
        assert!(gpu.iter().any(|(id, _)| id == TUNED_QWEN4_ID));
        assert!(gpu.iter().any(|(id, _)| id == "qwen3.5:9b"));
        assert!(gpu.iter().any(|(id, _)| id == "deepseek-r1:14b"));
        let gpu_without = plan_gpu_model_options(false, "qwen3.5:9b");
        assert!(!gpu_without.iter().any(|(id, _)| id == TUNED_QWEN4_ID));
        let cpu = plan_cpu_model_options("qwen3.5:4b-cpu");
        assert!(cpu.iter().any(|(id, _)| id == "qwen3.5:4b-cpu"));
        assert!(cpu.iter().all(|(id, _)| id.ends_with("-cpu")));
        // Unknown current values stay selectable instead of silently resetting.
        assert!(plan_gpu_model_options(false, "custom:gpu").iter().any(|(id, _)| id == "custom:gpu"));
        assert!(plan_cpu_model_options("custom-cpu").iter().any(|(id, _)| id == "custom-cpu"));
    }
}
