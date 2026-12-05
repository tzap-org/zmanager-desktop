import type {
  DesktopJobSnapshotDto,
  JobKind,
  JobPhase,
  JobStatus,
} from "../api/types";
import { COMMAND_INVALID_PASSWORD, COMMAND_PASSWORD_REQUIRED } from "./constants";
import { calculateCompressionRatio } from "./formatting";

export function isPasswordErrorCode(code?: string | null): boolean {
  return code === COMMAND_PASSWORD_REQUIRED || code === COMMAND_INVALID_PASSWORD;
}

export function isTerminalJobStatus(status: JobStatus): boolean {
  return status === "completed" || status === "failed" || status === "cancelled";
}

export function isLiveJobStatus(status: JobStatus): boolean {
  return status === "queued" || status === "running" || status === "paused";
}

export function isCreateJobKind(kind: JobKind): boolean {
  return (
    kind === "zipCreate"
    || kind === "sevenZCreate"
    || kind === "tarZstdCreate"
    || kind === "tarGzCreate"
    || kind === "tzapCreate"
    || kind === "appleArchiveCreate"
  );
}

export type JobProgressSnapshot = Readonly<{
  id: string;
  kind: JobKind;
  status: JobStatus;
  elapsedMs: number;
  remainingMs: number | null;
  processedFiles: number;
  totalFiles: number | null;
  preparationEntriesProcessed: number;
  preparationEntriesTotal: number | null;
  phaseProcessedBytes: number;
  phaseTotalBytes: number | null;
  errorCount: number;
  warningCount: number;
  totalBytes: number | null;
  processedBytes: number;
  preparationBytesCatalogued: number;
  preparationBytesTotal: number | null;
  compressedBytes: number | null;
  speedBytesPerSecond: number | null;
  compressionRatio: number | null;
  currentFile: string;
  progressPercent: number | null;
  activityProgressPercent: number | null;
  latestStatusMessage: string;
  phase?: JobPhase | null;
  activityStage?: string | null;
}>;

export function deriveRetainedJobProgress(
  snapshot: DesktopJobSnapshotDto,
  nowMs = Date.now(),
): JobProgressSnapshot {
  const facts = snapshot.progressFacts;
  const processedBytes = facts.processedBytes;
  const totalBytes = facts.totalBytes ?? null;
  const totalEntries = facts.totalEntries ?? null;
  const preparationEntriesTotal = facts.preparationEntriesTotal ?? null;
  const preparationBytesTotal = facts.preparationBytesTotal ?? null;
  const updatedAtMs = /^\d+$/.test(snapshot.updatedAt)
    ? Number(snapshot.updatedAt) * 1000
    : Date.parse(snapshot.updatedAt);
  const elapsedSinceSnapshotMs = snapshot.status === "running" && Number.isFinite(updatedAtMs)
    ? Math.max(0, nowMs - updatedAtMs)
    : 0;
  const elapsedMs = facts.activeElapsedMillis + elapsedSinceSnapshotMs;
  const speedBytesPerSecond = elapsedMs > 0 && processedBytes > 0
    ? processedBytes / (elapsedMs / 1000)
    : null;
  const bytePercent = totalBytes !== null && totalBytes > 0
    ? Math.max(0, Math.min(100, processedBytes / totalBytes * 100))
    : null;
  const filePercent = totalEntries !== null && totalEntries > 0
    ? Math.max(0, Math.min(100, facts.processedEntries / totalEntries * 100))
    : null;
  const preparationBytesPercent = preparationBytesTotal !== null && preparationBytesTotal > 0
    ? Math.max(0, Math.min(100, (facts.preparationBytesCatalogued ?? 0) / preparationBytesTotal * 100))
    : null;
  const preparationEntriesPercent = preparationEntriesTotal !== null && preparationEntriesTotal > 0
    ? Math.max(0, Math.min(100, (facts.preparationEntriesProcessed ?? 0) / preparationEntriesTotal * 100))
    : null;
  const phasePercent = snapshot.kind === "tzapCreate" && facts.activePhase
    ? progressPercentForTzapPhase(
        facts.activePhase,
        facts.phaseProcessedBytes,
        facts.phaseTotalBytes ?? null,
        facts.activePhase.startsWith("planning"),
      )
    : null;
  const inUnphasedActivityStage = snapshot.status === "running"
    && facts.activityStage !== null
    && facts.activityStage !== undefined
    && facts.activePhase == null;
  const activityProgressPercent = snapshot.status === "running"
    && facts.activityStage === "sourceCollection"
    && facts.activePhase == null
    ? preparationBytesPercent ?? preparationEntriesPercent
    : null;
  const progressPercent = snapshot.status === "completed"
    ? 100
    : inUnphasedActivityStage
      ? activityProgressPercent
      : phasePercent ?? bytePercent ?? filePercent;
  const writtenBytes = snapshot.terminalSummary?.writtenBytes ?? null;

  return {
    id: snapshot.jobId,
    kind: snapshot.kind,
    status: snapshot.status,
    elapsedMs,
    remainingMs: progressPercent && progressPercent > 0
      ? elapsedMs * ((100 - progressPercent) / progressPercent)
      : null,
    processedFiles: facts.processedEntries,
    totalFiles: facts.totalEntries ?? null,
    preparationEntriesProcessed: facts.preparationEntriesProcessed ?? 0,
    preparationEntriesTotal,
    phaseProcessedBytes: facts.phaseProcessedBytes,
    phaseTotalBytes: facts.phaseTotalBytes ?? null,
    errorCount: snapshot.latestFailure ? 1 : 0,
    warningCount: facts.warningCount,
    totalBytes,
    processedBytes,
    preparationBytesCatalogued: facts.preparationBytesCatalogued ?? 0,
    preparationBytesTotal,
    compressedBytes: writtenBytes,
    speedBytesPerSecond,
    compressionRatio: isCreateJobKind(snapshot.kind)
      ? calculateCompressionRatio(totalBytes, writtenBytes)
      : null,
    currentFile: facts.recentPaths.at(-1) ?? facts.currentPath ?? "",
    progressPercent,
    activityProgressPercent,
    latestStatusMessage: snapshot.latestFailure?.message
      ?? facts.activePhase
      ?? facts.activityStage
      ?? snapshot.status,
    phase: facts.activePhase ?? null,
    activityStage: facts.activityStage ?? null,
  };
}

const TZAP_CREATE_PHASE_RANGES: Readonly<
  Record<JobPhase, Readonly<{ start: number; end: number }>>
> = Object.freeze({
  planningPayload: Object.freeze({ start: 0, end: 40 }),
  planningMetadata: Object.freeze({ start: 40, end: 42 }),
  emittingPayload: Object.freeze({ start: 42, end: 94 }),
  emittingMetadata: Object.freeze({ start: 94, end: 99 }),
  committingOutput: Object.freeze({ start: 99, end: 99 }),
});

const TZAP_SINGLE_PASS_PHASE_RANGES: Readonly<
  Record<JobPhase, Readonly<{ start: number; end: number }>>
> = Object.freeze({
  planningPayload: Object.freeze({ start: 0, end: 0 }),
  planningMetadata: Object.freeze({ start: 0, end: 0 }),
  emittingPayload: Object.freeze({ start: 0, end: 94 }),
  emittingMetadata: Object.freeze({ start: 94, end: 99 }),
  committingOutput: Object.freeze({ start: 99, end: 99 }),
});

function progressPercentForTzapPhase(
  phase: JobPhase,
  processedBytes: number,
  totalBytes: number | null,
  hasPlanningPhase: boolean,
): number {
  const range = (
    hasPlanningPhase
      ? TZAP_CREATE_PHASE_RANGES
      : TZAP_SINGLE_PASS_PHASE_RANGES
  )[phase];
  const fraction = totalBytes !== null && totalBytes > 0
    ? Math.max(0, Math.min(1, processedBytes / totalBytes))
    : 0;
  return range.start + ((range.end - range.start) * fraction);
}
