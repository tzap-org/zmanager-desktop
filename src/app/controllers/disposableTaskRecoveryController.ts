import type {
  CommandErrorDto,
  DesktopJobSnapshotDto,
  JobRetryDescriptorDto,
  StartExtractRequest,
  StartJobResponseDto,
  TestArchiveRequest,
  NativeFileDragRequest,
  TzapRecoveryRequest,
} from "../../api/types";
import { isPasswordErrorCode } from "../jobs";

export type DisposableTaskRecoveryResult =
  | "started"
  | "acceptedWithoutPresentation"
  | "cancelled"
  | "unavailable"
  | "failed";

export type DisposableTaskRecoveryControllerOptions = Readonly<{
  startExtract(request: StartExtractRequest, origin?: "passwordRetry"): Promise<StartJobResponseDto>;
  startTzapRecovery?(request: TzapRecoveryRequest): Promise<StartJobResponseDto>;
  startTest(request: TestArchiveRequest): Promise<StartJobResponseDto>;
  startNativeDrag?(request: NativeFileDragRequest): Promise<StartJobResponseDto>;
  handoffAcceptedJob(job: StartJobResponseDto): Promise<void>;
  toCommandError(error: unknown): CommandErrorDto | null;
  reportFailure(message: string): void;
}>;

export type DisposableTaskRecoveryController = Readonly<{
  retryWithPassword(
    snapshot: DesktopJobSnapshotDto,
    password: string,
  ): Promise<DisposableTaskRecoveryResult>;
  repairFromVolume(snapshot: DesktopJobSnapshotDto, archivePath: string): Promise<DisposableTaskRecoveryResult>;
  salvageWithPassword(
    snapshot: DesktopJobSnapshotDto, destinationPath: string, password: string, survivingVolume?: string,
  ): Promise<DisposableTaskRecoveryResult>;
}>;

export function salvageSourceForRetry(descriptor?: JobRetryDescriptorDto | null): string | null {
  if (descriptor?.retryKind === "tzapRepair" || descriptor?.retryKind === "tzapSalvageDestination") return descriptor.archivePath;
  if (descriptor?.retryKind === "tzapRecoveryPassword" && descriptor.canSalvage) return descriptor.archivePath;
  return null;
}

export function needsSurvivingVolume(
  descriptor?: JobRetryDescriptorDto | null,
): descriptor is Extract<JobRetryDescriptorDto, { retryKind: "tzapRepairVolume" | "tzapSalvageVolume" }> {
  return descriptor?.retryKind === "tzapRepairVolume" || descriptor?.retryKind === "tzapSalvageVolume";
}

export function createDisposableTaskRecoveryController(
  options: DisposableTaskRecoveryControllerOptions,
): DisposableTaskRecoveryController {
  async function handoff(job: StartJobResponseDto): Promise<DisposableTaskRecoveryResult> {
    try {
      await options.handoffAcceptedJob(job);
      return "started";
    } catch (error) {
      options.reportFailure(options.toCommandError(error)?.message
        ?? "The replacement Job started, but its task window could not be opened.");
      return "acceptedWithoutPresentation";
    }
  }

  async function startRecovery(request: TzapRecoveryRequest): Promise<DisposableTaskRecoveryResult> {
    if (!options.startTzapRecovery) return "unavailable";
    let job: StartJobResponseDto;
    try {
      job = await options.startTzapRecovery(request);
    } catch (error) {
      options.reportFailure(options.toCommandError(error)?.message ?? "Could not start archive recovery.");
      return "failed";
    }
    return handoff(job);
  }

  return Object.freeze({
    async repairFromVolume(snapshot, archivePath) {
      const descriptor = snapshot.retryDescriptor;
      if (descriptor?.retryKind !== "tzapRepairVolume" || !archivePath) return "unavailable";
      return startRecovery({ operation: "repair", archivePath, outputPath: descriptor.outputPath ?? undefined });
    },

    async salvageWithPassword(snapshot, destinationPath, password, survivingVolume) {
      const descriptor = snapshot.retryDescriptor;
      const archivePath = descriptor?.retryKind === "tzapSalvageVolume" ? survivingVolume : salvageSourceForRetry(descriptor);
      if (!archivePath || !options.startTzapRecovery) return "unavailable";
      if (!password) return "cancelled";
      return startRecovery({
        operation: "salvage",
        archivePath,
        destinationPath: descriptor?.retryKind === "tzapSalvageVolume" ? descriptor.destinationPath : destinationPath,
        password,
      });
    },

    async retryWithPassword(snapshot, password) {
      const descriptor = snapshot.retryDescriptor;
      const failureCode = snapshot.latestFailure?.code;
      if (!descriptor || descriptor.retryKind === "tzapRepair" || descriptor.retryKind === "tzapRepairVolume" || descriptor.retryKind === "tzapSalvageVolume" || descriptor.retryKind === "tzapSalvageDestination" || !isPasswordErrorCode(failureCode)) {
        return "unavailable";
      }

      if (!password) {
        return "cancelled";
      }

      let job: StartJobResponseDto;
      try {
        if (descriptor.retryKind === "nativeDrag") {
          if (!options.startNativeDrag) return "unavailable";
          job = await options.startNativeDrag({
            archivePath: descriptor.archivePath,
            entryPaths: [...descriptor.entryPaths],
            selectAll: descriptor.selectAll,
            excludedEntryPaths: [...descriptor.excludedEntryPaths],
            stripComponents: descriptor.stripComponents,
            password,
          });
          return "started";
        }
        if (descriptor.retryKind === "tzapRecoveryPassword") {
          if (!options.startTzapRecovery) return "unavailable";
          const source = { archivePath: descriptor.archivePath, password };
          job = await options.startTzapRecovery(descriptor.destinationPath
            ? { ...source, operation: "salvage", destinationPath: descriptor.destinationPath }
            : { ...source, operation: "repair", outputPath: descriptor.outputPath ?? undefined });
        } else {
          job = descriptor.retryKind === "testArchive"
            ? await options.startTest({
                archivePath: descriptor.archivePath,
                ...(descriptor.entryPaths.length
                  ? { entryPaths: [...descriptor.entryPaths] }
                  : {}),
                password,
              })
            : await options.startExtract({
                archivePath: descriptor.archivePath,
                destinationPath: descriptor.destinationPath,
                overwrite: descriptor.overwrite,
                destinationCollisionStrategy: descriptor.destinationCollisionStrategy,
                ...(descriptor.entryPaths.length
                  ? { entryPaths: [...descriptor.entryPaths] }
                  : {}),
                stripComponents: descriptor.stripComponents,
                ...(descriptor.flattenPaths ? { flattenPaths: true } : {}),
                ...(descriptor.deduplicateRoot ? { deduplicateRoot: true } : {}),
                ...(descriptor.selectAll ? { selectAll: true, excludedEntryPaths: [...(descriptor.excludedEntryPaths ?? [])] } : {}),
                tzapRestorePolicy: descriptor.tzapRestorePolicy ?? "portable",
                tzapAllowDegraded: descriptor.tzapAllowDegraded ?? true,
                ignoreSymlinks: descriptor.ignoreSymlinks ?? false,
                ...(descriptor.locale ? { locale: descriptor.locale } : {}),
                password,
              }, "passwordRetry");
        }
      } catch (error) {
        options.reportFailure(
          options.toCommandError(error)?.message
            ?? "Unable to retry this task.",
        );
        return "failed";
      }

      return handoff(job);
    },
  });
}
