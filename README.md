<div align="center">

# KotobaLive

**Open-source AI real-time Japanese subtitle & immersive language learning desktop app for Windows.**

*Built with Tauri v2, Rust, and React 19 — crafted for watching Japanese idol livestreams, anime, and borderless-fullscreen games without breaking immersion.*

[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4?style=flat-square&logo=windows)](https://github.com/Mokusei-Hana/KotobaLive/releases)
[![Tauri](https://img.shields.io/badge/Tauri-v2-24C8DB?style=flat-square&logo=tauri&logoColor=white)](https://v2.tauri.app/)
[![Release](https://img.shields.io/github/v/release/Mokusei-Hana/KotobaLive?style=flat-square&color=e87aa4)](https://github.com/Mokusei-Hana/KotobaLive/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/Mokusei-Hana/KotobaLive/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/Mokusei-Hana/KotobaLive/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/License-MIT-2eb89c?style=flat-square)](LICENSE)

English | [简体中文](README_ZH.md)

<br />

<img src="assets/hero-overlay.png" alt="KotobaLive transparent overlay with bilingual subtitles, kanji furigana, and click-to-lookup popover" width="920" />

</div>

---

## Key Features

- **Three-Source Low-Latency Audio Capture (Windows WASAPI)**
  - **Single-App Process Loopback**: Capture audio strictly from a target browser, media player, or game process tree while ignoring system notifications and other apps (automatically aggregates Chromium/Electron audio subprocesses).
  - **System Loopback & Microphone Input**: Switch cleanly among Process Loopback, System Output Loopback, and Microphone (`eCapture`), unified into a `16 kHz / mono / f32` pipeline with live level metering.
- **Hybrid Local & Cloud ASR**
  - **Local Offline Whisper (`whisper.cpp` + Silero VAD V5)**: Built-in Silero VAD V5 endpointing and Japanese silence/BGM hallucination mitigation; supports **CUDA / Vulkan / CPU** backends with zero-crash fallback, plus an in-app model manager with resumable downloads for `Kotoba-Whisper v2 (Q5_0 / Q8_0)`, `Whisper Small`, `Whisper Base`, or custom GGML files.
  - **Cloud Streaming ASR**: Native **Deepgram Nova-3** WebSocket streaming (with Keyterm prompting) and **OpenAI-Compatible** transcription endpoints (OpenAI, Groq, SiliconFlow, etc.).
- **Dual-Role OpenAI-Compatible Translation & AI Context Explain**
  - Manage a shared pool of OpenAI-Compatible endpoints (DeepSeek, OpenAI, OpenRouter, local Ollama / LM Studio / SakuraLLM) with independent models for **Real-Time Subtitle Translation** (SSE streaming + sliding sentence context + Glossary injection) and **Click-to-Lookup AI Context Explanation**.
  - **Scene Presets & Custom Glossaries**: Built-in presets (*Idol Live*, *Language Study*, *Video / Anime*, *Gaming*) with global defaults + optional per-scene overrides for ASR engine, translation provider/model, target language, prompt, and linked idol/streamer glossary profiles.
- **Zero-Injection Smart Overlay & 8 Japanese Oshi Accents**
  - Standard Win32 topmost transparent overlay (`WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT`) — **no DLL injection and no DirectX/OpenGL hooking**, staying compatible with browser fullscreen video and borderless-fullscreen games while avoiding invasive game hooks.
  - **30 Hz Smart Hover Pass-Through**: Clicks pass through empty regions; moving the cursor onto subtitles automatically pauses scrolling for word lookup and resumes pass-through on leave, with global hotkeys (`Alt+Shift+O`, `Alt+Shift+L`, `Alt+Shift+R`) for instant show/hide and click-through lock.
  - **8 Curated Oshi Accent Presets + Custom OKLCH HEX**: `shiro` (Pearl White), `sakura`, `mint`, `fuji`, `ruri`, `kohaku`, `himawari`, `sumi`, synced live across Light / Dark / System modes with WCAG AA contrast guardrails.
- **Accurate Kanji `<ruby>` Furigana & Yomitan Offline Dictionaries**
  - Pure-Rust `lindera` (IPADIC) tokenization, inflection lemmatization, and kanji-okurigana ruby alignment in ~0.02 ms per sentence.
  - Ships with ~24,753 built-in Japanese-Chinese dictionary entries in an isolated SQLite index (`dictionaries.db`), supports importing standard **Yomitan `.zip`** dictionaries, and pairs dictionary hits with streaming AI context breakdown.
- **Review History, Audio Replay & FSRS / AnkiConnect Loop**
  - Persists sessions with full-text search, lightweight IMA-ADPCM per-utterance audio clips (configurable LRU disk quota), and **SRT / Markdown** export.
  - Save any looked-up word with its original sentence and permanent audio clip to the Vocabulary Notebook, review with built-in **FSRS** spaced-repetition flashcards, or push directly to **AnkiConnect** / export **TSV**.

---

## Screenshots

### Light & Dark Themes with 8 Oshi Accent Presets
Real-time workbench comparing **Light · Sakura (`sakura`)** and **Dark · Pearl White (`shiro`)**, synced live with the desktop overlay.

<img src="assets/themes-accent.png" alt="Light Sakura vs Dark Shiro real-time workbench comparison" width="920" />

### Scene Presets & Custom Idol / Streamer Glossaries
Organize member names, nicknames, fan calls, and live slang by group or show — automatically injected into ASR prompting and real-time translation.

<img src="assets/presets-glossary.png" alt="Scene presets and custom idol glossary manager" width="920" />

### Review Center & FSRS Flashcard Loop
Revisit full bilingual transcripts with original audio replay, or study saved vocabulary with FSRS interval scheduling and AnkiConnect sync.

<img src="assets/review-fsrs.png" alt="FSRS flashcard review interface with original context and audio replay" width="920" />

---

## Download & Installation

[Stable](https://github.com/Mokusei-Hana/KotobaLive/releases/latest) · [Beta](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases?q=beta+-delta+-updates) · [CUDA](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases?q=cuda-v) · [Local media](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases/tag/pack-media-v1.0.0) · [Models and optional packages](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases)

Choose the installer or portable ZIP and verify it against `SHA256SUMS.txt` on the same page. For Beta, use a `vX.Y.Z-beta.N` release. The `updates-` and `delta-` pages are for automatic updates only.

**Upgrading from v0.1.3-beta.1 through beta.3** — These versions use the old update endpoint. Install [beta.4](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases/tag/v0.1.3-beta.4) or later manually. For portable installations, exit the app, replace the program files and keep the existing `data` directory. Select Beta in **Settings → System & Updates** for future previews.

| Edition | Download File | Hardware / Driver Requirements | Data & Model Storage | Best For |
| :--- | :--- | :--- | :--- | :--- |
| **Installer (NSIS)** | `KotobaLive_<ver>_x64-setup.exe` | Any Windows 10/11 x64 PC (AVX2), **no GPU required** | `%APPDATA%\com.kotobalive.app\` | Daily desktop use out of the box, Start Menu shortcuts, current-user install (no admin rights required) |
| **Portable (`.zip`)** | `KotobaLive_<ver>_x64-portable.zip` | Any Windows 10/11 x64 PC (AVX2), **no GPU required** | `<app_folder>\data\` (`config.json`, `app.db`, `dictionaries.db`, `models/`, `audio_cache/`, `webview2/`) | Extract-and-run usage on any PC, USB/external drives, self-contained backups |
| CUDA component | `KotobaLive_CUDA_<component-version>_x64.tar.xz` | NVIDIA compute capability ≥ 7.5 and a CUDA 12.6 compatible driver | `components/` under the data directory | Both editions use the same archive. No Toolkit required. |
| Local media | `KotobaLive_Media_1.0.0_x64.tar.xz` | Windows x64. Transcription requires a separate local Whisper model. | `components/media/` under the data directory | Play local files, select audio tracks, generate and export subtitles. |

**Optional local media (beta.4 and later)** — Enable Local Media during onboarding or in **Settings → System & Updates**. KotobaLive downloads, verifies and installs FFmpeg, FFprobe and libmpv in the background (about 39.2 MiB). Live captions remain available. The Local Media tab appears when the component is ready.

Use the same settings to pause, resume, change the download source, retry, update or repair. Disabling keeps the files. Uninstalling removes only the runtime and preserves your videos, subtitles, job history, models and preferences. If prompted to restart, exit from the tray and reopen the app.

Choose CUDA in onboarding or local ASR settings to download, verify and install it. Offline users can import the intact `.tar.xz` file. Keep the portable `data` directory when updating. GitHub downloads support direct access, mirror prefixes, system proxies and HTTP/SOCKS5 proxies. Check the official checksum before manually applying downloaded updates.

> **How Portable Mode works**: KotobaLive checks whether an empty `portable` or `portable.txt` marker file exists next to `KotobaLive.exe`. Portable `.zip` archives include this marker out of the box. You can check the active mode (*Installed* / *Portable*) and exact data directory anytime under **Settings → System & Updates**.

> **WebView2 Runtime**: Windows 11 and modern Windows 10 systems already include Microsoft Edge WebView2 Runtime. The NSIS installers embed the automatic bootstrapper; if a stripped Windows image lacks WebView2 when running a Portable `.zip`, install the official [Microsoft Edge WebView2 Evergreen Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/).

---

## System Requirements & Known Boundaries

| Item | Requirement / Note |
| :--- | :--- |
| **OS** | Windows 11 (64-bit) or Windows 10 22H2 (64-bit) |
| **CPU** | x86-64 CPU with `AVX2 + FMA + F16C` (most Intel/AMD CPUs since 2014) |
| **Single-App Process Loopback** | Requires **Windows 10 Build ≥ 20348** or **Windows 11**. On older Windows 10 builds (e.g., 22H2 Build 19045), KotobaLive detects this automatically and prompts before switching to **System Loopback** or **Microphone**. |
| **Fullscreen & Anti-Cheat** | Uses a standard Win32 DWM topmost transparent window with **zero DLL injection or DirectX/OpenGL hooks**. Works seamlessly over browser fullscreen video and **Borderless Fullscreen** games. Exclusive Fullscreen games bypass DWM compositing — switch the game to Borderless Fullscreen. While no process injection is performed, compatibility with strict kernel-level anti-cheat policies cannot be unconditionally guaranteed. |
| **First-Run Onboarding** | On first launch, a skippable **3-step onboarding flow** walks you through choosing Local/Cloud ASR, configuring an optional OpenAI-Compatible translator, and selecting your audio source + overlay appearance. |

### Reference Benchmarks (Release Build)

Measured on Windows 11 Pro (Build 26200), AMD Ryzen 7 9800X3D, 64 GB RAM, NVIDIA RTX 4070 Ti SUPER (Vulkan 1.4.357), 160 Hz display, using 10 Japanese idol MC clips (77.11 s total, 7.71 s avg):

| Local Model | Backend | Decode P50 (RTF) | VAD End → Final (P50 / P95) | Avg CPU | Peak VRAM Delta |
| :--- | :--- | :---: | :---: | :---: | :---: |
| `whisper-base-q5_1` (57 MB) | Portable CPU (AVX2) | 409.5 ms (`0.054`) | 728.1 / 747.1 ms | 17.8% | 0 MiB |
| `whisper-base-q5_1` (57 MB) | Vulkan GPU | 48.8 ms (`0.006`) | 384.6 / 475.2 ms | 5.8% | +1.56 GiB |
| `whisper-small-q5_1` (181 MB) | Vulkan GPU | 93.2 ms (`0.012`) | 437.1 / 459.0 ms | 0.4% | +3.12 GiB |
| `kotoba-whisper-v2-q5_0` (513 MB) | Vulkan GPU | 123.2 ms (`0.016`) | 445.8 / 454.4 ms | 1.4% | +2.86 GiB |

- **Local Japanese NLP (`lindera`)**: P50 **0.020 ms** / P95 **0.034 ms** per utterance.
- **Offline SQLite Dictionary (24,753 entries)**: P50 **0.013 ms** / P95 **0.021 ms**.
- **Cold Start & Idle Footprint (Default CPU Release)**: Main window visible in **123 ms**; Rust native process idle Working Set **57.1 MB** (Private Bytes **20.5 MB**); zero frame drops on 160 Hz DWM compositing (`160.0 FPS`) with overlay active.
- Both editions can run CPU inference independently. Vulkan is available in source builds via `--features asr-vulkan`.

---

## Quick Start & Building from Source

### Download Prebuilt Release
1. Download the installer or portable ZIP from [the stable release page](https://github.com/Mokusei-Hana/KotobaLive/releases/latest).
2. Launch KotobaLive and complete (or skip) the **3-step onboarding**.
3. Add your favorite idol group / streamer terms under **Presets & Glossary**, pick your browser or game audio source, and start watching.

### Local Development & Build

**Prerequisites**:
- Node.js 20+ & pnpm 9+
- Rust 1.82+ (`x86_64-pc-windows-msvc`)
- Visual Studio 2022 Build Tools (*Desktop development with C++* + Windows 10/11 SDK)
- CMake & 64-bit LLVM `libclang.dll` (set `LIBCLANG_PATH` if not in system `PATH`)

```powershell
# 1. Install frontend dependencies
pnpm install

# 2. Launch dual-window development mode (main + overlay)
pnpm tauri dev

# 3. Build portable-AVX2 Windows installers (NSIS + MSI)
pnpm tauri build
```

**Optional GPU-Accelerated Builds**:

```powershell
# Vulkan GPU acceleration (NVIDIA / AMD / Intel with Vulkan 1.2+ drivers; requires LunarG Vulkan SDK)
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

> `src-tauri/.cargo/config.toml` includes `cmake/portable-cpu.cmake`, locking `whisper.cpp` CPU codegen to portable `AVX2 + FMA + F16C` so binaries built on AVX-512 hosts never crash with `STATUS_ILLEGAL_INSTRUCTION` on consumer CPUs.

---

## Acknowledgements & License

KotobaLive stands on the shoulders of outstanding open-source projects:

- [Tauri v2](https://v2.tauri.app/) — lightweight native desktop shell
- [whisper.cpp](https://github.com/ggml-org/whisper.cpp) & [whisper-rs](https://github.com/tazz4843/whisper-rs) — high-performance local Whisper inference
- [Kotoba-Whisper](https://huggingface.co/kotoba-tech) — Japanese-specialized distilled Whisper models
- [Silero VAD](https://github.com/snakers4/silero-vad) — fast CPU voice activity detection
- [lindera](https://github.com/lindera/lindera) — pure-Rust Japanese morphological analyzer (IPADIC)
- [rs-fsrs](https://github.com/open-spaced-repetition/rs-fsrs) — Free Spaced Repetition Scheduler in Rust
- [Yomitan](https://github.com/themoeway/yomitan) & [AnkiConnect](https://foosoft.net/projects/anki-connect/) — Japanese dictionary & spaced-repetition ecosystem
- [JMdict (EDRDG)](https://www.edrdg.org/wiki/index.php/JMdict-EDICT_Dictionary_Project) (via [scriptin/jmdict-simplified](https://github.com/scriptin/jmdict-simplified)) & [Wiktionary](https://www.wiktionary.org/) / [Kaikki.org](https://kaikki.org/) (via [yomidevs/wiktionary-to-yomitan](https://github.com/yomidevs/wiktionary-to-yomitan)) — upstream Japanese-English/Chinese dictionary datasets

Contributions are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md).
KotobaLive source code is licensed under the [MIT License](LICENSE).
The bundled offline dictionary dataset (`src-tauri/resources/builtin_dict.jsonl.gz`) is derived from EDRDG JMdict and Wiktionary (`kty-ja-zh`) and is distributed under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) — see [BUILTIN_DICT_LICENSE.md](src-tauri/resources/BUILTIN_DICT_LICENSE.md) for full attribution and modification details.
