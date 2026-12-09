import {
  type ChangeEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  Check,
  Copy,
  Download,
  Edit3,
  Info,
  Plus,
  Search,
  Sparkles,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import {
  Badge,
  Button,
  Dialog,
  EmptyState,
  IconButton,
  Input,
  LiveDot,
  ScrollArea,
  SegmentedTabs,
  Select,
  Switch,
} from "@/design-system";
import {
  type AppConfig,
  type GlossaryEntry,
  type GlossaryFormat,
  type GlossaryProfile,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";

export interface GlossaryViewProps {
  config: AppConfig;
  profiles: GlossaryProfile[];
  selectedProfileId: string | null;
  entries: GlossaryEntry[];
  onSelectProfile: (profileId: string | null) => Promise<void>;
  onRefreshProfiles: (preferredProfileId?: string | null) => Promise<void>;
  onNotice: (status: string | null, error?: string | null) => void;
}

const CATEGORY_OPTIONS = [
  { value: "", label: "未分类" },
  { value: "member", label: "成员名 / 昵称" },
  { value: "group", label: "团体 / 组合" },
  { value: "call", label: "应援 / Call" },
  { value: "slang", label: "直播梗 / 圈内词" },
  { value: "game_term", label: "作品 / 游戏术语" },
];

function getCategoryLabel(category: string | null): string | null {
  if (!category) return null;
  return (
    CATEGORY_OPTIONS.find((opt) => opt.value === category)?.label ?? category
  );
}

interface EntryDraft {
  term: string;
  reading: string;
  translation: string;
  category: string;
  note: string;
  enabled: boolean;
}

const EMPTY_ENTRY_DRAFT: EntryDraft = {
  term: "",
  reading: "",
  translation: "",
  category: "member",
  note: "",
  enabled: true,
};

function isConfirmEnterKey(e: ReactKeyboardEvent<HTMLInputElement>): boolean {
  return e.key === "Enter" && !e.nativeEvent.isComposing && e.keyCode !== 229;
}

function triggerTextDownload(
  filename: string,
  content: string,
  mimeType: string,
): void {
  try {
    const blob = new Blob([content], { type: mimeType });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    URL.revokeObjectURL(url);
  } catch {
    // Fallback handled by export preview dialog.
  }
}

export function GlossaryView({
  config,
  profiles,
  selectedProfileId,
  entries,
  onSelectProfile,
  onRefreshProfiles,
  onNotice,
}: GlossaryViewProps) {
  const [busy, setBusy] = useState(false);
  const [togglingEntryIds, setTogglingEntryIds] = useState<Set<string>>(
    () => new Set(),
  );
  const [searchQuery, setSearchQuery] = useState("");
  const [categoryFilter, setCategoryFilter] = useState("all");

  // Profile create/edit dialog
  const [profileDialog, setProfileDialog] = useState<{
    open: boolean;
    mode: "create" | "edit";
    id: string | null;
    name: string;
    description: string;
  }>({
    open: false,
    mode: "create",
    id: null,
    name: "",
    description: "",
  });

  const [deleteProfileTarget, setDeleteProfileTarget] =
    useState<GlossaryProfile | null>(null);

  // Quick-add entry bar state
  const [addingRow, setAddingRow] = useState(false);
  const [newEntry, setNewEntry] = useState<EntryDraft>(EMPTY_ENTRY_DRAFT);

  // Inline editing existing entry state
  const [editingEntryId, setEditingEntryId] = useState<string | null>(null);
  const [editDraft, setEditDraft] = useState<EntryDraft>(EMPTY_ENTRY_DRAFT);

  // Import / Export dialogs
  const [importDialog, setImportDialog] = useState<{
    open: boolean;
    format: GlossaryFormat;
    payload: string;
  }>({ open: false, format: "json", payload: "" });
  const [readingFile, setReadingFile] = useState(false);
  const fileReadSeqRef = useRef(0);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const [exportDialog, setExportDialog] = useState<{
    open: boolean;
    format: GlossaryFormat;
    filename: string;
    content: string;
  }>({ open: false, format: "json", filename: "", content: "" });

  const selectedProfile = useMemo(
    () => profiles.find((p) => p.id === selectedProfileId) ?? null,
    [profiles, selectedProfileId],
  );

  // Map glossary profile ID -> referencing ScenePreset names.
  const referencingPresetsMap = useMemo(() => {
    const map = new Map<string, string[]>();
    for (const preset of config.scene_presets) {
      if (!preset.glossary_profile_id) continue;
      const list = map.get(preset.glossary_profile_id) ?? [];
      list.push(preset.name);
      map.set(preset.glossary_profile_id, list);
    }
    return map;
  }, [config.scene_presets]);

  const filteredEntries = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return entries.filter((entry) => {
      if (categoryFilter !== "all") {
        if (categoryFilter === "__none__") {
          if (entry.category) return false;
        } else if (entry.category !== categoryFilter) {
          return false;
        }
      }
      if (!q) return true;
      return (
        entry.term.toLowerCase().includes(q) ||
        entry.translation.toLowerCase().includes(q) ||
        (entry.reading?.toLowerCase().includes(q) ?? false) ||
        (entry.note?.toLowerCase().includes(q) ?? false)
      );
    });
  }, [categoryFilter, entries, searchQuery]);

  const handleSaveProfile = async () => {
    const name = profileDialog.name.trim();
    if (!name) {
      onNotice(null, "术语表名称不能为空");
      return;
    }
    if (!isTauriRuntime()) {
      onNotice("浏览器预览模式无法写入 SQLite 术语库");
      setProfileDialog((prev) => ({ ...prev, open: false }));
      return;
    }

    setBusy(true);
    try {
      if (profileDialog.mode === "create") {
        const created = await ipc.glossaryCreateProfile({
          name,
          description: profileDialog.description.trim(),
        });
        await onRefreshProfiles(created.id);
        onNotice(`已新建术语表「${created.name}」`);
      } else if (profileDialog.id) {
        const updated = await ipc.glossaryUpdateProfile({
          id: profileDialog.id,
          name,
          description: profileDialog.description.trim(),
        });
        await onRefreshProfiles(updated.id);
        onNotice(`已更新术语表「${updated.name}」`);
      }
      setProfileDialog((prev) => ({ ...prev, open: false }));
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setBusy(false);
    }
  };

  const handleToggleActiveProfile = async (profile: GlossaryProfile) => {
    if (!isTauriRuntime()) return;
    setBusy(true);
    try {
      const nextId = profile.is_active ? null : profile.id;
      await ipc.glossarySetActiveProfile(nextId);
      await onRefreshProfiles(profile.id);
      onNotice(
        nextId
          ? `已将「${profile.name}」设为当前活跃术语表`
          : `已停用「${profile.name}」`,
      );
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setBusy(false);
    }
  };

  const handleConfirmDeleteProfile = async () => {
    if (!deleteProfileTarget || !isTauriRuntime()) return;
    const target = deleteProfileTarget;
    setDeleteProfileTarget(null);

    setBusy(true);
    try {
      // Backend atomically deletes the profile and clears referencing `scene_presets[].glossary_profile_id`.
      await ipc.glossaryDeleteProfile(target.id);
      onNotice(`已删除术语表「${target.name}」`);
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      // Always resynchronize profile list even if a partial failure occurred.
      await onRefreshProfiles(null);
      setBusy(false);
    }
  };

  const handleAddEntry = async () => {
    if (!selectedProfileId) return;
    const term = newEntry.term.trim();
    const translation = newEntry.translation.trim();
    if (!term || !translation) {
      onNotice(null, "日文原词与指定译名均不能为空");
      return;
    }
    if (!isTauriRuntime()) {
      onNotice("浏览器预览模式无法写入词条");
      return;
    }

    setBusy(true);
    try {
      await ipc.glossaryUpsertEntry({
        profile_id: selectedProfileId,
        term,
        reading: newEntry.reading.trim() || null,
        translation,
        category: newEntry.category || null,
        note: newEntry.note.trim() || null,
        enabled: true,
      });
      setNewEntry({ ...EMPTY_ENTRY_DRAFT, category: newEntry.category });
      await onSelectProfile(selectedProfileId);
      onNotice(`已添加词条「${term} → ${translation}」`);
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setBusy(false);
    }
  };

  const startEditEntry = (entry: GlossaryEntry) => {
    setEditingEntryId(entry.id);
    setEditDraft({
      term: entry.term,
      reading: entry.reading ?? "",
      translation: entry.translation,
      category: entry.category ?? "",
      note: entry.note ?? "",
      enabled: entry.enabled,
    });
  };

  const handleSaveEditedEntry = async (entry: GlossaryEntry) => {
    const term = editDraft.term.trim();
    const translation = editDraft.translation.trim();
    if (!term || !translation) {
      onNotice(null, "日文原词与指定译名均不能为空");
      return;
    }
    if (!isTauriRuntime()) return;

    setBusy(true);
    try {
      await ipc.glossaryUpsertEntry({
        id: entry.id,
        profile_id: entry.profile_id,
        term,
        reading: editDraft.reading.trim() || null,
        translation,
        category: editDraft.category || null,
        note: editDraft.note.trim() || null,
        enabled: editDraft.enabled,
      });
      setEditingEntryId(null);
      await onSelectProfile(entry.profile_id);
      onNotice(`已更新词条「${term}」`);
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setBusy(false);
    }
  };

  const handleToggleEntryEnabled = async (entry: GlossaryEntry) => {
    if (!isTauriRuntime()) return;
    if (editingEntryId === entry.id || togglingEntryIds.has(entry.id)) {
      return;
    }
    setTogglingEntryIds((prev) => {
      const next = new Set(prev);
      next.add(entry.id);
      return next;
    });
    try {
      await ipc.glossaryUpsertEntry({
        id: entry.id,
        profile_id: entry.profile_id,
        term: entry.term,
        reading: entry.reading,
        translation: entry.translation,
        category: entry.category,
        note: entry.note,
        enabled: !entry.enabled,
      });
      await onSelectProfile(entry.profile_id);
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setTogglingEntryIds((prev) => {
        const next = new Set(prev);
        next.delete(entry.id);
        return next;
      });
    }
  };

  const handleDeleteEntry = async (entry: GlossaryEntry) => {
    if (!isTauriRuntime()) return;
    try {
      await ipc.glossaryDeleteEntry(entry.id);
      if (editingEntryId === entry.id) {
        setEditingEntryId(null);
      }
      await onSelectProfile(entry.profile_id);
      onNotice(`已删除词条「${entry.term}」`);
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    }
  };

  const handleExport = async (format: GlossaryFormat) => {
    if (!selectedProfile) return;
    if (!isTauriRuntime()) {
      onNotice("浏览器预览模式无法导出 SQLite 术语表");
      return;
    }
    setBusy(true);
    try {
      const content = await ipc.glossaryExport(selectedProfile.id, format);
      const safeName =
        selectedProfile.name.replace(/[\\/:*?"<>|]/g, "_") || "glossary";
      const filename = `${safeName}.${format}`;
      triggerTextDownload(
        filename,
        content,
        format === "json"
          ? "application/json;charset=utf-8"
          : "text/csv;charset=utf-8",
      );
      setExportDialog({ open: true, format, filename, content });
      onNotice(`已生成 ${format.toUpperCase()} 导出文件：${filename}`);
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setBusy(false);
    }
  };

  const handleImportFileChange = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) return;
    const isCsv = file.name.toLowerCase().endsWith(".csv");
    const reqSeq = ++fileReadSeqRef.current;

    // Clear stale payload immediately and lock confirm button while reading the newly chosen file.
    setReadingFile(true);
    setImportDialog((prev) => ({
      ...prev,
      format: isCsv ? "csv" : "json",
      payload: "",
    }));

    const reader = new FileReader();
    reader.onload = () => {
      if (reqSeq !== fileReadSeqRef.current) return;
      const text = typeof reader.result === "string" ? reader.result : "";
      setImportDialog((prev) => ({
        ...prev,
        format: isCsv ? "csv" : "json",
        payload: text,
      }));
      setReadingFile(false);
    };
    reader.onerror = () => {
      if (reqSeq !== fileReadSeqRef.current) return;
      setReadingFile(false);
      onNotice(null, `读取本地文件「${file.name}」失败，请检查文件权限或 UTF-8 编码`);
    };
    reader.readAsText(file, "utf-8");
  };

  const handleConfirmImport = async () => {
    const payload = importDialog.payload.trim();
    if (!payload) {
      onNotice(null, "请先选择文件或粘贴导入内容");
      return;
    }
    if (!isTauriRuntime()) {
      onNotice("浏览器预览模式无法导入术语库");
      return;
    }

    setBusy(true);
    try {
      const targetProfileId =
        importDialog.format === "csv" ? selectedProfileId : null;
      const result = await ipc.glossaryImport(
        payload,
        importDialog.format,
        targetProfileId,
      );
      await onRefreshProfiles(result.profile.id);
      setImportDialog({ open: false, format: "json", payload: "" });
      onNotice(
        `已导入 ${result.imported_entries} 条术语至「${result.profile.name}」`,
      );
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message || "术语表导入失败，请检查格式");
    } finally {
      setBusy(false);
    }
  };

  const enabledCount = entries.filter((e) => e.enabled).length;

  return (
    <div className="grid min-h-0 flex-1 grid-cols-1 gap-4 overflow-hidden md:grid-cols-[256px_minmax(0,1fr)]">
      {/* Left: Glossary Profile List */}
      <div className="flex min-h-0 flex-col rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-3.5 py-2.5">
          <span className="text-xs font-semibold text-[var(--text-primary)]">
            术语分组 ({profiles.length})
          </span>
          <div className="flex items-center gap-1">
            <IconButton
              size="sm"
              subtle
              aria-label="导入 JSON / CSV 术语表"
              title="导入 JSON / CSV"
              onClick={() =>
                setImportDialog({ open: true, format: "json", payload: "" })
              }
            >
              <Upload className="h-3.5 w-3.5" strokeWidth={1.5} />
            </IconButton>
            <Button
              size="sm"
              variant="secondary"
              leftIcon={<Plus className="h-3.5 w-3.5" strokeWidth={1.6} />}
              onClick={() =>
                setProfileDialog({
                  open: true,
                  mode: "create",
                  id: null,
                  name: "",
                  description: "",
                })
              }
            >
              新建
            </Button>
          </div>
        </div>

        <ScrollArea className="flex-1 p-2">
          {profiles.length === 0 ? (
            <div className="flex flex-col items-center gap-2 px-3 py-8 text-center">
              <p className="text-xs font-medium text-[var(--text-primary)]">
                尚无自定义术语表
              </p>
              <p className="text-[11.5px] text-[var(--text-muted)]">
                按偶像团体、主播或作品建立分组，可显著提升人名与专词识别译准率。
              </p>
              <Button
                size="sm"
                variant="primary"
                leftIcon={<Plus className="h-3.5 w-3.5" strokeWidth={1.6} />}
                onClick={() =>
                  setProfileDialog({
                    open: true,
                    mode: "create",
                    id: null,
                    name: "",
                    description: "",
                  })
                }
              >
                新建第一个术语表
              </Button>
            </div>
          ) : (
            <div className="flex flex-col gap-1">
              {profiles.map((profile) => {
                const isSelected = profile.id === selectedProfileId;
                const refs = referencingPresetsMap.get(profile.id) ?? [];
                return (
                  <button
                    key={profile.id}
                    type="button"
                    onClick={() => void onSelectProfile(profile.id)}
                    className={`flex w-full flex-col gap-1.5 rounded-[var(--radius-control)] border px-2.5 py-2 text-left transition-[background-color,border-color] duration-[130ms] cursor-pointer ${
                      isSelected
                        ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
                        : "border-transparent hover:bg-[var(--bg-subtle)]"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span
                        className={`inline-flex min-w-0 items-center gap-1.5 text-[13px] font-medium ${
                          isSelected
                            ? "text-[var(--accent-text)]"
                            : "text-[var(--text-primary)]"
                        }`}
                      >
                        <LiveDot active={profile.is_active} />
                        <span className="truncate">{profile.name}</span>
                      </span>
                      {profile.is_active && (
                        <Badge
                          tone="live"
                          className="!px-1.5 !py-[1px] !text-[10px]"
                        >
                          活跃
                        </Badge>
                      )}
                    </div>

                    {profile.description && (
                      <p className="truncate text-[11px] text-[var(--text-muted)]">
                        {profile.description}
                      </p>
                    )}

                    {refs.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1 pt-0.5">
                        {refs.map((presetName) => (
                          <Badge
                            key={presetName}
                            tone="neutral"
                            className="!px-1.5 !py-[1px] !text-[10px]"
                          >
                            被「{presetName}」引用
                          </Badge>
                        ))}
                      </div>
                    )}
                  </button>
                );
              })}
            </div>
          )}
        </ScrollArea>
      </div>

      {/* Right: Selected Profile Terms Table */}
      <div className="flex min-h-0 flex-col overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        {selectedProfile ? (
          <>
            {/* Profile Action Header */}
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-3">
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="truncate text-sm font-semibold text-[var(--text-primary)]">
                    {selectedProfile.name}
                  </h2>
                  {selectedProfile.is_active && (
                    <Badge tone="live">当前活跃</Badge>
                  )}
                  <span className="kl-tabular text-xs text-[var(--text-muted)]">
                    共 {entries.length} 条 · 已启用 {enabledCount} 条
                  </span>
                </div>
                {selectedProfile.description && (
                  <p className="mt-0.5 truncate text-xs text-[var(--text-secondary)]">
                    {selectedProfile.description}
                  </p>
                )}
              </div>

              <div className="flex flex-wrap items-center gap-1.5">
                <Button
                  size="sm"
                  variant={selectedProfile.is_active ? "secondary" : "primary"}
                  active={selectedProfile.is_active}
                  loading={busy}
                  onClick={() => void handleToggleActiveProfile(selectedProfile)}
                >
                  {selectedProfile.is_active ? "停用" : "设为活跃"}
                </Button>

                <IconButton
                  size="sm"
                  subtle
                  aria-label="编辑术语表名称与说明"
                  title="编辑术语表信息"
                  onClick={() =>
                    setProfileDialog({
                      open: true,
                      mode: "edit",
                      id: selectedProfile.id,
                      name: selectedProfile.name,
                      description: selectedProfile.description,
                    })
                  }
                >
                  <Edit3 className="h-3.5 w-3.5" strokeWidth={1.5} />
                </IconButton>

                <IconButton
                  size="sm"
                  subtle
                  aria-label="删除当前术语表"
                  title="删除术语表"
                  onClick={() => setDeleteProfileTarget(selectedProfile)}
                >
                  <Trash2
                    className="h-3.5 w-3.5 text-[var(--status-danger)]"
                    strokeWidth={1.5}
                  />
                </IconButton>
              </div>
            </div>

            {/* Pipeline Sync Explanation Strip */}
            <div className="flex items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-window)] px-4 py-2 text-[11.5px] text-[var(--text-secondary)]">
              <Info
                className="h-3.5 w-3.5 shrink-0 text-[var(--accent-text)]"
                strokeWidth={1.5}
              />
              <span>
                当前活跃术语表会自动注入本地 Whisper{" "}
                <code className="kl-font-mono text-[11px] text-[var(--text-primary)]">
                  initial_prompt
                </code>
                、云端 ASR{" "}
                <code className="kl-font-mono text-[11px] text-[var(--text-primary)]">
                  keyterm
                </code>{" "}
                与实时翻译 Glossary Prompt。
              </span>
            </div>

            {/* Filter + Quick Actions Bar */}
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-2.5">
              <div className="flex min-w-[200px] flex-1 flex-wrap items-center gap-2">
                <div className="min-w-[160px] max-w-[240px] flex-1">
                  <Input
                    aria-label="检索术语"
                    value={searchQuery}
                    onChange={(e) => setSearchQuery(e.target.value)}
                    placeholder="搜索原词、读音、译名…"
                    leading={<Search className="h-3.5 w-3.5" strokeWidth={1.5} />}
                  />
                </div>
                <Select
                  aria-label="按分类筛选"
                  value={categoryFilter}
                  onChange={(e) => setCategoryFilter(e.target.value)}
                  options={[
                    { value: "all", label: "全部分类" },
                    ...CATEGORY_OPTIONS.filter((c) => c.value !== ""),
                    { value: "__none__", label: "未分类" },
                  ]}
                />
              </div>

              <div className="flex flex-wrap items-center gap-1.5">
                <Button
                  size="sm"
                  variant="secondary"
                  leftIcon={<Upload className="h-3.5 w-3.5" strokeWidth={1.5} />}
                  onClick={() =>
                    setImportDialog({ open: true, format: "csv", payload: "" })
                  }
                >
                  导入
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  leftIcon={<Download className="h-3.5 w-3.5" strokeWidth={1.5} />}
                  onClick={() => void handleExport("json")}
                >
                  导出 JSON
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  leftIcon={<Download className="h-3.5 w-3.5" strokeWidth={1.5} />}
                  onClick={() => void handleExport("csv")}
                >
                  导出 CSV
                </Button>
                <Button
                  size="sm"
                  variant="primary"
                  leftIcon={<Plus className="h-3.5 w-3.5" strokeWidth={1.6} />}
                  onClick={() => setAddingRow((v) => !v)}
                >
                  新增词条
                </Button>
              </div>
            </div>

            {/* Inline Quick-Add Row */}
            {addingRow && (
              <div className="flex flex-wrap items-end gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-4 py-3">
                <div className="min-w-[130px] flex-1">
                  <Input
                    label="日文原词 *"
                    value={newEntry.term}
                    onChange={(e) =>
                      setNewEntry((prev) => ({ ...prev, term: e.target.value }))
                    }
                    placeholder="如：星屑パレット"
                    onKeyDown={(e) => {
                      if (isConfirmEnterKey(e)) void handleAddEntry();
                    }}
                  />
                </div>
                <div className="min-w-[120px] flex-1">
                  <Input
                    label="假名读音"
                    value={newEntry.reading}
                    onChange={(e) =>
                      setNewEntry((prev) => ({
                        ...prev,
                        reading: e.target.value,
                      }))
                    }
                    placeholder="ほしくずぱれっと"
                    onKeyDown={(e) => {
                      if (isConfirmEnterKey(e)) void handleAddEntry();
                    }}
                  />
                </div>
                <div className="min-w-[130px] flex-1">
                  <Input
                    label="指定中文译名 *"
                    value={newEntry.translation}
                    onChange={(e) =>
                      setNewEntry((prev) => ({
                        ...prev,
                        translation: e.target.value,
                      }))
                    }
                    placeholder="星屑调色盘"
                    onKeyDown={(e) => {
                      if (isConfirmEnterKey(e)) void handleAddEntry();
                    }}
                  />
                </div>
                <div className="w-[136px]">
                  <Select
                    label="分类"
                    value={newEntry.category}
                    onChange={(e) =>
                      setNewEntry((prev) => ({
                        ...prev,
                        category: e.target.value,
                      }))
                    }
                    options={CATEGORY_OPTIONS}
                  />
                </div>
                <div className="min-w-[120px] flex-1">
                  <Input
                    label="备注"
                    value={newEntry.note}
                    onChange={(e) =>
                      setNewEntry((prev) => ({ ...prev, note: e.target.value }))
                    }
                    placeholder="团名 / 成员昵称"
                    onKeyDown={(e) => {
                      if (isConfirmEnterKey(e)) void handleAddEntry();
                    }}
                  />
                </div>
                <div className="flex items-center gap-1.5">
                  <Button
                    size="md"
                    variant="primary"
                    loading={busy}
                    onClick={() => void handleAddEntry()}
                  >
                    添加
                  </Button>
                  <IconButton
                    size="md"
                    aria-label="取消新增"
                    onClick={() => setAddingRow(false)}
                  >
                    <X className="h-3.5 w-3.5" strokeWidth={1.5} />
                  </IconButton>
                </div>
              </div>
            )}

            {/* Compact Entries Table */}
            <ScrollArea className="flex-1">
              {filteredEntries.length === 0 ? (
                <div className="p-6">
                  <EmptyState
                    icon={<Sparkles className="h-4 w-4" strokeWidth={1.5} />}
                    title={
                      entries.length === 0
                        ? "当前术语表还没有词条"
                        : "未找到匹配的词条"
                    }
                    description={
                      entries.length === 0
                        ? "添加成员名字、昵称、团名或直播常见应援词，让识别与翻译更贴合你的看播语境。"
                        : "尝试更换搜索关键词或清除分类筛选。"
                    }
                    action={
                      entries.length === 0 ? (
                        <Button
                          size="sm"
                          variant="primary"
                          leftIcon={
                            <Plus className="h-3.5 w-3.5" strokeWidth={1.6} />
                          }
                          onClick={() => setAddingRow(true)}
                        >
                          添加第一条术语
                        </Button>
                      ) : undefined
                    }
                  />
                </div>
              ) : (
                <table className="w-full border-collapse text-left text-xs">
                  <thead className="sticky top-0 z-10 border-b border-[var(--border-subtle)] bg-[var(--bg-window)] text-[11px] font-medium text-[var(--text-muted)]">
                    <tr>
                      <th className="w-[54px] px-3 py-2">启用</th>
                      <th className="px-3 py-2">日文原词</th>
                      <th className="px-3 py-2">假名读音</th>
                      <th className="px-3 py-2">指定译名</th>
                      <th className="px-3 py-2">分类</th>
                      <th className="px-3 py-2">备注</th>
                      <th className="w-[82px] px-3 py-2 text-right">操作</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredEntries.map((entry) => {
                      const isEditing = editingEntryId === entry.id;
                      const catLabel = getCategoryLabel(entry.category);

                      if (isEditing) {
                        return (
                          <tr
                            key={entry.id}
                            className="border-b border-[var(--border-subtle)] bg-[var(--accent-soft)]"
                          >
                            <td className="px-3 py-2">
                              <Switch
                                aria-label={`启用术语 ${entry.term}`}
                                checked={editDraft.enabled}
                                onChange={(enabled) =>
                                  setEditDraft((prev) => ({ ...prev, enabled }))
                                }
                              />
                            </td>
                            <td className="px-2 py-1.5">
                              <Input
                                aria-label="编辑日文原词"
                                value={editDraft.term}
                                onChange={(e) =>
                                  setEditDraft((prev) => ({
                                    ...prev,
                                    term: e.target.value,
                                  }))
                                }
                              />
                            </td>
                            <td className="px-2 py-1.5">
                              <Input
                                aria-label="编辑假名读音"
                                value={editDraft.reading}
                                onChange={(e) =>
                                  setEditDraft((prev) => ({
                                    ...prev,
                                    reading: e.target.value,
                                  }))
                                }
                              />
                            </td>
                            <td className="px-2 py-1.5">
                              <Input
                                aria-label="编辑指定译名"
                                value={editDraft.translation}
                                onChange={(e) =>
                                  setEditDraft((prev) => ({
                                    ...prev,
                                    translation: e.target.value,
                                  }))
                                }
                              />
                            </td>
                            <td className="px-2 py-1.5">
                              <Select
                                aria-label="编辑分类"
                                value={editDraft.category}
                                onChange={(e) =>
                                  setEditDraft((prev) => ({
                                    ...prev,
                                    category: e.target.value,
                                  }))
                                }
                                options={CATEGORY_OPTIONS}
                              />
                            </td>
                            <td className="px-2 py-1.5">
                              <Input
                                aria-label="编辑备注"
                                value={editDraft.note}
                                onChange={(e) =>
                                  setEditDraft((prev) => ({
                                    ...prev,
                                    note: e.target.value,
                                  }))
                                }
                              />
                            </td>
                            <td className="px-3 py-1.5 text-right">
                              <div className="inline-flex items-center gap-1">
                                <IconButton
                                  size="sm"
                                  active
                                  aria-label="保存词条修改"
                                  onClick={() =>
                                    void handleSaveEditedEntry(entry)
                                  }
                                >
                                  <Check
                                    className="h-3.5 w-3.5"
                                    strokeWidth={1.8}
                                  />
                                </IconButton>
                                <IconButton
                                  size="sm"
                                  aria-label="取消编辑"
                                  onClick={() => setEditingEntryId(null)}
                                >
                                  <X
                                    className="h-3.5 w-3.5"
                                    strokeWidth={1.5}
                                  />
                                </IconButton>
                              </div>
                            </td>
                          </tr>
                        );
                      }

                      return (
                        <tr
                          key={entry.id}
                          className={`border-b border-[var(--border-subtle)] transition-colors duration-[120ms] hover:bg-[var(--bg-subtle)] ${
                            entry.enabled ? "" : "opacity-55"
                          }`}
                        >
                          <td className="px-3 py-2">
                            <Switch
                              aria-label={`启用术语 ${entry.term}`}
                              checked={entry.enabled}
                              disabled={togglingEntryIds.has(entry.id)}
                              onChange={() =>
                                void handleToggleEntryEnabled(entry)
                              }
                            />
                          </td>
                          <td className="kl-font-jp px-3 py-2 font-medium text-[var(--text-primary)]">
                            {entry.term}
                          </td>
                          <td className="kl-font-jp px-3 py-2 text-[var(--text-muted)]">
                            {entry.reading || "—"}
                          </td>
                          <td className="px-3 py-2 font-medium text-[var(--text-primary)]">
                            {entry.translation}
                          </td>
                          <td className="px-3 py-2">
                            {catLabel ? (
                              <Badge
                                tone="neutral"
                                className="!px-2 !py-[1px] !text-[10.5px]"
                              >
                                {catLabel}
                              </Badge>
                            ) : (
                              <span className="text-[var(--text-muted)]">—</span>
                            )}
                          </td>
                          <td className="max-w-[180px] truncate px-3 py-2 text-[var(--text-secondary)]">
                            {entry.note || "—"}
                          </td>
                          <td className="px-3 py-2 text-right">
                            <div className="inline-flex items-center gap-0.5">
                              <IconButton
                                size="sm"
                                aria-label={`编辑词条 ${entry.term}`}
                                title="编辑词条"
                                onClick={() => startEditEntry(entry)}
                              >
                                <Edit3
                                  className="h-3.5 w-3.5"
                                  strokeWidth={1.5}
                                />
                              </IconButton>
                              <IconButton
                                size="sm"
                                aria-label={`删除词条 ${entry.term}`}
                                title="删除词条"
                                onClick={() => void handleDeleteEntry(entry)}
                              >
                                <Trash2
                                  className="h-3.5 w-3.5 text-[var(--status-danger)]"
                                  strokeWidth={1.5}
                                />
                              </IconButton>
                            </div>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
            </ScrollArea>
          </>
        ) : (
          <div className="flex flex-1 items-center justify-center p-6">
            <EmptyState
              icon={<Sparkles className="h-4 w-4" strokeWidth={1.5} />}
              title="选择或新建一个术语表"
              description="术语表按 ID 与场景预设绑定，切换场景时可自动联动切换对应团体或作品的专有名词库。"
              action={
                <Button
                  size="sm"
                  variant="primary"
                  leftIcon={<Plus className="h-3.5 w-3.5" strokeWidth={1.6} />}
                  onClick={() =>
                    setProfileDialog({
                      open: true,
                      mode: "create",
                      id: null,
                      name: "",
                      description: "",
                    })
                  }
                >
                  新建术语表
                </Button>
              }
            />
          </div>
        )}
      </div>

      {/* Create / Edit Profile Dialog */}
      <Dialog
        open={profileDialog.open}
        onClose={() => setProfileDialog((prev) => ({ ...prev, open: false }))}
        title={profileDialog.mode === "create" ? "新建术语表" : "编辑术语表"}
        description="按偶像团体、主播或作品整理专属人名、昵称与常用梗。"
        footer={
          <>
            <Button
              variant="ghost"
              onClick={() =>
                setProfileDialog((prev) => ({ ...prev, open: false }))
              }
            >
              取消
            </Button>
            <Button
              variant="primary"
              loading={busy}
              onClick={() => void handleSaveProfile()}
            >
              保存
            </Button>
          </>
        }
      >
        <div className="flex flex-col gap-3">
          <Input
            label="术语表名称 *"
            value={profileDialog.name}
            onChange={(e) =>
              setProfileDialog((prev) => ({ ...prev, name: e.target.value }))
            }
            placeholder="例如：星屑パレット / 常用直播应援词"
          />
          <Input
            label="简短说明"
            value={profileDialog.description}
            onChange={(e) =>
              setProfileDialog((prev) => ({
                ...prev,
                description: e.target.value,
              }))
            }
            placeholder="可选，记录所属团体或适用直播间"
          />
        </div>
      </Dialog>

      {/* Delete Profile Confirmation Dialog */}
      <Dialog
        open={deleteProfileTarget !== null}
        onClose={() => setDeleteProfileTarget(null)}
        title="删除术语表"
        description={
          deleteProfileTarget
            ? `确定要删除术语表「${deleteProfileTarget.name}」及其全部词条吗？`
            : undefined
        }
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteProfileTarget(null)}>
              取消
            </Button>
            <Button
              variant="danger"
              loading={busy}
              onClick={() => void handleConfirmDeleteProfile()}
            >
              确认删除
            </Button>
          </>
        }
      >
        <p className="text-xs leading-relaxed text-[var(--text-secondary)]">
          该操作不可撤销。
          {deleteProfileTarget &&
          (referencingPresetsMap.get(deleteProfileTarget.id)?.length ?? 0) >
            0 ? (
            <>
              {" "}
              当前有场景预设（
              {referencingPresetsMap.get(deleteProfileTarget.id)?.join("、")}
              ）引用了此术语表，删除后将自动解除这些预设的绑定。
            </>
          ) : null}
        </p>
      </Dialog>

      {/* Import JSON / CSV Dialog */}
      <Dialog
        open={importDialog.open}
        onClose={() => setImportDialog((prev) => ({ ...prev, open: false }))}
        title="导入术语表（JSON / CSV）"
        description={
          importDialog.format === "json"
            ? "JSON 导入会创建一个新的术语表（含名称、说明与词条）。"
            : selectedProfile
              ? `CSV 导入会将词条追加至当前术语表「${selectedProfile.name}」。`
              : "未选中术语表时，CSV 导入将自动新建一个分组。"
        }
        footer={
          <>
            <Button
              variant="ghost"
              onClick={() =>
                setImportDialog((prev) => ({ ...prev, open: false }))
              }
            >
              取消
            </Button>
            <Button
              variant="primary"
              loading={busy || readingFile}
              disabled={readingFile}
              onClick={() => void handleConfirmImport()}
            >
              {readingFile ? "正在读取文件…" : "确认导入"}
            </Button>
          </>
        }
      >
        <div className="flex flex-col gap-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <SegmentedTabs<GlossaryFormat>
              aria-label="导入格式"
              variant="control"
              value={importDialog.format}
              onChange={(format) =>
                setImportDialog((prev) => ({ ...prev, format }))
              }
              items={[
                { value: "json", label: "JSON（完整分组）" },
                { value: "csv", label: "CSV（词条列表）" },
              ]}
            />
            <div>
              <input
                ref={fileInputRef}
                type="file"
                accept=".json,.csv,application/json,text/csv"
                onChange={handleImportFileChange}
                className="hidden"
              />
              <Button
                size="sm"
                variant="secondary"
                leftIcon={<Upload className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => fileInputRef.current?.click()}
              >
                选择本地文件
              </Button>
            </div>
          </div>

          <textarea
            rows={7}
            value={importDialog.payload}
            onChange={(e) =>
              setImportDialog((prev) => ({ ...prev, payload: e.target.value }))
            }
            placeholder={
              importDialog.format === "json"
                ? '{\n  "profile": { "name": "偶像团 A", "description": "成员昵称" },\n  "entries": [\n    { "term": "星街すいせい", "reading": "ほしまちすいせい", "translation": "星街彗星", "category": "member", "enabled": true }\n  ]\n}'
                : "term,reading,translation,category,note,enabled\n星街すいせい,ほしまちすいせい,星街彗星,member,VTuber,true"
            }
            className="kl-font-mono w-full resize-y rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-window)] px-3 py-2 text-[11.5px] leading-relaxed text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent-border)] focus:outline-none"
          />
        </div>
      </Dialog>

      {/* Export Preview & Copy Dialog */}
      <Dialog
        open={exportDialog.open}
        onClose={() => setExportDialog((prev) => ({ ...prev, open: false }))}
        title={`已导出 ${exportDialog.format.toUpperCase()}（${exportDialog.filename}）`}
        description="已触发文件下载；如未自动弹出保存框，可直接一键复制下方内容。"
        footer={
          <>
            <Button
              variant="secondary"
              leftIcon={<Copy className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => {
                void navigator.clipboard
                  ?.writeText(exportDialog.content)
                  .then(() => onNotice("已复制导出内容到剪贴板"))
                  .catch(() => onNotice(null, "剪贴板写入失败"));
              }}
            >
              复制全部内容
            </Button>
            <Button
              variant="primary"
              onClick={() =>
                setExportDialog((prev) => ({ ...prev, open: false }))
              }
            >
              完成
            </Button>
          </>
        }
      >
        <textarea
          readOnly
          rows={8}
          value={exportDialog.content}
          className="kl-font-mono w-full resize-y rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-window)] px-3 py-2 text-[11.5px] leading-relaxed text-[var(--text-primary)] focus:outline-none"
        />
      </Dialog>
    </div>
  );
}
