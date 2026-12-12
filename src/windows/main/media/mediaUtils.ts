import type { BadgeTone } from "@/design-system";
import type {
  MediaCapabilities,
  MediaCue,
  MediaError,
  MediaInfo,
  MediaJob,
  MediaJobStatus,
  MediaTrack,
} from "@/lib/ipc";

export const SUPPORTED_MEDIA_EXTENSIONS = [
  "mp4",
  "mkv",
  "webm",
  "avi",
  "mov",
  "flv",
  "ts",
  "m2ts",
  "wav",
  "mp3",
  "flac",
  "aac",
  "ogg",
  "m4a",
] as const;

export const PLAYBACK_SPEED_OPTIONS = [0.5, 0.75, 1, 1.25, 1.5, 2] as const;

export const MAX_AUDIO_CLIP_MS = 30_000;

export interface DisplayMediaCue extends MediaCue {
  isPreview: boolean;
}

export function formatMediaTime(ms: number): string {
  const safe = Math.max(0, Math.floor(ms));
  const totalSec = Math.floor(safe / 1000);
  const hours = Math.floor(totalSec / 3600);
  const minutes = Math.floor((totalSec % 3600) / 60);
  const seconds = totalSec % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  if (hours > 0) {
    return `${hours}:${pad(minutes)}:${pad(seconds)}`;
  }
  return `${pad(minutes)}:${pad(seconds)}`;
}

export function extractFileName(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  const idx = normalized.lastIndexOf("/");
  return idx >= 0 ? normalized.slice(idx + 1) || path : path;
}

export function extractFileStem(path: string): string {
  const name = extractFileName(path);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(0, dot) : name;
}

export function formatTrackLabel(track: MediaTrack): string {
  const parts: string[] = [`音轨 #${track.index}`];
  if (track.title?.trim()) {
    parts.push(track.title.trim());
  }
  if (track.language?.trim()) {
    parts.push(track.language.trim().toUpperCase());
  }
  const tech: string[] = [];
  if (track.codec) tech.push(track.codec.toUpperCase());
  if (track.channels > 0) tech.push(`${track.channels}ch`);
  if (track.sample_rate > 0) {
    tech.push(`${Math.round(track.sample_rate / 100) / 10}kHz`);
  }
  if (tech.length > 0) {
    parts.push(tech.join(" "));
  }
  return parts.join(" · ");
}

export function formatMediaSpecs(media: MediaInfo): string {
  const parts: string[] = [];
  if (media.format) {
    parts.push(media.format.split(",")[0]?.toUpperCase() || media.format);
  }
  if (media.video_codec && media.width > 0 && media.height > 0) {
    parts.push(`${media.width}×${media.height}`);
  } else {
    parts.push("纯音频");
  }
  parts.push(formatMediaTime(media.duration_ms));
  return parts.join(" · ");
}

export function getJobStatusMeta(status: MediaJobStatus): {
  label: string;
  tone: BadgeTone;
  canPause: boolean;
  canResume: boolean;
  isActive: boolean;
} {
  switch (status) {
    case "queued":
      return {
        label: "排队中",
        tone: "accent",
        canPause: true,
        canResume: false,
        isActive: true,
      };
    case "running":
      return {
        label: "识别中",
        tone: "live",
        canPause: true,
        canResume: false,
        isActive: true,
      };
    case "waiting":
      return {
        label: "等待播放",
        tone: "neutral",
        canPause: true,
        canResume: false,
        isActive: true,
      };
    case "blocked":
      return {
        label: "实时占用中",
        tone: "warn",
        canPause: true,
        canResume: false,
        isActive: true,
      };
    case "paused":
      return {
        label: "已暂停",
        tone: "neutral",
        canPause: false,
        canResume: true,
        isActive: false,
      };
    case "cancelled":
      return {
        label: "已取消",
        tone: "neutral",
        canPause: false,
        canResume: true,
        isActive: false,
      };
    case "completed":
      return {
        label: "已完成",
        tone: "live",
        canPause: false,
        canResume: false,
        isActive: false,
      };
    case "failed":
      return {
        label: "识别失败",
        tone: "danger",
        canPause: false,
        canResume: true,
        isActive: false,
      };
  }
}

export function getJobProgressPercent(job: MediaJob): number {
  if (job.status === "completed") return 100;
  if (job.total <= 0) return 0;
  return Math.min(100, Math.max(0, Math.round((job.completed / job.total) * 100)));
}

export function describeMediaError(error: MediaError): {
  title: string;
  suggestion: string;
  action?: "settings_asr" | "settings_translation" | "reimport";
} {
  switch (error.code) {
    case "NOT_FOUND":
      return {
        title: "缺少组件、模型或源文件",
        suggestion:
          "请确认 media/ 组件、已下载的本地 Whisper 模型及原音视频文件仍在原位置。",
        action: "settings_asr",
      };
    case "INVALID_INPUT":
      return {
        title: "参数或媒体状态不匹配",
        suggestion:
          "请检查音轨、时间范围或文件是否已被修改；若刚更改过识别设置，请重新启动任务。",
        action: "reimport",
      };
    case "IO_ERROR":
    case "DB_ERROR":
    case "JSON_ERROR":
      return {
        title: "文件读写或缓存异常",
        suggestion: "请检查文件路径、磁盘读写权限、剩余空间及媒体文件完整性。",
      };
    case "ASR_ERROR":
      return {
        title: "本地语音识别异常",
        suggestion:
          "请检查本地 Whisper 模型与计算后端（CPU / Vulkan / CUDA），修复后点击继续识别。",
        action: "settings_asr",
      };
    case "TRANSLATION_ERROR":
      return {
        title: "字幕翻译失败",
        suggestion:
          "请检查当前场景的翻译服务商、模型与 API 凭据；若仅需原文，可关闭翻译后重新开始。",
        action: "settings_translation",
      };
    case "INTERNAL_ERROR":
    case "TAURI_ERROR":
    default:
      return {
        title: "本地媒体引擎异常",
        suggestion:
          "请检查组件架构与播放器状态，或刷新任务快照后重试。",
      };
  }
}

export function mergeDisplayCues(
  committed: Map<string, MediaCue>,
  previewByBlock: Map<number, Map<string, MediaCue>>,
): DisplayMediaCue[] {
  const merged = new Map<string, DisplayMediaCue>();
  for (const blockMap of previewByBlock.values()) {
    for (const cue of blockMap.values()) {
      merged.set(cue.id, { ...cue, isPreview: true });
    }
  }
  for (const cue of committed.values()) {
    merged.set(cue.id, { ...cue, isPreview: false });
  }
  return Array.from(merged.values()).sort(
    (a, b) => a.start_ms - b.start_ms || a.end_ms - b.end_ms,
  );
}

/**
 * Find the active cue covering `positionMs` (`start_ms <= t && t < end_ms`).
 */
export function findActiveCueIndex(
  cues: readonly DisplayMediaCue[],
  positionMs: number,
): number {
  if (cues.length === 0) return -1;
  let lo = 0;
  let hi = cues.length - 1;
  let candidate = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const cue = cues[mid]!;
    if (cue.start_ms <= positionMs) {
      candidate = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  for (let i = candidate; i >= 0; i -= 1) {
    const cue = cues[i]!;
    if (cue.start_ms <= positionMs && positionMs < cue.end_ms) {
      return i;
    }
    if (positionMs - cue.start_ms > 60_000) break;
  }
  return -1;
}

export function shouldClearPreviews(status: MediaJobStatus): boolean {
  return status === "paused" || status === "cancelled" || status === "failed";
}

// ---- Browser preview mock data (non-Tauri runtime only) ----

export const MOCK_CAPABILITIES: MediaCapabilities = {
  ffmpeg: true,
  ffprobe: true,
  libmpv: true,
  block_ms: 20_000,
};

export const MOCK_MEDIA_INFO: MediaInfo = {
  id: "mock-media-1",
  path: "D:\\Videos\\Japanese\\Starlight_Live_MC_Digest.mkv",
  duration_ms: 246_000,
  format: "matroska,webm",
  video_codec: "h264",
  width: 1920,
  height: 1080,
  tracks: [
    {
      index: 1,
      codec: "aac",
      language: "jpn",
      title: "日语原声",
      channels: 2,
      sample_rate: 48_000,
    },
    {
      index: 2,
      codec: "aac",
      language: "jpn",
      title: "副音轨 · 成员解说",
      channels: 2,
      sample_rate: 48_000,
    },
  ],
};

export const MOCK_JOBS: MediaJob[] = [
  {
    id: "mock-job-1",
    media_id: "mock-media-1",
    track: 1,
    translate: true,
    language: "ja",
    mode: "watch",
    status: "waiting",
    total: 13,
    completed: 5,
    current_block: null,
    error: null,
  },
];

export const MOCK_CUES: MediaCue[] = [
  {
    id: "mock-cue-1",
    start_ms: 1_200,
    end_ms: 4_900,
    text: "皆さんこんばんは、今日は配信に来てくれて本当にありがとうございます。",
    translation: "大家晚上好，非常感谢今天能来看直播。",
  },
  {
    id: "mock-cue-2",
    start_ms: 5_400,
    end_ms: 9_800,
    text: "今回のライブに向けて、ずっとリハーサルを頑張ってきました。",
    translation: "为了这次演出，我们一直在努力排练。",
  },
  {
    id: "mock-cue-3",
    start_ms: 10_600,
    end_ms: 15_200,
    text: "次の曲は少し切ないメロディーなので、歌詞にも注目して聴いてね。",
    translation: "下一首歌的旋律稍微有些感伤，请大家也留意一下歌词来听哦。",
  },
];
