import { describe, expect, it, vi } from "vitest";

import {
  createDesktopDiagnosticRecorder,
  diagnosticErrorFields,
  formatDiagnosticLogTail,
  formatFinderExtensionLog,
  installGlobalErrorDiagnostics,
} from "./diagnostics";
import type { DiagnosticEvent } from "../app/diagnostics";

describe("desktop diagnostics", () => {
  it("forwards structured events in the desktop runtime", async () => {
    const write = vi.fn(async (_event: DiagnosticEvent) => {});
    const recorder = createDesktopDiagnosticRecorder({
      isDesktopRuntime: () => true,
      write,
    });

    recorder.record({
      scope: "quickAction",
      name: "requestReceived",
      level: "warn",
      fields: { action: "compressZip", pathCount: 2 },
    });
    await Promise.resolve();

    expect(write).toHaveBeenCalledWith({
      scope: "quickAction",
      name: "requestReceived",
      level: "warn",
      fields: { action: "compressZip", pathCount: 2 },
    });
  });

  it("does not invoke the backend in browser preview", () => {
    const write = vi.fn(async (_event: DiagnosticEvent) => {});
    const recorder = createDesktopDiagnosticRecorder({
      isDesktopRuntime: () => false,
      write,
    });

    recorder.record({ scope: "startup", name: "ignored" });

    expect(write).not.toHaveBeenCalled();
  });

  it("records useful error details while scrubbing local paths", () => {
    const stack = ["NativeError: failed", ...Array.from({ length: 24 }, (_, index) => `    at call${index} (/Users/frankzhu/project/src/desktop/details.ts:${index + 1}:7)`)].join("\n");
    const fields = diagnosticErrorFields({
      name: "NativeError",
      message: "Unable to open /Users/frankzhu/private/archive.tzap password=hunter2",
      stack,
      cause: new Error("inner failure"),
    });

    expect(fields.errorName).toBe("NativeError");
    expect(fields.errorMessage).toBe("Unable to open <local-path> password=[REDACTED]");
    expect(fields.errorStack).toContain("details.ts:24:7");
    expect(fields.errorStack).toContain("Caused by:");
    expect(fields.errorStack).not.toContain("/Users/frankzhu");
    expect(fields.errorMessage).not.toContain("hunter2");
  });

  it("records uncaught errors and unhandled rejections with full details", () => {
    const eventTarget = new EventTarget();
    const write = vi.fn(async (_event: DiagnosticEvent) => {});
    const recorder = createDesktopDiagnosticRecorder({ isDesktopRuntime: () => true, write });
    const uninstall = installGlobalErrorDiagnostics(recorder, eventTarget as unknown as Window);
    const errorEvent = new ErrorEvent("error", {
      error: new Error("render failed"),
      filename: "/Users/frankzhu/project/src/App.tsx",
      lineno: 12,
      colno: 4,
    });
    const rejectionEvent = new Event("unhandledrejection") as PromiseRejectionEvent;
    Object.defineProperty(rejectionEvent, "reason", { value: new Error("action failed") });

    eventTarget.dispatchEvent(errorEvent);
    eventTarget.dispatchEvent(rejectionEvent);
    uninstall();

    expect(write).toHaveBeenCalledTimes(2);
    expect(write.mock.calls[0]?.[0]).toMatchObject({ level: "error", name: "uncaughtError" });
    expect(write.mock.calls[1]?.[0]).toMatchObject({ level: "error", name: "unhandledRejection" });
    expect(write.mock.calls[0]?.[0].fields?.source).toContain("App.tsx");
  });

  it("formats application and Finder extension events with correlation details", () => {
    const app = formatDiagnosticLogTail([JSON.stringify({
      timestampUnixMs: 1_796_217_103_000,
      level: "error",
      scope: "shellActionIngress",
      name: "requestConsumeFailed",
      processId: 12,
      sequence: 4,
      fields: { correlationId: "f3d1", errorMessage: "invalidFile:notRegularFile" },
    })]);
    const extension = formatFinderExtensionLog([JSON.stringify({
      timestamp: "2026-12-03T00:11:43.000Z",
      level: "info",
      scope: "finderContextMenu",
      name: "actionStage",
      processId: 99,
      sequence: 5,
      fields: { action: "compressTzap", correlationId: "f3d1" },
    })]);

    expect(app).toContain("ERROR shellActionIngress.requestConsumeFailed");
    expect(extension).toContain("compressTzap");
    expect(app).toContain("f3d1");
    expect(extension).toContain("f3d1");
  });
});
