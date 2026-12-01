param(
    [Parameter(Mandatory = $true)]
    [string]$InstallerPath
)

$ErrorActionPreference = "Stop"
$archiveClsid = "{D5BA8F7A-BB17-4C40-BB7B-28E971B37288}"
$createClsid = "{5AF01874-4485-4FCF-B31A-37918614B6C5}"
$approvedPath = "HKLM:\Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Approved"
$integrationPath = "HKCU:\Software\ZManager\ShellIntegration"
$tempRoot = Join-Path $env:TEMP ("ZManagerOwnerGuardTest-" + [guid]::NewGuid().ToString("N"))
$installPath = Join-Path $tempRoot "installed"
$portablePath = Join-Path $tempRoot "portable"
$integrationBackup = Join-Path $tempRoot "shell-integration-before.reg"
$hadIntegrationBackup = $false
$ownsRegistryState = $false
New-Item -ItemType Directory -Force -Path $tempRoot | Out-Null

function Assert-CleanClassicRegistration {
    $paths = @(
        "HKCU:\Software\Classes\CLSID\$archiveClsid",
        "HKCU:\Software\Classes\CLSID\$createClsid",
        "HKCU:\Software\Classes\*\shellex\ContextMenuHandlers\ZManager",
        "HKCU:\Software\Classes\Directory\shellex\ContextMenuHandlers\ZManager",
        "HKCU:\Software\Classes\Folder\shellex\ContextMenuHandlers\ZManager",
        "HKCU:\Software\Classes\*\shell\ZManager",
        "HKCU:\Software\Classes\Directory\shell\ZManager",
        "HKCU:\Software\Classes\Directory\Background\shell\ZManager",
        "HKCU:\Software\Classes\ZManager.Desktop.ContextMenu.Archive",
        "HKCU:\Software\Classes\ZManager.Desktop.ContextMenu.CreateFile",
        "HKCU:\Software\Classes\ZManager.Desktop.ContextMenu.CreateBackground"
    )
    foreach ($path in $paths) {
        if (Test-Path -LiteralPath $path) {
            throw "Refusing to run while classic ZManager registration exists at $path"
        }
    }
}

function Invoke-TestInstaller {
    param([string]$Path, [string[]]$Arguments)
    $process = Start-Process -FilePath $Path -ArgumentList $Arguments -Wait -PassThru
    if ($process.ExitCode -ne 0) {
        throw "NSIS operation failed with exit code $($process.ExitCode): $Path"
    }
}

function Get-RegExportHash {
    param([string]$RegistryPath, [string]$ExportPath)
    $providerPath = $RegistryPath -replace "^HKCU\\", "HKCU:\"
    if (-not (Test-Path -LiteralPath $providerPath)) {
        return "<missing>"
    }
    & reg.exe export $RegistryPath $ExportPath /y | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "Could not export registry state for verification: $RegistryPath"
    }
    (Get-FileHash -LiteralPath $ExportPath -Algorithm SHA256).Hash
}

function Remove-TestRegistryState {
    $keys = @(
        "HKCU:\Software\Classes\CLSID\$archiveClsid",
        "HKCU:\Software\Classes\CLSID\$createClsid",
        "HKCU:\Software\Classes\*\shellex\ContextMenuHandlers\ZManager",
        "HKCU:\Software\Classes\Directory\shellex\ContextMenuHandlers\ZManager",
        "HKCU:\Software\Classes\Folder\shellex\ContextMenuHandlers\ZManager",
        "HKCU:\Software\Classes\*\shell\ZManager",
        "HKCU:\Software\Classes\Directory\shell\ZManager",
        "HKCU:\Software\Classes\Directory\Background\shell\ZManager",
        "HKCU:\Software\Classes\ZManager.Desktop.ContextMenu.Archive",
        "HKCU:\Software\Classes\ZManager.Desktop.ContextMenu.CreateFile",
        "HKCU:\Software\Classes\ZManager.Desktop.ContextMenu.CreateBackground",
        $integrationPath
    )
    foreach ($key in $keys) {
        Remove-Item -LiteralPath $key -Recurse -Force -ErrorAction SilentlyContinue
    }
}

$approvedBefore = @{}
foreach ($clsid in @($archiveClsid, $createClsid)) {
    $properties = Get-ItemProperty -LiteralPath $approvedPath -ErrorAction SilentlyContinue
    $property = if ($properties) { $properties.PSObject.Properties[$clsid] } else { $null }
    $approvedBefore[$clsid] = if ($property) { [string]$property.Value } else { $null }
}

try {
    if (-not (Test-Path -LiteralPath $InstallerPath -PathType Leaf)) {
        throw "NSIS installer was not found: $InstallerPath"
    }

    $integration = Get-ItemProperty -LiteralPath $integrationPath -ErrorAction SilentlyContinue
    if ($integration) {
        $values = @($integration.PSObject.Properties | Where-Object { $_.Name -notlike "PS*" })
        if ($values.Count -ne 2 -or
            $values.Name -notcontains "InstalledRequestVersion" -or
            $values.Name -notcontains "PendingLoadedRequestVersion" -or
            [int]$integration.InstalledRequestVersion -ne 1 -or
            [int]$integration.PendingLoadedRequestVersion -ne 1) {
            throw "The existing shell protocol state is not the expected v1 compatibility marker; refusing the installer lifecycle test."
        }
        & reg.exe export "HKCU\Software\ZManager\ShellIntegration" $integrationBackup /y | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "Could not snapshot the existing shell protocol state."
        }
        $hadIntegrationBackup = $true
    }

    Assert-CleanClassicRegistration
    $ownsRegistryState = $true

    Invoke-TestInstaller -Path $InstallerPath -Arguments @("/S", "/D=$installPath")
    $createInproc = "HKCU:\Software\Classes\CLSID\$createClsid\InprocServer32"
    $archiveInproc = "HKCU:\Software\Classes\CLSID\$archiveClsid\InprocServer32"
    $installedDll = Join-Path $installPath "zmanager-shell-extension.dll"
    foreach ($key in @($createInproc, $archiveInproc)) {
        if ((Get-Item -LiteralPath $key).GetValue("") -ne $installedDll) {
            throw "Fresh NSIS install did not own both root COM classes."
        }
    }

    $uninstaller = Join-Path $installPath "uninstall.exe"
    Invoke-TestInstaller -Path $uninstaller -Arguments @("/S")
    foreach ($key in @($createInproc, $archiveInproc)) {
        if (Test-Path -LiteralPath $key) {
            throw "Owner uninstall left its COM class registered: $key"
        }
    }
    Assert-CleanClassicRegistration

    Invoke-TestInstaller -Path $InstallerPath -Arguments @("/S", "/D=$installPath")
    New-Item -ItemType Directory -Path $portablePath | Out-Null
    Copy-Item -LiteralPath (Join-Path $installPath "zmanager-desktop.exe") -Destination $portablePath
    Copy-Item -LiteralPath $installedDll -Destination $portablePath
    $portableDll = Join-Path $portablePath "zmanager-shell-extension.dll"
    Set-ItemProperty -LiteralPath $integrationPath -Name "PreviousOwnerKind" -Value "portable"
    Set-ItemProperty -LiteralPath $integrationPath -Name "PreviousOwnerExecutable" -Value (Join-Path $portablePath "zmanager-desktop.exe")
    Set-ItemProperty -LiteralPath $integrationPath -Name "PreviousOwnerDll" -Value $portableDll
    New-ItemProperty -LiteralPath $integrationPath -Name "PreviousOwnerRequestVersion" -Value 1 -PropertyType DWord -Force | Out-Null

    # Model an explicit takeover recorded by the interactive installer: the
    # installer still owns the live registration and stores the portable copy
    # as its one-step fallback. Its uninstall must restore every menu surface.
    Invoke-TestInstaller -Path $uninstaller -Arguments @("/S")
    foreach ($key in @($createInproc, $archiveInproc)) {
        if ((Get-Item -LiteralPath $key).GetValue("") -ne $portableDll) {
            throw "Owner uninstall failed to restore the previous portable COM registration: $key"
        }
    }
    $restored = Get-ItemProperty -LiteralPath $integrationPath
    if ($restored.OwnerKind -ne "portable" -or
        $restored.OwnerExecutable -ne (Join-Path $portablePath "zmanager-desktop.exe") -or
        $restored.OwnerDll -ne $portableDll -or
        [int]$restored.OwnerRequestVersion -ne 1) {
        throw "Owner uninstall did not restore the prior portable-owner metadata."
    }
    $backgroundCommands = Get-ChildItem -LiteralPath "HKCU:\Software\Classes\ZManager.Desktop.ContextMenu.CreateBackground" -Recurse |
        ForEach-Object { Get-ItemProperty -LiteralPath $_.PSPath -ErrorAction SilentlyContinue } |
        ForEach-Object { $_.PSObject.Properties | Where-Object { $_.Name -notlike "PS*" } | ForEach-Object { [string]$_.Value } }
    if (-not ($backgroundCommands | Where-Object { $_ -like "*$portablePath*" })) {
        throw "Owner uninstall did not restore the portable executable path in folder-background commands."
    }

    # Reinstall silently while the portable copy owns the menu. The new NSIS
    # location must leave that owner unchanged, and its uninstaller must do the
    # same while removing only its own installed files.
    $portableOwnerHash = Get-RegExportHash -RegistryPath "HKCU\Software\ZManager\ShellIntegration" -ExportPath (Join-Path $tempRoot "portable-owner-before-install.reg")
    Invoke-TestInstaller -Path $InstallerPath -Arguments @("/S", "/D=$installPath")
    $portableOwnerAfterInstallHash = Get-RegExportHash -RegistryPath "HKCU\Software\ZManager\ShellIntegration" -ExportPath (Join-Path $tempRoot "portable-owner-after-install.reg")
    if ($portableOwnerAfterInstallHash -ne $portableOwnerHash) {
        throw "A silent non-owner NSIS install changed the portable owner's metadata or protocol state."
    }

    $registryKeys = @(
        "HKCU\Software\Classes\CLSID\$archiveClsid",
        "HKCU\Software\Classes\CLSID\$createClsid",
        "HKCU\Software\Classes\*\shellex\ContextMenuHandlers\ZManager",
        "HKCU\Software\Classes\Directory\shellex\ContextMenuHandlers\ZManager",
        "HKCU\Software\Classes\Folder\shellex\ContextMenuHandlers\ZManager",
        "HKCU\Software\Classes\*\shell\ZManager",
        "HKCU\Software\Classes\Directory\shell\ZManager",
        "HKCU\Software\Classes\Directory\Background\shell\ZManager",
        "HKCU\Software\Classes\ZManager.Desktop.ContextMenu.Archive",
        "HKCU\Software\Classes\ZManager.Desktop.ContextMenu.CreateFile",
        "HKCU\Software\Classes\ZManager.Desktop.ContextMenu.CreateBackground",
        "HKCU\Software\ZManager\ShellIntegration"
    )
    $before = @{}
    for ($index = 0; $index -lt $registryKeys.Count; $index++) {
        $before[$registryKeys[$index]] = Get-RegExportHash -RegistryPath $registryKeys[$index] -ExportPath (Join-Path $tempRoot "before-$index.reg")
    }

    Invoke-TestInstaller -Path $uninstaller -Arguments @("/S")
    for ($index = 0; $index -lt $registryKeys.Count; $index++) {
        $key = $registryKeys[$index]
        $after = Get-RegExportHash -RegistryPath $key -ExportPath (Join-Path $tempRoot "after-$index.reg")
        if ($after -ne $before[$key]) {
            throw "Non-owner NSIS uninstall changed shared registry state: $key"
        }
    }

    Write-Host "Windows NSIS fresh-owner, fallback-restore, and non-owner uninstall tests passed."
}
finally {
    if ($ownsRegistryState) {
        Remove-TestRegistryState
        if ($hadIntegrationBackup) {
            & reg.exe import $integrationBackup | Out-Null
            if ($LASTEXITCODE -ne 0) {
                throw "Could not restore the previous shell protocol state."
            }
        }
        foreach ($clsid in @($archiveClsid, $createClsid)) {
            if ($null -eq $approvedBefore[$clsid]) {
                $properties = Get-ItemProperty -LiteralPath $approvedPath -ErrorAction SilentlyContinue
                $property = if ($properties) { $properties.PSObject.Properties[$clsid] } else { $null }
                if ($property -and $property.Value -eq "ZManager Shell Extension") {
                    Remove-ItemProperty -LiteralPath $approvedPath -Name $clsid -ErrorAction SilentlyContinue
                }
            }
        }
    }
    if (Test-Path -LiteralPath (Join-Path $installPath "uninstall.exe")) {
        try { Invoke-TestInstaller -Path (Join-Path $installPath "uninstall.exe") -Arguments @("/S") } catch { }
    }
    Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
}
