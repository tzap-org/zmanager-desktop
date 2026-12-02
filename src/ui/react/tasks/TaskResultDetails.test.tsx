import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { createDisposableTask } from "../../../app/workspaces/disposableTask";
import { TaskResultDetails } from "./TaskResultDetails";

describe("task result details", () => {
  it("bounds long failure hints in their own scroll region", () => {
    const initial = createDisposableTask({
      jobId: "long-failed-job",
      kind: "zipExtract",
      status: "queued",
      createdAt: "2026-07-11T00:00:00Z",
    });
    const hint = "path component mismatch; ".repeat(80);
    const snapshot = {
      ...initial.job,
      status: "failed" as const,
      latestFailure: {
        eventType: "failed" as const,
        message: "Archive extraction failed after validation.",
        hint,
      },
    };

    const html = renderToStaticMarkup(
      createElement(TaskResultDetails, { snapshot }),
    );

    expect(html).toContain('data-dialog-nested-scroll="details"');
    expect(html).toContain("max-h-40 overflow-y-auto");
    expect(html).toContain(hint);
  });
});
