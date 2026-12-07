#Requires -Version 7
<#
.SYNOPSIS
    Signs the Windows browser host directory with Paneflow's Authenticode identity.

.DESCRIPTION
    Signs, through scripts/sign-windows.ps1 (Azure Trusted Signing, the setup of
    docs/release/windows-signing.md), every .exe and .dll of the directory that
    scripts/bundle-browser-host-windows.ps1 assembled, the engine DLL
    paneflow-browser-host.dll and CEF's libraries included, replacing a
    signature a file already carries: the same files the application passes to
    WinVerifyTrust before it places a runtime (Authenticode in
    crates/paneflow-browser-runtime/src/trust.rs). sign-windows.ps1 verifies each
    signature and refuses a signer whose subject is not O=Strivex. CEF's bootstrap
    loads the client DLL only when it is signed by the certificate that signed
    the bootstrap executable, so both are signed in this one run.

.EXAMPLE
    pwsh -File scripts/sign-browser-runtime-windows.ps1 -Directory dist/browser-host
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Directory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$HostName = "paneflow-browser-host"
$Directory = (Resolve-Path -LiteralPath $Directory).Path
$engine = Join-Path $Directory "$HostName.dll"
$bootstrap = Join-Path $Directory "$HostName.exe"
foreach ($required in @($bootstrap, $engine)) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "$Directory is not a browser host directory: $required is missing"
    }
}

$targets = @(Get-ChildItem -LiteralPath $Directory -Recurse -File | Where-Object { $_.Extension -in @(".exe", ".dll") } | ForEach-Object FullName)
foreach ($file in $targets | Sort-Object -Unique) {
    pwsh -NoProfile -File (Join-Path $PSScriptRoot "sign-windows.ps1") -InputFile $file
    if ($LASTEXITCODE -ne 0) { throw "Signing failed for $file (exit $LASTEXITCODE)" }
}
