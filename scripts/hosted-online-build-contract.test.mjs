import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { test } from "node:test";

const repositoryRoot = resolve(import.meta.dirname, "..");

test("the product defaults to the local profile and exposes online explicitly", () => {
  const manifest = readFileSync(resolve(repositoryRoot, "src-tauri/Cargo.toml"), "utf8");
  const features = manifest.match(/\[features\]([\s\S]*?)(?:\n\[|$)/)?.[1] ?? "";

  assert.match(features, /default\s*=\s*\[\s*\]/, "the default Cargo feature set must be local");
  assert.match(features, /online-profile\s*=\s*\[[^\]]*"hosted-online"/, "the online profile must enable hosted-online");
});

test("the opener capability includes a scoped default URL permission", () => {
  const capability = JSON.parse(readFileSync(resolve(repositoryRoot, "src-tauri/capabilities/default.json"), "utf8"));
  const openUrlPermission = capability.permissions.find((permission) =>
    typeof permission === "string"
      ? permission === "opener:allow-open-url"
      : permission.identifier === "opener:allow-open-url",
  );
  assert.deepEqual(openUrlPermission, {
    identifier: "opener:allow-open-url",
    allow: [{
      url: "https://staging.tzap.org/*",
      app: "msedge.exe",
    }],
  }, "the app must authorize only the staging URL opened with Edge");
  const standaloneRunner = readFileSync(resolve(repositoryRoot, "scripts/test-windows-standalone-staging.ps1"), "utf8");
  assert.match(standaloneRunner, /VITE_ZMANAGER_GUI_TEST_BROWSER = "msedge\.exe"/u);
  assert.match(standaloneRunner, /\$env:PATH = "\$edgeDirectory;\$env:PATH"/u);
  assert.ok(capability.permissions.includes("opener:allow-default-urls"), "the app must allow the system browser URL scope");
});

test("Windows build entry points keep local E2E on staging and production explicit", () => {
  const batch = readFileSync(resolve(repositoryRoot, "scripts/build.bat"), "utf8");
  const staticBuild = readFileSync(resolve(repositoryRoot, "scripts/build-windows-static.ps1"), "utf8");
  const prepare = readFileSync(resolve(repositoryRoot, "scripts/prepare-windows-static-build.ps1"), "utf8");
  const packageWorkflow = readFileSync(resolve(repositoryRoot, ".github/workflows/package.yml"), "utf8");
  const standaloneRunner = readFileSync(resolve(repositoryRoot, "scripts/test-windows-standalone-staging.ps1"), "utf8");
  const packageManifest = JSON.parse(readFileSync(resolve(repositoryRoot, "package.json"), "utf8"));
  const standaloneDebugConfig = JSON.parse(readFileSync(resolve(repositoryRoot, "src-tauri/tauri.standalone-debug.conf.json"), "utf8"));
  const browserObserver = readFileSync(resolve(repositoryRoot, "scripts/observe-windows-default-browser.ps1"), "utf8");
  const protocolProbe = readFileSync(resolve(repositoryRoot, "scripts/test-windows-protocol-registration.ps1"), "utf8");
  const onlineSpec = readFileSync(resolve(repositoryRoot, "e2e/tauri/online-account.spec.ts"), "utf8");
  const wdioConfig = readFileSync(resolve(repositoryRoot, "wdio.conf.ts"), "utf8");
  const releaseDriver = readFileSync(resolve(repositoryRoot, "e2e/tauri/release-artifact-smoke.ts"), "utf8");
  const accountSource = readFileSync(resolve(repositoryRoot, "src-tauri/src/account.rs"), "utf8");
  const uiaDriver = readFileSync(resolve(repositoryRoot, "scripts/windows-uia-account-action.ps1"), "utf8");

  assert.match(batch, /if not defined BUILD_ENV set "BUILD_ENV=staging"/u);
  assert.match(batch, /if not defined PROFILE set "PROFILE=local"/u);
  assert.match(batch, /set "ZMANAGER_BUILD_MODE=local"/u);
  assert.match(batch, /ensure-sibling-repos\.ps1"[\s\S]*?prepare-windows-static-build\.ps1[\s\S]*?-InstallMissing -InstallNodeModules/u);
  assert.doesNotMatch(batch, /call npm install|call npm run generate:contracts/u);
  assert.match(batch, /-Environment "%BUILD_ENV%" -Profile "%PROFILE%"/u);
  assert.match(staticBuild, /ValidateSet\("local", "online"\)[\s\S]*?Profile = "local"/u);
  assert.match(staticBuild, /--no-default-features --features online-profile/u);
  assert.match(staticBuild, /ValidateSet\("staging", "prod"\)[\s\S]*?Environment = "staging"/u);
  assert.match(staticBuild, /VITE_TZAP_BUILD_ENV = \$Environment/u);
  assert.match(staticBuild, /ZMANAGER_TZAP_SERVER_BASE_URL = "https:\/\/staging\.tzap\.org"/u);
  assert.match(prepare, /ZMANAGER_TZAP_SERVER_BASE_URL = "https:\/\/staging\.tzap\.org"/u);
  assert.match(prepare, /ValidateSet\("staging", "prod"\)[\s\S]*?Environment = "staging"/u);
  assert.match(prepare, /-Environment \$Environment/u);
  assert.match(packageWorkflow, /Run staging Windows standalone E2E[\s\S]*?test-windows-standalone-staging\.ps1/u);
  assert.match(packageWorkflow, /Prepare Windows build environment[\s\S]*?-Environment staging/u);
  assert.match(packageWorkflow, /Prepare and build Windows package[\s\S]*?-Environment prod/u);
  assert.match(packageWorkflow, /staging Windows release-artifact smoke[\s\S]*?test-windows-standalone-staging\.ps1[\s\S]*?-ReleaseArtifact/u);
  assert.match(standaloneRunner, /tauri\.conf\.json/u);
  assert.match(standaloneRunner, /(?:--bundles nsis|"--bundles"[\s\S]*?"nsis")/u);
  assert.match(standaloneRunner, /ReleaseArtifact/u);
  assert.match(standaloneRunner, /tsx e2e\/tauri\/release-artifact-smoke\.ts/u);
  assert.match(standaloneRunner, /test:gui:run -- --spec e2e\/tauri\/online-account\.spec\.ts/u);
  assert.match(standaloneRunner, /tauri\.standalone-debug\.conf\.json/u);
  assert.match(standaloneRunner, /VITE_ENABLE_HOSTED_CERTIFICATE_SECTION = "true"/u);
  assert.match(standaloneRunner, /TZAP_E2E_HOSTED_LAUNCH_FILE/u);
  assert.ok(standaloneRunner.includes("require('node:os').tmpdir()"));
  assert.match(wdioConfig, /TZAP_E2E_HOSTED_LAUNCH_FILE/u);
  assert.match(accountSource, /capture_gui_test_hosted_launch/u);
  assert.match(accountSource, /temporary_roots[\s\S]*strip_prefix\(root\)/u);
  assert.match(standaloneRunner, /build-windows-shell-extension\.ps1[\s\S]*-Architecture \$resolvedArchitecture/u);
  assert.equal(standaloneDebugConfig.app.withGlobalTauri, true);
  assert.equal(standaloneDebugConfig.build.beforeBuildCommand, "npm run build:gui");
  assert.equal(packageManifest.scripts["build:gui"], "npm run check:generated-contracts && npm run check:types && vite build --mode gui && node scripts/check-quick-action-bundle.mjs");
  assert.match(standaloneRunner, /test-windows-protocol-registration\.ps1/u);
  assert.match(standaloneRunner, /uninstall\.exe/u);
  assert.match(standaloneRunner, /zmanager-diagnostics\.log/u);
  assert.match(standaloneRunner, /artifact-metadata\.json/u);
  assert.match(standaloneRunner, /function Remove-StandaloneArtifactDirectory/u);
  assert.match(standaloneRunner, /Remove-Item -LiteralPath \$Path -Recurse -Force -ErrorAction Stop/u);
  assert.match(standaloneRunner, /Could not fully remove standalone E2E artifacts after \$MaxAttempts attempts/u);
  assert.match(standaloneRunner, /Remove-StandaloneArtifactDirectory -Path \$artifactRoot/u);
  assert.doesNotMatch(standaloneRunner, /test-windows-protocol-registration\.ps1[\s\S]{0,200}\$LASTEXITCODE/u);
  assert.doesNotMatch(standaloneRunner, /tauri\.gui\.conf\.json/u);
  assert.match(browserObserver, /UIAutomationClient/u);
  assert.match(browserObserver, /ExpectedOrigin/u);
  assert.match(browserObserver, /baselineUrls/u);
  assert.match(browserObserver, /ObservedAtUnixMs/u);
  assert.match(browserObserver, /production_host_observed/u);
  assert.ok(
    browserObserver.indexOf("foreach ($value in Get-BrowserAddressValues)") < browserObserver.indexOf("Set-Content -LiteralPath $ReadyFile"),
    "the Windows browser observer must establish its baseline before signalling readiness",
  );
  assert.match(protocolProbe, /tzap\\shell\\open\\command/u);
  assert.match(onlineSpec, /countInstalledApplicationProcesses/u);
  assert.match(onlineSpec, /openRegisteredProtocol\(url\)/u);
  assert.match(onlineSpec, /callbackUrl\.pathname, "\/callback"/u);
  assert.doesNotMatch(onlineSpec, /spawn\(/u);
  assert.match(standaloneRunner, /onlineExitCode[\s\S]*release-artifact-smoke\.ts/u);
  assert.match(releaseDriver, /observeWindowsDefaultBrowserNavigation/u);
  assert.match(releaseDriver, /openRegisteredProtocol/u);
  assert.match(releaseDriver, /countWindowsInstalledApplicationProcesses/u);
  assert.match(releaseDriver, /warm callback must be forwarded to one installed application instance/u);
  assert.match(releaseDriver, /cold callback must leave one installed application instance/u);
  assert.match(releaseDriver, /captureHostedCallback/u);
  assert.match(releaseDriver, /AssertIdentityAbsent/u);
  assert.doesNotMatch(releaseDriver, /Retire|ConfirmRetire|AssertRetirementComplete/u);
  assert.match(releaseDriver, /TZAP_E2E_FORCE_SESSION_EXPIRED/u);
  assert.match(releaseDriver, /delete process\.env\.TZAP_E2E_FORCE_SESSION_EXPIRED[\s\S]*stopWindowsInstalledApplication\(appPath\)[\s\S]*startWindowsInstalledApplication\(appPath\)[\s\S]*signInThroughInstalledApplication/u);
  assert.match(releaseDriver, /windows-uia-account-action\.ps1/u);
  assert.doesNotMatch(releaseDriver, /account_complete_hosted_auth/u);
  assert.doesNotMatch(accountSource, /with_reqwest\(intermediate_cache, Some\(config\.hosted_account_base_url/u);
  assert.match(accountSource, /TzapOnlineIntermediateResolver::new\(intermediate_cache, Some\(config\.hosted_account_base_url/u);
  assert.match(uiaDriver, /UIAutomationClient/u);
  assert.doesNotMatch(uiaDriver, /Retire|ConfirmRetire|AssertRetirementComplete/u);
  assert.doesNotMatch(onlineSpec, /account_retire_device|Retire|ConfirmRetire/u);
  assert.doesNotMatch(accountSource, /account_retire_device|account_start_mfa_step_up|account_verify_mfa_step_up|hosted-revocation/u);
  assert.ok(
    releaseDriver.indexOf('assert.equal(observed.origin, "https://staging.tzap.org")') < releaseDriver.indexOf('mark("environmentSelection", "passed"'),
    "environment selection must only pass after the observed launch origin is validated",
  );
  assert.match(wdioConfig, /\[A-Za-z0-9_.~-\]\+=\)\[\^&\\s#\]/u);
});

test("Linux local package builds default to the staging service", () => {
  for (const scriptPath of ["scripts/build-linux-ubuntu-deb.sh", "scripts/build-linux-fedora-rpm.sh"]) {
    const script = readFileSync(resolve(repositoryRoot, scriptPath), "utf8");
    assert.match(script, /ZMANAGER_TZAP_BUILD_ENV="\$\{ZMANAGER_TZAP_BUILD_ENV:-staging\}"/u, `${scriptPath} must default to staging`);
    assert.match(script, /ZMANAGER_TZAP_SERVER_BASE_URL="\$\{ZMANAGER_TZAP_SERVER_BASE_URL:-https:\/\/staging\.tzap\.org\}"/u, `${scriptPath} must default to the staging service URL`);
  }
});

test("CI gates staging-only native GUI lanes and injects their credentials", () => {
  const packageWorkflow = readFileSync(resolve(repositoryRoot, ".github/workflows/package.yml"), "utf8");
  const linuxGuiRunner = readFileSync(resolve(repositoryRoot, "scripts/test-linux-gui.sh"), "utf8");
  const credentialCheck = readFileSync(resolve(repositoryRoot, "scripts/check-staging-e2e-credentials.mjs"), "utf8");
  const mainEntry = readFileSync(resolve(repositoryRoot, "src/main.ts"), "utf8");
  const wdioConfig = readFileSync(resolve(repositoryRoot, "wdio.conf.ts"), "utf8");
  const nativeSpecLoader = readFileSync(resolve(repositoryRoot, "e2e/tauri/all.spec.ts"), "utf8");

  assert.match(packageWorkflow, /name: Check staging E2E credentials[\s\S]*?id: staging_credentials[\s\S]*?TZAP_DESKTOP_STAGING_CLIENT_ID: \$\{\{ secrets\.TZAP_DESKTOP_STAGING_CLIENT_ID \}\}[\s\S]*?TZAP_E2E_USERNAME: \$\{\{ secrets\.TZAP_E2E_USERNAME \}\}[\s\S]*?TZAP_E2E_PASSWORD: \$\{\{ secrets\.TZAP_E2E_PASSWORD \}\}[\s\S]*?check-staging-e2e-credentials\.mjs/u);
  assert.match(packageWorkflow, /name: Run native macOS GUI tests[\s\S]*?if: matrix\.flavor == 'macos' && steps\.staging_credentials\.outputs\.configured == 'true'[\s\S]*?TZAP_E2E_STAGING_CALLBACK_ADAPTER: '1'[\s\S]*?TZAP_E2E_SKIP_ONLINE_ACCOUNT: \$\{\{ matrix\.arch == 'x86_64' && '1' \|\| '0' \}\}/u);
  assert.match(packageWorkflow, /name: Run native Linux GUI tests[\s\S]*?if: matrix\.flavor == 'linux-deb' && steps\.staging_credentials\.outputs\.configured == 'true'[\s\S]*?TZAP_E2E_STAGING_CALLBACK_ADAPTER: '1'/u);
  assert.match(credentialCheck, /configured=\$\{configured \? "true" : "false"\}/u);
  assert.match(credentialCheck, /missing repository secrets/u);
  assert.match(linuxGuiRunner, /export TZAP_E2E_ENV=staging/u);
  assert.match(linuxGuiRunner, /export VITE_TZAP_BUILD_ENV=staging/u);
  assert.match(linuxGuiRunner, /export ZMANAGER_TZAP_BUILD_ENV=staging/u);
  assert.match(linuxGuiRunner, /export ZMANAGER_TZAP_SERVER_BASE_URL=https:\/\/staging\.tzap\.org/u);
  assert.match(mainEntry, /if \(import\.meta\.env\.MODE === "gui"\) \{[\s\S]*?await import\("@wdio\/tauri-plugin"\)/u);
  assert.doesNotMatch(mainEntry, /MODE === "gui" && !disposableTaskSurface/u);
  assert.match(wdioConfig, /TZAP_E2E_STAGING_CALLBACK_ADAPTER: process\.env\.TZAP_E2E_STAGING_CALLBACK_ADAPTER/u);
  assert.match(nativeSpecLoader, /process\.env\.TZAP_E2E_SKIP_ONLINE_ACCOUNT !== "1"[\s\S]*?online-account\.spec\.ts/u);
});
