import type { FinderIntegrationAction, FinderIntegrationStatus } from "../../api/types";

const TEST_POLL_INTERVAL_MS = 1000;
const MAX_CONSECUTIVE_POLL_FAILURES = 3;

export type FinderIntegrationSnapshot = Readonly<{
  status: FinderIntegrationStatus | null;
  busy: boolean;
  error: boolean;
}>;

export function createFinderIntegrationController(dependencies: Readonly<{
  invoke: (action: FinderIntegrationAction) => Promise<FinderIntegrationStatus>;
  publish: () => void;
  schedule: (callback: () => void, milliseconds: number) => void;
}>) {
  let snapshot: FinderIntegrationSnapshot = { status: null, busy: false, error: false };
  let revision = 0;
  let pollFailures = 0;

  async function run(action: FinderIntegrationAction) {
    if (snapshot.busy) return;
    const version = ++revision;
    snapshot = { ...snapshot, busy: true, error: false };
    dependencies.publish();
    try {
      const status = await dependencies.invoke(action);
      snapshot = { status, busy: false, error: false };
      pollFailures = 0;
    } catch {
      snapshot = { ...snapshot, busy: false, error: true };
      pollFailures += 1;
    }
    if (snapshot.status?.test?.state === "pending" && pollFailures < MAX_CONSECUTIVE_POLL_FAILURES) {
      dependencies.schedule(() => {
        if (revision === version) void run("status");
      }, TEST_POLL_INTERVAL_MS);
    }
    dependencies.publish();
  }

  return { run, getSnapshot: () => snapshot };
}
