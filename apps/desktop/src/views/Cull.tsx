// Cull workspace (SPEC §2.1 ②, module C): darkroom viewer, keyboard first.

import { getCurrentWindow } from "@tauri-apps/api/window";
import { open } from "@tauri-apps/plugin-dialog";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { onBridgeEvent, type Status } from "../bridge";
import {
  cullApi,
  EMPTY_MARK,
  fitVariant,
  LABEL_COLORS,
  loadLabelNames,
  PreviewLoader,
  previewUrl,
  readAheadOrder,
  type CullError,
  type CullOpened,
  type Loaded,
  type Mark,
  type SendScope,
} from "../cull";
import { t, type I18nKey } from "../i18n";
import { useFolderDrop } from "../jobs";

type SendState =
  | { kind: "idle" }
  | { kind: "sending"; n: number; pending: string[]; imported: number; written: number; failure: string | null }
  | { kind: "done"; imported: number; written: number }
  | { kind: "failed"; code: string };

function Stars({ n, size = 10 }: { n: number; size?: number }) {
  if (n <= 0) return null;
  return (
    <span className="tracking-tight text-fog-100" style={{ fontSize: size }}>
      {"★".repeat(n)}
    </span>
  );
}

function Flag({ pick }: { pick: number }) {
  if (pick === 1)
    return (
      <svg width="11" height="11" viewBox="0 0 24 24" fill="currentColor" className="text-fog-100" aria-label="picked">
        <path d="M5 3h2v18H5zM8 4h11l-3 4.5L19 13H8z" />
      </svg>
    );
  if (pick === -1)
    return (
      <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="3" className="text-bad" aria-label="rejected">
        <path d="M6 6l12 12M18 6 6 18" />
      </svg>
    );
  return null;
}

const Thumb = memo(function Thumb({
  session,
  index,
  name,
  mark,
  current,
  onPick,
  setRef,
}: {
  session: number;
  index: number;
  name: string;
  mark: Mark;
  current: boolean;
  onPick: (i: number) => void;
  setRef: (i: number, el: HTMLButtonElement | null) => void;
}) {
  return (
    <button
      ref={(el) => setRef(index, el)}
      onClick={() => onPick(index)}
      title={name}
      className={`relative flex h-[76px] w-[96px] shrink-0 items-center justify-center rounded-sm bg-ink-850 transition-opacity ${
        current ? "outline outline-2 outline-amber-soft" : ""
      } ${mark.pick === -1 ? "opacity-35" : ""}`}
    >
      <img
        src={previewUrl(session, index, "thumb")}
        loading="lazy"
        decoding="async"
        draggable={false}
        alt=""
        className="max-h-full max-w-full"
        onError={(e) => ((e.currentTarget as HTMLImageElement).style.visibility = "hidden")}
      />
      <span className="absolute bottom-0.5 left-1 flex items-center gap-1 leading-none drop-shadow">
        <Flag pick={mark.pick} />
        <Stars n={mark.rating} size={9} />
      </span>
      {mark.label != null && (
        <span className="absolute right-1 top-1 h-2 w-2 rounded-full" style={{ background: LABEL_COLORS[mark.label] }} />
      )}
    </button>
  );
});

export function Cull({ active, status }: { active: boolean; status: Status | null }) {
  const [s, setS] = useState<CullOpened | null>(null);
  const [index, setIndex] = useState(0);
  const [marks, setMarks] = useState<Record<string, Mark>>({});
  const [shown, setShown] = useState<{ index: number; loaded: Loaded } | null>(null);
  const [zoom, setZoom] = useState(false);
  const [info, setInfo] = useState(false);
  const [scope, setScope] = useState<SendScope>("picked");
  const [send, setSend] = useState<SendState>({ kind: "idle" });
  const [openError, setOpenError] = useState<string | null>(null);
  const [latency, setLatency] = useState<{ ms: number; avg: number; hit: boolean } | null>(null);

  const loader = useRef<PreviewLoader | null>(null);
  const stage = useRef<HTMLDivElement>(null);
  const zoomBox = useRef<HTMLDivElement>(null);
  const thumbs = useRef(new Map<number, HTMLButtonElement>());
  const direction = useRef<1 | -1>(1);
  const pressedAt = useRef<number | null>(null);
  const samples = useRef<number[]>([]);
  const zoomPoint = useRef<{ x: number; y: number }>({ x: 0.5, y: 0.5 });
  const fit = useMemo(() => fitVariant(), [s?.session]);

  const items = s?.items ?? [];
  const count = items.length;
  const name = items[index]?.name ?? "";
  const mark = marks[name] ?? EMPTY_MARK;
  const lowRes = shown?.loaded.ok ? shown.loaded.meta.low_res : true;

  const openFolder = useCallback(async (path: string) => {
    try {
      const opened = await cullApi.open(path);
      loader.current?.dispose();
      loader.current = new PreviewLoader(opened.session);
      setS(opened);
      setMarks(opened.marks);
      setIndex(0);
      setShown(null);
      setZoom(false);
      setSend({ kind: "idle" });
      setOpenError(null);
    } catch (e) {
      const err = e as CullError;
      setOpenError(err.code === "sync" ? t(`err.${err.detail.code}` as I18nKey) : t("cull.stale"));
    }
  }, []);

  const over = useFolderDrop((paths) => {
    if (active && paths[0]) void openFolder(paths[0]);
  });

  // Show the current image; then read ahead around it.
  useEffect(() => {
    const l = loader.current;
    if (!s || !l) return;
    let cancelled = false;
    void cullApi.focus(s.session, index).catch(() => {});
    const started = pressedAt.current ?? performance.now();
    const ready = l.has(index, fit);
    l.load(index, fit)
      .then((loaded) => {
        if (cancelled) return;
        if (loaded.ok && stage.current) {
          loaded.img.className = "block max-h-full max-w-full select-none object-contain";
          stage.current.replaceChildren(loaded.img);
        } else stage.current?.replaceChildren();
        setShown({ index, loaded });
        requestAnimationFrame(() => {
          const ms = performance.now() - started;
          pressedAt.current = null;
          const arr = samples.current;
          arr.push(ms);
          if (arr.length > 30) arr.shift();
          setLatency({ ms, avg: arr.reduce((a, b) => a + b, 0) / arr.length, hit: ready });
        });
        for (const i of readAheadOrder(index, direction.current, count)) l.load(i, fit, true).catch(() => {});
      })
      .catch(() => {});
    l.trim(index - 6, index + 6, zoom ? index : -1);
    thumbs.current.get(index)?.scrollIntoView({ block: "nearest", inline: "center" });
    return () => {
      cancelled = true;
    };
  }, [s, index, fit, count, zoom]);

  // 100% view
  useEffect(() => {
    const l = loader.current;
    if (!s || !l || !zoom) return;
    let cancelled = false;
    l.load(index, "full")
      .then((loaded) => {
        const box = zoomBox.current;
        if (cancelled || !box || !loaded.ok) return;
        const dpr = window.devicePixelRatio || 1;
        loaded.img.className = "block max-w-none select-none";
        loaded.img.style.width = `${loaded.meta.width / dpr}px`;
        box.replaceChildren(loaded.img);
        const p = zoomPoint.current;
        box.scrollLeft = loaded.img.offsetWidth * p.x - box.clientWidth / 2;
        box.scrollTop = loaded.img.offsetHeight * p.y - box.clientHeight / 2;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [s, index, zoom]);

  const go = useCallback(
    (i: number) => {
      if (!count) return;
      const next = Math.max(0, Math.min(count - 1, i));
      if (next === index) return;
      direction.current = next >= index ? 1 : -1;
      pressedAt.current = performance.now();
      setIndex(next);
    },
    [count, index],
  );

  // Stable callback for the memoized filmstrip.
  const goRef = useRef(go);
  goRef.current = go;
  const pickThumb = useCallback((i: number) => goRef.current(i), []);

  const setMark = useCallback(
    (patch: Partial<Mark>) => {
      if (!s || !name) return;
      const next: Mark = { ...EMPTY_MARK, ...marks[name], ...patch };
      setMarks((m) => ({ ...m, [name]: next }));
      void cullApi.setMark(s.session, name, next).catch(() => {});
    },
    [s, name, marks],
  );

  const toggleZoom = useCallback(
    (at?: { x: number; y: number }) => {
      if (lowRes) return;
      zoomPoint.current = at ?? { x: 0.5, y: 0.5 };
      setZoom((z) => !z);
    },
    [lowRes],
  );

  const doSend = useCallback(async () => {
    if (!s) return;
    const labels = loadLabelNames(status?.link.heartbeat?.ui_language);
    try {
      const started = await cullApi.send(s.session, scope, labels);
      setSend({ kind: "sending", n: started.file_count, pending: started.command_ids, imported: 0, written: 0, failure: null });
    } catch (e) {
      const err = e as CullError;
      setSend({ kind: "failed", code: err.code === "nothing_to_send" ? t("cull.nothing") : err.code });
    }
  }, [s, scope, status]);

  // Follow the acks of a send.
  useEffect(
    () =>
      onBridgeEvent((e) => {
        if (e.kind !== "command_finished") return;
        setSend((st) => {
          if (st.kind !== "sending" || !st.pending.includes(e.id)) return st;
          const r = e.result;
          const next = {
            ...st,
            pending: st.pending.filter((id) => id !== e.id),
            imported: st.imported + (r.outcome === "acked" ? (r.ack.imported ?? 0) : 0),
            written: st.written + (r.outcome === "acked" ? (r.ack.metadata_written ?? 0) : 0),
            failure: r.outcome === "failed" ? r.error.code : r.outcome === "timed_out" ? "timed_out" : st.failure,
          };
          if (next.pending.length > 0) return next;
          return next.failure ? { kind: "failed", code: next.failure } : { kind: "done", imported: next.imported, written: next.written };
        });
      }),
    [],
  );

  // Keyboard flow (SPEC §2.2)
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return;
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const k = e.key;
      let handled = true;
      if (k === "ArrowRight" || k === "ArrowDown") go(index + 1);
      else if (k === "ArrowLeft" || k === "ArrowUp") go(index - 1);
      else if (k === "Home") go(0);
      else if (k === "End") go(count - 1);
      else if (/^[0-5]$/.test(k)) setMark({ rating: Number(k) });
      else if (/^[6-9]$/.test(k)) {
        const l = Number(k) - 6;
        setMark({ label: mark.label === l ? null : l });
      } else if (k === "p" || k === "P") setMark({ pick: 1 });
      else if (k === "x" || k === "X") setMark({ pick: -1 });
      else if (k === "u" || k === "U") setMark({ pick: 0 });
      else if (k === " " || k === "z" || k === "Z") toggleZoom();
      else if (k === "Enter") void doSend();
      else if (k === "i" || k === "I") setInfo((v) => !v);
      else if (k === "f" || k === "F") {
        const w = getCurrentWindow();
        void w.isFullscreen().then((fs) => w.setFullscreen(!fs));
      } else if (k === "Escape") {
        if (zoom) setZoom(false);
        else void getCurrentWindow().setFullscreen(false);
      } else handled = false;
      if (handled) e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, go, index, count, setMark, mark, toggleZoom, doSend, zoom]);

  const counts = useMemo(() => {
    let picked = 0,
      starred = 0,
      rejected = 0;
    for (const m of Object.values(marks)) {
      if (m.pick === 1) picked++;
      if (m.pick === -1) rejected++;
      if (m.rating > 0) starred++;
    }
    return { picked, starred, rejected };
  }, [marks]);

  const setThumbRef = useCallback((i: number, el: HTMLButtonElement | null) => {
    if (el) thumbs.current.set(i, el);
    else thumbs.current.delete(i);
  }, []);

  // Drag to pan at 100%; click (without drag) leaves 100%.
  const drag = useRef<{ x: number; y: number; sl: number; st: number; moved: boolean } | null>(null);

  if (!s) {
    return (
      <div className="flex h-full flex-col p-8">
        <header className="mb-5 flex items-center justify-between">
          <h1 className="text-lg font-medium text-fog-100">{t("cull.title")}</h1>
        </header>
        <div
          className={`flex flex-1 flex-col items-center justify-center gap-3 rounded-lg border border-dashed transition-colors ${
            over ? "border-amber-soft bg-ink-800" : "border-ink-600 bg-ink-850"
          }`}
        >
          <div className="text-sm text-fog-100">{t("cull.emptyHint")}</div>
          <button
            onClick={async () => {
              const p = await open({ directory: true, multiple: false, title: t("cull.pick") });
              if (typeof p === "string") void openFolder(p);
            }}
            className="rounded-md border border-ink-600 px-3 py-1.5 text-sm text-fog-300 hover:border-fog-500 hover:text-fog-100"
          >
            {t("cull.open")}
          </button>
          {openError && <div className="text-sm text-bad">{openError}</div>}
          <div className="mt-6 max-w-xl text-center text-xs leading-relaxed text-fog-500">{t("cull.keys")}</div>
        </div>
      </div>
    );
  }

  const folderName = s.folder.split(/[/\\]/).filter(Boolean).pop() ?? s.folder;
  const loaded = shown?.index === index ? shown.loaded : null;

  let sendLine: string | null = null;
  if (send.kind === "sending") sendLine = t("cull.sending", { n: send.n });
  else if (send.kind === "done") sendLine = t("cull.sent", { imported: send.imported, written: send.written });
  else if (send.kind === "failed") sendLine = send.code.includes(" ") ? send.code : t("cull.sendFailed", { code: send.code });

  return (
    <div className="flex h-full flex-col bg-ink-950">
      {/* top bar */}
      <div className="flex h-11 shrink-0 items-center gap-3 border-b border-ink-800 px-4 text-xs">
        <button
          onClick={async () => {
            const p = await open({ directory: true, multiple: false, title: t("cull.pick") });
            if (typeof p === "string") void openFolder(p);
          }}
          className="max-w-[12rem] shrink-0 truncate text-sm text-fog-100 hover:text-amber-soft"
          title={s.folder}
        >
          {folderName}
        </button>
        <span className="shrink-0 whitespace-nowrap tabular-nums text-fog-500">
          {index + 1} / {count}
        </span>
        <span className="hidden whitespace-nowrap text-fog-500 lg:inline">{t("cull.counts", counts)}</span>
        <div className="ml-auto flex min-w-0 items-center gap-2">
          {sendLine && (
            <span title={sendLine} className={`min-w-0 truncate ${send.kind === "failed" ? "text-bad" : send.kind === "done" ? "text-ok" : "text-fog-300"}`}>{sendLine}</span>
          )}
          <select
            value={scope}
            onChange={(e) => setScope(e.target.value as SendScope)}
            className="shrink-0 rounded-md border border-ink-600 bg-ink-900 px-2 py-1 text-fog-300 outline-none"
          >
            <option value="picked">{t("cull.scope.picked")}</option>
            <option value="all">{t("cull.scope.all")}</option>
          </select>
          <button
            onClick={() => void doSend()}
            disabled={send.kind === "sending"}
            className="shrink-0 whitespace-nowrap rounded-md bg-amber-soft px-3 py-1 font-medium text-ink-950 hover:bg-amber-soft/90 disabled:opacity-50"
          >
            {t("cull.send")} ↵
          </button>
        </div>
      </div>

      {/* stage */}
      <div className="relative min-h-0 flex-1">
        <div
          ref={stage}
          className={`absolute inset-0 flex items-center justify-center p-3 ${zoom ? "invisible" : ""} ${lowRes ? "" : "cursor-zoom-in"}`}
          onClick={(e) => {
            // Click a point to see it at 100%, like Lightroom's loupe.
            const img = e.target as HTMLElement;
            if (img.tagName !== "IMG") return;
            const r = img.getBoundingClientRect();
            toggleZoom({ x: (e.clientX - r.left) / r.width, y: (e.clientY - r.top) / r.height });
          }}
        />
        {zoom && (
          <div
            ref={zoomBox}
            className="absolute inset-0 cursor-grab overflow-auto active:cursor-grabbing"
            onMouseDown={(e) => {
              const b = zoomBox.current!;
              drag.current = { x: e.clientX, y: e.clientY, sl: b.scrollLeft, st: b.scrollTop, moved: false };
            }}
            onMouseMove={(e) => {
              const d = drag.current;
              if (!d || !(e.buttons & 1)) return;
              const b = zoomBox.current!;
              if (Math.abs(e.clientX - d.x) + Math.abs(e.clientY - d.y) > 3) d.moved = true;
              b.scrollLeft = d.sl - (e.clientX - d.x);
              b.scrollTop = d.st - (e.clientY - d.y);
            }}
            onMouseUp={() => {
              if (drag.current && !drag.current.moved) setZoom(false);
              drag.current = null;
            }}
          />
        )}
        {!zoom && loaded && !loaded.ok && (
          <div className="absolute inset-0 flex items-center justify-center">
            <div className="w-80 rounded-lg border border-ink-700 bg-ink-850 p-5 text-center">
              <div className="truncate text-sm text-fog-100">{name}</div>
              <div className="mt-2 text-xs text-fog-300">{t(`preview.${loaded.error}` as I18nKey)}</div>
              <div className="mt-1 text-xs text-fog-500">{t("preview.stillMarkable")}</div>
            </div>
          </div>
        )}
        {!loaded && <div className="absolute inset-0 flex items-center justify-center text-xs text-fog-500">{t("cull.loading")}</div>}

        {/* marks + info overlay */}
        <div className="pointer-events-none absolute bottom-3 left-4 flex items-center gap-2 rounded bg-ink-950/70 px-2 py-1 text-xs">
          <span className="max-w-[24rem] truncate text-fog-300">{name}</span>
          <Flag pick={mark.pick} />
          <Stars n={mark.rating} size={12} />
          {mark.label != null && <span className="h-2.5 w-2.5 rounded-full" style={{ background: LABEL_COLORS[mark.label] }} />}
          {loaded?.ok && loaded.meta.low_res && (
            <span className="rounded border border-amber-dim px-1 text-[10px] text-amber-soft" title={t("cull.lowResZoom")}>
              {t("cull.lowRes")}
            </span>
          )}
          {zoom && <span className="text-amber-soft">100%</span>}
        </div>
        {info && (
          <div className="pointer-events-none absolute right-4 top-3 rounded bg-ink-950/80 px-3 py-2 text-[11px] leading-5 text-fog-300">
            {latency && (
              <div className="tabular-nums">
                {t("cull.latency", { ms: latency.ms.toFixed(1), avg: latency.avg.toFixed(1), hit: latency.hit ? t("cull.hit") : t("cull.miss") })}
              </div>
            )}
            {loaded?.ok && (
              <div>
                {t("cull.previewInfo", {
                  format: loaded.meta.format.toUpperCase(),
                  w: loaded.meta.preview_width,
                  h: loaded.meta.preview_height,
                  source: loaded.meta.source,
                })}
              </div>
            )}
          </div>
        )}
      </div>

      {/* filmstrip */}
      <div className="flex h-[92px] shrink-0 items-center gap-1.5 overflow-x-auto border-t border-ink-800 px-3">
        {items.map((it, i) => (
          <Thumb
            key={it.name}
            session={s.session}
            index={i}
            name={it.name}
            mark={marks[it.name] ?? EMPTY_MARK}
            current={i === index}
            onPick={pickThumb}
            setRef={setThumbRef}
          />
        ))}
      </div>
    </div>
  );
}
