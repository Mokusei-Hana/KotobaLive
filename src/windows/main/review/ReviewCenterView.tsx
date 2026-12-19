import { useCallback, useEffect, useState } from "react";
import { BookOpen, History, Layers } from "lucide-react";
import { SegmentedTabs } from "@/design-system";
import type { AppConfig } from "@/lib/ipc";
import { useAppStore } from "@/stores/appStore";
import { FlashcardReviewView } from "./FlashcardReviewView";
import { HistoryView } from "./HistoryView";
import { VocabView } from "./VocabView";
import { useAudioClipPlayer } from "./reviewUtils";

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
  const vocabStats = useAppStore((s) => s.vocabStats);
  const applyVocabStats = useAppStore((s) => s.applyVocabStats);
  const refreshVocabStatsStore = useAppStore((s) => s.refreshVocabStats);
  const invalidateVocabStats = useAppStore((s) => s.invalidateVocabStats);
  const audioPlayer = useAudioClipPlayer(onNotice);
  const { stop: stopAudio } = audioPlayer;

  const refreshVocabStats = useCallback(async () => {
    await refreshVocabStatsStore();
  }, [refreshVocabStatsStore]);

  useEffect(() => {
    void refreshVocabStats();
  }, [refreshVocabStats]);

  useEffect(() => {
    if (vocabStats) {
      onDueReviewCountChange?.(vocabStats.due_count);
    }
  }, [onDueReviewCountChange, vocabStats]);

  const handleTabChange = useCallback(
    (nextTab: ReviewSubTab) => {
      if (nextTab === subTab) return;
      void stopAudio();
      setSubTab(nextTab);
    },
    [stopAudio, subTab],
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
              icon: <History className="h-3.5 w-3.5 text-sky-500 dark:text-sky-400" strokeWidth={1.7} />,
            },
            {
              value: "vocab",
              label: "生词本",
              icon: <BookOpen className="h-3.5 w-3.5 text-emerald-500 dark:text-emerald-400" strokeWidth={1.7} />,
            },
            {
              value: "flashcards",
              label: "闪卡复习",
              icon: <Layers className="h-3.5 w-3.5 text-violet-500 dark:text-violet-400" strokeWidth={1.7} />,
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
          onStatsInvalidated={invalidateVocabStats}
          onSwitchTab={(tab) => handleTabChange(tab)}
          onNotice={onNotice}
        />
      )}
    </section>
  );
}
