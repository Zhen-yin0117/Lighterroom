import { emit } from "@tauri-apps/api/event";
import { save } from "@tauri-apps/plugin-dialog";
import { useState } from "react";
import { api, type Status } from "../bridge";
import {
  defaultLabelNames,
  LABEL_COLORS,
  loadLabelNames,
  saveLabelNames,
} from "../cull";
import {
  languagePref,
  setLanguagePref,
  t,
  type I18nKey,
  type LanguagePref,
} from "../i18n";

function Row({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex justify-between gap-4 py-1.5 text-sm">
      <span className="text-fog-500">{label}</span>
      <span className="truncate text-right tabular-nums text-fog-300">
        {value}
      </span>
    </div>
  );
}

const Button = (
  p: React.ButtonHTMLAttributes<HTMLButtonElement> & { primary?: boolean },
) => {
  const { primary, className, ...rest } = p;
  return (
    <button
      {...rest}
      className={`rounded-md px-3 py-1.5 text-sm transition-colors disabled:opacity-40 ${
        primary
          ? "bg-amber-soft text-ink-950 hover:bg-[#d4b47a]"
          : "bg-ink-800 text-fog-100 hover:bg-ink-700"
      } ${className ?? ""}`}
    />
  );
};

function LabelNames({ lrcLanguage }: { lrcLanguage?: string | null }) {
  const [names, setNames] = useState(() => loadLabelNames(lrcLanguage));
  const update = (next: string[]) => {
    setNames(next);
    saveLabelNames(next);
  };
  return (
    <section className="rounded-lg border border-ink-800 bg-ink-850 px-5 py-4">
      <div className="flex items-center justify-between">
        <h2 className="text-sm text-fog-100">{t("settings.labels")}</h2>
        <button
          onClick={() => update(defaultLabelNames(lrcLanguage))}
          className="text-xs text-fog-500 hover:text-fog-100"
        >
          {t("settings.labelsReset")}
        </button>
      </div>
      <p className="mt-1 text-xs leading-relaxed text-fog-500">
        {t("settings.labelsHelp")}
      </p>
      <div className="mt-3 grid grid-cols-5 gap-2">
        {names.map((n, i) => (
          <label
            key={i}
            className="flex items-center gap-1.5 rounded-md border border-ink-700 bg-ink-900 px-2 py-1"
          >
            <span
              className="h-2.5 w-2.5 shrink-0 rounded-full"
              style={{ background: LABEL_COLORS[i] }}
            />
            {i < 4 && <span className="text-[10px] text-fog-500">{i + 6}</span>}
            <input
              value={n}
              onChange={(e) =>
                update(names.map((x, j) => (j === i ? e.target.value : x)))
              }
              className="min-w-0 flex-1 bg-transparent text-sm text-fog-100 outline-none"
            />
          </label>
        ))}
      </div>
    </section>
  );
}

function LanguagePicker() {
  const current = languagePref();
  const choose = async (pref: LanguagePref) => {
    if (pref === current) return;
    setLanguagePref(pref);
    await api.setLanguage(pref).catch(() => {});
    await emit("language-changed");
  };
  const options: [LanguagePref, string][] = [
    ["system", t("settings.language.system")],
    ["zh", "中文"],
    ["en", "English"],
  ];
  return (
    <section className="flex items-center justify-between rounded-lg border border-ink-800 bg-ink-850 px-5 py-3">
      <h2 className="text-sm text-fog-100">{t("settings.language")}</h2>
      <div className="flex gap-1 rounded-md bg-ink-900 p-0.5">
        {options.map(([value, label]) => (
          <button
            key={value}
            onClick={() => void choose(value)}
            className={`rounded px-3 py-1 text-sm transition-colors ${
              value === current
                ? "bg-ink-700 text-fog-100"
                : "text-fog-500 hover:text-fog-100"
            }`}
          >
            {label}
          </button>
        ))}
      </div>
    </section>
  );
}

function Diagnostics() {
  const [saved, setSaved] = useState<{ path: string; files: string[] } | null>(
    null,
  );
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const run = async () => {
    const stamp = new Date()
      .toISOString()
      .slice(0, 16)
      .replace(/[-:]/g, "")
      .replace("T", "-");
    const path = await save({
      defaultPath: `LighterRoom-diagnostics-${stamp}.zip`,
      filters: [{ name: "ZIP", extensions: ["zip"] }],
    });
    if (!path) return;
    setBusy(true);
    setError(null);
    try {
      setSaved(await api.exportDiagnostics(path));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const folder = saved ? saved.path.replace(/[\\/][^\\/]*$/, "") : "";
  return (
    <section className="rounded-lg border border-ink-800 bg-ink-850 px-5 py-4">
      <div className="flex items-center justify-between">
        <h2 className="text-sm text-fog-100">{t("settings.diag")}</h2>
        <Button disabled={busy} onClick={() => void run()}>
          {t("settings.diagExport")}
        </Button>
      </div>
      <p className="mt-1 text-xs leading-relaxed text-fog-500">
        {t("settings.diagHelp")}
      </p>
      {saved && (
        <p className="mt-3 flex items-center gap-3 text-sm text-fog-300">
          <span className="min-w-0 truncate">
            {t("settings.diagSaved", {
              n: saved.files.length,
              path: saved.path,
            })}
          </span>
          <button
            onClick={() => void api.revealFolder(folder)}
            className="shrink-0 text-amber-soft hover:underline"
          >
            {t("settings.diagReveal")}
          </button>
        </p>
      )}
      {error && <p className="mt-3 text-sm text-bad">{error}</p>}
    </section>
  );
}

export function Settings({
  status,
  refresh,
}: {
  status: Status | null;
  refresh: () => void;
}) {
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  if (!status) return null;
  const p = status.plugin;
  const hb = status.link.online ? status.link.heartbeat : null;
  const stateKey = `state.${p.state}` as I18nKey;
  const helpKey = `state.${p.state}.help` as I18nKey;
  const tone =
    p.state === "ready"
      ? "bg-ok"
      : p.state === "outdated" || p.state === "lrc_not_running"
        ? "bg-warn"
        : "bg-bad";

  const install = async () => {
    setBusy(true);
    try {
      await api.installPlugin();
      setNote(t("settings.installed"));
    } catch (e) {
      setNote(String(e));
    } finally {
      setBusy(false);
      refresh();
    }
  };

  const ping = async () => {
    setBusy(true);
    try {
      const ms = await api.ping();
      setNote(t("settings.pingOk", { ms }));
    } catch (e) {
      setNote(t("settings.pingFail", { reason: String(e) }));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex h-full flex-col gap-5 overflow-auto p-8">
      <h1 className="text-lg font-medium text-fog-100">
        {t("settings.title")}
      </h1>

      <section className="rounded-lg border border-ink-800 bg-ink-850 p-5">
        <div className="text-xs uppercase tracking-wide text-fog-500">
          {t("settings.plugin")}
        </div>
        <div className="mt-3 flex items-center gap-2">
          <span className={`h-2 w-2 rounded-full ${tone}`} />
          <span className="text-base text-fog-100">
            {p.state === "outdated"
              ? t("state.outdated", {
                  installed: p.installed,
                  bundled: p.bundled,
                })
              : t(stateKey)}
          </span>
        </div>
        <p className="mt-1 text-sm text-fog-500">{t(helpKey)}</p>

        <div className="mt-4 flex flex-wrap gap-2">
          {p.state === "not_installed" && (
            <Button primary disabled={busy} onClick={install}>
              {t("settings.install")}
            </Button>
          )}
          {p.state === "outdated" && (
            <Button primary disabled={busy} onClick={install}>
              {t("settings.update")}
            </Button>
          )}
          {p.state !== "not_installed" && p.state !== "outdated" && (
            <Button disabled={busy} onClick={install}>
              {t("settings.reinstall")}
            </Button>
          )}
          <Button onClick={() => void api.revealModules()}>
            {t("settings.reveal")}
          </Button>
          <Button disabled={busy || !status.link.online} onClick={ping}>
            {t("settings.ping")}
          </Button>
        </div>
        {note && <p className="mt-3 text-sm text-fog-300">{note}</p>}
      </section>

      <section className="rounded-lg border border-ink-800 bg-ink-850 px-5 py-3">
        <Row
          label={t("settings.bundled")}
          value={status.bundled_version ?? "—"}
        />
        <Row
          label={t("settings.installedVersion")}
          value={status.installed_version ?? "—"}
        />
        <Row label={t("settings.lrc")} value={hb?.lrc_version ?? "—"} />
        <Row label={t("settings.catalog")} value={hb?.catalog_name ?? "—"} />
        <Row
          label={t("settings.socket")}
          value={hb ? `${hb.socket_state} · ${hb.socket_port}` : "—"}
        />
        <Row
          label={t("settings.http")}
          value={String(status.link.desktop_http_port)}
        />
        <Row
          label={t("settings.heartbeat")}
          value={
            status.link.last_heartbeat_ms_ago == null
              ? "—"
              : t("settings.secondsAgo", {
                  s: Math.round(status.link.last_heartbeat_ms_ago / 1000),
                })
          }
        />
      </section>

      <LanguagePicker />
      <LabelNames lrcLanguage={hb?.ui_language} />
      <Diagnostics />
    </div>
  );
}
