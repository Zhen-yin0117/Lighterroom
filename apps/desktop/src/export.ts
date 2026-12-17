// Export pipeline (M4): typed wrappers around src-tauri/src/pipeline.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

export type Fit = "crop" | "pad_white" | "pad_blur";

export interface Output {
  id: string;
  label: string;
  kind: "original" | "derived";
  suffix: string;
  aspect: [number, number] | null;
  fit: Fit;
  long_edge: number | null;
  frame: string | null;
  max_kb: number | null;
  quality: number;
  keep_exif: boolean;
}

export interface FrameOptions {
  signature: string;
  hide: string[];
}

export interface Preset {
  id: string;
  name: string;
  outputs: Output[];
  frame_options: FrameOptions;
}

export interface FrameTemplate {
  id: string;
  name: string;
  builtin: boolean;
  pad: [number, number, number, number];
}

export interface SessionSummary {
  session: string;
  preset_name: string;
  state: "open" | "ended" | "done";
  created_ms: number;
  finished_ms: number | null;
  timed_out: boolean;
  cancelled: boolean;
  expected: number;
  photos: number;
  outputs_total: number;
  outputs_done: number;
  outputs_failed: number;
  masters_deleted: number;
  masters_kept_after_failure: number;
  folder: string | null;
  errors: string[];
}

export interface Preview {
  data_url: string;
  width: number;
  height: number;
}

export const exportApi = {
  presets: () => invoke<Preset[]>("export_presets"),
  savePresets: (presets: Preset[]) => invoke<void>("export_save_presets", { presets }),
  frames: () => invoke<FrameTemplate[]>("export_frames"),
  importFrame: (path: string) => invoke<FrameTemplate>("export_import_frame", { path }),
  sessions: () => invoke<SessionSummary[]>("export_sessions"),
  preview: (output: Output, frameOptions: FrameOptions, samplePath: string | null) =>
    invoke<Preview>("export_preview", { output, frameOptions, samplePath }),
  revealFolder: (path: string) => invoke<void>("reveal_folder", { path }),
};

type ExportEvent = { kind: "updated" | "finished"; summary: SessionSummary };

/** Export sessions, newest first, kept current from "export-event". */
export function useExportSessions(): SessionSummary[] {
  const [list, setList] = useState<SessionSummary[]>([]);
  useEffect(() => {
    exportApi.sessions().then(setList).catch(() => {});
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    listen<ExportEvent>("export-event", (e) => {
      const s = e.payload.summary;
      setList((prev) => {
        const rest = prev.filter((p) => p.session !== s.session);
        return [s, ...rest].sort((a, b) => b.created_ms - a.created_ms);
      });
    }).then((u) => {
      if (cancelled) u();
      else unlisten = u;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
  return list;
}

export const ASPECTS: { label: string; value: [number, number] | null }[] = [
  { label: "original", value: null },
  { label: "3:4", value: [3, 4] },
  { label: "4:5", value: [4, 5] },
  { label: "9:16", value: [9, 16] },
  { label: "1:1", value: [1, 1] },
  { label: "2:3", value: [2, 3] },
  { label: "16:9", value: [16, 9] },
];

export const HIDEABLE = ["make", "model", "lens", "focal", "aperture", "shutter", "iso", "date"] as const;

const shortId = () => Math.random().toString(36).slice(2, 7);

export function newOutput(existing: Output[]): Output {
  let n = existing.length + 1;
  while (existing.some((o) => o.id === `out${n}` || o.suffix === `out${n}`)) n++;
  return {
    id: `out${n}`,
    label: `Output ${n}`,
    kind: "derived",
    suffix: `out${n}`,
    aspect: null,
    fit: "crop",
    long_edge: 2048,
    frame: null,
    max_kb: 5000,
    quality: 92,
    keep_exif: false,
  };
}

export function newPreset(name: string): Preset {
  return {
    id: `p-${shortId()}`,
    name,
    outputs: [{ ...newOutput([]), id: "frame", suffix: "frame", label: name, frame: "classic-white" }],
    frame_options: { signature: "", hide: [] },
  };
}
