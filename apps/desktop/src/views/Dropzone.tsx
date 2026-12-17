// Floating always-on-top drop target (tray menu › Floating Drop Target).

import { getCurrentWindow } from "@tauri-apps/api/window";
import { useStatus } from "../bridge";
import { t } from "../i18n";
import { jobState, useFolderDrop, useJobs } from "../jobs";
import { useWatchSessions } from "../watch";

export function Dropzone() {
  const [status] = useStatus();
  const online = status?.link.online ?? false;
  const { jobs, syncDropped } = useJobs();
  const over = useFolderDrop((paths) => void syncDropped(paths));
  const watching = useWatchSessions().filter((s) => s.enabled);
  const latest = jobs[0];
  const busy = latest && ["sending", "importing", "waiting"].includes(jobState(latest, online));

  return (
    <div
      data-tauri-drag-region
      onMouseDown={(e) => {
        if (e.buttons === 1) void getCurrentWindow().startDragging();
      }}
      className={`flex h-full flex-col items-center justify-center gap-2 border transition-colors ${
        over ? "border-amber-soft bg-ink-800" : "border-ink-700 bg-ink-900"
      }`}
    >
      <div
        className={`h-12 w-12 rounded-full border-2 ${over ? "border-amber-soft" : busy ? "animate-pulse border-fog-300" : "border-ink-600"}`}
      />
      <div className="text-xs text-fog-300">{over ? t("drop.active") : t("drop.compact")}</div>
      <div className="flex items-center gap-1.5 text-[10px] text-fog-500">
        <span className={`h-1.5 w-1.5 rounded-full ${online ? "bg-ok" : "bg-bad"}`} />
        {online ? "LrC" : t("link.offline")}
      </div>
      {watching.length > 0 && (
        <div
          className="max-w-full truncate px-2 text-[10px] text-fog-500"
          title={watching.map((s) => s.folder).join("\n")}
        >
          {t("watch.compact", { n: watching.length })}
        </div>
      )}
    </div>
  );
}
