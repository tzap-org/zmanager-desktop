import { WebviewWindow } from "@tauri-apps/api/webviewWindow";

export async function openDisposableTaskDetailsWindow(jobId: string): Promise<void> {
  const label = disposableTaskDetailsWindowLabel(jobId);
  const existing = await WebviewWindow.getByLabel(label);
  if (existing) {
    await existing.show();
    await existing.setFocus();
    return;
  }

  const query = new URLSearchParams({
    surface: "disposable-task-details",
    jobId,
  });
  const window = new WebviewWindow(label, {
    url: `index.html?${query.toString()}`,
    title: "Task details",
    width: 840,
    height: 620,
    minWidth: 560,
    minHeight: 360,
    center: true,
    resizable: true,
    visible: true,
  });

  await new Promise<void>((resolve, reject) => {
    void window.once("tauri://created", () => resolve());
    void window.once("tauri://error", (event) => reject(event.payload));
  });
}

export function disposableTaskDetailsWindowLabel(jobId: string): string {
  const safeId = jobId.replace(/[^a-zA-Z0-9-]/g, "-");
  return `task-details-${safeId}`;
}
