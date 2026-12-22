# LLM Guardian（Rust 版）v1.3.0

本地大模型守护代理 + 暗色托盘控制台 + 游戏感知自动选模。用 **Rust** 重写，替代此前的本地 Python 版本。

> **GitHub 仓库**：https://github.com/Eanrach/llm-guardian  
> **安装包下载（Releases）**：https://github.com/Eanrach/llm-guardian/releases/latest  
> 源码仓库不提交 `dist/` 二进制；发布时由 `tools/build-release.ps1` 生成安装包并上传到 Releases。
>
> **脱敏说明**：README 仅保留通用测试环境描述，不含真实硬件型号、账号、用户名或本机路径；截图全部为合成示意图。

- OpenAI 兼容入口：`http://127.0.0.1:11435/v1`（也支持 Ollama `/api/chat`、`/api/generate`）
- 私有 Ollama 上游：`127.0.0.1:11436`（官方 11434 继续独立运行）
- 资源策略：显存充足用高质量模型；不足自动降级；游戏中强制切到 CPU 版模型并立即卸载 GPU 模型
- 多信号游戏识别：进程/游戏目录规则 + 全屏前台 + GPU 持续高占用兜底，带进入确认、退出宽限和冷却
- 暗色模式托盘控制台：首次运行向导、游戏目录扫描与确认、策略选择、后端配置、模型/后端安装、日志
- 设备感知模型推荐：探测 GPU 型号/显存、系统内存、CPU、模型盘空间，从阿里 Qwen3.5/Qwen4、OpenAI gpt-oss、Google Gemma 3、DeepSeek-R1、Meta Llama 3.2、Mistral Small 3.2 共 17 个模型中推荐三档方案，可切换设备适配方案并额外勾选下载模型
- 任务栏/托盘品牌图标：`resources/llmguardian.ico` 嵌入 exe，运行时用 WM_SETICON 设置大小图标（不再是 Windows 默认程序图标）
- 登录自启动：默认启动守护 + 托盘（`--tray`），除安装后第一次启动进入向导弹窗外其余静默驻留托盘
- 安装包：`dist\LLMGuardian-Setup-1.3.0.exe`（Rust 编写，暗色安装界面，支持静默安装）

## 截图

> 以下均为**合成界面示意图（synthetic demo data）**，仅用于展示界面布局与信息结构，**不含真实桌面、账号、游戏目录或设备信息**；图中硬件/路径均为示例占位。

![主界面](shots/ui_overview_release.png)

![首次向导弹窗](shots/release_wizard_scan.png)

![可选安装 Ollama/模型](shots/ui_wizard_install.png)

![安装程序](shots/installer_gui.png)

![设备评估与模型推荐](shots/ui_models_install.png)

> 合成示意图：设备评估、方案选择与多厂商模型目录（Qwen4、gpt-oss、Gemma 3、DeepSeek-R1、Llama 3.2、Mistral 等 6 厂商 17 模型，详见下文）。

## 安装 / 使用

1. 从 [GitHub Releases](https://github.com/Eanrach/llm-guardian/releases/latest) 下载并运行 `LLMGuardian-Setup-1.3.0.exe`（或运行本地构建出的 `dist\LLMGuardian-Setup-1.3.0.exe`）。
   - 安装包未做商业签名；若 Windows SmartScreen 提示，选择“更多信息 → 仍要运行”即可。
2. 选择安装目录（默认 `%LOCALAPPDATA%\Programs\LLMGuardian`），点击“安装 / 升级”。
3. 安装程序会：
   - 停止旧的守护/托盘进程（如存在），释放 `LLMGuardian.exe`、`llmguardian-daemon.exe`、默认配置和 `uninstall.ps1`；
   - 注册随 Windows 登录自启动（优先计划任务 `LLM Guardian` / `LLM Guardian Tray`，失败时回退 `HKCU\...\Run`）；
   - 创建开始菜单快捷方式；
   - 启动 `LLMGuardian.exe --first-run` 打开首次设置向导。
4. 向导步骤：扫描并确认游戏目录 → 选择识别策略 → 可选安装 Ollama 与推荐模型 → 完成并启用守护。完成后托盘程序常驻，关闭主窗口只是隐藏到托盘。
5. 重新打开：开始菜单 “LLM Guardian”、运行安装目录的 `LLMGuardian.exe`，或双击托盘图标。
6. 托盘图标说明：Windows 11 可能把新图标收进 `^`（显示隐藏的图标）区域，点开 `^` 即可看到 LLM Guardian 盾牌图标。**左键直接打开控制台，右键弹菜单**（打开控制台 / 手动游戏模式 / 恢复自动检测 / 立即卸载模型 / 退出托盘）。若想让它常驻主托盘区，可把图标从 `^` 拖到任务栏，或在“设置 → 个性化 → 任务栏 → 其他系统托盘图标”里打开 LLM Guardian。

静默安装（企业部署/自动化）：

```powershell
.\LLMGuardian-Setup-1.3.0.exe --silent --target "$env:LOCALAPPDATA\Programs\LLMGuardian" [--no-launch]
# 安装日志：<target>\install.log；退出码 0 成功，1 失败
```

卸载：运行安装目录下的 `uninstall.ps1`（停止守护/托盘、移除计划任务和 Run 项、移除快捷方式与卸载信息；配置与模型保留）。

> 迁移说明：旧 Python 版的 `LLM Guardian` 计划任务/守护进程会被安装程序注册的 Rust 任务替换。Rust 版沿用 Ollama 的模型目录（`%USERPROFILE%\.ollama\models` 或 `OLLAMA_MODELS` 指定的位置）和模型名时，不需要重新下载模型。

## 架构

| 模块 | 说明 |
| --- | --- |
| `src/bin/tray.rs`, `src/ui/` | `LLMGuardian.exe`：eframe/egui 暗色控制台、tray-icon 系统托盘、向导、单实例控制端口 11441（`show`/`quit`） |
| `src/bin/daemon.rs`, `src/daemon.rs` | `llmguardian-daemon.exe`：HTTP 代理、请求排队、SSE/流式转发、选模装载、TTL 回收、管理接口、游戏状态机守护线程 |
| `src/config.rs` | `config.json` / `ui_state.json`、默认值、预设、后端 URL/命令解析、原子替换写入 |
| `src/policy.rs` | 显存感知的候选模型排序：`quality → balanced → cpu` |
| `src/detect.rs`, `src/win.rs`, `src/gpu.rs` | 三信号游戏检测状态机；Win32 进程/前台/全屏覆盖；`nvidia-smi` 显存、占用率、温度、功耗 |
| `src/scanner.rs` | Steam 库（VDF/appmanifest）、Epic 清单、游戏根目录与 Unity/Unreal 特征扫描 |
| `src/autostart.rs` | 计划任务 / HKCU Run 自启动、安装标记、任务查询与移除 |
| `src/deploy.rs` | Ollama 检测/安装、模型流式下载、CPU 版 `ollama create` 派生 |
| `src/tools.rs` | 已安装/可接入后端目录：Ollama、llama.cpp、LM Studio、Jan、KoboldCpp、vLLM、LocalAI |
| `src/bin/setup.rs` | Rust 安装程序（内嵌 payload zip；GUI + `--silent`） |
| `src/status.rs` | `/status` 与 UI 的状态快照结构 |

### 请求流程

1. 客户端 POST `/v1/chat/completions`、`/v1/completions`、`/api/chat` 或 `/api/generate`。
2. 校验后进入 FIFO 队列（`queue.max_pending` / `max_wait_seconds`）。同一时间只有一个请求在装载/推理，其余等待。
3. 选模：读取 GPU 空闲显存和当前已加载模型；可用显存 + 可卸载模型的显存一起判断质量/均衡阈值；游戏模式只允许 CPU 档；显式指定档位会按降级顺序回退。
4. 确保上游运行并装载模型（Ollama `/api/generate` 预热 + `/api/ps` 校验放置；llama.cpp 管理 `llama-server`；外部后端调用启动命令并等待 `/v1/models`）。
5. 重写请求体中的 `model`（以及 Ollama 的 `keep_alive` / `think` 等），转发上游；流式响应逐块透传并在结束时更新统计/释放队列。
6. 请求完成后刷新最后使用时间；按 `ttl` 回收空闲模型；游戏模式触发时立即卸载 GPU 模型并把后续请求路由到 CPU 档。

响应头带 `X-Guardian-Model / X-Guardian-Tier / X-Guardian-Reason`，便于识别当前选模结果。`GET /status` 提供完整状态；`GET /` 为暗色状态面板。

### 管理接口（本地回环）

需带请求头 `X-Guardian-Admin: 1`：

- `POST /admin/game`，JSON `{"gaming": true|false|null}`：手动游戏模式 ON / OFF / 恢复自动检测
- `POST /admin/unload`：立即卸载当前模型；游戏内调用即腾出显存
- `POST /admin/shutdown`：优雅关闭守护进程
- `POST /admin/restart`（由 UI 通过 shutdown + 重新拉起实现）

### 游戏检测策略

`detection.preset`：`process_only`（仅进程规则）、`balanced`（均衡，默认）、`aggressive`（激进）、`custom`。

判定证据：

- **硬规则**：命中游戏目录（`game_watch.extra_dirs` 下任意路径，或 Steam common 库）或 `extra_process_names` 的进程；立即进入游戏模式。
- **全屏 + GPU**：前台窗口覆盖至少 `min_fullscreen_coverage_pct`（默认 98%，排除任务栏）、不在 `fullscreen_allowlist`（浏览器/播放器/资源管理器/自身等）、且 GPU 占用达到 `gpu_util_threshold_pct`，连续 `fullscreen_confirm_samples` 次确认。
- **GPU 单信号兜底**：没有全屏证据但 GPU 占用持续高于 `gpu_only_util_threshold_pct`，连续 `gpu_only_confirm_samples` 次（`use_gpu_only` 可关闭）；白名单全屏应用（如浏览器视频）活跃时不会走该兜底，避免误判。
- **保持/退出**：证据消失后需持续 `game_watch.exit_grace_seconds`（默认 15 秒）才退出；刚结束游戏后的推理自冷却 `self_cooldown_seconds` 防止自己把 GPU 打满误判回游戏。
- 可随时手动 ON/OFF；手动状态优先于自动判定。`/status` 的 `gaming` 字段展示来源、原因、前台窗口、计数和冷却。

### 资源策略与 TTL（默认生产配置）

- 阈值：9B 需要可用显存 ≥ 8.5 GiB，4B 需要 ≥ 5.5 GiB（可用显存包含当前已加载模型可收回的显存）。
- 顺序：显式档位 → 其降级链；自动：质量 → 均衡 → CPU；已加载模型若仍有空间优先复用。
- 模型：`qwen3.5:9b`（质量）、`qwen3.5:4b`（均衡）、`qwen3.5:4b-cpu`（CPU 专用派生，`num_gpu 0`，4B 权重）。
- TTL：普通 1800 秒；游戏 180 秒；回收轮询 2 秒。游戏进入时立即卸载 GPU 模型；退出游戏后恢复自动策略。
- 队列：最多 64 个等待，最长等待 1800 秒；超时返回 504；过载返回 503。排队请求在开始加载模型前会先检查：**客户端已断开/已取消**（HTTP handler 被丢弃时置 cancelled）或**排队超过** `queue.max_age_seconds`（默认 600 秒；0 表示沿用 `max_wait_seconds`）时直接丢弃（日志 `DISCARD queued request ... reason=client_closed|too_old`），不会加载或执行模型。`/status` 的 `queue.max_age_seconds` / `queue.discarded` 与 `stats.queue_discarded` 可观察。

## 模型推荐与设备评估

首次启动与“安装与修复”页会探测：NVIDIA GPU 型号及总/可用显存（nvidia-smi）、系统内存总/可用（GlobalMemoryStatusEx）、CPU 型号与逻辑线程数（注册表 + std）、模型所在磁盘可用空间。随后从多厂商模型目录中按设备推荐三档方案（质量 / 均衡 / 游戏 CPU 回退），也可在“模型目录”里额外勾选下载其他模型或切换其他厂商方案。

### 模型目录（17 个；Ollama 官方 tag 与体积已核对，2026-12）

| 厂商 | Ollama tag | 参数 | 下载约 | 建议总显存 | 运行时可用显存阈值 | 定位 |
| --- | --- | --- | --- | --- | --- | --- |
| 阿里 Qwen | `qwen3.5:0.8b` | 0.8B | 1.3 GB | 3 GB+ | 2.0 GiB | 极轻量 / 核显 / 纯 CPU |
| 阿里 Qwen | `qwen3.5:2b` | 2B | 3.1 GB | 5 GB+ | 3.6 GiB | 小显存、日常问答 |
| 阿里 Qwen | `qwen3.5:4b` | 4B | 4.0 GB | 7 GB+ | 5.5 GiB | 8GB 级均衡/质量档 |
| 阿里 Qwen | `qwen3.5:9b` | 9B | 7.6 GB | 10 GB+ | 8.5 GiB | 12–16GB 显卡质量档（16GB 级显卡推荐） |
| 阿里 Qwen | `qwen3.5:27b` | 27B | 20 GB | 24 GB+ | 21.0 GiB | 24GB+ 旗舰 |
| 阿里 Qwen | `qwen3.5:35b-a3b` | 35B MoE | 22 GB | 24 GB+ | 23.0 GiB | 24GB+ 高速 MoE |
| 阿里 Qwen | `qwen4:35b-a3b` | 35B MoE | 37 GB | 48 GB+ | 40.0 GiB | Qwen4 最新旗舰：1M 上下文、视觉/工具/四档思考、Agent/编码 |
| OpenAI | `gpt-oss:20b` | 20B MoE | 14 GB | 18 GB+ | 14.0 GiB | 推理 / Agent / 工具调用，128K |
| OpenAI | `gpt-oss:120b` | 120B MoE | 65 GB | 80 GB+ | 70.0 GiB | 80GB 级旗舰推理 |
| Google | `gemma3:4b` | 4B | 3.4 GB | 6 GB+ | 5.0 GiB | 多模态轻量（文本+图像、140+ 语言、128K） |
| Google | `gemma3:12b` | 12B | 8.2 GB | 12 GB+ | 10.0 GiB | 多模态均衡（16GB 显卡可全量） |
| Google | `gemma3:27b` | 27B | 17 GB | 24 GB+ | 20.0 GiB | 多模态旗舰 |
| DeepSeek | `deepseek-r1:8b` | 8B | 5.2 GB | 8 GB+ | 7.0 GiB | R1 蒸馏推理，输出思考链 |
| DeepSeek | `deepseek-r1:14b` | 14B | 9.0 GB | 12 GB+ | 10.0 GiB | R1 蒸馏均衡推理（16GB 可全量） |
| DeepSeek | `deepseek-r1:32b` | 32B | 20 GB | 24 GB+ | 21.0 GiB | R1 蒸馏旗舰推理 |
| Meta | `llama3.2:3b` | 3B | 2.0 GB | 4 GB+ | 3.0 GiB | 轻量通用 / 工具调用 / 128K |
| Mistral | `mistral-small3.2:24b` | 24B | 15 GB | 20 GB+ | 16.0 GiB | 视觉 / 工具 / 函数调用 |

> Qwen4 在 Ollama 官方库目前只有 35B-A3B 一个规格（Q4 约 37GB；BF16 为 114GB）；24GB 显卡无法全量加载，需 48GB+ 显存，因此 16GB/24GB 设备默认不推荐但保留在目录中（可手动勾选下载）。gpt-oss 20B 在 16GB 显卡上较紧，默认推荐线设为 18GB+ 总显存；16GB 设备标记为“当前设备不推荐”，可手动勾选或用 24GB+ 设备选择方案。

### 设备方案（`src/models.rs`；首个为默认推荐）

- **≥48GB 显存**：Qwen4 旗舰（`qwen4:35b-a3b` + Qwen3.5 9B + 4B-CPU）；OpenAI 旗舰（`gpt-oss:120b` + 20B + 4B-CPU）；Qwen3.5 27B / 35B-A3B；DeepSeek-R1 32B+14B；Gemma 3 27B+12B；Mistral 24B+9B；gpt-oss 20B+4B；Qwen 均衡/轻量/极轻量。
- **24–47GB 显存**：默认 Qwen3.5 27B+9B+4B-CPU；可选 Qwen3.5 35B-A3B、DeepSeek-R1 32B+14B、Gemma 3 27B+12B、Mistral 24B+9B、gpt-oss 20B+4B、Qwen 均衡/轻量/极轻量。Qwen4 需 48GB+，不在此档推荐。
- **10–23GB 显存（16GB 级显卡所属）**：默认 Qwen3.5 9B+4B+4B-CPU；可选 **DeepSeek-R1 14B+8B+4B-CPU**、**Gemma 3 12B+4B+4B-CPU**、轻量 4B+2B+2B-CPU、极轻量 2B+0.8B+0.8B-CPU。27B/35B-A3B 需 24GB+、gpt-oss 20B 建议 18GB+、Qwen4 需 48GB+，目录中标记“当前设备不推荐”。
- **7–9GB 显存**：默认 Qwen3.5 4B+2B+2B-CPU；可选 Gemma 3 4B+2B+2B-CPU、DeepSeek-R1 8B+2B+2B-CPU、极轻量。
- **5–6GB 显存**：极轻量 Qwen3.5 2B+0.8B+0.8B-CPU。
- **无 ≥5GB NVIDIA 显存（纯 CPU）**：≥16GB 内存 → 4B-CPU + 2B-CPU + 0.8B-CPU；8–15GB 内存 → 2B-CPU + 0.8B-CPU，另可选 Llama 3.2 3B-CPU 通用方案；更少内存 → 0.8B-CPU。所有档位 `gpu=false`，策略对无 GPU 遥测环境优先选用最好的 CPU 档（游戏中仍强制最小 CPU 档）。

**每个方案都可以自定义模型组合（2–3 个模型）**：方案下拉的名称只表示场景/倾向（如“均衡推荐”“推理增强”“轻量快速”），**不再写死模型**；方案下方是醒目的 **“实际使用的模型（唯一生效来源）”** 三个下拉：质量档 / 均衡档 / 游戏·CPU 回退档。质量与均衡可共用同一模型（= 2 个不同模型：共用的 GPU 模型 + CPU 回退），也可分别选择不同模型（= 3 个不同模型）。更改后按所选模型自动重算显存阈值（Qwen4 调优版固定 32K ctx；其他模型 8K；CPU 档 8K），按方案 ID 持久化到 `ui_state.json.plan_models`，并把上次选中的方案 ID 写入 `ui_state.selected_plan`（下次启动优先恢复该方案及其模型，即使另一方案模型相同也不会串）；**在“安装与修复”页，任何方案/模型改动都会立即写入 `config.json` 并保存 UI 状态**，所以点左侧“启动/重启守护”也会使用刚选的模型，不必再担心忘记点“应用”。点“应用所选方案并重启守护”会再次保存当前组合并重启。首次启动向导仍立即应用。方案说明文字不再显示写死模型的旧详情，仅保留硬件评估、实际模型组合、阈值与超显存提示；模型目录用于**下载/额外勾选**，与方案模型选择分开（“已选入方案”仅提示该模型被当前组合用到，不会改动实际选择）。至少需要 2 个不同模型（质量/均衡 + 游戏 CPU）。

“应用所选方案并重启守护”会把三档模型与显存阈值写入配置；只点“部署”则只下载模型、不改配置。至少需要 2 个不同模型（质量/均衡 + 游戏 CPU），否则不会应用。所有 `*-cpu` 别名（`qwen3.5:4b-cpu`、`qwen3.5:2b-cpu`、`qwen3.5:0.8b-cpu`、`llama3.2:3b-cpu` 等）在部署时从对应基础模型自动派生（`FROM <base>` + `PARAMETER num_gpu 0` + `num_ctx 8192`），不额外下载权重。首次运行向导会用当前设备首选方案初始化三档配置；已有安装保留当前配置，直到在“安装与修复”页显式应用方案。


### 本地导入模型（可选）

如果你通过 Ollama 导入了本地调优模型（例如 `qwen4-35b-a3b-tuned:iq2s`，32K 上下文、非思考；可从本地分片 GGUF 用 `ollama create <name> -f Modelfile` 导入），它会作为可选模型出现在任意方案的 **质量档 / 均衡档** 下拉中（不再有单独的“本地调优”方案，也不从公共库下载）。选择该模型时阈值按 8.5 GiB、上下文 32768 处理。运行前请确保本机 Ollama 版本支持该模型架构（Qwen4 需要 0.40.25+）。显存与速度取决于量化、驱动与是否使用 SSD 缓存；16GB 显存下建议关闭其他占显存应用。

以 16GB 显存级设备为例（示例：32–64GB 内存、8C/16T CPU、模型盘约 100GB+ 可用）：默认推荐 **均衡推荐：Qwen3.5 9B + 4B + 4B-CPU**；额外可选 **DeepSeek-R1 14B** 与 **Gemma 3 12B** 方案；Qwen4 / 27B / 35B-A3B / gpt-oss 20B / Gemma 27B / Mistral 24B 标记“当前设备不推荐”。若你需要 Qwen4，需在 48GB+ 显存的机器上使用，或手动下载（本项目的 GPU 策略要求全量显存放置，不支持部分 CPU 卸载）。

## 后端配置

`config.json` 的 `backend_mode` 可选：`ollama`（默认）、`llama_cpp`、`external_openai`。UI “模型与后端”页可切换并带字段提示/预设。

- **Ollama（完全托管）**：`upstream.ollama_exe`、`models_dir`、`env`（`OLLAMA_HOST` 等）；守护自动启动私有上游（`127.0.0.1:11436`），可与官方 11434 并存。
- **llama.cpp（完全托管）**：设置 `llama_cpp.server_exe`（`llama-server.exe`）、`host/port`、`tiers.<quality|balanced|cpu>.model_path` 指向 GGUF，按档位传 `-ngl 99` 或 `-ngl 0`、`-c num_ctx` 及 `extra_args`；守护按需启动/切换/停止 `llama-server`，空闲 TTL 后停止；`/health` 就绪检测、启动超时与日志 `logs/llama-server.log`。
- **外部 OpenAI 兼容后端**：`external_openai.base_url`（如 LM Studio `http://127.0.0.1:1234/v1`）、`api_key`、`model`、`start_command`、`stop_command`、`startup_timeout_seconds`。守护检测 `/v1/models`，必要时执行启动命令；空闲/游戏触发时执行停止命令。内置 LM Studio / Jan / KoboldCpp / vLLM / LocalAI 预设与已安装探测。
  - 说明：LM Studio 默认 1234；Jan `jan serve` 默认 6767；KoboldCpp 5001；vLLM 8000（仅 WSL2，无原生 Windows）；LocalAI 8080。外部后端的显存策略依赖其自身；未配置停止命令时守护无法自动卸载显存。

模型/后端安装页：

- 检测本地 Ollama（配置路径/安装目录/PATH），可调用 winget 或官方安装包安装；
- 已存在模型标签自动跳过，不重复下载；`qwen3.5:4b-cpu` / `2b-cpu` / `0.8b-cpu` 等通过 Modelfile `PARAMETER num_gpu 0` 从基础模型本地派生，不额外下载权重；
- 设备评估与扩展模型目录见上一节；推荐方案可在“安装与修复”页切换并应用，额外模型可单独勾选下载；
- 安装日志实时显示在 UI 后台任务日志；可单独安装 Ollama、只拉取模型，或一键完成。

## 首次运行向导

1. 自动扫描：Steam 库与游戏、Epic 清单、`extra_dirs` 已配置目录、明确游戏根目录下的含 exe 子目录、带 Unity/Unreal 特征的顶层目录。不会再把任意顶层含 exe 的目录（如 `C:\Python314`）当成游戏候选。可重扫、添加目录、取消勾选、补充进程名。
2. 选择策略：三档预设按钮 + 高级参数（全屏/GPU 单信号、阈值、确认次数、冷却、宽限、轮询）。修改高级参数自动标记 `custom`。
3. 可选安装：显示 Ollama 检测结果与推荐模型勾选，可一键安装或跳过；也可后台执行并在“安装与修复”页查看日志。
4. 完成：保存配置，若尚未注册则注册登录自启动（安装器已注册则跳过），写入 `ui_state.onboarding_completed=true`，重启守护并进入主界面。之前失败会把错误显示在向导并保留向导内容（不会丢到主界面）。

## 构建与测试

环境：Windows 10/11 x64、Rust 工具链（`Cargo.lock` 已固定）、VS Build Tools（MSVC 链接器）。`build.ps1` 会加载 VS 环境并使用上级目录的 `.cargo` 作为 `CARGO_HOME`（可按本机缓存位置调整；联网环境可直接使用 cargo）。

```powershell
# 单元测试（25 项：显存策略、检测状态机、全屏覆盖、GPU 解析、VDF、策略回退等）
& "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File .\build.ps1 test --offline --lib

# 调试构建
... -File .\build.ps1 build --offline

# 一键发布：release 构建 → 生成 payload.zip → 重新内嵌构建安装程序 → dist\
... -File .\tools\build-release.ps1

# 开发用独立端口运行（不干扰 11435 生产）
.\target\debug\llmguardian-daemon.exe --home .\devhome
.\target\debug\LLMGuardian.exe --open --home .\devhome
```

构建产物：

- `dist\LLMGuardian-Setup-1.3.0.exe`：单文件安装程序（内嵌 exe+配置+README）
- `target\release\LLMGuardian.exe`、`target\release\llmguardian-daemon.exe`：可执行文件
- `payload.zip`：安装载荷；`config.production.json` / `ui_state.production.json`：示例生产配置与默认界面状态（仓库内已做路径脱敏）

本项目无 TLS 依赖（reqwest 不含 rustls/aws-lc）；HTTPS 下载由 `winget.exe` / `curl.exe` 处理。安装程序自启动优先计划任务，失败时用 HKCU Run 回退；安装器成功后写入 `state\autostart.json` 作为标记。

## 已验证行为（测试环境，2026-12-22）

- Rust 单元测试：38 passed / 0 failed（新增 models 的设备方案/CPU 方案测试、policy CPU-only 选择、deploy 的 CPU 别名解析测试）。
- 独立端口 11535/11536 上连接真实 Ollama 与已有模型：
  - 自动选模 → `qwen3.5:9b`，冷启动约 49 秒（含首轮推理），返回中文译文，无思考过程；
  - 4 个并发请求排队、只加载一次、全部成功；SSE 流式 30 个事件并以 `[DONE]` 结束；
  - 测试游戏进程 `FakeGame.exe` 约 0.26 秒内触发游戏模式 → 立即卸载 9B → 请求路由到 `qwen3.5:4b-cpu`（`size_vram=0`，3.7 秒返回）→ 游戏模式 TTL 6 秒后卸载 → 退出宽限后回到普通模式；
  - 普通 TTL 到期自动卸载（已验证 25 秒测试值）。
- 首次向导暗色界面在真实桌面显示，扫描结果 12 个 Steam 游戏 / 预算目录；完成向导后 `onboarding_completed=true`、守护重启成功（新 pid）。
- 外部 OpenAI 兼容后端（mock 服务）：`/v1/models` 鉴权健康检查、模型名重写（`auto → mock-model`、无 `keep_alive` 泄漏）、非流式与 SSE 流式转发均通过；空闲 TTL 与游戏模式 EVICT 均正确调用 `stop_command`。
- release 版正式安装（`%LOCALAPPDATA%\Programs\LLMGuardian`）：
  - 安装程序成功释放 5 个文件、配置、UI 状态、README；`onboarding=false` 时经 `LLM Guardian Tray` 任务启动即弹出首次向导，完成后 `onboarding=true`，守护重启并监听 `11435`、私有 Ollama 监听 `11436`；
  - 在 `11435` 发起真实 auto 请求：48.3 秒完成冷启动 + 翻译，`X-Guardian-Model: qwen3.5:9b`、`X-Guardian-Tier: quality`，返回“你好，世界！”，无思考过程；`/status` 显示已加载 9B/5.43 GiB 显存、TTL 1800 秒；
- 托盘静默：`onboarding=true` 后 `LLM Guardian Tray` 启动时窗口隐藏（不可见、无任务栏按钮、不抢前台）；控制端口 `show` 或真实点击托盘图标可将窗口回到屏幕并显示实时状态；`quit` 可退出前台。
- **托盘与任务栏修复（2026-12-22 追加验证）**：
  - 修复前：工作区里的 exe 被 DSH 目录的 `Mandatory Label\Low Mandatory Level` 继承，进程以 Low 完整性启动，`Shell_NotifyIconW(NIM_ADD)` 返回 `ACCESS_DENIED`，UI 的托盘注册/子进程任务注册全部被拒；`with_taskbar(false)` 又让前台窗口没有任务栏按钮。
  - 修复：自研原生托盘注册（在 tray-icon 的隐藏窗口上直接 `Shell_NotifyIconW` 并每 3 秒自愈重试）、左键直接呼出/右键菜单、启用任务栏按钮、关闭窗口时真正隐藏（不再留空任务栏按钮）、把安装迁移到 Medium 完整性的 `%LOCALAPPDATA%\Programs\LLMGuardian`。
  - 验证：UIA 在 `^` 溢出区看到 `LLM Guardian · 本地 LLM 守护`；真实鼠标左键点击 → LLM Guardian 到前台、窗口可见、任务栏出现 `LLM Guardian - 1 个运行窗口`；关闭窗口（WM_CLOSE）→ 窗口隐藏、任务栏按钮消失、进程与托盘图标保留；守护/UI 进程均为 Medium（8192）完整性。
  - 注意：若从带 Windows **Low 完整性标签**的沙箱/工作区目录直接运行 exe，进程会被降为 Low，导致 Shell 通知与计划任务写入被拒。正式安装请使用 `%LOCALAPPDATA%\Programs\LLMGuardian`（安装包默认）；工作区里的 `target\release` / `devhome` 只用于开发调试。
- **任务栏图标修复（2026-12-22 追加）**：`build.rs` 调用 `rc.exe` 将 `resources/llmguardian.ico`（16/20/24/32/40/48/64/128/256 多尺寸盾牌）嵌入 exe；release 图标资源 `llmguardian_icon.res` 参与链接；UI 启动后用 `WM_SETICON(ICON_BIG/ICON_SMALL)` 设置窗口图标。验证：`Icon.ExtractAssociatedIcon` 得到 32×32 LLM Guardian 盾牌；任务栏按钮截图显示盾牌图标（非 Windows 默认图标）；托盘图标同步使用新盾牌（浅色盾+深色对勾，16–32px 可辨识）。
- **托盘重复图标修复（最终）**：Medium 完整性下 tray-icon 自注册已经成功；此前兜底逻辑又执行了一次 `NIM_ADD`，导致溢出区出现两个相同图标。改为先用 `Shell_NotifyIconGetRect` 检查同一 hwnd 的 1–8 号 uID，存在就复用（不再修改/新增），只有完全不存在时才 `NIM_ADD`。验证：UIA 溢出区 LLM Guardian 图标数 = 1；退出 UI 后 = 0；重复期间没有第二个测试进程（仅 1 个 LLMGuardian.exe + 1 个 tray_icon_app 窗口）。同时清理了 13 条测试留下的 NotifyIconSettings 项，仅保留生产 exe 的条目。
- **设备感知推荐模型（2026-12-22 追加）**：目录扩展为 6 厂商 17 模型（Qwen3.5/Qwen4、gpt-oss、Gemma 3、DeepSeek-R1、Llama 3.2、Mistral Small 3.2）；在 16GB 显存级测试设备上，日志正确探测 GPU 型号/显存、内存、CPU 与模型盘空间，并推荐 `均衡推荐：Qwen3.5 9B + 4B + 4B-CPU`；安装与修复页已实际渲染设备评估、方案下拉、多厂商模型目录和适配标记；同档位可切换 DeepSeek-R1 14B / Gemma 3 12B 方案；38 passed。（真实硬件信息不写入本仓库。）
- **方案/模型选择语义与自动保存（2026-12-22 追加）**：修复“切方案 + 重启仍加载旧模型”：此前安装页的方案切换只改 UI 草稿、不写 config，侧栏“启动/重启守护”会沿用旧配置。现在方案名只显示场景（不再写死模型），三个“实际使用的模型”下拉是唯一生效来源；安装页任何方案/模型改动立即 apply 到 `cfg` 并保存 `config.json` + `ui_state.json.plan_models`（模型选择按方案 ID 记住；选中方案 ID 记入 `ui_state.selected_plan`，下次启动优先恢复），任意重启入口都会加载新模型；同时移除了与下拉冲突的旧方案详情/模型文案，并用绿色标题、青色“将应用：…”摘要、目录说明/“已选入方案”徽标区分“方案模型”与“下载模型”。
- **方案/模型选择与重启持久化验证（2026-12-22 追加）**：真实界面点击“均衡推荐”→ `config.json` 立即变为 `qwen3.5:9b / 4b / 4b-cpu`（阈值 8.5/5.5）；点击侧栏“启动/重启守护”→ auto 请求实际加载 `qwen3.5:9b`。再切到“轻量快速”→ config 立即变为 `qwen3.5:4b / 2b / 2b-cpu`；随后完整退出并重新启动 LLM Guardian，界面仍恢复“轻量快速”及上次的模型组合（`ui_state.selected_plan` + `plan_models` 持久化），auto 请求实际加载 `qwen3.5:4b`；最后切回“均衡推荐”并确认恢复 Qwen3.5 9B/4B/4B-CPU、auto 加载 `qwen3.5:9b`。UI 方案标题只显示场景名；绿色“实际使用的模型（唯一生效来源）”三个下拉 + 青色“将应用：…”摘要是唯一生效来源；下载目录明确标注“勾选只影响部署/下载，不是方案模型”。
- **重启流程修复（2026-12-22 追加）**：之前 UI 发完 shutdown 只等 15 秒健康检查，旧 daemon 在长请求中要 20+5 秒才退出并一直占着 11435；新 daemon 被提前拉起后 `bind 11435 failed` 退出，UI 又等 90 秒才报错（实际一直转圈）。修复：daemon 关停最多等 6s dispatcher + 2s 收尾，超时则 abort 并 `taskkill /T /F` 清理 managed upstream（不会留孤儿）；监听端口保持到进程返回前才释放；UI 等待旧守护**完全退出并释放端口**（最多 40s，超时按旧 pid 强制结束）后再启动新 daemon，新 daemon 提前退出/绑定失败时最多重试 4 次并显示明确失败信息。实测：长推理中 shutdown → 7.2s 释放 11435、daemon 退出、11436 关闭、无 llama-server 残留；随后新 daemon 启动 health OK。
- **队列丢弃机制（2026-12-22 追加）**：`QueueConfig.max_age_seconds`（默认 600，0=沿用 max_wait_seconds）；`handle_ticket` 出队前检查客户端 cancelled（HTTP handler 被 Drop 时由 ClientCancelGuard 置位）或排队 age 超限，满足即 `DISCARD`、不加载模型/不访问上游；过期请求收到 504 `queue_expired`，取消请求不执行；`/status.queue.max_age_seconds|discarded` 与 `stats.queue_discarded` 可观察。集成测试（独立端口 + 慢 mock 后端）验证：过期请求被丢弃（后端仅收到第一个请求）；客户端断开被标记 `client_closed` 并丢弃（后端同样未收到）。
- **自定义本地 Ollama 模型（2026-12-22 追加）**：本地导入的 32K 上下文模型可在任意方案的 GPU 下拉中选用（2 个模型：质量/均衡共用 + CPU 回退，或 3 个不同模型）；Guardian 私有 Ollama 上游自动启停，卸载后下次 auto 自动重载，游戏模式自动卸载并切 CPU，退出宽限后自动切回。自定义 Qwen4 调优模型在测试环境实测（Ollama 0.40.25）512 token 稳态约 97 tok/s、经 Guardian 加载约 4.6s；不写入个人路径或硬件信息。
- 登录自启动：在测试环境验证，计划任务 `LLM Guardian` / `LLM Guardian Tray` 指向 `%LOCALAPPDATA%\Programs\LLMGuardian` 的 release exe，参数为 `--home "%LOCALAPPDATA%\Programs\LLMGuardian"` / `--tray --home ...`，已注册成功；`state\autostart.json` 标记存在，开始菜单快捷方式已创建。迁移到 Medium 安装目录后，UI/安装器内自启动注册与 Shell 托盘通知不再受 Low 完整性限制。

## 已知限制

- 新增模型标签（qwen3.5:0.8b/2b/27b/35b-a3b、qwen4:35b-a3b、gpt-oss:20b/120b、gemma3:4b/12b/27b、deepseek-r1:8b/14b/32b、llama3.2:3b、mistral-small3.2:24b）均已对照 Ollama 官方库确认存在与体积；测试环境未实际下载这些大体积新模型（保留已验证的 9B/4B/4B-CPU），因此新方案的下载/CPU 别名派生只做了代码与单元测试验证；需要时可在界面直接勾选下载。Qwen4 37GB 仅推荐 48GB+ 显存全量加载，不支持部分 CPU 卸载。
- llama.cpp 与外部 OpenAI 后端已实现并编译通过；测试环境未安装 `llama-server.exe` / LM Studio，未做端到端模型推理验证。llama.cpp 需要自备 GGUF 模型；外部后端需保证其自身模型已就绪并可响应 `/v1/models`。
- llama.cpp 未做真实 GGUF 端到端验证（测试环境无 `llama-server.exe`/GGUF 模型）；其进程启动、`/health` 探测、档位切换与 TTL 停止逻辑与已实测的 Ollama/外部后端共用同一调度框架，但首次在真实机器启用时建议查看 `logs/llama-server.log`。
- 全屏/GPU 多信号检测的纯状态机与真实前台窗口检查已做单测/开发验证；真实高 GPU 占用全屏游戏由进程/目录规则优先处理。没有 nvidia-smi 时策略会保守回退到 CPU/已加载模型。
- UI 安装 Ollama 的 winget/官方安装路径已实现代码路径，但测试环境 Ollama 已存在，未在干净机器上实际重装验证。
- 安装程序为 eframe GUI（未签名）且已编译进安装包；已在测试环境启动并确认暗色安装界面正常渲染。实际安装动作由 `--silent` 路径验证；GUI 中“安装 / 升级”按钮与静默模式共用同一 `install_to` 函数。
- 安装包默认配置使用可移植路径占位：自动检测 Ollama、默认模型目录和示例游戏目录 `D:\Games`；换机后在 UI “模型与后端 / 游戏识别”里调整即可。
- 旧 Python 版 source、安装脚本不再随本仓库分发；生产任务与端口由 Rust 安装版接管。
