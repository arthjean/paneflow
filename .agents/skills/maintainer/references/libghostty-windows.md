# Windows libghostty qualification

This runbook qualifies the statically linked libghostty-vt engine on Windows.
It owns the terminal-engine quality gates, not the general PaneFlow installer
and UI checks.

Ghostty is the only terminal engine. The Windows x64 MSVC build links the
pinned archive unconditionally, and there is no rollback backend and no
portable build: a Windows binary that does not carry the archive cannot run a
shell at all.

## Automated evidence

The `libghostty Windows` workflow has one lane, `consumer-qualification`. It
fetches the published archive into
`native/libghostty/prebuilt/x86_64-pc-windows-msvc` (see
`.agents/skills/maintainer/references/libghostty.md`), removes `PANEFLOW_LIBGHOSTTY_DIR`, and runs the
release performance gates, 100-host startup gate, eight-pane GPUI
input-to-paint P95 gate, 200-cycle lifecycle stress, 32-pane stress and PE
import inspection. It gates every pull request that touches a libghostty
input.

There is no rebuild-and-compare lane on Windows. Clean upstream builds are not
bit-for-bit reproducible on this target, so the archive is built once by
`libghostty-bump.yml`, published as a `libghostty-vt-<sha>` pre-release, and
attested there; `paneflow-libghostty-sys` asserts that published archive
against `manifest.archive_sha256` on every cargo invocation, and
`gh attestation verify` proves which workflow run built it.

Run the same consumer gates locally from an x64 MSVC developer shell, after
`scripts/fetch-libghostty.ps1` has placed the archive, on a clean worktree
(the script refuses a dirty one so the evidence stays tied to one commit):

```powershell
pwsh -NoProfile -File .\scripts\qualify-libghostty-windows.ps1
```

Evidence is written below
`target/libghostty-windows-qualification/<commit>/`. A failed gate gets at most
one bounded rerun, and only in two cases. A performance gate reruns when every
failed measurement remains inside its 5 percent band: host-creation P95 at
most 525 ms and frame P95 at most 17.535 ms for the 16.7 ms budget. The two
stress gates (`stress-cycles` and `stress-panes`) rerun when the failure log
reports the ConPTY descendant teardown deadline (`phase=cleanup`). Any other
failure, including a regression outside the band, fails immediately, and a
second failure is final. The eight-pane frame gate applies output and resize
pressure to the GPUI renderer; ConPTY host behavior is covered by the separate
lifecycle gates. Do not raise a budget without a versioned rationale and
review.

Publication is gated automatically by the `run_tests` verdict on the release
commit (`ci-verdict` in `release.yml`) and by the three platform legs, which
include the MSI smoke below. The desktop matrix is a manual review: no
workflow reads its result files. Do not publish until the automated artifacts
and both desktop result files identify the same full candidate commit.

The signed release workflow first records a static candidate from the release
PE and its imports, then binds the exact binary hash to a hosted-desktop
Ghostty launch before calling the linkage runtime-verified. It also verifies
the installed MSI inventory. The package must contain `paneflow.exe`,
`CRATE_LICENSES.md` (generated for `x86_64-pc-windows-msvc`), and the
compliance files `scripts/smoke-msi.ps1` compares byte for byte with their
sources: `LICENSE.txt`, `APP_THIRD_PARTY_NOTICES.md`,
`THIRD_PARTY_NOTICES.md`, `libghostty-sbom.cdx.json`,
`libghostty-manifest.toml`, and `libghostty-build-info.txt`. It must not
contain or import a Ghostty DLL.

A dry-run's MSI ProductVersion must be greater than both the pinned upgrade
baseline (`MSI_SMOKE_BASELINE` in `scripts/release-preflight.sh`) and the
latest published release, or the preflight refuses it. When the checked-out
source still reports the latest released version, dispatch the dry-run with
`version` set to that version and `msi_upgrade_version` set to the next patch
version. The override changes only the non-published MSI ProductVersion so
Windows performs a real major upgrade; the binary and every
other dry-run artifact continue to report the checked-out source version. A
tag-triggered release rejects any MSI ProductVersion that differs from its tag.

## Evidence privacy

Record only these fields:

- commit SHA, MSI SHA-256, Windows edition/build, target triple and GPU/driver;
- failure phase, Ghostty version and OS error code;
- shell name/version, layout or IME name, scenario ID, pass/fail/skip and the
  evidence file name;
- aggregate duration, throughput, handles, RSS, binary size and process counts.

Never record commands, terminal output, clipboard values, OSC payloads,
environment values, usernames, full user paths, repository contents or CI
secrets. Use synthetic markers such as `PANEFLOW_QG_OK`. Redact a non-ASCII
profile path to `%USERPROFILE%\<non-ascii-profile>`.

## Required desktop matrix

Run the matrix on a clean Windows 10 22H2 x64 VM and a clean Windows 11 x64 VM.
Use a supported GPU/driver. RDP is conditional: record `SKIP(rdp-unavailable)`
when the VM host cannot expose a usable remote session. Sleep/resume and a
non-ASCII Windows user profile are required on at least one physical or nested
virtualization host that supports them.

Create an evidence directory named
`windows-libghostty-<commit>-<win10-22h2|win11>-<build>`. Its `result.json`
must contain only the privacy-safe fields above. Screenshots must be cropped to
PaneFlow chrome and synthetic fixture text.

| Area | Required cases | Pass condition |
|---|---|---|
| Platform | Windows 10 22H2 x64, Windows 11 x64, supported GPU | Signed MSI launches with no fallback or native DLL |
| Session | local desktop, optional RDP, sleep/resume | Existing panes recover input, resize and output without duplicate children |
| Profile | ASCII and non-ASCII user path | Config, hooks, shell spawn and uninstall complete without exposing the path |

## QG-008 input and protocol matrix

Run every case with a US keyboard and at least one AltGr layout. Use a real IME,
not simulated key bytes.

| ID | Action | Expected result |
|---|---|---|
| INPUT-01 | Type ASCII, Unicode and an AltGr character | Exact committed text reaches the shell once |
| INPUT-02 | Compose a dead key, then cancel another | One composed character, no partial byte or shortcut on cancel |
| INPUT-03 | IME preedit, commit and cancel | Only committed UTF-8 reaches the PTY |
| INPUT-04 | Kitty keyboard press, repeat and release | Encoded sequence matches the active protocol and modifiers |
| INPUT-05 | Bracketed paste a synthetic multiline marker | One bounded paste, no command auto-execution |
| INPUT-06 | Mouse press, drag, wheel and release | Coordinates and button state remain coherent after resize |
| INPUT-07 | Move focus away and back | Focus reports are ordered and input is not duplicated |
| INPUT-08 | Request OSC 52 while unfocused, oversized and allowed | First two are rejected; focused policy-approved payload succeeds |
| INPUT-09 | Render valid and malformed hyperlinks | Valid URI requires explicit activation; malformed URI never executes |

Record the clipboard case as changed/unchanged only. Never save its value.

## QG-009 shells and PaneFlow workflows

For PowerShell 7, Windows PowerShell 5.1, `cmd.exe` and Git Bash, verify:

1. spawn, Unicode, colors, scrollback, resize, exit and Ctrl-C recovery;
2. OSC 7 working-directory tracking and OSC 133 command boundaries;
3. pane split/close, workspace restore and process-tree cleanup;
4. PaneFlow commands, hooks and one agent lifecycle with cwd/env preserved;
5. abrupt pane close while a child and grandchild are active.

When WSL is installed, record its distribution and WSL version, then repeat the
same cases plus Windows to `/mnt/c` path conversion and a real TUI resize. When
`wsl.exe --list --verbose` has no distribution, record
`SKIP(wsl-not-installed)`. Do not install or register a distribution as part of
release qualification.

## QG-010 Windows resilience

On both supported Windows legs, exercise a resize storm, sustained synthetic
output, mixed-width Unicode, Ctrl-C, pane close, application close and restart.
On the capable host, suspend Windows for at least 30 seconds with active panes,
resume, resize once, then verify input and one child exit. Repeat one shell and
one hook case under the non-ASCII profile. Any deadlock, duplicate child,
orphan, lost final output or backend change after spawn is a failure.

For optional RDP, connect before launching PaneFlow and repeat launch, resize,
Unicode and close. A GPUI/GPU initialization failure is recorded with phase,
target and OS code. There is no terminal-engine recovery path: a GPU failure
is a GPUI failure, not a backend selection question.

## QG-011 MSI, upgrade and uninstall

Use the signed candidate MSI and the signed v0.8.0 MSI as the pinned upgrade
baseline.

1. Fresh-install the candidate and verify its Authenticode publisher and
   SHA-256 sidecar.
2. Inspect `%ProgramFiles%\PaneFlow`: the compliance files listed above are
   present, `paneflow.exe` is x64, imports are approved, and no `*ghostty*.dll`
   exists.
3. Launch once with an isolated profile and confirm the backend diagnostic
   reports `backend=ghostty failure_phase=none` with the pinned Ghostty
   version and source SHA.
4. Uninstall the candidate, install v0.8.0, create a harmless configuration
   marker, upgrade to the candidate, and confirm the marker survives.
5. Uninstall. No Ghostty DLL, notice, SBOM, manifest, build-info, executable or
   helper may remain under `%ProgramFiles%\PaneFlow`. User configuration is
   intentionally preserved.

The automated signed-MSI smoke covers the non-interactive subset. UAC UI,
SmartScreen presentation and real desktop backend observation remain manual.

## Diagnostic

Enable only the backend log target:

```powershell
$env:RUST_LOG = "paneflow::terminal::backend=info"
& "$env:ProgramFiles\PaneFlow\paneflow.exe"
```

A useful diagnostic identifies the startup phase, pinned Ghostty build, target
and OS code. It must not contain the command, terminal output, clipboard,
environment or a full user path.

There is no engine rollback. A failing pane reports its phase and the release
is triaged from that, not worked around in configuration. Do not delete
workspace or user data.

| Failure | Required diagnostic | Recovery |
|---|---|---|
| Ghostty initialization | phase `initialization`, target, version, OS code if present | Report the diagnostic; a broken archive blocks the release |
| ConPTY unavailable, or child spawn denied by antivirus/policy | `paneflow-host` launch error shown in the pane as host unavailable, Windows build and OS code | Verify the Windows build is supported; review the policy blocking the shell |
| GPU/driver or RDP failure | GPUI phase and Windows build | Update driver or use a supported local session |

Qualification is complete only when automated artifacts are green, both
desktop result files are present, no failure is unexplained and every
conditional skip is justified.
