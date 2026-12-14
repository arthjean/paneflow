#Requires -Version 7
<#
.SYNOPSIS
Scores Paneflow's scroll smoothness on this Windows machine's own display.

.DESCRIPTION
The PowerShell port of scripts/check-scroll-smoothness.sh in its native-display
mode. Builds the debug desktop, host and scroll-metrics, starts the desktop on
the interactive desktop with an isolated PANEFLOW_HOME, prints numbered lines
into a terminal pane, replays every trace of the paneflow-scroll suite through
debug.scroll_replay, scores the frame probe with scroll-metrics and writes
report.json (M1 to M8 per trace, the frames that moved and the frames painted
off a whole quantum, the measured frame interval and I1, whose window before
the suite starts once the desktop renders at most once in 3 s) under
tasks/evidence/smooth-scroll/<date>/ (local, untracked evidence). The report
has the fields of the bash report.

The pixel oracle then reaches one scroll position by two routes (one 6-line
wheel notch moved instantly under reduce_motion, the same notch glided with
reduce_motion off; under the macos policy a 6-line touchpad stroke resampled
instead), requires the probe to show no intermediate frame on the instant route
and at least one on the glided route, captures the desktop's window at rest
after each with agent-desktop (a screen copy of the window's bounds when
agent-desktop cannot capture, its error kept as agent-desktop-error.json), once
the terminal scrollbar has held and faded out, and requires 0 differing pixels,
counted exactly per pixel. A capture of one flat color is refused, so a window
the capture cannot read never passes.

The run stops only what it started: the desktop by the PID it launched, and
the host and worker of its own PANEFLOW_HOME through serve stop and host stop.

Exit status: 0 every target holds (or -RecordOnly), 1 a target fails or the
desktop did not start on the display (no report is written then), 2 a tool is
missing, an argument is invalid or the desktop cannot reload paneflow.json for
the pixel oracle.

.PARAMETER ReduceMotion
Replay the suite with reduce_motion on: every trace must paint no frame off a
whole quantum, and a notch must move in one frame (touchpad strokes are not
scored on M2, M3 and M6 then: a whole-row move cannot answer a sub-row delta or
follow its rate).

.PARAMETER RecordOnly
Exit 0 once the report is written, even when a target fails (baseline runs).

.PARAMETER Out
Write the evidence to this directory instead.

.PARAMETER Only
Replay only the suite traces whose name matches this regular expression.

.PARAMETER Policy
Scroll policy of the debug instance: windows (default), macos, wayland or x11
(PANEFLOW_SCROLL_POLICY, debug builds only). Under windows and macos the suite
also replays strokes followed by an OS momentum tail; under macos a notch must
move in one frame and notches are not scored on M2; under wayland and x11 each
trace gets 2.5 s to settle and a touchpad stroke, which flings, is scored to
rest on a whole row at or past what it received.

.PARAMETER View
The view under the replay: terminal (default), markdown, diff, code, files,
settings or shortcuts. Another view than the terminal is opened on a generated
git repository and scored in logical pixels on a whole device pixel.

.PARAMETER IdleSeconds
Length of each I1 idle window, 30 unless overridden.

.PARAMETER KeepRunning
Leave the instance up after the report, for agent-desktop passes; the script
prints its home, PIDs and the commands that stop it.

.PARAMETER SkipPixels
Do not run the pixel oracle.

.PARAMETER FocusWindow
Raise the desktop's window and give it the focus with agent-desktop
focus-window --headed before the suite (only with the user's approval of
--headed). GPUI draws an inactive window at most every 33 ms unless it
receives input at 60 events per second or more, so without the focus a notch
glides at 30 Hz whatever the display's rate. The report records whether the
window held the focus before and after the suite.

.PARAMETER HeadedWheel
Also turn one physical wheel notch over the terminal pane with agent-desktop
mouse-wheel --headed (only with the user's approval of --headed). The desktop's
window is raised and must hold the focus first, or no input is sent. The probe
must show a glide: at least one frame off a whole row, then a rest on a whole
row away from where it started.
#>
[CmdletBinding()]
param(
    [switch]$ReduceMotion,
    [switch]$RecordOnly,
    [string]$Out = '',
    [string]$Only = '',
    [string]$Policy = 'windows',
    [string]$View = 'terminal',
    [int]$IdleSeconds = 30,
    [switch]$KeepRunning,
    [switch]$SkipPixels,
    [switch]$FocusWindow,
    [switch]$HeadedWheel
)

$ErrorActionPreference = 'Stop'
$callerLocation = Get-Location
$callerPaneflowEnv = @(Get-ChildItem Env: | Where-Object { $_.Name -like 'PANEFLOW_*' } | ForEach-Object { [pscustomobject]@{ Name = $_.Name; Value = $_.Value } })

function Restore-CallerState {
    Get-ChildItem Env: | Where-Object { $_.Name -like 'PANEFLOW_*' } | ForEach-Object { Remove-Item -LiteralPath "Env:$($_.Name)" }
    foreach ($entry in $callerPaneflowEnv) { Set-Item -LiteralPath "Env:$($entry.Name)" -Value $entry.Value }
    Set-Location -LiteralPath $callerLocation.Path
}

try {
    $root = Split-Path -Parent $PSScriptRoot
    Set-Location $root

    function Write-RunError([string]$Message) {
        [Console]::Error.WriteLine("::error::$Message")
    }

    function Exit-Run([int]$Code) {
        $script:exitCode = $Code
        exit $Code
    }

    $script:exitCode = 0
    if (-not $IsWindows) {
        Write-RunError 'check-scroll-smoothness.ps1 runs on Windows; use scripts/check-scroll-smoothness.sh on Linux and macOS'
        Exit-Run 2
    }
    if ($Policy -notin @('windows', 'macos', 'wayland', 'x11')) {
        Write-RunError "-Policy takes windows, macos, wayland or x11, not $Policy"
        Exit-Run 2
    }
    if ($View -notin @('terminal', 'markdown', 'diff', 'code', 'files', 'settings', 'shortcuts')) {
        Write-RunError "-View takes terminal, markdown, diff, code, files, settings or shortcuts, not $View"
        Exit-Run 2
    }
    if ($View -ne 'terminal' -and $HeadedWheel) {
        Write-RunError '-HeadedWheel checks the terminal pane only; run it without -View'
        Exit-Run 2
    }

    Get-ChildItem Env: | Where-Object { $_.Name -like 'PANEFLOW_*' } | ForEach-Object { Remove-Item -LiteralPath "Env:$($_.Name)" }

    $tools = @('cargo', 'git')
    if (-not $SkipPixels -or $HeadedWheel -or $FocusWindow) { $tools += 'agent-desktop' }
    foreach ($tool in $tools) {
        if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
            Write-RunError "$tool is not installed; the smoothness check cannot run"
            Exit-Run 2
        }
    }
    $shell = @('pwsh.exe', 'powershell.exe') | Where-Object { Get-Command $_ -ErrorAction SilentlyContinue } | Select-Object -First 1
    if (-not $shell) {
        Write-RunError 'neither pwsh.exe nor powershell.exe is on PATH; the terminal pane needs one to print its lines'
        Exit-Run 2
    }

    $day = (Get-Date).ToUniversalTime().ToString('yyyy-MM-dd')
    if (-not $Out) { $Out = Join-Path $root "tasks/evidence/smooth-scroll/$day" }
    $null = New-Item -ItemType Directory -Force -Path $Out
    $Out = (Resolve-Path -LiteralPath $Out).Path
    $reportPath = Join-Path $Out 'report.json'
    Remove-Item -LiteralPath $reportPath -ErrorAction SilentlyContinue

    Write-Host '== building the debug desktop, host and scroll-metrics'
    & (Join-Path $PSScriptRoot 'fetch-conpty.ps1')
    if ($LASTEXITCODE -ne 0) { Exit-Run $LASTEXITCODE }
    cargo build --locked -p paneflow-app -p paneflow-server -p paneflow-scroll
    if ($LASTEXITCODE -ne 0) { Exit-Run 1 }
    $targetDir = (cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json).target_directory
    $paneflow = Join-Path $targetDir 'debug/paneflow.exe'
    $metrics = Join-Path $targetDir 'debug/scroll-metrics.exe'
    foreach ($binary in @($paneflow, $metrics)) {
        if (-not (Test-Path -LiteralPath $binary)) {
            Write-RunError "the build produced no $binary"
            Exit-Run 1
        }
    }

    $work = Join-Path ([IO.Path]::GetTempPath()) "paneflow-scroll-check.$([Guid]::NewGuid().ToString('N').Substring(0, 8))"
    $homeDir = Join-Path $work 'home'
    $null = New-Item -ItemType Directory -Force -Path $homeDir, (Join-Path $work 'suite'), (Join-Path $work 'specs')
    $frames = Join-Path $work 'frames.jsonl'
    $inputs = Join-Path $work 'inputs.jsonl'
    $desktopLog = Join-Path $work 'desktop.log'
    $desktopOut = Join-Path $work 'desktop.out.log'
    $utf8 = [Text.UTF8Encoding]::new($false)

    function Set-Config([bool]$ReduceMotionOn) {
        $config = [ordered]@{
            telemetry = [ordered]@{ enabled = $false }
            terminal = [ordered]@{ cursor_blink = 'off' }
            reduce_motion = $ReduceMotionOn
            default_shell = $shell
        }
        [IO.File]::WriteAllText((Join-Path $homeDir 'paneflow.json'), ($config | ConvertTo-Json -Depth 5 -Compress), $utf8)
    }
    Set-Config ([bool]$ReduceMotion)

    $env:PANEFLOW_HOME = $homeDir
    $env:PANEFLOW_IPC_SCRIPTING = '1'

    function Invoke-Pf {
        $output = & $paneflow @args 2>&1
        $script:pfStatus = $LASTEXITCODE
        ($output | ForEach-Object { "$_" }) -join "`n"
    }

    function Read-SharedText([string]$Path) {
        if (-not (Test-Path -LiteralPath $Path)) { return '' }
        $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
        $stream = [IO.FileStream]::new($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
        try {
            $reader = [IO.StreamReader]::new($stream)
            $reader.ReadToEnd()
        } finally {
            $stream.Dispose()
        }
    }

    $script:desktop = $null
    $script:launcher = $null

    function Test-DesktopExited {
        -not $script:desktop -or $script:desktop.HasExited
    }

    function Stop-Instance {
        if (-not (Test-DesktopExited)) {
            $null = $script:desktop.CloseMainWindow()
            if (-not $script:desktop.WaitForExit(5000)) {
                Stop-Process -Id $script:desktop.Id -Force -ErrorAction SilentlyContinue
                $null = $script:desktop.WaitForExit(5000)
            }
        }
        if ($script:launcher -and -not $script:launcher.HasExited) {
            Stop-Process -Id $script:launcher.Id -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $homeDir) {
            $null = Invoke-Pf serve stop
            $null = Invoke-Pf host stop --force
        }
    }

    function Get-LogTail([string]$Path, [int]$Count) {
        @((Read-SharedText $Path) -split "\r?\n") | Select-Object -Last $Count
    }

    function Stop-Start([string]$Message) {
        Write-RunError $Message
        [Console]::Error.WriteLine("-- desktop log tail ($desktopLog)")
        $tail = @(Get-LogTail $desktopLog 40 | Where-Object { $_ -ne '' })
        if ($tail.Count -eq 0) { $tail = @('(empty: the desktop wrote nothing before it stopped)') }
        $tail | ForEach-Object { [Console]::Error.WriteLine($_) }
        $outTail = @(Get-LogTail $desktopOut 20 | Where-Object { $_ -ne '' })
        if ($outTail.Count -gt 0) {
            [Console]::Error.WriteLine("-- desktop output tail ($desktopOut)")
            $outTail | ForEach-Object { [Console]::Error.WriteLine($_) }
        }
        Remove-Item -LiteralPath $reportPath -ErrorAction SilentlyContinue
        Exit-Run 1
    }

    function Find-RootRenders($Node) {
        if ($Node -is [System.Management.Automation.PSCustomObject]) {
            foreach ($property in $Node.PSObject.Properties) {
                if ($property.Name -eq 'root_renders') {
                    $value = $property.Value
                    if ($value -is [System.Management.Automation.PSCustomObject]) {
                        foreach ($name in @('value', 'count', 'total')) {
                            if ($null -ne $value.$name) { return $value.$name }
                        }
                        return $null
                    }
                    return $value
                }
            }
            foreach ($property in $Node.PSObject.Properties) {
                $found = Find-RootRenders $property.Value
                if ($null -ne $found) { return $found }
            }
        } elseif ($Node -is [array]) {
            foreach ($item in $Node) {
                $found = Find-RootRenders $item
                if ($null -ne $found) { return $found }
            }
        }
        return $null
    }

    function Get-RootRenders {
        $counters = Invoke-Pf api call system.counters
        $value = $null
        if ($script:pfStatus -eq 0) { $value = Find-RootRenders ($counters | ConvertFrom-Json) }
        if ("$value" -notmatch '^[0-9]+$') {
            Write-RunError "system.counters returned no root_renders count ($counters)"
            Exit-Run 1
        }
        [long]$value
    }

    try {
        $displayName = 'native Windows display'
        Write-Host "== starting the debug desktop on the $displayName with home $homeDir"
        $desktopEnv = [ordered]@{
            PANEFLOW_SCROLL_PROBE_OUT = $frames
            PANEFLOW_SCROLL_TRACE_OUT = $inputs
            PANEFLOW_SCROLL_POLICY = $Policy
            PANEFLOW_UPDATE_FEED_URL = 'http://127.0.0.1:9/fixture.json'
            RUST_LOG = 'info'
        }
        $launcherScript = Join-Path $work 'start-desktop.cmd'
        [IO.File]::WriteAllText($launcherScript, "@echo off`r`n`"$paneflow`" 2>`"$desktopLog`" 1>`"$desktopOut`"`r`n", [Text.Encoding]::ASCII)
        $savedRustLog = $env:RUST_LOG
        foreach ($entry in $desktopEnv.GetEnumerator()) { Set-Item -LiteralPath "Env:$($entry.Key)" -Value $entry.Value }
        try {
            $script:launcher = Start-Process -FilePath $env:ComSpec -ArgumentList @('/d', '/c', "`"$launcherScript`"") -WorkingDirectory $work -WindowStyle Hidden -PassThru
        } finally {
            foreach ($key in $desktopEnv.Keys) { Remove-Item -LiteralPath "Env:$key" -ErrorAction SilentlyContinue }
            if ($null -ne $savedRustLog) { $env:RUST_LOG = $savedRustLog }
        }
        for ($i = 0; $i -lt 100 -and -not $script:desktop; $i++) {
            $child = Get-CimInstance Win32_Process -Filter "ParentProcessId = $($script:launcher.Id) AND Name = 'paneflow.exe'" | Select-Object -First 1
            if ($child) {
                $script:desktop = Get-Process -Id $child.ProcessId -ErrorAction SilentlyContinue
            } elseif ($script:launcher.HasExited) {
                break
            } else {
                Start-Sleep -Milliseconds 100
            }
        }
        if (-not $script:desktop) { Stop-Start 'the desktop process did not start' }
        $desktopPid = $script:desktop.Id

        $ready = $false
        for ($i = 0; $i -lt 600; $i++) {
            if (Test-DesktopExited) { Stop-Start 'the desktop exited before it answered (display or GPU adapter failure?)' }
            $null = Invoke-Pf api call system.ping
            if ($script:pfStatus -eq 0) { $ready = $true; break }
            Start-Sleep -Milliseconds 100
        }
        if (-not $ready) { Stop-Start 'the desktop did not answer system.ping within 60 s' }

        $painted = $false
        for ($i = 0; $i -lt 300; $i++) {
            if (Test-DesktopExited) { Stop-Start "the desktop exited before it painted on the $displayName" }
            $counters = Invoke-Pf api call system.counters
            if ($script:pfStatus -eq 0) {
                $renders = Find-RootRenders ($counters | ConvertFrom-Json)
                if ("$renders" -match '^[0-9]+$' -and [long]$renders -gt 0) { $painted = $true; break }
            }
            Start-Sleep -Milliseconds 100
        }
        if (-not $painted) { Stop-Start "the desktop answered IPC but painted no frame on the $displayName within 30 s; the display cannot be opened" }
        $adapter = "native display: the desktop painted on the $displayName"
        Write-Host "== $adapter"

        $fixture = Join-Path $work 'fixture'
        $workspaceCwd = $work
        $viewOpen = ''
        if ($View -ne 'terminal') {
            $null = New-Item -ItemType Directory -Force -Path $fixture
            $doc = [Text.StringBuilder]::new(('{0} Scroll fixture' -f [char]35) + "`n")
            for ($i = 1; $i -le 400; $i++) { $null = $doc.Append("`nParagraph $i of the scroll fixture.`n") }
            [IO.File]::WriteAllText((Join-Path $fixture 'doc.md'), $doc.ToString(), $utf8)
            $code = (1..2000 | ForEach-Object { "fixture line $_`n" }) -join ''
            [IO.File]::WriteAllText((Join-Path $fixture 'code.txt'), $code, $utf8)
            [IO.File]::WriteAllText((Join-Path $fixture 'diffed.txt'), $code, $utf8)
            foreach ($i in 1..400) { [IO.File]::WriteAllText((Join-Path $fixture ('file-{0:D3}.txt' -f $i)), '', $utf8) }
            git -C $fixture init -q
            git -C $fixture -c core.autocrlf=false add -A
            git -C $fixture -c user.name=fixture -c user.email=fixture@example.invalid commit -q -m fixture
            if ($LASTEXITCODE -ne 0) { Stop-Start 'the fixture repository could not be committed' }
            $changed = (1..2000 | ForEach-Object { "fixture line $_ changed`n" }) -join ''
            [IO.File]::WriteAllText((Join-Path $fixture 'diffed.txt'), $changed, $utf8)
            $workspaceCwd = $fixture
            switch ($View) {
                'markdown' { $viewOpen = Join-Path $fixture 'doc.md' }
                'code' { $viewOpen = Join-Path $fixture 'code.txt' }
                'diff' { $viewOpen = $fixture }
                'settings' { $viewOpen = 'agents' }
            }
        }

        $created = $false
        $createReply = ''
        for ($i = 0; $i -lt 300; $i++) {
            $createReply = Invoke-Pf api call workspace.create name=scroll "cwd=$workspaceCwd"
            if ($script:pfStatus -eq 0) { $created = $true; break }
            Start-Sleep -Milliseconds 100
        }
        if (-not $created) { Stop-Start "workspace.create failed: $createReply" }
        $surface = $null
        for ($i = 0; $i -lt 100; $i++) {
            $list = Invoke-Pf api call surface.list
            if ($script:pfStatus -eq 0) {
                $surfaces = @(($list | ConvertFrom-Json).surfaces)
                if ($surfaces.Count -gt 0 -and $null -ne $surfaces[0].surface_id) { $surface = [long]$surfaces[0].surface_id; break }
            }
            Start-Sleep -Milliseconds 100
        }
        if ($null -eq $surface) { Stop-Start 'no terminal surface appeared' }

        $suiteFlags = @()
        if ($Policy -in @('macos', 'windows')) { $suiteFlags = @('--os-momentum') }
        & $metrics suite write (Join-Path $work 'suite') @suiteFlags
        if ($LASTEXITCODE -ne 0) { Stop-Start 'scroll-metrics could not write the suite' }

        function New-ReplayRequest([string]$EventsJson) {
            $openPart = ''
            if ($viewOpen) { $openPart = ',"open":' + (ConvertTo-Json $viewOpen -Compress) }
            '{"surface_id":' + $surface + ',"from_bottom":true,"events":' + $EventsJson + ',"view":' + (ConvertTo-Json $View -Compress) + $openPart + '}'
        }

        function Invoke-Replay([string]$EventsJson, [string]$RequestPath) {
            [IO.File]::WriteAllText($RequestPath, (New-ReplayRequest $EventsJson), $utf8)
            $reply = Invoke-Pf api call debug.scroll_replay --args "@$RequestPath"
            if ($script:pfStatus -ne 0) { throw "debug.scroll_replay failed: $reply" }
            $reply
        }

        $probeSurface = "terminal:$surface"
        $viewLinePx = $null
        if ($View -ne 'terminal') {
            Write-Host "== opening the $View view$(if ($viewOpen) { " on $viewOpen" })"
            $opened = $null
            try { $opened = Invoke-Replay '[]' (Join-Path $work 'open-request.json') | ConvertFrom-Json } catch { Stop-Start "the $View view did not open: $_" }
            $probeSurface = $opened.probe_surface
            $viewLinePx = $opened.line_px
            $viewTravelPx = [double](& $metrics suite travel-px --line-px "$viewLinePx" @suiteFlags)
            $viewStartPx = [double]$opened.start_px
            if ($viewStartPx -lt $viewTravelPx) { Stop-Start "the $View view scrolls $viewStartPx px, less than the suite's largest travel of $viewTravelPx px" }
            Write-Host "== $View view: probe surface $probeSurface, $viewLinePx px a line, $viewStartPx px of travel"
        }
        $travelPx = [double](& $metrics suite travel-px --line-px 10 @suiteFlags)
        $travelRows = [long][Math]::Floor(([Math]::Truncate($travelPx) + 9) / 10)
        $lines = 2 * $travelRows + 100
        if ($View -ne 'terminal') { $lines = 0 }
        if ($View -eq 'terminal') {
            Write-Host "== printing $lines numbered lines into surface $surface (largest suite travel: $travelRows rows or fewer)"
            $loop = 'for ($i = 1; $i -le {0}; $i++) {{ "scroll line $i" }}' -f $lines
            $send = [ordered]@{ surface_id = $surface; text = $loop; submit = $true } | ConvertTo-Json -Compress
            $sendPath = Join-Path $work 'send-request.json'
            [IO.File]::WriteAllText($sendPath, $send, $utf8)
            $readPath = Join-Path $work 'read-request.json'
            [IO.File]::WriteAllText($readPath, ([ordered]@{ surface_id = $surface; lines = 10; fenced = $false } | ConvertTo-Json -Compress), $utf8)
            function Read-PaneText {
                $read = Invoke-Pf api call surface.read --args "@$readPath"
                if ($script:pfStatus -ne 0) { return '' }
                "$(($read | ConvertFrom-Json).text)"
            }
            $prompted = $false
            for ($i = 0; $i -lt 600; $i++) {
                if ((Read-PaneText).Trim()) { $prompted = $true; break }
                Start-Sleep -Milliseconds 100
            }
            if (-not $prompted) { Stop-Start "the shell of surface $surface showed no prompt within 60 s" }
            Start-Sleep -Seconds 1
            $printed = $false
            foreach ($attempt in 1..2) {
                $sent = Invoke-Pf api call surface.send_text --args "@$sendPath"
                if ($script:pfStatus -ne 0) { Stop-Start "surface.send_text failed: $sent" }
                for ($i = 0; $i -lt 300; $i++) {
                    if ((Read-PaneText) -match "(?m)^scroll line $lines\s*$") { $printed = $true; break }
                    Start-Sleep -Milliseconds 100
                }
                if ($printed) { break }
            }
            if (-not $printed) { Stop-Start "the numbered lines never reached surface $surface" }
        }
        Start-Sleep -Seconds 1

        function Measure-IdleWindow {
            $before = Get-RootRenders
            Start-Sleep -Seconds $IdleSeconds
            $after = Get-RootRenders
            $after - $before
        }

        function Get-DesktopWindow {
            $listed = agent-desktop list-windows 2>$null | ConvertFrom-Json -ErrorAction SilentlyContinue
            @($listed.data | Where-Object { $_.pid -eq $desktopPid -and $_.visible }) |
                Sort-Object { $_.bounds.width * $_.bounds.height } -Descending | Select-Object -First 1
        }

        function Request-DesktopFocus {
            $window = Get-DesktopWindow
            if (-not $window) { return $null }
            $null = agent-desktop focus-window --window-id $window.id --headed 2>&1
            Start-Sleep -Milliseconds 500
            $now = Get-DesktopWindow
            if ($now -and $now.id -eq $window.id -and $now.is_focused) { return $now }
            $null
        }

        $canReadWindows = [bool](Get-Command agent-desktop -ErrorAction SilentlyContinue)
        function Test-DesktopFocused {
            if (-not $canReadWindows) { return $null }
            $window = Get-DesktopWindow
            [bool]($window -and $window.is_focused)
        }

        $focus = [ordered]@{ requested = [bool]$FocusWindow; focused_before_suite = $null; focused_after_suite = $null }
        if ($FocusWindow) {
            Write-Host "== raising and focusing the desktop's window (agent-desktop focus-window --headed)"
            if (-not (Request-DesktopFocus)) {
                Write-RunError "the desktop's window could not be raised and focused, so the suite would run throttled to 30 Hz"
                Exit-Run 1
            }
        }

        $quietProbeS = 3
        $quietTimeoutS = 180
        Write-Host "== waiting until the desktop renders at most once in $quietProbeS s, then the idle window before the suite ($IdleSeconds s)"
        $settledAfterS = $null
        $waited = 0
        while ($waited -lt $quietTimeoutS) {
            $before = Get-RootRenders
            Start-Sleep -Seconds $quietProbeS
            $after = Get-RootRenders
            $waited += $quietProbeS
            if ($after - $before -le 1) { $settledAfterS = $waited; break }
        }
        if ($null -eq $settledAfterS) {
            Write-RunError "the desktop kept rendering for $quietTimeoutS s after start, so the idle window before the suite cannot be measured"
            Exit-Run 1
        }
        Write-Host "== quiet after $settledAfterS s"
        $idleBefore = Measure-IdleWindow
        $focus.focused_before_suite = Test-DesktopFocused

        $results = [System.Collections.Generic.List[object]]::new()
        $settleUs = 800000
        if ($Policy -in @('wayland', 'x11')) { $settleUs = 2500000 }
        foreach ($trace in (Get-ChildItem -LiteralPath (Join-Path $work 'suite') -Filter '*.jsonl' | Sort-Object Name)) {
            $name = $trace.BaseName
            if ($Only -and $name -notmatch $Only) { continue }
            $events = '[' + ((Get-Content -LiteralPath $trace.FullName | Where-Object { $_.Trim() }) -join ',') + ']'
            $replayText = Invoke-Replay $events (Join-Path $work "specs/$name.request.json")
            $replay = $replayText | ConvertFrom-Json
            Start-Sleep -Milliseconds ($settleUs / 1000)
            $spec = [ordered]@{
                trace = $inputs
                surface = $probeSurface
                sign = 1
                from_us = [long]$replay.started_us
                until_us = [long]$replay.finished_us + $settleUs
            }
            if ($View -ne 'terminal') {
                $spec.sign = -1
                $spec.start = $replay.start_px
                $spec.line_px = $replay.line_px
            }
            $instantNotch = $name.StartsWith('notch-') -and ($Policy -eq 'macos' -or $ReduceMotion)
            $unscored = @()
            if ($instantNotch) { $unscored = @('M2') } elseif ($ReduceMotion) { $unscored = @('M2', 'M3', 'M6') }
            if ($name.StartsWith('stroke-') -and $Policy -in @('wayland', 'x11')) { $spec.rest = 'beyond' }
            $specPath = Join-Path $work "specs/$name.spec.json"
            [IO.File]::WriteAllText($specPath, ($spec | ConvertTo-Json -Compress), $utf8)
            $verdictText = (& $metrics $frames --expect "@$specPath" | ForEach-Object { "$_" }) -join "`n"
            if ($LASTEXITCODE -eq 2) {
                Write-RunError "scroll-metrics could not score $name"
                Exit-Run 1
            }
            $verdict = $verdictText | ConvertFrom-Json
            $checks = [ordered]@{}
            if ($instantNotch) { $checks.notch_in_one_frame = ($verdict.off_quantum_frames -eq 0 -and $verdict.moving_frames -le $verdict.inputs) }
            if ($ReduceMotion) { $checks.no_intermediate_frame = ($verdict.off_quantum_frames -eq 0) }
            $failures = @(@($verdict.failures) | Where-Object { $failure = $_; -not ($unscored | Where-Object { $failure.StartsWith("$_ ") }) })
            $pass = ($failures.Count -eq 0) -and -not (@($checks.Values) -contains $false)
            $results.Add([ordered]@{
                    name = $name
                    replay = $replay
                    verdict = $verdict
                    unscored = $unscored
                    checks = $checks
                    failures = $failures
                    pass = $pass
                })
            Write-Host ('{0,-34} pass={1} m1={2} m2={3} m3={4} m4={5} m5={6} m6={7} m7={8} m8={9} moving={10} off_quantum={11}' -f $name, $pass.ToString().ToLowerInvariant(),
                $verdict.m1, $verdict.m2, $verdict.m3, $verdict.m4, $verdict.m5, $verdict.m6, $verdict.m7, $verdict.m8, $verdict.moving_frames, $verdict.off_quantum_frames)
        }

        function Read-Frames {
            @((Read-SharedText $frames) -split "\r?\n" | Where-Object { $_.Trim() } | ForEach-Object { $_ | ConvertFrom-Json })
        }

        $focus.focused_after_suite = Test-DesktopFocused

        function Test-FlatImage([string]$Path) {
            Add-Type -AssemblyName System.Drawing
            $bitmap = [System.Drawing.Bitmap]::new($Path)
            try {
                $first = $bitmap.GetPixel(0, 0).ToArgb()
                $stepX = [Math]::Max(1, [int]($bitmap.Width / 64))
                $stepY = [Math]::Max(1, [int]($bitmap.Height / 64))
                for ($y = 0; $y -lt $bitmap.Height; $y += $stepY) {
                    for ($x = 0; $x -lt $bitmap.Width; $x += $stepX) {
                        if ($bitmap.GetPixel($x, $y).ToArgb() -ne $first) { return $false }
                    }
                }
                $true
            } finally {
                $bitmap.Dispose()
            }
        }

        function Save-WindowCapture([string]$Target) {
            $window = Get-DesktopWindow
            $command = "agent-desktop screenshot --window-id $(if ($window) { $window.id } else { "<no window of pid $desktopPid>" })"
            $reply = ''
            if ($window) {
                Remove-Item -LiteralPath $Target -ErrorAction SilentlyContinue
                $reply = (agent-desktop screenshot --window-id $window.id $Target 2>&1 | ForEach-Object { "$_" }) -join "`n"
                if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $Target) -and (Get-Item -LiteralPath $Target).Length -gt 0) {
                    if (Test-FlatImage $Target) {
                        Write-RunError "agent-desktop captured one flat color for the desktop's window ($command), so its pixels prove nothing"
                        Exit-Run 1
                    }
                    return 'agent-desktop'
                }
            }
            $parsed = $null
            try { $parsed = $reply | ConvertFrom-Json } catch { $parsed = $null }
            $errorRecord = [ordered]@{
                command = $command
                reply = $(if ($parsed) { $parsed } else { $reply })
                code = $(if ($parsed -and $parsed.error) { $parsed.error.code } else { $null })
            }
            [IO.File]::WriteAllText((Join-Path $Out 'agent-desktop-error.json'), ($errorRecord | ConvertTo-Json -Depth 10 -Compress), $utf8)
            if (-not $window) {
                Write-RunError "neither agent-desktop nor a fallback could capture the desktop's window ($command)"
                Exit-Run 1
            }
            Add-Type -AssemblyName System.Drawing
            $bounds = $window.bounds
            $bitmap = [System.Drawing.Bitmap]::new([int]$bounds.width, [int]$bounds.height)
            try {
                $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
                $graphics.CopyFromScreen([int]$bounds.x, [int]$bounds.y, 0, 0, $bitmap.Size)
                $graphics.Dispose()
                $bitmap.Save($Target, [System.Drawing.Imaging.ImageFormat]::Png)
            } finally {
                $bitmap.Dispose()
            }
            if (Test-FlatImage $Target) {
                Write-RunError "the screen copy of the desktop's window is one flat color, so its pixels prove nothing"
                Exit-Run 1
            }
            'copyfromscreen'
        }

        function Measure-DifferingPixels([string]$One, [string]$Two, [string]$DiffPath) {
            Add-Type -AssemblyName System.Drawing
            $first = [System.Drawing.Bitmap]::new($One)
            $second = [System.Drawing.Bitmap]::new($Two)
            try {
                if ($first.Width -ne $second.Width -or $first.Height -ne $second.Height) { return 'the captures differ in size' }
                $rectangle = [System.Drawing.Rectangle]::new(0, 0, $first.Width, $first.Height)
                $format = [System.Drawing.Imaging.PixelFormat]::Format32bppArgb
                $lockOne = $first.LockBits($rectangle, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, $format)
                $lockTwo = $second.LockBits($rectangle, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, $format)
                $length = $lockOne.Stride * $first.Height
                $bytesOne = [byte[]]::new($length)
                $bytesTwo = [byte[]]::new($length)
                [Runtime.InteropServices.Marshal]::Copy($lockOne.Scan0, $bytesOne, 0, $length)
                [Runtime.InteropServices.Marshal]::Copy($lockTwo.Scan0, $bytesTwo, 0, $length)
                $stride = $lockOne.Stride
                $first.UnlockBits($lockOne)
                $second.UnlockBits($lockTwo)
                if ([Linq.Enumerable]::SequenceEqual($bytesOne, $bytesTwo)) { return 0 }
                $width = $first.Width
                $diff = [System.Drawing.Bitmap]::new($width, $first.Height)
                $count = 0
                try {
                    for ($y = 0; $y -lt $first.Height; $y++) {
                        $row = $y * $stride
                        for ($x = 0; $x -lt $width; $x++) {
                            $at = $row + 4 * $x
                            if ($bytesOne[$at] -ne $bytesTwo[$at] -or $bytesOne[$at + 1] -ne $bytesTwo[$at + 1] -or $bytesOne[$at + 2] -ne $bytesTwo[$at + 2]) {
                                $count++
                                $diff.SetPixel($x, $y, [System.Drawing.Color]::White)
                            }
                        }
                    }
                    $diff.Save($DiffPath, [System.Drawing.Imaging.ImageFormat]::Png)
                } finally {
                    $diff.Dispose()
                }
                $count
            } finally {
                $first.Dispose()
                $second.Dispose()
            }
        }

        function Get-IntermediateFrames([object]$Replay) {
            $from = [long]$Replay.started_us
            $until = [long]$Replay.finished_us + 1000000
            @(Read-Frames | Where-Object { $_.surface -eq $probeSurface -and $_.t_us -ge $from -and $_.t_us -le $until } |
                    Where-Object { $ratio = [double]$_.painted / [double]$_.quantum; [Math]::Abs($ratio - [Math]::Round($ratio, [MidpointRounding]::AwayFromZero)) -gt 0.001 }).Count
        }

        function Get-OracleLinePx {
            if ($View -ne 'terminal') { return $viewLinePx }
            (@(Read-Frames | Where-Object { $_.surface -eq $probeSurface }) | Select-Object -Last 1).quantum
        }

        $configReloadS = 3
        $restAfterReplayMs = 2000
        $sixLines = '[{"t_us":0,"kind":"lines","dx":0,"dy":6,"phase":"moved","source":"wheel"}]'
        $pixels = [ordered]@{ ran = $false }
        $watcherFailure = [regex]::Match((Read-SharedText $desktopLog), 'config watcher failed to start: .*')
        if (-not $SkipPixels -and $watcherFailure.Success) {
            Write-RunError "the desktop could not watch paneflow.json, so the pixel oracle cannot switch reduce_motion: $($watcherFailure.Value)"
            Exit-Run 2
        }
        if (-not $SkipPixels) {
            if ($Policy -eq 'macos') {
                Write-Host '== pixel oracle: a 6-line notch moved instantly and a 6-line touchpad stroke resampled must rest on identical pixels'
            } else {
                Write-Host '== pixel oracle: a 6-line notch moved instantly and the same notch glided must rest on identical pixels'
            }
            $pixelRequest = Join-Path $work 'pixel-request.json'
            Set-Config $true
            Start-Sleep -Seconds $configReloadS
            $instantReplay = Invoke-Replay $sixLines $pixelRequest | ConvertFrom-Json
            Start-Sleep -Milliseconds $restAfterReplayMs
            $instantIntermediate = Get-IntermediateFrames $instantReplay
            $instantPath = Join-Path $Out 'pixels-instant.png'
            $routeOne = Save-WindowCapture $instantPath
            Set-Config $false
            Start-Sleep -Seconds $configReloadS
            $glidedEvents = $sixLines
            if ($Policy -eq 'macos') {
                $line = [double](Get-OracleLinePx)
                $stroke = @([ordered]@{ t_us = 0; kind = 'pixels'; dx = 0; dy = 0; phase = 'started'; source = 'touchpad' })
                foreach ($step in 1..6) { $stroke += [ordered]@{ t_us = $step * 8000; kind = 'pixels'; dx = 0; dy = $line; phase = 'moved'; source = 'touchpad' } }
                $stroke += [ordered]@{ t_us = 56000; kind = 'pixels'; dx = 0; dy = 0; phase = 'ended'; source = 'touchpad' }
                $glidedEvents = ConvertTo-Json -InputObject $stroke -Compress -Depth 5
            }
            $glidedReplay = Invoke-Replay $glidedEvents $pixelRequest | ConvertFrom-Json
            Start-Sleep -Milliseconds $restAfterReplayMs
            $glidedIntermediate = Get-IntermediateFrames $glidedReplay
            $glidedPath = Join-Path $Out 'pixels-glided.png'
            $routeTwo = Save-WindowCapture $glidedPath
            $differing = Measure-DifferingPixels $instantPath $glidedPath (Join-Path $Out 'pixels-diff.png')
            if ("$differing" -notmatch '^[0-9]+$') {
                Write-RunError "the differing pixels could not be counted ($differing)"
                Exit-Run 1
            }
            $pixels = [ordered]@{
                ran = $true
                capture = @($routeOne, $routeTwo)
                glided_route = (ConvertFrom-Json $glidedEvents -NoEnumerate)
                differing_pixels = [long]$differing
                instant_intermediate_frames = $instantIntermediate
                glided_intermediate_frames = $glidedIntermediate
                holds = ([long]$differing -eq 0 -and $instantIntermediate -eq 0 -and $glidedIntermediate -gt 0)
            }
            Write-Host "pixel oracle: $differing differing pixels (captured by $routeOne, $routeTwo); intermediate frames instant=$instantIntermediate glided=$glidedIntermediate"
        }

        $wheel = [ordered]@{ ran = $false }
        if ($HeadedWheel) {
            Write-Host '== headed wheel: one physical notch over the terminal pane through agent-desktop'
            $window = Request-DesktopFocus
            $focused = [bool]$window
            $before = @(Read-Frames | Where-Object { $_.surface -eq $probeSurface })
            $paintedBefore = if ($before.Count -gt 0) { [double]$before[-1].painted } else { 0.0 }
            $reply = ''
            $delivered = $false
            $code = $null
            if (-not $focused) {
                $code = 'debug_window_not_focused'
                Write-RunError "the debug desktop's window could not be raised and focused, so no headed input was sent"
            } else {
                $wheelX = [int]($window.bounds.x + $window.bounds.width * 5 / 8)
                $wheelY = [int]($window.bounds.y + $window.bounds.height / 2)
                $reply = (agent-desktop mouse-wheel --headed --x $wheelX --y $wheelY --dy 1 2>&1 | ForEach-Object { "$_" }) -join "`n"
                $parsed = $null
                try { $parsed = $reply | ConvertFrom-Json } catch { $parsed = $null }
                $delivered = [bool]($parsed -and $parsed.ok)
                if ($parsed -and $parsed.error) { $code = $parsed.error.code }
                Start-Sleep -Seconds 2
            }
            $after = @(Read-Frames | Where-Object { $_.surface -eq $probeSurface })
            $new = @($after | Select-Object -Skip $before.Count)
            $offRow = @($new | Where-Object { $ratio = [double]$_.painted / [double]$_.quantum; [Math]::Abs($ratio - [Math]::Round($ratio, [MidpointRounding]::AwayFromZero)) -gt 0.001 }).Count
            $last = $new | Select-Object -Last 1
            $paintedAfter = if ($last) { [double]$last.painted } else { $null }
            $restsOnRow = $false
            if ($last) {
                $ratio = [double]$last.painted / [double]$last.quantum
                $restsOnRow = [Math]::Abs($ratio - [Math]::Round($ratio, [MidpointRounding]::AwayFromZero)) -le 0.001
            }
            $wheel = [ordered]@{
                ran = $true
                delivered = $delivered
                code = $code
                focused = $focused
                painted_before = $paintedBefore
                painted_after = $paintedAfter
                frames = $new.Count
                glide_frames = $offRow
                rests_on_row = $restsOnRow
                holds = ($delivered -and $null -ne $paintedAfter -and $paintedAfter -ne $paintedBefore -and $offRow -gt 0 -and $restsOnRow)
            }
            Write-Host "headed wheel: delivered=$delivered code=$code painted $paintedBefore -> $paintedAfter over $($new.Count) frames, $offRow off a row, rests on a row=$restsOnRow"
        }

        Write-Host "== idle window after the suite ($IdleSeconds s)"
        Start-Sleep -Seconds 5
        $idleAfter = Measure-IdleWindow

        $physicalTouchpad = [bool](@(Get-PnpDevice -PresentOnly -ErrorAction SilentlyContinue | Where-Object { $_.FriendlyName -match 'touch ?pad' }).Count -gt 0)
        $osMomentum = $suiteFlags.Count -gt 0
        $displays = $null
        try { $displays = (agent-desktop list-displays 2>$null | ConvertFrom-Json).data } catch { $displays = $null }

        $commit = (git rev-parse --short=12 HEAD).Trim()
        $dirty = [bool]((git status --porcelain --untracked-files=no | Measure-Object).Count -gt 0)

        $allFrames = Read-Frames
        $intervals = [System.Collections.Generic.List[long]]::new()
        foreach ($group in ($allFrames | Group-Object surface)) {
            $sorted = @($group.Group | Sort-Object { [long]$_.t_us })
            for ($i = 1; $i -lt $sorted.Count; $i++) {
                $gap = [long]$sorted[$i].t_us - [long]$sorted[$i - 1].t_us
                if ($gap -gt 0 -and $gap -lt 100000) { $intervals.Add($gap) }
            }
        }
        $median = $null
        if ($intervals.Count -gt 0) {
            $ordered = @($intervals | Sort-Object)
            $median = $ordered[[Math]::Floor($ordered.Count / 2)]
        }
        $linePx = $null
        if ($View -eq 'terminal') {
            $linePx = (@($allFrames | Where-Object { $_.surface -eq $probeSurface }) | Select-Object -First 1).quantum
        } elseif ($results.Count -gt 0) {
            $linePx = $results[0].replay.line_px
        }
        $verifiedBy = if (-not $osMomentum) {
            'not replayed: this policy has no OS momentum'
        } elseif (-not $physicalTouchpad) {
            'replay only: this machine has no precision touchpad'
        } else {
            'replay only: the check does not drive a physical touchpad'
        }
        $passed = @($results | Where-Object { $_.pass }).Count
        $report = [ordered]@{
            date = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
            commit = $commit
            dirty = $dirty
            mode = 'native'
            os = 'Windows'
            display = $displayName
            displays = $displays
            adapter = $adapter
            vulkan_icd = $null
            policy = $Policy
            reduce_motion = [bool]$ReduceMotion
            os_momentum = [ordered]@{
                replayed = $osMomentum
                physical_touchpad = $physicalTouchpad
                verified_by = $verifiedBy
            }
            focus = $focus
            view = $View
            surface = $probeSurface
            printed_lines = $lines
            line_px = $linePx
            frame_interval_us = [ordered]@{ median = $median; samples = $intervals.Count }
            i1 = [ordered]@{
                window_s = $IdleSeconds
                quiet_before_s = $settledAfterS
                root_renders_before = $idleBefore
                root_renders_after = $idleAfter
                holds = ($idleAfter -le $idleBefore + 1)
            }
            traces = $results.ToArray()
            pixels = $pixels
            headed_wheel = $wheel
            passed = $passed
            failed = $results.Count - $passed
        }
        [IO.File]::WriteAllText($reportPath, (ConvertTo-Json -InputObject $report -Depth 32), $utf8)

        Write-Host "== report: $reportPath"
        Write-Host ('frame interval median: {0} us over {1} samples; I1 before={2} after={3} holds={4}; traces passed {5}, failed {6}' -f $median, $intervals.Count, $idleBefore, $idleAfter, $report.i1.holds.ToString().ToLowerInvariant(), $passed, $report.failed)

        if ($KeepRunning) {
            Write-Host '== the instance keeps running for agent-desktop passes'
            Write-Host "display=$displayName PANEFLOW_HOME=$homeDir desktop_pid=$desktopPid surface=$surface"
            Write-Host 'stop it with:'
            Write-Host "  Stop-Process -Id $desktopPid; `$env:PANEFLOW_HOME = '$homeDir'; & '$paneflow' serve stop; & '$paneflow' host stop --force; Remove-Item -Recurse -Force '$work'"
        }

        if ($RecordOnly) { Exit-Run 0 }
        if ($report.failed -gt 0 -or -not $report.i1.holds -or $pixels.holds -eq $false -or $wheel.holds -eq $false) { Exit-Run 1 }
        Exit-Run 0
    } finally {
        $keep = $KeepRunning -and $script:exitCode -eq 0
        if (-not $keep) { Stop-Instance }
        foreach ($file in @($frames, $inputs, $desktopLog, $desktopOut)) {
            if (Test-Path -LiteralPath $file) {
                [IO.File]::WriteAllText((Join-Path $Out (Split-Path -Leaf $file)), (Read-SharedText $file), $utf8)
            }
        }
        if (-not $keep) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
    }
} finally {
    Restore-CallerState
}
