# Contributing to KotobaLive

感谢你对 **KotobaLive** 的兴趣与支持！欢迎提交 Bug 报告、功能建议、日语/翻译提示词优化以及代码 Pull Request。

---

## 开发环境要求（Windows 10/11）

1. **Node.js 20+** 与 **pnpm 9+**
2. **Rust 1.82+**（MSVC 工具链：`x86_64-pc-windows-msvc`）
3. **Visual Studio 2022 Build Tools**（勾选「使用 C++ 的桌面开发」与 Windows 10/11 SDK）
4. **CMake** 与 **LLVM / `libclang.dll`**（供 `whisper-rs-sys` 编译 `whisper.cpp` 与生成 FFI 绑定；若不在默认 `PATH` 中，请配置 `LIBCLANG_PATH` 指向包含 64 位 `libclang.dll` 的目录）
5. **可选 GPU 加速构建依赖**：
   - **Vulkan 后端（`--features asr-vulkan`）**：需安装 [LunarG Vulkan SDK](https://vulkan.lunarg.com/) 并设置 `VULKAN_SDK`（包含 `glslc.exe`、`vulkan-1.lib` 与头文件）
   - **CUDA 后端（`--features asr-cuda`）**：需安装 NVIDIA CUDA Toolkit 12+ 并设置 `CUDA_PATH`

---

## 常用开发与检查命令

```powershell
# 安装前端依赖
pnpm install

# 启动双窗口桌面开发模式（main + overlay）
pnpm tauri dev

# 仅启动前端 Vite 预览服务器
pnpm dev

# 前端类型检查与生产构建
pnpm run typecheck
pnpm run build

# Rust 编译、测试与严格 Clippy 检查（建议在 src-tauri 目录下运行以启用 .cargo/config.toml MSVC 优化标志）
cd src-tauri
cargo check
cargo test
cargo clippy --all-targets -- -D warnings

# 打包 Windows NSIS / MSI 安装包（默认通用 CPU 兼容基线）
pnpm tauri build

# 打包启用 Vulkan GPU 加速的版本（需配置 VULKAN_SDK）
pnpm tauri build -- --features asr-vulkan
```

---

## 代码规范与工程原则

- **性能与低干扰优先**：音频捕获、VAD、ASR 与悬浮窗 30Hz 命中检测都应尽量降低 CPU/GPU 占用，避免影响直播视频播放与无边框全屏游戏帧率。
- **拒绝过度设计**：优先复用成熟开源 crate/库，保持代码简洁直观，不引入无意义的样板与过度防御代码。
- **UI 一致性**：所有前端界面必须复用 `src/design-system/` 的语义 CSS 变量、OKLCH 推色引擎与基础原语，严禁散落硬编码色值，同时尊重 `prefers-reduced-motion` 与应用内减弱动画开关。
- **配置向后兼容**：向 `AppConfig` 新增字段时必须提供 `#[serde(default)]` 与合理默认值，保证旧版本用户的 `config.json` 平滑升级。

---

## 提交 Pull Request 前请确认

1. `pnpm run typecheck` 与 `pnpm run build` 无报错。
2. `cargo clippy --all-targets -- -D warnings` 零警告。
3. `cargo test` 全部通过；如改动涉及音频/ASR/翻译/词典/悬浮窗核心逻辑，请补充精简且直击核心行为的测试。
4. PR 描述清晰说明变更动机、复现步骤与实测验证环境（Windows Build 号、硬件与运行方式）。

---

## 许可协议

向本仓库提交贡献即表示你同意你的贡献按照项目根目录的 [MIT License](LICENSE) 发布。
