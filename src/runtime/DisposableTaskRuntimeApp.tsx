import { useEffect, useMemo, useReducer, useState } from "react";

import {
  asCommandError,
  cancelJob,
  pauseJob,
  resumeJob,
  runAcceptNativeFileDrag,
  runStartExtract,
  runStartNativeFileDrag,
  runTestArchive,
  startTzapRecovery,
} from "../api/commands";
import type { JobEventDto, JobKind, JobStatus, NativeFileDragRequest, StartJobResponseDto } from "../api/types";
import {
  createDisposableTaskRecoveryController, needsSurvivingVolume, salvageSourceForRetry, type DisposableTaskRecoveryResult,
} from "../app/controllers/disposableTaskRecoveryController";
import {
  createDisposableTask,
  isLiveDisposableTask,
  reduceDisposableTask,
} from "../app/workspaces/disposableTask";
import type { DisposableTaskState } from "../app/workspaces/disposableTask";
import { unknownErrorMessage } from "../app/dialogs";
import {
  announceDisposableTaskReady,
  closeDisposableTaskWindow,
  listenDisposableTaskCloseRequested,
  minimizeDisposableTaskWindow,
  requestDisposableTaskJobHandoff,
  requestDisposableTaskOutputAction,
} from "../desktop/disposableTaskWindow";
import { openDisposableTaskDetailsWindow } from "../desktop/disposableTaskDetailsWindow";
import { openNativeDialog } from "../desktop/runtime";
import { createTauriJobFeed } from "../desktop/jobFeed";
import { persistDiagnosticEvent } from "../desktop/diagnostics";
import { DisposableTaskView } from "../ui/react/tasks/DisposableTaskApp";
import { isLocalDevHost } from "./runtimeDevTools";

const AUTO_CLOSE_SUCCESS_MS = 850;

type DisposableTaskBootstrap = StartJobResponseDto & {
  initialFailure: JobEventDto | null;
};

export function DisposableTaskRuntimeApp() {
  const bootstrap = disposableTaskBootstrap(globalThis.location?.search ?? "");
  if (!bootstrap) {
    return <main className="grid min-h-screen place-items-center p-6"><p role="alert">This task could not be opened.</p></main>;
  }
  return <DisposableTaskRuntime bootstrap={bootstrap} />;
}

function DisposableTaskRuntime({ bootstrap }: Readonly<{ bootstrap: DisposableTaskBootstrap }>) {
  const [state, dispatch] = useReducer(
    reduceDisposableTask,
    bootstrap,
    createInitialDisposableTaskState,
  );
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [retrying, setRetrying] = useState(false);
  const [passwordAction, setPasswordAction] = useState<
    { kind: "retry" } | { kind: "salvage"; destination: string; survivingVolume?: string } | null
  >(null);
  const [replacementAccepted, setReplacementAccepted] = useState(false);
  const [surfaceError, setSurfaceError] = useState("");
  const recovery = useMemo(() => createDisposableTaskRecoveryController({
    startExtract: runStartExtract,
    startTest: runTestArchive,
    startTzapRecovery,
    startNativeDrag: async (request: NativeFileDragRequest) => {
      const accepted = await runAcceptNativeFileDrag(request);
      await requestDisposableTaskJobHandoff(accepted.acceptedJob.job);
      await runStartNativeFileDrag({ operationId: accepted.operationId, request });
      return accepted.acceptedJob.job;
    },
    handoffAcceptedJob: requestDisposableTaskJobHandoff,
    toCommandError: asCommandError,
    reportFailure: setSurfaceError,
  }), []);

  useEffect(() => {
    performance.mark("zmanager-task-content-mounted");
    const paint = () => {
      void persistDiagnosticEvent({
        scope: "disposableTaskSurface",
        name: "firstContentPainted",
        fields: { jobKind: bootstrap.kind, initialStatus: bootstrap.status },
      }).catch(() => {});
    };
    if (typeof requestAnimationFrame === "function") {
      const frame = requestAnimationFrame(paint);
      return () => cancelAnimationFrame(frame);
    }
    const timeout = globalThis.setTimeout(paint, 0);
    return () => globalThis.clearTimeout(timeout);
  }, [bootstrap.kind, bootstrap.status]);

  useEffect(() => {
    void persistDiagnosticEvent({
      scope: "disposableTaskSurface",
      name: "mounted",
      fields: { jobKind: bootstrap.kind, initialStatus: bootstrap.status },
    }).catch(() => {});
  }, [bootstrap.kind, bootstrap.status]);

  useEffect(() => {
    let disposed = false;
    let unsubscribeUpdates: (() => Promise<void>) | null = null;
    let unlistenClose: (() => void) | null = null;
    void createTauriJobFeed().subscribeJob(state.job.jobId, (snapshot) => {
        if (!disposed) dispatch({ type: "jobUpdated", snapshot });
      }).then((subscription) => {
        unsubscribeUpdates = subscription.unsubscribe;
      }).catch((error) => {
        if (!disposed) {
          setSurfaceError(asCommandError(error)?.message ?? "Unable to receive task updates.");
        }
      });
    void listenDisposableTaskCloseRequested(() => dispatch({ type: "closeRequested" }))
      .then((unlisten) => {
        unlistenClose = unlisten;
      })
      .catch(() => {
        if (!disposed) setSurfaceError("Unable to register task window controls.");
      });
    void announceDisposableTaskReady().catch(() => {
      if (!disposed) setSurfaceError("Unable to connect this task window to the manager.");
    });
    return () => {
      disposed = true;
      void unsubscribeUpdates?.();
      unlistenClose?.();
    };
  }, [state.job.jobId]);

  useEffect(() => {
    if (!isLiveDisposableTask(state)) return;
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [state.phase]);

  useEffect(() => {
    void persistDiagnosticEvent({
      scope: "disposableTaskSurface",
      name: "phaseChanged",
      fields: { jobKind: state.job.kind, phase: state.phase, jobStatus: state.job.status },
    }).catch(() => {});
  }, [state.job.kind, state.job.status, state.phase]);

  useEffect(() => {
    const summary = state.job.terminalSummary;
    const recoveryJob = state.job.kind === "tzapRepair" || state.job.kind === "tzapSalvage";
    const cleanSuccess = !recoveryJob && state.phase === "succeeded"
      && summary !== null
      && summary !== undefined
      && !summary.partial
      && summary.warnings.length === 0;
    if (!cleanSuccess && state.phase !== "cancelled") return;
    const timer = window.setTimeout(() => dispatch({ type: "autoCloseElapsed" }), AUTO_CLOSE_SUCCESS_MS);
    return () => window.clearTimeout(timer);
  }, [state.phase, state.job.kind, state.job.terminalSummary]);

  useEffect(() => {
    if (state.phase === "closing") {
      void persistDiagnosticEvent({
        scope: "disposableTaskSurface",
        name: "closeRequested",
        fields: { jobKind: state.job.kind, jobStatus: state.job.status },
      }).catch(() => {}).finally(() => closeDisposableTaskWindow());
    }
  }, [state.phase]);

  const cancel = async () => {
    dispatch({ type: "cancelRequested" });
    try {
      await cancelJob({ jobId: state.job.jobId });
    } catch (error) {
      const commandError = asCommandError(error);
      void persistDiagnosticEvent({
        scope: "jobControl",
        name: "cancelFailed",
        fields: {
          jobId: state.job.jobId,
          errorCode: commandError?.code ?? "invokeFailed",
          errorMessage: commandError?.message ?? unknownErrorMessage(error, "cancel_job failed"),
        },
      }).catch(() => {});
      setSurfaceError(commandError?.message ?? unknownErrorMessage(error, "Unable to cancel the task."));
      dispatch({ type: "controlRejected" });
    }
  };

  const finishRecoveryRetry = (result: DisposableTaskRecoveryResult) => {
    if (result === "started") {
      setPasswordAction(null);
      dispatch({ type: "continueInBackground" });
    } else if (result === "acceptedWithoutPresentation") {
      setPasswordAction(null);
      setReplacementAccepted(true);
    }
  };

  const submitPassword = async (password: string) => {
    if (!passwordAction || retrying || replacementAccepted || !password) return;
    setRetrying(true);
    setSurfaceError("");
    try {
      const result = passwordAction.kind === "retry"
        ? await recovery.retryWithPassword(state.job, password)
        : await recovery.salvageWithPassword(state.job, passwordAction.destination, password, passwordAction.survivingVolume);
      finishRecoveryRetry(result);
    } finally {
      setRetrying(false);
    }
  };

  const chooseRecoveryInput = async () => {
    const descriptor = state.job.retryDescriptor;
    if ((!salvageSourceForRetry(descriptor) && !needsSurvivingVolume(descriptor)) || retrying || replacementAccepted || passwordAction) return;
    setRetrying(true);
    setSurfaceError("");
    try {
      if (needsSurvivingVolume(descriptor)) {
        const survivingVolume = await openNativeDialog(
          { title: "Choose a surviving TZAP volume", filters: [{ name: "TZAP", extensions: ["tzap"] }] },
          setSurfaceError,
          { failed: "Could not choose a surviving volume.", unavailableInBrowser: "Archive selection requires the desktop app." },
        );
        if (typeof survivingVolume === "string") {
          if (descriptor.retryKind === "tzapRepairVolume") {
            finishRecoveryRetry(await recovery.repairFromVolume(state.job, survivingVolume));
          } else {
            setPasswordAction({ kind: "salvage", destination: descriptor.destinationPath, survivingVolume });
          }
        }
        return;
      }
      const destination = await openNativeDialog(
        { title: "Destination for recovered files", directory: true, canCreateDirectories: true },
        setSurfaceError,
        { failed: "Could not choose a recovery folder.", unavailableInBrowser: "Folder selection requires the desktop app." },
      );
      if (typeof destination === "string") setPasswordAction({ kind: "salvage", destination });
    } finally {
      setRetrying(false);
    }
  };

  return <DisposableTaskView
    state={state}
    nowMs={nowMs}
    onCancel={() => { void cancel(); }}
    onClose={() => dispatch({ type: "closeRequested" })}
    onContinueInBackground={() => dispatch({ type: "continueInBackground" })}
    onKeepOpen={() => dispatch({ type: "keepOpen" })}
    onMinimize={() => { void minimizeDisposableTaskWindow(); }}
    onPause={() => { void pauseJob({ jobId: state.job.jobId }).catch(() => dispatch({ type: "controlRejected" })); }}
    onRetry={() => setPasswordAction({ kind: "retry" })}
    onChooseRecoveryInput={() => { void chooseRecoveryInput(); }}
    passwordPrompt={passwordAction ? {
      submitLabel: passwordAction.kind === "salvage" ? "Recover files" : "Retry",
      onSubmit: (password) => { void submitPassword(password); },
      onCancel: () => setPasswordAction(null),
    } : undefined}
    onResume={() => { void resumeJob({ jobId: state.job.jobId }).catch(() => dispatch({ type: "controlRejected" })); }}
    onRunOutputAction={(action, path) => {
      void requestDisposableTaskOutputAction({
        action: action.kind,
        jobId: state.job.jobId,
        actionId: action.actionId,
        artifactId: action.artifactId,
        path,
      }).catch(() => {
        setSurfaceError("Unable to open the task output.");
      });
    }}
    onShowDetails={() => {
      void openDisposableTaskDetailsWindow(state.job.jobId).catch(() => {
        setSurfaceError("Unable to open task details.");
      });
    }}
    retrying={retrying}
    retryDisabled={replacementAccepted}
    surfaceError={surfaceError}
  />;
}

function disposableTaskBootstrap(search: string): DisposableTaskBootstrap | null {
  const params = new URLSearchParams(search);
  const jobId = params.get("jobId")?.trim() ?? "";
  const kind = params.get("kind") as JobKind | null;
  const status = params.get("status") as JobStatus | null;
  const createdAt = params.get("createdAt")?.trim() ?? "";
  if (!jobId || !kind || !status || !createdAt) return null;
  const initialFailure =
    import.meta.env.DEV &&
    isLocalDevHost(true, globalThis.location?.hostname ?? "") &&
    params.get("fixture") === "long-task-error"
      ? longTaskErrorFixture(kind)
      : null;
  return { jobId, kind, status, createdAt, initialFailure };
}

function createInitialDisposableTaskState(
  bootstrap: DisposableTaskBootstrap,
): DisposableTaskState {
  const base = createDisposableTask({
    ...bootstrap,
    status: bootstrap.initialFailure ? "queued" : bootstrap.status,
  });
  if (!bootstrap.initialFailure) {
    return base;
  }

  return reduceDisposableTask(base, {
    type: "jobUpdated",
    snapshot: {
      ...base.job,
      revision: "1",
      status: "failed",
      updatedAt: bootstrap.createdAt,
      canPause: false,
      canResume: false,
      canCancel: false,
      canDismiss: true,
      latestFailure: bootstrap.initialFailure,
    },
  });
}

function longTaskErrorFixture(kind: JobKind): JobEventDto {
  return {
    eventType: "failed",
    jobKind: kind,
    code: "fixture_long_task_error",
    severity: "error",
    retryable: false,
    message: "Fixture error: the archive task failed after validation.",
    hint: `Diagnostic detail: ${"path component mismatch; archive metadata remained bounded; ".repeat(80)}`,
  };
}
