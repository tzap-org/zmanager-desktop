import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const semverPattern = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?(?:\+([0-9A-Za-z.-]+))?$/;

export function toFedoraRpmMetadata(version, buildRevision) {
  const match = semverPattern.exec(version);
  if (!match) {
    throw new Error(`Invalid product version for RPM packaging: ${version}`);
  }

  const [, major, minor, patch, prerelease] = match;
  const rpmVersion = `${major}.${minor}.${patch}`;
  if (!prerelease) return { version: rpmVersion, release: "1" };

  const revision = Number(buildRevision);
  if (!Number.isSafeInteger(revision) || revision < 1) {
    throw new Error(`Invalid RPM package build revision: ${buildRevision}`);
  }

  // Fedora encodes prereleases in Release as 0.N.<tag>; the final release uses
  // Release 1. Convert SemVer's prerelease separators to RPM-safe separators.
  const rpmPrerelease = prerelease.replaceAll("-", ".");
  return { version: rpmVersion, release: `0.${revision}.${rpmPrerelease}` };
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  try {
    const metadata = toFedoraRpmMetadata(process.argv[2], process.argv[3]);
    process.stdout.write(`${JSON.stringify(metadata)}\n`);
  } catch (error) {
    console.error(error instanceof Error ? error.message : error);
    process.exit(1);
  }
}
