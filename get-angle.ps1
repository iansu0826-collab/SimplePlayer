param([string]$OutDir)
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$ProgressPreference = 'SilentlyContinue'
Add-Type -AssemblyName System.IO.Compression

function Confirm-Digest([string]$File, $Asset) {
    # GitHub release API publishes "digest": "sha256:<hex>" for each asset
    if ($Asset.digest -and ($Asset.digest -like 'sha256:*')) {
        $want = $Asset.digest.Substring(7).ToLower()
        $got = (Get-FileHash -Algorithm SHA256 -Path $File).Hash.ToLower()
        if ($got -ne $want) { throw "SHA-256 mismatch for $($Asset.name) (expected $want, got $got)" }
        Write-Host "  SHA-256 verified: $($Asset.name)"
    } else {
        Write-Host "  note: no published SHA-256 for $($Asset.name), verification skipped"
    }
}
Add-Type -AssemblyName System.IO.Compression.FileSystem

# ANGLE (OpenGL ES on Direct3D 11): libEGL.dll + libGLESv2.dll.
# Google does not publish ANGLE binaries, so take them from the official Electron
# release (Electron ships Chromium's ANGLE). Fallback: an installed VS Code (also Electron).
# d3dcompiler_47.dll is not needed: Windows 10/11 ship a newer one in System32
$names = @('libEGL.dll', 'libGLESv2.dll')
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

function Test-Done { (Test-Path (Join-Path $OutDir 'libEGL.dll')) -and (Test-Path (Join-Path $OutDir 'libGLESv2.dll')) }

try {
    Write-Host '  querying latest Electron release ...'
    $rel = Invoke-RestMethod -Uri 'https://api.github.com/repos/electron/electron/releases/latest' -Headers @{ 'User-Agent' = 'SimplePlayer-build' }
    $asset = $rel.assets | Where-Object { $_.name -match '^electron-v[\d.]+-win32-x64\.zip$' } | Select-Object -First 1
    if (-not $asset) { throw 'win32-x64 zip not found in the latest Electron release' }
    $zip = Join-Path $env:TEMP ('electron_' + [guid]::NewGuid().ToString('N') + '.zip')
    Write-Host "  downloading $($asset.name) (about 110 MB, only 2 files are kept) ..."
    Invoke-WebRequest -UseBasicParsing -Uri $asset.browser_download_url -OutFile $zip
    Confirm-Digest $zip $asset
    $z = [System.IO.Compression.ZipFile]::OpenRead($zip)
    try {
        foreach ($e in $z.Entries) {
            if ($names -contains $e.Name) {
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($e, (Join-Path $OutDir $e.Name), $true)
                Write-Host "  extracted $($e.Name)"
            }
        }
    } finally {
        $z.Dispose()
        Remove-Item -Force $zip -ErrorAction SilentlyContinue
    }
} catch {
    Write-Host "  Electron download failed: $($_.Exception.Message)"
}

if (-not (Test-Done)) {
    # fallback: copy from an installed VS Code
    $roots = @("$env:LOCALAPPDATA\Programs\Microsoft VS Code", "$env:ProgramFiles\Microsoft VS Code")
    foreach ($r in $roots) {
        if (-not (Test-Path $r)) { continue }
        foreach ($n in $names) {
            $f = Get-ChildItem -Path $r -Filter $n -File -Recurse -Depth 2 -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($f) { Copy-Item -Force $f.FullName (Join-Path $OutDir $n); Write-Host "  copied $n from VS Code" }
        }
        if (Test-Done) { break }
    }
}

if (Test-Done) { Write-Host '  ANGLE OK'; exit 0 }
Write-Host '  ERROR: could not obtain libEGL.dll / libGLESv2.dll'
exit 1
