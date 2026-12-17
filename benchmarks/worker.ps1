[CmdletBinding()]
param(
    [switch]$Help
)

$ErrorActionPreference = "Stop"

if ($Help) {
    Write-Output @'
Usage: benchmarks/worker.ps1 [-Help]

Runs the server benchmark under the gates profile and writes
benchmarks/results/server-<stamp>-<sha>.json. Each scenario reports median,
p95, and maximum over two runs of 1,000 requests. The suite measures
system.ping on /api/control, client.key to PTY echo, and layout.apply to
the updated workspace view. Median drift above 10% triggers a retry.
No budget is gated.

-Help
    Print this help and exit.

Examples:
    benchmarks/worker.ps1
'@
    exit 0
}

Set-Location (Join-Path $PSScriptRoot "..")

$sha = (git rev-parse --short=12 HEAD).Trim()
$dirty = if ((git status --porcelain --untracked-files=no | Measure-Object).Count -gt 0) { "true" } else { "false" }
$stamp = (Get-Date).ToUniversalTime().ToString("yyyyMMddTHHmmssZ")
New-Item -ItemType Directory -Force -Path "benchmarks/results" | Out-Null
$root = (Get-Location).Path
$out = Join-Path $root "benchmarks/results/server-$stamp-$sha.json"

$env:PANEFLOW_BENCH_OUT = $out
$env:PANEFLOW_BENCH_SHA = $sha
$env:PANEFLOW_BENCH_DIRTY = $dirty
$env:PANEFLOW_BENCH_STAMP = $stamp

cargo test --profile gates --locked -p paneflow-server --test workspace_view `
    round_trip::server_round_trip_benchmark -- --ignored --exact --nocapture --test-threads=1
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

if (-not (Test-Path -LiteralPath $out -PathType Leaf) -or (Get-Item -LiteralPath $out).Length -eq 0) {
    Write-Error "benchmark produced no result file: $out"
    exit 1
}
Write-Host "result: $out"
