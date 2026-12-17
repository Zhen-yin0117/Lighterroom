// Export Pipelines (M4): edit pipeline presets with a live preview, and
// follow exports that Lightroom Classic hands to the pipeline.

import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useMemo, useState, type ReactNode } from "react";
import {
  ASPECTS,
  exportApi,
  HIDEABLE,
  newOutput,
  newPreset,
  useExportSessions,
  type FrameTemplate,
  type Output,
  type Preset,
  type Preview,
  type SessionSummary,
} from "../export";
import { t, type I18nKey } from "../i18n";

const input =
  "w-full rounded-md border border-ink-600 bg-ink-900 px-2 py-1 text-xs text-fog-100 outline-none focus:border-amber-dim disabled:opacity-40";

function Field({ label, children, wide }: { label: string; children: ReactNode; wide?: boolean }) {
  return (
    <label className={`flex flex-col gap-1 ${wide ? "col-span-2" : ""}`}>
      <span className="text-[11px] text-fog-500">{label}</span>
      {children}
    </label>
  );
}

/**
 * A number field that keeps what is typed ("0.", "8") and reports a value
 * only when the text parses; out-of-range values are fixed on blur.
 */
function NumberInput({
  value,
  onChange,
  disabled,
  placeholder,
  min,
  max,
}: {
  value: number | null;
  onChange: (v: number | null) => void;
  disabled?: boolean;
  placeholder?: string;
  min?: number;
  max?: number;
}) {
  const [text, setText] = useState(value == null ? "" : String(value));
  useEffect(() => {
    const parsed = parseFloat(text);
    if ((value == null && text.trim() !== "") || (value != null && parsed !== value)) setText(value == null ? "" : String(value));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value]);
  const clamp = (n: number) => Math.min(max ?? Infinity, Math.max(min ?? -Infinity, n));
  return (
    <input
      className={input}
      inputMode="decimal"
      disabled={disabled}
      placeholder={placeholder}
      value={text}
      onChange={(e) => {
        const t = e.target.value.replace(",", ".");
        if (!/^\d*\.?\d*$/.test(t)) return;
        setText(t);
        const n = parseFloat(t);
        if (t.trim() === "") onChange(null);
        else if (Number.isFinite(n) && n > 0 && clamp(n) === n) onChange(n);
      }}
      onBlur={() => {
        const n = parseFloat(text);
        const v = Number.isFinite(n) && n > 0 ? clamp(n) : null;
        onChange(v);
        setText(v == null ? "" : String(v));
      }}
    />
  );
}

function OutputCard({
  o,
  frames,
  selected,
  onSelect,
  onChange,
  onRemove,
}: {
  o: Output;
  frames: FrameTemplate[];
  selected: boolean;
  onSelect: () => void;
  onChange: (o: Output) => void;
  onRemove: () => void;
}) {
  const set = (patch: Partial<Output>) => onChange({ ...o, ...patch });
  const derived = o.kind === "derived";
  const aspectKey = o.aspect ? `${o.aspect[0]}:${o.aspect[1]}` : "original";
  return (
    <div
      onClick={onSelect}
      className={`rounded-lg border bg-ink-850 p-3 transition-colors ${selected ? "border-amber-dim" : "border-ink-800 hover:border-ink-600"}`}
    >
      <div className="mb-2 flex items-center gap-2">
        <input className={`${input} flex-1 text-sm`} value={o.label} onChange={(e) => set({ label: e.target.value })} />
        <button
          onClick={(e) => {
            e.stopPropagation();
            onRemove();
          }}
          title={t("export.removeOutput")}
          className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-fog-500 hover:bg-ink-800 hover:text-fog-100"
        >
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
            <path d="M6 6l12 12M18 6 6 18" />
          </svg>
        </button>
      </div>
      <div className="grid grid-cols-2 gap-2 xl:grid-cols-4">
        <Field label={t("export.kind")}>
          <select className={input} value={o.kind} onChange={(e) => set({ kind: e.target.value as Output["kind"] })}>
            <option value="derived">{t("export.kind.derived")}</option>
            <option value="original">{t("export.kind.original")}</option>
          </select>
        </Field>
        <Field label={t("export.suffix")}>
          <input className={input} value={o.suffix} onChange={(e) => set({ suffix: e.target.value })} />
        </Field>
        <Field label={t("export.aspect")}>
          <select
            className={input}
            disabled={!derived}
            value={aspectKey}
            onChange={(e) => set({ aspect: ASPECTS.find((a) => (a.value ? `${a.value[0]}:${a.value[1]}` : "original") === e.target.value)?.value ?? null })}
          >
            {ASPECTS.map((a) => (
              <option key={a.label} value={a.value ? `${a.value[0]}:${a.value[1]}` : "original"}>
                {a.value ? a.label : t("export.aspect.original")}
              </option>
            ))}
          </select>
        </Field>
        <Field label={t("export.fit")}>
          <select className={input} disabled={!derived || !o.aspect} value={o.fit} onChange={(e) => set({ fit: e.target.value as Output["fit"] })}>
            <option value="crop">{t("export.fit.crop")}</option>
            <option value="pad_white">{t("export.fit.pad_white")}</option>
            <option value="pad_blur">{t("export.fit.pad_blur")}</option>
          </select>
        </Field>
        <Field label={t("export.longEdge")}>
          <NumberInput
            disabled={!derived}
            placeholder={t("export.full")}
            min={256}
            max={16384}
            value={o.long_edge}
            onChange={(v) => set({ long_edge: v == null ? null : Math.round(v) })}
          />
        </Field>
        <Field label={t("export.frame")}>
          <select className={input} disabled={!derived} value={o.frame ?? ""} onChange={(e) => set({ frame: e.target.value || null })}>
            <option value="">{t("export.frame.none")}</option>
            {frames.map((f) => (
              <option key={f.id} value={f.id}>
                {f.name}
              </option>
            ))}
          </select>
        </Field>
        <Field label={t("export.maxMb")}>
          <NumberInput
            disabled={!derived}
            placeholder={t("export.unlimited")}
            min={0.1}
            max={500}
            value={o.max_kb ? o.max_kb / 1000 : null}
            onChange={(mb) => set({ max_kb: mb == null ? null : Math.round(mb * 1000) })}
          />
        </Field>
        <Field label={t("export.quality")}>
          <NumberInput
            disabled={!derived}
            min={40}
            max={100}
            value={o.quality}
            onChange={(q) => set({ quality: q == null ? 92 : Math.round(q) })}
          />
        </Field>
      </div>
      {derived && (
        <label className="mt-2 flex items-center gap-2 text-[11px] text-fog-500">
          <input type="checkbox" checked={o.keep_exif} onChange={(e) => set({ keep_exif: e.target.checked })} />
          {t("export.keepExif")}
        </label>
      )}
    </div>
  );
}

function PreviewPane({ preset, output }: { preset: Preset; output: Output | null }) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [sample, setSample] = useState<string | null>(null);
  const key = JSON.stringify([output, preset.frame_options, sample]);

  useEffect(() => {
    if (!output || output.kind === "original") {
      setPreview(null);
      return;
    }
    let stale = false;
    const timer = setTimeout(() => {
      exportApi
        .preview(output, preset.frame_options, sample)
        .then((p) => {
          if (!stale) {
            setPreview(p);
            setError(null);
          }
        })
        .catch((e) => !stale && setError(String(e)));
    }, 200);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);

  const pick = async () => {
    const p = await open({ multiple: false, title: t("export.pickSample") });
    if (typeof p === "string") setSample(p);
  };

  return (
    <div className="flex w-60 shrink-0 flex-col gap-2 xl:w-80">
      <div className="flex items-center justify-between">
        <h2 className="text-xs font-medium tracking-wide text-fog-500">{t("export.preview")}</h2>
        <button onClick={() => void pick()} className="rounded-md px-2 py-0.5 text-[11px] text-amber-soft hover:bg-ink-800">
          {t("export.pickSample")}
        </button>
      </div>
      <div className="flex min-h-48 flex-1 items-center justify-center overflow-hidden rounded-lg border border-ink-800 bg-ink-950 p-3">
        {!output ? (
          <span className="text-xs text-fog-500">{t("export.previewPick")}</span>
        ) : output.kind === "original" ? (
          <span className="px-4 text-center text-xs leading-relaxed text-fog-500">{t("export.previewOriginal")}</span>
        ) : error ? (
          <span className="px-4 text-center text-xs text-bad">{error}</span>
        ) : preview ? (
          <img src={preview.data_url} className="max-h-full max-w-full object-contain shadow-lg" alt="" />
        ) : (
          <span className="text-xs text-fog-500">{t("cull.loading")}</span>
        )}
      </div>
      {output && output.kind === "derived" && (
        <div className="text-[11px] leading-relaxed text-fog-500">
          {sample ? sample.split(/[\\/]/).pop() : t("export.sampleBuiltin")}
          {preview && ` · ${preview.width}×${preview.height}`}
        </div>
      )}
    </div>
  );
}

function when(ms: number): string {
  return new Date(ms).toLocaleString(undefined, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

function SessionRow({ s }: { s: SessionSummary }) {
  const pct = s.outputs_total ? Math.round(((s.outputs_done + s.outputs_failed) / s.outputs_total) * 100) : 0;
  const state: I18nKey = s.state === "done" ? (s.outputs_failed ? "export.state.partial" : "export.state.done") : "export.state.running";
  return (
    <li className="flex items-center gap-3 border-b border-ink-800 px-4 py-2.5 last:border-b-0">
      <span className={`h-2 w-2 shrink-0 rounded-full ${s.state !== "done" ? "bg-warn" : s.outputs_failed ? "bg-bad" : "bg-ok"}`} />
      <div className="min-w-0 flex-1">
        <div className="flex items-baseline gap-2 text-sm text-fog-100">
          <span className="truncate">{s.preset_name}</span>
          <span className="shrink-0 text-xs text-fog-500">{when(s.created_ms)}</span>
        </div>
        <div className="truncate text-xs text-fog-500" title={s.errors.join("\n")}>
          {t(state)} · {t("export.progress", { done: s.outputs_done, total: s.outputs_total, photos: s.photos })}
          {s.outputs_failed > 0 && ` · ${t("export.failed", { n: s.outputs_failed })}`}
          {s.masters_deleted > 0 && ` · ${t("export.mastersTrashed", { n: s.masters_deleted })}`}
          {s.masters_kept_after_failure > 0 && ` · ${t("export.mastersKept", { n: s.masters_kept_after_failure })}`}
          {s.timed_out && ` · ${t("export.timedOut")}`}
          {s.errors[0] && ` · ${s.errors[0]}`}
        </div>
        {s.state !== "done" && (
          <div className="mt-1 h-1 overflow-hidden rounded bg-ink-800">
            <div className="h-full bg-amber-soft transition-all" style={{ width: `${pct}%` }} />
          </div>
        )}
      </div>
      {s.folder && (
        <button
          onClick={() => void exportApi.revealFolder(s.folder!)}
          className="shrink-0 rounded-md border border-ink-600 px-2.5 py-1 text-xs text-fog-300 hover:border-fog-500 hover:text-fog-100"
        >
          {t("export.reveal")}
        </button>
      )}
    </li>
  );
}

export function Export() {
  const [presets, setPresets] = useState<Preset[]>([]);
  const [saved, setSaved] = useState<string>("[]");
  const [frames, setFrames] = useState<FrameTemplate[]>([]);
  const [current, setCurrent] = useState(0);
  const [selectedOut, setSelectedOut] = useState(0);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const sessions = useExportSessions();

  useEffect(() => {
    exportApi.presets().then((p) => {
      setPresets(p);
      setSaved(JSON.stringify(p));
    });
    exportApi.frames().then(setFrames);
  }, []);

  const dirty = useMemo(() => JSON.stringify(presets) !== saved, [presets, saved]);
  const preset = presets[current] as Preset | undefined;
  const output = preset?.outputs[selectedOut] ?? null;

  const updatePreset = (p: Preset) => setPresets((all) => all.map((x, i) => (i === current ? p : x)));
  const save = async () => {
    try {
      await exportApi.savePresets(presets);
      setSaved(JSON.stringify(presets));
      setMessage({ ok: true, text: t("export.saved") });
    } catch (e) {
      setMessage({ ok: false, text: String(e) });
    }
  };
  const importFrame = async () => {
    const p = await open({ multiple: false, title: t("export.importFrame"), filters: [{ name: "SVG", extensions: ["svg"] }] });
    if (typeof p !== "string") return;
    try {
      const f = await exportApi.importFrame(p);
      setFrames(await exportApi.frames());
      setMessage({ ok: true, text: t("export.frameImported", { name: f.name }) });
    } catch (e) {
      setMessage({ ok: false, text: String(e) });
    }
  };

  return (
    <div className="flex h-full flex-col gap-4 overflow-hidden p-8">
      <header className="flex items-start gap-4">
        <div className="min-w-0 flex-1">
          <h1 className="text-lg font-medium text-fog-100">{t("export.title")}</h1>
          <p className="mt-1 text-xs leading-relaxed text-fog-500">{t("export.subtitle")}</p>
        </div>
        {message && <span className={`mt-1 max-w-xs truncate text-xs ${message.ok ? "text-ok" : "text-bad"}`} title={message.text}>{message.text}</span>}
        <button
          disabled={!dirty}
          onClick={() => void save()}
          className="shrink-0 whitespace-nowrap rounded-md bg-amber-soft px-3 py-1.5 text-sm font-medium text-ink-950 hover:bg-amber-soft/90 disabled:opacity-40"
        >
          {t("export.save")}
        </button>
      </header>

      <div className="flex min-h-0 flex-1 gap-5">
        <aside className="flex w-36 shrink-0 flex-col gap-1">
          {presets.map((p, i) => (
            <button
              key={p.id}
              onClick={() => {
                setCurrent(i);
                setSelectedOut(0);
              }}
              className={`truncate rounded-md px-3 py-2 text-left text-sm ${i === current ? "bg-ink-800 text-fog-100" : "text-fog-300 hover:bg-ink-850"}`}
            >
              {p.name || "—"}
              <span className="block text-[11px] text-fog-500">{t("export.outputs", { n: p.outputs.length })}</span>
            </button>
          ))}
          <button
            onClick={() => {
              setPresets((all) => [...all, newPreset(t("export.newPreset"))]);
              setCurrent(presets.length);
              setSelectedOut(0);
            }}
            className="mt-1 rounded-md px-3 py-1.5 text-left text-xs text-amber-soft hover:bg-ink-800"
          >
            + {t("export.addPreset")}
          </button>
          <button onClick={() => void importFrame()} className="rounded-md px-3 py-1.5 text-left text-xs text-amber-soft hover:bg-ink-800">
            + {t("export.importFrame")}
          </button>
        </aside>

        {preset && (
          <section className="min-w-0 flex-1 overflow-auto pr-1">
            <div className="mb-3 grid grid-cols-2 gap-3">
              <Field label={t("export.presetName")}>
                <input className={`${input} text-sm`} value={preset.name} onChange={(e) => updatePreset({ ...preset, name: e.target.value })} />
              </Field>
              <Field label={t("export.signature")}>
                <input
                  className={`${input} text-sm`}
                  placeholder="© Your Name"
                  value={preset.frame_options.signature}
                  onChange={(e) => updatePreset({ ...preset, frame_options: { ...preset.frame_options, signature: e.target.value } })}
                />
              </Field>
            </div>
            <div className="mb-3">
              <span className="text-[11px] text-fog-500">{t("export.hide")}</span>
              <div className="mt-1 flex flex-wrap gap-1.5">
                {HIDEABLE.map((h) => {
                  const hidden = preset.frame_options.hide.includes(h);
                  return (
                    <button
                      key={h}
                      onClick={() =>
                        updatePreset({
                          ...preset,
                          frame_options: {
                            ...preset.frame_options,
                            hide: hidden ? preset.frame_options.hide.filter((x) => x !== h) : [...preset.frame_options.hide, h],
                          },
                        })
                      }
                      className={`rounded-full border px-2.5 py-0.5 text-[11px] ${
                        hidden ? "border-ink-700 text-fog-500 line-through" : "border-ink-600 text-fog-300 hover:border-fog-500"
                      }`}
                    >
                      {t(`export.field.${h}` as I18nKey)}
                    </button>
                  );
                })}
              </div>
            </div>
            <div className="flex flex-col gap-2">
              {preset.outputs.map((o, i) => (
                <OutputCard
                  key={i}
                  o={o}
                  frames={frames}
                  selected={i === selectedOut}
                  onSelect={() => setSelectedOut(i)}
                  onChange={(n) => updatePreset({ ...preset, outputs: preset.outputs.map((x, j) => (j === i ? n : x)) })}
                  onRemove={() => {
                    updatePreset({ ...preset, outputs: preset.outputs.filter((_, j) => j !== i) });
                    setSelectedOut(0);
                  }}
                />
              ))}
            </div>
            <div className="mt-2 flex items-center gap-3">
              <button
                onClick={() => {
                  updatePreset({ ...preset, outputs: [...preset.outputs, newOutput(preset.outputs)] });
                  setSelectedOut(preset.outputs.length);
                }}
                className="rounded-md px-2 py-1 text-xs text-amber-soft hover:bg-ink-800"
              >
                + {t("export.addOutput")}
              </button>
              {presets.length > 1 && (
                <button
                  onClick={() => {
                    setPresets((all) => all.filter((_, i) => i !== current));
                    setCurrent(0);
                    setSelectedOut(0);
                  }}
                  className="ml-auto rounded-md px-2 py-1 text-xs text-fog-500 hover:bg-ink-800 hover:text-bad"
                >
                  {t("export.deletePreset")}
                </button>
              )}
            </div>
          </section>
        )}

        {preset && <PreviewPane preset={preset} output={output} />}
      </div>

      <section className="flex h-32 shrink-0 flex-col">
        <h2 className="mb-2 text-xs font-medium tracking-wide text-fog-500">{t("export.recent")}</h2>
        <div className="min-h-0 flex-1 overflow-auto rounded-lg border border-ink-800 bg-ink-850">
          {sessions.length === 0 ? (
            <div className="flex h-full items-center justify-center px-6 text-center text-xs leading-relaxed text-fog-500">{t("export.recentEmpty")}</div>
          ) : (
            <ul>
              {sessions.map((s) => (
                <SessionRow key={s.session} s={s} />
              ))}
            </ul>
          )}
        </div>
      </section>
    </div>
  );
}
