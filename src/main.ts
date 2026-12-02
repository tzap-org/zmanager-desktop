import { StrictMode, createElement } from "react";
import { createRoot } from "react-dom/client";

import "./styles.tailwind.css";

performance.mark("zmanager-frontend-entrypoint-start");

const app = document.querySelector<HTMLElement>("#app");

if (!app) {
  throw new Error("missing app root");
}

const surface = new URLSearchParams(globalThis.location?.search ?? "").get("surface");
const disposableTaskSurface = surface === "disposable-task";
const disposableTaskDetailsSurface = surface === "disposable-task-details";

if (disposableTaskSurface || disposableTaskDetailsSurface) {
  document.querySelector<HTMLElement>("#quick-action-loading")?.classList.remove("hidden");
} else {
  document.querySelector<HTMLElement>("#quick-action-loading")?.remove();
}

if (import.meta.env.MODE === "gui") {
  await import("@wdio/tauri-plugin");
}

const RootSurface = disposableTaskSurface
  ? (await import("./runtime/DisposableTaskRuntimeApp")).DisposableTaskRuntimeApp
  : disposableTaskDetailsSurface
    ? (await import("./runtime/DisposableTaskDetailsRuntimeApp")).DisposableTaskDetailsRuntimeApp
    : (await import("./ui/react/AppShell")).AppShell;

if (disposableTaskSurface || disposableTaskDetailsSurface) {
  document.querySelector<HTMLElement>("#quick-action-loading")?.classList.add("hidden");
}

createRoot(app).render(createElement(
  StrictMode,
  null,
  createElement(RootSurface),
));
