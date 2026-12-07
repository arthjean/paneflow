#Requires -Version 7
<#
.SYNOPSIS
    Assembles the Windows browser host directory CEF's sandbox requires.

.DESCRIPTION
    Since CEF 138 a Windows client is a DLL that CEF's own bootstrap executable
    loads. This script copies the SDK's console bootstrap (bootstrapc.exe) as
    paneflow-browser-host.exe, the engine DLL built with
    `cargo rustc --lib --crate-type cdylib` beside it as
    paneflow-browser-host.dll, and the SDK's runtime files (libcef.dll,
    chrome_elf.dll, the .pak files, icudtl.dat, locales, the snapshot and the
    graphics libraries). It refuses an engine DLL that does not export the
    RunConsoleMain entry point the bootstrap calls, and prints the directory's
    file list. Signing is scripts/sign-browser-runtime-windows.ps1's job.

.EXAMPLE
    cargo rustc --manifest-path crates/paneflow-browser-host/Cargo.toml --lib --crate-type cdylib --release --locked
    pwsh -File scripts/bundle-browser-host-windows.ps1 `
        -Engine crates/paneflow-browser-host/target/release/paneflow_browser_engine.dll `
        -Sdk native/cef/sdk/156.0.31/cef_windows_x86_64 -Out dist/browser-host
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Engine,
    [Parameter(Mandatory = $true)][string]$Sdk,
    [Parameter(Mandatory = $true)][string]$Out
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$HostName = "paneflow-browser-host"
$EntryPoint = "RunConsoleMain"
$LeftOut = @(
    "include", "cmake", "libcef_dll", "CMakeLists.txt", "libcef.lib",
    "bootstrap.exe", "bootstrapc.exe", "archive.json"
)

function Get-PeExports {
    param([Parameter(Mandatory = $true)][string]$Path)

    $bytes = [System.IO.File]::ReadAllBytes($Path)
    $pe = [BitConverter]::ToInt32($bytes, 0x3c)
    if ([Text.Encoding]::ASCII.GetString($bytes, $pe, 4) -ne "PE`0`0") {
        throw "$Path is not a PE image"
    }
    $sections = [BitConverter]::ToUInt16($bytes, $pe + 6)
    $optional = $pe + 24
    $optionalSize = [BitConverter]::ToUInt16($bytes, $pe + 20)
    $magic = [BitConverter]::ToUInt16($bytes, $optional)
    $directories = if ($magic -eq 0x20b) { $optional + 112 } else { $optional + 96 }
    $exportRva = [BitConverter]::ToUInt32($bytes, $directories)
    if ($exportRva -eq 0) { return @() }
    $table = $optional + $optionalSize
    $toOffset = {
        param([uint32]$Rva)
        for ($index = 0; $index -lt $sections; $index++) {
            $header = $table + 40 * $index
            $virtual = [BitConverter]::ToUInt32($bytes, $header + 12)
            $size = [Math]::Max([BitConverter]::ToUInt32($bytes, $header + 8), [BitConverter]::ToUInt32($bytes, $header + 16))
            if ($Rva -ge $virtual -and $Rva -lt $virtual + $size) {
                return [int]($Rva - $virtual + [BitConverter]::ToUInt32($bytes, $header + 20))
            }
        }
        throw "RVA $Rva of $Path is in no section"
    }
    $directory = & $toOffset $exportRva
    $count = [BitConverter]::ToUInt32($bytes, $directory + 24)
    $names = & $toOffset ([BitConverter]::ToUInt32($bytes, $directory + 32))
    $exports = @()
    for ($index = 0; $index -lt $count; $index++) {
        $start = & $toOffset ([BitConverter]::ToUInt32($bytes, $names + 4 * $index))
        $end = $start
        while ($bytes[$end] -ne 0) { $end++ }
        $exports += [Text.Encoding]::ASCII.GetString($bytes, $start, $end - $start)
    }
    return $exports
}

$Engine = (Resolve-Path -LiteralPath $Engine).Path
$Sdk = (Resolve-Path -LiteralPath $Sdk).Path
$bootstrap = Join-Path $Sdk "bootstrapc.exe"
if (-not (Test-Path -LiteralPath $bootstrap -PathType Leaf)) {
    throw "the CEF SDK at $Sdk has no bootstrapc.exe; run scripts/fetch-cef.sh --target x86_64-pc-windows-msvc"
}
if ((Get-PeExports -Path $Engine) -notcontains $EntryPoint) {
    throw "$Engine does not export $EntryPoint, the entry point CEF's bootstrap calls"
}

New-Item -ItemType Directory -Force -Path $Out | Out-Null
foreach ($entry in Get-ChildItem -LiteralPath $Sdk) {
    if ($LeftOut -contains $entry.Name) { continue }
    Copy-Item -LiteralPath $entry.FullName -Destination $Out -Recurse -Force
}
Copy-Item -LiteralPath $bootstrap -Destination (Join-Path $Out "$HostName.exe") -Force
Copy-Item -LiteralPath $Engine -Destination (Join-Path $Out "$HostName.dll") -Force

Get-ChildItem -LiteralPath $Out -Recurse -File |
    Where-Object { $_.Name -ne ".lock" } |
    ForEach-Object { [IO.Path]::GetRelativePath((Resolve-Path -LiteralPath $Out).Path, $_.FullName) } |
    Sort-Object
"$HostName.dll exports $EntryPoint"
