//! Catalog of common local-LLM runtimes, their OpenAI-compatible endpoints and
//! detection of locally installed executables. The daemon fully manages Ollama
//! and llama.cpp; the rest can be wired through the generic external-OpenAI
//! backend with user-supplied start/stop commands for game-aware unloading.

use crate::config::Config;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ToolInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub homepage: String,
    pub base_url: String,
    pub detected: bool,
    pub detected_path: Option<String>,
    pub managed_supported: bool,
    pub integration: String,
    pub notes: String,
}

pub fn find_in_path(file_name: &str) -> Option<PathBuf> {
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(file_name);
            if p.is_file() { return Some(p); }
        }
    }
    None
}

fn local_app_paths(parts: &[&str]) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let mut p = PathBuf::from(local);
    for part in parts { p = p.join(part); }
    if p.is_file() { Some(p) } else { None }
}

pub fn tool_catalog(cfg: &Config) -> Vec<ToolInfo> {
    let mut out = Vec::new();
    let ollama = cfg.resolve_ollama_exe();
    out.push(ToolInfo {
        id: "ollama".into(), name: "Ollama".into(),
        description: "最常用的本地模型仓库与运行时，一条命令拉取和运行 GGUF 模型。".into(),
        homepage: "https://ollama.com".into(), base_url: cfg.upstream_url(),
        detected: ollama.is_some(), detected_path: ollama.map(|p| p.to_string_lossy().to_string()),
        managed_supported: true,
        integration: "完整托管：自动启动私有服务、按显存选模、游戏时卸载、TTL 空闲卸载、一键拉取推荐模型。".into(),
        notes: "当前默认后端。模型目录可与官方 Ollama 共用；守护进程使用内部端口 11436。".into(),
    });

    let llama_path = cfg.resolve_llama_server_exe()
        .or_else(|| find_in_path("llama-server.exe"))
        .or_else(|| local_app_paths(&["Programs", "llama.cpp", "llama-server.exe"]));
    out.push(ToolInfo {
        id: "llama_cpp".into(), name: "llama.cpp · llama-server".into(),
        description: "轻量高性能 C/C++ 推理引擎，直接运行 GGUF 文件，自带 llama-server（OpenAI 兼容）。".into(),
        homepage: "https://github.com/ggml-org/llama.cpp".into(),
        base_url: format!("http://{}:{}", cfg.llama_cpp.host, cfg.llama_cpp.port),
        detected: llama_path.is_some(), detected_path: llama_path.map(|p| p.to_string_lossy().to_string()),
        managed_supported: true,
        integration: "完整托管：守护进程按档位启动/停止 llama-server 进程，自动选模、游戏时结束进程、TTL 空闲退出。".into(),
        notes: "需要自备 llama-server.exe（Windows CUDA/Vulkan 发行版）和三个档位的 GGUF 模型路径；见“模型与后端”页。".into(),
    });

    let lms = find_in_path("lms.exe").or_else(|| local_app_paths(&["Programs", "LM Studio", "resources", "app", "lms.exe"]));
    out.push(ToolInfo {
        id: "lm_studio".into(), name: "LM Studio".into(),
        description: "带桌面界面和本地模型的流行工具，内置 OpenAI 兼容服务。".into(),
        homepage: "https://lmstudio.ai".into(), base_url: "http://127.0.0.1:1234/v1".into(),
        detected: lms.is_some(), detected_path: lms.map(|p| p.to_string_lossy().to_string()),
        managed_supported: false,
        integration: "通过“外部 OpenAI 兼容”适配：Base URL 填 http://127.0.0.1:1234/v1，模型填 LM Studio 中加载的模型标识；可用 lms 命令作为启停命令。".into(),
        notes: "启动服务：lms server start；加载模型：lms load <模型> --gpu max --context-length 8192；卸载全部：lms unload --all。守护进程默认不会自动管理外部服务，建议把卸载命令填入 stop_command。".into(),
    });

    let jan = find_in_path("jan.exe").or_else(|| local_app_paths(&["Programs", "Jan", "Jan.exe"]));
    out.push(ToolInfo {
        id: "jan".into(), name: "Jan".into(),
        description: "开源桌面聊天客户端，也可通过 jan serve 暴露本地 OpenAI 兼容服务。".into(),
        homepage: "https://jan.ai".into(), base_url: "http://127.0.0.1:6767/v1".into(),
        detected: jan.is_some(), detected_path: jan.map(|p| p.to_string_lossy().to_string()),
        managed_supported: false,
        integration: "外部 OpenAI 兼容：先运行 jan serve <模型>（默认监听 6767，/v1），再在“外部 OpenAI 兼容”模式中填写 Base URL。".into(),
        notes: "jan serve 会按所选模型自动选择 llama.cpp/MLX 后端；模型加载/卸载由用户启动的命令控制。".into(),
    });

    let kobold = find_in_path("koboldcpp.exe");
    out.push(ToolInfo {
        id: "koboldcpp".into(), name: "KoboldCpp".into(),
        description: "单文件 GGUF 推理工具，附带 Web UI 与 OpenAI 兼容 API。".into(),
        homepage: "https://github.com/LostRuins/koboldcpp".into(), base_url: "http://127.0.0.1:5001/v1".into(),
        detected: kobold.is_some(), detected_path: kobold.map(|p| p.to_string_lossy().to_string()),
        managed_supported: false,
        integration: "外部 OpenAI 兼容：先运行 koboldcpp.exe --model <GGUF> --port 5001，再选择“外部 OpenAI 兼容”并填 http://127.0.0.1:5001/v1。".into(),
        notes: "停止命令可使用 taskkill /IM koboldcpp.exe /F（或你指定的进程）。".into(),
    });

    let vllm = find_in_path("vllm.exe");
    out.push(ToolInfo {
        id: "vllm".into(), name: "vLLM".into(),
        description: "面向服务端的高吞吐推理引擎，支持 PagedAttention 和连续批处理。".into(),
        homepage: "https://docs.vllm.ai".into(), base_url: "http://127.0.0.1:8000/v1".into(),
        detected: vllm.is_some(), detected_path: vllm.map(|p| p.to_string_lossy().to_string()),
        managed_supported: false,
        integration: "外部 OpenAI 兼容：vLLM 的 OpenAI Server 默认 http://127.0.0.1:8000/v1。".into(),
        notes: "vLLM 原生不支持 Windows，需要 WSL2/Linux 运行（Docker 或 WSL 均可）。对 16GB 单机常用小模型来说 Ollama/llama.cpp 更省心；vLLM 更适合批量/多用户服务。".into(),
    });

    let localai = find_in_path("local-ai.exe").or_else(|| find_in_path("localai.exe"));
    out.push(ToolInfo {
        id: "localai".into(), name: "LocalAI".into(),
        description: "自托管 OpenAI 兼容 API，支持多种模型后端，通常用 Docker 或独立二进制运行。".into(),
        homepage: "https://localai.io".into(), base_url: "http://127.0.0.1:8080/v1".into(),
        detected: localai.is_some(), detected_path: localai.map(|p| p.to_string_lossy().to_string()),
        managed_supported: false,
        integration: "外部 OpenAI 兼容：默认 http://127.0.0.1:8080/v1；模型与启停由 LocalAI 自己管理。".into(),
        notes: "更偏服务端/容器化部署；桌面单用户场景配置成本高于 Ollama。".into(),
    });

    out
}

/// Heuristic: which installed non-Ollama runtime should the UI mention first.
pub fn detected_summary(tools: &[ToolInfo]) -> String {
    let found: Vec<&str> = tools.iter().filter(|t| t.detected).map(|t| t.name.as_str()).collect();
    if found.is_empty() { "未检测到其他运行时".into() } else { format!("已检测到：{}", found.join("、")) }
}
