[CmdletBinding()]
param(
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$OutputDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $false

$Root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path
if ($Target -ne "x86_64-pc-windows-msvc") {
    throw "unsupported libghostty Windows qualification target: $Target"
}
if ([string]::IsNullOrWhiteSpace($OutputDir)) {
    $OutputDir = Join-Path $Root "target\libghostty-windows-qualification"
}

$Commit = (& git -C $Root rev-parse HEAD).Trim()
if ($Commit -notmatch '^[0-9a-f]{40}$') {
    throw "qualification requires a full Git commit SHA"
}
if (@(& git -C $Root status --porcelain).Count -ne 0) {
    throw "qualification requires a clean worktree so evidence remains commit-scoped"
}
$EvidenceDir = Join-Path ([IO.Path]::GetFullPath($OutputDir)) $Commit
New-Item -ItemType Directory -Force -Path $EvidenceDir | Out-Null

Push-Location $Root
try {
    & cargo build --release --locked -p paneflow-app --target $Target --target-dir (Join-Path $Root "target")
    if ($LASTEXITCODE -ne 0) {
        throw "the release build failed with exit code $LASTEXITCODE"
    }
    $CandidateBinary = Join-Path $EvidenceDir "paneflow-ghostty.exe"
    Copy-Item -LiteralPath (Join-Path $Root "target\$Target\release\paneflow.exe") -Destination $CandidateBinary -Force
    $ProvenancePath = Join-Path $EvidenceDir "provenance.json"
    & (Join-Path $PSScriptRoot "verify-libghostty-windows.ps1") `
        -Binary $CandidateBinary `
        -ReportPath $ProvenancePath
    Write-Host "libghostty Windows qualification passed; evidence=$ProvenancePath"
}
finally {
    Pop-Location
}
