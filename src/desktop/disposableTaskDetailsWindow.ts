import { WebviewWindow } from "@tauri-apps/api/webviewWindow";

import { diagnosticErrorFields, persistDiagnosticEvent } from "./diagnostics";

export async function openDisposableTaskDetailsWindow(jobId: string): Promise<void> {
  const label = disposableTaskDetailsWindowLabel(jobId);
  let stage = "lookupExisting";
  void persistDiagnosticEvent({
    scope: "disposableTaskDetails",
    name: "openRequested",
    fields: { jobId },
  }).catch(() => {});

  try {
    const existing = await WebviewWindow.getByLabel(label);
    if (existing) {
      await existing.show();
      await existing.setFocus();
      void persistDiagnosticEvent({
        scope: "disposableTaskDetails",
        name: "existingWindowFocused",
        fields: { jobId },
      }).catch(() => {});
      return;
    }

    stage = "createWindow";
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
      void window.once("tauri://created", () => {
        stage = "windowCreated";
        void persistDiagnosticEvent({
          scope: "disposableTaskDetails",
          name: "windowCreated",
          fields: { jobId },
        }).catch(() => {});
        resolve();
      });
      void window.once("tauri://error", (event) => reject(event.payload));
    });
  } catch (error) {
    void persistDiagnosticEvent({
      scope: "disposableTaskDetails",
      name: "openFailed",
      fields: { ...diagnosticErrorFields(error), failureCategory: classifyFailure(error), jobId, stage },
    }).catch(() => {});
    throw error;
  }
}

export function disposableTaskDetailsWindowLabel(jobId: string): string {
  const safeId = jobId.replace(/[^a-zA-Z0-9-]/g, "-");
  return `details-${safeId}`;
}

function classifyFailure(error: unknown): string {
  const message = diagnosticErrorFields(error).errorMessage;
  return /permission|not allowed|denied|not permitted/i.test(message)
    ? "permissionDenied"
    : "windowOperationFailed";
}
