import { MediaComponentCard } from "./shared/MediaComponentCard";
import { useCallback, useEffect, useState } from "react";
import {
  Copy,
  FolderOpen,
  HardDrive,
  Keyboard,
  RotateCcw,
  Sparkles,
  Trash2,
} from "lucide-react";
import { Badge, Button, Dialog, Kbd, Switch } from "@/design-system";
import {
  type AppConfig,
  type AudioCacheStats,
  type ConfigPatch,
  type ShortcutSettings,
  type ShortcutSyncFailure,
  type ShortcutUpdateResult,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";
import { UpdateSectionCard } from "./UpdateSectionCard";
import { DEFAULT_SHORTCUTS, formatMb } from "./types";

export interface SystemSectionProps {
  isActive?: boolean;
  config: AppConfig;
  appDataDir?: string;
  isPortable?: boolean;
  isCaptureRunning?: boolean;
  onPatchConfig: (patch: ConfigPatch) => Promise<AppConfig>;
  onUpdateShortcuts: (
    shortcuts: ShortcutSettings,
  ) => Promise<ShortcutUpdateResult>;
  onReopenOnboarding: () => void;
  onNotice: (status: string | null, error?: string | null) => void;
  onOpenDataDir?: () => Promise<void>;
}

type ShortcutKey = keyof ShortcutSettings;

const SHORTCUT_ITEMS: readonly {
  key: ShortcutKey;
  label: string;
  description: string;
}[] = [
  {
    key: "toggle_overlay",
    label: "显示 / 隐藏悬浮字幕窗",
    description: "全局随时收起或唤出桌面置顶字幕条",
  },
  {
    key: "toggle_click_through_lock",
    label: "防误触锁定（鼠标穿过字幕）",
    description: "专注观演或无边框全屏游戏时一键锁定，完全防止鼠标误触",
  },
  {
    key: "toggle_capture",
    label: "开始 / 停止实时语音捕获",
    description: "无需切回主控台即可快速启停实时识别与翻译",
  },
];

const MODIFIER_CODES = new Set([
  "ControlLeft",
  "ControlRight",
  "ShiftLeft",
  "ShiftRight",
  "AltLeft",
  "AltRight",
  "MetaLeft",
  "MetaRight",
]);

const SUPPORTED_PHYSICAL_KEY_CODES: Readonly<Record<string, string>> = {
  Space: "Space",
  Tab: "Tab",
  Enter: "Enter",
  Backspace: "Backspace",
  Delete: "Delete",
  Insert: "Insert",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
  ArrowUp: "ArrowUp",
  ArrowDown: "ArrowDown",
  ArrowLeft: "ArrowLeft",
  ArrowRight: "ArrowRight",
  Minus: "Minus",
  Equal: "Equal",
  BracketLeft: "BracketLeft",
  BracketRight: "BracketRight",
  Backslash: "Backslash",
  Semicolon: "Semicolon",
  Quote: "Quote",
  Backquote: "Backquote",
  Comma: "Comma",
  Period: "Period",
  Slash: "Slash",
  NumpadAdd: "NumpadAdd",
  NumpadSubtract: "NumpadSubtract",
  NumpadMultiply: "NumpadMultiply",
  NumpadDivide: "NumpadDivide",
  NumpadDecimal: "NumpadDecimal",
};

const MODIFIER_ORDER = ["ctrl", "alt", "shift", "super"] as const;

const MODIFIER_ALIASES: Readonly<
  Record<string, (typeof MODIFIER_ORDER)[number]>
> = {
  ctrl: "ctrl",
  control: "ctrl",
  commandorcontrol: "ctrl",
  cmdorctrl: "ctrl",
  alt: "alt",
  option: "alt",
  shift: "shift",
  super: "super",
  meta: "super",
  cmd: "super",
  command: "super",
  win: "super",
};

const KEY_ALIASES: Readonly<Record<string, string>> = {
  up: "arrowup",
  down: "arrowdown",
  left: "arrowleft",
  right: "arrowright",
  esc: "escape",
  plus: "equal",
};

function canonicalizeShortcut(raw: string): string | null {
  const tokens = raw
    .split("+")
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
  if (tokens.length === 0) return null;

  const mods = new Set<(typeof MODIFIER_ORDER)[number]>();
  let mainKey: string | null = null;

  for (const token of tokens) {
    const lower = token.toLowerCase();
    const mod = MODIFIER_ALIASES[lower];
    if (mod) {
      mods.add(mod);
      continue;
    }
    if (mainKey !== null) {
      return null;
    }
    if (lower.startsWith("key") && lower.length === 4) {
      mainKey = lower.slice(3);
    } else if (lower.startsWith("digit") && lower.length === 6) {
      mainKey = lower.slice(5);
    } else {
      mainKey = KEY_ALIASES[lower] ?? lower;
    }
  }

  if (!mainKey) return null;
  const orderedMods = MODIFIER_ORDER.filter((m) => mods.has(m));
  return [...orderedMods, mainKey].join("+");
}

const RESERVED_COMPANION_CANONICAL = canonicalizeShortcut("Ctrl+Shift+M");

function mapPhysicalCodeToShortcutKey(code: string): string | null {
  if (/^Key[A-Z]$/.test(code)) {
    return code.slice(3);
  }
  if (/^Digit[0-9]$/.test(code)) {
    return code.slice(5);
  }
  if (/^Numpad[0-9]$/.test(code)) {
    return code;
  }
  if (/^F([1-9]|1[0-2])$/.test(code)) {
    return code;
  }
  return SUPPORTED_PHYSICAL_KEY_CODES[code] ?? null;
}

function normalizeRecordedKey(event: KeyboardEvent): string | null {
  if (event.code === "Escape" || event.key === "Escape") return null;
  if (MODIFIER_CODES.has(event.code)) return null;

  const mainKey = mapPhysicalCodeToShortcutKey(event.code);
  if (!mainKey) return null;

  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  if (event.metaKey) parts.push("Super");

  const isFunctionKey = /^F([1-9]|1[0-2])$/.test(mainKey);
  if (parts.length === 0 && !isFunctionKey) {
    return null;
  }

  parts.push(mainKey);
  return parts.join("+");
}

const SHORTCUT_ACTION_LABELS: Readonly<Record<string, string>> = {
  toggle_overlay: "显示/隐藏悬浮窗",
  toggle_click_through_lock: "防误触锁定",
  toggle_capture: "开始/停止实时捕获",
};

function formatShortcutFailures(failures: ShortcutSyncFailure[]): string {
  return failures
    .map((f) => {
      const name = SHORTCUT_ACTION_LABELS[f.action] ?? f.action;
      return `${name}（${f.shortcut || "空"}）：${f.reason}`;
    })
    .join("；");
}

export function SystemSection({
  isActive = true,
  config,
  appDataDir,
  isPortable,
  isCaptureRunning = false,
  onPatchConfig,
  onUpdateShortcuts,
  onReopenOnboarding,
  onNotice,
  onOpenDataDir,
}: SystemSectionProps) {
  const [recordingKey, setRecordingKey] = useState<ShortcutKey | null>(null);
  const [savingShortcuts, setSavingShortcuts] = useState(false);
  const [shortcutErrors, setShortcutErrors] = useState<
    Record<string, ShortcutSyncFailure>
  >({});
  const [cacheStats, setCacheStats] = useState<AudioCacheStats | null>(null);
  const [resolvedDataDir, setResolvedDataDir] = useState<string>(
    appDataDir ?? "",
  );
  const [resolvedPortable, setResolvedPortable] = useState<boolean>(
    isPortable ?? false,
  );
  const [maxMbDraft, setMaxMbDraft] = useState<number>(
    config.storage.audio_cache_max_mb,
  );
  const [clearDialogOpen, setClearDialogOpen] = useState(false);
  const [clearingCache, setClearingCache] = useState(false);
  const [exporting, setExporting] = useState(false);

  const exportLogs = async () => {
    setExporting(true);
    try {
      if (await ipc.exportLogs()) onNotice("日志已导出，请检查隐私信息后再分享");
    } catch (err) {
      onNotice(null, parseAppError(err).message);
    } finally {
      setExporting(false);
    }
  };

  useEffect(() => {
    setMaxMbDraft(config.storage.audio_cache_max_mb);
  }, [config.storage.audio_cache_max_mb]);

  useEffect(() => {
    if (appDataDir) {
      setResolvedDataDir(appDataDir);
    }
  }, [appDataDir]);

  useEffect(() => {
    if (isPortable !== undefined) {
      setResolvedPortable(isPortable);
    }
  }, [isPortable]);

  const refreshSystemStats = useCallback(async () => {
    if (!isTauriRuntime()) {
      setCacheStats({
        used_bytes: 28 * 1024 * 1024,
        max_bytes: config.storage.audio_cache_max_mb * 1024 * 1024,
        clip_count: 142,
        retain_session_audio: config.storage.retain_session_audio,
      });
      if (!appDataDir) {
        setResolvedDataDir("%APPDATA%\\com.kotobalive.app");
      }
      return;
    }

    try {
      const stats = await ipc.audioCacheGetStats();
      setCacheStats(stats);
    } catch {
      // Non-blocking stats fetch
    }

    if (!appDataDir || isPortable === undefined) {
      try {
        const info = await ipc.appPing();
        setResolvedDataDir(info.app_data_dir);
        setResolvedPortable(info.is_portable);
      } catch {
        // Ignore if unavailable
      }
    }
  }, [
    appDataDir,
    config.storage.audio_cache_max_mb,
    config.storage.retain_session_audio,
    isPortable,
  ]);

  useEffect(() => {
    if (!isActive) {
      setRecordingKey(null);
      return;
    }
    void refreshSystemStats();
  }, [isActive, refreshSystemStats]);

  // Listen for out-of-band backend global shortcut registration failures.
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    const unlisten = ipc
      .onOverlayShortcutError((failures) => {
        if (disposed || failures.length === 0) return;
        setShortcutErrors((prev) => {
          const next = { ...prev };
          for (const item of failures) {
            next[item.action] = item;
          }
          return next;
        });
        onNotice(
          null,
          `全局快捷键注册失败（已保留原有效绑定）：${formatShortcutFailures(failures)}`,
        );
      })
      .then((fn) => {
        if (disposed) {
          fn();
          return () => {};
        }
        return fn;
      })
      .catch(() => () => {});

    return () => {
      disposed = true;
      void unlisten.then((fn) => fn());
    };
  }, [onNotice]);

  const applyShortcuts = useCallback(
    async (
      nextShortcuts: ShortcutSettings,
      targetActions: ShortcutKey[],
      successMsg: string,
    ) => {
      setSavingShortcuts(true);
      try {
        const res = await onUpdateShortcuts(nextShortcuts);
        const failedByAction = new Map<string, ShortcutSyncFailure>();
        for (const f of res.failures) {
          failedByAction.set(f.action, f);
        }
        setShortcutErrors((prev) => {
          const next = { ...prev };
          for (const act of targetActions) {
            const failure = failedByAction.get(act);
            if (failure) {
              next[act] = failure;
            } else {
              delete next[act];
            }
          }
          for (const f of res.failures) {
            next[f.action] = f;
          }
          return next;
        });

        if (res.failures.length > 0) {
          onNotice(
            null,
            `快捷键注册失败（已保留原有效绑定）：${formatShortcutFailures(res.failures)}`,
          );
        } else {
          onNotice(successMsg);
        }
      } catch (err) {
        onNotice(null, `更新快捷键失败：${parseAppError(err).message}`);
      } finally {
        setSavingShortcuts(false);
      }
    },
    [onNotice, onUpdateShortcuts],
  );

  // Global key-combo capture while recording a shortcut
  useEffect(() => {
    if (!recordingKey || !isActive) return;

    const handleKeyDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();

      if (event.code === "Escape" || event.key === "Escape") {
        setRecordingKey(null);
        return;
      }

      if (MODIFIER_CODES.has(event.code)) {
        return;
      }

      const combo = normalizeRecordedKey(event);
      if (!combo) {
        onNotice(
          null,
          "该按键暂不支持作为全局快捷键，请使用 Ctrl / Alt / Shift 搭配常规字母、数字、小键盘或 F1–F12",
        );
        return;
      }

      const comboCanonical = canonicalizeShortcut(combo);
      if (
        comboCanonical &&
        RESERVED_COMPANION_CANONICAL &&
        comboCanonical === RESERVED_COMPANION_CANONICAL
      ) {
        onNotice(
          null,
          "Ctrl+Shift+M 为窗口内切换迷你模式的保留快捷键，请换一组组合键",
        );
        return;
      }

      const duplicate = (
        Object.entries(config.shortcuts) as [ShortcutKey, string][]
      ).find(([key, val]) => {
        if (key === recordingKey) return false;
        const existingCanonical = canonicalizeShortcut(val);
        return (
          existingCanonical !== null &&
          comboCanonical !== null &&
          existingCanonical === comboCanonical
        );
      });
      if (duplicate) {
        onNotice(null, `快捷键 ${combo} 已被其他操作占用，请换一组组合键`);
        return;
      }

      const targetKey = recordingKey;
      const nextShortcuts: ShortcutSettings = {
        ...config.shortcuts,
        [targetKey]: combo,
      };
      setRecordingKey(null);
      void applyShortcuts(
        nextShortcuts,
        [targetKey],
        `已更新全局快捷键为 ${combo}`,
      );
    };

    window.addEventListener("keydown", handleKeyDown, true);
    return () => window.removeEventListener("keydown", handleKeyDown, true);
  }, [applyShortcuts, config.shortcuts, isActive, onNotice, recordingKey]);

  const handleResetShortcuts = async () => {
    setRecordingKey(null);
    await applyShortcuts(
      { ...DEFAULT_SHORTCUTS },
      ["toggle_overlay", "toggle_click_through_lock", "toggle_capture"],
      "已恢复默认全局快捷键",
    );
  };

  const handleToggleMinimizeToTray = (minimize_to_tray: boolean) => {
    void onPatchConfig({ minimize_to_tray })
      .then(() =>
        onNotice(
          minimize_to_tray
            ? "已开启关闭主窗口时最小化到系统托盘"
            : "已关闭最小化到托盘，关闭主窗口将直接退出应用",
        ),
      )
      .catch((err) =>
        onNotice(null, `保存托盘设置失败：${parseAppError(err).message}`),
      );
  };

  const handleToggleRetainAudio = (retain_session_audio: boolean) => {
    void onPatchConfig({ storage: { retain_session_audio } })
      .then(() => void refreshSystemStats())
      .catch((err) =>
        onNotice(null, `保存音频保留策略失败：${parseAppError(err).message}`),
      );
  };

  const handleCommitMaxMb = () => {
    const clamped = Math.max(64, Math.min(4096, Math.round(maxMbDraft)));
    setMaxMbDraft(clamped);
    if (clamped === config.storage.audio_cache_max_mb) return;
    void onPatchConfig({ storage: { audio_cache_max_mb: clamped } })
      .then(() => {
        onNotice(`临时会话音频缓存上限已更新为 ${clamped} MB`);
        void refreshSystemStats();
      })
      .catch((err) =>
        onNotice(null, `保存缓存上限失败：${parseAppError(err).message}`),
      );
  };

  const handleConfirmClearCache = async () => {
    setClearingCache(true);
    try {
      let cleared = 0;
      if (isTauriRuntime()) {
        cleared = await ipc.audioCacheClearAll();
      }
      setClearDialogOpen(false);
      await refreshSystemStats();
      onNotice(
        cleared > 0
          ? `已清理 ${cleared} 条临时会话音频切片（已收藏生词永久原声完好保留）`
          : "临时会话音频缓存已清空",
      );
    } catch (err) {
      onNotice(null, `清理临时缓存失败：${parseAppError(err).message}`);
    } finally {
      setClearingCache(false);
    }
  };

  const handleOpenDataDir = async () => {
    if (!onOpenDataDir) {
      onNotice("当前壳层尚未挂载「打开数据目录」命令，可先复制路径手动前往");
      return;
    }
    try {
      await onOpenDataDir();
    } catch (err) {
      onNotice(null, `打开数据目录失败：${parseAppError(err).message}`);
    }
  };

  const handleCopyDataDir = async () => {
    if (!resolvedDataDir) return;
    try {
      await navigator.clipboard.writeText(resolvedDataDir);
      onNotice("已复制数据目录路径");
    } catch {
      onNotice(null, "复制路径失败，请手动选中复制");
    }
  };

  const usedBytes = cacheStats?.used_bytes ?? 0;
  const maxBytes =
    cacheStats?.max_bytes ?? config.storage.audio_cache_max_mb * 1024 * 1024;
  const usageRatio =
    maxBytes > 0 ? Math.min(100, Math.round((usedBytes / maxBytes) * 100)) : 0;

  return (
    <div className="flex flex-col gap-5">
      {/* In-App Software Updates */}
      <UpdateSectionCard
        githubNetwork={config.github}
        isCaptureRunning={isCaptureRunning}
        onNotice={onNotice}
        onSaveGithubNetwork={async (github) => {
          await onPatchConfig({ github });
        }}
      />

      <MediaComponentCard github={config.github} onPatchConfig={onPatchConfig} onNotice={onNotice} />

      <section className="flex flex-wrap items-center justify-between gap-3 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-3">
        <div className="min-w-0 flex-1 basis-64">
          <h2 className="text-sm font-semibold text-[var(--text-primary)]">日志与问题反馈</h2>
          <p className="mt-1 text-xs leading-5 text-[var(--text-muted)]">
            导出最近 3 份应用日志。提交 Issue 会打开 GitHub 草稿，日志不会自动上传。
            公开分享前，请检查文件路径、设备名和其他个人信息。
          </p>
        </div>
        <div className="flex gap-2">
          <Button size="sm" loading={exporting} onClick={() => void exportLogs()}>导出日志</Button>
          <Button size="sm" variant="ghost" onClick={() => void ipc.openIssue().catch((err) => onNotice(null, parseAppError(err).message))}>
            提交 Issue ↗
          </Button>
        </div>
      </section>

      {/* Window & System Tray Behavior */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="border-b border-[var(--border-subtle)] px-4 py-3">
          <h2 className="text-sm font-semibold text-[var(--text-primary)]">
            窗口与系统托盘
          </h2>
          <p className="mt-0.5 text-xs text-[var(--text-muted)]">
            系统托盘支持快速显示/隐藏主控台、启停实时捕获、切换场景预设与悬浮窗控制。
          </p>
        </div>
        <div className="px-4 py-3.5">
          <Switch
            checked={config.minimize_to_tray ?? true}
            onChange={handleToggleMinimizeToTray}
            label="关闭主窗口时最小化到系统托盘"
            description="开启后点击窗口关闭按钮会隐藏至任务栏右下角托盘继续后台常驻；可通过托盘右键菜单彻底退出"
          />
        </div>
      </section>

      {/* Global Shortcuts */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-3">
          <div>
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              全局快捷键
            </h2>
            <p className="mt-0.5 text-xs text-[var(--text-muted)]">
              点击「录制」后直接按下组合键（需包含 Ctrl / Alt / Shift 或 F1–F12），按 Esc 取消。
            </p>
          </div>
          <Button
            size="sm"
            variant="ghost"
            loading={savingShortcuts}
            leftIcon={<RotateCcw className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={() => void handleResetShortcuts()}
          >
            恢复默认
          </Button>
        </div>

        <div className="divide-y divide-[var(--border-subtle)]">
          {SHORTCUT_ITEMS.map((item) => {
            const isRecording = recordingKey === item.key;
            const currentCombo = config.shortcuts[item.key];
            const syncFailure = shortcutErrors[item.key];
            return (
              <div
                key={item.key}
                className="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
              >
                <div className="min-w-0 flex-1">
                  <p className="text-[13px] font-medium text-[var(--text-primary)]">
                    {item.label}
                  </p>
                  <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                    {item.description}
                  </p>
                  {syncFailure && (
                    <p className="mt-1 text-[11.5px] text-[var(--status-danger)]">
                      注册 {syncFailure.shortcut || "快捷键"} 失败：
                      {syncFailure.reason}（当前保持 {currentCombo || "未绑定"}）
                    </p>
                  )}
                </div>

                <div className="flex shrink-0 items-center gap-2">
                  {isRecording ? (
                    <Badge tone="accent">请按下组合键… (Esc 取消)</Badge>
                  ) : (
                    <Kbd>{currentCombo}</Kbd>
                  )}
                  <Button
                    size="sm"
                    variant={isRecording ? "primary" : "secondary"}
                    disabled={savingShortcuts}
                    leftIcon={
                      <Keyboard className="h-3.5 w-3.5" strokeWidth={1.5} />
                    }
                    onClick={() =>
                      setRecordingKey(isRecording ? null : item.key)
                    }
                  >
                    {isRecording ? "取消录制" : "录制"}
                  </Button>
                </div>
              </div>
            );
          })}

          <div className="flex items-center justify-between gap-3 px-4 py-2.5 text-xs text-[var(--text-muted)]">
            <span>窗口内收折 / 展开伴随迷你控制条</span>
            <Kbd>Ctrl+Shift+M</Kbd>
          </div>
        </div>
      </section>

      {/* Audio Slice Cache & Storage */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-3">
          <div>
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              原句音频切片缓存与存储配额
            </h2>
            <p className="mt-0.5 text-xs text-[var(--text-muted)]">
              会话原句音频按 LRU 配额自动循环清理；收藏到生词本的例句原声独立永久存放，不受缓存清理影响。
            </p>
          </div>
          <Button
            size="sm"
            variant="danger"
            leftIcon={<Trash2 className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={() => setClearDialogOpen(true)}
          >
            清空临时会话缓存
          </Button>
        </div>

        <div className="flex flex-col gap-4 px-4 py-4">
          {/* Usage Bar */}
          <div className="flex flex-col gap-1.5 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3.5 py-2.5">
            <div className="kl-tabular flex flex-wrap items-center justify-between gap-2 text-xs">
              <span className="inline-flex items-center gap-1.5 font-medium text-[var(--text-primary)]">
                <HardDrive className="h-3.5 w-3.5 text-[var(--accent-text)]" strokeWidth={1.5} />
                <span>
                  已用 {formatMb(usedBytes)} / {formatMb(maxBytes)}
                </span>
              </span>
              <span className="text-[var(--text-secondary)]">
                临时切片 {(cacheStats?.clip_count ?? 0).toLocaleString()} 条 · 占用{" "}
                {usageRatio}%
              </span>
            </div>
            <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-surface)]">
              <div
                className="h-full rounded-full bg-[var(--accent-solid)] transition-[width] duration-200"
                style={{ width: `${Math.max(usageRatio > 0 ? 3 : 0, usageRatio)}%` }}
              />
            </div>
          </div>

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <Switch
              checked={config.storage.retain_session_audio}
              onChange={handleToggleRetainAudio}
              label="保留会话原句音频切片"
              description="开启后可在「回顾 → 会话历史」中一键回放每一句原声"
            />

            <label className="flex flex-col gap-1.5 text-xs">
              <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                <span>临时音频缓存上限（LRU 配额）</span>
                <span className="kl-font-mono text-[var(--text-primary)]">
                  {maxMbDraft} MB
                </span>
              </span>
              <input
                type="range"
                min={64}
                max={2048}
                step={64}
                value={maxMbDraft}
                onChange={(e) => setMaxMbDraft(Number(e.target.value))}
                onMouseUp={handleCommitMaxMb}
                onTouchEnd={handleCommitMaxMb}
                onKeyUp={handleCommitMaxMb}
                className="accent-[var(--accent-solid)]"
              />
            </label>
          </div>
        </div>
      </section>

      {/* Data Directory & First-Run Onboarding */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="divide-y divide-[var(--border-subtle)]">
          <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3.5">
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2">
                <p className="text-[13px] font-medium text-[var(--text-primary)]">
                  运行模式与本地应用数据目录
                </p>
                <Badge tone={resolvedPortable ? "accent" : "neutral"}>
                  {resolvedPortable ? "便携版 · Portable" : "安装版 · Installed"}
                </Badge>
              </div>
              <p
                className="kl-font-mono mt-1 truncate text-xs text-[var(--text-secondary)]"
                title={resolvedDataDir || undefined}
              >
                {resolvedDataDir || "尚未读取到数据目录路径"}
              </p>
              <p className="mt-1 text-xs text-[var(--text-muted)]">
                {resolvedPortable
                  ? "已检测到程序同级便携标记，配置、数据库、本地模型、音频切片与 WebView2 缓存均隔离保存在此目录中，可直接整体拷贝迁移。"
                  : "当前使用系统默认用户数据目录存放配置、词典、本地模型与历史记录。"}
              </p>
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <Button
                size="sm"
                variant="ghost"
                disabled={!resolvedDataDir}
                leftIcon={<Copy className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => void handleCopyDataDir()}
              >
                复制路径
              </Button>
              <Button
                size="sm"
                variant="secondary"
                leftIcon={
                  <FolderOpen className="h-3.5 w-3.5" strokeWidth={1.5} />
                }
                onClick={() => void handleOpenDataDir()}
              >
                打开数据目录
              </Button>
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3.5">
            <div className="min-w-0 flex-1">
              <p className="text-[13px] font-medium text-[var(--text-primary)]">
                首次开箱 3 步轻引导
              </p>
              <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                重新走一遍语音识别、翻译服务与常用场景推色的快速向导，随时可跳过。
              </p>
            </div>
            <Button
              size="sm"
              variant="secondary"
              leftIcon={<Sparkles className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={onReopenOnboarding}
            >
              重新打开首次开箱引导
            </Button>
          </div>
        </div>
      </section>

      {/* Clear Temp Audio Cache Confirmation Dialog */}
      <Dialog
        open={clearDialogOpen}
        onClose={() => setClearDialogOpen(false)}
        title="清空临时会话音频缓存"
        description="仅清理临时会话切片目录，不会影响学习数据。"
        footer={
          <>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => setClearDialogOpen(false)}
            >
              取消
            </Button>
            <Button
              size="sm"
              variant="danger"
              loading={clearingCache}
              onClick={() => void handleConfirmClearCache()}
            >
              确认清空缓存
            </Button>
          </>
        }
      >
        <div className="flex flex-col gap-2 leading-relaxed">
          <p>
            即将清理{" "}
            <span className="kl-tabular font-semibold text-[var(--text-primary)]">
              {(cacheStats?.clip_count ?? 0).toLocaleString()} 条（约{" "}
              {formatMb(usedBytes)}）
            </span>
            临时会话音频切片，清理后历史会话中的字幕文本仍完整保留，仅原声回放不再可用。
          </p>
          <p className="rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3 py-2 text-xs text-[var(--text-primary)]">
            已收藏到「生词本」的永久例句原声存放在独立目录中，绝不会被删除。
          </p>
        </div>
      </Dialog>
    </div>
  );
}
