import { useCallback, useEffect, useRef, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  BookOpen,
  FileArchive,
  FolderOpen,
  Loader2,
  RefreshCw,
  Trash2,
} from "lucide-react";
import {
  Badge,
  Button,
  Dialog,
  EmptyState,
  IconButton,
  Input,
  Switch,
} from "@/design-system";
import {
  type DictImportProgressEvent,
  type DictionaryInfo,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";

export interface DictionariesSectionProps {
  onNotice: (status: string | null, error?: string | null) => void;
  onPickOpenFile?: (opts: {
    title: string;
    extensions: string[];
  }) => Promise<string | null>;
}

const FALLBACK_DICTIONARIES: readonly DictionaryInfo[] = [
  {
    id: "builtin-jmdict-lite",
    title: "KotobaLive 内置基础日语词典",
    revision: "builtin-v1",
    source_type: "builtin",
    enabled: true,
    priority: 0,
    entry_count: 28450,
  },
];

function formatImportStatus(status: string): string {
  switch (status) {
    case "starting":
      return "正在打开压缩包…";
    case "parsing":
      return "正在解析 Yomitan 词条…";
    case "indexing":
      return "正在写入 SQLite 词典索引…";
    case "completed":
      return "导入完成";
    case "failed":
      return "导入失败";
    default:
      return status;
  }
}

export function DictionariesSection({
  onNotice,
  onPickOpenFile,
}: DictionariesSectionProps) {
  const [dicts, setDicts] = useState<DictionaryInfo[]>([]);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [listMutating, setListMutating] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<DictionaryInfo | null>(null);

  const [zipPath, setZipPath] = useState("");
  const [showManualPath, setShowManualPath] = useState(false);
  const [importing, setImporting] = useState(false);
  const [importProgress, setImportProgress] =
    useState<DictImportProgressEvent | null>(null);

  const refreshSeqRef = useRef(0);
  const listMutatingRef = useRef(false);
  const importingRef = useRef(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      refreshSeqRef.current += 1;
    };
  }, []);

  const refreshDicts = useCallback(async () => {
    const seq = ++refreshSeqRef.current;
    if (!isTauriRuntime()) {
      setDicts(FALLBACK_DICTIONARIES.map((d) => ({ ...d })));
      return;
    }
    setLoading(true);
    try {
      const list = await ipc.dictList();
      if (!mountedRef.current || seq !== refreshSeqRef.current) return;
      setDicts([...list].sort((a, b) => a.priority - b.priority));
    } catch (err) {
      if (!mountedRef.current || seq !== refreshSeqRef.current) return;
      onNotice(null, `加载离线词典列表失败：${parseAppError(err).message}`);
    } finally {
      if (mountedRef.current && seq === refreshSeqRef.current) {
        setLoading(false);
      }
    }
  }, [onNotice]);

  useEffect(() => {
    void refreshDicts();
    if (!isTauriRuntime()) return;

    let disposed = false;
    const unlisten = ipc
      .onDictImportProgress((ev) => {
        if (disposed) return;
        setImportProgress(ev);
        if (ev.status === "completed" && !importingRef.current) {
          void refreshDicts();
        }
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
  }, [refreshDicts]);

  const executeImport = async (path: string) => {
    if (importingRef.current || listMutatingRef.current) return;
    const trimmed = path.trim();
    if (!trimmed) {
      onNotice(null, "请先选择或填写 Yomitan .zip 词典包路径");
      return;
    }
    if (!isTauriRuntime()) {
      onNotice("浏览器预览模式下无法导入本地 Yomitan .zip 文件");
      return;
    }
    importingRef.current = true;
    refreshSeqRef.current += 1;
    setImporting(true);
    setImportProgress({
      filename: trimmed.split(/[\\/]/).pop() ?? trimmed,
      processed_entries: 0,
      status: "starting",
    });
    try {
      const imported = await ipc.dictImportYomitan(trimmed);
      setZipPath("");
      setShowManualPath(false);
      await refreshDicts();
      onNotice(
        `已成功导入词典「${imported.title}」（${imported.entry_count.toLocaleString()} 词条）`,
      );
    } catch (err) {
      onNotice(null, `导入 Yomitan 词典失败：${parseAppError(err).message}`);
    } finally {
      importingRef.current = false;
      setImporting(false);
      window.setTimeout(() => {
        if (!mountedRef.current) return;
        setImportProgress((cur) =>
          cur && (cur.status === "completed" || cur.status === "failed")
            ? null
            : cur,
        );
      }, 2400);
    }
  };

  const handlePickZip = async () => {
    if (onPickOpenFile) {
      try {
        const picked = await onPickOpenFile({
          title: "选择 Yomitan / Yomichan 词典包 (.zip)",
          extensions: ["zip"],
        });
        if (picked) {
          setZipPath(picked);
          await executeImport(picked);
          return;
        }
      } catch (err) {
        onNotice(null, `打开文件选择框失败：${parseAppError(err).message}`);
      }
    }
    setShowManualPath(true);
  };

  const handleToggleEnabled = async (dict: DictionaryInfo, enabled: boolean) => {
    if (listMutatingRef.current || importingRef.current) return;
    listMutatingRef.current = true;
    setListMutating(true);
    setBusyId(dict.id);
    refreshSeqRef.current += 1;
    setDicts((prev) =>
      prev.map((d) => (d.id === dict.id ? { ...d, enabled } : d)),
    );
    try {
      if (isTauriRuntime()) {
        await ipc.dictSetEnabled(dict.id, enabled);
      }
      onNotice(`已${enabled ? "启用" : "停用"}词典「${dict.title}」`);
    } catch (err) {
      onNotice(null, `更新词典状态失败：${parseAppError(err).message}`);
      await refreshDicts();
    } finally {
      listMutatingRef.current = false;
      setListMutating(false);
      setBusyId(null);
    }
  };

  const handleMove = async (index: number, delta: -1 | 1) => {
    if (listMutatingRef.current || importingRef.current) return;
    const targetIdx = index + delta;
    if (targetIdx < 0 || targetIdx >= dicts.length) return;
    const reordered = [...dicts];
    const [moved] = reordered.splice(index, 1);
    if (!moved) return;
    reordered.splice(targetIdx, 0, moved);

    const updated = reordered.map((d, idx) => ({ ...d, priority: idx }));
    listMutatingRef.current = true;
    setListMutating(true);
    setBusyId(moved.id);
    refreshSeqRef.current += 1;
    setDicts(updated);
    try {
      if (isTauriRuntime()) {
        await ipc.dictReorder(updated.map((d) => d.id));
      }
      onNotice("已更新离线词典查询优先级，点词查词即时生效");
    } catch (err) {
      onNotice(null, `调整词典顺序失败：${parseAppError(err).message}`);
      await refreshDicts();
    } finally {
      listMutatingRef.current = false;
      setListMutating(false);
      setBusyId(null);
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget || listMutatingRef.current || importingRef.current) return;
    const target = deleteTarget;
    listMutatingRef.current = true;
    setListMutating(true);
    setBusyId(target.id);
    setDeleteTarget(null);
    refreshSeqRef.current += 1;
    try {
      if (isTauriRuntime()) {
        await ipc.dictDelete(target.id);
      }
      await refreshDicts();
      onNotice(`已移除离线词典「${target.title}」`);
    } catch (err) {
      onNotice(null, `删除词典失败：${parseAppError(err).message}`);
    } finally {
      listMutatingRef.current = false;
      setListMutating(false);
      setBusyId(null);
    }
  };

  return (
    <div className="flex flex-col gap-5">
      {/* Import Yomitan .zip Panel */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border-subtle)] px-4 py-3">
          <div>
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              导入 Yomitan 离线词典包（.zip）
            </h2>
            <p className="mt-0.5 text-xs text-[var(--text-muted)]">
              兼容标准 Yomitan / Yomichan 日汉、日日词典包（如 JMdict、大辞林、明镜等），后台解析入独立词典库不卡顿。
            </p>
          </div>
          <div className="flex items-center gap-1.5">
            <Button
              size="sm"
              variant="primary"
              loading={importing}
              leftIcon={<FolderOpen className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => void handlePickZip()}
            >
              选择 .zip 导入
            </Button>
            <Button
              size="sm"
              variant="ghost"
              onClick={() => setShowManualPath((v) => !v)}
            >
              {showManualPath ? "收起路径输入" : "手动填路径"}
            </Button>
          </div>
        </div>

        {(showManualPath || importProgress) && (
          <div className="flex flex-col gap-3 px-4 py-3.5">
            {showManualPath && (
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-[minmax(0,1fr)_auto]">
                <Input
                  placeholder="输入 Yomitan 词典压缩包绝对路径，例如 D:\Dicts\JMdict_chinese.zip"
                  value={zipPath}
                  disabled={importing}
                  onChange={(e) => setZipPath(e.target.value)}
                />
                <Button
                  size="md"
                  variant="secondary"
                  loading={importing}
                  leftIcon={
                    <FileArchive className="h-3.5 w-3.5" strokeWidth={1.5} />
                  }
                  onClick={() => void executeImport(zipPath)}
                >
                  开始导入
                </Button>
              </div>
            )}

            {importProgress && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3 py-2 text-xs">
                <div className="flex min-w-0 items-center gap-2">
                  {importing && (
                    <Loader2
                      className="h-3.5 w-3.5 shrink-0 animate-spin text-[var(--accent-text)]"
                      strokeWidth={1.5}
                    />
                  )}
                  <span className="truncate font-medium text-[var(--text-primary)]">
                    {importProgress.filename}
                  </span>
                  <Badge
                    tone={
                      importProgress.status === "failed"
                        ? "danger"
                        : importProgress.status === "completed"
                          ? "live"
                          : "accent"
                    }
                  >
                    {formatImportStatus(importProgress.status)}
                  </Badge>
                </div>
                <span className="kl-tabular kl-font-mono text-[11.5px] text-[var(--text-secondary)]">
                  已处理 {importProgress.processed_entries.toLocaleString()} 条
                </span>
              </div>
            )}
          </div>
        )}
      </section>

      {/* Installed Dictionaries List */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-3">
          <div className="flex items-center gap-2">
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              已安装词典与查询优先级
            </h2>
            <Badge tone="neutral">{dicts.length} 部</Badge>
          </div>
          <Button
            size="sm"
            variant="ghost"
            loading={loading}
            disabled={listMutating || importing}
            leftIcon={<RefreshCw className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={() => void refreshDicts()}
          >
            刷新列表
          </Button>
        </div>

        {dicts.length === 0 ? (
          <div className="p-4">
            <EmptyState
              icon={<BookOpen className="h-4 w-4" strokeWidth={1.5} />}
              title="暂无可用离线词典"
              description="导入 Yomitan .zip 词典包后，点击实时字幕词条即可毫秒级离线释义。"
            />
          </div>
        ) : (
          <div className="divide-y divide-[var(--border-subtle)]">
            {dicts.map((dict, idx) => {
              const isBuiltin = dict.source_type === "builtin";
              const isBusy = busyId === dict.id;
              const isListLocked = listMutating || importing;
              return (
                <div
                  key={dict.id}
                  className="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
                >
                  <div className="flex min-w-0 flex-1 items-center gap-3">
                    <span className="kl-tabular kl-font-mono flex h-6 w-6 shrink-0 items-center justify-center rounded-[6px] bg-[var(--bg-subtle)] text-[11px] font-semibold text-[var(--text-muted)]">
                      #{idx + 1}
                    </span>

                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span
                          className={`truncate text-[13px] font-medium ${
                            dict.enabled
                              ? "text-[var(--text-primary)]"
                              : "text-[var(--text-muted)] line-through"
                          }`}
                        >
                          {dict.title}
                        </span>
                        <Badge tone={isBuiltin ? "accent" : "neutral"}>
                          {isBuiltin ? "内置" : "Yomitan"}
                        </Badge>
                        {dict.revision && (
                          <span className="kl-font-mono text-[11px] text-[var(--text-muted)]">
                            {dict.revision}
                          </span>
                        )}
                      </div>
                      <p className="kl-tabular mt-0.5 text-xs text-[var(--text-secondary)]">
                        {dict.entry_count.toLocaleString()} 词条 · 排位越靠前，点词浮层越优先展示
                      </p>
                    </div>
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5">
                    <IconButton
                      size="sm"
                      subtle
                      disabled={idx === 0 || isListLocked}
                      aria-label={`上移词典 ${dict.title}`}
                      title="提高查询优先级"
                      onClick={() => void handleMove(idx, -1)}
                    >
                      <ArrowUp className="h-3.5 w-3.5" strokeWidth={1.5} />
                    </IconButton>
                    <IconButton
                      size="sm"
                      subtle
                      disabled={idx === dicts.length - 1 || isListLocked}
                      aria-label={`下移词典 ${dict.title}`}
                      title="降低查询优先级"
                      onClick={() => void handleMove(idx, 1)}
                    >
                      <ArrowDown className="h-3.5 w-3.5" strokeWidth={1.5} />
                    </IconButton>

                    <div className="mx-1">
                      <Switch
                        aria-label={`启用词典 ${dict.title}`}
                        checked={dict.enabled}
                        disabled={isBusy || isListLocked}
                        onChange={(checked) =>
                          void handleToggleEnabled(dict, checked)
                        }
                      />
                    </div>

                    <IconButton
                      size="sm"
                      subtle
                      disabled={isBuiltin || isBusy || isListLocked}
                      aria-label={
                        isBuiltin
                          ? "内置基础词典不可删除"
                          : `删除词典 ${dict.title}`
                      }
                      title={
                        isBuiltin ? "内置基础词典不可删除（可关闭开关）" : "删除该词典"
                      }
                      onClick={() => setDeleteTarget(dict)}
                    >
                      <Trash2
                        className={`h-3.5 w-3.5 ${
                          isBuiltin
                            ? "text-[var(--text-muted)]"
                            : "text-[var(--status-danger)]"
                        }`}
                        strokeWidth={1.5}
                      />
                    </IconButton>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {/* Delete Dictionary Confirmation Dialog */}
      <Dialog
        open={deleteTarget !== null}
        onClose={() => setDeleteTarget(null)}
        title="删除离线词典"
        description="删除后将同步清理该词典在本地索引库中的词条数据。"
        footer={
          <>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => setDeleteTarget(null)}
            >
              取消
            </Button>
            <Button
              size="sm"
              variant="danger"
              onClick={() => void handleConfirmDelete()}
            >
              确认删除
            </Button>
          </>
        }
      >
        <p className="leading-relaxed">
          确定移除离线词典{" "}
          <span className="font-semibold text-[var(--text-primary)]">
            {deleteTarget?.title}
          </span>
          （{deleteTarget?.entry_count.toLocaleString()} 词条）吗？
        </p>
      </Dialog>
    </div>
  );
}
