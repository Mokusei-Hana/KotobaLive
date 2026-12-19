import type {
  GithubNetwork,
  UpdateAsset,
  UpdatePhase,
  UpdateStatus,
} from "@/lib/ipc";

interface ParsedSemVer {
  major: number;
  minor: number;
  patch: number;
  pre: string[];
}

function parseSemVer(raw: string): ParsedSemVer | null {
  const cleaned = raw.trim().replace(/^v/i, "").split("+")[0] ?? "";
  const dashIdx = cleaned.indexOf("-");
  const core = dashIdx >= 0 ? cleaned.slice(0, dashIdx) : cleaned;
  const preStr = dashIdx >= 0 ? cleaned.slice(dashIdx + 1) : "";
  const parts = core.split(".");
  if (parts.length !== 3) return null;
  const major = Number(parts[0]);
  const minor = Number(parts[1]);
  const patch = Number(parts[2]);
  if (
    !Number.isInteger(major) ||
    !Number.isInteger(minor) ||
    !Number.isInteger(patch) ||
    major < 0 ||
    minor < 0 ||
    patch < 0
  ) {
    return null;
  }
  const pre = preStr ? preStr.split(".").filter((s) => s.length > 0) : [];
  return { major, minor, patch, pre };
}

/**
 * SemVer 2.0.0 comparison: returns -1 if a < b, 0 if equal, 1 if a > b.
 */
export function compareSemVer(a: string, b: string): number {
  const pa = parseSemVer(a);
  const pb = parseSemVer(b);
  if (!pa || !pb) {
    return a.localeCompare(b);
  }
  if (pa.major !== pb.major) return pa.major < pb.major ? -1 : 1;
  if (pa.minor !== pb.minor) return pa.minor < pb.minor ? -1 : 1;
  if (pa.patch !== pb.patch) return pa.patch < pb.patch ? -1 : 1;

  if (pa.pre.length === 0 && pb.pre.length === 0) return 0;
  if (pa.pre.length === 0) return 1;
  if (pb.pre.length === 0) return -1;

  const len = Math.max(pa.pre.length, pb.pre.length);
  for (let i = 0; i < len; i += 1) {
    const ia = pa.pre[i];
    const ib = pb.pre[i];
    if (ia === undefined) return -1;
    if (ib === undefined) return 1;
    if (ia === ib) continue;

    const na = /^\d+$/.test(ia) ? Number(ia) : null;
    const nb = /^\d+$/.test(ib) ? Number(ib) : null;
    if (na !== null && nb !== null) {
      return na < nb ? -1 : 1;
    }
    if (na !== null) return -1;
    if (nb !== null) return 1;
    return ia < ib ? -1 : 1;
  }
  return 0;
}

export function isUpdateDowngrade(
  current: string,
  target: string | null,
): boolean {
  if (!target) return false;
  return compareSemVer(target, current) < 0;
}

export function isUpdateBusyPhase(phase: UpdatePhase): boolean {
  return (
    phase === "checking" || phase === "downloading" || phase === "restarting"
  );
}

export function hasPendingUpdatePlan(phase: UpdatePhase): boolean {
  return phase === "ready" || phase === "deferred";
}

export interface SelectableUpdateComponent {
  id: string;
  kind: "app" | "cuda" | "model";
  label: string;
  description: string;
  version: string;
  size: number;
  fileCount: number;
  resourceOnly?: boolean;
  defaultSelected: boolean;
}

/**
 * Groups backend `changes` into user-selectable components matching
 * `update_download({ components })` semantics.
 */
export function buildSelectableComponents(
  changes: UpdateAsset[],
  targetVersion: string | null,
): SelectableUpdateComponent[] {
  const options: SelectableUpdateComponent[] = [];

  const coreAssets = changes.filter(
    (c) => c.kind === "app" || c.kind === "resource",
  );
  if (coreAssets.length > 0) {
    const hasAppBinary = coreAssets.some((c) => c.kind === "app");
    const totalSize = coreAssets.reduce((sum, item) => sum + item.size, 0);
    const appVersion =
      coreAssets.find((c) => c.kind === "app")?.version ??
      targetVersion ??
      coreAssets[0]?.version ??
      "";
    options.push({
      id: "app",
      kind: "app",
      label: hasAppBinary ? "主程序与随附资源" : "随附文档与许可证",
      description: hasAppBinary
        ? `包含主程序、运行库与随附文件（共 ${coreAssets.length} 项变更）`
        : `仅包含文档与许可证文件（共 ${coreAssets.length} 项），下载后自动生效无需重启`,
      version: appVersion,
      size: totalSize,
      fileCount: coreAssets.length,
      resourceOnly: !hasAppBinary,
      defaultSelected: true,
    });
  }

  for (const asset of changes) {
    if (asset.kind === "cuda") {
      options.push({
        id: asset.name,
        kind: "cuda",
        label: "CUDA GPU 加速组件",
        description:
          "NVIDIA 显卡本地语音识别加速运行库（若版本有变化需同时勾选主程序）",
        version: asset.version,
        size: asset.size,
        fileCount: 1,
        defaultSelected: false,
      });
    } else if (asset.kind === "model") {
      options.push({
        id: asset.name,
        kind: "model",
        label: `预设模型 · ${asset.name}`,
        description: "托管的本地 Whisper 预设模型文件更新",
        version: asset.version,
        size: asset.size,
        fileCount: 1,
        defaultSelected: false,
      });
    }
  }

  return options;
}

export function formatGithubNetworkSummary(github?: GithubNetwork): string {
  if (!github || github.mode === "direct") return "直连 GitHub";
  if (github.mode === "system") return "系统代理";
  const rawUrl = github.url?.trim() ?? "";
  let hostLabel = "";
  if (rawUrl) {
    try {
      const parsed = new URL(rawUrl);
      hostLabel = parsed.host;
    } catch {
      hostLabel = rawUrl.replace(/^https?:\/\//i, "").split("/")[0] ?? "";
    }
  }
  if (github.mode === "mirror") {
    return hostLabel ? `镜像加速（${hostLabel}）` : "镜像加速";
  }
  return hostLabel ? `自定义代理（${hostLabel}）` : "自定义代理";
}

export function getUpdateBannerKey(status: UpdateStatus): string {
  return `${status.phase}:${status.target ?? ""}`;
}
