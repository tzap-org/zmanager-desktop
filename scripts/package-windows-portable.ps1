param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("x64", "arm64")]
    [string]$Architecture,
    [Parameter(Mandatory = $true)]
    [string]$Executable,
    [Parameter(Mandatory = $true)]
    [string]$ShellExtension,
    [Parameter(Mandatory = $true)]
    [string]$Output
)

$ErrorActionPreference = "Stop"

function Get-PeMachine {
    param([Parameter(Mandatory = $true)][string]$Path)

    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $reader = [System.IO.BinaryReader]::new($stream)
        if ($reader.ReadUInt16() -ne 0x5A4D) {
            throw "Not a PE file: $Path"
        }
        $stream.Position = 0x3C
        $peOffset = $reader.ReadInt32()
        if ($peOffset -lt 0 -or $peOffset -gt ($stream.Length - 6)) {
            throw "Invalid PE header offset: $Path"
        }
        $stream.Position = $peOffset
        if ($reader.ReadUInt32() -ne 0x00004550) {
            throw "Invalid PE signature: $Path"
        }
        return $reader.ReadUInt16()
    }
    finally {
        $stream.Dispose()
    }
}

$expectedMachine = if ($Architecture -eq "x64") { 0x8664 } else { 0xAA64 }
foreach ($file in @($Executable, $ShellExtension)) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Required portable file is missing: $file"
    }
    $machine = Get-PeMachine -Path $file
    if ($machine -ne $expectedMachine) {
        throw "Portable file architecture mismatch for $file (expected $Architecture, PE machine 0x$('{0:X4}' -f $expectedMachine), got 0x$('{0:X4}' -f $machine))."
    }
}

$outputPath = [System.IO.Path]::GetFullPath($Output)
$outputDirectory = Split-Path -Parent $outputPath
New-Item -ItemType Directory -Force -Path $outputDirectory | Out-Null
$stageDirectory = Join-Path ([System.IO.Path]::GetTempPath()) ("zmanager-portable-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $stageDirectory | Out-Null
try {
    Copy-Item -LiteralPath $Executable -Destination (Join-Path $stageDirectory "zmanager-desktop.exe")
    Copy-Item -LiteralPath $ShellExtension -Destination (Join-Path $stageDirectory "zmanager-shell-extension.dll")
    if (Test-Path -LiteralPath $outputPath) {
        Remove-Item -LiteralPath $outputPath -Force
    }
    Compress-Archive -Path (Join-Path $stageDirectory "*") -DestinationPath $outputPath -CompressionLevel Optimal

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($outputPath)
    try {
        $names = @($archive.Entries | ForEach-Object { $_.FullName })
        foreach ($requiredName in @("zmanager-desktop.exe", "zmanager-shell-extension.dll")) {
            if ($requiredName -notin $names) {
                throw "Portable ZIP is missing required file: $requiredName"
            }
        }
        if ($names.Count -ne 2) {
            throw "Portable ZIP must contain exactly the app executable and shell extension DLL."
        }
    }
    finally {
        $archive.Dispose()
    }
    Write-Host "Created $Architecture portable package: $outputPath"
}
finally {
    Remove-Item -LiteralPath $stageDirectory -Recurse -Force -ErrorAction SilentlyContinue
}
