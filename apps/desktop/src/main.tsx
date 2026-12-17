import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import { App } from "./App";
import { api } from "./bridge";
import { languagePref } from "./i18n";
import { Dropzone } from "./views/Dropzone";
import "./styles.css";

// The floating drop target is the same bundle opened with ?view=dropzone.
const view = new URLSearchParams(window.location.search).get("view");

// A language picked in Settings: every window reloads to apply it, and the
// main window keeps the tray menu and notifications in step.
void listen("language-changed", () => window.location.reload());
if (view !== "dropzone") void api.setLanguage(languagePref()).catch(() => {});

createRoot(document.getElementById("root")!).render(
  <StrictMode>{view === "dropzone" ? <Dropzone /> : <App />}</StrictMode>,
);
