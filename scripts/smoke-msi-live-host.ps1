[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $SmokeDir,
    [Parameter(Mandatory = $true)][string] $BaselineDir
)

$ErrorActionPreference = 'Stop'

New-Item -ItemType Directory -Force -Path $SmokeDir | Out-Null

function Get-SingleMsi {
    param(
        [Parameter(Mandatory = $true)][string] $Directory,
        [Parameter(Mandatory = $true)][string] $Label
    )

    $found = @(Get-ChildItem -LiteralPath $Directory -Filter 'paneflow-*-x86_64-pc-windows-msvc.msi' -File)
    if ($found.Count -ne 1) {
        throw "Expected exactly one $Label MSI in $Directory, found $($found.Count)"
    }
    return $found[0]
}

$candidate = Get-SingleMsi -Directory 'release-assets' -Label 'candidate'
$baseline = Get-SingleMsi -Directory $BaselineDir -Label 'latest release'
$baselineHash = ((Get-Content -LiteralPath "$($baseline.FullName).sha256" -Raw).Trim() -split '\s+')[0]
if ((Get-FileHash -LiteralPath $baseline.FullName -Algorithm SHA256).Hash -ne $baselineHash) {
    throw "Latest release MSI does not match its SHA-256 sidecar: $($baseline.Name)"
}

$installer = New-Object -ComObject WindowsInstaller.Installer

function Get-MsiProperty {
    param(
        [Parameter(Mandatory = $true)][string] $Path,
        [Parameter(Mandatory = $true)][string] $Name
    )

    $database = $installer.OpenDatabase($Path, 0)
    $view = $database.OpenView("SELECT Value FROM Property WHERE Property = '$Name'")
    [void] $view.Execute()
    $record = $view.Fetch()
    [void] $view.Close()
    [void] [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($view)
    [void] [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($database)
    if ($null -eq $record) {
        throw "$Path has no $Name property"
    }
    return $record.StringData(1)
}

function Get-MajorUpgradeVersion {
    param([Parameter(Mandatory = $true)][string] $ProductVersion)

    $fields = $ProductVersion.Split('.')
    return [version]::new([int] $fields[0], [int] $fields[1], [int] $fields[2])
}

$upgradeCode = Get-MsiProperty -Path $candidate.FullName -Name 'UpgradeCode'
$candidateVersion = Get-MsiProperty -Path $candidate.FullName -Name 'ProductVersion'
$baselineVersion = Get-MsiProperty -Path $baseline.FullName -Name 'ProductVersion'
if ((Get-MajorUpgradeVersion $candidateVersion) -le (Get-MajorUpgradeVersion $baselineVersion)) {
    if ($env:GITHUB_EVENT_NAME -eq 'push') {
        Write-Host "::notice title=MSI upgrade smoke not applicable::Candidate MSI ProductVersion $candidateVersion does not upgrade the latest release $baselineVersion, so there is no upgrade over a live host to test for this tag."
        exit 0
    }
    throw "Candidate MSI ProductVersion $candidateVersion does not upgrade the latest release $baselineVersion; dispatch the dry-run with msi_upgrade_version above $baselineVersion"
}
Write-Host "Upgrading $baselineVersion to $candidateVersion (UpgradeCode $upgradeCode)"

$candidateDatabase = $installer.OpenDatabase($candidate.FullName, 0)
$listBoxView = $candidateDatabase.OpenView("SELECT Name FROM _Tables WHERE Name = 'ListBox'")
[void] $listBoxView.Execute()
$listBoxTable = $listBoxView.Fetch()
[void] $listBoxView.Close()
[void] [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($listBoxView)
[void] [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($candidateDatabase)
if ($null -ne $listBoxTable) {
    throw "Candidate MSI keeps a ListBox table, so InstallValidate would show the FilesInUse dialog"
}

$fakeAgents = Join-Path $SmokeDir 'agents'
New-Item -ItemType Directory -Force -Path $fakeAgents | Out-Null
Set-Content -LiteralPath (Join-Path $fakeAgents 'codex.cmd') -Value '@ping -n 100000 127.0.0.1 >nul' -Encoding ascii
$env:PATH = "$fakeAgents;$env:PATH"

function Show-LogTail {
    param([Parameter(Mandatory = $true)][string] $Path)

    if (Test-Path -LiteralPath $Path) {
        Write-Host "--- tail of $Path ---"
        Get-Content -LiteralPath $Path -Tail 160 | ForEach-Object { Write-Host $_ }
    }
}

function Invoke-SmokeProcess {
    param(
        [Parameter(Mandatory = $true)][string] $FilePath,
        [Parameter(Mandatory = $true)][string[]] $Arguments,
        [Parameter(Mandatory = $true)][string] $Label,
        [int] $TimeoutSeconds = 300
    )

    $startInfo = [System.Diagnostics.ProcessStartInfo]::new()
    $startInfo.FileName = $FilePath
    $startInfo.UseShellExecute = $false
    foreach ($argument in $Arguments) {
        [void] $startInfo.ArgumentList.Add($argument)
    }

    $process = [System.Diagnostics.Process]::Start($startInfo)
    if (-not $process.WaitForExit($TimeoutSeconds * 1000)) {
        try {
            $process.Kill($true)
        } catch {
            Write-Warning "Could not kill timed-out process $($process.Id): $_"
        }
        throw "$Label timed out after $TimeoutSeconds seconds"
    }
    if ($process.ExitCode -ne 0) {
        throw "$Label exited with $($process.ExitCode)"
    }
}

$msiexec = Join-Path $env:WINDIR 'System32\msiexec.exe'
$installDir = Join-Path $env:ProgramFiles 'PaneFlow'
$installedExe = Join-Path $installDir 'paneflow.exe'
$installedLegacyHost = Join-Path $installDir 'paneflow-host.exe'
$installedServer = Join-Path $installDir 'paneflow-server.exe'
$installedShim = Join-Path $installDir 'bin\codex.exe'
$retiredRoot = Join-Path $installDir 'retired'
$filesInUseMarkers = @(
    'Note: 1: 1611',
    '`Error` = 1610',
    'held files in use',
    'ReplacedInUseFiles'
)

function Invoke-Msiexec {
    param(
        [Parameter(Mandatory = $true)][string[]] $Arguments,
        [Parameter(Mandatory = $true)][string] $Log,
        [Parameter(Mandatory = $true)][string] $Label
    )

    try {
        Invoke-SmokeProcess -FilePath $msiexec -Arguments ($Arguments + @('/l*v', $Log)) -Label $Label
    } catch {
        Show-LogTail -Path $Log
        throw
    }
}

function Assert-InstalledVersion {
    param(
        [Parameter(Mandatory = $true)][string] $Expected,
        [Parameter(Mandatory = $true)][string] $Label
    )

    $installed = @(foreach ($productCode in @($installer.RelatedProducts($upgradeCode))) {
        $installer.ProductInfo($productCode, 'VersionString')
    })
    if ($installed.Count -ne 1 -or
        (Get-MajorUpgradeVersion $installed[0]) -ne (Get-MajorUpgradeVersion $Expected)) {
        throw "$Label expected installed ProductVersion $Expected, found '$($installed -join ', ')'"
    }
}

function Invoke-LiveHostUpgrade {
    param(
        [Parameter(Mandatory = $true)][string] $Name,
        [string[]] $Properties = @()
    )

    Invoke-Msiexec `
        -Arguments @('/i', $baseline.FullName, '/qn', '/norestart') `
        -Log (Join-Path $SmokeDir "$Name-baseline-install.log") `
        -Label "$Name install of $baselineVersion"
    Assert-InstalledVersion -Expected $baselineVersion -Label "$Name install of $baselineVersion"

    Invoke-SmokeProcess -FilePath $installedExe -Arguments @('host', 'start') -Label "$Name host start" -TimeoutSeconds 60
    $legacy = Test-Path -LiteralPath $installedLegacyHost -PathType Leaf
    if ($legacy) {
        $sessionCli = $installedLegacyHost
        $liveServers = @(Get-Process -Name 'paneflow-host' -ErrorAction SilentlyContinue |
            Where-Object Path -eq $installedLegacyHost)
        $retiredImages = @($installedLegacyHost, $installedShim)
    } else {
        $sessionCli = $installedServer
        $status = & $installedExe server status | ConvertFrom-Json
        if ($LASTEXITCODE -ne 0 -or -not $status.pid) {
            throw "$Name server status names no running server"
        }
        $liveServers = @(Get-Process -Id $status.pid -ErrorAction SilentlyContinue)
        $retiredImages = @($installedShim)
    }
    if ($liveServers.Count -eq 0) {
        throw "$Name host start left no server running"
    }
    foreach ($liveServer in $liveServers) {
        $null = $liveServer.Handle
    }
    $serverImages = @($liveServers | ForEach-Object { $_.Path })
    $packaged = @($serverImages | Where-Object { $_.StartsWith("$installDir\", [System.StringComparison]::OrdinalIgnoreCase) })
    if (-not $legacy -and $packaged.Count -ne 0) {
        throw "$Name server runs from the install folder ($($packaged -join ', ')) instead of its versioned copy"
    }
    Write-Host "$Name live server pid $($liveServers.Id -join ', ') runs $($serverImages -join ', ')"
    Invoke-SmokeProcess -FilePath $sessionCli -Arguments @('session', 'create', '--title', 'shim', '--shell', $installedShim) -Label "$Name shim session" -TimeoutSeconds 60
    $deadline = (Get-Date).AddSeconds(30)
    do {
        Start-Sleep -Milliseconds 250
        $liveShims = @(Get-Process -Name 'codex' -ErrorAction SilentlyContinue | Where-Object Path -eq $installedShim)
    } while ($liveShims.Count -eq 0 -and (Get-Date) -lt $deadline)
    if ($liveShims.Count -eq 0) {
        throw "$Name shim session left no process running $installedShim"
    }
    foreach ($liveShim in $liveShims) {
        $null = $liveShim.Handle
    }
    $liveImages = @($liveServers) + @($liveShims)
    Write-Host "$Name live shim pid $($liveShims.Id -join ', ') runs $installedShim"

    $upgradeLog = Join-Path $SmokeDir "$Name-upgrade.log"
    Invoke-Msiexec `
        -Arguments (@('/i', $candidate.FullName, '/qb', '/norestart') + $Properties) `
        -Log $upgradeLog `
        -Label "$Name upgrade to $candidateVersion"
    $inUse = @(Select-String -LiteralPath $upgradeLog -SimpleMatch -Pattern $filesInUseMarkers)
    if ($inUse.Count -ne 0) {
        $inUse | ForEach-Object { Write-Host $_.Line }
        throw "$Name upgrade log reports files in use"
    }
    Assert-InstalledVersion -Expected $candidateVersion -Label "$Name upgrade to $candidateVersion"
    $stopped = @($liveImages | Where-Object { $_.HasExited })
    if ($stopped.Count -ne 0) {
        throw "$Name upgrade stopped pid $($stopped.Id -join ', ')"
    }
    $reported = @(Select-String -LiteralPath $upgradeLog -Pattern 'The file (.+) is being held in use' |
        ForEach-Object { $_.Matches[0].Groups[1].Value } |
        Sort-Object -Unique)
    foreach ($file in $reported) {
        $relative = $file.Substring($installDir.Length + 1)
        $moved = @(Get-ChildItem -LiteralPath $retiredRoot -Directory -ErrorAction SilentlyContinue |
            Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName $relative) -PathType Leaf })
        if ($moved.Count -ne 1) {
            throw "$Name upgrade replaced the file in use $file instead of moving it under $retiredRoot"
        }
        Write-Host "$Name upgrade moved the file in use $file under $($moved[0].FullName)"
    }
    if ($reported -notcontains $installedShim) {
        throw "$Name upgrade log does not report the running $installedShim, so the files-in-use path went untested"
    }
    foreach ($image in $retiredImages) {
        $relative = $image.Substring($installDir.Length + 1)
        $retired = @(Get-ChildItem -LiteralPath $retiredRoot -Recurse -File -Filter (Split-Path -Leaf $image) -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName.EndsWith("\$relative", [System.StringComparison]::OrdinalIgnoreCase) })
        if ($retired.Count -ne 1) {
            throw "$Name upgrade did not move the running $image under $retiredRoot"
        }
    }
    if (Test-Path -LiteralPath $installedLegacyHost) {
        throw "$Name upgrade left $installedLegacyHost in the install folder"
    }
    if (-not (Test-Path -LiteralPath $installedServer -PathType Leaf)) {
        throw "$Name upgrade did not install $installedServer"
    }
    if (-not $legacy) {
        foreach ($image in $serverImages) {
            if (-not (Test-Path -LiteralPath $image -PathType Leaf)) {
                throw "$Name upgrade removed the versioned server copy $image"
            }
        }
    }
    Write-Host "$Name pid $($liveImages.Id -join ', ') kept running through the upgrade"
    if ($legacy) {
        $liveImages | Stop-Process -Force
    } else {
        Invoke-SmokeProcess -FilePath $installedExe -Arguments @('server', 'stop', '--yes') -Label "$Name server stop" -TimeoutSeconds 60
    }
    $liveImages | Wait-Process -Timeout 30

    Invoke-Msiexec `
        -Arguments @('/x', $candidate.FullName, '/qn', '/norestart') `
        -Log (Join-Path $SmokeDir "$Name-uninstall.log") `
        -Label "$Name uninstall of $candidateVersion"
    if (Test-Path -LiteralPath $installDir) {
        Get-ChildItem -LiteralPath $installDir -Recurse -Force | ForEach-Object { Write-Host $_.FullName }
        throw "$Name uninstall left $installDir behind"
    }
}

Invoke-LiveHostUpgrade -Name 'relay-args' -Properties @('MSIRESTARTMANAGERCONTROL=Disable')
Invoke-LiveHostUpgrade -Name 'v0.16-args'
