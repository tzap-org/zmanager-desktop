#!/usr/bin/env node
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const args = process.argv.slice(2);
const localHeads = args.includes("--local-heads");
const lockPaths = args.filter((arg) => arg !== "--local-heads");
const [coreLock = resolve(root, "..", "zmanager", "Cargo.lock"), desktopLock = resolve(root, "src-tauri", "Cargo.lock")] = lockPaths;
const sharedPackages = [
  "backhand",
  "btrfs-core",
  "dar-core",
  "forensic-vfs-engine",
  "tzap-core",
  "zfs-forensic-core",
  "zip",
  "zip-forensic-core",
  "zmanager-core",
];

function packagesFromLock(path) {
  const source = readFileSync(path, "utf8");
  const packages = [];
  for (const block of source.split(/^\[\[package\]\]\s*$/m).slice(1)) {
    const name = block.match(/^name\s*=\s*"([^"]+)"/m)?.[1];
    const version = block.match(/^version\s*=\s*"([^"]+)"/m)?.[1];
    const packageSource = block.match(/^source\s*=\s*"([^"]+)"/m)?.[1] ?? "";
    const dependenciesBlock = block.match(/^dependencies\s*=\s*\[([\s\S]*?)^\]/m)?.[1] ?? "";
    if (name && version) {
      packages.push({
        name,
        version,
        source: packageSource,
        dependencies: [...dependenciesBlock.matchAll(/"([^"]+)"/gu)].map((match) => match[1]),
      });
    }
  }
  return packages;
}

function resolveDependency(packages, dependency) {
  const match = dependency.match(/^(.+?) ([^ ]+)(?: \((.+)\))?$/u);
  const name = match?.[1] ?? dependency;
  const version = match?.[2];
  const source = match?.[3];
  const candidates = packages.filter((pkg) => pkg.name === name &&
    (!version || pkg.version === version) && (!source || pkg.source === source));
  if (candidates.length !== 1) {
    throw new Error(`cannot resolve Cargo.lock dependency ${JSON.stringify(dependency)} (${candidates.length} matches)`);
  }
  return candidates[0];
}

function reachablePackages(packages, rootName) {
  const roots = packages.filter((pkg) => pkg.name === rootName);
  if (roots.length !== 1) {
    throw new Error(`expected one ${rootName} package in the core lock, found ${roots.length}`);
  }
  const visited = new Set();
  const pending = [roots[0]];
  while (pending.length) {
    const pkg = pending.pop();
    const key = `${pkg.name}\0${pkg.version}\0${pkg.source}`;
    if (visited.has(key)) continue;
    visited.add(key);
    for (const dependency of pkg.dependencies) pending.push(resolveDependency(packages, dependency));
  }
  return packages.filter((pkg) => visited.has(`${pkg.name}\0${pkg.version}\0${pkg.source}`));
}

try {
  const core = reachablePackages(packagesFromLock(coreLock), "zmanager-core");
  const desktop = packagesFromLock(desktopLock);
  const mismatches = [];
  for (const name of sharedPackages) {
    const coreVersions = [...new Set(core.filter((pkg) => pkg.name === name).map((pkg) => pkg.version))].sort();
    const desktopVersions = [...new Set(desktop.filter((pkg) => pkg.name === name).map((pkg) => pkg.version))].sort();
    if (coreVersions.length === 0) continue;
    // Local sibling checkouts can advance their manifests ahead of a sibling
    // lockfile. In that mode, require at least one shared resolved version;
    // snapshot and release builds must include every locked core version.
    const missingCoreVersion = localHeads
      ? !coreVersions.some((version) => desktopVersions.includes(version))
      : coreVersions.some((version) => !desktopVersions.includes(version));
    if (desktopVersions.length === 0 || missingCoreVersion) {
      mismatches.push(`${name}: core=[${coreVersions.join(",") || "missing"}], desktop=[${desktopVersions.join(",") || "missing"}]`);
    }
  }
  if (mismatches.length) {
    throw new Error(`shared lock versions differ:\n${mismatches.join("\n")}`);
  }
  console.log(`Shared package versions match across ${coreLock} and ${desktopLock}.`);
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
}
