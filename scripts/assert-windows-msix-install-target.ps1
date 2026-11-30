$ErrorActionPreference = "Stop"

# The local MSIX has a different package identity and separate app state from
# NSIS. Do not install both side by side or register duplicate Explorer menus.
$nsisInstall = Get-ItemProperty -LiteralPath "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\zmanager-desktop" -ErrorAction SilentlyContinue
if (-not $nsisInstall) {
    exit 0
}

$installLocation = [string]$nsisInstall.InstallLocation
if (-not [string]::IsNullOrWhiteSpace($installLocation)) {
    $installLocation = $installLocation.Trim().Trim('"')
}
$installedExecutable = if (-not [string]::IsNullOrWhiteSpace($installLocation)) {
    Join-Path $installLocation "zmanager-desktop.exe"
} else {
    $null
}
if (-not $installedExecutable -or -not (Test-Path -LiteralPath $installedExecutable -PathType Leaf)) {
    # NSIS can leave its uninstall registry entry behind after the app files
    # have been removed. Treat that orphaned key as stale instead of blocking
    # the MSIX development install.
    Write-Host "Ignoring a stale NSIS uninstall entry; the registered app executable is absent."
    exit 0
}

Write-Host "An NSIS installation of ZManager is registered for this user:"
Write-Host "  Location: $($nsisInstall.InstallLocation)"
Write-Host ""
Write-Host "Uninstall ZManager from Windows Settings > Apps > Installed apps before installing the MSIX build."
Write-Host "The MSIX and NSIS builds have separate app state and Explorer registrations."
exit 1
