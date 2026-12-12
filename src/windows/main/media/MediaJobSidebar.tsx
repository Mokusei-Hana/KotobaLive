import {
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
} from "@/lib/ipc";
import {
  extractFileName,
  getJobProgressPercent,
  getJobStatusMeta,
} from "./mediaUtils";

export interface MediaJobSidebarProps {
  capabilities: MediaCapabilities | null;
  jobs: MediaJob[];
  mediaMap: Record<string, MediaInfo>;
  selectedJobId: string | null;
  activePlaybackMediaId: string | null;
  importMode: MediaJobMode;
  onImportModeChange: (mode: MediaJobMode) => void;
  importTranslate: boolean;
  onImportTranslateChange: (translate: boolean) => void;
  importing: boolean;
  onImport: () => void;
  onRefresh: () => void;
  onSelectJob: (jobId: string) => void;
  onControlJob: (jobId: string, action: MediaJobAction) => void;
}

export function MediaJobSidebar({
  capabilities,
  jobs,
  mediaMap,
  selectedJobId,
  activePlaybackMediaId,
  importMode,
  onImportModeChange,
  importTranslate,
  onImportTranslateChange,
  importing,
  onImport,
  onRefresh,
  onSelectJob,
  onControlJob,
}: MediaJobSidebarProps) {
  const canImport = !capabilities || (capabilities.ffprobe && capabilities.ffmpeg);

  return (
    <aside className="flex w-[288px] shrink-0 flex-col border-r border-[var(--border-subtle)] bg-[var(--bg-surface)]">
      {/* Top Import & Launch Options */}
      <div className="flex flex-col gap-3 border-b border-[var(--border-subtle)] p-3.5">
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
      <div className="flex items-center justify-between px-3.5 py-2.5">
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
              className="!px-4 !py-6"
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
              const isPlaying = activePlaybackMediaId === job.media_id;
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
                  className={`group flex cursor-pointer flex-col gap-2 rounded-[var(--radius-panel)] border px-3 py-2.5 text-left transition-[background-color,border-color] duration-[130ms] ${
                    isSelected
                      ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
                      : "border-transparent bg-transparent hover:border-[var(--border-subtle)] hover:bg-[var(--bg-subtle)]"
                  }`}
                >
                  <div className="flex items-start justify-between gap-2">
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
                          className="truncate text-[12.5px] font-medium text-[var(--text-primary)]"
                          title={media?.path ?? fileName}
                        >
                          {fileName}
                        </p>
                        <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[11px] text-[var(--text-muted)]">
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
                          {isPlaying && (
                            <>
                              <span>·</span>
                              <span className="text-[var(--status-live-text)]">
                                播放窗口已开
                              </span>
                            </>
                          )}
                        </div>
                      </div>
                    </div>

                    {/* Quick pause / resume button */}
                    {(meta.canPause || meta.canResume) && (
                      <IconButton
                        size="sm"
                        aria-label={meta.canPause ? "暂停任务" : "继续任务"}
                        title={meta.canPause ? "暂停识别任务" : "继续识别任务"}
                        onClick={(e) => {
                          e.stopPropagation();
                          onControlJob(job.id, meta.canPause ? "pause" : "resume");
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

                  {/* Progress bar + Status */}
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
                    <div className="flex items-center justify-between gap-2">
                      <Badge tone={meta.tone} className="!px-2 !py-0 !text-[10.5px]">
                        {meta.label}
                      </Badge>
                      <span className="kl-tabular text-[11px] text-[var(--text-muted)]">
                        {job.completed}/{job.total} 块 · {pct}%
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
