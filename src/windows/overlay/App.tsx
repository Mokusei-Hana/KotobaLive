import { useEffect, useState } from "react";
import { ipc } from "@/lib/ipc";

export function OverlayApp() {
  const [version, setVersion] = useState<string>("");

  useEffect(() => {
    void ipc
      .appPing()
      .then((info) => setVersion(info.version))
      .catch(() => {});
  }, []);

  return (
    <div
      data-tauri-drag-region
      className="flex h-screen w-screen items-center justify-center bg-transparent p-3"
    >
      <div
        data-tauri-drag-region
        className="flex w-full max-w-2xl flex-col items-center gap-1 rounded-xl border border-white/15 bg-neutral-950/75 px-6 py-3 text-center text-white backdrop-blur-sm"
      >
        <p className="text-lg font-medium tracking-wide">
          KotobaLive 悬浮字幕占位窗口 {version ? `v${version}` : ""}
        </p>
        <p className="text-xs text-neutral-300">
          透明无边框置顶窗已就绪（按住可拖动 · 可在主控台切换显隐）
        </p>
        <button
          type="button"
          className="mt-1 rounded border border-white/20 px-2 py-0.5 text-[11px] text-neutral-200 hover:bg-white/10"
          onClick={() => void ipc.overlayToggleVisibility(false)}
        >
          隐藏
        </button>
      </div>
    </div>
  );
}
