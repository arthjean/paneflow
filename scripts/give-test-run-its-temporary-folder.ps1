#Requires -Version 7
$ErrorActionPreference = 'Stop'
$runs = Join-Path ([IO.Path]::GetTempPath()) 'paneflow-tests'
$null = New-Item -ItemType Directory -Force -Path $runs
foreach ($folder in Get-ChildItem -LiteralPath $runs -Directory) {
    if ($folder.Name -notmatch '^(\d+)-(\d+)$') {
        continue
    }
    $started = $Matches[2]
    $process = Get-Process -Id $Matches[1] -ErrorAction SilentlyContinue
    if ($process -and (!$process.StartTime -or "$($process.StartTime.Ticks)" -eq $started)) {
        continue
    }
    Get-ChildItem -LiteralPath $folder.FullName -Force -ErrorAction SilentlyContinue |
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $folder.FullName -Recurse -Force -ErrorAction SilentlyContinue
}
$run = (Get-Process -Id $PID).Parent
$temporary = Join-Path $runs "$($run.Id)-$($run.StartTime.Ticks)"
$null = New-Item -ItemType Directory -Force -Path $temporary
$stateHome = Join-Path $temporary 'home'
Add-Content -LiteralPath $env:NEXTEST_ENV -Value "TMP=$temporary", "TEMP=$temporary", "PANEFLOW_HOME=$stateHome"
