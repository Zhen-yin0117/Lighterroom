// Watch sessions (M2): typed wrappers around src-tauri/src/watcher/session.rs.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

export interface WatchSession {
  id: string;
  folder: string;
  enabled: boolean;
  status: "paused" | "starting" | "watching" | "unavailable";
  pending_files: number;
  queued_files: number;
  last_sync_ms: number | null;
  error: string | null;
}

export type WatchEvent =
  | { kind: "sessions_changed"; sessions: WatchSession[] }
  | {
      kind: "sync_started";
      session_id: string;
      folder: string;
      group: string;
      file_count: number;
      command_ids: string[];
    };

export type WatchError =
  | { code: "sync"; detail: { code: string; detail?: string } }
  | { code: "unknown_session" | "store"; detail?: string };

export const watchApi = {
  list: () => invoke<WatchSession[]>("list_watch_sessions"),
  add: (path: string) => invoke<WatchSession>("add_watch_session", { path }),
  setEnabled: (id: string, enabled: boolean) => invoke<void>("set_watch_enabled", { id, enabled }),
  remove: (id: string) => invoke<void>("remove_watch_session", { id }),
};

export function onWatchEvent(cb: (e: WatchEvent) => void): () => void {
  let unlisten: (() => void) | undefined;
  let cancelled = false;
  listen<WatchEvent>("watch-event", (e) => cb(e.payload)).then((u) => {
    if (cancelled) u();
    else unlisten = u;
  });
  return () => {
    cancelled = true;
    unlisten?.();
  };
}

export function useWatchSessions(): WatchSession[] {
  const [sessions, setSessions] = useState<WatchSession[]>([]);
  useEffect(() => {
    watchApi.list().then(setSessions).catch(() => {});
    return onWatchEvent((e) => {
      if (e.kind === "sessions_changed") setSessions(e.sessions);
    });
  }, []);
  return sessions;
}
