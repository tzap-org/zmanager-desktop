import { describe, expect, it, vi } from "vitest";

import type { TzapRecoveryInspection } from "../../api/types";
import type { ZManagerDialogSnapshot } from "../display/dialogSnapshots";
import { createArchiveRecoveryController } from "./archiveRecoveryController";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((finish) => { resolve = finish; });
  return { promise, resolve };
}

function harness() {
  let dialog: ZManagerDialogSnapshot = { kind: "none" };
  const start = vi.fn(async () => ({
    jobId: "recovery",
    status: "queued" as const,
    kind: "tzapRepair" as const,
    createdAt: "",
  }));
  const handoff = vi.fn(async () => {});
  const inspect = vi.fn<(path: string) => Promise<TzapRecoveryInspection>>();
  const save = vi.fn<() => Promise<string | null>>();
  const controller = createArchiveRecoveryController({
    current: () => dialog,
    publish: (next) => { dialog = next; },
    close: () => { dialog = { kind: "none" }; },
    choose: async () => null,
    save,
    inspect,
    start,
    handoff,
    errorMessage: String,
    reportError: vi.fn(),
  });
  return { controller, current: () => dialog, start, handoff, inspect, save };
}

describe("archive recovery controller", () => {
  it("can submit repair when damage prevents inspecting the archive", async () => {
    const test = harness();
    test.inspect.mockRejectedValue(new Error("Missing header"));
    await test.controller.open("/backups/archive.vol002.tzap");
    await test.controller.handle({ type: "submitRecovery", operation: "repair", password: "test password" });
    expect(test.start).toHaveBeenCalledWith({
      archivePath: "/backups/archive.vol002.tzap", operation: "repair", password: "test password",
    });
    expect(test.handoff).toHaveBeenCalledOnce();
    expect(test.current()).toEqual({ kind: "none" });
  });

  it("keeps an output chosen while the volume status is loading", async () => {
    const test = harness();
    const inspection = deferred<TzapRecoveryInspection>();
    const output = deferred<string>();
    test.inspect.mockReturnValue(inspection.promise);
    test.save.mockReturnValue(output.promise);
    const open = test.controller.open("/backups/archive.vol002.tzap");
    const pick = test.controller.handle({ type: "browseRepairOutput" });
    inspection.resolve({ presentVolumes: 2, expectedVolumes: 3, missingVolumeIndices: [1], passwordRequired: false, canSalvage: false });
    await open;
    output.resolve("/other/archive.fixed.tzap");
    await pick;
    expect(test.current()).toMatchObject({
      kind: "archiveRecovery",
      outputPath: "/other/archive.fixed.tzap",
      inspection: { missingVolumeIndices: [1] },
    });
  });
});
