import { useEffect, useRef, useState } from "react";
import { Download, FolderOpen } from "lucide-react";
import {
  Button,
  Dialog,
  Input,
  SegmentedTabs,
} from "@/design-system";
import { type VocabListFilter, ipc, parseAppError } from "@/lib/ipc";
import {
  buildDefaultExportPath,
  formatDateStamp,
  isTauriRuntime,
} from "./reviewUtils";

type ExportScope = "filtered" | "all";

export interface VocabExportTsvDialogProps {
  open: boolean;
  appDataDir?: string;
  activeFilter: VocabListFilter | null;
  hasActiveFilter: boolean;
  onClose: () => void;
  onPickSavePath?: (opts: {
    defaultName: string;
    extension: string;
  }) => Promise<string | null>;
  onNotice: (status: string | null, error?: string | null) => void;
}

export function VocabExportTsvDialog({
  open,
  appDataDir,
  activeFilter,
  hasActiveFilter,
  onClose,
  onPickSavePath,
  onNotice,
}: VocabExportTsvDialogProps) {
  const [scope, setScope] = useState<ExportScope>("all");
  const [outputPath, setOutputPath] = useState("");
  const [exporting, setExporting] = useState(false);
  const [picking, setPicking] = useState(false);
  const openInstanceSeqRef = useRef(0);
  const mountedRef = useRef(true);

  const defaultName = `kotobalive_vocab_${formatDateStamp()}.tsv`;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      openInstanceSeqRef.current += 1;
    };
  }, []);

  useEffect(() => {
    openInstanceSeqRef.current += 1;
    setExporting(false);
    if (!open) return;
    setScope(hasActiveFilter ? "filtered" : "all");
    setOutputPath(buildDefaultExportPath(appDataDir, defaultName));
  }, [appDataDir, defaultName, hasActiveFilter, open]);

  const handlePickPath = async () => {
    if (!onPickSavePath) return;
    setPicking(true);
    try {
      const picked = await onPickSavePath({
        defaultName,
        extension: "tsv",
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
    if (exporting) return;
    const trimmed = outputPath.trim();
    if (!trimmed) {
      onNotice(null, "请先填写或选择 TSV 导出路径。");
      return;
    }
    if (!isTauriRuntime()) {
      onNotice(null, "浏览器预览模式无法导出本地文件。");
      return;
    }

    const instanceSeq = openInstanceSeqRef.current;
    setExporting(true);
    try {
      // Strip pagination fields so filtered export always outputs all matching vocab rows.
      const filterToUse: VocabListFilter | null =
        scope === "filtered" && activeFilter
          ? {
              query: activeFilter.query,
              tag: activeFilter.tag,
              state: activeFilter.state,
              due_only: activeFilter.due_only,
              unsynced_anki_only: activeFilter.unsynced_anki_only,
            }
          : null;
      const res = await ipc.vocabExportTsv(trimmed, filterToUse);
      onNotice(
        `已导出 ${res.exported_count} 条生词至 ${res.output_path}`,
        null,
      );
      if (mountedRef.current && openInstanceSeqRef.current === instanceSeq) {
        onClose();
      }
    } catch (err) {
      onNotice(null, `导出 TSV 失败：${parseAppError(err).message}`);
    } finally {
      if (mountedRef.current && openInstanceSeqRef.current === instanceSeq) {
        setExporting(false);
      }
    }
  };

  return (
    <Dialog
      open={open}
      onClose={() => !exporting && onClose()}
      title="导出生词本为 TSV"
      description="输出 UTF-8 制表符分隔文本，可直接导入 Anki、Excel 或 Notion。"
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
            导出 TSV
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3.5">
        <div className="flex flex-col gap-1.5">
          <span className="text-xs font-medium text-[var(--text-secondary)]">
            导出范围
          </span>
          <SegmentedTabs<ExportScope>
            aria-label="选择 TSV 导出范围"
            variant="control"
            value={scope}
            onChange={setScope}
            items={[
              { value: "all", label: "全部生词" },
              { value: "filtered", label: "当前筛选结果" },
            ]}
          />
        </div>

        <div className="flex items-end gap-2">
          <div className="min-w-0 flex-1">
            <Input
              label="保存路径"
              value={outputPath}
              onChange={(e) => setOutputPath(e.target.value)}
              placeholder="例如 D:\Exports\vocab.tsv"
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
