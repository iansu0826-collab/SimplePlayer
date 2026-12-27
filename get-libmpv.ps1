param([string]$OutDir)
. (Join-Path $PSScriptRoot 'get-common.ps1')


New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$tmp = Join-Path $env:TEMP ('libmpv_' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null

try {
    # 1. find the newest "mpv-dev-x86_64-*.7z" (libmpv dev package, generic x86_64 build)
    $repos = @('shinchiro/mpv-winbuild-cmake', 'zhongfly/mpv-winbuild')
    $asset = $null
    foreach ($r in $repos) {
        try {
            Write-Host "  querying $r ..."
            $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/$r/releases/latest" -Headers @{ 'User-Agent' = 'SimplePlayer-build' }
            $asset = $rel.assets | Where-Object { $_.name -match '^mpv-dev-x86_64-\d' -and $_.name -like '*.7z' } | Select-Object -First 1
            if ($asset) { break }
        } catch {
            Write-Host "  failed: $($_.Exception.Message)"
        }
    }
    if (-not $asset) { throw 'no mpv-dev-x86_64 archive found in the latest releases' }

    $archive = Join-Path $tmp 'mpv-dev.7z'
    Write-Host "  downloading $($asset.name) ..."
    Invoke-WebRequest -UseBasicParsing -Uri $asset.browser_download_url -OutFile $archive
    Confirm-Digest $archive $asset

    # 2. 7zr.exe (standalone 7-Zip extractor) to unpack the .7z
    $sevenZip = Join-Path $tmp '7zr.exe'
    Write-Host '  downloading 7zr.exe ...'
    $a = Get-LatestAsset 'ip7z/7zip' '7zr.exe'
    Invoke-WebRequest -UseBasicParsing -Uri $a.browser_download_url -OutFile $sevenZip
    Confirm-Digest $sevenZip $a

    # 3. extract only the DLL (flattened)
    $dllDir = Join-Path $tmp 'out'
    New-Item -ItemType Directory -Force -Path $dllDir | Out-Null
    & $sevenZip e $archive '-r' "-o$dllDir" '-y' 'libmpv-2.dll' 'mpv-2.dll' | Out-Null

    $dll = Get-ChildItem -Path $dllDir -Include 'libmpv-2.dll', 'mpv-2.dll' -File -Recurse | Select-Object -First 1
    if (-not $dll) { throw 'libmpv-2.dll was not found inside the archive' }
    Copy-Item -Force $dll.FullName (Join-Path $OutDir 'libmpv-2.dll')
    Write-Host "  installed libmpv-2.dll ($([math]::Round($dll.Length / 1MB)) MB)"

    # 4. record where this build came from (GPL: lets every release name its corresponding source)
    $dllHash = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $OutDir 'libmpv-2.dll')).Hash.ToLower()
    @(
        'libmpv-2.dll source record (written by get-libmpv.ps1)'
        "build repo:      https://github.com/$r"
        "release tag:     $($rel.tag_name)"
        "release page:    $($rel.html_url)"
        "archive:         $($asset.name)"
        "archive sha256:  $($asset.digest)"
        "libmpv-2.dll sha256: $dllHash"
        "mpv / FFmpeg source: see the release page (mpv commit is in the archive name after 'git-')"
    ) | Set-Content -Encoding ascii -Path (Join-Path $OutDir 'libmpv-source.txt')
} catch {
    Write-Host "  ERROR: $($_.Exception.Message)"
    exit 1
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
