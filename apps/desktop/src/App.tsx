import { useState } from "react";
import { useStatus } from "./bridge";
import { t, type I18nKey } from "./i18n";
import { Cull } from "./views/Cull";
import { Export } from "./views/Export";
import { Sessions } from "./views/Sessions";
import { Settings } from "./views/Settings";

type Tab = "sessions" | "cull" | "export" | "settings";

const TABS: { id: Tab; label: I18nKey; milestone?: string }[] = [
  { id: "sessions", label: "nav.sessions" },
  { id: "cull", label: "nav.cull" },
  { id: "export", label: "nav.export" },
  { id: "settings", label: "nav.settings" },
];

export function App() {
  // Kept for the session so a language switch (which reloads) stays on the same tab.
  const [tab, setTabState] = useState<Tab>(() => {
    const saved = sessionStorage.getItem("lr.tab");
    return saved === "cull" || saved === "export" || saved === "settings"
      ? saved
      : "sessions";
  });
  const setTab = (next: Tab) => {
    sessionStorage.setItem("lr.tab", next);
    setTabState(next);
  };
  const [status, refresh] = useStatus();
  const online = status?.link.online ?? false;

  return (
    <div className="flex h-full">
      <nav className="flex w-56 shrink-0 flex-col border-r border-ink-800 bg-ink-950 px-3 py-5">
        <div className="px-3 pb-6 text-sm font-semibold tracking-wide text-fog-100">
          LighterRoom
        </div>
        {TABS.map((tb) => {
          const disabled = !!tb.milestone;
          const active = tab === tb.id;
          return (
            <button
              key={tb.id}
              disabled={disabled}
              onClick={() => setTab(tb.id)}
              className={`mb-1 flex items-center justify-between rounded-md px-3 py-2 text-left text-sm transition-colors ${
                active
                  ? "bg-ink-800 text-fog-100"
                  : disabled
                    ? "cursor-default text-fog-500/60"
                    : "text-fog-300 hover:bg-ink-850"
              }`}
            >
              {t(tb.label)}
              {tb.milestone && (
                <span className="text-[10px] text-fog-500/70">
                  {t("nav.soon")}
                </span>
              )}
            </button>
          );
        })}
        <div className="mt-auto flex items-center gap-2 px-3 text-xs text-fog-500">
          <span
            className={`h-2 w-2 rounded-full ${online ? "bg-ok" : "bg-bad"}`}
          />
          <span className="leading-tight">
            {online ? t("link.online") : t("link.offline")}
          </span>
        </div>
      </nav>
      <main className="min-w-0 flex-1">
        {tab === "sessions" && <Sessions online={online} />}
        {/* Cull stays mounted so its folder, position and decoded images survive tab switches. */}
        <div className={tab === "cull" ? "h-full" : "hidden"}>
          <Cull active={tab === "cull"} status={status} />
        </div>
        {tab === "export" && <Export />}
        {tab === "settings" && <Settings status={status} refresh={refresh} />}
      </main>
    </div>
  );
}
