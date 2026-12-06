#!/usr/bin/env python3
"""Embed matching Mac App Store provisioning profiles in an app and extensions."""

from __future__ import annotations

import plistlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from macos_provisioning_profile import profile_application_identifier


def fail(message: str) -> None:
    raise SystemExit(message)


def bundle_identifier(bundle: Path) -> str:
    info_path = bundle / "Contents" / "Info.plist"
    try:
        with info_path.open("rb") as source:
            info = plistlib.load(source)
    except (OSError, plistlib.InvalidFileException) as error:
        fail(f"Cannot read bundle metadata at {info_path}: {error}")
    identifier = info.get("CFBundleIdentifier")
    if not isinstance(identifier, str) or not identifier:
        fail(f"Bundle has no CFBundleIdentifier: {bundle}")
    return identifier


def decoded_profile(path: Path, temporary_directory: Path) -> dict[str, object] | None:
    decoded = temporary_directory / f"{len(list(temporary_directory.iterdir()))}.plist"
    result = subprocess.run(
        ["/usr/bin/security", "cms", "-D", "-i", str(path), "-o", str(decoded)],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        return None
    try:
        with decoded.open("rb") as source:
            value = plistlib.load(source)
    except (OSError, plistlib.InvalidFileException):
        return None
    return value if isinstance(value, dict) else None


def main() -> None:
    if len(sys.argv) != 4:
        fail("usage: embed-macos-app-store-profiles.py APP_BUNDLE PROFILE_DIRECTORY TEAM_ID")

    app = Path(sys.argv[1]).resolve()
    profile_directory = Path(sys.argv[2]).resolve()
    team_id = sys.argv[3]
    if not app.is_dir() or not profile_directory.is_dir():
        fail("App bundle and provisioning profile directory must exist")

    profiles = sorted(
        path for path in profile_directory.iterdir()
        if path.is_file() and path.suffix in {".provisionprofile", ".mobileprovision"}
    )
    if not profiles:
        fail(f"No .provisionprofile or .mobileprovision files found in {profile_directory}")

    bundles = [app, *sorted((app / "Contents" / "PlugIns").glob("*.appex"))]
    if not bundles[1:]:
        fail("Expected embedded app extensions in the application bundle")

    with tempfile.TemporaryDirectory(prefix="zmanager-app-store-profiles-") as temporary:
        temporary_directory = Path(temporary)
        decoded_profiles = [
            (profile, decoded_profile(profile, temporary_directory))
            for profile in profiles
        ]

        for bundle in bundles:
            identifier = bundle_identifier(bundle)
            matches: list[Path] = []
            for profile_path, profile in decoded_profiles:
                if profile is None:
                    continue
                entitlements = profile.get("Entitlements", {})
                profile_app_id = (
                    profile_application_identifier(entitlements)
                    if isinstance(entitlements, dict)
                    else None
                )
                team_identifiers = profile.get("TeamIdentifier", [])
                if profile_app_id == f"{team_id}.{identifier}" and team_id in team_identifiers:
                    matches.append(profile_path)
            if len(matches) != 1:
                fail(
                    f"Expected one App Store profile for {identifier} in {profile_directory}; "
                    f"found {len(matches)}"
                )

            destination = bundle / "Contents" / "embedded.provisionprofile"
            shutil.copyfile(matches[0], destination)
            print(f"Embedded App Store provisioning profile for {identifier}")


if __name__ == "__main__":
    main()
