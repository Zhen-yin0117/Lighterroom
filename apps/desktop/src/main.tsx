import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { Dropzone } from "./views/Dropzone";
import "./styles.css";

// The floating drop target is the same bundle opened with ?view=dropzone.
const view = new URLSearchParams(window.location.search).get("view");

createRoot(document.getElementById("root")!).render(
  <StrictMode>{view === "dropzone" ? <Dropzone /> : <App />}</StrictMode>,
);
