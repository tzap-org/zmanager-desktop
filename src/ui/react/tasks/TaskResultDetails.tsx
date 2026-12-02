import type { DisposableTaskJobSnapshot } from "../../../app/workspaces/disposableTask";
import { ErrorDetailsPanel } from "../../components/ui/error-details-panel";

export function TaskResultDetails({
  snapshot,
}: Readonly<{ snapshot: DisposableTaskJobSnapshot }>) {
  const summary = snapshot.terminalSummary;
  const warnings = summary?.warnings ?? [];
  const failure = snapshot.latestFailure;
  const lastActiveEntry = snapshot.progressFacts.currentPath;
  const statusLabel = snapshot.status === "failed"
    ? "Failed"
    : summary?.partial || (summary?.skippedEntries ?? 0) > 0
      ? "Partial result"
      : warnings.length > 0
        ? "Completed with warnings"
        : snapshot.status === "cancelled"
          ? "Cancelled"
          : snapshot.status === "completed"
            ? "Completed"
            : "In progress";

  return (
    <div className="grid gap-5">
      <div className="rounded-xl border border-black/10 bg-white p-4 dark:border-white/10 dark:bg-white/[0.04]">
        <h2 className="mb-3 text-sm font-semibold">{statusLabel}</h2>
        <div className="grid grid-cols-3 gap-3 text-center text-xs">
          <Metric label="Entries extracted" value={String(summary?.writtenEntries ?? snapshot.progressFacts.processedEntries)} />
          <Metric label="Entries skipped" value={String(summary?.skippedEntries ?? 0)} />
          <Metric label="Warnings" value={String(warnings.length)} />
        </div>
      </div>

      {snapshot.status === "failed" ? (
        <section className="grid gap-3 rounded-xl border border-red-500/25 bg-red-500/[0.07] p-4 text-sm text-red-800 dark:text-red-200">
          <h2 className="font-semibold">Failure details</h2>
          <p>{failure?.message ?? "The archive job could not be completed."}</p>
          {failure?.path ? (
            <p className="break-words"><strong>Failed entry:</strong> {failure.path}</p>
          ) : lastActiveEntry ? (
            <p className="break-words"><strong>Last active entry:</strong> {lastActiveEntry}</p>
          ) : null}
          {failure?.hint ? <ErrorDetailsPanel>{failure.hint}</ErrorDetailsPanel> : null}
        </section>
      ) : null}

      {warnings.length > 0 ? (
        <section className="grid gap-3 rounded-xl border border-amber-500/30 bg-amber-500/10 p-4 text-sm">
          <div>
            <h2 className="font-semibold">Skipped entries and warnings</h2>
            <p className="mt-1 text-xs opacity-75">
              {summary?.skippedEntries ?? 0} entries skipped · {warnings.length} warnings
            </p>
          </div>
          <ol className="grid list-decimal gap-2 pl-5">
            {warnings.map((warning, index) => (
              <li key={`${index}-${warning}`} className="break-words">{warning}</li>
            ))}
          </ol>
        </section>
      ) : summary?.partial ? (
        <section className="rounded-xl border border-amber-500/30 bg-amber-500/10 p-4 text-sm">
          Some entries were skipped, but the archive did not provide entry details.
        </section>
      ) : null}
    </div>
  );
}

function Metric({ label, value }: Readonly<{ label: string; value: string }>) {
  return (
    <div className="min-w-0 rounded-lg bg-black/[0.035] px-3 py-3 dark:bg-white/[0.05]">
      <strong className="block truncate text-sm tabular-nums">{value}</strong>
      <span className="opacity-55">{label}</span>
    </div>
  );
}
