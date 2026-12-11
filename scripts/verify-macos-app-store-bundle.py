#!/usr/bin/env python3
"""Check quarantine metadata, sandbox entitlements, and App Store profiles."""

from __future__ import annotations

import plistlib
import subprocess
import sys
from pathlib import Path

from macos_provisioning_profile import profile_application_identifier


def fail(message: str) -> None:
    raise SystemExit(message)


def read_plist(path: Path) -> dict[str, object]:
    try:
        with path.open("rb") as source:
            result = plistlib.load(source)
    except (OSError, plistlib.InvalidFileException) as error:
        fail(f"Unable to read property list {path}: {error}")
    if not isinstance(result, dict):
        fail(f"Expected a property list dictionary: {path}")
    return result


def codesign_entitlements(bundle: Path) -> dict[str, object]:
    result = subprocess.run(
        ["/usr/bin/codesign", "-d", "--entitlements", ":-", str(bundle)],
        capture_output=True,
        check=False,
    )
    if result.returncode != 0:
        fail(f"Unable to read code-signing entitlements for {bundle}")
    try:
        value = plistlib.loads(result.stdout)
    except plistlib.InvalidFileException:
        fail(f"Code signature has no readable entitlements: {bundle}")
    if not isinstance(value, dict):
        fail(f"Code signature entitlements are not a dictionary: {bundle}")
    return value


def check_profile(bundle: Path, team_id: str) -> None:
    profile_path = bundle / "Contents" / "embedded.provisionprofile"
    if not profile_path.is_file():
        fail(f"Missing embedded App Store provisioning profile: {bundle}")
    result = subprocess.run(
        ["/usr/bin/security", "cms", "-D", "-i", str(profile_path)],
        capture_output=True,
        check=False,
    )
    if result.returncode != 0:
        fail(f"Invalid embedded provisioning profile: {bundle}")
    try:
        profile = plistlib.loads(result.stdout)
    except plistlib.InvalidFileException:
        fail(f"Invalid embedded provisioning profile: {bundle}")
    if not isinstance(profile, dict):
        fail(f"Invalid embedded provisioning profile: {bundle}")
    entitlements = profile.get("Entitlements", {})
    if not isinstance(entitlements, dict):
        fail(f"Invalid embedded provisioning profile entitlements: {bundle}")
    identifier = read_plist(bundle / "Contents" / "Info.plist").get("CFBundleIdentifier")
    expected_app_id = f"{team_id}.{identifier}"
    team_identifiers = profile.get("TeamIdentifier", [])
    if (
        not isinstance(team_identifiers, list)
        or team_id not in team_identifiers
        or profile_application_identifier(entitlements) != expected_app_id
    ):
        fail(f"Embedded provisioning profile does not match {identifier}")


def main() -> None:
    if len(sys.argv) not in (3, 4):
        fail("usage: verify-macos-app-store-bundle.py APP_BUNDLE TEAM_ID [--require-profiles]")
    app = Path(sys.argv[1]).resolve()
    team_id = sys.argv[2]
    require_profiles = len(sys.argv) == 4 and sys.argv[3] == "--require-profiles"
    if len(sys.argv) == 4 and not require_profiles:
        fail(f"Unknown option: {sys.argv[3]}")

    attributes = subprocess.run(
        ["/usr/bin/xattr", "-r", "-s", str(app)],
        capture_output=True,
        text=True,
        check=False,
    )
    if attributes.returncode != 0:
        fail(f"Unable to inspect App Store bundle attributes: {attributes.stderr.strip()}")
    for attribute in attributes.stdout.splitlines():
        if attribute == "com.apple.quarantine" or attribute.endswith(": com.apple.quarantine"):
            fail(f"App Store bundle contains quarantine metadata: {attribute}")

    signing = subprocess.run(
        ["/usr/bin/codesign", "--verify", "--deep", "--strict", str(app)],
        capture_output=True,
        check=False,
    )
    if signing.returncode != 0:
        fail(f"App Store app signature verification failed: {signing.stderr.decode(errors='replace').strip()}")

    bundles = {
        ".": app,
        "Contents/PlugIns/ZManagerFinderExtension.appex": app / "Contents/PlugIns/ZManagerFinderExtension.appex",
        "Contents/PlugIns/ZManagerQuickLookPreview.appex": app / "Contents/PlugIns/ZManagerQuickLookPreview.appex",
        "Contents/PlugIns/ZManagerQuickLookThumbnail.appex": app / "Contents/PlugIns/ZManagerQuickLookThumbnail.appex",
    }
    for relative, bundle in bundles.items():
        if not bundle.is_dir():
            fail(f"Missing App Store bundle target: {relative}")
        entitlements = codesign_entitlements(bundle)
        if entitlements.get("com.apple.security.app-sandbox") is not True:
            fail(f"App Sandbox is missing from {relative}")
        identifier = read_plist(bundle / "Contents" / "Info.plist").get("CFBundleIdentifier")
        expected_application_id = f"{team_id}.{identifier}"
        if entitlements.get("com.apple.application-identifier") != expected_application_id:
            fail(f"Code signature application identifier does not match {identifier}")
        if entitlements.get("com.apple.developer.team-identifier") != team_id:
            fail(f"Code signature team entitlement does not match {identifier}")
        details = subprocess.run(
            ["/usr/bin/codesign", "-d", "--verbose=4", str(bundle)],
            capture_output=True,
            text=True,
            check=False,
        )
        signature = details.stdout + details.stderr
        if f"TeamIdentifier={team_id}" not in signature:
            fail(f"Code signature team does not match {team_id}: {identifier}")
        if require_profiles:
            check_profile(bundle, team_id)

    main_entitlements = codesign_entitlements(app)
    groups = main_entitlements.get("com.apple.security.application-groups", [])
    if len(groups) != 1 or not str(groups[0]).startswith(team_id + "."):
        fail("Main app must have exactly one team-matched App Group entitlement")
    if main_entitlements.get("com.apple.security.files.user-selected.read-write") is not True:
        fail("Main app must be entitled to read and write user-selected files")
    if main_entitlements.get("com.apple.security.network.client") is not True:
        fail("Main app must be entitled to make outbound network connections")
    if main_entitlements.get("com.apple.security.network.server") is not True:
        fail("Main app must be entitled to accept local network connections")

    finder = codesign_entitlements(bundles["Contents/PlugIns/ZManagerFinderExtension.appex"])
    if finder.get("com.apple.security.application-groups") != groups:
        fail("Finder extension App Group does not match the main app")
    print("Mac App Store sandbox bundle checks passed")


if __name__ == "__main__":
    main()
