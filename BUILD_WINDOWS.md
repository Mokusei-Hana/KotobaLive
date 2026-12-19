# Windows x64 本地编译

在仓库根目录打开 **PowerShell 7.3+**。已有依赖时直接执行「日常编译」。命令使用当前工作区（含未提交的修改），不会改版本、推送或发布。

## 日常编译

要测试官方在线更新，请先按下方「更新和 CUDA」设置公钥。只测安装、卸载或本地字幕可直接复制整段。

```powershell
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$env:LIBCLANG_PATH = (Resolve-Path src-tauri/target/build-deps/clang/native).Path
$env:BINDGEN_EXTRA_CLANG_ARGS = '-fms-compatibility'

node node_modules/@tauri-apps/cli/tauri.js build --bundles nsis --config '{"build":{"beforeBuildCommand":"npm run build"}}'
python scripts/package.py app
Get-ChildItem src-tauri/target/packages/KotobaLive_*_x64-* |
    Sort-Object LastWriteTime -Descending | Select-Object -First 2 Name, Length, LastWriteTime
```

这条 Tauri 命令使用项目内的 CLI，临时让 npm 执行已有的前端构建脚本（类型检查和 Vite 打包），再编译 Rust Release 并生成 NSIS。无需修改配置文件。pnpm 正常时也可以把这一行换成 `pnpm tauri build --bundles nsis`。

在 **`src-tauri/target/packages/`** 找到本次版本的文件。同版本重新打包会覆盖同名产物，旧版本仍可能在目录中。

| 文件 | 用途 |
| --- | --- |
| `KotobaLive_<版本>_x64-setup.exe` | 当前用户安装，包含 NSIS 卸载钩子 |
| `KotobaLive_<版本>_x64-portable.zip` | 解压整个文件夹，保留 portable 标记、运行库和 Uninstall.ps1 |
| `SHA256SUMS.txt` | 本次两个包的校验值 |

测试卸载请用独立目录。旧安装先用新 setup 覆盖安装，应用内升级不会替换原卸载器。普通卸载保留数据，完全卸载会删除模型和学习记录。安装版共享当前 Windows 用户的应用数据，**改安装路径不能隔离数据**。测试完全卸载建议使用独立 Windows 账户或虚拟机。便携版右键 Uninstall.ps1 选择「使用 PowerShell 运行」。详见 [更新与卸载说明](UPDATES.md)。

## 首次准备

- 使用 Windows x64，准备 Node.js 22（含 npm）、pnpm 10、Python 3.11+、Rust stable MSVC x64、CMake 和 Visual Studio 2022 Build Tools。勾选「使用 C++ 的桌面开发」、Windows SDK 和 x64 VC++ 可再发行运行库。首次构建需要联网下载依赖和 NSIS 工具。
- 在仓库根目录运行下列命令。内置词典已随仓库提供，VC++ DLL 由 build.rs 自动复制。

```powershell
node --version
python --version
rustc -vV
cmake --version
pnpm install --frozen-lockfile
python -m pip install --target src-tauri/target/build-deps libclang==18.1.1
```

如果 pnpm 启动器找不到 pnpm.exe，安装依赖这一步可换成 `npx --yes pnpm@10 install --frozen-lockfile`。已有 node_modules 且锁文件未变时可跳过依赖安装。清空 target 后需重新准备 libclang 和可选的 CUDA 绑定。

## 更新和 CUDA

**更新验签**。有仓库变量读取权限且已登录 GitHub CLI 时，在日常编译前于同一窗口执行以下命令。也可直接将维护者提供的 64 位十六进制公钥赋给同名环境变量。无需私钥。

```powershell
$key = gh variable get KOTOBA_UPDATE_PUBLIC_KEY --repo Mokusei-Hana/KotobaLive
if ($LASTEXITCODE -ne 0 -or $key -cnotmatch '^[0-9a-f]{64}$') { throw '无法读取更新公钥' }
$env:KOTOBA_UPDATE_PUBLIC_KEY = $key
```

**CUDA 组件**。普通 CPU 构建无需 CUDA Toolkit。已有匹配的 `src-tauri/target/cuda-pin.txt` 时可直接复用。若希望应用能识别官方 CUDA 组件，请将对应版本的原始组件包放入 packages 并在编译主程序前执行以下命令。

```powershell
$cuda = (Get-Content src-tauri/cuda-version.txt -Raw).Trim()
Get-Item "src-tauri/target/packages/KotobaLive_CUDA_${cuda}_x64.tar.xz"
python scripts/package.py pin
```

pin 记录版本、摘要和大小。自行构建的组件包可能与官方包摘要不同。需要自己编译 CUDA worker 时，参考 [README 的 GPU 构建步骤](README_ZH.md#开发者本地构建)，运行 package.py cuda 后再执行日常编译。

## 常见问题

- **whisper-rs-sys 报 E0080、whisper_full_params 大小溢出**。确认已使用上方固定版本的 libclang 和兼容参数，并取消当前窗口的 `WHISPER_DONT_GENERATE_BINDINGS`。可执行 `Remove-Item Env:WHISPER_DONT_GENERATE_BINDINGS -ErrorAction SilentlyContinue`。若仍复用错误绑定，执行 `cargo clean --manifest-path src-tauri/Cargo.toml -p whisper-rs-sys` 后重编。
- **找不到 Microsoft.VC*.CRT**。在 Visual Studio Installer 补齐 C++ 工具和运行库，重开 x64 Developer PowerShell。
- **访问被拒绝或文件占用**。退出从 target 运行的应用、更新器或安装程序，确认项目目录可写。打包失败时不要使用目录中遗留的旧包。
- **只改了界面或 Rust 代码**。仍执行完整的日常编译。单独执行 tauri bundle 会复用现有二进制，单独执行 package.py app 只整理已有产物。
