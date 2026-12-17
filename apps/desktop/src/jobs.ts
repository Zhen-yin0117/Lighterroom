// Folder-sync jobs: one per drop, tracked through bridge events.

import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useRef, useState } from "react";
import { api, onBridgeEvent, type Ack, type Outcome, type SyncError } from "./bridge";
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
  startedAt: number;
}

export function jobState(j: Job): "sending" | "done" | "failed" {
  if (j.failure) return "failed";
  return j.pendingIds.length > 0 ? "sending" : "done";
}

export function useJobs() {
  const [jobs, setJobs] = useState<Job[]>([]);
  const [lastError, setLastError] = useState<SyncError | null>(null);

  useEffect(
    () =>
      onBridgeEvent((e) => {
        if (e.kind !== "command_finished") return;
        setJobs((all) =>
          all.map((j) => {
            if (!j.pendingIds.includes(e.id)) return j;
            const r: Outcome = e.result;
            return {
              ...j,
              pendingIds: j.pendingIds.filter((id) => id !== e.id),
              acks: r.outcome === "acked" ? [...j.acks, r.ack] : j.acks,
              failure:
                r.outcome === "failed" ? r.error.code : r.outcome === "timed_out" ? "timed_out" : j.failure,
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
        setJobs((all) =>
          [
            {
              group: e.group,
              source: "watch" as const,
              folder: e.folder,
              fileCount: e.file_count,
              pendingIds: e.command_ids,
              acks: [],
              failure: null,
              startedAt: Date.now(),
            },
            ...all,
          ].slice(0, 50),
        );
      }),
    [],
  );

  const sync = async (path: string) => {
    try {
      const s = await api.syncFolder(path);
      setLastError(null);
      setJobs((all) =>
        [
          {
            group: s.group,
            source: "drop" as const,
            folder: s.folder,
            fileCount: s.file_count,
            pendingIds: s.command_ids,
            acks: [],
            failure: null,
            startedAt: Date.now(),
          },
          ...all,
        ].slice(0, 50),
      );
    } catch (err) {
      setLastError(err as SyncError);
    }
  };

  return { jobs, sync, lastError };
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
