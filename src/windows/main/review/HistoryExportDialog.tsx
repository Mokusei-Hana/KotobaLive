import { useEffect, useRef, useState } from "react";
import { Download, FolderOpen } from "lucide-react";
import {
  Button,
  Dialog,
  Input,
  SegmentedTabs,
} from "@/design-system";
import {
  type ExportFormat,
  type SessionSummary,
  type SubtitleDisplayMode,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import {
  buildDefaultExportPath,
  formatDateStamp,
  isTauriRuntime,
  sanitizeFileName,
} from "./reviewUtils";

export interface HistoryExportDialogProps {
  open: boolean;
  session: SessionSummary | null;
  appDataDir?: string;
  onClose: () => void;
  onPickSavePath?: (opts: {
    defaultName: string;
    extension: string;
  }) => Promise<string | null>;
  onNotice: (status: string | null, error?: string | null) => void;
}

export function HistoryExportDialog({
  open,
  session,
  appDataDir,
  onClose,
  onPickSavePath,
  onNotice,
}: HistoryExportDialogProps) {
  const [format, setFormat] = useState<ExportFormat>("srt");
  const [contentMode, setContentMode] =
    useState<SubtitleDisplayMode>("bilingual");
  const [outputPath, setOutputPath] = useState("");
  const [exporting, setExporting] = useState(false);
  const [picking, setPicking] = useState(false);
  const openInstanceSeqRef = useRef(0);
  const mountedRef = useRef(true);

  const extension = format === "srt" ? "srt" : "md";

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      openInstanceSeqRef.current += 1;
    };
  }, []);

  const sessionId = session?.id ?? null;
  useEffect(() => {
    openInstanceSeqRef.current += 1;
    setExporting(false);
  }, [open, sessionId]);

  const makeDefaultName = (sess: SessionSummary | null, ext: string) => {
    const stem = sanitizeFileName(sess?.title || "session", "kotobalive_session");
    return `${stem}_${formatDateStamp(sess?.started_at)}.${ext}`;
  };

  useEffect(() => {
    if (!open || !session) return;
    const defaultName = makeDefaultName(session, extension);
    setOutputPath(buildDefaultExportPath(appDataDir, defaultName));
  }, [appDataDir, extension, open, session]);

  const handlePickPath = async () => {
    if (!onPickSavePath || !session) return;
    setPicking(true);
    try {
      const picked = await onPickSavePath({
        defaultName: makeDefaultName(session, extension),
        extension,
      });
      if (picked && picked.trim()) {
        setOutputPath(picked.trim());
      }
    } catch (err) {
      onNotice(null, `选择保存路径失败：${parseAppError(err).message}`);
    } finally {
      setPicking(false);
    }
  };

  const handleExport = async () => {
    if (!session || exporting) return;
    const trimmedPath = outputPath.trim();
    if (!trimmedPath) {
      onNotice(null, "请先填写或选择导出文件保存路径。");
      return;
    }
    if (!isTauriRuntime()) {
      onNotice(null, "浏览器预览模式无法写入本地文件。");
      return;
    }

    const instanceSeq = openInstanceSeqRef.current;
    setExporting(true);
    try {
      const res = await ipc.historyExportSession(
        session.id,
        format,
        contentMode !== "original_only",
        trimmedPath,
        contentMode,
      );
      onNotice(
        `已导出 ${res.utterance_count} 条字幕至 ${res.output_path}`,
        null,
      );
      if (mountedRef.current && openInstanceSeqRef.current === instanceSeq) {
        onClose();
      }
    } catch (err) {
      onNotice(null, `导出会话失败：${parseAppError(err).message}`);
    } finally {
      if (mountedRef.current && openInstanceSeqRef.current === instanceSeq) {
        setExporting(false);
      }
    }
  };

  return (
    <Dialog
      open={open && session !== null}
      onClose={() => !exporting && onClose()}
      title="导出会话字幕"
      description={
        session
          ? `「${session.title}」· 共 ${session.utterance_count} 句`
          : undefined
      }
      footer={
        <>
          <Button variant="ghost" size="sm" onClick={onClose} disabled={exporting}>
            取消
          </Button>
          <Button
            variant="primary"
            size="sm"
            loading={exporting}
            leftIcon={<Download className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={() => void handleExport()}
          >
            导出文件
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3.5">
        <div className="flex flex-col gap-1.5">
          <span className="text-xs font-medium text-[var(--text-secondary)]">
            导出格式
          </span>
          <SegmentedTabs<ExportFormat>
            aria-label="选择导出格式"
            variant="control"
            value={format}
            onChange={setFormat}
            items={[
              { value: "srt", label: "SRT 字幕 (.srt)" },
              { value: "markdown", label: "Markdown 笔记 (.md)" },
            ]}
          />
        </div>

        <div className="flex flex-col gap-1.5">
          <span className="text-xs font-medium text-[var(--text-secondary)]">
            字幕内容模式
          </span>
          <SegmentedTabs<SubtitleDisplayMode>
            aria-label="选择导出字幕内容模式"
            variant="control"
            value={contentMode}
            onChange={setContentMode}
            items={[
              { value: "bilingual", label: "双语（原文+译文）" },
              { value: "original_only", label: "仅原文（日语）" },
              { value: "translated_only", label: "仅译文" },
            ]}
          />
          <p className="text-[11px] text-[var(--text-muted)]">
            {contentMode === "bilingual"
              ? format === "srt"
                ? "每条时间轴同时包含日语原文与中文译文。"
                : "每条日语原文下方附带引用格式的中文译文。"
              : contentMode === "original_only"
                ? "仅导出日语原文字幕，不含中文译文。"
                : "仅导出中文译文（缺少译文的条目将回退保留原文）。"}
          </p>
        </div>

        <div className="flex items-end gap-2">
          <div className="min-w-0 flex-1">
            <Input
              label="保存路径"
              value={outputPath}
              onChange={(e) => setOutputPath(e.target.value)}
              placeholder={`例如 D:\\Exports\\session.${extension}`}
              className="kl-font-mono !text-xs"
            />
          </div>
          {onPickSavePath && (
            <Button
              variant="secondary"
              size="md"
              loading={picking}
              leftIcon={<FolderOpen className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => void handlePickPath()}
            >
              浏览
            </Button>
          )}
        </div>
      </div>
    </Dialog>
  );
}
