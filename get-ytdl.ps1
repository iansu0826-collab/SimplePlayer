param([string]$OutDir)
. (Join-Path $PSScriptRoot 'get-common.ps1')


New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$tmp = Join-Path $env:TEMP ('ytdl_' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
$failed = $false

try {
    # yt-dlp: official GitHub release, the unpacked Windows build (yt-dlp_win.zip -> yt-dlp\yt-dlp.exe + _internal).
    # The single-file yt-dlp.exe unpacks itself to a temp folder on every run (measured: ~1 s slower per call).
    Write-Host '  downloading yt-dlp (yt-dlp_win.zip) ...'
    $a = Get-LatestAsset 'yt-dlp/yt-dlp' 'yt-dlp_win.zip'
    $ytZip = Join-Path $tmp 'yt-dlp_win.zip'
    Invoke-WebRequest -UseBasicParsing -Uri $a.browser_download_url -OutFile $ytZip
    Confirm-Digest $ytZip $a
    $ytTmp = Join-Path $tmp 'yt-dlp'
    Expand-Archive -Path $ytZip -DestinationPath $ytTmp -Force
    if (-not (Test-Path (Join-Path $ytTmp 'yt-dlp.exe'))) { throw 'yt-dlp.exe not found in yt-dlp_win.zip' }
    $ytDir = Join-Path $OutDir 'yt-dlp'
    if (Test-Path $ytDir) { Remove-Item -Recurse -Force $ytDir }
    Move-Item $ytTmp $ytDir
    # the old single-file build is no longer used
    Remove-Item -Force (Join-Path $OutDir 'yt-dlp.exe') -ErrorAction SilentlyContinue
    Write-Host '  yt-dlp OK'
} catch {
    Write-Host "  ERROR (yt-dlp): $($_.Exception.Message)"
    $failed = $true
}

try {
    # Deno: JavaScript runtime that yt-dlp needs for YouTube
    $zip = Join-Path $tmp 'deno.zip'
    Write-Host '  downloading Deno ...'
    $a = Get-LatestAsset 'denoland/deno' 'deno-x86_64-pc-windows-msvc.zip'
    Invoke-WebRequest -UseBasicParsing -Uri $a.browser_download_url -OutFile $zip
    Confirm-Digest $zip $a
    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    $exe = Get-ChildItem -Path $tmp -Filter 'deno.exe' -File -Recurse | Select-Object -First 1
    if (-not $exe) { throw 'deno.exe not found in the archive' }
    Copy-Item -Force $exe.FullName (Join-Path $OutDir 'deno.exe')
    Write-Host '  deno.exe OK'
} catch {
    Write-Host "  ERROR (Deno): $($_.Exception.Message)"
    $failed = $true
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}

if ($failed) { exit 1 }
