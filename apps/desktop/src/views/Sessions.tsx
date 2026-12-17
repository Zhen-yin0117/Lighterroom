import { t } from "../i18n";
import { jobState, totals, useFolderDrop, useJobs, type Job } from "../jobs";

function folderName(path: string) {
  const parts = path.split(/[/\\]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

function JobRow({ job }: { job: Job }) {
  const state = jobState(job);
  const sum = totals(job);
  const dot = state === "done" ? (sum.failed > 0 ? "bg-warn" : "bg-ok") : state === "failed" ? "bg-bad" : "bg-fog-500 animate-pulse";
  let detail: string;
  if (state === "sending") detail = t("jobs.sending");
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
        </div>
        <div className="truncate text-xs text-fog-500" title={job.folder}>
          {detail}
        </div>
      </div>
      <span className="shrink-0 text-xs tabular-nums text-fog-500">
        {new Date(job.startedAt).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}
      </span>
    </li>
  );
}

export function Sessions({ online }: { online: boolean }) {
  const { jobs, sync, lastError } = useJobs();
  const over = useFolderDrop((paths) => paths.forEach((p) => void sync(p)));

  return (
    <div className="flex h-full flex-col gap-5 p-8">
      <header>
        <h1 className="text-lg font-medium text-fog-100">{t("sessions.title")}</h1>
        <p className="mt-1 text-sm text-fog-500">{t("sessions.subtitle")}</p>
      </header>

      <div
        className={`flex h-52 flex-col items-center justify-center gap-2 rounded-lg border border-dashed transition-colors ${
          over ? "border-amber-soft bg-ink-800" : "border-ink-600 bg-ink-850"
        }`}
      >
        <svg width="34" height="34" viewBox="0 0 24 24" fill="none" className={over ? "text-amber-soft" : "text-fog-500"}>
          <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z" stroke="currentColor" strokeWidth="1.4" />
          <path d="M12 10v6m0 0-2.5-2.5M12 16l2.5-2.5" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
        </svg>
        <div className="text-sm text-fog-100">{over ? t("drop.active") : t("drop.hint")}</div>
        <div className="text-xs text-fog-500">{t("drop.sub")}</div>
        {!online && <div className="mt-2 max-w-md text-center text-xs text-amber-dim">{t("drop.offlineNote")}</div>}
      </div>

      {lastError && (
        <div className="rounded-md border border-bad/40 bg-ink-850 px-4 py-2 text-sm text-bad">
          {t(`err.${lastError.code}` as const)}
        </div>
      )}

      <section className="min-h-0 flex-1 overflow-auto rounded-lg border border-ink-800 bg-ink-850">
        {jobs.length === 0 ? (
          <div className="flex h-full items-center justify-center text-sm text-fog-500">{t("jobs.empty")}</div>
        ) : (
          <ul>
            {jobs.map((j) => (
              <JobRow key={j.group} job={j} />
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
