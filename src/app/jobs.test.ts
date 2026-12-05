import { describe, expect, it } from "vitest";

import type { DesktopJobSnapshotDto } from "../api/types";
import {
  deriveRetainedJobProgress,
  isLiveJobStatus,
  isPasswordErrorCode,
  isTerminalJobStatus,
} from "./jobs";

function snapshot(
  overrides: Partial<DesktopJobSnapshotDto> = {},
): DesktopJobSnapshotDto {
  return {
    jobId: "job-1",
    kind: "zipCreate",
    status: "running",
    createdAt: "2026-07-29T00:00:00.000Z",
    updatedAt: "2026-07-29T00:00:04.000Z",
    revision: "4",
    canPause: true,
    canResume: false,
    canCancel: true,
    canDismiss: false,
    progressFacts: {
      processedBytes: 50,
      totalBytes: 100,
      processedEntries: 2,
      totalEntries: 4,
      currentPath: "older.txt",
      recentPaths: ["newer.txt"],
      phaseProcessedBytes: 0,
        phaseTotalBytes: null,
      preparationEntriesProcessed: 0,
      preparationBytesCatalogued: 0,
      warningCount: 1,
      activeElapsedMillis: 4000,
      phaseElapsedMillis: 4000,
    },
    boundedNotices: [],
    terminalSummary: null,
    availableActions: [],
    outputArtifacts: [],
    retryDescriptor: null,
    ...overrides,
  };
}

describe("retained Job presentation", () => {
  it("derives progress directly from the authoritative retained snapshot", () => {
    expect(deriveRetainedJobProgress(snapshot(), Date.parse("2026-07-29T00:00:04.000Z"))).toMatchObject({
      id: "job-1",
      processedBytes: 50,
      processedFiles: 2,
      progressPercent: 50,
      currentFile: "newer.txt",
      warningCount: 1,
      speedBytesPerSecond: 12.5,
    });
  });

  it("advances a running job clock from the backend Unix timestamp", () => {
    const publishedAtMs = Date.parse("2026-07-29T00:00:04.000Z");
    const job = snapshot({ updatedAt: String(publishedAtMs / 1000) });

    expect(deriveRetainedJobProgress(job, publishedAtMs + 500).elapsedMs).toBe(4500);
    expect(deriveRetainedJobProgress({ ...job, status: "paused" }, publishedAtMs + 500).elapsedMs).toBe(4000);
  });

  it("falls back to file progress when the byte total is unavailable", () => {
    expect(deriveRetainedJobProgress(snapshot({
      progressFacts: {
        ...snapshot().progressFacts,
        totalBytes: null,
      },
    }))).toMatchObject({
      processedFiles: 2,
      totalFiles: 4,
      progressPercent: 50,
    });
  });

  it("prefers byte progress when both byte and file totals are available", () => {
    expect(deriveRetainedJobProgress(snapshot({
      progressFacts: {
        ...snapshot().progressFacts,
        totalBytes: 200,
      },
    })).progressPercent).toBe(25);
  });

  it("keeps progress indeterminate when neither total is available", () => {
    expect(deriveRetainedJobProgress(snapshot({
      progressFacts: {
        ...snapshot().progressFacts,
        totalBytes: null,
        totalEntries: null,
      },
    })).progressPercent).toBeNull();
  });

  it("shows source preparation progress without counting it as payload processing", () => {
    const progress = deriveRetainedJobProgress(snapshot({
      kind: "tzapCreate",
      progressFacts: {
        ...snapshot().progressFacts,
        processedBytes: 0,
        processedEntries: 0,
        totalBytes: 900,
        totalEntries: 3,
        preparationEntriesProcessed: 2,
        preparationEntriesTotal: 3,
        preparationBytesCatalogued: 600,
        preparationBytesTotal: 900,
        activityStage: "sourceCollection",
      },
    }));

    expect(progress).toMatchObject({
      processedBytes: 0,
      processedFiles: 0,
      preparationEntriesProcessed: 2,
      preparationEntriesTotal: 3,
      preparationBytesCatalogued: 600,
      preparationBytesTotal: 900,
    });
    expect(progress.activityProgressPercent).toBeCloseTo(200 / 3);
  });

  it("keeps writer setup indeterminate after source preparation finishes", () => {
    const progress = deriveRetainedJobProgress(snapshot({
      kind: "tzapCreate",
      progressFacts: {
        ...snapshot().progressFacts,
        processedBytes: 0,
        processedEntries: 0,
        totalBytes: 900,
        totalEntries: 3,
        preparationEntriesProcessed: 3,
        preparationEntriesTotal: 3,
        preparationBytesCatalogued: 900,
        preparationBytesTotal: 900,
        activityStage: "tzapWriter",
      },
    }));

    expect(progress.progressPercent).toBeNull();
    expect(progress.activityProgressPercent).toBeNull();
    expect(progress.preparationEntriesProcessed).toBe(3);
    expect(progress.preparationBytesCatalogued).toBe(900);
  });

  it("exposes live TZAP phase bytes without treating them as completed payload bytes", () => {
    const progress = deriveRetainedJobProgress(snapshot({
      kind: "tzapCreate",
      progressFacts: {
        ...snapshot().progressFacts,
        processedBytes: 0,
        processedEntries: 0,
        totalBytes: 900,
        totalEntries: 3,
        phaseProcessedBytes: 360,
        phaseTotalBytes: 900,
        activePhase: "planningPayload",
        preparationEntriesProcessed: 3,
        preparationEntriesTotal: 3,
        preparationBytesCatalogued: 900,
        preparationBytesTotal: 900,
      },
    }));

    expect(progress).toMatchObject({
      processedBytes: 0,
      processedFiles: 0,
      phase: "planningPayload",
      phaseProcessedBytes: 360,
      phaseTotalBytes: 900,
      preparationEntriesProcessed: 3,
      preparationEntriesTotal: 3,
      progressPercent: 16,
    });
  });

  it("recognizes process and password states without creating frontend Job state", () => {
    expect(isLiveJobStatus("queued")).toBe(true);
    expect(isLiveJobStatus("running")).toBe(true);
    expect(isTerminalJobStatus("completed")).toBe(true);
    expect(isPasswordErrorCode("password_required")).toBe(true);
    expect(isPasswordErrorCode("invalid_password")).toBe(true);
    expect(isPasswordErrorCode("bad_archive")).toBe(false);
  });
});
