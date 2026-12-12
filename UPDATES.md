# KotobaLive Windows x64 更新协议

面向 Gemini 的接入说明。Rust 模块 `src-tauri/src/update` 管理任务、策略和持久化。任何窗口都只需订阅事件和调用命令，不需要实现下载、验签、文件操作、定时器或进程控制。界面尚未接入。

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

1. 按 [贡献规范](CONTRIBUTING.md) 在 beta 或 main 准备版本。首次启用需由维护者离线生成 Ed25519 密钥对，妥善备份私钥。GitHub Actions 的仓库变量 `KOTOBA_UPDATE_PUBLIC_KEY` 填 32 字节原始公钥的小写十六进制，Secret `KOTOBA_UPDATE_PRIVATE_KEY` 填完整 PKCS#8 PEM 多行私钥。私钥只传给发布作业签名步骤。限制标签推送权限。公钥会编译进应用，换钥前须安排旧钥签署的过渡版本。旧版没有此协议时须先手动安装一次。
2. 可用 workflow_dispatch 试打包，不发布。标签推送校验分支头、版本与公钥，签名作业校验密钥配对。先将 `delta-*` 和签名清单 `feed.json` 发布到独立的非 Latest 预发布页 `delta-v<version>`，再将安装包、便携 ZIP、CUDA 包和 SHA256SUMS.txt 发布到 `v<version>`。正式版成为 Latest，Beta 标为 prerelease。两个版本页均保留原始附件。最后更新 `updates-stable` 或 `updates-beta` 的 feed.json，仅这两个通道页允许覆盖清单。
3. 客户端读取 `releases/download/updates-<channel>/feed.json`。外层为 `{payload:string,signature:string}`，签名覆盖 payload 原始 UTF-8 字节，签名为十六进制 Ed25519。内部为 `{channel,sequence,version,notes,delta_tag?,files:Asset[],full:Asset}`。可选的 `delta_tag` 仅用于主程序和资源的增量文件，值为 `delta-v<version>`。旧清单缺少该字段时沿用主版本页。v0.1.3-beta.1 客户端会忽略此字段，首次升级遇到增量文件缺失时自动从主版本页下载完整便携包。sequence 取工作流 run number，各通道分别记住最大值，重建工作流时须保持单调递增。notes 优先读取 `releases/<version>.md`，缺省为提交标题。各文件使用长度和 SHA-256 验证。签名针对清单和其中绑定的内容，不提供 Windows Authenticode 证书。
4. CUDA 版本由 `src-tauri/cuda-version.txt` 指定，同版本复用既有归档和主程序绑定的摘要，按版本并存。模型维护者先将合法分发的预设 GGML 文件放到本仓库的独立 Release，再向 `scripts/update-models.json` 添加记录，字段为 `name`（必须匹配 preset_model_catalog）、`tag`（以 v 开头）、`version`（SemVer）、`size`（字节）、`sha256`。空列表表示没有托管模型更新，不影响现有模型下载和导入。资源用内容摘要生成独立版本。安装版忽略 README。自定义模型、用户词典及数据库不在文件白名单。
5. 发布前运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked` 和 `node scripts/test-update.mjs`。后者使用临时密钥和模拟新程序，覆盖独立进程替换、启动失败、签名篡改、断电日志恢复。还需用实际签名预发布包在干净 Windows 环境验收安装版和便携版、镜像中断续传、CUDA 设备、字幕运行保护及跨版本数据兼容。

## 替换与恢复边界

- 沿用 portable / portable.txt 标记与当前用户 NSIS 安装路径。程序目录须可写，保留原始可执行文件名。只处理签名白名单，文件级差异下载失败时按确切条目读取完整便携 ZIP，不提取 portable 标记。独立 CUDA 和模型本身就是完整组件，不打入主包。
- `.kotoba-update` 存储暂存文件、计划及事务日志。当前程序复制为独立 Updater.exe 并带上运行库，等待旧 PID 退出后复核签名、基线和文件。先备份再原子替换，新程序在 Tauri Ready 回报健康，启动退出或 90 秒超时触发回滚。发生中断时下次启动尝试恢复，有必要时可从该目录保留的 Updater.exe 和备份排查。不要在事务中手动删除此目录。
- 健康检查覆盖后端启动，不检测 UI 显示或后续业务异常。回滚范围是受管理的程序和资源文件。发布者必须保证 Beta 与 Stable 的数据库及配置迁移可向后兼容，不得依靠更新器撤销业务数据迁移。应用内替换不会重新运行安装器或重写系统卸载信息。
