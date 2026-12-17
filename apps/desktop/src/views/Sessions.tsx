import { open } from "@tauri-apps/plugin-dialog";
import { useState, type ReactNode } from "react";
import { t, type I18nKey } from "../i18n";
import { isWorthShowing, jobState, progressOf, totals, useFolderDrop, useJobs, type Job } from "../jobs";
import { useWatchSessions, watchApi, type WatchError, type WatchSession } from "../watch";

function folderName(path: string) {
  const parts = path.split(/[/\\]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

function clock(ms: number) {
  return new Date(ms).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
  });
}

function JobRow({ job, online, onCancel }: { job: Job; online: boolean; onCancel: (j: Job) => void }) {
  const state = jobState(job, online);
  const sum = totals(job);
  const prog = progressOf(job);
  const active = state === "waiting" || state === "sending" || state === "importing";
  const dot =
    state === "done"
      ? sum.failed > 0
        ? "bg-warn"
        : "bg-ok"
      : state === "failed"
        ? "bg-bad"
        : state === "cancelled" || state === "cancelling"
          ? "bg-ink-600"
          : state === "waiting"
            ? "bg-warn animate-pulse"
            : "bg-amber-soft animate-pulse";
  let detail: string;
  if (state === "waiting") detail = t("jobs.waiting");
  else if (state === "sending") detail = t("jobs.sending");
  else if (state === "importing") detail = t("jobs.importing", { done: prog.done, total: prog.total });
  else if (state === "cancelling") detail = t("jobs.cancelling");
  else if (state === "cancelled")
    detail = sum.imported > 0 ? t("jobs.cancelledAfter", { done: sum.imported }) : t("jobs.cancelled");
  else if (state === "failed")
    detail = job.failure === "timed_out" ? t("jobs.timeout") : t("jobs.error", { code: job.failure ?? "" });
  else {
    detail = t("jobs.done", { imported: sum.imported, skipped: sum.skipped });
    if (sum.locked) detail += ` · ${t("jobs.locked")}`;
    if (sum.failed > 0) detail += ` · ${t("jobs.failedFiles", { n: sum.failed })}`;
  }
  return (
    <li className="flex items-center gap-3 border-b border-ink-800 px-4 py-3 last:border-b-0">
      <span className={`h-2 w-2 shrink-0 rounded-full ${dot}`} />
      <div className="min-w-0 flex-1">
        <div className="flex items-baseline gap-2">
          <span className="truncate text-sm text-fog-100">{folderName(job.folder)}</span>
          <span className="shrink-0 text-xs text-fog-500">{t("jobs.files", { n: job.fileCount })}</span>
          {job.source === "watch" && (
            <span className="shrink-0 rounded border border-ink-600 px-1 text-[10px] leading-4 text-fog-500">
              {t("jobs.auto")}
            </span>
          )}
        </div>
        <div className="truncate text-xs text-fog-500" title={job.folder}>
          {detail}
        </div>
        {(state === "importing" || state === "cancelling") && (
          <div className="mt-1.5 h-1 overflow-hidden rounded-full bg-ink-700">
            <div
              className="h-full rounded-full bg-amber-soft transition-[width] duration-300"
              style={{
                width: `${prog.total ? (100 * prog.done) / prog.total : 0}%`,
              }}
            />
          </div>
        )}
      </div>
      {active && (
        <button
          onClick={() => onCancel(job)}
          className="shrink-0 rounded-md border border-ink-600 px-2.5 py-1 text-xs text-fog-300 transition-colors hover:border-bad/60 hover:text-bad"
        >
          {t("jobs.cancel")}
        </button>
      )}
      <span className="shrink-0 text-xs tabular-nums text-fog-500">{clock(job.startedAt)}</span>
    </li>
  );
}

function statusLine(s: WatchSession): { text: string; dot: string } {
  if (!s.enabled) return { text: t("watch.paused"), dot: "bg-ink-600" };
  if (s.status === "unavailable") return { text: t("watch.unavailable"), dot: "bg-bad" };
  if (s.status === "starting") return { text: t("watch.starting"), dot: "bg-fog-500 animate-pulse" };
  const parts = [t("watch.watching")];
  if (s.pending_files > 0) parts.push(t("watch.pending", { n: s.pending_files }));
  if (s.queued_files > 0) parts.push(t("watch.queued", { n: s.queued_files }));
  if (s.last_sync_ms) parts.push(t("watch.lastSync", { time: clock(s.last_sync_ms) }));
  const busy = s.pending_files > 0 || s.queued_files > 0;
  return {
    text: parts.join(" · "),
    dot: busy ? "bg-amber-soft animate-pulse" : "bg-ok",
  };
}

function IconButton({ label, onClick, children }: { label: string; onClick: () => void; children: ReactNode }) {
  return (
    <button
      title={label}
      aria-label={label}
      onClick={onClick}
      className="flex h-7 w-7 items-center justify-center rounded-md text-fog-500 transition-colors hover:bg-ink-800 hover:text-fog-100"
    >
      {children}
    </button>
  );
}

function SessionRow({
  s,
  onSync,
  onError,
}: {
  s: WatchSession;
  onSync: (folder: string) => void;
  onError: (e: WatchError) => void;
}) {
  const { text, dot } = statusLine(s);
  return (
    <li className="flex items-center gap-3 border-b border-ink-800 px-4 py-3 last:border-b-0">
      <span className={`h-2 w-2 shrink-0 rounded-full ${dot}`} />
      <div className="min-w-0 flex-1">
        <div className={`truncate text-sm ${s.enabled ? "text-fog-100" : "text-fog-500"}`} title={s.folder}>
          {folderName(s.folder)}
        </div>
        <div className="truncate text-xs text-fog-500">{text}</div>
      </div>
      <button
        onClick={() => onSync(s.folder)}
        className="shrink-0 rounded-md border border-ink-600 px-2.5 py-1 text-xs text-fog-300 transition-colors hover:border-fog-500 hover:text-fog-100"
      >
        {t("watch.syncNow")}
      </button>
      <IconButton
        label={s.enabled ? t("watch.toggleOff") : t("watch.toggleOn")}
        onClick={() => watchApi.setEnabled(s.id, !s.enabled).catch(onError)}
      >
        {s.enabled ? (
          <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
            <rect x="6" y="5" width="4" height="14" rx="1" />
            <rect x="14" y="5" width="4" height="14" rx="1" />
          </svg>
        ) : (
          <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
            <path d="M8 5.5v13a1 1 0 0 0 1.5.86l10.5-6.5a1 1 0 0 0 0-1.72L9.5 4.64A1 1 0 0 0 8 5.5Z" />
          </svg>
        )}
      </IconButton>
      <IconButton label={t("watch.remove")} onClick={() => watchApi.remove(s.id).catch(onError)}>
        <svg
          width="14"
          height="14"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.8"
          strokeLinecap="round"
        >
          <path d="M6 6l12 12M18 6 6 18" />
        </svg>
      </IconButton>
    </li>
  );
}

function errorText(e: WatchError): string {
  if (e.code === "sync") return t(`err.${e.detail.code}` as I18nKey);
  return t(`watch.err.${e.code}` as I18nKey);
}

export function Sessions({ online }: { online: boolean }) {
  const { jobs, sync, syncDropped, cancel, lastError } = useJobs();
  const sessions = useWatchSessions();
  const [watchError, setWatchError] = useState<WatchError | null>(null);
  const over = useFolderDrop((paths) => void syncDropped(paths));
  const shown = jobs.filter(isWorthShowing);

  const addFolder = async () => {
    const picked = await open({
      directory: true,
      multiple: false,
      title: t("watch.pick"),
    });
    if (typeof picked !== "string") return;
    try {
      await watchApi.add(picked);
      setWatchError(null);
    } catch (e) {
      setWatchError(e as WatchError);
    }
  };

  return (
    <div className="flex h-full flex-col gap-5 overflow-hidden p-8">
      <header>
        <h1 className="text-lg font-medium text-fog-100">{t("sessions.title")}</h1>
        <p className="mt-1 text-sm text-fog-500">{t("sessions.subtitle")}</p>
      </header>

      <div
        className={`flex h-36 shrink-0 flex-col items-center justify-center gap-2 rounded-lg border border-dashed transition-colors ${
          over ? "border-amber-soft bg-ink-800" : "border-ink-600 bg-ink-850"
        }`}
      >
        <svg
          width="30"
          height="30"
          viewBox="0 0 24 24"
          fill="none"
          className={over ? "text-amber-soft" : "text-fog-500"}
        >
          <path
            d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z"
            stroke="currentColor"
            strokeWidth="1.4"
          />
          <path d="M12 10v6m0 0-2.5-2.5M12 16l2.5-2.5" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
        </svg>
        <div className="text-sm text-fog-100">{over ? t("drop.active") : t("drop.hint")}</div>
        <div className="text-xs text-fog-500">{t("drop.sub")}</div>
        {!online && <div className="mt-1 max-w-md text-center text-xs text-amber-dim">{t("drop.offlineNote")}</div>}
      </div>

      {(lastError || watchError) && (
        <div className="shrink-0 rounded-md border border-bad/40 bg-ink-850 px-4 py-2 text-sm text-bad">
          {lastError ? t(`err.${lastError.code}` as const) : errorText(watchError!)}
        </div>
      )}

      <section className="shrink-0">
        <div className="mb-2 flex items-center justify-between">
          <h2 className="text-xs font-medium tracking-wide text-fog-500">{t("watch.title")}</h2>
          <button
            onClick={() => void addFolder()}
            className="rounded-md px-2 py-1 text-xs text-amber-soft transition-colors hover:bg-ink-800"
          >
            {t("watch.add")}
          </button>
        </div>
        <div className="max-h-56 overflow-auto rounded-lg border border-ink-800 bg-ink-850">
          {sessions.length === 0 ? (
            <div className="px-4 py-4 text-xs leading-relaxed text-fog-500">{t("watch.empty")}</div>
          ) : (
            <ul>
              {sessions.map((s) => (
                <SessionRow key={s.id} s={s} onSync={(f) => void sync(f)} onError={setWatchError} />
              ))}
            </ul>
          )}
        </div>
      </section>

      <section className="flex min-h-0 flex-1 flex-col">
        <h2 className="mb-2 text-xs font-medium tracking-wide text-fog-500">{t("jobs.title")}</h2>
        <div className="min-h-0 flex-1 overflow-auto rounded-lg border border-ink-800 bg-ink-850">
          {shown.length === 0 ? (
            <div className="flex h-full min-h-16 items-center justify-center text-sm text-fog-500">
              {t("jobs.empty")}
            </div>
          ) : (
            <ul>
              {shown.map((j) => (
                <JobRow key={j.group} job={j} online={online} onCancel={(job) => void cancel(job)} />
              ))}
            </ul>
          )}
        </div>
      </section>
    </div>
  );
}
