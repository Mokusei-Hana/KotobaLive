# KotobaLive

**KotobaLive** 是一款面向 Windows 的开源 **AI 实时日语字幕与沉浸式语言学习桌面应用**（基于 Tauri v2 + Rust + React 19 构建），专为观看日本偶像直播、番剧视频与无边框全屏游戏场景设计。

它在系统底层直接捕获单个应用、整机输出或麦克风音频，结合本地 Whisper 或云端流式识别、高精度日语分词假名标注、流式双语翻译、透明置顶智能穿透悬浮字幕、离线词典点词查词以及 FSRS 间隔重复生词复习，让你在看直播的同时自然积累日语表达。

---

## 核心特性

### 1. 三源低延迟音频捕获（Windows WASAPI）
- **指定应用进程环回（Process Loopback）**：仅捕获目标浏览器、播放器或游戏进程树的音频，屏蔽系统通知与其他应用杂音；自动聚合 Chromium / Electron 的音频子进程至主应用 PID，并同时列出当前运行中的桌面应用窗口以便开播前提前选中。
- **整机默认输出环回（System Loopback）** 与 **麦克风输入（Microphone）**：随时无缝切换，内置实时波形电平监测与重采样至 16 kHz 单声道 PCM。
- **Windows 10 自动降级探测**：自动检测系统 Build 号；当 Windows 10 Build `< 20348` 不支持进程环回时，界面自动提示并引导回退至整机输出捕获。

### 2. 本地 + 云端双轨语音识别（ASR）
- **本地离线识别（Silero VAD V5 + `whisper.cpp`）**：内置 Silero VAD V5 端点检测与日语静音/幻觉过滤；应用内集成模型管理器，支持断点续传与镜像回退，一键下载 `Kotoba-Whisper v2.0 (Q5_0)`、`Kotoba-Whisper v2.2 (Q5_0 / Q8_0)`、`Whisper Small (Q5_1)`、`Whisper Base (Q5_1)` 或导入自定义 GGML 模型。
- **云端流式识别**：原生支持 **Deepgram Nova-3**（WebSocket 实时流式 + Keyterms 术语提示）与 **OpenAI 兼容 ASR 接口**（支持自定义 Base URL / API Key / 模型名）。

### 3. 日语分词、假名标注与流式双语翻译
- **高精度本地日语 NLP（`lindera` + IPADIC）**：离线完成分词、活用原型还原与汉字-送假名精准对齐，支持自由切换双语 / 仅原文 / 仅译文与假名开关。
- **统一 OpenAI-Compatible 双模型架构**：独立配置「实时字幕翻译模型」与「AI 语境解析模型」（支持 OpenAI、DeepSeek、OpenRouter、Ollama、LM Studio 等任意 OpenAI 兼容端点），支持 SSE 流式首字输出、多句滑动上下文、专有名词术语表（Glossary）与场景预设覆写。
- **场景预设（Scene Presets）**：内置 **偶像直播**、**语言学习**、**视频 / 番剧**、**游戏游玩** 四套预设并支持自定义，一键同步音频源、术语表、字幕显示模式、穿透锁定与翻译覆写。

### 4. 透明置顶悬浮窗与 30Hz 智能穿透
- 基于原生 Win32 透明置顶窗（`WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT`），默认穿透点击不打断底层直播播放器或游戏操作。
- 30Hz 智能悬停检测：鼠标移入字幕交互区自动解除穿透，支持直接点击任意日语词条弹出查词浮层，移开后自动恢复穿透；支持一键锁定穿透。
- **视觉定制与 8 组推色**：提供 `纯白 (shiro)`、`樱霞粉 (sakura)`、`薄荷青 (mint)`、`藤花紫 (fuji)`、`琉璃蓝 (ruri)`、`琥珀橙 (kohaku)`、`向日葵金 (himawari)`、`素墨灰 (sumi)` 以及自定义 OKLCH 推色，浅色 / 深色 / 跟随系统模式在主控台与悬浮窗实时跨窗同步。

### 5. 跨窗口点词查词与回顾学习闭环
- **内置离线词典 + Yomitan 导入**：首次启动自动初始化约 24,753 条内置日汉核心词条（SQLite FTS 毫秒级离线查询），支持导入标准 Yomitan `.zip` 词典包，并可一键触发 AI 结合当前台词语境拆解词义与活用。
- **会话历史与原句音频回放**：异步落盘完整会话台词与轻量化 IMA-ADPCM 原句音频切片（可配置磁盘配额与 LRU 自动清理），支持全文检索与 SRT / Markdown 导出。
- **生词本与 FSRS 闪卡**：查词一键收藏生词及原句语境与音频，内置开源 FSRS 间隔重复复习队列，支持 AnkiConnect 一键推送与 TSV 导出。

### 6. 系统托盘常驻与全局快捷键
- 支持关闭主窗口最小化至系统托盘（可在「设置 → 系统与托盘」中开关），托盘右键菜单提供：显示/隐藏主控台、开始/停止捕获、快速切换场景预设、显隐悬浮窗、锁定/解锁穿透与退出应用。
- 默认全局快捷键（均可在设置中自定义）：
  - `Alt+Shift+O`：显示 / 隐藏悬浮字幕窗
  - `Alt+Shift+L`：锁定 / 解锁悬浮窗点击穿透
  - `Alt+Shift+R`：开始 / 停止音频捕获

---

## 系统要求与兼容性说明

| 项目 | 要求 / 说明 |
| :--- | :--- |
| **操作系统** | Windows 10 (64-bit) / Windows 11 (64-bit) |
| **处理器** | 支持 `AVX2` + `FMA` + `F16C` 指令集的 x86-64 处理器（2014 年后主流 Intel / AMD CPU） |
| **运行时依赖** | Microsoft Edge WebView2 Runtime（安装包内置 `downloadBootstrapper`，缺失时自动引导安装）；Microsoft Visual C++ 2015–2022 Redistributable (x64) |
| **单应用进程捕获** | 需要 **Windows 10 Build ≥ 20348** 或 **Windows 11**；旧版 Windows 10 会自动检测并回退为整机输出环回与麦克风捕获 |
| **本地 ASR 硬件建议** | 默认发行版采用通用可移植 CPU 基线（零 GPU DLL 依赖），CPU 推理推荐 `whisper-base-q5_1` 或配合云端 ASR；若需本地流畅运行 `kotoba-whisper-v2-q5_0`，建议从源码启用 `--features asr-vulkan` 构建（需支持 Vulkan 1.2+ 的 NVIDIA / AMD / Intel 显卡驱动） |

### 全屏直播与游戏共存说明
- KotobaLive 的悬浮字幕窗采用标准 Windows DWM 透明置顶窗口实现，**不注入目标进程，不做任何 DirectX / OpenGL Hook**。
- 在 **浏览器全屏视频/直播** 与 **无边框窗口化全屏（Borderless Fullscreen）** 模式下，悬浮窗可稳定置顶并保持点击穿透。
- 在 **独占全屏（Exclusive Fullscreen）** 模式下，Windows DWM 无法将第三方桌面窗口合成在独占表面之上，请将游戏显示模式切换为「无边框窗口化全屏」。
- 尽管本应用不进行进程内存读写或渲染管线注入，**不作绝对反作弊兼容性承诺**；游玩采用强内核级反作弊的竞技网游前，请自行确认该游戏对外部置顶窗口的策略。

---

## 快速上手

1. 运行 Windows 安装包（`KotobaLive_0.1.0_x64-setup.exe` 或 `.msi`），无需管理员权限即可完成当前用户目录安装。
2. 首次启动会自动弹出 **3 步开箱引导**：
   - 第 1 步：选择本地 Whisper 模型（或切换为 Deepgram / OpenAI 云端识别）
   - 第 2 步：填写实时翻译的 OpenAI 兼容 API（如 OpenAI / DeepSeek / Ollama），也可先跳过以仅原文模式体验
   - 第 3 步：选择音频来源并开启悬浮窗
3. 打开「预设与术语」页面，为常看的偶像团体、成员昵称与应援词建立术语表，翻译与识别上下文会自动应用。

---

## 实测性能参考

以下数据来自真实 Windows 硬件基准实测（环境：Windows 11 Pro Build 26200、AMD Ryzen 7 9800X3D、64 GB RAM、NVIDIA GeForce RTX 4070 Ti SUPER / Vulkan 1.4.357、160 Hz 显示器；日语 10 段 MC 样本共 77.11s，单段均值 7.71s）：

| 推理模型 | 计算后端 | 单段解码 P50 (RTF) | VAD 结束 → ASR Final (P50 / P95) | 进程 CPU 均值 | 附加显存峰值 |
| :--- | :--- | :---: | :---: | :---: | :---: |
| `whisper-base-q5_1` (57 MB) | 默认 CPU (AVX2) | 409.5 ms (`0.054`) | 728.1 ms / 747.1 ms | 17.8% | 0 MiB |
| `whisper-base-q5_1` (57 MB) | Vulkan GPU | 48.8 ms (`0.006`) | 384.6 ms / 475.2 ms | 5.8% | +1.56 GiB |
| `whisper-small-q5_1` (181 MB) | 默认 CPU (AVX2) | 1456.3 ms (`0.189`) | 1937.5 ms / 2805.1 ms | 42.5% | 0 MiB |
| `whisper-small-q5_1` (181 MB) | Vulkan GPU | 93.2 ms (`0.012`) | 437.1 ms / 459.0 ms | 0.4% | +3.12 GiB |
| `kotoba-whisper-v2-q5_0` (513 MB) | Vulkan GPU | 123.2 ms (`0.016`) | 445.8 ms / 454.4 ms | 1.4% | +2.86 GiB |

- **本地日语 NLP（`lindera`）**：单句分词与假名对齐 P50 **0.020 ms** / P95 **0.034 ms**。
- **离线 SQLite 词典查词（24,753 词条）**：P50 **0.013 ms** / P95 **0.021 ms**。
- **应用冷启动与空闲占用（默认 CPU 安装版）**：冷启动至主窗可见 **123 ms**；Rust 原生核心空闲 Working Set **57.1 MB**（Private Bytes **20.5 MB**），WebView2 双窗进程树空闲 Working Set **464.3 MB**。
- **静音与伴奏幻觉测试**：在 30 秒纯静音与 30 秒纯合成 BGM 样本上误识别输出均为 **0 条**；实际复杂演唱/人声混响场景下仍可能存在少量误触发，可在设置中微调 VAD 阈值。

---

## 从源码构建

### 前置依赖
- Node.js 20+ 与 pnpm 9+
- Rust 1.82+（`x86_64-pc-windows-msvc`）
- Visual Studio 2022 Build Tools（勾选「使用 C++ 的桌面开发」与 Windows 10/11 SDK）
- CMake 与 64 位 LLVM `libclang.dll`（若未加入系统 `PATH`，需设置环境变量 `LIBCLANG_PATH`）

### 构建命令

```powershell
# 1. 安装前端依赖
pnpm install

# 2. 启动双窗口开发模式
pnpm tauri dev

# 3. 打包默认通用 CPU 兼容版 Windows 安装包（NSIS + MSI，强制可移植 AVX2）
pnpm tauri build
```

### 可选 GPU 加速构建（Vulkan / CUDA）

```powershell
# Vulkan 加速版（推荐用于拥有 NVIDIA / AMD / Intel Vulkan 1.2+ 显卡的用户）
# 需先安装 LunarG Vulkan SDK 并设置 VULKAN_SDK，且建议将 CARGO_TARGET_DIR 设为短路径（如 D:\kt-vk）避免 Windows 260 字符 MAX_PATH 限制
$env:VULKAN_SDK = "C:\VulkanSDK\1.4.x.x"
$env:PATH = "$env:VULKAN_SDK\Bin;$env:PATH"
$env:CARGO_TARGET_DIR = "D:\kt-vk"
pnpm tauri build -- --features asr-vulkan

# CUDA 加速版（仅限已安装 NVIDIA CUDA Toolkit 12+ 的环境）
pnpm tauri build -- --features asr-cuda
```

> 说明：项目 `src-tauri/.cargo/config.toml` 已集成 `cmake/portable-cpu.cmake`，编译 `whisper.cpp` 时强制使用可移植的 `AVX2 + FMA + F16C` 指令集，避免在高阶主机（如支持 AVX-512 的 Ryzen 9000）上编出的二进制在其他 x86-64 机器触发 `STATUS_ILLEGAL_INSTRUCTION`。

---

## 贡献与开源许可

- 欢迎提交 Issue 与 Pull Request，开发规范与检查清单请查阅 [CONTRIBUTING.md](CONTRIBUTING.md)。
- 本项目基于 [MIT License](LICENSE) 开源发布。
