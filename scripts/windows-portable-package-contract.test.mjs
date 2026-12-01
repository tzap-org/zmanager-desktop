import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const workflow = await readFile(new URL("../.github/workflows/release.yml", import.meta.url), "utf8");
const packager = await readFile(new URL("./package-windows-portable.ps1", import.meta.url), "utf8");

test("Windows portable release artifact is a DLL-bearing architecture-matched ZIP", () => {
  assert.match(workflow, /Package portable Windows ZIP with shell extension/u);
  assert.match(workflow, /package-windows-portable\.ps1/u);
  assert.match(workflow, /windows-\$architecture-portable\.zip/u);
  assert.match(workflow, /windows-x64-portable\.zip/u);
  assert.match(workflow, /windows-arm64-portable\.zip/u);
  assert.match(workflow, /windows-\$\{arch\}-standalone\.exe/u);
  assert.match(packager, /zmanager-desktop\.exe/u);
  assert.match(packager, /zmanager-shell-extension\.dll/u);
  assert.match(packager, /Get-PeMachine/u);
  assert.match(packager, /0x8664/u);
  assert.match(packager, /0xAA64/u);
  assert.match(packager, /Portable ZIP must contain exactly the app executable and shell extension DLL/u);
});
