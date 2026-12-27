# Shared by get-libmpv.ps1, get-angle.ps1 and get-ytdl.ps1 (dot-sourced)
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$ProgressPreference = 'SilentlyContinue'

function Confirm-Digest([string]$File, $Asset) {
    # GitHub release API publishes "digest": "sha256:<hex>" for each asset.
    # These files get executed and shipped, so a missing digest is an error too.
    if (-not ($Asset.digest -like 'sha256:*')) { throw "GitHub published no SHA-256 for $($Asset.name); not using it" }
    $want = $Asset.digest.Substring(7).ToLower()
    $got = (Get-FileHash -Algorithm SHA256 -Path $File).Hash.ToLower()
    if ($got -ne $want) { throw "SHA-256 mismatch for $($Asset.name) (expected $want, got $got)" }
    Write-Host "  SHA-256 verified: $($Asset.name)"
}

function Get-LatestAsset([string]$Repo, [string]$Name) {
    $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ 'User-Agent' = 'SimplePlayer-build' }
    $a = $rel.assets | Where-Object { $_.name -eq $Name } | Select-Object -First 1
    if (-not $a) { throw "$Name not found in the latest $Repo release" }
    return $a
}
