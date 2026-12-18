[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("idle-4-panes", "agent-thinking", "stream-4", "panes-8", "tui-30-workspaces")]
    [string]$State,
    [Parameter(Mandatory = $true)]
    [ValidatePattern("^[A-Za-z0-9._-]+$")]
    [string]$Label,
    [string]$FrameLog,
    [int]$Window = 0
)

$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$desktops = @(Get-CimInstance Win32_Process -Filter "Name = 'paneflow.exe'")
$hosts = @(Get-CimInstance Win32_Process -Filter "Name = 'paneflow-server.exe'")
if ($desktops.Count -ne 1) {
    Write-Error "expected exactly one running paneflow desktop, found $($desktops.Count): quit every other Paneflow instance and run this script from a terminal outside Paneflow"
    exit 1
}
if ($hosts.Count -ne 1) {
    Write-Error "expected exactly one running paneflow-server, found $($hosts.Count)"
    exit 1
}

if ($State -eq "tui-30-workspaces") {
    $fixture = @(Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe' OR Name = 'pwsh.exe'" |
        Where-Object { $_.CommandLine -match "tui-agent\.ps1" })
    if ($fixture.Count -eq 0) {
        Write-Error "tui-30-workspaces replays benchmarks/tui-agent.ps1: run it in the active pane of the measured instance (benchmarks\tui-agent.ps1 -Seconds 600), then run this script again"
        exit 1
    }
}

$exe = $desktops[0].ExecutablePath
$version = ""
if ($exe) {
    $version = (& $exe --version 2>$null | Select-Object -First 1)
}

$harness = cargo test --release --locked -p paneflow-server --test persistent_baseline --no-run --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.reason -eq "compiler-artifact" -and $_.target.name -eq "persistent_baseline" -and $_.executable } |
    Select-Object -Last 1 -ExpandProperty executable
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
if (-not $harness -or -not (Test-Path $harness)) {
    Write-Error "the persistent_baseline harness was not built: $harness"
    exit 2
}

$env:PANEFLOW_BENCH_STAMP = (Get-Date).ToUniversalTime().ToString("yyyyMMddTHHmmssZ")
$env:PANEFLOW_HW_STATE = $State
$env:PANEFLOW_HW_LABEL = $Label
$env:PANEFLOW_HW_VERSION = if ($version) { "$version" } else { "unknown ($exe)" }
$env:PANEFLOW_HW_DESKTOP_PID = "$($desktops[0].ProcessId)"
$env:PANEFLOW_HW_SERVER_PID = "$($hosts[0].ProcessId)"
if ($FrameLog) {
    $env:PANEFLOW_HW_FRAME_LOG = (Resolve-Path $FrameLog).Path
} else {
    Remove-Item Env:PANEFLOW_HW_FRAME_LOG -ErrorAction SilentlyContinue
}
if ($Window -gt 0) {
    $env:PANEFLOW_HW_WINDOW_S = "$Window"
} else {
    Remove-Item Env:PANEFLOW_HW_WINDOW_S -ErrorAction SilentlyContinue
}
Write-Host "measuring desktop $($env:PANEFLOW_HW_DESKTOP_PID), server $($env:PANEFLOW_HW_SERVER_PID) ($($env:PANEFLOW_HW_VERSION)) in state $State; leave the machine alone for the window"
& $harness hardware_protocol --ignored --exact --nocapture --test-threads=1
exit $LASTEXITCODE
