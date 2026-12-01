$ErrorActionPreference = "Stop"
$repoRoot = Split-Path $PSScriptRoot -Parent
$packager = Join-Path $PSScriptRoot "package-windows-portable.ps1"
$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("zmanager-portable-package-test-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tempRoot | Out-Null

function Write-TestPe {
    param([string]$Path, [UInt16]$Machine)
    $bytes = [byte[]]::new(128)
    $bytes[0] = 0x4D
    $bytes[1] = 0x5A
    [BitConverter]::GetBytes([int]64).CopyTo($bytes, 0x3C)
    $signature = [byte[]](0x50, 0x45, 0, 0)
    $signature.CopyTo($bytes, 64)
    [BitConverter]::GetBytes($Machine).CopyTo($bytes, 68)
    [System.IO.File]::WriteAllBytes($Path, $bytes)
}

try {
    $exe = Join-Path $tempRoot "app.exe"
    $dll = Join-Path $tempRoot "shell.dll"
    $zip = Join-Path $tempRoot "portable.zip"
    Write-TestPe -Path $exe -Machine 0x8664
    Write-TestPe -Path $dll -Machine 0x8664

    & $packager -Architecture x64 -Executable $exe -ShellExtension $dll -Output $zip
    if (-not (Test-Path -LiteralPath $zip -PathType Leaf)) {
        throw "The portable package was not created."
    }

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $entries = @($archive.Entries | ForEach-Object { $_.FullName } | Sort-Object)
        if (($entries -join ",") -ne "zmanager-desktop.exe,zmanager-shell-extension.dll") {
            throw "Unexpected portable package entries: $($entries -join ', ')"
        }
    }
    finally {
        $archive.Dispose()
    }

    $armExe = Join-Path $tempRoot "app-arm64.exe"
    $armDll = Join-Path $tempRoot "shell-arm64.dll"
    $armZip = Join-Path $tempRoot "portable-arm64.zip"
    Write-TestPe -Path $armExe -Machine 0xAA64
    Write-TestPe -Path $armDll -Machine 0xAA64
    & $packager -Architecture arm64 -Executable $armExe -ShellExtension $armDll -Output $armZip
    if (-not (Test-Path -LiteralPath $armZip -PathType Leaf)) {
        throw "The ARM64 portable package was not created."
    }

    Write-TestPe -Path $dll -Machine 0xAA64
    $mismatchRejected = $false
    try {
        & $packager -Architecture x64 -Executable $exe -ShellExtension $dll -Output $zip
    }
    catch {
        $mismatchRejected = $_.Exception.Message -match "architecture mismatch"
    }
    if (-not $mismatchRejected) {
        throw "The portable package accepted an architecture-mismatched shell DLL."
    }

    Write-Host "Windows portable package tests passed."
}
finally {
    Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
}
