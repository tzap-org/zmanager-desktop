param(
    [ValidateSet("staging", "prod")]
    [string]$Environment = "staging",
    [ValidateSet("local", "online")]
    [string]$Profile = "local",
    [string]$VcpkgRoot = "C:\vcpkg",
    [string]$PerlBin = "C:\Strawberry\perl\bin",
    [ValidateSet("Auto", "x64", "arm64")]
    [string]$Architecture = "Auto",
    [string]$Triplet = "",
    [string]$NodePath = "",
    [switch]$InstallClang,
    [switch]$Install,
    [switch]$BuildPortable,
    [switch]$BuildStoreMsix,
    [switch]$BuildLocalMsix,
    [switch]$InstallLocalMsix,
    [string]$StorePackageName = "",
    [string]$StorePublisher = "",
    [string]$StorePublisherDisplayName = "",
    [string]$InstallDir = "",
    [ValidateRange(30, 3600)]
    [int]$InstallerTimeoutSeconds = 300,
    [switch]$SkipShellRefresh
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path $PSScriptRoot -Parent
Set-Location $repoRoot
. (Join-Path $PSScriptRoot "windows-install-location.ps1")
. (Join-Path $PSScriptRoot "windows-package-artifact.ps1")

if ($Install) {
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "assert-windows-nsis-install-target.ps1")
    if ($LASTEXITCODE -ne 0) {
        throw "NSIS installation stopped because a Microsoft Store MSIX is installed."
    }
}

if ($InstallLocalMsix) {
    if ([Environment]::OSVersion.Version.Build -lt 22000) {
        throw "Unsigned MSIX installation requires Windows 11."
    }

    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "Installing an unsigned MSIX containing executable code requires an elevated terminal. Reopen Command Prompt or PowerShell as Administrator and run build.bat msix."
    }
}

# The frontend and Rust compiler both inherit these values. The frontend fixes
# the visible environment and the native command boundary rejects requests for
# a different environment after compilation.
$env:ZMANAGER_TZAP_BUILD_ENV = $Environment
$env:VITE_TZAP_BUILD_ENV = $Environment
$env:VITE_ZMANAGER_PROFILE = $Profile
$env:VITE_ENABLE_HOSTED_CAPABILITIES = if ($Profile -eq "online") { "true" } else { "false" }
if ($Environment -eq "staging") {
    $env:ZMANAGER_TZAP_SERVER_BASE_URL = "https://staging.tzap.org"
} else {
    Remove-Item Env:ZMANAGER_TZAP_SERVER_BASE_URL -ErrorAction SilentlyContinue
}
Write-Host "Build profile: $Profile"
Write-Host "Hosted account build environment: $Environment"

# Respect CARGO_TARGET_DIR so build artifacts land in a short path
# (avoids Windows MAX_PATH issues with deeply nested build outputs).
$cargoTargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $env:USERPROFILE ".zmbuild" }
$env:CARGO_TARGET_DIR = $cargoTargetDir
if (-not (Test-Path $cargoTargetDir)) {
    New-Item -ItemType Directory -Force -Path $cargoTargetDir | Out-Null
}

$resolvedArch = $Architecture
if ($resolvedArch -eq "Auto") {
    if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64" -or $env:PROCESSOR_ARCHITEW6432 -eq "ARM64" -or $env:PROCESSOR_IDENTIFIER -like "*ARM*") {
        $resolvedArch = "arm64"
    } else {
        $resolvedArch = "x64"
    }
}
$targetTriple = if ($resolvedArch -eq "arm64") { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }

if ($env:ZMANAGER_BUILD_NUMBER) {
    $buildNumber = $env:ZMANAGER_BUILD_NUMBER
} else {
    $buildNumber = (git rev-list --count HEAD 2>$null)
    if (-not $buildNumber) {
        $buildNumber = "1"
    }
}
$osLabel = "Windows"
$buildId = "${osLabel}-${resolvedArch}-${Profile}-${buildNumber}"
$env:ZMANAGER_BUILD_NUMBER = $buildNumber
$env:ZMANAGER_BUILD_ID = $buildId
Write-Host "Build: ${buildId}"

function Resolve-OptionalCommand {
    param([string[]]$Names)

    foreach ($name in $Names) {
        $command = Get-Command $name -ErrorAction SilentlyContinue
        if ($command) {
            return $command.Source
        }
    }

    return $null
}

function Resolve-NodePath {
    param([string]$RequestedNodePath)

    if (-not [string]::IsNullOrWhiteSpace($RequestedNodePath)) {
        if (-not (Test-Path $RequestedNodePath)) {
            throw "Node executable was not found: $RequestedNodePath"
        }
        $resolved = (Resolve-Path $RequestedNodePath).Path
        try {
            & $resolved --version *> $null
            return $resolved
        } catch {
            throw "Node executable could not be run: $resolved"
        }
    }

    $candidates = @()

    $commonNodePaths = @()
    if (-not [string]::IsNullOrWhiteSpace($env:ProgramFiles)) {
        $commonNodePaths += Join-Path $env:ProgramFiles "nodejs\node.exe"
    }
    if (-not [string]::IsNullOrWhiteSpace(${env:ProgramFiles(x86)})) {
        $commonNodePaths += Join-Path ${env:ProgramFiles(x86)} "nodejs\node.exe"
    }
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $commonNodePaths += Join-Path $env:LOCALAPPDATA "Programs\nodejs\node.exe"
    }
    if (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        $commonNodePaths += Join-Path $env:USERPROFILE ".cache\codex-runtimes\codex-primary-runtime\dependencies\node\bin\node.exe"
    }

    foreach ($commonNodePath in $commonNodePaths) {
        if ($commonNodePath -and (Test-Path $commonNodePath)) {
            $candidates += $commonNodePath
        }
    }

    $nodeCommand = Resolve-OptionalCommand -Names @("node.exe", "node")
    if ($nodeCommand) {
        $candidates += $nodeCommand
    }

    $seen = @{}
    foreach ($candidate in $candidates) {
        if ($seen.ContainsKey($candidate)) {
            continue
        }
        $seen[$candidate] = $true

        try {
            & $candidate --version *> $null
            return $candidate
        } catch {
            Write-Host "Skipping node candidate that could not run: $candidate"
        }
    }

    throw "node.exe was not found on PATH. Install Node.js, or pass -NodePath C:\path\to\node.exe."
}

function Resolve-NpmCommand {
    param([string]$ResolvedNodePath)

    $nodeDir = Split-Path $ResolvedNodePath -Parent
    foreach ($candidate in @((Join-Path $nodeDir "npm.cmd"), (Join-Path $nodeDir "npm"))) {
        if (Test-Path $candidate) {
            return $candidate
        }
    }

    return Resolve-OptionalCommand -Names @("npm.cmd", "npm")
}

function Get-ZManagerProcessesForExecutable {
    param([string]$ExecutablePath)

    if ([string]::IsNullOrWhiteSpace($ExecutablePath) -or -not (Test-Path -LiteralPath $ExecutablePath -PathType Leaf)) {
        return @()
    }

    $resolvedExecutable = (Resolve-Path -LiteralPath $ExecutablePath).Path
    return @(Get-Process -Name "zmanager-desktop" -ErrorAction SilentlyContinue | Where-Object {
        try {
            $_.Path -and ((Resolve-Path -LiteralPath $_.Path -ErrorAction SilentlyContinue).Path -ieq $resolvedExecutable)
        } catch {
            $false
        }
    })
}

function Assert-ZManagerExecutableIsNotRunning {
    param(
        [string]$ExecutablePath,
        [string]$Operation
    )

    $running = Get-ZManagerProcessesForExecutable -ExecutablePath $ExecutablePath

    if ($running) {
        $ids = ($running | ForEach-Object { "$($_.ProcessName)#$($_.Id)" }) -join ", "
        throw "Close running ZManager process(es) before $Operation; the executable is in use by: $ids"
    }
}

function Assert-ReleaseExecutableIsNotRunning {
    $releaseExe = Join-Path $cargoTargetDir "$targetTriple\release\zmanager-desktop.exe"
    if (-not (Test-Path -LiteralPath $releaseExe -PathType Leaf)) {
        $releaseExe = Join-Path $cargoTargetDir "release\zmanager-desktop.exe"
    }

    Assert-ZManagerExecutableIsNotRunning -ExecutablePath $releaseExe -Operation "building"
}

function Wait-ZManagerInstaller {
    param(
        [System.Diagnostics.Process]$Installer,
        [int]$TimeoutSeconds
    )

    $waitStarted = [System.Diagnostics.Stopwatch]::StartNew()
    while (-not $Installer.HasExited) {
        if ($Installer.WaitForExit(10000)) {
            break
        }

        $elapsedSeconds = [Math]::Floor($waitStarted.Elapsed.TotalSeconds)
        Write-Host "Installer still running... ${elapsedSeconds}s elapsed."
        if ($waitStarted.Elapsed.TotalSeconds -ge $TimeoutSeconds) {
            Stop-Process -Id $Installer.Id -Force -ErrorAction SilentlyContinue
            throw "Installer did not finish within $TimeoutSeconds seconds and was stopped. The installation may be incomplete; close ZManager and retry."
        }
    }

    $Installer.WaitForExit()
    return $Installer.ExitCode
}

function Install-NsisBuild {
    param(
        [string]$InstallerPath,
        [string]$RequestedInstallDir
    )

    $resolvedInstallDir = Resolve-ZManagerInstallDirectory -RequestedInstallDir $RequestedInstallDir
    $arguments = New-ZManagerNsisInstallArguments -InstallDirectory $resolvedInstallDir
    if ($resolvedInstallDir) {
        $installedExecutable = Join-Path $resolvedInstallDir "zmanager-desktop.exe"
        Assert-ZManagerExecutableIsNotRunning -ExecutablePath $installedExecutable -Operation "installing"
    }

    Write-Host "Installing built NSIS package: $InstallerPath"
    if ($resolvedInstallDir) {
        Write-Host "Install directory: $resolvedInstallDir"
    }

    $installer = Start-Process `
        -FilePath $InstallerPath `
        -ArgumentList $arguments `
        -PassThru `
        -WindowStyle Hidden
    $installerExitCode = Wait-ZManagerInstaller -Installer $installer -TimeoutSeconds $InstallerTimeoutSeconds
    if ($installerExitCode -ne 0) {
        throw "Installer failed with exit code $installerExitCode"
    }
    Write-Host "Install completed."
}

$resolvedNodePath = Resolve-NodePath -RequestedNodePath $NodePath
$npmCommand = Resolve-NpmCommand -ResolvedNodePath $resolvedNodePath
$tauriCli = Join-Path $repoRoot "node_modules\@tauri-apps\cli\tauri.js"
$resolvedNodeDir = Split-Path $resolvedNodePath -Parent
$env:PATH = "$resolvedNodeDir;" + $env:PATH

# Target triple is resolved at the top of the script

if (-not (Test-Path $tauriCli)) {
    throw "Tauri CLI was not found under node_modules. Run npm install before building."
}

Assert-ReleaseExecutableIsNotRunning

$shellExtensionBuild = Join-Path $PSScriptRoot "build-windows-shell-extension.ps1"
& powershell -ExecutionPolicy Bypass -File $shellExtensionBuild -Architecture $Architecture
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
$shellExtensionArtifact = Join-Path $repoRoot "target\windows-shell-extension\zmanager-shell-extension.dll"
if (-not (Test-Path -LiteralPath $shellExtensionArtifact)) {
    throw "Windows shell extension artifact was not produced: $shellExtensionArtifact"
}
$shellExtensionArtifactTime = (Get-Item -LiteralPath $shellExtensionArtifact).LastWriteTimeUtc
$shellExtensionSources = @(
    (Join-Path $repoRoot "native\windows-shell-extension\src\lib.rs"),
    (Join-Path $repoRoot "native\windows-shell-extension\src\generated.rs"),
    (Join-Path $repoRoot "native\windows-shell-extension\Cargo.toml"),
    (Join-Path $repoRoot "crates\zmanager-shell-contract\src\lib.rs")
)
$latestShellExtensionSourceTime = ($shellExtensionSources | ForEach-Object { (Get-Item -LiteralPath $_).LastWriteTimeUtc } | Measure-Object -Maximum).Maximum
if ($shellExtensionArtifactTime -lt $latestShellExtensionSourceTime) {
    throw "Windows shell extension artifact is stale; refusing to package an installer with an older context-menu DLL."
}
$shellIntegrationTest = Join-Path $PSScriptRoot "test-windows-shell-integration.ps1"
& powershell -ExecutionPolicy Bypass -File $shellIntegrationTest
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
$installLocationTest = Join-Path $PSScriptRoot "test-windows-install-location.ps1"
& powershell -NoProfile -ExecutionPolicy Bypass -File $installLocationTest
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
$packageArtifactTest = Join-Path $PSScriptRoot "test-windows-package-artifact.ps1"
& powershell -NoProfile -ExecutionPolicy Bypass -File $packageArtifactTest
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

if ($npmCommand) {
    $runCommand = if ($Profile -eq "online") {
        "& '$resolvedNodePath' '$tauriCli' build --target $targetTriple -- --no-default-features --features online-profile"
    } else {
        "& '$resolvedNodePath' '$tauriCli' build --target $targetTriple -- --no-default-features"
    }
} else {
    $shimDir = Join-Path $env:TEMP "zmanager-desktop-build-shims"
    New-Item -ItemType Directory -Force -Path $shimDir | Out-Null

    $npmShim = Join-Path $shimDir "npm.cmd"
    $typescriptCli = Join-Path $repoRoot "node_modules\typescript\bin\tsc"
    $viteCli = Join-Path $repoRoot "node_modules\vite\bin\vite.js"

    if (-not (Test-Path $typescriptCli)) {
        throw "TypeScript CLI was not found under node_modules. Run npm install before building."
    }
    if (-not (Test-Path $viteCli)) {
        throw "Vite CLI was not found under node_modules. Run npm install before building."
    }

    @"
@echo off
if "%~1"=="run" if "%~2"=="build" (
  "$resolvedNodePath" "$typescriptCli" --noEmit
  if errorlevel 1 exit /b %errorlevel%
  "$resolvedNodePath" "$viteCli" build
  exit /b %errorlevel%
)
echo This temporary npm shim only supports npm run build for the Tauri beforeBuildCommand.
exit /b 1
"@ | Set-Content -Path $npmShim -Encoding ASCII

    $env:PATH = "$shimDir;" + $env:PATH
    Write-Host "npm was not found; using local Node and a temporary npm run build shim."
    $runCommand = if ($Profile -eq "online") {
        "& '$resolvedNodePath' '$tauriCli' build --target $targetTriple -- --no-default-features --features online-profile"
    } else {
        "& '$resolvedNodePath' '$tauriCli' build --target $targetTriple -- --no-default-features"
    }
}

& (Join-Path $PSScriptRoot "setup-windows-static-env.ps1") `
    -VcpkgRoot $VcpkgRoot `
    -PerlBin $PerlBin `
    -Architecture $Architecture `
    -Triplet $Triplet `
    -InstallClang:$InstallClang `
    -Run $runCommand

$buildExitCode = $LASTEXITCODE
if ($buildExitCode -ne 0) {
    exit $buildExitCode
}

if ($BuildPortable) {
    $packageJson = Get-Content (Join-Path $repoRoot "package.json") -Raw | ConvertFrom-Json
    $variant = if ($Profile -eq "online") { "full-" } else { "" }
    $portableOutput = Join-Path $repoRoot "target\windows-portable\zmanager-desktop-$variant$($packageJson.version)-windows-$resolvedArch-portable.zip"
    $portableScript = Join-Path $PSScriptRoot "package-windows-portable.ps1"
    $executable = Join-Path $cargoTargetDir "$targetTriple\release\zmanager-desktop.exe"
    $shellExtension = Join-Path $repoRoot "target\windows-shell-extension\zmanager-shell-extension.dll"
    & $portableScript `
        -Architecture $resolvedArch `
        -Executable $executable `
        -ShellExtension $shellExtension `
        -Output $portableOutput
    if ($LASTEXITCODE -ne 0) {
        throw "Portable Windows ZIP packaging failed with exit code $LASTEXITCODE."
    }
}

if ($BuildStoreMsix) {
    if ([string]::IsNullOrWhiteSpace($StorePackageName) -or
        [string]::IsNullOrWhiteSpace($StorePublisher) -or
        [string]::IsNullOrWhiteSpace($StorePublisherDisplayName)) {
        throw "-BuildStoreMsix requires -StorePackageName, -StorePublisher, and -StorePublisherDisplayName from Partner Center."
    }

    $msixScript = Join-Path $PSScriptRoot "package-windows-msix.ps1"
    & $msixScript `
        -CargoTargetDir $cargoTargetDir `
        -Architecture $resolvedArch `
        -PackageName $StorePackageName `
        -Publisher $StorePublisher `
        -PublisherDisplayName $StorePublisherDisplayName
    if ($LASTEXITCODE -ne 0) {
        throw "Microsoft Store MSIX packaging failed with exit code $LASTEXITCODE."
    }
}

if ($BuildLocalMsix -or $InstallLocalMsix) {
    $msixScript = Join-Path $PSScriptRoot "package-windows-msix.ps1"
    & $msixScript `
        -CargoTargetDir $cargoTargetDir `
        -Architecture $resolvedArch `
        -PackageName "ZManager.LocalDev" `
        -Publisher "CN=ZManager Local Development" `
        -PublisherDisplayName "ZManager Local Development" `
        -LocalUnsigned
    if ($LASTEXITCODE -ne 0) {
        throw "Local development MSIX packaging failed with exit code $LASTEXITCODE."
    }

    if ($InstallLocalMsix) {
        $tauriConfig = Get-Content (Join-Path $repoRoot "src-tauri\tauri.conf.json") -Raw | ConvertFrom-Json
        $packagePath = Join-Path $repoRoot "target\msix\$resolvedArch\zmanager-desktop-$($tauriConfig.version)-windows-$resolvedArch-local-unsigned.msix"
        if (-not (Test-Path -LiteralPath $packagePath -PathType Leaf)) {
            throw "Local MSIX package was not found: $packagePath"
        }

        Write-Host "Installing unsigned local development MSIX: $packagePath"
        Add-AppxPackage -Path $packagePath -AllowUnsigned
    }
}

if ($Install) {
    $tauriConfig = Get-Content (Join-Path $repoRoot "src-tauri\tauri.conf.json") | ConvertFrom-Json
    $installerPath = Resolve-ZManagerNsisInstaller `
        -CargoTargetDir $cargoTargetDir `
        -Architecture $resolvedArch `
        -ProductName $tauriConfig.productName `
        -ProductVersion $tauriConfig.version
    Install-NsisBuild -InstallerPath $installerPath -RequestedInstallDir $InstallDir

    # Verify COM activation from this process without restarting the developer's
    # Explorer session. The live shell picks up compatible handler updates when
    # it next starts naturally.
    if (-not $SkipShellRefresh) {
        $shellRefresh = Join-Path $PSScriptRoot "refresh-windows-shell-extension.ps1"
        & powershell -NoProfile -ExecutionPolicy Bypass -File $shellRefresh -SkipRestart
        if ($LASTEXITCODE -ne 0) {
            throw "The installed Windows shell extension failed verification with exit code $LASTEXITCODE."
        }
    }
}

exit 0
