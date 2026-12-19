# KotobaLive Windows x64 更新协议

面向 Gemini 的接入说明。Rust 模块 `src-tauri/src/update` 管理任务、策略和持久化。任何窗口都只需订阅事件和调用命令，不需要实现下载、验签、文件操作、定时器或进程控制。界面尚未接入。

## Windows 卸载

安装版从 Windows「已安装的应用」或安装目录的 uninstall.exe 卸载。默认保留用户数据，勾选删除应用数据并再次确认后才执行完全卸载。便携版右键 Uninstall.ps1，选择「使用 PowerShell 运行」，按提示选择保留或删除数据。完全卸载包含模型、CUDA、媒体组件、配置、学习记录和缓存。请先退出程序并等待更新完成。

NSIS 和便携包共用 src-tauri/windows/Uninstall.ps1。更新器只替换签名清单中的文件，不替换卸载器。旧安装需要用新版安装包覆盖安装一次才能更新卸载逻辑，旧便携包可从新版便携包复制该脚本。清理时保留无法识别的更新文件，若存在 journal.json，须先启动应用完成回滚。

## Tauri v2 契约

所有命令通过 `invoke` 调用。参数用 camelCase，返回结构和事件字段用 snake_case。除 `update_status` 返回快照外，其他命令返回 `Promise<void>`。失败沿用项目 `{code:string, message:string}`，包括 INVALID_INPUT、IO_ERROR、JSON_ERROR、ASR_ERROR。互斥、字幕运行等前置条件拒绝时保留已有状态，直接展示调用错误。检查、下载失败另有 failed 事件。不要解析中文错误来决定是否强制重启。

| 命令 | 参数 | 语义 |
| --- | --- | --- |
| update_status | 无 | 获取进程内最新快照，启动时已恢复未应用计划 |
| update_configure | `{channel:"stable"或"beta", automatic:boolean}` | 持久化到当前数据目录 updates.json。换通道清除原计划，再调用检查。任务执行中拒绝修改 |
| update_check | 无 | 手动拉取、验签、比较文件。已有待处理计划需先应用或取消 |
| update_download | `{components?:string[], allowDowngrade?:boolean}` | 默认 ["app"]，含主程序、VC 运行库及随附资源。也可指定 "cuda"、预设模型文件名或资源名。组合用 ["app","cuda"]。只下载有变化的选项。CUDA 版本不兼容时需包含 app |
| update_defer | 无 | 保留已验证计划，恢复后为 deferred。下次仍须用户主动确认重启 |
| update_restart | 无 | 只接受有效待处理计划。互斥检查音频与 ASR 启动、运行状态，启动独立进程并走应用正常退出流程。WebView 可能先于 Promise 结束 |
| update_discard | 无 | 撤销计划并重置状态，不中断进行中的传输。已缓存的内容可复用 |

兼容旧 `component_action("update")` 调用，改走签名检查及主包暂存。新接入使用上表命令。下载使用现有全局配置 `github`，支持 `{mode:"direct"}`、`{mode:"system"}`、`{mode:"mirror",url:"https://mirror.example"}` 和 `{mode:"proxy",url:"http://127.0.0.1:7890"}`。镜像前缀后拼接完整 GitHub URL。失败后重新调用下载，复用 ModelManager 的 .part、Range 和响应验证逻辑。代理凭据不进入事件。

### 状态及事件

`update:state` 的 payload 与 `update_status` 相同。先监听再取快照，窗口销毁时解除监听。下载进度是当前文件的字节数，切换文件和完整包重试时会重置。notes 为发布文本，按非可信文本渲染。

```ts
type Channel = "stable" | "beta"
type Phase = "idle" | "checking" | "feed_unavailable" | "current" | "available" | "downloading"
  | "ready" | "deferred" | "restarting" | "applied" | "rolled_back" | "failed"
type Asset = {
  kind: "app" | "resource" | "model" | "cuda"
  name: string
  version: string
  asset: string
  tag: string | null
  sha256: string
  size: number
}
type UpdateStatus = {
  phase: Phase
  settings: { channel: Channel, automatic: boolean, sequence: [number, number] }
  portable: boolean
  configured: boolean
  current: string
  target: string | null
  notes: string
  changes: Asset[]
  file: string
  downloaded: number
  total: number
  fallback: boolean
  message: string
}
```

- idle 表示未检查，configured 为 false 时该构建没有发布公钥，禁用在线更新。默认 Stable，自动检查开启。有公钥时启动 20 秒后及之后每 24 小时检查一次。自动路径只暂存主包及随附资源，不主动重启、不自动下载模型或 CUDA、不自动降级。
- checking 后进入 current、available、feed_unavailable 或 failed。current 表示没有可应用变更。available 的 changes 包含可选项，未安装的可选组件也可能在内。target 是通道公布的版本，比较时使用 SemVer。
- 通道清单返回 404 时进入 feed_unavailable，保留所选通道和当前安装版本，展示 message 并允许重试。清单可能尚未发布或镜像尚未同步。只有获取并验证签名清单后才能升级或回退。
- downloading 的 fallback 表示正在使用或已使用完整包。ready、deferred 时 changes 为所选文件。仅文档与许可证允许直接进入 applied。其他情况只有用户选择重启才进入 restarting。字幕正在启动或运行时禁止更新重启，保留待处理任务，不能代替用户停止字幕。
- 新程序初始化成功后为 applied。替换或启动失败后旧程序报告 rolled_back，message 提供原因。检查或下载 failed 可重试，失效计划可 discard 后重查。

### 调用示例

```ts
import { invoke } from "@tauri-apps/api/core"
import { listen } from "@tauri-apps/api/event"

async function observe(set: (s: UpdateStatus) => void) {
  const off = await listen<UpdateStatus>("update:state", e => set(e.payload))
  set(await invoke<UpdateStatus>("update_status"))
  return off
}

async function checkChannel(channel: Channel, automatic: boolean) {
  await invoke("update_configure", { channel, automatic })
  await invoke("update_check")
  return invoke<UpdateStatus>("update_status")
}

// 由用户的独立操作触发，回退只在用户明确同意后传 true
const stage = (components = ["app"], allowDowngrade = false) =>
  invoke("update_download", { components, allowDowngrade })
const later = () => invoke("update_defer")
const restartNow = () => invoke("update_restart")
const discard = () => invoke("update_discard")
```

示例流程为 `checkChannel("beta", true)`，查看 notes，调用 `stage()` 或 `stage(["app","cuda"])`。回到正式版时调用 `checkChannel("stable", true)`，若当前为较新的 Beta，确认后调用 `stage(["app"], true)`。只允许预发布版回到 Stable 时降级。选好 later 或 restartNow，调用失败捕获错误再刷新快照。切换通道本身不会替换任何文件。

## 发布与运维

1. 按 [贡献规范](CONTRIBUTING.md) 在 beta 或 main 准备版本。首次启用需由维护者离线生成 Ed25519 密钥对，妥善备份私钥。GitHub Actions 的仓库变量 `KOTOBA_UPDATE_PUBLIC_KEY` 填 32 字节原始公钥的小写十六进制，Secret `KOTOBA_UPDATE_PRIVATE_KEY` 填完整 PKCS#8 PEM 多行私钥。私钥只传给密钥配对检查和签名步骤。限制标签推送权限。公钥会编译进应用，换钥前须安排旧钥签署的过渡版本。旧版没有此协议时须先手动安装一次。
2. 在主仓库添加 Actions Secret `KOTOBA_RESOURCES_TOKEN`，使用只授权 [KotobaLive-Resources](https://github.com/Mokusei-Hana/KotobaLive-Resources) 的细粒度令牌，授予 Contents 读写。主仓库使用内置令牌。手动运行 Release Windows 时勾选 `check_only` 检查密钥配对和仓库访问，不构建、不发布。未勾选时仅试打包。推送应用标签时先校验凭据、分支头和版本，构建后签名。保持原工作流文件名以延续序号。

   | 主仓库标签或触发条件 | 发布位置 | 附件 |
   | --- | --- | --- |
   | main 上的 `vX.Y.Z` | 主仓库 Latest | 安装包、便携 ZIP、SHA256SUMS.txt |
   | beta 上的 `vX.Y.Z-beta.N` | 资源仓库同名预发布 | 安装包、便携 ZIP、SHA256SUMS.txt |
   | 每次应用发布 | 资源仓库 `delta-v<version>` | 文件级增量与原始签名清单 |
   | 整包及增量就绪后 | 资源仓库 `updates-stable` 或 `updates-beta` | 对应通道的 feed.json |
   | 首次构建某个 CUDA 版本 | 资源仓库 `cuda-vX.Y.Z` | CUDA 归档与 SHA256SUMS.txt |
   | `pack-media-vX.Y.Z` | 资源仓库同名预发布和 `updates-media` | Windows x64 运行包、对应源码包、校验值和签名清单。更新页仅托管 feed.json |
   | `asr-<id>-vX.Y.Z` 或其他 `pack-<id>-vX.Y.Z` | 资源仓库同名预发布 | 独立模型或可选包与 SHA256SUMS.txt |

   两仓库的 Git 历史独立。源码标签始终留在主仓库，跨仓库创建 Release 时，`--target main` 指向资源仓库自己的默认分支，分发标签不引用主仓库的源码提交。仅通道指针允许覆盖。若重试时已有应用版本，复用对应增量页的原签名清单。

3. 客户端从资源仓库读取 `releases/download/updates-<channel>/feed.json`。外层为 `{payload:string,signature:string}`，签名覆盖 payload 原始 UTF-8 字节，签名为十六进制 Ed25519。内部为 `{channel,sequence,version,notes,delta_tag?,files:Asset[],full:Asset}`。可选的 `delta_tag` 仅用于主程序和资源的增量文件，值为 `delta-v<version>`。旧清单缺少该字段时沿用主版本页。sequence 取工作流 run number，各通道分别记住最大值，重建工作流时须保持单调递增。notes 优先读取 `releases/<version>.md`，缺省为提交标题。各文件使用长度和 SHA-256 验证。签名针对清单和其中绑定的内容，不提供 Windows Authenticode 证书。
4. CUDA 版本由 `src-tauri/cuda-version.txt` 指定。同版本复用已发布归档，摘要绑定到主程序。ASR 与可选包分别在 `scripts/update-models.json` 和 `scripts/optional-packs.json` 维护数组，每个文件只保留一个当前版本。每条记录填写 `name`（模型须匹配预设文件名）、`version`（X.Y.Z）、`tag`（见表，id 使用小写字母、数字和短横线）、`url`（可公开再分发的 HTTPS 源）、`size`（字节）、`sha256`（小写）和 `notes`（来源、授权和使用说明）。先推资源标签并核对附件，再发引用它的应用。已登记的模型在官方源模式下优先走资源仓库，失败后沿用 Hugging Face 与镜像，自定义源保持不变。空清单保留原下载方式。通用可选包供手动下载。媒体组件使用下述独立构建与安装流程。随附文档按内容摘要独立版本化，安装版略过 README。自定义模型、用户词典及数据库不在更新白名单。

5. 发布前运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked` 和 `node scripts/test-update.mjs`。后者使用临时密钥和模拟新程序，覆盖独立进程替换、启动失败、签名篡改、断电日志恢复。还需用实际签名预发布包在干净 Windows 环境验收安装版和便携版、镜像中断续传、CUDA 设备、字幕运行保护及跨版本数据兼容。

## 本地媒体组件

- 在主仓库 beta 分支维护 [打包脚本](scripts/package-media.sh) 和 [来源及许可说明](scripts/MEDIA-NOTICE.md)。相关变更触发试构建和 Windows 解码、自检。推送独立的 `pack-media-vX.Y.Z` 标签触发 [media.yml](.github/workflows/media.yml)，按相同流程验证后使用应用更新密钥签名，先发布版本，再推进资源仓库 `updates-media/feed.json`。通用可选包工作流排除此标签。
- 签名信封格式与应用相同，载荷含 `kind: "media"`、`version`、`size` 和 `sha256`。应用首次安装所用的版本、体积和摘要取自 [media-runtime.json](src-tauri/media-runtime.json)，更新此文件时应先验签资源仓库的版本清单并复制其载荷。手动「检查并更新」读取独立签名清单，不接受低于内置版本或已安装版本的更新。媒体包不进入应用安装包、便携 ZIP 或应用增量。
- 主窗订阅 `media:component` 后读取 `media_component_status`。快照提供启用状态、已安装和目标版本、下载字节数、阶段、错误、重试动作和重启要求。使用 `media_component_action` 传入 `action`，可选 `enable`、`disable`、`pause`、`resume`、`repair`、`update`、`remove`。只有已启用且已安装时才显示入口。更新和修复失败保留原安装。
- 下载复用 GitHub 网络配置和组件下载器。校验 SHA-256 后解包到临时目录，运行 FFmpeg、FFprobe 并检查 libmpv 接口，成功后切换到数据目录中的 `components/media/current`。播放库已加载或转写尚未退出时，更新和卸载在下次启动完成。卸载保留媒体原件、数据库、模型和用户配置。

## 旧客户端迁移与清理

- 主仓库 v0.1.0 至 v0.1.2 没有签名更新协议，需手动安装支持新地址的版本。原正式版及附件保持不变。迁移时只有 Beta 有签名清单，Stable 在首次正式发布后才可用。
- v0.1.3-beta.1 至 beta.3 固定访问主仓库，需从 [资源仓库](https://github.com/Mokusei-Hana/KotobaLive-Resources/releases/tag/v0.1.3-beta.4) 手动安装 beta.4 或更新版本。安装版覆盖安装，便携版完全退出后替换程序文件并保留 `data`。之后可在设置中选择 Beta 通道。
- 清理仅限主仓库中已核实迁移的 Beta、增量及更新指针 Release。先核对历史版本、发布说明、附件与新客户端更新结果。使用 `gh release delete <tag> --repo Mokusei-Hana/KotobaLive --yes`，保留所有 Git 标签、正式版及其附件，清理后复查源码标签指向和 Latest。

## 替换与恢复边界

- 沿用 portable / portable.txt 标记与当前用户 NSIS 安装路径。程序目录须可写，保留原始可执行文件名。只处理签名白名单，文件级差异下载失败时按确切条目读取完整便携 ZIP，不提取 portable 标记。CUDA、模型与本地媒体运行包各自分发。
- `.kotoba-update` 存储暂存文件、计划及事务日志。当前程序复制为独立 Updater.exe 并带上运行库，等待旧 PID 退出后复核签名、基线和文件。先备份再原子替换，新程序在 Tauri Ready 回报健康，启动退出或 90 秒超时触发回滚。发生中断时下次启动尝试恢复，有必要时可从该目录保留的 Updater.exe 和备份排查。不要在事务中手动删除此目录。
- 健康检查覆盖后端启动，不检测 UI 显示或后续业务异常。回滚范围是受管理的程序和资源文件。发布者必须保证 Beta 与 Stable 的数据库及配置迁移可向后兼容，不得依靠更新器撤销业务数据迁移。应用内替换不会重新运行安装器或重写系统卸载信息。
