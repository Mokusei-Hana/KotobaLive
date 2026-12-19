import { create } from "zustand";
import {
  type UpdateChannel,
  type UpdateStatus,
  ipc,
  parseAppError,
} from "@/lib/ipc";

export type UpdateBusyAction =
  | "configure"
  | "check"
  | "download"
  | "defer"
  | "restart"
  | "discard"
  | null;

const INITIAL_UPDATE_STATUS: UpdateStatus = {
  phase: "idle",
  settings: {
    channel: "stable",
    automatic: true,
    sequence: [0, 0],
  },
  portable: false,
  configured: false,
  current: "0.1.2",
  target: null,
  notes: "",
  changes: [],
  file: "",
  downloaded: 0,
  total: 0,
  fallback: false,
  message: "",
};

function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    ("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
  );
}

interface UpdateStoreState {
  status: UpdateStatus;
  initialized: boolean;
  busyAction: UpdateBusyAction;
  dismissedBannerKey: string | null;

  observe: () => Promise<() => void>;
  refresh: () => Promise<UpdateStatus>;
  configure: (
    channel: UpdateChannel,
    automatic: boolean,
    checkIfChannelChanged?: boolean,
  ) => Promise<UpdateStatus>;
  check: () => Promise<UpdateStatus>;
  download: (
    components?: string[],
    allowDowngrade?: boolean,
  ) => Promise<UpdateStatus>;
  defer: () => Promise<UpdateStatus>;
  restart: () => Promise<void>;
  discard: () => Promise<UpdateStatus>;
  dismissBanner: (key: string) => void;
}

export const useUpdateStore = create<UpdateStoreState>((set, get) => ({
  status: INITIAL_UPDATE_STATUS,
  initialized: false,
  busyAction: null,
  dismissedBannerKey: null,

  observe: async () => {
    if (!isTauriRuntime()) {
      set({ initialized: true });
      return () => {};
    }

    let disposed = false;
    // Per UPDATES.md: subscribe to `update:state` BEFORE fetching initial snapshot.
    const unlisten = await ipc.onUpdateState((next) => {
      if (!disposed) {
        set({ status: next, initialized: true });
      }
    });

    if (disposed) {
      unlisten();
      return () => {};
    }

    try {
      const snapshot = await ipc.updateStatus();
      if (!disposed) {
        set({ status: snapshot, initialized: true });
      }
    } catch {
      if (!disposed) {
        set({ initialized: true });
      }
    }

    return () => {
      disposed = true;
      unlisten();
    };
  },

  refresh: async () => {
    if (!isTauriRuntime()) {
      return get().status;
    }
    const snapshot = await ipc.updateStatus();
    set({ status: snapshot, initialized: true });
    return snapshot;
  },

  configure: async (channel, automatic, checkIfChannelChanged = true) => {
    const prevChannel = get().status.settings.channel;
    const channelChanged = prevChannel !== channel;

    if (!isTauriRuntime()) {
      const next: UpdateStatus = {
        ...get().status,
        settings: { ...get().status.settings, channel, automatic },
      };
      set({ status: next });
      return next;
    }

    set({ busyAction: "configure" });
    try {
      await ipc.updateConfigure(channel, automatic);
      if (channelChanged && checkIfChannelChanged && get().status.configured) {
        await ipc.updateCheck();
      }
      return await get().refresh();
    } catch (err) {
      await get()
        .refresh()
        .catch(() => {});
      throw new Error(parseAppError(err).message);
    } finally {
      set({ busyAction: null });
    }
  },

  check: async () => {
    if (!isTauriRuntime()) {
      return get().status;
    }
    set({ busyAction: "check" });
    try {
      await ipc.updateCheck();
      return await get().refresh();
    } catch (err) {
      await get()
        .refresh()
        .catch(() => {});
      throw new Error(parseAppError(err).message);
    } finally {
      set({ busyAction: null });
    }
  },

  download: async (components, allowDowngrade = false) => {
    if (!isTauriRuntime()) {
      return get().status;
    }
    set({ busyAction: "download" });
    try {
      await ipc.updateDownload({ components, allowDowngrade });
      return await get().refresh();
    } catch (err) {
      await get()
        .refresh()
        .catch(() => {});
      throw new Error(parseAppError(err).message);
    } finally {
      set({ busyAction: null });
    }
  },

  defer: async () => {
    if (!isTauriRuntime()) {
      return get().status;
    }
    set({ busyAction: "defer" });
    try {
      await ipc.updateDefer();
      return await get().refresh();
    } catch (err) {
      await get()
        .refresh()
        .catch(() => {});
      throw new Error(parseAppError(err).message);
    } finally {
      set({ busyAction: null });
    }
  },

  restart: async () => {
    if (!isTauriRuntime()) {
      return;
    }
    set({ busyAction: "restart" });
    try {
      await ipc.updateRestart();
    } catch (err) {
      await get()
        .refresh()
        .catch(() => {});
      set({ busyAction: null });
      throw new Error(parseAppError(err).message);
    }
    // Note: WebView may close before promise resolves; if still alive, clear busy state.
    set({ busyAction: null });
  },

  discard: async () => {
    if (!isTauriRuntime()) {
      return get().status;
    }
    set({ busyAction: "discard" });
    try {
      await ipc.updateDiscard();
      return await get().refresh();
    } catch (err) {
      await get()
        .refresh()
        .catch(() => {});
      throw new Error(parseAppError(err).message);
    } finally {
      set({ busyAction: null });
    }
  },

  dismissBanner: (key) => set({ dismissedBannerKey: key }),
}));
