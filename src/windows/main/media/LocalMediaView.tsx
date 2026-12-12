import { useCallback, useMemo, useState } from "react";
import {
  type AnchorRectLike,
  WordLookupPopover,
  type WordLookupSavePayload,
  type WordLookupSentenceContext,
} from "@/components";
import {
  type AppConfig,
  type SubtitleToken,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";
import { MediaCapabilityBanner } from "./MediaCapabilityBanner";
import { MediaJobSidebar } from "./MediaJobSidebar";
import { MediaPlaybackDock } from "./MediaPlaybackDock";
import {
  type ActiveMediaTokenSelection,
  MediaSubtitleTimeline,
} from "./MediaSubtitleTimeline";
import type { DisplayMediaCue } from "./mediaUtils";
import { useLocalMediaController } from "./useLocalMediaController";

export interface LocalMediaViewProps {
  config: AppConfig;
  onToggleFurigana: () => void;
  onNavigateAsrSettings: () => void;
  onNavigateTranslationSettings: () => void;
  onNavigateDictionarySettings: () => void;
  onVocabMutated?: () => Promise<void>;
  onNotice: (status: string | null, error?: string | null) => void;
}

interface ActiveMediaLookupState {
  cue: DisplayMediaCue;
  token: SubtitleToken;
  tokenIndex: number;
  anchorRect: AnchorRectLike;
}

function toAnchorRectLike(rect: DOMRect): AnchorRectLike {
  return {
    top: Math.round(rect.top * 10) / 10,
    bottom: Math.round(rect.bottom * 10) / 10,
    left: Math.round(rect.left * 10) / 10,
    right: Math.round(rect.right * 10) / 10,
    width: Math.round(rect.width * 10) / 10,
    height: Math.round(rect.height * 10) / 10,
  };
}

export function LocalMediaView({
  config,
  onToggleFurigana,
  onNavigateAsrSettings,
  onNavigateTranslationSettings,
  onNavigateDictionarySettings,
  onVocabMutated,
  onNotice,
}: LocalMediaViewProps) {
  const controller = useLocalMediaController({ onNotice });
  const [lookup, setLookup] = useState<ActiveMediaLookupState | null>(null);

  const selectedToken: ActiveMediaTokenSelection | null = useMemo(
    () =>
      lookup
        ? { cueId: lookup.cue.id, tokenIndex: lookup.tokenIndex }
        : null,
    [lookup],
  );

  const sentenceContext: WordLookupSentenceContext | null = useMemo(() => {
    if (!lookup) return null;
    return {
      utteranceId: lookup.cue.id,
      textJa: lookup.cue.text,
      translation: lookup.cue.translation,
      timestampMs: lookup.cue.start_ms,
      hasAudioClip: false,
      tokenIndex: lookup.tokenIndex,
    };
  }, [lookup]);

  // Per docs/LOCAL_MEDIA.md section 5: cue.id is NOT a history utterance_id; never pass it to source_utterance_id.
  const handleSaveMediaVocab = useCallback(
    async (payload: WordLookupSavePayload): Promise<boolean> => {
      const lemma = payload.token.lemma || payload.token.surface;
      if (!isTauriRuntime()) {
        onNotice(`已收藏生词「${lemma}」`, null);
        return true;
      }
      try {
        await ipc.vocabAdd({
          lemma,
          surface: payload.token.surface,
          reading: payload.token.reading,
          pos: payload.token.pos,
          meaning_summary: payload.primaryMeaning,
          ai_note: payload.aiExplanation ?? null,
          example_sentence_ja: payload.sentenceContext.textJa,
          example_translation: payload.sentenceContext.translation ?? null,
          source_utterance_id: null,
          duplicate_strategy: "update_existing",
        });
        onNotice(`已收藏生词「${lemma}」`, null);
        await onVocabMutated?.();
        return true;
      } catch (err) {
        onNotice(null, `收藏生词失败：${parseAppError(err).message}`);
        throw err;
      }
    },
    [onNotice, onVocabMutated],
  );

  const handleSeekToCue = useCallback(
    async (startMs: number) => {
      if (!controller.selectedJob) return;
      if (!controller.isPlaybackForSelectedMedia) {
        if (controller.capabilities && !controller.capabilities.libmpv) {
          onNotice(null, "缺少 libmpv-2.dll，无法打开独立播放窗口定位。");
          return;
        }
        if (!(await controller.openPlayerForSelected())) return;
      }
      await controller.sendPlaybackControl({ type: "seek", value: startMs });
    },
    [controller, onNotice],
  );

  const handleTokenClick = useCallback(
    (payload: {
      cue: DisplayMediaCue;
      token: SubtitleToken;
      tokenIndex: number;
      anchorRect: DOMRect;
    }) => {
      setLookup({
        cue: payload.cue,
        token: payload.token,
        tokenIndex: payload.tokenIndex,
        anchorRect: toAnchorRectLike(payload.anchorRect),
      });
    },
    [],
  );

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-[var(--bg-window)]">
      <MediaCapabilityBanner
        capabilities={controller.capabilities}
        loading={controller.capabilitiesLoading}
        isCloudAsrSelected={config.asr.provider !== "local_whisper"}
        onRefresh={() => void controller.refreshSnapshot()}
        onNavigateAsrSettings={onNavigateAsrSettings}
      />

      <div className="flex min-h-0 flex-1 overflow-hidden">
        <MediaJobSidebar
          capabilities={controller.capabilities}
          jobs={controller.jobs}
          mediaMap={controller.mediaMap}
          selectedJobId={controller.selectedJobId}
          activePlaybackMediaId={controller.playback?.media_id ?? null}
          importMode={controller.importMode}
          onImportModeChange={controller.setImportMode}
          importTranslate={controller.importTranslate}
          onImportTranslateChange={controller.setImportTranslate}
          importing={controller.importing}
          onImport={() => void controller.importAndStart()}
          onRefresh={() => void controller.refreshSnapshot()}
          onSelectJob={(id) => {
            setLookup(null);
            controller.selectJob(id);
          }}
          onControlJob={(jobId, action) =>
            void controller.controlJob(jobId, action)
          }
        />

        <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
          <MediaSubtitleTimeline
            job={controller.selectedJob}
            media={controller.selectedMedia}
            cues={controller.cues}
            cuesLoading={controller.cuesLoading}
            activeCueIndex={controller.activeCueIndex}
            isPlaybackForSelectedMedia={controller.isPlaybackForSelectedMedia}
            startingJob={controller.startingJob}
            exporting={controller.exporting}
            playingClipCueId={controller.playingClipCueId}
            tokensByText={controller.tokensByText}
            showFurigana={config.overlay.show_furigana}
            selectedToken={selectedToken}
            onToggleFurigana={onToggleFurigana}
            onSwitchTrack={(track) => void controller.switchTrack(track)}
            onControlJob={(jobId, action) =>
              void controller.controlJob(jobId, action)
            }
            onRestartWithOptions={(opts) =>
              void controller.restartSelectedWithOptions(opts)
            }
            onSeekToCue={(startMs) => void handleSeekToCue(startMs)}
            onPlayCueClip={(cue) => void controller.playCueClip(cue)}
            onExport={(fmt) => void controller.exportSubtitles(fmt)}
            onEnsureTokens={controller.ensureTokensForText}
            onTokenClick={handleTokenClick}
            onNavigateAsrSettings={onNavigateAsrSettings}
            onNavigateTranslationSettings={onNavigateTranslationSettings}
            onImport={() => void controller.importAndStart()}
          />

          <MediaPlaybackDock
            capabilities={controller.capabilities}
            media={controller.selectedMedia}
            job={controller.selectedJob}
            playback={controller.playback}
            isPlaybackForSelectedMedia={controller.isPlaybackForSelectedMedia}
            displayPositionMs={controller.displayPositionMs}
            openingPlayer={controller.openingPlayer}
            onOpenPlayer={() => void controller.openPlayerForSelected()}
            onControl={(action) => void controller.sendPlaybackControl(action)}
          />
        </div>
      </div>

      <WordLookupPopover
        open={Boolean(lookup)}
        anchorRect={lookup?.anchorRect ?? null}
        token={lookup?.token ?? null}
        sentenceContext={sentenceContext}
        mode="workbench"
        onClose={() => setLookup(null)}
        onSaveVocab={handleSaveMediaVocab}
        onOpenDictionarySettings={onNavigateDictionarySettings}
      />
    </div>
  );
}
