// Cull workspace (M3): typed commands, preview loading with read-ahead,
// and color label names (RFC R2).

import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import type { SyncStarted } from "./bridge";

export interface Mark {
  rating: number; // 0–5
  pick: number; // -1 rejected, 0 none, 1 picked
  label?: number | null; // 0–4
}

export interface CullOpened {
  session: number;
  folder: string;
  items: { name: string }[];
  marks: Record<string, Mark>;
}

export type CullError =
  | { code: "sync"; detail: { code: string; detail?: string } }
  | { code: "stale_session" | "nothing_to_send" };

export type SendScope = "picked" | "all";

export const cullApi = {
  open: (path: string) => invoke<CullOpened>("cull_open", { path }),
  setMark: (session: number, name: string, mark: Mark) => invoke<void>("cull_set_mark", { session, name, mark }),
  focus: (session: number, index: number) => invoke<void>("cull_focus", { session, index }),
  send: (session: number, scope: SendScope, labels: string[]) =>
    invoke<SyncStarted>("cull_send", { session, scope, labels }),
};

export const EMPTY_MARK: Mark = { rating: 0, pick: 0, label: null };

// ---- previews --------------------------------------------------------------

export interface PreviewMeta {
  width: number;
  height: number;
  preview_width: number;
  preview_height: number;
  low_res: boolean;
  format: string;
  source: string;
}

export type Loaded =
  | { ok: true; img: HTMLImageElement; meta: PreviewMeta; url: string }
  | { ok: false; error: string };

const base = convertFileSrc("", "lrpreview");

export function previewUrl(session: number, index: number, variant: string, prefetch = false): string {
  return `${base}${session}/${index}/${variant}${prefetch ? "?pf=1" : ""}`;
}

/** Fit size in device pixels, rounded up to 512 so window resizes reuse renders. */
export function fitVariant(): string {
  const edge = Math.max(window.innerWidth, window.innerHeight) * (window.devicePixelRatio || 1);
  return `fit-${Math.min(4096, Math.max(1024, Math.ceil(edge / 512) * 512))}`;
}

class Stale extends Error {}

/**
 * Keeps decoded <img> elements for the images around the cursor. Showing a
 * cached image is a DOM swap of an already-decoded bitmap.
 */
export class PreviewLoader {
  private entries = new Map<string, Promise<Loaded>>();
  private urls = new Map<string, string>();

  constructor(private session: number) {}

  private key(index: number, variant: string) {
    return `${index}/${variant}`;
  }

  has(index: number, variant: string): boolean {
    return this.entries.has(this.key(index, variant));
  }

  load(index: number, variant: string, prefetch = false): Promise<Loaded> {
    const key = this.key(index, variant);
    const hit = this.entries.get(key);
    if (hit) return hit;
    const p = (async (): Promise<Loaded> => {
      const res = await fetch(previewUrl(this.session, index, variant, prefetch));
      if (res.status === 409) throw new Stale();
      if (!res.ok) return { ok: false, error: res.headers.get("x-lr-error") ?? "corrupt" };
      const meta = JSON.parse(res.headers.get("x-lr-meta") ?? "{}") as PreviewMeta;
      const url = URL.createObjectURL(await res.blob());
      this.urls.set(key, url);
      const img = new Image();
      img.draggable = false;
      img.src = url;
      await img.decode();
      return { ok: true, img, meta, url };
    })();
    this.entries.set(key, p);
    // A stale read-ahead is forgotten so a later visit asks again.
    p.catch(() => {
      if (this.entries.get(key) === p) this.entries.delete(key);
    });
    return p;
  }

  /** Drop everything outside [lo, hi] (and full-size images not at `keepFull`). */
  trim(lo: number, hi: number, keepFull: number) {
    for (const key of [...this.entries.keys()]) {
      const [i, variant] = key.split("/");
      const n = Number(i);
      if (n < lo || n > hi || (variant === "full" && n !== keepFull)) {
        this.entries.delete(key);
        const url = this.urls.get(key);
        if (url) {
          URL.revokeObjectURL(url);
          this.urls.delete(key);
        }
      }
    }
  }

  dispose() {
    this.trim(1, 0, -1);
  }
}

/** Read-ahead order around `index`: 4 ahead in the direction of travel, 2 behind. */
export function readAheadOrder(index: number, direction: 1 | -1, count: number): number[] {
  const out: number[] = [];
  for (let k = 1; k <= 4; k++) out.push(index + direction * k);
  for (let k = 1; k <= 2; k++) out.push(index - direction * k);
  return out.filter((i) => i >= 0 && i < count);
}

// ---- color label names (RFC R2) -------------------------------------------

const LABELS_KEY = "lighterroom.labelNames";
const DEFAULT_LABELS: Record<"zh" | "en", string[]> = {
  zh: ["红色", "黄色", "绿色", "蓝色", "紫色"],
  en: ["Red", "Yellow", "Green", "Blue", "Purple"],
};
export const LABEL_COLORS = ["#b86a64", "#c4ad5e", "#7d9d6f", "#6a86ad", "#8f76a8"];

export function defaultLabelNames(lrcLanguage?: string | null): string[] {
  const lang = (lrcLanguage ?? navigator.language).toLowerCase().startsWith("zh") ? "zh" : "en";
  return DEFAULT_LABELS[lang];
}

export function loadLabelNames(lrcLanguage?: string | null): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(LABELS_KEY) ?? "null");
    if (Array.isArray(v) && v.length === 5 && v.every((s) => typeof s === "string")) return v;
  } catch {
    /* fall through */
  }
  return defaultLabelNames(lrcLanguage);
}

export function saveLabelNames(names: string[]) {
  localStorage.setItem(LABELS_KEY, JSON.stringify(names));
}
