import { describe, expect, it, vi } from "vitest";

import { createDesktopDiagnosticRecorder, diagnosticErrorFields } from "./diagnostics";

describe("desktop diagnostics", () => {
  it("forwards structured events in the desktop runtime", async () => {
    const write = vi.fn(async () => {});
    const recorder = createDesktopDiagnosticRecorder({
      isDesktopRuntime: () => true,
      write,
    });

    recorder.record({
      scope: "quickAction",
      name: "requestReceived",
      fields: { action: "compressZip", pathCount: 2 },
    });
    await Promise.resolve();

    expect(write).toHaveBeenCalledWith({
      scope: "quickAction",
      name: "requestReceived",
      fields: { action: "compressZip", pathCount: 2 },
    });
  });

  it("does not invoke the backend in browser preview", () => {
    const write = vi.fn(async () => {});
    const recorder = createDesktopDiagnosticRecorder({
      isDesktopRuntime: () => false,
      write,
    });

    recorder.record({ scope: "startup", name: "ignored" });

    expect(write).not.toHaveBeenCalled();
  });

  it("records useful error details while scrubbing local paths", () => {
    const fields = diagnosticErrorFields({
      name: "NativeError",
      message: "Unable to open /Users/frankzhu/private/archive.tzap",
      stack: "NativeError: failed\n    at open (/Users/frankzhu/project/src/desktop/details.ts:42:7)",
    });

    expect(fields.errorName).toBe("NativeError");
    expect(fields.errorMessage).toBe("Unable to open <local-path>");
    expect(fields.errorStack).toContain("details.ts:42:7");
    expect(fields.errorStack).not.toContain("/Users/frankzhu");
  });
});
