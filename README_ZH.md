<div align="center">

# KotobaLive

**面向 Windows 的开源 AI 实时日语字幕与沉浸式语言学习桌面应用**

*基于 Tauri v2 + Rust + React 19 构建 —— 专为观看日本偶像演出直播、番剧视频与无边框全屏游戏设计，兼顾低延迟实时双语字幕与自然积累日语表达。*

[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4?style=flat-square&logo=windows)](https://github.com/Mokusei-Hana/KotobaLive/releases)
[![Tauri](https://img.shields.io/badge/Tauri-v2-24C8DB?style=flat-square&logo=tauri&logoColor=white)](https://v2.tauri.app/)
[![Release](https://img.shields.io/github/v/release/Mokusei-Hana/KotobaLive?style=flat-square&color=e87aa4)](https://github.com/Mokusei-Hana/KotobaLive/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/Mokusei-Hana/KotobaLive/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/Mokusei-Hana/KotobaLive/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/License-MIT-2eb89c?style=flat-square)](LICENSE)

[English](README.md) | 简体中文

<br />

<img src="assets/hero-overlay.png" alt="KotobaLive 深色悬浮字幕窗：双语字幕、精准汉字假名与点词查词浮层" width="920" />

</div>

---

## 核心特性

- **三源低延迟音频捕获（Windows WASAPI）**
  - **单应用进程环回（Process Loopback）**：仅捕获指定浏览器、播放器或游戏进程树的音频，彻底隔离系统通知与其他软件杂音，自动聚合 Chromium / Electron 音频子进程至主应用 PID。
  - **整机输出环回 & 麦克风输入**：支持单应用 / 整机 / 麦克风三源自由切换，统一重采样至 `16 kHz / mono / f32` 并提供实时音频电平监测。
- **本地多后端 Whisper + 云端流式双轨 ASR**
  - **本地离线识别（Silero VAD V5 + `whisper.cpp`）**：支持 **CUDA / Vulkan / CPU** 多计算后端与无 GPU 零崩溃回退，内置 Silero VAD V5 端点检测与日语静音/伴奏幻觉缓解；集成应用内模型管理器，支持断点续传下载 `Kotoba-Whisper v2 (Q5_0 / Q8_0)`、`Whisper Small`、`Whisper Base` 或导入自定义 GGML 模型。
  - **云端流式识别**：原生支持 **Deepgram Nova-3**（WebSocket 实时流式 + Keyterms 术语提示）与 **OpenAI 兼容转录接口**（OpenAI / Groq / SiliconFlow 等）。
- **OpenAI-Compatible 双模型翻译与 AI 语境解析**
  - 统一管理多服务商端点池（DeepSeek、OpenAI、OpenRouter、本地 Ollama / LM Studio / SakuraLLM），分别独立配置「**实时字幕翻译模型**」（SSE 流式首字 + 多句滑动上下文 + 术语表注入）与「**AI 语境解析模型**」。
  - **场景预设与自定义术语库**：内置「偶像直播」「语言学习」「视频 / 番剧」「游戏游玩」四套预设并支持自定义，采用“全局默认 + 场景按需覆写”机制，一键联动音源、字幕样式、翻译服务商/模型、专属 Prompt 与偶像团体/主播术语库。
- **8 组日系推色与浅 / 深色跨窗同步**
  - 内置 `纯白 (shiro)`、`樱霞粉 (sakura)`、`薄荷青 (mint)`、`藤花紫 (fuji)`、`琉璃蓝 (ruri)`、`琥珀橙 (kohaku)`、`向日葵金 (himawari)`、`素墨灰 (sumi)` 8 组 OKLCH 推色与自由取色 HEX（含 WCAG AA 对比度护栏与 `shiro` 双模式特化），浅色 / 深色 / 跟随系统在主控台与悬浮窗实时同步。
- **精准汉字 `<ruby>` 假名标注 & 离线 / Yomitan 词典**
  - 基于纯 Rust `lindera`（IPADIC）实现微秒级日语分词、活用原型还原（lemma）与汉字-送假名精准对齐，绝不把假名误标到送假名上。
  - 首次启动自动构建独立 SQLite 词典库（内置约 24,753 条基础日汉词条，毫秒级离线检索），支持直接导入 **Yomitan `.zip`** 词典包并结合当前台词触发 AI 语境拆解。
- **零注入安全悬浮窗（兼容无边框全屏游戏）**
  - 采用标准 Win32 透明置顶窗（`WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT`），**不注入目标进程，不做任何 DirectX / OpenGL Hook**，兼容浏览器全屏直播与无边框窗口化全屏游戏，降低触发反作弊检测风险。
  - **30 Hz 智能悬停穿透**：空白区自动点击穿透，指针移入字幕区自动解除穿透并冻结滚动以供点词查词，移开恢复穿透；配合全局快捷键（`Alt+Shift+O` 显隐、`Alt+Shift+L` 锁定穿透、`Alt+Shift+R` 启停捕获）与系统托盘常驻。
- **回顾历史与 FSRS / AnkiConnect 学习闭环**
  - 自动归档会话字幕时间轴与轻量化 IMA-ADPCM 原句音频切片（可配 LRU 磁盘配额），支持全文检索、原声回放与 **SRT / Markdown** 导出。
  - 查词一键收藏生词及原句语境与永久原声，内置开源 **FSRS** 间隔重复闪卡复习，并支持 **AnkiConnect** 一键制卡与 **TSV** 导出。

---

## 界面预览

### 浅色樱霞粉 (`sakura`) vs 深色纯白 (`shiro`) 视觉对比
主控台采用克制轻巧的无侧栏布局，支持一键收折伴随条，浅/深色与 8 组推色在主控台与悬浮窗之间实时联动。

<img src="assets/themes-accent.png" alt="浅色樱霞粉与深色纯白主题下的实时会话台对比" width="920" />

### 场景预设与偶像团 / 主播自定义术语库
按团体、主播或作品分组管理成员名、昵称、应援 Call 与直播梗，自动注入本地/云端 ASR 提示与实时翻译上下文。

<img src="assets/presets-glossary.png" alt="场景预设与自定义术语库管理页面" width="920" />

### 回顾中心与 FSRS 闪卡复习闭环
沉浸式静谧闪卡界面，还原原句词形、直播语境、原声回放与 AI 笔记，按 `Space` 翻面、`1–4` 键按 FSRS 遗忘曲线科学调度复习。

<img src="assets/review-fsrs.png" alt="回顾中心 FSRS 闪卡复习界面" width="920" />

---

## 下载与安装

[正式版下载](https://github.com/Mokusei-Hana/KotobaLive/releases/latest) · [Beta 下载](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases?q=beta+-delta+-updates) · [CUDA 组件](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases?q=cuda-v) · [本地媒体组件](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases/tag/pack-media-v1.0.0) · [模型与可选包](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases)

选择版本页的安装包或便携 ZIP，用同页的 `SHA256SUMS.txt` 校验。Beta 请选择 `vX.Y.Z-beta.N`。以 `updates-`、`delta-` 开头的页面仅供自动更新使用。

**旧版迁移**　v0.1.3-beta.1 至 beta.3 使用旧更新地址，请手动安装 [beta.4](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases/tag/v0.1.3-beta.4) 或更高版本。便携版请完全退出后替换程序文件，保留原有 `data` 目录。随后可在「设置 → 系统与更新」选择 Beta 通道。

| 版本类型 | 发布产物 | 硬件与驱动要求 | 数据与模型存储位置 | 适用场景 |
| :--- | :--- | :--- | :--- | :--- |
| **安装版（NSIS）** | `KotobaLive_<版本>_x64-setup.exe` | 所有 Windows 10/11 (x64 AVX2) 电脑，**无显卡要求** | `%APPDATA%\com.kotobalive.app\` | 日常桌面开箱即用，自动创建开始菜单快捷方式，当前用户安装无需管理员权限 |
| **便携版（`.zip`）** | `KotobaLive_<版本>_x64-portable.zip` | 所有 Windows 10/11 (x64 AVX2) 电脑，**无显卡要求** | `<程序目录>\data\`（含 `config.json`、`app.db`、`dictionaries.db`、`models/`、`audio_cache/` 与 `webview2/`） | 任意电脑解压即用、不写系统用户目录、适合 U 盘/移动硬盘或整目录打包迁移 |
| CUDA 组件 | `KotobaLive_CUDA_<组件版本>_x64.tar.xz` | NVIDIA 计算能力 ≥ 7.5，兼容 CUDA 12.6 的驱动 | 数据目录下的 `components/` | 两种主程序共用同一个下载包，无需 Toolkit |
| 本地媒体组件 | `KotobaLive_Media_1.0.0_x64.tar.xz` | Windows x64，生成字幕另需本地 Whisper 模型 | 数据目录下的 `components/media/` | 离线播放本地音视频、切换音轨、生成和导出字幕 |

**本地媒体（从 beta.4 起可选）**　首次引导或「设置 → 系统与更新」中打开开关，后台会下载约 39.2 MiB 的 FFmpeg、FFprobe 和 libmpv，自动校验并安装。安装期间仍可使用实时字幕。组件就绪后才会显示「本地媒体」入口。

在同一处可暂停、续传、更换下载网络、重试、检查并更新或修复。禁用会保留组件，卸载仅清理组件文件，保留原片、字幕、任务历史、模型和配置。若提示待重启，请从托盘完全退出后重新打开。

首次引导或「语音识别 → 本地」中选择 CUDA 即可下载、校验并安装，也可直接导入完整的 `.tar.xz` 文件。升级便携版时保留 `data` 目录即可复用组件。GitHub 下载支持直连、镜像前缀、系统代理及 HTTP/SOCKS5 代理。程序更新下载后请与官方校验值核对，再手动运行或解压。

> **便携模式机制**：启动时自动检测 `KotobaLive.exe` 同级目录是否存在 `portable` 或 `portable.txt` 标记文件（便携版压缩包均已内置空 `portable` 文件）。你随时可以在「**设置 → 系统与更新**」中查看当前运行模式（安装版 / 便携版）与实际数据目录路径。

> **WebView2 运行时说明**：Windows 11 与常规 Windows 10 均已自带 Microsoft Edge WebView2 Runtime。NSIS 安装包已集成自动引导器；若在精简版系统上直接运行便携版提示缺少 WebView2，可前往微软官方页面下载安装 [Microsoft Edge WebView2 Evergreen Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/)。

---

## 系统要求与已知边界

| 项目 | 要求 / 说明 |
| :--- | :--- |
| **操作系统** | Windows 11 (64-bit) / Windows 10 22H2 (64-bit) |
| **处理器** | 支持 `AVX2 + FMA + F16C` 指令集的 x86-64 处理器（2014 年后主流 Intel / AMD CPU） |
| **单应用进程捕获** | 需 **Windows 10 Build ≥ 20348** 或 **Windows 11**。消费版 Windows 10 22H2（Build 19045）低于该版本，应用会自动探测并在用户确认后降级为**整机输出环回**（麦克风模式全版本可用）。 |
| **全屏与反作弊边界** | 仅使用标准 Windows DWM 透明置顶窗口，**不进行 DLL 注入或 DirectX / OpenGL Hook**。支持浏览器全屏直播与**无边框窗口化全屏（Borderless Fullscreen）**游戏；独占全屏请切为无边框全屏。虽无进程注入行为，仍不作绝对反作弊兼容性承诺，游玩强内核级反作弊竞技网游前请自行确认策略。 |
| **首次开箱轻引导** | 首次启动自动弹出可跳过的 **3 步开箱轻引导**，依次完成语音识别方式（本地模型/云端）、可选翻译 API 与音源/悬浮窗配置，随时可在「设置 → 系统与更新」重跑。 |

### 实测性能摘要（Release 构建）

测试环境：Windows 11 Pro Build 26200、AMD Ryzen 7 9800X3D、64 GB RAM、NVIDIA RTX 4070 Ti SUPER（Vulkan 1.4.357）、160 Hz 显示器；10 段日语偶像 MC 样本（共 77.11 s，均值 7.71 s）：

| 本地模型 | 计算后端 | 单段解码 P50 (RTF) | VAD 结束 → Final (P50 / P95) | 进程 CPU 均值 | 附加显存峰值 |
| :--- | :--- | :---: | :---: | :---: | :---: |
| `whisper-base-q5_1` (57 MB) | 通用 CPU (AVX2) | 409.5 ms (`0.054`) | 728.1 / 747.1 ms | 17.8% | 0 MiB |
| `whisper-base-q5_1` (57 MB) | Vulkan GPU | 48.8 ms (`0.006`) | 384.6 / 475.2 ms | 5.8% | +1.56 GiB |
| `whisper-small-q5_1` (181 MB) | Vulkan GPU | 93.2 ms (`0.012`) | 437.1 / 459.0 ms | 0.4% | +3.12 GiB |
| `kotoba-whisper-v2-q5_0` (513 MB) | Vulkan GPU | 123.2 ms (`0.016`) | 445.8 / 454.4 ms | 1.4% | +2.86 GiB |

- **本地日语 NLP（`lindera`）**：P50 **0.020 ms** / P95 **0.034 ms**。
- **离线 SQLite 词典查词（24,753 词条）**：P50 **0.013 ms** / P95 **0.021 ms**。
- **冷启动与帧率共存（默认 CPU 发布版）**：主窗冷启动可见 **123 ms**，Rust 主进程空闲 Working Set **57.1 MB**（Private Bytes **20.5 MB**）；160 Hz 悬浮窗活跃置顶合成帧率 **160.0 FPS**（零掉帧）。
- 安装版和便携版均可独立运行 CPU 推理。Vulkan 仍可通过 `--features asr-vulkan` 源码构建。

---

## 快速开始与本地构建

### 下载发布版
1. 在 [正式版下载页](https://github.com/Mokusei-Hana/KotobaLive/releases/latest) 下载安装版或便携版。
2. 启动后跟随 **3 步开箱轻引导**（随时可跳过）配置识别与翻译。
3. 在「预设与术语」中添加常看偶像团/主播的专有名词，回到「实时」页选择浏览器或游戏音频源即可开播。

### 开发者本地构建

需要生成 Windows 安装包和便携包时，请参阅 [Windows 本地编译指南](BUILD_WINDOWS.md)，其中包含可直接复制的 PowerShell 命令、更新公钥与 CUDA 组件配置。

**环境要求**：
- Node.js 20+ 与 pnpm 9+
- Rust 1.82+（`x86_64-pc-windows-msvc`）
- Visual Studio 2022 Build Tools（勾选「使用 C++ 的桌面开发」与 Windows 10/11 SDK）
- CMake 与 64 位 LLVM `libclang.dll`（若不在系统 `PATH` 中，请设置环境变量 `LIBCLANG_PATH`）

```powershell
# 1. 安装前端依赖
pnpm install

# 2. 启动双窗口开发模式（主控台 + 悬浮字幕窗）
pnpm tauri dev

# 3. 打包通用可移植 AVX2 Windows 安装包（NSIS + MSI）
pnpm tauri build
```

**可选 GPU 加速构建（Vulkan / CUDA）**：

```powershell
# Vulkan 加速版（NVIDIA / AMD / Intel 支持 Vulkan 1.2+ 显卡；需安装 LunarG Vulkan SDK）
$env:VULKAN_SDK = "C:\VulkanSDK\1.4.x.x"
$env:PATH = "$env:VULKAN_SDK\Bin;$env:PATH"
pnpm tauri build --features asr-vulkan

# CUDA component (CUDA Toolkit 12.6, Python 3.11+, MSVC x64, Ninja)
$env:CMAKE_CUDA_ARCHITECTURES = "75;80;86;89"
$env:CMAKE_GENERATOR = "Ninja"
$env:CMAKE_CUDA_FLAGS = "-allow-unsupported-compiler -Xcompiler=/utf-8"
cd src-tauri
cargo build --locked --release --example cuda_worker --features asr-cuda
cd ..
python scripts/package.py cuda
pnpm tauri build --bundles nsis
python scripts/package.py app
```

> `src-tauri/.cargo/config.toml` 已自动引入 `cmake/portable-cpu.cmake`，将 `whisper.cpp` CPU 指令集锁定为可移植的 `AVX2 + FMA + F16C`，避免在支持 AVX-512 的机器上编译出的程序在其他消费级 CPU 触发 `STATUS_ILLEGAL_INSTRUCTION`。

---

## 致谢与开源协议

衷心感谢以下优秀的上游开源项目与生态社区：

- [Tauri v2](https://v2.tauri.app/) — 轻量跨平台原生桌面框架
- [whisper.cpp](https://github.com/ggml-org/whisper.cpp) & [whisper-rs](https://github.com/tazz4843/whisper-rs) — 高性能本地 Whisper 推理引擎
- [Kotoba-Whisper](https://huggingface.co/kotoba-tech) — 面向日语口语优化的蒸馏 Whisper 模型
- [Silero VAD](https://github.com/snakers4/silero-vad) — 轻量高精度 CPU 语音端点检测
- [lindera](https://github.com/lindera/lindera) — 纯 Rust 日语形态素解析器（IPADIC）
- [rs-fsrs](https://github.com/open-spaced-repetition/rs-fsrs) — Rust 开源 FSRS 间隔重复算法库
- [Yomitan](https://github.com/themoeway/yomitan) 与 [AnkiConnect](https://foosoft.net/projects/anki-connect/) — 日语词典与记忆曲线生态
- [JMdict (EDRDG)](https://www.edrdg.org/wiki/index.php/JMdict-EDICT_Dictionary_Project)（经由 [scriptin/jmdict-simplified](https://github.com/scriptin/jmdict-simplified)）与 [Wiktionary](https://www.wiktionary.org/) / [Kaikki.org](https://kaikki.org/)（经由 [yomidevs/wiktionary-to-yomitan](https://github.com/yomidevs/wiktionary-to-yomitan)）— 内置基础词库上游数据来源

欢迎提交 Issue 与 Pull Request，贡献指南请阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。
KotobaLive 源代码基于 [MIT License](LICENSE) 开源发布。
内置离线词典数据（`src-tauri/resources/builtin_dict.jsonl.gz`）衍生自 EDRDG JMdict 与 Wiktionary（`kty-ja-zh`），依据 [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) 协议分发；完整署名与修改说明见 [BUILTIN_DICT_LICENSE.md](src-tauri/resources/BUILTIN_DICT_LICENSE.md)。
