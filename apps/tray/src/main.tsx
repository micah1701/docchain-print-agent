import { getCurrentWindow } from "@tauri-apps/api/window";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { MainWindow } from "./MainWindow.tsx";
import { SettingsWindow } from "./SettingsWindow.tsx";
import "./styles.css";

// One bundle, two windows: the tray's main window, and the settings window
// that runs as administrator (src-tauri/src/lib.rs).
const root = document.getElementById("root");
if (!root) throw new Error("no #root");
createRoot(root).render(
  <StrictMode>{getCurrentWindow().label === "settings" ? <SettingsWindow /> : <MainWindow />}</StrictMode>,
);
