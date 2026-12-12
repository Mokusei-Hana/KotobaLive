import { useMemo, useRef, useState } from "react";
import {
  ExternalLink,
  Pause,
  Play,
  RotateCcw,
  RotateCw,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import { Button, IconButton, Select } from "@/design-system";
import type {
  MediaCapabilities,
  MediaControlAction,
  MediaInfo,
  MediaJob,
  MediaPlayback,
} from "@/lib/ipc";
import {
  PLAYBACK_SPEED_OPTIONS,
  formatMediaTime,
  getJobProgressPercent,
} from "./mediaUtils";

export interface MediaPlaybackDockProps {
  capabilities: MediaCapabilities | null;
  media: MediaInfo | null;
  job: MediaJob | null;
  playback: MediaPlayback | null;
  isPlaybackForSelectedMedia: boolean;
  displayPositionMs: number;
  openingPlayer: boolean;
  onOpenPlayer: () => void;
  onControl: (action: MediaControlAction) => void;
}

export function MediaPlaybackDock({
  capabilities,
  media,
  job,
  playback,
  isPlaybackForSelectedMedia,
  displayPositionMs,
  openingPlayer,
  onOpenPlayer,
  onControl,
}: MediaPlaybackDockProps) {
  const [draggingMs, setDraggingMs] = useState<number | null>(null);
  const lastNonZeroVolumeRef = useRef(80);

  const durationMs = media?.duration_ms ?? 0;
  const effectivePosMs = draggingMs ?? (isPlaybackForSelectedMedia ? displayPositionMs : 0);
  const progressPct =
    durationMs > 0 ? Math.min(100, Math.max(0, (effectivePosMs / durationMs) * 100)) : 0;
  const recognizedPct = job ? getJobProgressPercent(job) : 0;

  const canOpenPlayer = Boolean(job) && (!capabilities || capabilities.libmpv);
  const isPaused = !playback || playback.paused || playback.ended;
  const volume = playback?.volume ?? 80;
  const speed = playback?.speed ?? 1;

  const speedOptions = useMemo(
    () =>
      PLAYBACK_SPEED_OPTIONS.map((v) => ({
        value: String(v),
        label: `${v}×`,
      })),
    [],
  );

  if (!job) return null;

  return (
    <div className="shrink-0 border-t border-[var(--border-subtle)] bg-[var(--bg-window)] px-4 py-2.5">
      <div className="mx-auto flex max-w-5xl items-center gap-3 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3.5 py-2 shadow-[var(--shadow-dock)]">
        {!isPlaybackForSelectedMedia ? (
          <div className="flex w-full items-center justify-between gap-3">
            <div className="min-w-0">
              <p className="text-[12.5px] font-medium text-[var(--text-primary)]">
                独立视频播放器未开启
              </p>
              <p className="truncate text-[11.5px] text-[var(--text-secondary)]">
                {capabilities && !capabilities.libmpv
                  ? "缺少 libmpv-2.dll，无法打开独立播放窗口；仍可查看和导出字幕。"
                  : "使用 libmpv 原生独立窗口播放视频，同时在主窗口同步滚动字幕与查词。"}
              </p>
            </div>
            <Button
              size="sm"
              variant="primary"
              loading={openingPlayer}
              disabled={!canOpenPlayer}
              leftIcon={<ExternalLink className="h-3.5 w-3.5" strokeWidth={1.7} />}
              onClick={onOpenPlayer}
            >
              打开独立播放窗口
            </Button>
          </div>
        ) : (
          <>
            {/* Transport Controls */}
            <div className="flex shrink-0 items-center gap-1">
              <IconButton
                size="sm"
                aria-label="后退 5 秒"
                title="后退 5 秒"
                onClick={() =>
                  onControl({
                    type: "seek",
                    value: Math.max(0, effectivePosMs - 5_000),
                  })
                }
              >
                <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.6} />
              </IconButton>

              <Button
                size="sm"
                variant="primary"
                aria-label={isPaused ? "播放" : "暂停"}
                title={
                  playback?.ended
                    ? "已播放到末尾，点击从头开始播放"
                    : isPaused
                      ? "播放"
                      : "暂停"
                }
                onClick={() =>
                  onControl({ type: isPaused ? "play" : "pause" })
                }
                className="!h-8 !w-8 !px-0"
              >
                {isPaused ? (
                  <Play className="h-3.5 w-3.5 translate-x-[0.5px]" strokeWidth={1.9} />
                ) : (
                  <Pause className="h-3.5 w-3.5" strokeWidth={1.9} />
                )}
              </Button>

              <IconButton
                size="sm"
                aria-label="前进 5 秒"
                title="前进 5 秒"
                onClick={() =>
                  onControl({
                    type: "seek",
                    value: Math.min(durationMs, effectivePosMs + 5_000),
                  })
                }
              >
                <RotateCw className="h-3.5 w-3.5" strokeWidth={1.6} />
              </IconButton>
            </div>

            {/* Seek Timeline (commit seek on pointer up to avoid thrashing ASR) */}
            <div className="flex min-w-0 flex-1 items-center gap-2.5">
              <span className="kl-tabular kl-font-mono w-[52px] shrink-0 text-right text-[11.5px] text-[var(--text-primary)]">
                {formatMediaTime(effectivePosMs)}
              </span>

              <div className="relative flex h-6 flex-1 items-center">
                {/* Base track */}
                <div className="pointer-events-none relative h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                  {/* Recognized coverage hint */}
                  <div
                    className="absolute inset-y-0 left-0 rounded-full bg-[var(--accent-soft-strong)] transition-[width] duration-300"
                    style={{ width: `${recognizedPct}%` }}
                  />
                  {/* Played progress */}
                  <div
                    className="absolute inset-y-0 left-0 rounded-full bg-[var(--accent-solid)]"
                    style={{ width: `${progressPct}%` }}
                  />
                </div>
                <input
                  type="range"
                  aria-label="播放进度"
                  min={0}
                  max={Math.max(1, durationMs)}
                  step={100}
                  value={Math.min(Math.max(0, effectivePosMs), Math.max(1, durationMs))}
                  onChange={(e) => setDraggingMs(Number(e.target.value))}
                  onPointerUp={(e) => {
                    const target = Number((e.target as HTMLInputElement).value);
                    setDraggingMs(null);
                    onControl({ type: "seek", value: Math.round(target) });
                  }}
                  onKeyUp={(e) => {
                    if (
                      e.key === "ArrowLeft" ||
                      e.key === "ArrowRight" ||
                      e.key === "Home" ||
                      e.key === "End"
                    ) {
                      const target = Number((e.target as HTMLInputElement).value);
                      setDraggingMs(null);
                      onControl({ type: "seek", value: Math.round(target) });
                    }
                  }}
                  className="absolute inset-0 h-full w-full cursor-pointer opacity-0"
                />
              </div>

              <span className="kl-tabular kl-font-mono w-[52px] shrink-0 text-[11.5px] text-[var(--text-muted)]">
                {formatMediaTime(durationMs)}
              </span>
            </div>

            {/* Speed, Volume & Close Player */}
            <div className="flex shrink-0 items-center gap-2 border-l border-[var(--border-subtle)] pl-2.5">
              <div className="w-[68px]">
                <Select
                  aria-label="播放倍速"
                  value={String(
                    PLAYBACK_SPEED_OPTIONS.includes(
                      speed as (typeof PLAYBACK_SPEED_OPTIONS)[number],
                    )
                      ? speed
                      : 1,
                  )}
                  options={speedOptions}
                  onChange={(e) =>
                    onControl({ type: "speed", value: Number(e.target.value) })
                  }
                  className="!h-7 !text-[11.5px]"
                />
              </div>

              <div className="hidden items-center gap-1.5 sm:flex">
                <IconButton
                  size="sm"
                  aria-label={volume <= 0 ? "取消静音" : "静音"}
                  title={volume <= 0 ? "取消静音" : "静音"}
                  onClick={() => {
                    if (volume > 0) {
                      lastNonZeroVolumeRef.current = volume;
                      onControl({ type: "volume", value: 0 });
                    } else {
                      onControl({
                        type: "volume",
                        value: lastNonZeroVolumeRef.current || 80,
                      });
                    }
                  }}
                >
                  {volume <= 0 ? (
                    <VolumeX className="h-3.5 w-3.5" strokeWidth={1.6} />
                  ) : (
                    <Volume2 className="h-3.5 w-3.5" strokeWidth={1.6} />
                  )}
                </IconButton>
                <input
                  type="range"
                  aria-label="音量"
                  min={0}
                  max={100}
                  step={1}
                  value={Math.round(volume)}
                  onChange={(e) =>
                    onControl({ type: "volume", value: Number(e.target.value) })
                  }
                  className="h-1 w-16 cursor-pointer accent-[var(--accent-solid)]"
                />
              </div>

              <IconButton
                size="sm"
                subtle
                aria-label="关闭独立播放窗口"
                title="关闭独立播放窗口（全片识别任务仍会在后台继续）"
                onClick={() => onControl({ type: "close" })}
              >
                <X className="h-3.5 w-3.5" strokeWidth={1.6} />
              </IconButton>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
