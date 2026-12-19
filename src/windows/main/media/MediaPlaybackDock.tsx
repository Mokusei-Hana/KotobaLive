import { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowUpRight,
  Captions,
  CornerUpLeft,
  ExternalLink,
  Maximize2,
  Minimize2,
  Pause,
  PictureInPicture2,
  Play,
  RotateCcw,
  RotateCw,
  SlidersHorizontal,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import { Badge, Button, IconButton, Select } from "@/design-system";
import type {
  MediaCapabilities,
  MediaControlAction,
  MediaInfo,
  MediaJob,
  MediaLayout,
  MediaPlayback,
  MediaSubtitleMode,
  MediaVideoStyle,
  MediaVideoSubtitles,
} from "@/lib/ipc";
import {
  DEFAULT_VIDEO_STYLE,
  PLAYBACK_SPEED_OPTIONS,
  VIDEO_FONT_PRESETS,
  clampInt,
  extractFileName,
  formatMediaTime,
  getJobProgressPercent,
  isValidHexColor,
  sanitizeFontFamily,
} from "./mediaUtils";

export interface MediaPlaybackDockProps {
  capabilities: MediaCapabilities | null;
  selectedJob: MediaJob | null;
  selectedMedia: MediaInfo | null;
  playback: MediaPlayback | null;
  playbackMedia: MediaInfo | null;
  /** Job currently matching the active playback session (for recognized coverage bar). */
  playbackJob: MediaJob | null;
  isPlaybackForSelectedMedia: boolean;
  videoSubtitles: MediaVideoSubtitles;
  subscribePosition: (listener: (positionMs: number) => void) => () => void;
  openingPlayer: boolean;
  onOpenPlayer: (layout: MediaLayout) => void;
  onSelectPlayingJob: () => void;
  onControl: (action: MediaControlAction) => void;
  onUpdateVideoSubtitles: (next: MediaVideoSubtitles) => void;
  /** Called whenever the inline style panel toggles so parent can re-measure viewport. */
  onLayoutChange?: () => void;
}

const SUBTITLE_MODE_OPTIONS: ReadonlyArray<{
  value: MediaSubtitleMode;
  label: string;
}> = [
  { value: "bilingual", label: "画面双语" },
  { value: "original_only", label: "画面原文" },
  { value: "translated_only", label: "画面译文" },
  { value: "off", label: "关闭画面字幕" },
];

export function MediaPlaybackDock({
  capabilities,
  selectedJob,
  selectedMedia,
  playback,
  playbackMedia,
  playbackJob,
  isPlaybackForSelectedMedia,
  videoSubtitles,
  subscribePosition,
  openingPlayer,
  onOpenPlayer,
  onSelectPlayingJob,
  onControl,
  onUpdateVideoSubtitles,
  onLayoutChange,
}: MediaPlaybackDockProps) {
  const [positionMs, setPositionMs] = useState(0);
  const [draggingMs, setDraggingMs] = useState<number | null>(null);
  const [styleOpen, setStyleOpen] = useState(false);
  const [fontDraft, setFontDraft] = useState(videoSubtitles.style.font_family);
  const lastNonZeroVolumeRef = useRef(80);

  // Subscribe to interpolated playback clock strictly inside the dock (isolated from subtitle list).
  useEffect(() => {
    return subscribePosition((nextPos) => {
      setPositionMs(nextPos);
    });
  }, [subscribePosition]);

  useEffect(() => {
    setFontDraft(videoSubtitles.style.font_family);
  }, [videoSubtitles.style.font_family]);

  useEffect(() => {
    onLayoutChange?.();
  }, [styleOpen, playback?.session_id, isPlaybackForSelectedMedia, onLayoutChange]);

  const speedOptions = useMemo(
    () =>
      PLAYBACK_SPEED_OPTIONS.map((v) => ({
        value: String(v),
        label: `${v}×`,
      })),
    [],
  );

  const canOpenPlayer = Boolean(selectedJob) && (!capabilities || capabilities.libmpv);

  // Hide the bottom playback dock when no player session is active so it never blocks the subtitle list.
  // Users can launch embedded or detached playback directly from the top toolbar.
  if (!playback) return null;

  const activeSubtitles = playback.subtitles ?? videoSubtitles;
  const durationMs = playback?.duration_ms || playbackMedia?.duration_ms || 0;
  const effectivePosMs = draggingMs ?? positionMs;
  const progressPct =
    durationMs > 0
      ? Math.min(100, Math.max(0, (effectivePosMs / durationMs) * 100))
      : 0;
  const recognizedPct = playbackJob ? getJobProgressPercent(playbackJob) : 0;

  const isPaused = !playback || playback.paused || playback.ended;
  const volume = playback?.volume ?? 80;
  const speed = playback?.speed ?? 1;
  const playbackFileName = playbackMedia
    ? extractFileName(playbackMedia.path)
    : playback
      ? `媒体 ${playback.media_id.slice(0, 8)}`
      : "";
  const selectedFileName = selectedMedia
    ? extractFileName(selectedMedia.path)
    : selectedJob
      ? `媒体 ${selectedJob.media_id.slice(0, 8)}`
      : "";

  const patchStyle = (patch: Partial<MediaVideoStyle>) => {
    onUpdateVideoSubtitles({
      mode: activeSubtitles.mode,
      style: {
        ...activeSubtitles.style,
        ...patch,
      },
    });
  };

  const commitFontFamily = (raw: string) => {
    const clean = sanitizeFontFamily(raw);
    setFontDraft(clean);
    patchStyle({ font_family: clean });
  };

  return (
    <div className="shrink-0 border-t border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2">
      <div className="flex flex-col gap-2">
        {!playback ? (
          /* No active playback session yet */
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="min-w-0 flex-1">
              <p className="truncate text-[12.5px] font-medium text-[var(--text-primary)]">
                播放器未开启 · {selectedFileName}
              </p>
              <p className="truncate text-[11px] text-[var(--text-secondary)]">
                {capabilities && !capabilities.libmpv
                  ? "缺少 libmpv-2.dll，无法播放；仍可浏览与导出已识别字幕。"
                  : "默认内嵌在主窗口播放，也可随时分离为独立窗口或全屏。"}
              </p>
            </div>
            <div className="flex shrink-0 flex-wrap items-center gap-1.5">
              <Button
                size="sm"
                variant="primary"
                loading={openingPlayer}
                disabled={!canOpenPlayer}
                leftIcon={<Play className="h-3.5 w-3.5" strokeWidth={1.8} />}
                onClick={() => onOpenPlayer("embedded")}
              >
                内嵌播放
              </Button>
              <Button
                size="sm"
                variant="secondary"
                loading={openingPlayer}
                disabled={!canOpenPlayer}
                leftIcon={<ExternalLink className="h-3.5 w-3.5" strokeWidth={1.6} />}
                onClick={() => onOpenPlayer("detached")}
                title="直接以独立原生窗口打开播放器"
              >
                独立窗口
              </Button>
            </div>
          </div>
        ) : (
          <>
            {/* Cross-file browsing banner when user selects another job while playback runs */}
            {!isPlaybackForSelectedMedia && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--accent-border)] bg-[var(--accent-soft)] px-2.5 py-1.5 text-[11.5px]">
                <div className="flex min-w-0 items-center gap-1.5 text-[var(--text-primary)]">
                  <Badge tone="live" className="!px-1.5 !py-0 !text-[10px]">
                    正在播放
                  </Badge>
                  <span className="truncate font-medium" title={playbackMedia?.path ?? playbackFileName}>
                    {playbackFileName}
                  </span>
                  <span className="kl-tabular shrink-0 text-[var(--text-secondary)]">
                    · 音轨 #{playback.track}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="secondary"
                    leftIcon={<CornerUpLeft className="h-3 w-3" strokeWidth={1.7} />}
                    onClick={onSelectPlayingJob}
                    className="!h-6 !px-2 !text-[11px]"
                  >
                    回到当前播放
                  </Button>
                  {selectedJob && (
                    <Button
                      size="sm"
                      variant="ghost"
                      loading={openingPlayer}
                      disabled={!canOpenPlayer}
                      leftIcon={<ArrowUpRight className="h-3 w-3" strokeWidth={1.7} />}
                      onClick={() => onOpenPlayer(playback.layout)}
                      className="!h-6 !px-2 !text-[11px]"
                      title={`切换播放当前浏览的 ${selectedFileName}`}
                    >
                      改播选中项
                    </Button>
                  )}
                </div>
              </div>
            )}

            {/* Row 1: Timeline Seek Bar */}
            <div className="flex items-center gap-2">
              <span className="kl-tabular kl-font-mono w-[48px] shrink-0 text-right text-[11px] text-[var(--text-primary)]">
                {formatMediaTime(effectivePosMs)}
              </span>

              <div className="relative flex h-5 flex-1 items-center">
                <div className="pointer-events-none relative h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                  <div
                    className="absolute inset-y-0 left-0 rounded-full bg-[var(--accent-soft-strong)] transition-[width] duration-300"
                    style={{ width: `${recognizedPct}%` }}
                  />
                  <div
                    className="absolute inset-y-0 left-0 rounded-full bg-[var(--accent-solid)]"
                    style={{ width: `${progressPct}%` }}
                  />
                </div>
                <input
                  key={playback.session_id}
                  type="range"
                  aria-label="播放进度"
                  onPointerCancel={() => setDraggingMs(null)}
                  min={0}
                  max={Math.max(1, durationMs)}
                  step={100}
                  value={Math.min(
                    Math.max(0, effectivePosMs),
                    Math.max(1, durationMs),
                  )}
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
                      e.key === "ArrowUp" ||
                      e.key === "ArrowDown" ||
                      e.key === "PageUp" ||
                      e.key === "PageDown" ||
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

              <span className="kl-tabular kl-font-mono w-[48px] shrink-0 text-[11px] text-[var(--text-muted)]">
                {formatMediaTime(durationMs)}
              </span>
            </div>

            {/* Row 2: Transport + Speed/Volume + Subtitle Mode + Window Layout Controls (wraps cleanly on narrow windows) */}
            <div className="flex flex-wrap items-center justify-between gap-2">
              {/* Left: Transport + Speed + Volume */}
              <div className="flex flex-wrap items-center gap-1.5">
                <div className="flex items-center gap-1">
                  <IconButton
                    size="sm"
                    aria-label="后退 5 秒"
                    title="后退 5 秒（←）"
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
                      playback.ended
                        ? "已播放到末尾，点击从头开始播放（空格）"
                        : isPaused
                          ? "播放（空格）"
                          : "暂停（空格）"
                    }
                    onClick={() =>
                      onControl({ type: isPaused ? "play" : "pause" })
                    }
                    className="!h-7 !w-8 !px-0"
                  >
                    {isPaused ? (
                      <Play
                        className="h-3.5 w-3.5 translate-x-[0.5px]"
                        strokeWidth={1.9}
                      />
                    ) : (
                      <Pause className="h-3.5 w-3.5" strokeWidth={1.9} />
                    )}
                  </Button>

                  <IconButton
                    size="sm"
                    aria-label="前进 5 秒"
                    title="前进 5 秒（→）"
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

                <div className="w-[66px]">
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
                    className="!h-7 !text-[11px]"
                  />
                </div>

                <div className="flex items-center gap-1">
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
                      onControl({
                        type: "volume",
                        value: Number(e.target.value),
                      })
                    }
                    className="h-1 w-14 cursor-pointer accent-[var(--accent-solid)]"
                  />
                </div>
              </div>

              {/* Right: Video Subtitles Mode + Style Toggle + Detach/Embed + Fullscreen + Close */}
              <div className="flex flex-wrap items-center gap-1.5">
                <div className="flex items-center gap-1">
                  <Captions
                    className="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]"
                    strokeWidth={1.6}
                  />
                  <div className="w-[104px]">
                    <Select
                      aria-label="画面字幕模式"
                      value={activeSubtitles.mode}
                      options={[...SUBTITLE_MODE_OPTIONS]}
                      onChange={(e) =>
                        onUpdateVideoSubtitles({
                          mode: e.target.value as MediaSubtitleMode,
                          style: activeSubtitles.style,
                        })
                      }
                      className="!h-7 !text-[11px]"
                    />
                  </div>
                  <IconButton
                    size="sm"
                    active={styleOpen}
                    aria-label="画面字幕样式设置"
                    title="展开/收起画面字幕样式设置（实时预览，独立于悬浮窗）"
                    onClick={() => setStyleOpen((v) => !v)}
                  >
                    <SlidersHorizontal className="h-3.5 w-3.5" strokeWidth={1.6} />
                  </IconButton>
                </div>

                <div className="h-4 w-px bg-[var(--border-subtle)]" />

                {/* Layout: Detach / Re-embed */}
                <Button
                  size="sm"
                  variant="secondary"
                  leftIcon={
                    playback.layout === "detached" ? (
                      <PictureInPicture2 className="h-3.5 w-3.5" strokeWidth={1.6} />
                    ) : (
                      <ExternalLink className="h-3.5 w-3.5" strokeWidth={1.6} />
                    )
                  }
                  onClick={() =>
                    onControl({
                      type: "layout",
                      value:
                        playback.layout === "detached"
                          ? "embedded"
                          : "detached",
                    })
                  }
                  title={
                    playback.layout === "detached"
                      ? "将视频重新嵌入主窗口"
                      : "分离到独立窗口播放（保持进度与识别）"
                  }
                  className="!h-7 !px-2 !text-[11.5px]"
                >
                  {playback.layout === "detached" ? "回嵌" : "独立窗"}
                </Button>

                {/* Fullscreen */}
                <IconButton
                  size="sm"
                  active={playback.fullscreen}
                  aria-label={playback.fullscreen ? "退出全屏" : "全屏播放"}
                  title={
                    playback.fullscreen
                      ? "退出全屏（Esc）"
                      : "进入全屏播放（F）"
                  }
                  onClick={() =>
                    onControl({
                      type: "fullscreen",
                      value: !playback.fullscreen,
                    })
                  }
                >
                  {playback.fullscreen ? (
                    <Minimize2 className="h-3.5 w-3.5" strokeWidth={1.6} />
                  ) : (
                    <Maximize2 className="h-3.5 w-3.5" strokeWidth={1.6} />
                  )}
                </IconButton>

                {/* Close Playback Session */}
                <IconButton
                  size="sm"
                  subtle
                  aria-label="关闭播放器"
                  title="关闭播放会话（全片识别任务仍会在后台继续）"
                  onClick={() => onControl({ type: "close" })}
                >
                  <X className="h-3.5 w-3.5" strokeWidth={1.6} />
                </IconButton>
              </div>
            </div>

            {/* Inline Video Subtitle Style Drawer (pushes layout -> never overlaps Win32 video host) */}
            {styleOpen && (
              <div className="max-h-[23vh] overflow-y-auto rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-window)] p-2.5 text-[11.5px]">
                <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                  <span className="font-medium text-[var(--text-primary)]">
                    画面内嵌字幕样式（按 720p 画布缩放 · 独立于悬浮窗）
                  </span>
                  <div className="flex items-center gap-1.5">
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() =>
                        onUpdateVideoSubtitles({
                          mode: activeSubtitles.mode,
                          style: { ...DEFAULT_VIDEO_STYLE },
                        })
                      }
                      className="!h-6 !px-2 !text-[11px]"
                    >
                      恢复默认
                    </Button>
                    <IconButton
                      size="sm"
                      aria-label="收起样式面板"
                      onClick={() => setStyleOpen(false)}
                    >
                      <X className="h-3 w-3" strokeWidth={1.6} />
                    </IconButton>
                  </div>
                </div>

                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4">
                  {/* Font family */}
                  <label className="flex flex-col gap-1">
                    <span className="text-[11px] text-[var(--text-secondary)]">
                      字体族
                    </span>
                    <input
                      type="text"
                      list="kl-media-font-presets"
                      value={fontDraft}
                      onChange={(e) => setFontDraft(e.target.value)}
                      onBlur={(e) => commitFontFamily(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          commitFontFamily(e.currentTarget.value);
                        }
                      }}
                      className="h-7 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 text-xs text-[var(--text-primary)] outline-none focus:border-[var(--accent-border)]"
                    />
                    <datalist id="kl-media-font-presets">
                      {VIDEO_FONT_PRESETS.map((font) => (
                        <option key={font} value={font} />
                      ))}
                    </datalist>
                  </label>

                  {/* Font sizes */}
                  <div className="grid grid-cols-2 gap-1.5">
                    <label className="flex flex-col gap-1">
                      <span className="text-[11px] text-[var(--text-secondary)]">
                        原文字号 ({activeSubtitles.style.font_size})
                      </span>
                      <input
                        type="number"
                        min={10}
                        max={120}
                        value={activeSubtitles.style.font_size}
                        onChange={(e) =>
                          patchStyle({
                            font_size: clampInt(Number(e.target.value), 10, 120),
                          })
                        }
                        className="kl-tabular h-7 min-w-0 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 text-xs text-[var(--text-primary)]"
                      />
                    </label>
                    <label className="flex flex-col gap-1">
                      <span className="text-[11px] text-[var(--text-secondary)]">
                        译文字号 ({activeSubtitles.style.translation_size})
                      </span>
                      <input
                        type="number"
                        min={10}
                        max={120}
                        value={activeSubtitles.style.translation_size}
                        onChange={(e) =>
                          patchStyle({
                            translation_size: clampInt(
                              Number(e.target.value),
                              10,
                              120,
                            ),
                          })
                        }
                        className="kl-tabular h-7 min-w-0 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 text-xs text-[var(--text-primary)]"
                      />
                    </label>
                  </div>

                  {/* Outline width & bottom margin */}
                  <div className="grid grid-cols-2 gap-1.5">
                    <label className="flex flex-col gap-1">
                      <span className="text-[11px] text-[var(--text-secondary)]">
                        描边 (0–10)
                      </span>
                      <input
                        type="number"
                        min={0}
                        max={10}
                        value={activeSubtitles.style.outline_width}
                        onChange={(e) =>
                          patchStyle({
                            outline_width: clampInt(
                              Number(e.target.value),
                              0,
                              10,
                            ),
                          })
                        }
                        className="kl-tabular h-7 min-w-0 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 text-xs text-[var(--text-primary)]"
                      />
                    </label>
                    <label className="flex flex-col gap-1">
                      <span className="text-[11px] text-[var(--text-secondary)]">
                        底边距 (0–360)
                      </span>
                      <input
                        type="number"
                        min={0}
                        max={360}
                        value={activeSubtitles.style.bottom_margin}
                        onChange={(e) =>
                          patchStyle({
                            bottom_margin: clampInt(
                              Number(e.target.value),
                              0,
                              360,
                            ),
                          })
                        }
                        className="kl-tabular h-7 min-w-0 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 text-xs text-[var(--text-primary)]"
                      />
                    </label>
                  </div>

                  {/* Colors & Bold */}
                  <div className="flex flex-wrap items-end gap-2">
                    {(
                      [
                        {
                          key: "original_color",
                          label: "原文",
                          value: activeSubtitles.style.original_color,
                        },
                        {
                          key: "translation_color",
                          label: "译文",
                          value: activeSubtitles.style.translation_color,
                        },
                        {
                          key: "outline_color",
                          label: "描边",
                          value: activeSubtitles.style.outline_color,
                        },
                      ] as const
                    ).map((item) => (
                      <label
                        key={item.key}
                        className="flex flex-col items-center gap-0.5"
                      >
                        <span className="text-[10.5px] text-[var(--text-secondary)]">
                          {item.label}
                        </span>
                        <input
                          type="color"
                          value={
                            isValidHexColor(item.value) ? item.value : "#FFFFFF"
                          }
                          onChange={(e) => {
                            if (isValidHexColor(e.target.value)) {
                              patchStyle({
                                [item.key]: e.target.value.toUpperCase(),
                              });
                            }
                          }}
                          className="h-7 w-8 cursor-pointer rounded border border-[var(--border-subtle)] bg-transparent p-0.5"
                        />
                      </label>
                    ))}
                    <Button
                      size="sm"
                      variant="secondary"
                      active={activeSubtitles.style.bold}
                      onClick={() =>
                        patchStyle({ bold: !activeSubtitles.style.bold })
                      }
                      className="!h-7 !px-2 !text-[11px] font-bold"
                    >
                      粗体
                    </Button>
                  </div>
                </div>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
