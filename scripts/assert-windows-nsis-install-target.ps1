$ErrorActionPreference = "Stop"

# MSIX and NSIS installs have separate app state and Explorer
# registrations. Do not silently create a second ZManager installation.
$msixPackages = @(
    Get-AppxPackage -Name "tzap.ZManager" -ErrorAction SilentlyContinue
    Get-AppxPackage -Name "ZManager.LocalDev" -ErrorAction SilentlyContinue
)
if (-not $msixPackages) {
    exit 0
}

Write-Host "An MSIX installation of ZManager is installed for this user:"
foreach ($package in $msixPackages) {
    Write-Host "  Package: $($package.PackageFullName)"
    Write-Host "  Location: $($package.InstallLocation)"
}
Write-Host ""
Write-Host "build.bat cannot update an MSIX installation through the NSIS installer, so continuing would create a second ZManager installation."
Write-Host "Uninstall ZManager from Windows Settings > Apps > Installed apps, then run build.bat again."
Write-Host "Alternatively, run this in PowerShell for the current user:"
Write-Host "  Get-AppxPackage | Where-Object { `$_.Name -in @('tzap.ZManager', 'ZManager.LocalDev') } | Remove-AppxPackage"
exit 1
