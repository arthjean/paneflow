#Requires -Version 7
$ErrorActionPreference = 'Stop'

function Remove-EvenIfAnotherRunDoes([string]$path) {
    $fileNotFound = 2
    $pathNotFound = 3
    try {
        Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue
    } catch {
        $gone = $_.Exception.NativeErrorCode -in $fileNotFound, $pathNotFound -or !(Test-Path -LiteralPath $path)
        if (!$gone) {
            throw
        }
    }
}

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
    foreach ($item in Get-ChildItem -LiteralPath $folder.FullName -Force -ErrorAction SilentlyContinue) {
        Remove-EvenIfAnotherRunDoes $item.FullName
    }
    Remove-EvenIfAnotherRunDoes $folder.FullName
}
$run = (Get-Process -Id $PID).Parent
$temporary = Join-Path $runs "$($run.Id)-$($run.StartTime.Ticks)"
$null = New-Item -ItemType Directory -Force -Path $temporary
$stateHome = Join-Path $temporary 'home'
Add-Content -LiteralPath $env:NEXTEST_ENV -Value "TMP=$temporary", "TEMP=$temporary", "PANEFLOW_HOME=$stateHome"
