import { describe, expect, it, vi } from "vitest";

import type { FinderIntegrationStatus } from "../../api/types";
import { createFinderIntegrationController } from "./finderIntegrationController";

const pending: FinderIntegrationStatus = {
  thisCopy: null,
  defaultHandler: null,
  handlerState: "missing",
  providers: [],
  repair: null,
  test: { state: "pending", defaultHandler: null, provider: null, receiver: null },
};

describe("Finder connection polling", () => {
  it("clears an earlier repair result when a fresh check finds changed registration", async () => {
    const installed = "/Applications/ZManager.app";
    const repaired: FinderIntegrationStatus = {
      ...pending,
      defaultHandler: installed,
      handlerState: "resolved",
      repair: "repaired",
      test: null,
    };
    const changed: FinderIntegrationStatus = { ...pending, test: null };
    const invoke = vi.fn().mockResolvedValueOnce(repaired).mockResolvedValueOnce(changed);
    const controller = createFinderIntegrationController({ invoke, schedule: vi.fn(), publish: vi.fn() });

    await controller.run("repair");
    expect(controller.getSnapshot().status?.repair).toBe("repaired");
    await controller.run("status");
    expect(controller.getSnapshot().status).toEqual(changed);
  });

  it("keeps polling after a failed refresh and publishes the eventual result", async () => {
    const received: FinderIntegrationStatus = {
      ...pending,
      test: { state: "received", defaultHandler: null, provider: "/Applications/ZManager.app", receiver: "/Applications/ZManager.app" },
    };
    const invoke = vi.fn()
      .mockResolvedValueOnce(pending)
      .mockRejectedValueOnce(new Error("status unavailable"))
      .mockResolvedValueOnce(received);
    const schedule = vi.fn<(callback: () => void, milliseconds: number) => void>();
    const controller = createFinderIntegrationController({ invoke, schedule, publish: vi.fn() });

    await controller.run("startTest");
    schedule.mock.calls[0][0]();
    await vi.waitFor(() => expect(controller.getSnapshot().error).toBe(true));
    expect(schedule).toHaveBeenCalledTimes(2);
    schedule.mock.calls[1][0]();
    await vi.waitFor(() => expect(controller.getSnapshot()).toEqual({ status: received, busy: false, error: false }));
    expect(invoke.mock.calls).toEqual([["startTest"], ["status"], ["status"]]);
    expect(schedule).toHaveBeenCalledTimes(2);
  });
});
