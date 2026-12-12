import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const root = resolve(fileURLToPath(new URL("..", import.meta.url)));

test("macOS build bootstraps generated UniFFI Swift sources before Cargo", () => {
  const build = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");
  const sync = build.indexOf("scripts/sync-uniffi-swift-bindings.sh");
  const cargoTest = build.indexOf("(cd src-tauri && cargo test)");
  const tauriBuild = build.indexOf("npm run tauri");

  assert.notEqual(sync, -1, "macOS build must sync UniFFI Swift sources");
  assert.ok(cargoTest === -1 || sync < cargoTest, "sync must precede macOS Cargo tests");
  assert.ok(sync < tauriBuild, "sync must precede the Tauri macOS build");
});

test("macOS build pins native libraries to the supported deployment target", () => {
  const build = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");
  const deploymentTarget = build.indexOf("export MACOSX_DEPLOYMENT_TARGET=14.0");
  const opensslSetup = build.indexOf('zmanager_configure_pinned_openssl "$rust_triple"');

  assert.notEqual(deploymentTarget, -1, "OpenSSL and native tools must use the app's macOS 14 minimum");
  assert.ok(deploymentTarget < opensslSetup, "deployment target must be set before provisioning pinned OpenSSL");
});

test("macOS build falls back to ad-hoc signing when the runner has no identities", () => {
  const build = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");

  assert.match(build, /grep -F 'Apple Development:'[^\n]+\|\| true/);
  assert.match(build, /grep -F 'Apple Distribution:'[^\n]+\|\| true/);
  assert.match(build, /codesign_identity="\$\{codesign_identity:--\}"/);
});

test("macOS package CI syncs UniFFI Swift sources before Cargo validation", () => {
  const workflow = readFileSync(resolve(root, ".github/workflows/package.yml"), "utf8");
  const sync = workflow.indexOf("scripts/sync-uniffi-swift-bindings.sh");
  const cargo = workflow.indexOf("cargo clippy");

  assert.notEqual(sync, -1, "package CI must sync UniFFI Swift sources");
  assert.ok(sync < cargo, "package CI sync must precede Cargo validation");
});

test("macOS CI avoids Homebrew source builds for tools already on the runner", () => {
  for (const workflowName of ["package.yml", "release.yml"]) {
    const workflow = readFileSync(resolve(root, ".github/workflows", workflowName), "utf8");
    const brewInstallLines = workflow.split("\n").filter((line) => line.includes("brew install"));

    assert.equal(brewInstallLines.length, 0, `${workflowName} should use the macOS runner's preinstalled build tools`);
  }

  const appStoreWorkflow = readFileSync(resolve(root, ".github/workflows/macos-app-store.yml"), "utf8");
  const appStoreBrewInstallLines = appStoreWorkflow.split("\n").filter((line) => line.includes("brew install"));
  assert.deepEqual(appStoreBrewInstallLines.map((line) => line.trim()), ["brew install openssl@3"]);

  for (const scriptName of [
    "characterize-macos-finder-action.sh",
    "run-macos-comprehensive-e2e.sh",
    "test-macos-installed-protocol.sh",
  ]) {
    const script = readFileSync(resolve(root, "scripts", scriptName), "utf8");
    assert.doesNotMatch(script, /\brg\s+-/, `${scriptName} should use macOS's system grep`);
  }

  const buildScript = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");
  assert.match(buildScript, /if ! command -v cmake .*\n\s+brew install cmake/s);
  assert.doesNotMatch(buildScript, /brew install cmake lz4 xz/);
});

test("macOS release CI syncs UniFFI Swift sources before Cargo validation", () => {
  const workflow = readFileSync(resolve(root, ".github/workflows/release.yml"), "utf8");
  const sync = workflow.indexOf("scripts/sync-uniffi-swift-bindings.sh");
  const cargo = workflow.indexOf("cargo clippy");

  assert.notEqual(sync, -1, "release CI must sync UniFFI Swift sources");
  assert.ok(sync < cargo, "release CI sync must precede Cargo validation");
});

test("macOS release signing derives its team from configured credentials", () => {
  const workflow = readFileSync(resolve(root, ".github/workflows/release.yml"), "utf8");
  const releaseGate = readFileSync(resolve(root, "scripts/release-gate-macos.sh"), "utf8");

  assert.match(workflow, /team_id=\$\(sed -n/);
  assert.match(workflow, /configured Developer ID identity does not include a Team ID/);
  assert.match(workflow, /echo "ZMANAGER_TEAM_ID=\$team_id"/);
  assert.doesNotMatch(workflow, /9PMA523YY4/);
  assert.match(releaseGate, /expected_team_id=\$\{ZMANAGER_TEAM_ID:-\$actual_team_id\}/);
  assert.doesNotMatch(releaseGate, /TeamIdentifier=9PMA523YY4/);
});

test("macOS linkers include SystemConfiguration for system proxy support", () => {
  const rustBuild = readFileSync(resolve(root, "src-tauri/build.rs"), "utf8");
  const nativeBuild = readFileSync(resolve(root, "scripts/build-macos-native-targets.sh"), "utf8");

  assert.match(
    rustBuild,
    /cargo:rustc-link-lib=framework=SystemConfiguration/,
    "Tauri's macOS final link must include SystemConfiguration",
  );
  assert.match(
    nativeBuild,
    /-framework CoreFoundation -framework Security -framework SystemConfiguration/,
    "UniFFI extension linkers must include SystemConfiguration",
  );
});

test("macOS native FFI targets include hosted TZAP metadata support", () => {
  const nativeBuild = readFileSync(resolve(root, "scripts/build-macos-native-targets.sh"), "utf8");
  assert.match(nativeBuild, /cargo build --release --features tzap-online --target/);
  assert.match(nativeBuild, /if \[\[ "\$\{ZMANAGER_BUILD_MODE:-local\}" == release \]\]; then\s+ffi_manifest_args\+=\(--locked\)/);
  assert.match(nativeBuild, /ffi_manifest_args=\(--manifest-path "\$uniffi_manifest"\)/);
  assert.match(nativeBuild, /if \[\[ "\$\{ZMANAGER_BUILD_MODE:-local\}" == release \]\]; then[\s\S]*?CARGO_NET_GIT_FETCH_WITH_CLI=true CARGO_TARGET_DIR="\$uniffi_target" \\\s+cargo build --release --features tzap-online --target "\$rust_triple" \\\s+"\$\{ffi_manifest_args\[@\]\}"/);
  assert.match(nativeBuild, /else\s+# Local and snapshot builds keep using the sibling's development Cargo config\.\s+\(cd "\$sibling_zmanager" && \\\s+CARGO_TARGET_DIR="\$uniffi_target" cargo build --release --features tzap-online --target "\$rust_triple"/);
});

test("macOS artifact packaging reports and validates every post-build boundary", () => {
  const build = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");

  assert.match(build, /run_packaging_step "stage application" ditto/);
  assert.match(build, /run_packaging_step "create ZIP" ditto/);
  assert.match(build, /run_packaging_step "stage application for DMG" ditto/);
  assert.match(build, /run_packaging_step "create DMG" hdiutil/);
  assert.match(build, /Staged macOS application is incomplete/);
  assert.match(build, /macOS ZIP was not created/);
  assert.match(build, /macOS DMG was not created/);
});

test("macOS application bundles claim both native URL schemes", () => {
  const prepare = readFileSync(resolve(root, "scripts/prepare-macos-self-contained-app.sh"), "utf8");
  const releaseGate = readFileSync(resolve(root, "scripts/release-gate-macos.sh"), "utf8");
  assert.match(prepare, /CFBundleURLSchemes.*\["zmanager", "tzap"\]/s);
  assert.match(releaseGate, /CFBundleURLSchemes.*\["zmanager", "tzap"\]/s);
});

test("App Store packages install ZManager.app and keep a versioned artifact filename", () => {
  const build = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");

  assert.match(build, /app_store_staged_app="\$stage_dir\/app-store\/ZManager\.app"/);
  assert.match(build, /if \[\[ \$distribution_kind == app-store \]\]; then\s+(?:#[^\n]*\n\s+)?staged_app="\$app_store_staged_app"\s+fi/);
  assert.match(build, /artifact_base="\$\{artifact_product\}-\$\{version\}-macos-\$\{architecture\}"/);
  assert.match(build, /pkg_artifact="\$stage_dir\/\$artifact_base\.pkg"/);
  assert.match(build, /--component "\$staged_app" \/Applications "\$pkg_artifact"/);
  assert.match(build, /ditto "\$staged_app" "\$image_root\/ZManager\.app"/);
});

test("App Store signing embeds matching application identifiers in every provisioned bundle", () => {
  const prepare = readFileSync(resolve(root, "scripts/prepare-macos-self-contained-app.sh"), "utf8");
  const verify = readFileSync(resolve(root, "scripts/verify-macos-app-store-bundle.py"), "utf8");
  const workflow = readFileSync(resolve(root, ".github/workflows/macos-app-store.yml"), "utf8");

  assert.match(prepare, /entitlements\["com\.apple\.application-identifier"\] = f"\{team_id\}\.\{identifier\}"/);
  assert.match(prepare, /entitlements\["com\.apple\.developer\.team-identifier"\] = team_id/);
  assert.match(verify, /Code signature application identifier does not match/);
  assert.match(verify, /Code signature team entitlement does not match/);
  assert.match(workflow, /Cannot be used with TestFlight/);
});

test("App Store CI can build a TestFlight package for staging", () => {
  const workflow = readFileSync(resolve(root, ".github/workflows/macos-app-store.yml"), "utf8");
  assert.match(workflow, /tzap_environment:\s+description:[^\n]+\s+required: true\s+type: choice\s+options:\s+- staging\s+- prod/);
  assert.match(workflow, /ZMANAGER_TZAP_BUILD_ENV: \$\{\{ inputs\.tzap_environment \|\| 'prod' \}\}/);
  assert.match(workflow, /staging\)\s+echo "ZMANAGER_TZAP_SERVER_BASE_URL=https:\/\/staging\.tzap\.org" >> "\$GITHUB_ENV"/);
  assert.ok(workflow.indexOf("Configure TZAP environment") < workflow.indexOf("Build signed App Store package"));
});

test("App Store packaging strips quarantine before signing and checks it before creating the package", () => {
  const prepare = readFileSync(resolve(root, "scripts/prepare-macos-self-contained-app.sh"), "utf8");
  const build = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");
  const cleanup = prepare.indexOf('/usr/bin/xattr -r -s -d com.apple.quarantine "$app"');
  const verify = build.indexOf("scripts/verify-macos-app-store-bundle.py");
  const packageApp = build.indexOf("productbuild --sign");

  assert.ok(cleanup >= 0);
  assert.ok(cleanup < prepare.indexOf('codesign --force'));
  assert.ok(verify >= 0 && verify < packageApp);
});

test("release packaging scripts verify Rust in the release profile and stage Linux test inputs", () => {
  assert.match(readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8"), /cargo test --release\)/);
  const linuxVerification = readFileSync(resolve(root, "scripts/verify-linux-build.sh"), "utf8");
  assert.match(linuxVerification, /export ZMANAGER_TZAP_BUILD_ENV=staging/);
  assert.match(linuxVerification, /export ZMANAGER_TZAP_SERVER_BASE_URL=https:\/\/staging\.tzap\.org/);
  assert.match(linuxVerification, /export VITE_TZAP_BUILD_ENV=staging/);
  assert.match(linuxVerification, /npm run test:frontend/);
  assert.match(linuxVerification, /cargo fmt --check/);
  assert.match(linuxVerification, /cargo clippy --release --all-targets --all-features/);
  assert.match(linuxVerification, /cargo test --release/);
  for (const scriptPath of ["scripts/build-linux-ubuntu-deb.sh", "scripts/build-linux-fedora-rpm.sh"]) {
    assert.match(readFileSync(resolve(root, scriptPath), "utf8"), /if \(\(!skip_tests\)\); then\s+bash scripts\/verify-linux-build\.sh/);
  }
});

test("ordinary application startup never rewrites operating-system shell registration", () => {
  const main = readFileSync(resolve(root, "src-tauri/src/main.rs"), "utf8");
  const setupStart = main.indexOf(".setup(");
  const setupEnd = main.indexOf(".on_window_event", setupStart);

  assert.notEqual(setupStart, -1, "Tauri setup block must be present");
  assert.notEqual(setupEnd, -1, "Tauri setup block must have a detectable end");
  assert.doesNotMatch(
    main.slice(setupStart, setupEnd),
    /ensure_macos_registration|register_macos_bundle_after_install/,
    "normal app launch must observe shell integration without registering it",
  );

  const windowsInstaller = readFileSync(
    resolve(root, "packaging/windows/nsis-context-menu.nsh"),
    "utf8",
  );
  const linuxInstaller = readFileSync(
    resolve(root, "packaging/linux/postinstall.sh"),
    "utf8",
  );
  assert.match(windowsInstaller, /!macro NSIS_HOOK_POSTINSTALL/);
  assert.match(linuxInstaller, /update-mime-database/);
  assert.match(linuxInstaller, /reload_nautilus_extensions/);
});

test("macOS application provides a headless postinstall launch that registers nothing itself", () => {
  const main = readFileSync(resolve(root, "src-tauri/src/main.rs"), "utf8");
  // PlugInKit registers an appex only after its parent app has been run on the
  // Mac, so the install step needs a way to run the app once without UI.
  assert.match(main, /--postinstall/);
  assert.match(main, /postinstall_diagnostic_log_directory/);
  assert.match(main, /wait_for_app_group/);
  // That launch exists to BE a first run, not to issue registration commands.
  // pluginkit edits are reverted by the next discovery pass; LaunchServices is
  // driven from the install script, which knows every path the build produced.
  const executableMain = main
    .split("\n")
    .filter((line) => !line.trim().startsWith("//"))
    .join("\n");
  assert.doesNotMatch(executableMain, /pluginkit|lsregister|register_macos_bundle_after_install/);
});

test("macOS installation registers exactly one extension provider", () => {
  const build = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");
  assert.match(build, /ditto "\$staged_app" "\$temporary"/);
  assert.match(build, /codesign --verify --deep --strict "\$destination"/);
  assert.match(build, /ZMANAGER_APP_GROUP_IDENTIFIER="\$team_id\.\$app_group_name"/);
  assert.match(build, /A team-matched macOS signing identity is required to install ZManager/);
  assert.doesNotMatch(build, /local_development_codesign_identity|8014C7D557DE28E3C52971362BA18A3CCC28A723/);

  // Retire the build's intermediate bundles before force-registering the
  // installed one. LaunchServices indexes apps from almost any location, and a
  // second registered bundle carrying the extensions is what produces duplicate
  // Finder context-menu entries.
  assert.match(build, /unregister_launch_services_path "\$stale_bundle"/);
  const cleanupPasses = [...build.matchAll(/for stale_bundle in ([\s\S]*?); do/g)];
  assert.equal(cleanupPasses.length, 2);
  for (const [, candidates] of cleanupPasses) {
    assert.ok(candidates.includes('"$app_store_staged_app"'));
  }
  assert.match(build, /rm -rf "\$application"[\s\S]*?unregister_launch_services_path "\$application"/);
  assert.match(build, /"\$lsregister" -f "\$destination"/);

  // Run the installed app once so PlugInKit discovers its appexes.
  assert.match(build, /open -n -W -a "\$destination" --args --postinstall/);

  // And prove the end state rather than assuming it.
  assert.match(build, /verify-macos-extension-registration\.sh "\$destination"/);

  // pluginkit must never be used to register or enable a shipping build: its
  // edits are temporary and reverted by the next PlugInKit discovery pass, and
  // the enabled state is a user setting owned by System Settings.
  const executableBuild = build
    .split("\n")
    .filter((line) => !line.trim().startsWith("#"))
    .join("\n");
  assert.doesNotMatch(executableBuild, /pluginkit/);
  assert.doesNotMatch(executableBuild, /macos-register-bundle/);
});

test("macOS installation removes stale release-DMG LaunchServices entries", () => {
  const build = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");
  assert.match(build, /stale_release_image_app="\/Volumes\/ZManager\/ZManager\.app"/);
  assert.match(build, /unregister_launch_services_path "\$stale_release_image_app"/);
  assert.match(build, /registration_count=\$\("\$lsregister" -dump/);
  assert.match(build, /\(\(registration_count > 0\)\)/);
});

test("macOS registration verifier asserts a single provider without touching user state", () => {
  const verifier = readFileSync(resolve(root, "scripts/verify-macos-extension-registration.sh"), "utf8");
  assert.match(verifier, /Expected exactly one LaunchServices registration/);
  assert.match(verifier, /without de-duplicating paths/);
  assert.match(verifier, /More than one registered bundle carries the Finder Sync extension/);
  assert.match(verifier, /Finder integration bundle is ad-hoc signed/);
  // Read-only probes of pluginkit are fine; mutating registration or the user's
  // enabled/disabled choice is not.
  assert.doesNotMatch(verifier, /pluginkit"? +-(?:a|r|e)\b/);
  assert.doesNotMatch(verifier, /-e +use/);
});

test("macOS packaging prepares only the staged release bundle", () => {
  const build = readFileSync(resolve(root, "scripts/build-macos.sh"), "utf8");
  const stage = build.indexOf('run_packaging_step "stage application" ditto "$application" "$staged_app"');
  const prepare = build.indexOf('scripts/prepare-macos-self-contained-app.sh "$staged_app"');

  assert.ok(stage >= 0, "macOS build must stage the Tauri application");
  assert.ok(prepare > stage, "native extensions must be prepared only after staging");
  assert.doesNotMatch(build, /prepare-macos-self-contained-app\.sh "\$application"/);
});

test("macOS startup leaves registration alone and Finder repair only registers the canonical copy", () => {
  const macos = readFileSync(resolve(root, "src-tauri/src/platform/macos.rs"), "utf8");
  const repair = readFileSync(resolve(root, "src-tauri/src/platform/macos_finder.rs"), "utf8");
  const profileRefresh = readFileSync(resolve(root, "scripts/refresh-macos-development-profiles.sh"), "utf8");
  const helper = resolve(root, "scripts/macos-register-bundle.sh");
  const executableSource = macos
    .split("\n")
    .filter((line) => !line.trim().startsWith("//"))
    .join("\n");

  assert.doesNotMatch(executableSource, /\.args\(\[\s*["']-(?:a|r|f|u)["']/);
  assert.match(repair, /Command::new\(LSREGISTER\)\.arg\("-f"\)\.arg\(INSTALLED_APP\)/);
  assert.doesNotMatch(repair, /Command::new\(LSREGISTER\)\.arg\("-(?:u|kill|reset)"\)/);
  assert.doesNotMatch(profileRefresh, /lsregister|pluginkit/);
  assert.throws(() => readFileSync(helper, "utf8"), /ENOENT/);
});
