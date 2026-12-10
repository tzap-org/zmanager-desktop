import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { createDisposableTask } from "../../../app/workspaces/disposableTask";
import { DisposableTaskView } from "./DisposableTaskApp";

afterEach(cleanup);

describe("disposable task view", () => {
  it.each(["Retry", "Recover files"])("masks and clears the password submitted to %s", (submitLabel) => {
    const initial = createDisposableTask({
      jobId: "recovery",
      kind: "tzapRepair",
      status: "queued",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const onSubmit = vi.fn();
    const noop = () => {};
    render(createElement(DisposableTaskView, {
      state: { ...initial, phase: "failed", job: { ...initial.job, status: "failed" } },
      nowMs: Date.parse("2026-07-11T00:00:01Z"),
      onCancel: noop,
      onClose: noop,
      onContinueInBackground: noop,
      onKeepOpen: noop,
      onMinimize: noop,
      onPause: noop,
      onRetry: noop,
      onResume: noop,
      onRunOutputAction: noop,
      passwordPrompt: { submitLabel, onSubmit, onCancel: noop },
    }));
    const input = screen.getByLabelText("Archive password");
    expect(input).toHaveAttribute("type", "password");
    fireEvent.change(input, { target: { value: "fixture password" } });
    fireEvent.click(screen.getByRole("button", { name: submitLabel }));
    expect(onSubmit).toHaveBeenCalledExactlyOnceWith("fixture password");
    expect(input).toHaveValue("");
  });

  it.each([true, false])("shows password retry and respects salvage eligibility (%s)", (canSalvage) => {
    const initial = createDisposableTask({
      jobId: "header-auth-failure",
      kind: "tzapRepair",
      status: "queued",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const html = renderToStaticMarkup(createElement(DisposableTaskView, {
      state: {
        ...initial,
        phase: "failed",
        job: {
          ...initial.job,
          status: "failed",
          latestFailure: { eventType: "failed", code: "invalid_password", message: "Password could not be verified" },
          retryDescriptor: {
            retryKind: "tzapRecoveryPassword",
            actionId: "retry-with-password",
            archivePath: "/archive.vol000.tzap",
            outputPath: null,
            destinationPath: null,
            canSalvage,
          },
        },
      },
      nowMs: Date.parse("2026-07-11T00:00:01Z"),
      onCancel() {},
      onClose() {},
      onContinueInBackground() {},
      onKeepOpen() {},
      onMinimize() {},
      onPause() {},
      onRetry() {},
      onChooseRecoveryInput() {},
      onResume() {},
      onRunOutputAction() {},
    }));
    expect(html).toContain("Retry with password");
    expect(html.includes("Recover readable files…")).toBe(canSalvage);
  });

  it("labels a successful partial operation and reports skipped entries", () => {
    const initial = createDisposableTask({
      jobId: "partial-job",
      kind: "tzapCreate",
      status: "queued",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const state = {
      ...initial,
      phase: "partial" as const,
      job: {
        ...initial.job,
        status: "completed" as const,
        terminalSummary: {
          writtenEntries: 3,
          skippedEntries: 2,
          partial: true,
          writtenBytes: 128,
          warnings: [],
        },
      },
    };
    const html = renderToStaticMarkup(
      createElement(DisposableTaskView, {
        state,
        nowMs: Date.parse("2026-07-11T00:00:01Z"),
        onCancel() {},
        onClose() {},
        onContinueInBackground() {},
        onKeepOpen() {},
        onMinimize() {},
        onPause() {},
        onRetry() {},
        onResume() {},
        onRunOutputAction() {},
      }),
    );

    expect(html).toContain("Partial result");
    expect(html).toContain("2 entries skipped");
    expect(html).toContain("Show details");
  });

  it("renders an isolated compact job surface", () => {
    const state = createDisposableTask({
      jobId: "job-1",
      kind: "tzapCreate",
      status: "queued",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const html = renderToStaticMarkup(
      createElement(DisposableTaskView, {
        state,
        nowMs: Date.parse("2026-07-11T00:00:01Z"),
        onCancel() {},
        onClose() {},
        onContinueInBackground() {},
        onKeepOpen() {},
        onMinimize() {},
        onPause() {},
        onRetry() {},
        onResume() {},
        onRunOutputAction() {},
      }),
    );

    expect(html).toContain("Compressing with ZManager");
    expect(html).toContain("Starting…");
    expect(html).toContain('aria-label="Task progress"');
    expect(html).toContain('data-task-content="true"');
    expect(html).toContain("overflow-x-hidden overflow-y-auto");
    expect(html).not.toContain("Archive Options");
  });

  it("shows truthful file and byte counters during TZAP source collection", () => {
    const initial = createDisposableTask({
      jobId: "preparing-job",
      kind: "tzapCreate",
      status: "running",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const state = {
      ...initial,
      phase: "running" as const,
      job: {
        ...initial.job,
        progressFacts: {
          ...initial.job.progressFacts,
          totalBytes: 900,
          totalEntries: 3,
          preparationEntriesProcessed: 2,
          preparationEntriesTotal: 3,
          preparationBytesCatalogued: 600,
          preparationBytesTotal: 900,
          activityStage: "sourceCollection",
        },
      },
    };
    const html = renderToStaticMarkup(
      createElement(DisposableTaskView, {
        state,
        nowMs: Date.parse("2026-07-11T00:00:01Z"),
        onCancel() {},
        onClose() {},
        onContinueInBackground() {},
        onKeepOpen() {},
        onMinimize() {},
        onPause() {},
        onRetry() {},
        onResume() {},
        onRunOutputAction() {},
      }),
    );

    expect(html).toContain('aria-label="Source preparation progress"');
    expect(html).toContain("Entries prepared");
    expect(html).toContain("2 / 3");
    expect(html).toContain("Input catalogued");
    expect(html).toContain("600 B / 900 B");
  });

  it("shows phase bytes and prepared entries while a TZAP payload phase is active", () => {
    const initial = createDisposableTask({
      jobId: "planning-job",
      kind: "tzapCreate",
      status: "running",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const state = {
      ...initial,
      phase: "running" as const,
      job: {
        ...initial.job,
        progressFacts: {
          ...initial.job.progressFacts,
          totalBytes: 900,
          totalEntries: 3,
          phaseProcessedBytes: 360,
          phaseTotalBytes: 900,
          activePhase: "planningPayload" as const,
          preparationEntriesProcessed: 3,
          preparationEntriesTotal: 3,
          preparationBytesCatalogued: 900,
          preparationBytesTotal: 900,
        },
      },
    };
    const html = renderToStaticMarkup(
      createElement(DisposableTaskView, {
        state,
        nowMs: Date.parse("2026-07-11T00:00:01Z"),
        onCancel() {},
        onClose() {},
        onContinueInBackground() {},
        onKeepOpen() {},
        onMinimize() {},
        onPause() {},
        onRetry() {},
        onResume() {},
        onRunOutputAction() {},
      }),
    );

    expect(html).toContain('aria-label="Planning archive… progress"');
    expect(html).toContain("Entries prepared");
    expect(html).toContain("3 / 3");
    expect(html).toContain("Phase bytes");
    expect(html).toContain("360 B / 900 B");
    expect(html).not.toContain("0 B</dd>");
  });

  it("keeps long current paths from widening the disposable task window", () => {
    const initial = createDisposableTask({
      jobId: "job-long-path",
      kind: "zipCreate",
      status: "running",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const fullPath =
      "C:/Users/example/a-very-long-workspace-name/another-very-long-folder-name/output/reports/quarterly-summary.txt";
    const state = {
      ...initial,
      job: {
        ...initial.job,
        progressFacts: { ...initial.job.progressFacts, currentPath: fullPath },
      },
    };
    const html = renderToStaticMarkup(
      createElement(DisposableTaskView, {
        state,
        nowMs: Date.parse("2026-07-11T00:00:01Z"),
        onCancel() {},
        onClose() {},
        onContinueInBackground() {},
        onKeepOpen() {},
        onMinimize() {},
        onPause() {},
        onRetry() {},
        onResume() {},
        onRunOutputAction() {},
      }),
    );

    expect(html).toContain('class="flex min-h-screen min-w-0 max-w-full');
    expect(html).toContain('data-state="closed"');
    expect(html).not.toContain('title="C:/Users/example');
    expect(html).toContain("…/reports/quarterly-summary.txt");
    expect(html).not.toContain(`>${fullPath}</p>`);
  });

  it("shows task-owned recovery and output actions for a recoverable failure", () => {
    const initial = createDisposableTask({
      jobId: "failed-job",
      kind: "zipExtract",
      status: "queued",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const state = {
      ...initial,
      phase: "failed" as const,
      job: {
        ...initial.job,
        status: "failed" as const,
        latestFailure: {
          eventType: "failed" as const,
          code: "password_required",
          message: "Password required",
          hint: "Try again with the archive password.",
        },
        retryDescriptor: {
          retryKind: "extractArchive" as const,
          actionId: "retry-with-password",
          archivePath: "C:/source.zip",
          destinationPath: "C:/out",
          overwrite: "rename" as const,
          destinationCollisionStrategy: "rename" as const,
          entryPaths: [],
          stripComponents: 0,
        },
        outputArtifacts: [{
          artifactId: "output",
          kind: "directory" as const,
          path: "C:/out",
        }],
        availableActions: [{
          actionId: "open-output",
          kind: "open" as const,
          artifactId: "output",
        }],
      },
    };

    const html = renderToStaticMarkup(createElement(DisposableTaskView, {
      state,
      nowMs: Date.parse("2026-07-11T00:00:01Z"),
      onCancel() {},
      onClose() {},
      onContinueInBackground() {},
      onKeepOpen() {},
      onMinimize() {},
      onPause() {},
      onRetry() {},
      onResume() {},
      onRunOutputAction() {},
    }));

    expect(html).toContain("Retry with password");
    expect(html).toContain("Open output");
    expect(html).toContain("Show details");
    expect(html).not.toContain("Try again with the archive password.");
  });

  it("routes long failure details to the separate details window", () => {
    const initial = createDisposableTask({
      jobId: "long-failed-job",
      kind: "zipExtract",
      status: "queued",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const message = "Archive extraction failed after the archive was inspected.";
    const hint = "A detailed backend diagnostic: " + "path component mismatch; ".repeat(16);
    const state = {
      ...initial,
      phase: "failed" as const,
      job: {
        ...initial.job,
        status: "failed" as const,
        latestFailure: {
          eventType: "failed" as const,
          message,
          hint,
        },
      },
    };

    const html = renderToStaticMarkup(createElement(DisposableTaskView, {
      state,
      nowMs: Date.parse("2026-07-11T00:00:01Z"),
      onCancel() {},
      onClose() {},
      onContinueInBackground() {},
      onKeepOpen() {},
      onMinimize() {},
      onPause() {},
      onRetry() {},
      onResume() {},
      onRunOutputAction() {},
    }));

    expect(html).toContain("Show details");
    expect(html).toContain(message);
    expect(html).not.toContain(hint);
  });
});
