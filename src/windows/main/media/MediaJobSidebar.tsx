import {
  Captions,
  FileAudio,
  FileVideo,
  FolderPlus,
  Languages,
  Pause,
  Play,
  RefreshCw,
} from "lucide-react";
import {
  Badge,
  Button,
  EmptyState,
  IconButton,
  ScrollArea,
  SegmentedTabs,
  Switch,
} from "@/design-system";
import type {
  MediaCapabilities,
  MediaInfo,
  MediaJob,
  MediaJobAction,
  MediaJobMode,
  MediaPlayback,
} from "@/lib/ipc";
import {
  extractFileName,
  getJobProgressPercent,
  getJobStatusMeta,
} from "./mediaUtils";

export interface MediaJobSidebarProps {
  width: number;
  capabilities: MediaCapabilities | null;
  jobs: MediaJob[];
  mediaMap: Record<string, MediaInfo>;
  selectedJobId: string | null;
  playback: MediaPlayback | null;
  importMode: MediaJobMode;
  onImportModeChange: (mode: MediaJobMode) => void;
  importTranslate: boolean;
  onImportTranslateChange: (translate: boolean) => void;
  importing: boolean;
  onImport: () => void;
  onRefresh: () => void;
  onSelectJob: (jobId: string) => void;
  onControlJob: (jobId: string, action: MediaJobAction) => void;
  onBindSubtitleJob: (jobId: string) => void;
}

export function MediaJobSidebar({
  width,
  capabilities,
  jobs,
  mediaMap,
  selectedJobId,
  playback,
  importMode,
  onImportModeChange,
  importTranslate,
  onImportTranslateChange,
  importing,
  onImport,
  onRefresh,
  onSelectJob,
  onControlJob,
  onBindSubtitleJob,
}: MediaJobSidebarProps) {
  const canImport = !capabilities || (capabilities.ffprobe && capabilities.ffmpeg);

  return (
    <aside
      style={{ width }}
      className="flex shrink-0 flex-col border-r border-[var(--border-subtle)] bg-[var(--bg-surface)]"
    >
      {/* Top Import & Launch Options */}
      <div className="flex flex-col gap-2.5 border-b border-[var(--border-subtle)] p-3">
        <Button
          variant="primary"
          size="md"
          loading={importing}
          disabled={!canImport}
          leftIcon={<FolderPlus className="h-4 w-4" strokeWidth={1.7} />}
          onClick={onImport}
          title={
            canImport
              ? "选择本地视频或音频文件并开始识别"
              : "请先配置 ffprobe.exe 与 ffmpeg.exe"
          }
          className="w-full"
        >
          打开本地媒体
        </Button>

        <div className="flex flex-col gap-2">
          <SegmentedTabs<MediaJobMode>
            aria-label="导入识别模式"
            variant="control"
            value={importMode}
            disabled={!capabilities?.libmpv}
            onChange={onImportModeChange}
            className="w-full"
            items={[
              { value: "watch", label: "边看边识别" },
              { value: "full", label: "全片后台" },
            ]}
          />

          <div className="rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-window)] px-2.5 py-2">
            <Switch
              checked={importTranslate}
              onChange={onImportTranslateChange}
              label="导入时启用翻译"
              description={
                importTranslate
                  ? "将把原文与上下文发往当前场景翻译服务商"
                  : "默认仅生成本地原文，不外发任何文本"
              }
            />
          </div>
        </div>
      </div>

      {/* Task Queue Header */}
      <div className="flex items-center justify-between px-3 py-2">
        <span className="text-xs font-semibold text-[var(--text-secondary)]">
          媒体任务（{jobs.length}）
        </span>
        <IconButton
          size="sm"
          aria-label="刷新任务列表"
          title="刷新任务与播放器状态"
          onClick={onRefresh}
        >
          <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.5} />
        </IconButton>
      </div>

      {/* Task List */}
      <ScrollArea className="flex-1 px-2 pb-3">
        {jobs.length === 0 ? (
          <div className="px-1.5 pt-2">
            <EmptyState
              icon={<FileVideo className="h-4 w-4" strokeWidth={1.5} />}
              title="暂无本地媒体任务"
              description="支持 MP4、MKV、WebM、WAV、MP3、FLAC 等常见音视频，所有识别均在本地模型完成。"
              className="!px-3.5 !py-5"
            />
          </div>
        ) : (
          <div className="flex flex-col gap-1.5">
            {jobs.map((job) => {
              const media = mediaMap[job.media_id];
              const fileName = media
                ? extractFileName(media.path)
                : `媒体 ${job.media_id.slice(0, 8)}`;
              const isAudioOnly = media ? !media.video_codec : false;
              const isSelected = job.id === selectedJobId;

              // Accurate attribution: match both media_id & track first, then subtitle_job_id
              const isPlayingTrack = Boolean(
                playback &&
                  playback.media_id === job.media_id &&
                  playback.track === job.track,
              );
              const isSubtitleSource = Boolean(
                playback && playback.subtitle_job_id === job.id,
              );

              const meta = getJobStatusMeta(job.status);
              const pct = getJobProgressPercent(job);

              return (
                <div
                  key={job.id}
                  role="button"
                  tabIndex={0}
                  onClick={() => onSelectJob(job.id)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      onSelectJob(job.id);
                    }
                  }}
                  className={`group flex cursor-pointer flex-col gap-1.5 rounded-[var(--radius-panel)] border px-2.5 py-2 text-left transition-[background-color,border-color] duration-[130ms] ${
                    isSelected
                      ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
                      : "border-transparent bg-transparent hover:border-[var(--border-subtle)] hover:bg-[var(--bg-subtle)]"
                  }`}
                >
                  <div className="flex items-start justify-between gap-1.5">
                    <div className="flex min-w-0 items-center gap-2">
                      <span
                        className={`mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-[7px] ${
                          isSelected
                            ? "bg-[var(--accent-soft-strong)] text-[var(--accent-text)]"
                            : "bg-[var(--bg-subtle)] text-[var(--text-secondary)]"
                        }`}
                      >
                        {isAudioOnly ? (
                          <FileAudio className="h-3.5 w-3.5" strokeWidth={1.6} />
                        ) : (
                          <FileVideo className="h-3.5 w-3.5" strokeWidth={1.6} />
                        )}
                      </span>
                      <div className="min-w-0">
                        <p
                          className="truncate text-[12px] font-medium text-[var(--text-primary)]"
                          title={media?.path ?? fileName}
                        >
                          {fileName}
                        </p>
                        <div className="mt-0.5 flex flex-wrap items-center gap-1 text-[10.5px] text-[var(--text-muted)]">
                          <span className="kl-tabular">音轨 #{job.track}</span>
                          <span>·</span>
                          <span>{job.mode === "full" ? "全片" : "边看"}</span>
                          {job.translate && (
                            <>
                              <span>·</span>
                              <span className="inline-flex items-center gap-0.5 text-[var(--accent-text)]">
                                <Languages className="h-2.5 w-2.5" strokeWidth={1.7} />
                                译文
                              </span>
                            </>
                          )}
                        </div>
                      </div>
                    </div>

                    {/* Quick actions: Bind subtitle source / Pause / Resume */}
                    <div className="flex shrink-0 items-center gap-0.5">
                      {isPlayingTrack && !isSubtitleSource && (
                        <IconButton
                          size="sm"
                          aria-label="设为画面字幕源"
                          title="将此任务设为当前视频的画面字幕源"
                          onClick={(e) => {
                            e.stopPropagation();
                            onBindSubtitleJob(job.id);
                          }}
                          className="opacity-75 transition-opacity group-hover:opacity-100"
                        >
                          <Captions className="h-3 w-3" strokeWidth={1.7} />
                        </IconButton>
                      )}
                      {(meta.canPause || meta.canResume) && (
                        <IconButton
                          size="sm"
                          aria-label={meta.canPause ? "暂停任务" : "继续任务"}
                          title={meta.canPause ? "暂停识别任务" : "继续识别任务"}
                          onClick={(e) => {
                            e.stopPropagation();
                            onControlJob(
                              job.id,
                              meta.canPause ? "pause" : "resume",
                            );
                          }}
                          className="opacity-70 transition-opacity group-hover:opacity-100"
                        >
                          {meta.canPause ? (
                            <Pause className="h-3 w-3" strokeWidth={1.7} />
                          ) : (
                            <Play className="h-3 w-3" strokeWidth={1.7} />
                          )}
                        </IconButton>
                      )}
                    </div>
                  </div>

                  {/* Playback & Subtitle Source Badges */}
                  {(isPlayingTrack || isSubtitleSource) && (
                    <div className="flex flex-wrap items-center gap-1">
                      {isSubtitleSource && (
                        <span title="当前视频画面正在显示此任务的字幕">
                          <Badge
                            tone="live"
                            className="!px-1.5 !py-0 !text-[10px]"
                          >
                            画面字幕源
                          </Badge>
                        </span>
                      )}
                      {isPlayingTrack && !isSubtitleSource && (
                        <span title="当前播放器正在播放该文件与音轨（未绑定为画面字幕）">
                          <Badge
                            tone="accent"
                            className="!px-1.5 !py-0 !text-[10px]"
                          >
                            播放同轨
                          </Badge>
                        </span>
                      )}
                    </div>
                  )}

                  {/* Progress bar + Status + Committed/Preview counts */}
                  <div className="flex flex-col gap-1">
                    <div className="h-1 w-full overflow-hidden rounded-full bg-[var(--border-subtle)]">
                      <div
                        className={`h-full rounded-full transition-[width] duration-300 ${
                          job.status === "failed"
                            ? "bg-[var(--status-danger)]"
                            : job.status === "completed"
                              ? "bg-[var(--status-live)]"
                              : "bg-[var(--accent-solid)]"
                        } ${job.status === "running" ? "kl-progress-shimmer" : ""}`}
                        style={{ width: `${pct}%` }}
                      />
                    </div>
                    <div className="flex items-center justify-between gap-1.5">
                      <Badge
                        tone={meta.tone}
                        className="!px-1.5 !py-0 !text-[10px]"
                      >
                        {meta.label}
                      </Badge>
                      <span className="kl-tabular text-[10.5px] text-[var(--text-muted)]">
                        {job.completed}/{job.total} 块 · 已提交 {job.committed_count}
                        {job.preview_count > 0 ? ` +${job.preview_count}` : ""}
                      </span>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </ScrollArea>
    </aside>
  );
}
