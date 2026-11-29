$ErrorActionPreference = "Stop"

# Store MSIX and NSIS installs have separate app state and Explorer
# registrations. Do not silently create a second ZManager installation.
$storePackages = @(Get-AppxPackage -Name "tzap.ZManager" -ErrorAction SilentlyContinue)
if (-not $storePackages) {
    exit 0
}

Write-Host "A Microsoft Store MSIX installation of ZManager is installed for this user:"
foreach ($package in $storePackages) {
    Write-Host "  Package: $($package.PackageFullName)"
    Write-Host "  Location: $($package.InstallLocation)"
}
Write-Host ""
Write-Host "build.bat installs the NSIS build. It cannot update the Store MSIX, so continuing would create a second ZManager installation."
Write-Host "Uninstall ZManager from Windows Settings > Apps > Installed apps, then run build.bat again."
Write-Host "Alternatively, run this in PowerShell for the current user:"
Write-Host "  Get-AppxPackage -Name 'tzap.ZManager' | Remove-AppxPackage"
exit 1
