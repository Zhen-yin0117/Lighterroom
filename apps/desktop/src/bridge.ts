// Typed wrappers around the Tauri commands and bridge events (src-tauri/src/commands.rs).

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

export interface Heartbeat {
  plugin_version: string;
  lrc_version: string;
  catalog_name: string;
  socket_port: number;
  socket_state: "listening" | "connected" | "rebinding";
  platform: "mac" | "win";
  ui_language?: string | null;
}

export interface LinkStatus {
  online: boolean;
  heartbeat: Heartbeat | null;
  last_heartbeat_ms_ago: number | null;
  desktop_http_port: number;
  pending_commands: number;
}

export type PluginState =
  | { state: "not_installed" }
  | { state: "outdated"; installed: string; bundled: string }
  | { state: "lrc_not_running" }
  | { state: "not_loaded" }
  | { state: "ready" };

export interface Status {
  link: LinkStatus;
  plugin: PluginState;
  bundled_version: string | null;
  installed_version: string | null;
  modules_dir: string | null;
}

export interface Ack {
  status: "ok" | "partial" | "cancelled";
  cancelled?: boolean;
  elapsed_ms: number;
  imported?: number;
  skipped_existing?: number;
  metadata_written?: number;
  failed: { path: string; code: string }[];
  folder_locked?: boolean;
  module?: "library" | "develop" | null;
}

export type Outcome =
  | { outcome: "acked"; ack: Ack }
  | {
      outcome: "failed";
      error: { code: string; message: string; retryable: boolean };
    }
  | { outcome: "timed_out" }
  | { outcome: "cancelled" };

export type BridgeEvent =
  | { kind: "plugin_online"; heartbeat: Heartbeat }
  | { kind: "plugin_offline" }
  | { kind: "command_sent"; id: string; command: string; via: string }
  | { kind: "command_resent"; id: string }
  | { kind: "command_progress"; id: string; done: number; total: number }
  | { kind: "command_finished"; id: string; command: string; result: Outcome }
  | { kind: "plugin_error"; error: { code: string; message: string } };

export interface SyncStarted {
  group: string;
  folder: string;
  file_count: number;
  command_ids: string[];
}

export type SyncError = {
  code: "no_supported_images" | "not_found" | "non_utf8_path" | "io";
  detail?: string;
};

export const api = {
  status: () => invoke<Status>("get_status"),
  syncFolder: (path: string) => invoke<SyncStarted>("sync_folder", { path }),
  syncPaths: (paths: string[]) =>
    invoke<{ started: SyncStarted[]; errors: SyncError[] }>("sync_paths", {
      paths,
    }),
  cancelSync: (commandIds: string[]) => invoke<number>("cancel_sync", { commandIds }),
  ping: () => invoke<number>("ping_plugin"),
  installPlugin: () => invoke<string>("install_plugin"),
  revealModules: () => invoke<void>("reveal_modules_dir"),
  setLanguage: (language: "system" | "en" | "zh") => invoke<void>("set_language", { language }),
  exportDiagnostics: (path: string) => invoke<{ path: string; files: string[] }>("export_diagnostics", { path }),
  revealFolder: (path: string) => invoke<void>("reveal_folder", { path }),
};

export function onBridgeEvent(cb: (e: BridgeEvent) => void): () => void {
  let unlisten: (() => void) | undefined;
  let cancelled = false;
  listen<BridgeEvent>("bridge-event", (e) => cb(e.payload)).then((u) => {
    if (cancelled) u();
    else unlisten = u;
  });
  return () => {
    cancelled = true;
    unlisten?.();
  };
}

/** Status refreshed every 2 s and on every bridge event. */
export function useStatus(): [Status | null, () => void] {
  const [status, setStatus] = useState<Status | null>(null);
  const refresh = () => {
    api
      .status()
      .then(setStatus)
      .catch(() => {});
  };
  useEffect(() => {
    refresh();
    const timer = setInterval(refresh, 2000);
    const off = onBridgeEvent(refresh);
    return () => {
      clearInterval(timer);
      off();
    };
  }, []);
  return [status, refresh];
}
