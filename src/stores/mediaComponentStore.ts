import { useEffect } from "react";
import { create } from "zustand";
import { ipc, parseAppError, type MediaComponentAction, type MediaComponentStatus } from "@/lib/ipc";
import { isTauriRuntime } from "@/windows/main/layout/types";
import pack from "../../src-tauri/media-runtime.json";

const preview: MediaComponentStatus = {
  enabled: false, installed_version: null, has_files: false, version: pack.version, bytes: pack.size,
  downloaded: 0, phase: "idle", restart_required: false,
  message: "", error: null, retry: null,
};

export const useMediaComponent = create<{ status: MediaComponentStatus | null }>(() => ({
  status: isTauriRuntime() ? null : preview,
}));

// One subscription for the entire window, including while onboarding or settings are closed.
export function useMediaRuntime(notify: (message: string | null, error?: string | null) => void) {
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let receivedEvent = false;
    function receive(status: MediaComponentStatus) {
      if (disposed) return;
      useMediaComponent.setState({ status });
      if (status.phase === "failed") {
        notify(null, "本地媒体操作失败，请在「设置 → 系统与更新」重试");
      } else if (status.phase === "idle" && status.message) {
        notify(status.message);
      }
    }
    const subscription = ipc.onMediaComponent((status) => {
      receivedEvent = true;
      receive(status);
    });
    void subscription.then(async () => {
      const status = await ipc.mediaComponentStatus();
      if (!receivedEvent) receive(status);
    }).catch((error) => {
      if (!disposed) notify(null, parseAppError(error).message);
    });
    return () => {
      disposed = true;
      void subscription.then((unlisten) => unlisten()).catch(() => {});
    };
  }, [notify]);

  return useMediaComponent(({ status }) => Boolean(status?.enabled && status.installed_version));
}

export async function mediaAction(action: MediaComponentAction) {
  if (isTauriRuntime()) return ipc.mediaComponentAction(action);
  // Browser preview follows the existing local media demo without downloading binaries.
  const current = useMediaComponent.getState().status ?? preview;
  useMediaComponent.setState({
    status: {
      ...current,
      enabled: action === "enable" || (current.enabled && action !== "disable" && action !== "remove"),
      has_files: action !== "remove",
      installed_version: action === "remove" ? null : pack.version,
      message: "浏览器预览模式",
    },
  });
}
