import { useEffect, useState } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";

import { getJobSnapshot } from "../api/commands";
import type { DesktopJobSnapshotDto } from "../api/types";
import { diagnosticErrorFields, persistDiagnosticEvent } from "../desktop/diagnostics";
import { TaskResultDetails } from "../ui/react/tasks/TaskResultDetails";

export function DisposableTaskDetailsRuntimeApp() {
  const jobId = new URLSearchParams(globalThis.location?.search ?? "").get("jobId")?.trim() ?? "";
  const [snapshot, setSnapshot] = useState<DesktopJobSnapshotDto | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!jobId) {
      setError("Task details are unavailable because the job ID is missing.");
      void persistDiagnosticEvent({
        scope: "disposableTaskDetails",
        name: "snapshotLoadFailed",
        fields: { failureCategory: "missingJobId" },
      }).catch(() => {});
      return;
    }
    let disposed = false;
    void persistDiagnosticEvent({
      scope: "disposableTaskDetails",
      name: "snapshotLoadStarted",
      fields: { jobId },
    }).catch(() => {});
    void getJobSnapshot({ jobId }).then((job) => {
      if (disposed) return;
      setSnapshot(job);
      void persistDiagnosticEvent({
        scope: "disposableTaskDetails",
        name: "snapshotLoaded",
        fields: { jobId, status: job.status },
      }).catch(() => {});
    }).catch((error: unknown) => {
      if (!disposed) setError("Unable to load task details.");
      const errorFields = diagnosticErrorFields(error);
      void persistDiagnosticEvent({
        scope: "disposableTaskDetails",
        name: "snapshotLoadFailed",
        fields: {
          ...errorFields,
          failureCategory: /permission|not allowed|denied|not permitted/i.test(errorFields.errorMessage)
            ? "permissionDenied"
            : "snapshotUnavailable",
          jobId,
        },
      }).catch(() => {});
    });
    return () => {
      disposed = true;
    };
  }, [jobId]);

  return (
    <main className="flex h-screen max-h-screen min-w-0 flex-col overflow-hidden bg-slate-50 text-slate-950 dark:bg-slate-950 dark:text-slate-50">
      <header className="flex items-center justify-between border-b border-black/10 px-5 py-4 dark:border-white/10">
        <div>
          <h1 className="text-base font-semibold">Task details</h1>
          <p className="text-xs opacity-60">Entry results and warnings</p>
        </div>
        <button
          type="button"
          className="rounded-lg px-3 py-2 text-sm font-medium hover:bg-black/5 dark:hover:bg-white/10"
          onClick={() => { void getCurrentWebviewWindow().close(); }}
        >
          Close
        </button>
      </header>
      <section className="min-h-0 flex-1 overflow-y-auto p-5">
        {error ? <p role="alert" className="text-sm text-red-700 dark:text-red-300">{error}</p> : null}
        {snapshot ? <TaskResultDetails snapshot={snapshot} /> : !error ? (
          <p className="text-sm opacity-70">Loading task details…</p>
        ) : null}
      </section>
    </main>
  );
}
