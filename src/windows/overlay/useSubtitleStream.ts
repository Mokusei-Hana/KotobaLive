import { useCallback, useEffect, useRef, useState } from "react";
import {
  type SubtitleDisplayMode,
  type SubtitleEvent,
  type TranslationDeltaEvent,
  ipc,
} from "@/lib/ipc";

const MAX_STORED_UTTERANCES = 30;

export const STANDBY_PREVIEW_ITEMS: SubtitleEvent[] = [
  {
    utterance_id: "standby-1",
    session_id: "standby",
    stage: "translated",
    timestamp_ms: 0,
    duration_ms: 2800,
    text_ja: "次の曲は、みんなでペンライト振って盛り上がってね！",
    tokens: [
      {
        surface: "次",
        lemma: "次",
        reading: "つぎ",
        pos: "名詞",
        ruby: [{ text: "次", reading: "つぎ" }],
        lookup_able: true,
      },
      {
        surface: "の",
        lemma: "の",
        reading: "の",
        pos: "助詞",
        ruby: [{ text: "の", reading: null }],
        lookup_able: false,
      },
      {
        surface: "曲",
        lemma: "曲",
        reading: "きょく",
        pos: "名詞",
        ruby: [{ text: "曲", reading: "きょく" }],
        lookup_able: true,
      },
      {
        surface: "は、みんなで",
        lemma: "みんな",
        reading: "みんな",
        pos: "名詞",
        ruby: [{ text: "は、みんなで", reading: null }],
        lookup_able: false,
      },
      {
        surface: "ペンライト",
        lemma: "ペンライト",
        reading: "ぺんらいと",
        pos: "名詞",
        ruby: [{ text: "ペンライト", reading: null }],
        lookup_able: true,
      },
      {
        surface: "振って",
        lemma: "振る",
        reading: "ふって",
        pos: "動詞",
        ruby: [
          { text: "振", reading: "ふ" },
          { text: "って", reading: null },
        ],
        lookup_able: true,
      },
      {
        surface: "盛り上がって",
        lemma: "盛り上がる",
        reading: "もりあがって",
        pos: "動詞",
        ruby: [
          { text: "盛", reading: "も" },
          { text: "り", reading: null },
          { text: "上", reading: "あ" },
          { text: "がって", reading: null },
        ],
        lookup_able: true,
      },
      {
        surface: "ね！",
        lemma: "ね",
        reading: "ね",
        pos: "助詞",
        ruby: [{ text: "ね！", reading: null }],
        lookup_able: false,
      },
    ],
    translation: "下一首歌请大家一起挥舞应援棒嗨起来吧！",
    translation_streaming: false,
    has_audio_clip: false,
  },
  {
    utterance_id: "standby-2",
    session_id: "standby",
    stage: "translated",
    timestamp_ms: 3000,
    duration_ms: 2600,
    text_ja: "今日も会場に来てくれて本当にありがとう。",
    tokens: [
      {
        surface: "今日",
        lemma: "今日",
        reading: "きょう",
        pos: "名詞",
        ruby: [{ text: "今日", reading: "きょう" }],
        lookup_able: true,
      },
      {
        surface: "も",
        lemma: "も",
        reading: "も",
        pos: "助詞",
        ruby: [{ text: "も", reading: null }],
        lookup_able: false,
      },
      {
        surface: "会場",
        lemma: "会場",
        reading: "かいじょう",
        pos: "名詞",
        ruby: [{ text: "会場", reading: "かいじょう" }],
        lookup_able: true,
      },
      {
        surface: "に",
        lemma: "に",
        reading: "に",
        pos: "助詞",
        ruby: [{ text: "に", reading: null }],
        lookup_able: false,
      },
      {
        surface: "来てくれて",
        lemma: "来る",
        reading: "きてくれて",
        pos: "動詞",
        ruby: [
          { text: "来", reading: "き" },
          { text: "てくれて", reading: null },
        ],
        lookup_able: true,
      },
      {
        surface: "本当に",
        lemma: "本当",
        reading: "ほんとうに",
        pos: "名詞",
        ruby: [
          { text: "本当", reading: "ほんとう" },
          { text: "に", reading: null },
        ],
        lookup_able: true,
      },
      {
        surface: "ありがとう。",
        lemma: "ありがとう",
        reading: "ありがとう",
        pos: "感動詞",
        ruby: [{ text: "ありがとう。", reading: null }],
        lookup_able: true,
      },
    ],
    translation: "今天也真的很感谢大家来到现场。",
    translation_streaming: false,
    has_audio_clip: false,
  },
];

export function upsertSubtitleEvent(
  items: SubtitleEvent[],
  incoming: SubtitleEvent,
): SubtitleEvent[] {
  const existingIdx = items.findIndex(
    (item) => item.utterance_id === incoming.utterance_id,
  );
  const prev = existingIdx >= 0 ? items[existingIdx] : undefined;
  if (prev) {
    const merged: SubtitleEvent = {
      ...incoming,
      translation: incoming.translation ?? prev.translation,
      translation_streaming:
        incoming.translation !== null
          ? incoming.translation_streaming
          : prev.translation_streaming,
    };
    const next = items.slice();
    next[existingIdx] = merged;
    return next;
  }

  const next = [...items, incoming];
  if (next.length > MAX_STORED_UTTERANCES) {
    return next.slice(next.length - MAX_STORED_UTTERANCES);
  }
  return next;
}

function isTranslationDeltaEvent(
  payload: TranslationDeltaEvent | SubtitleEvent,
): payload is TranslationDeltaEvent {
  return "full_text" in payload && "is_done" in payload;
}

export function applyTranslationEvent(
  items: SubtitleEvent[],
  payload: TranslationDeltaEvent | SubtitleEvent,
): SubtitleEvent[] {
  if (!isTranslationDeltaEvent(payload)) {
    return upsertSubtitleEvent(items, payload);
  }

  const existingIdx = items.findIndex(
    (item) => item.utterance_id === payload.utterance_id,
  );
  const prev = existingIdx >= 0 ? items[existingIdx] : undefined;
  if (!prev) {
    return items;
  }
  const nextTranslation = payload.full_text
    ? payload.full_text
    : prev.translation;
  const nextStage =
    payload.is_done && !payload.error && nextTranslation
      ? "translated"
      : prev.stage;

  const next = items.slice();
  next[existingIdx] = {
    ...prev,
    stage: nextStage,
    translation: nextTranslation,
    translation_streaming: !payload.is_done && !payload.error,
  };
  return next;
}

export function selectVisibleSubtitles(
  items: SubtitleEvent[],
  maxLines: number,
  displayMode: SubtitleDisplayMode,
): SubtitleEvent[] {
  const count = Math.max(1, Math.min(3, Math.round(maxLines)));
  if (displayMode === "translated_only") {
    const translated = items.filter(
      (item) => Boolean(item.translation?.trim()) || item.translation_streaming,
    );
    if (translated.length > 0) {
      return translated.slice(-count);
    }
    return items.slice(-1);
  }
  return items.slice(-count);
}

export interface SubtitleStreamState {
  displayItems: SubtitleEvent[];
  hasLiveSubtitles: boolean;
  pendingCount: number;
  clearSubtitles: () => void;
}

interface FrozenSubtitleSnapshot {
  items: SubtitleEvent[];
  wasStandby: boolean;
}

export function useSubtitleStream(isFrozen: boolean): SubtitleStreamState {
  const [liveItems, setLiveItems] = useState<SubtitleEvent[]>([]);
  const [frozenSnapshot, setFrozenSnapshot] =
    useState<FrozenSubtitleSnapshot | null>(null);
  const [pendingCount, setPendingCount] = useState(0);

  const isFrozenRef = useRef(isFrozen);
  const liveItemsRef = useRef<SubtitleEvent[]>(liveItems);
  liveItemsRef.current = liveItems;

  useEffect(() => {
    const wasFrozen = isFrozenRef.current;
    isFrozenRef.current = isFrozen;

    if (!wasFrozen && isFrozen) {
      if (liveItemsRef.current.length === 0) {
        setFrozenSnapshot({ items: STANDBY_PREVIEW_ITEMS, wasStandby: true });
      } else {
        setFrozenSnapshot({ items: liveItemsRef.current, wasStandby: false });
      }
      setPendingCount(0);
    } else if (wasFrozen && !isFrozen) {
      setFrozenSnapshot(null);
      setPendingCount(0);
    }
  }, [isFrozen]);

  useEffect(() => {
    if (typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window)) {
      return;
    }

    let disposed = false;

    const unlistenUpdate = ipc
      .onSubtitleUpdate((event) => {
        if (disposed) return;
        setLiveItems((prev) => upsertSubtitleEvent(prev, event));
        if (isFrozenRef.current) {
          setPendingCount((c) => c + 1);
        }
      })
      .catch(() => () => {});

    const unlistenTranslation = ipc
      .onSubtitleTranslation((event) => {
        if (disposed) return;
        setLiveItems((prev) => applyTranslationEvent(prev, event));
        if (isFrozenRef.current) {
          setPendingCount((c) => c + 1);
        }
      })
      .catch(() => () => {});

    return () => {
      disposed = true;
      void unlistenUpdate.then((fn) => fn());
      void unlistenTranslation.then((fn) => fn());
    };
  }, []);

  const clearSubtitles = useCallback(() => {
    setLiveItems([]);
    setFrozenSnapshot(null);
    setPendingCount(0);
  }, []);

  const isFrozenStandby = isFrozen && frozenSnapshot?.wasStandby === true;
  const hasLiveSubtitles = !isFrozenStandby && liveItems.length > 0;
  const displayItems =
    isFrozen && frozenSnapshot !== null
      ? frozenSnapshot.items
      : liveItems.length > 0
        ? liveItems
        : STANDBY_PREVIEW_ITEMS;

  return {
    displayItems,
    hasLiveSubtitles,
    pendingCount,
    clearSubtitles,
  };
}
