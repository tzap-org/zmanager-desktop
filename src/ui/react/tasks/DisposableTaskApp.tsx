import {
  Archive,
  CircleCheck,
  CircleX,
  FileArchive,
  LoaderCircle,
  Pause,
  Play,
  RotateCcw,
  X,
} from "lucide-react";
import { useMemo, useState } from "react";

import {
  deriveRetainedJobProgress,
  isPasswordErrorCode,
} from "../../../app/jobs";
import {
  isLiveDisposableTask,
  type DisposableTaskJobSnapshot,
  type DisposableTaskState,
} from "../../../app/workspaces/disposableTask";
import { needsSurvivingVolume, salvageSourceForRetry } from "../../../app/controllers/disposableTaskRecoveryController";
import { formatBytes } from "../../../app/formatting";
import { Button } from "../../components/ui/button";
import { Input } from "../../components/ui/input";
import { HelpTooltip } from "../../components/ui/tooltip";

export function DisposableTaskView({
  state,
  nowMs,
  onCancel,
  onClose,
  onContinueInBackground,
  onKeepOpen,
  onMinimize,
  onPause,
  onRetry,
  onChooseRecoveryInput,
  passwordPrompt,
  onResume,
  onRunOutputAction,
  onShowDetails,
  retrying = false,
  retryDisabled = false,
  surfaceError = "",
}: Readonly<{
  state: DisposableTaskState;
  nowMs: number;
  onCancel(): void;
  onClose(): void;
  onContinueInBackground(): void;
  onKeepOpen(): void;
  onMinimize(): void;
  onPause(): void;
  onRetry(): void;
  onChooseRecoveryInput?(): void;
  passwordPrompt?: RecoveryPasswordPromptProps;
  onResume(): void;
  onRunOutputAction(
    action: DisposableTaskJobSnapshot["availableActions"][number],
    path: string,
  ): void;
  onShowDetails?(): void;
  retrying?: boolean;
  retryDisabled?: boolean;
  surfaceError?: string;
}>) {
  const progress = useMemo(
    () => deriveRetainedJobProgress(state.job, nowMs),
    [nowMs, state.job],
  );
  const create = isCreateKind(state.job.kind);
  const repair = state.job.kind === "tzapRepair";
  const salvage = state.job.kind === "tzapSalvage";
  const title = repair ? "Repair archive" : salvage ? "Recover readable files" : state.job.kind === "testArchive"
    ? "Testing with ZManager"
    : create
      ? "Compressing with ZManager"
      : "Extracting with ZManager";
  const subtitle = taskKindLabel(state.job.kind);
  const failedEvent = state.job.latestFailure;
  const failureMessage =
    failedEvent?.message || "The archive job could not be completed.";
  const artifacts = new Map(
    state.job.outputArtifacts.map((artifact) => [artifact.artifactId, artifact]),
  );
  const outputActions = state.job.availableActions.flatMap((action) => {
    const artifact = artifacts.get(action.artifactId);
    return artifact?.path ? [{ ...action, path: artifact.path }] : [];
  });
  const canRetry = state.phase === "failed"
    && Boolean(state.job.retryDescriptor)
    && isPasswordErrorCode(failedEvent?.code);
  const terminalSummary = state.job.terminalSummary;
  const hasWarnings = (terminalSummary?.warnings.length ?? 0) > 0;
  const hasSkippedEntries = (terminalSummary?.skippedEntries ?? 0) > 0;
  const hasPartialResult = terminalSummary?.partial === true || hasSkippedEntries;
  const showWarningSummary = state.phase === "partial"
    || (state.phase === "succeeded" && hasWarnings);
  const showingPhaseByteProgress = progress.phase !== null
    && progress.phaseTotalBytes !== null;
  const showingPreparationProgress = progress.preparationEntriesTotal !== null
    && !showingPhaseByteProgress
    && (progress.activityStage !== null || progress.phase !== null);

  return (
    <main className="flex min-h-screen min-w-0 max-w-full h-screen max-h-screen flex-col overflow-hidden bg-slate-50 text-slate-950 dark:bg-slate-950 dark:text-slate-50">
      <header className="flex items-start justify-between border-b border-black/10 px-5 py-4 dark:border-white/10">
        <div className="flex min-w-0 items-center gap-3">
          <div className="rounded-xl bg-blue-600 p-2.5 text-white shadow-sm">
            {create ? (
              <Archive className="size-5" />
            ) : (
              <FileArchive className="size-5" />
            )}
          </div>
          <div className="min-w-0">
            <h1 className="text-base font-semibold">{title}</h1>
            <p className="truncate text-xs opacity-60">{subtitle}</p>
          </div>
        </div>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label="Close task"
          onClick={onClose}
        >
          <X className="size-4" />
        </Button>
      </header>

      <section
        data-task-content
        className="grid min-h-0 min-w-0 flex-1 content-start gap-4 overflow-x-hidden overflow-y-auto px-5 py-4"
      >
        {surfaceError ? (
          <p role="alert" className="rounded-lg border border-red-500/30 bg-red-500/10 px-3 py-2 text-sm text-red-800 dark:text-red-200">
            {surfaceError}
          </p>
        ) : null}
        <div className="min-w-0 max-w-full rounded-2xl border border-black/10 bg-white p-4 shadow-sm dark:border-white/10 dark:bg-white/[0.04]">
          <div className="mb-3 flex items-center justify-between gap-3">
            <TaskState state={state} />
            <span className="text-xs tabular-nums opacity-60">
              {formatClock(progress.elapsedMs)}
            </span>
          </div>
          {showWarningSummary ? (
            <div className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-sm text-amber-900 dark:text-amber-200">
              <strong>
                {hasPartialResult ? "Partial result" : "Completed with warnings"}
                {hasSkippedEntries
                  ? ` · ${terminalSummary?.skippedEntries} entries skipped`
                  : hasWarnings
                    ? ` · ${terminalSummary?.warnings.length} warnings`
                    : ""}
              </strong>
              <Button
                type="button"
                variant="ghost"
                size="unset"
                onClick={() => onShowDetails?.()}
              >
                Show details
              </Button>
            </div>
          ) : null}
          {progress.activityStage ? (
            <p className="mb-1 min-h-5 max-w-full truncate text-xs font-medium opacity-70">
              {taskActivityStageLabel(progress.activityStage)}
            </p>
          ) : null}
          {progress.currentFile ? (
            <HelpTooltip content={progress.currentFile}>
              <p className="mb-3 min-h-5 max-w-full truncate text-sm font-medium">
                {compactProgressPath(progress.currentFile)}
              </p>
            </HelpTooltip>
          ) : (
            <p className="mb-3 min-h-5 max-w-full truncate text-sm font-medium">
              {taskPhaseLabel(progress.phase) || statusText(state)}
            </p>
          )}
          <progress
            className="h-2 w-full overflow-hidden rounded-full"
            aria-label={progress.activityProgressPercent !== null
              ? "Source preparation progress"
              : progress.phase !== null
                ? `${taskPhaseLabel(progress.phase)} progress`
                : "Task progress"}
            value={progress.activityProgressPercent ?? progress.progressPercent ?? undefined}
            max="100"
          />
          <div className="mt-4 grid grid-cols-3 gap-2 text-center text-xs">
            <Metric
              label={showingPreparationProgress || showingPhaseByteProgress ? "Entries prepared" : "Files"}
              value={
                showingPreparationProgress || showingPhaseByteProgress
                  ? `${progress.preparationEntriesProcessed} / ${progress.preparationEntriesTotal ?? "?"}`
                  : progress.totalFiles === null
                    ? String(progress.processedFiles)
                    : `${progress.processedFiles} / ${progress.totalFiles}`
              }
            />
            <Metric
              label={showingPhaseByteProgress ? "Phase bytes" : showingPreparationProgress ? "Input catalogued" : "Processed"}
              value={
                showingPhaseByteProgress
                  ? `${formatBytes(progress.phaseProcessedBytes)} / ${formatBytes(progress.phaseTotalBytes)}`
                  : showingPreparationProgress
                    ? `${formatBytes(progress.preparationBytesCatalogued)} / ${formatBytes(progress.preparationBytesTotal)}`
                    : formatBytes(progress.processedBytes)
              }
            />
            <Metric
              label="Remaining"
              value={formatClock(progress.remainingMs)}
            />
          </div>
        </div>

        {(repair || salvage) && terminalSummary && state.phase !== "failed" && (
          <div role="status" className="grid gap-1 text-sm">
            <strong>{repair
              ? terminalSummary.writtenEntries === 0 ? "The archive is already healthy." : "Repaired archive verified."
              : `Recovered ${terminalSummary.writtenEntries} entries. Skipped ${terminalSummary.skippedEntries ?? 0}.`}</strong>
            {repair && state.job.outputArtifacts[0] && (
              <span className="break-all">{state.job.outputArtifacts[0].path}</span>
            )}
          </div>
        )}
        {state.phase === "failed" ? (
          <div
            className="grid gap-2 rounded-xl border border-red-500/25 bg-red-500/[0.07] p-3 text-sm text-red-800 dark:text-red-200"
            role="alert"
          >
            <strong className="block">Task failed</strong>
            <span>{failureMessage}</span>
            {(salvageSourceForRetry(state.job.retryDescriptor) || needsSurvivingVolume(state.job.retryDescriptor)) && !passwordPrompt && (
              <Button type="button" variant="dialog" className="justify-self-start" onClick={onChooseRecoveryInput} disabled={retrying || retryDisabled}>
                {needsSurvivingVolume(state.job.retryDescriptor)
                  ? "Choose a surviving volume…"
                  : state.job.retryDescriptor?.retryKind === "tzapSalvageDestination"
                    ? "Choose another destination…"
                    : "Recover readable files…"}
              </Button>
            )}
            <Button
              type="button"
              variant="ghost"
              size="unset"
              className="justify-self-start"
              onClick={() => onShowDetails?.()}
            >
              Show details
            </Button>
          </div>
        ) : null}
        {passwordPrompt && <RecoveryPasswordPrompt {...passwordPrompt} busy={retrying} />}
        {state.closePromptOpen ? (
          <div className="rounded-xl border border-amber-500/25 bg-amber-500/[0.08] p-4">
            <h2 className="text-sm font-semibold">
              This task is still running
            </h2>
            <p className="mt-1 text-xs opacity-70">
              Keep it running in the background or return to view progress.
            </p>
            <div className="mt-3 flex flex-wrap justify-end gap-2">
              <Button
                type="button"
                variant="dialog"
                size="unset"
                onClick={onContinueInBackground}
              >
                Run in background
              </Button>
              {state.job.canCancel && (
                <Button type="button" variant="dialog" size="unset" onClick={onCancel}>
                  Cancel task
                </Button>
              )}
              <Button
                type="button"
                variant="dialogPrimary"
                size="unset"
                onClick={onKeepOpen}
              >
                Keep open
              </Button>
            </div>
          </div>
        ) : null}
      </section>

      <footer className="flex items-center justify-between border-t border-black/10 px-5 py-3 dark:border-white/10">
        <div className="flex gap-2">
          <Button
            type="button"
            variant="dialog"
            size="unset"
            onClick={onMinimize}
          >
            Minimize
          </Button>
          {(repair ? outputActions.slice(0, 1) : outputActions).map((action) => (
            <Button
              key={action.actionId}
              type="button"
              variant="dialog"
              size="unset"
              onClick={() => onRunOutputAction(action, action.path)}
            >
              {action.kind === "open" ? "Open output" : "Show output"}
            </Button>
          ))}
        </div>
        <div className="flex gap-2">
          {state.phase === "running" && state.job.canPause ? (
            <Button
              type="button"
              variant="dialog"
              size="unset"
              onClick={onPause}
            >
              <Pause className="mr-1 size-3" />
              Pause
            </Button>
          ) : null}
          {state.phase === "paused" && state.job.canResume ? (
            <Button
              type="button"
              variant="dialog"
              size="unset"
              onClick={onResume}
            >
              <Play className="mr-1 size-3" />
              Resume
            </Button>
          ) : null}
          {isLiveDisposableTask(state) && state.job.canCancel ? (
            <Button
              type="button"
              variant="dialog"
              size="unset"
              onClick={onCancel}
            >
              Cancel
            </Button>
          ) : null}
          {state.phase === "failed" ? (
            <>
              {canRetry && !passwordPrompt ? (
                <Button
                  type="button"
                  variant="dialogPrimary"
                  size="unset"
                  disabled={retrying || retryDisabled}
                  onClick={onRetry}
                >
                  <RotateCcw className="mr-1 size-3" />
                  {retrying
                    ? "Retrying…"
                    : retryDisabled
                      ? "Replacement Job started"
                      : "Retry with password"}
                </Button>
              ) : null}
              <Button
                type="button"
                variant={canRetry ? "dialog" : "dialogPrimary"}
                size="unset"
                onClick={onClose}
              >
                Close
              </Button>
            </>
          ) : null}
          {state.phase === "partial" ? (
            <Button
              type="button"
              variant="dialogPrimary"
              size="unset"
              onClick={onClose}
            >
              Close
            </Button>
          ) : null}
        </div>
      </footer>
    </main>
  );
}

function TaskState({ state }: Readonly<{ state: DisposableTaskState }>) {
  if (state.phase === "partial") {
    const summary = state.job.terminalSummary;
    const hasPartialResult = summary?.partial === true || (summary?.skippedEntries ?? 0) > 0;
    return (
      <span className="inline-flex items-center gap-1.5 text-sm font-semibold text-amber-700 dark:text-amber-300">
        <CircleCheck className="size-4" />
        {hasPartialResult ? "Partial result" : "Completed with warnings"}
      </span>
    );
  }
  if (state.phase === "succeeded")
    return (
      <span className="inline-flex items-center gap-1.5 text-sm font-semibold text-emerald-700 dark:text-emerald-300">
        <CircleCheck className="size-4" />
        Completed
      </span>
    );
  if (state.phase === "failed")
    return (
      <span className="inline-flex items-center gap-1.5 text-sm font-semibold text-red-700 dark:text-red-300">
        <CircleX className="size-4" />
        Failed
      </span>
    );
  if (state.phase === "cancelled")
    return (
      <span className="inline-flex items-center gap-1.5 text-sm font-semibold">
        <CircleX className="size-4" />
        Cancelled
      </span>
    );
  return (
    <span className="inline-flex items-center gap-1.5 text-sm font-semibold text-blue-700 dark:text-blue-300">
      <LoaderCircle className="size-4 animate-spin" />
      {statusText(state)}
    </span>
  );
}

type RecoveryPasswordPromptProps = Readonly<{
  submitLabel: string;
  onSubmit(password: string): void;
  onCancel(): void;
}>;

function RecoveryPasswordPrompt({ submitLabel, onSubmit, onCancel, busy }: RecoveryPasswordPromptProps & { busy: boolean }) {
  const [password, setPassword] = useState("");

  return (
    <form className="grid gap-2 rounded-xl border border-black/10 p-3 dark:border-white/10" onSubmit={(event) => {
      event.preventDefault();
      if (busy || !password) return;
      onSubmit(password);
      setPassword("");
    }}>
      <label className="grid gap-1 text-sm font-medium">
        Archive password
        <Input type="password" autoComplete="off" autoFocus value={password} disabled={busy} onChange={(event) => setPassword(event.currentTarget.value)} />
      </label>
      <div className="flex justify-end gap-2">
        <Button type="button" variant="dialog" disabled={busy} onClick={onCancel}>Cancel</Button>
        <Button type="submit" variant="dialogPrimary" disabled={busy || !password}>{submitLabel}</Button>
      </div>
    </form>
  );
}

function Metric({ label, value }: Readonly<{ label: string; value: string }>) {
  return (
    <div className="rounded-lg bg-black/[0.035] px-2 py-2 dark:bg-white/[0.05]">
      <strong className="block truncate text-sm tabular-nums">{value}</strong>
      <span className="opacity-55">{label}</span>
    </div>
  );
}

function statusText(state: DisposableTaskState): string {
  switch (state.phase) {
    case "starting":
      return "Starting…";
    case "running":
      return "Working…";
    case "paused":
      return "Paused";
    case "cancelling":
      return "Cancelling…";
    case "succeeded":
      return "Completed";
    case "partial":
      return "Partial result";
    case "failed":
      return "Failed";
    case "cancelled":
      return "Cancelled";
    case "closing":
      return "Closing…";
  }
}

function isCreateKind(kind: DisposableTaskJobSnapshot["kind"]): boolean {
  return kind.endsWith("Create");
}

function taskKindLabel(kind: DisposableTaskJobSnapshot["kind"]): string {
  return kind
    .replace(/([a-z])([A-Z])/g, "$1 $2")
    .replace(/^./, (value) => value.toUpperCase());
}

function taskPhaseLabel(
  phase: ReturnType<typeof deriveRetainedJobProgress>["phase"],
): string {
  switch (phase) {
    case "planningPayload":
      return "Planning archive…";
    case "planningMetadata":
      return "Planning archive metadata…";
    case "emittingPayload":
      return "Writing archive payload…";
    case "emittingMetadata":
      return "Writing recovery metadata…";
    case "committingOutput":
      return "Finalizing archive…";
    case null:
    case undefined:
      return "";
  }
}

function taskActivityStageLabel(stage: string): string {
  switch (stage) {
    case "sourceCollection": return "Collecting source files…";
    case "keyMaterial": return "Preparing encryption…";
    case "recipientRecords": return "Preparing recipients…";
    case "archiveSinkInitialization": return "Opening archive output…";
    case "entryProgressInitialization": return "Preparing file progress…";
    case "tzapWriter":
    case "writerStreamEntered":
    case "writerIdentityPrepared":
    case "writerOptionsValidated":
      return "Preparing TZAP archive…";
    default:
      return `${stage.replace(/([a-z])([A-Z])/g, "$1 $2")}…`;
  }
}

function formatClock(milliseconds: number | null): string {
  if (milliseconds === null || !Number.isFinite(milliseconds)) return "--:--";
  const seconds = Math.max(0, Math.floor(milliseconds / 1000));
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const remainder = seconds % 60;
  return hours > 0
    ? `${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}:${String(remainder).padStart(2, "0")}`
    : `${String(minutes).padStart(2, "0")}:${String(remainder).padStart(2, "0")}`;
}

function compactProgressPath(path: string | null, maxCharacters = 64): string {
  if (!path || path.length <= maxCharacters) return path ?? "";

  const parts = path.split(/[\\/]+/).filter(Boolean);
  const tail = parts.slice(-2).join("/");
  if (tail.length <= maxCharacters - 2) return `…/${tail}`;

  const fileName = parts.at(-1) ?? path;
  if (fileName.length <= maxCharacters - 2) return `…/${fileName}`;
  return `…${fileName.slice(-(maxCharacters - 1))}`;
}
