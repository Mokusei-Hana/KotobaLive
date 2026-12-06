import { useCallback, useEffect, useState } from "react";
import { BookOpen, History, Layers } from "lucide-react";
import { SegmentedTabs } from "@/design-system";
import { type AppConfig, type VocabStats, ipc } from "@/lib/ipc";
import { FlashcardReviewView } from "./FlashcardReviewView";
import { HistoryView } from "./HistoryView";
import { VocabView } from "./VocabView";
import { isTauriRuntime, useAudioClipPlayer } from "./reviewUtils";

export type ReviewSubTab = "history" | "vocab" | "flashcards";

export interface ReviewCenterViewProps {
  config: AppConfig;
  appDataDir?: string;
  onDueReviewCountChange?: (dueCount: number) => void;
  onNavigateSettings?: () => void;
  onNotice: (status: string | null, error?: string | null) => void;
  onPickSavePath?: (opts: {
    defaultName: string;
    extension: string;
  }) => Promise<string | null>;
}

export function ReviewCenterView({
  config,
  appDataDir,
  onDueReviewCountChange,
  onNavigateSettings,
  onNotice,
  onPickSavePath,
}: ReviewCenterViewProps) {
  const [subTab, setSubTab] = useState<ReviewSubTab>("history");
  const [vocabStats, setVocabStats] = useState<VocabStats | null>(null);
  const audioPlayer = useAudioClipPlayer(onNotice);

  const applyVocabStats = useCallback(
    (stats: VocabStats) => {
      setVocabStats(stats);
      onDueReviewCountChange?.(stats.due_count);
    },
    [onDueReviewCountChange],
  );

  const refreshVocabStats = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const stats = await ipc.vocabGetStats();
      applyVocabStats(stats);
    } catch {
      // Non-blocking stats refresh; ignore transient startup errors.
    }
  }, [applyVocabStats]);

  useEffect(() => {
    void refreshVocabStats();
  }, [refreshVocabStats]);

  const handleTabChange = useCallback(
    (nextTab: ReviewSubTab) => {
      if (nextTab === subTab) return;
      void audioPlayer.stop();
      setSubTab(nextTab);
    },
    [audioPlayer, subTab],
  );

  const dueCount = vocabStats?.due_count ?? 0;

  return (
    <section className="mx-auto flex min-h-0 w-full max-w-6xl flex-1 flex-col gap-3.5 overflow-hidden px-5 py-4">
      {/* Top Restrained Segmented Sub-Navigation */}
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2">
        <SegmentedTabs<ReviewSubTab>
          aria-label="回顾中心子视图"
          variant="pill"
          value={subTab}
          onChange={handleTabChange}
          items={[
            {
              value: "history",
              label: "会话历史",
              icon: <History className="h-3.5 w-3.5" strokeWidth={1.5} />,
            },
            {
              value: "vocab",
              label: "生词本",
              icon: <BookOpen className="h-3.5 w-3.5" strokeWidth={1.5} />,
            },
            {
              value: "flashcards",
              label: "闪卡复习",
              icon: <Layers className="h-3.5 w-3.5" strokeWidth={1.5} />,
              badge: dueCount > 0 ? dueCount : undefined,
            },
          ]}
        />

        <p className="text-xs text-[var(--text-muted)]">
          {subTab === "history"
            ? "按场次回溯双语时间轴 · 检索定位、回放原声与点词收藏"
            : subTab === "vocab"
              ? "整理语境笔记与永久原声 · 支持 AnkiConnect 与 TSV 导出"
              : "静谧 FSRS 间隔重复复习 · Space 翻面，1–4 评分"}
        </p>
      </div>

      {/* Sub-Views */}
      {subTab === "history" && (
        <HistoryView
          config={config}
          appDataDir={appDataDir}
          audioPlayer={audioPlayer}
          onVocabMutated={refreshVocabStats}
          onNavigateSettings={onNavigateSettings}
          onNotice={onNotice}
          onPickSavePath={onPickSavePath}
        />
      )}

      {subTab === "vocab" && (
        <VocabView
          stats={vocabStats}
          appDataDir={appDataDir}
          audioPlayer={audioPlayer}
          onVocabMutated={refreshVocabStats}
          onNotice={onNotice}
          onPickSavePath={onPickSavePath}
        />
      )}

      {subTab === "flashcards" && (
        <FlashcardReviewView
          audioPlayer={audioPlayer}
          onStatsUpdated={applyVocabStats}
          onSwitchTab={(tab) => handleTabChange(tab)}
          onNotice={onNotice}
        />
      )}
    </section>
  );
}
