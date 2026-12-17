// Folder-sync jobs: one per drop, tracked through bridge events.

import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useRef, useState } from "react";
import { api, onBridgeEvent, type Ack, type Outcome, type SyncError, type SyncStarted } from "./bridge";
import { onWatchEvent } from "./watch";

export interface Job {
  group: string;
  /** "drop": a folder the user dropped. "watch": a watch session import. */
  source: "drop" | "watch";
  folder: string;
  fileCount: number;
  pendingIds: string[];
  acks: Ack[];
  failure: string | null; // error code or "timed_out"
  cancelled: boolean;
  /** Latest progress of each running command. */
  progress: Record<string, { done: number; total: number }>;
  startedAt: number;
}

export type JobState = "waiting" | "sending" | "importing" | "cancelling" | "cancelled" | "done" | "failed";

/** `online`: whether the plug-in is connected, to tell waiting from sending. */
export function jobState(j: Job, online = true): JobState {
  if (j.cancelled) return j.pendingIds.length > 0 ? "cancelling" : "cancelled";
  if (j.failure) return "failed";
  if (j.pendingIds.length === 0) return "done";
  if (j.pendingIds.some((id) => j.progress[id])) return "importing";
  return online ? "sending" : "waiting";
}

/** Photos handled so far, counting finished slices and the running one. */
export function progressOf(j: Job): { done: number; total: number } {
  const finished = j.acks.reduce((n, a) => n + (a.imported ?? 0) + (a.skipped_existing ?? 0) + a.failed.length, 0);
  const running = j.pendingIds.reduce((n, id) => n + (j.progress[id]?.done ?? 0), 0);
  return {
    done: Math.min(j.fileCount, finished + running),
    total: j.fileCount,
  };
}

function newJob(s: SyncStarted, source: Job["source"]): Job {
  return {
    group: s.group,
    source,
    folder: s.folder,
    fileCount: s.file_count,
    pendingIds: s.command_ids,
    acks: [],
    failure: null,
    cancelled: false,
    progress: {},
    startedAt: Date.now(),
  };
}

export function useJobs() {
  const [jobs, setJobs] = useState<Job[]>([]);
  const [lastError, setLastError] = useState<SyncError | null>(null);

  useEffect(
    () =>
      onBridgeEvent((e) => {
        if (e.kind === "command_progress") {
          setJobs((all) =>
            all.map((j) =>
              j.pendingIds.includes(e.id)
                ? {
                    ...j,
                    progress: {
                      ...j.progress,
                      [e.id]: { done: e.done, total: e.total },
                    },
                  }
                : j,
            ),
          );
          return;
        }
        if (e.kind !== "command_finished") return;
        setJobs((all) =>
          all.map((j) => {
            if (!j.pendingIds.includes(e.id)) return j;
            const r: Outcome = e.result;
            const cancelled =
              j.cancelled || r.outcome === "cancelled" || (r.outcome === "acked" && r.ack.status === "cancelled");
            return {
              ...j,
              pendingIds: j.pendingIds.filter((id) => id !== e.id),
              acks: r.outcome === "acked" ? [...j.acks, r.ack] : j.acks,
              cancelled,
              failure: r.outcome === "failed" ? r.error.code : r.outcome === "timed_out" ? "timed_out" : j.failure,
            };
          }),
        );
      }),
    [],
  );

  // Imports started by watch sessions in the Rust side.
  useEffect(
    () =>
      onWatchEvent((e) => {
        if (e.kind !== "sync_started") return;
        setJobs((all) => [newJob(e, "watch"), ...all].slice(0, 50));
      }),
    [],
  );

  /** "Sync & open" on a watched folder: the whole folder. */
  const sync = async (path: string) => {
    try {
      const s = await api.syncFolder(path);
      setLastError(null);
      setJobs((all) => [newJob(s, "drop"), ...all].slice(0, 50));
    } catch (err) {
      setLastError(err as SyncError);
    }
  };

  /** A drop: folders import whole, dropped photos import only themselves. */
  const syncDropped = async (paths: string[]) => {
    const r = await api.syncPaths(paths);
    setLastError(r.started.length === 0 ? (r.errors[0] ?? null) : null);
    setJobs((all) => [...r.started.map((s) => newJob(s, "drop")), ...all].slice(0, 50));
  };

  const cancel = async (job: Job) => {
    setJobs((all) => all.map((j) => (j.group === job.group ? { ...j, cancelled: true } : j)));
    await api.cancelSync(job.pendingIds);
  };

  return { jobs, sync, syncDropped, cancel, lastError };
}

/** Drag-and-drop of folders onto this window. Returns whether a drag is over it. */
export function useFolderDrop(onDrop: (paths: string[]) => void): boolean {
  const [over, setOver] = useState(false);
  const latest = useRef(onDrop);
  latest.current = onDrop;
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        const p = event.payload;
        if (p.type === "enter" || p.type === "over") setOver(true);
        else if (p.type === "leave") setOver(false);
        else if (p.type === "drop") {
          setOver(false);
          latest.current(p.paths);
        }
      })
      .then((u) => {
        if (cancelled) u();
        else unlisten = u;
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
  return over;
}

export function totals(j: Job) {
  return j.acks.reduce(
    (acc, a) => ({
      imported: acc.imported + (a.imported ?? 0),
      skipped: acc.skipped + (a.skipped_existing ?? 0),
      failed: acc.failed + a.failed.length,
      locked: acc.locked || a.folder_locked === true,
    }),
    { imported: 0, skipped: 0, failed: 0, locked: false },
  );
}

/** Watch catch-ups that found nothing new are noise in the log. */
export function isWorthShowing(j: Job): boolean {
  if (j.source !== "watch" || jobState(j) !== "done") return true;
  const sum = totals(j);
  return sum.imported > 0 || sum.failed > 0;
}
