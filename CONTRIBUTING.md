# Contributing to KotobaLive

感谢你对 **KotobaLive** 的兴趣与支持！欢迎提交 Bug 报告、功能建议、日语/翻译提示词优化以及代码 Pull Request。

---

## 分支与发布流程

- 新功能、优化与常规修复默认直接在 `beta` 分支开发、提交和测试。除非用户明确要求，不另建开发分支。外部贡献的 PR 默认以 `beta` 为目标。
- 在 `beta` 上按需发布 `vX.Y.Z-beta.N` 预发布版，N 从 1 递增。功能积累到可发布的规模后，确认本批功能测试、CI、双通道升级与降级、安装版与便携版、字幕运行保护及失败回滚均通过，再自动发起或复用 `beta` → `main` 的 PR，待必需检查通过后自动合并。条件未满足时继续在 `beta` 积累和验证。
- 合并到 `main` 不自动发布正式版。正式版只从 `main` 发布 `vX.Y.Z`，正式版修复同步回 `beta`。
- 两分支及 PR 均运行 CI。打标签前同步 `package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml` 和 `Cargo.lock` 的版本，补充 `releases/<版本号>.md` 更新日志，并确认当前分支 CI 通过。标签必须指向对应远端分支头。禁止覆盖已发布版本。
- 应用版本标签始终推到本仓库。正式版发布在这里，Beta、签名清单、增量及独立组件发布到 [KotobaLive-Resources](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases)。资源仓库同名标签只标识分发内容，源码以本仓库的标签为准。
- 发布流程、签名配置、回滚约束和前端接口见 [UPDATES.md](UPDATES.md)。推送分支本身不会发布版本。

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
