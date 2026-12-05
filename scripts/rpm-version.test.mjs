import assert from "node:assert/strict";
import test from "node:test";
import { toFedoraRpmMetadata } from "./rpm-version.mjs";

test("maps stable product versions to RPM Version with the stable Release", () => {
  assert.deepEqual(toFedoraRpmMetadata("1.2.11", 42), {
    version: "1.2.11",
    release: "1",
  });
});

test("maps prerelease versions to Fedora Version and Release metadata", () => {
  assert.deepEqual(toFedoraRpmMetadata("1.2.11-dev", 42), {
    version: "1.2.11",
    release: "0.42.dev",
  });
  assert.deepEqual(toFedoraRpmMetadata("1.2.12-beta.2+abc-123", 9), {
    version: "1.2.12",
    release: "0.9.beta.2",
  });
});

test("rejects malformed product versions", () => {
  assert.throws(() => toFedoraRpmMetadata("1.2-dev", 1), /Invalid product version/);
});

test("rejects missing or invalid prerelease build revisions", () => {
  assert.throws(() => toFedoraRpmMetadata("1.2.11-dev", 0), /Invalid RPM package build revision/);
  assert.throws(() => toFedoraRpmMetadata("1.2.11-dev", "next"), /Invalid RPM package build revision/);
});
