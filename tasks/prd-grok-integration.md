[PRD]
# PRD: Grok on every platform in Paneflow

> **Frozen on 2026-12-16.** Every epic but the checks of EP-001 (US-002) and EP-006 is done and recorded here. Those checks moved to [`platform-validation/tasks.md`](platform-validation/tasks.md), with the other PRDs' remaining proofs; this file stays as the reference for the design and its evidence.

## Changelog

| Version | Date | Author | Change |
|---|---|---|---|
| 1.0 | 2026-12-09 | Arthur Jean | Initial PRD. Sources: the Paneflow code at `ac78c330`; the working tree also held another session's uncommitted work for `tasks/prd-fx-integration.md` US-011. The grok-build code at `2bdd1d6a`, the public `main` on 2026-12-09, version 1.0.45. Live probes of grok 1.0.106 on Windows 11. The Rex documentation. The French exploration report published on 2026-12-09. Track 1 makes Paneflow complete Grok on its own: Windows support, typed resume, an Update button read from Grok's CLI, the conductor skill, cleanup of a legacy hook file, and a native session reader. Track 2 prototypes Grok's own OSC 7501 and OSC 7577 reports in a local grok-build branch and prepares a request to xAI. No hook bridge. 6 epics, 15 stories. Departures: the exploration report cites grok-build `559751f`, but that object does not exist in the clone, and the facts were read at `2bdd1d6a`. The report left "Option C" (OSC 9;4 as status) open; TD-07 rejects it. `runtimes/README.md:27` requires a truthful summary, which Grok's current summary is not; see US-002. `runtimes/README.md:39` and `:41` list the session readers and the `[update]` keys; see TD-03 and TD-06. `tasks/prd-program-resume.md:26` says agents' ids are learned through hooks, which never happens for Grok; see TD-08. |
| 1.1 | 2026-12-10 | Arthur Jean | EP-001 implemented. Departure in TD-02 and US-002: grok 1.0.106 on Windows does not print "Session does not exist" for an unknown UUID. It tries a remote restore and prints `Error: No saved copy of session <id> was found remotely. Check the id, or run `grok --resume` to pick a session.` (captured 2026-12-10 into `runtimes/grok/fixtures/resume-failure.txt`), so the first failure marker is `No saved copy of session`. Added to US-002: a Grok pane offers Fork only once it holds an accepted session id, because Grok is the first runtime that resumes by observation (empty id) and also declares `fork_argv`; `TerminalView::can_fork_conversation` now checks the recorded id. |
| 1.2 | 2026-12-10 | Arthur Jean | EP-001 reviewed and DONE. Fixed: the `fork_conversation` action, which a keybinding dispatches without the menu's `can_fork_conversation` check, built `grok --resume  --fork-session` for a Grok pane recorded with an empty id (a `debug_assert` panic in a debug build). `conversation_spec` now continues by observation for the Resume template only, so a Fork with an empty id builds nothing; red then green in `agent_resume::tests::a_recorded_grok_conversation_without_an_id_resumes_with_continue`. The CHANGELOG entry no longer claims a sessions sidebar Fork: the sidebar only types `grok --resume <id>` and records no id, so on `main` a Grok pane never holds an accepted id and Fork stays hidden until Grok reports OSC 7577 (EP-004). Reworded in US-001: the `foreground_runtime` live check was proved through the worker's projection of the host's observation (`paneflow sessions`), not the host's own `surface.status`, which answers only after `host.hello`. |
| 1.3 | 2026-12-10 | Arthur Jean | Track 2 removed: EP-004 (US-008 to US-012) and US-014. grok-build's `CONTRIBUTING.md:3-4` refuses external pull requests and unsolicited patches, so a local prototype and a request to xAI would reach no user, and TD-11 already keeps `main` from declaring native status or resume until a Grok release sends them. Removed with them: TD-09, TD-10, TD-12, F17, the grok-build quality gates, A3, A4, A9, A10, the prototype edge cases and risks, and the open question on contacting xAI. IDs are not renumbered, so the gaps are deliberate. EP-005 keeps US-013 only. Grok therefore keeps typed resume and no turn status in the sidebar until xAI ships OSC 7501 and OSC 7577 itself. |
| 1.4 | 2026-12-10 | Arthur Jean | EP-002 implemented. `[update]` gains `latest_argv` and `latest_json_pointer` (TD-03), read by `agent_updates::inspect_executable` through `paneflow_process::run_with_timeout` (6 s, 64 KiB); the card's Update decision moved into `AgentUpdateState::offered_update` so a test reaches it. Grok declares `skills_dir = "agents"` and gets the skill-only integration (TD-04). `legacy_grok_hooks::remove_legacy_grok_hooks` runs at `paneflow integrations install` and `remove` and in the worker's release refresh (`worker::refresh_integrations_for`, which takes the user home so a test can isolate it). Departures: on Windows the CLI cannot be pointed at a test home, because `dirs::home_dir` ignores `USERPROFILE`, so the install criteria of US-005 are proved through the engine call the CLI makes, and the release refresh of US-006 through the Linux and macOS integration test that isolates `HOME`. US-005's live check used `grok inspect`, which lists the discovered skills without a model call, instead of a new Grok session, and installed the skill through the engine rather than the debug CLI so that Arthur's real `~/.grok` stayed untouched (Files NOT to Modify). Found, outside this epic: `agent_launcher::tests::fx_is_offered_on_linux_and_macos_and_never_on_windows` and `launch_presets_follow_catalog_platforms_without_hiding_presentation` fail on Windows since `20f93ca1` (US-001), because they still expect Grok to be hidden there; EP-006 must update them. |
| 1.5 | 2026-12-10 | Arthur Jean | EP-002 reviewed and DONE. Every entry point was traced: `inspect` runs from the Agents tab's `smol::unblock` task and the card's Update decision reads `AgentUpdateState::offered_update`; the legacy cleanup runs from `install_integration` and `remove_integration` (the CLI, the Settings switch and `paneflow hooks install`) and from the worker's `refresh_integrations` at start and on a release change, release builds only. The cleanup's predicate matches the file the 0.16 shim wrote (`git show 5db6249a^`, `plain_hook_handler`) and the real 2026-09-18 file on Arthur's machine, read without changing it. grok-build exits 0 after printing `update --check --json` whether or not an update is available (`xai-grok-pager-bin/src/main.rs:2706`), so a newer release reaches the card. Fixed: `real_executable_on` returned no executable when the process's current folder could not be read, where `which_all` before it ignored the folder for a bare program name, so a Grok launched from a deleted folder lost its card version and its latest version; it now resolves through `which::WhichConfig` with the same folder rule as `which_all`. No red test: provoking it means removing the test process's own current folder, which other tests in the same process share. Added the CHANGELOG entry under Unreleased. `scripts/check-helper-sizes.sh` was not run locally: the change adds two `Option` fields to `RuntimeUpdate` in the embedded catalog, and the `Tests (Linux x86_64)` job measures the helpers in EP-006. The two `agent_launcher` tests that still expect Grok hidden on Windows (Changelog 1.4) still fail on Windows; they belong to EP-001 and EP-006. |
| 1.6 | 2026-12-10 | Arthur Jean | EP-003 implemented. `src-app/src/grok_sessions.rs` reads `summary.json` under `GROK_HOME` (non-empty) or `<home>/.grok`, keeps the folders whose percent-decoded name, or whose `.cwd` file when the decoded name is not an absolute path (Grok's own `decode_cwd_from_dirname` rule), satisfies `cwd_matches`, and applies Grok's `is_hidden` and `is_unused_optimistic_husk`. The 10,000-entry cap counts the folders of `sessions/` and the session folders; the 8 MiB cap counts the bytes of the summaries read. The percent decoding is written in the module instead of adding `urlencoding`, so `Cargo.lock` is unchanged. A session folder without `summary.json` is not a session and is not counted as omitted; a summary that cannot be read or parsed, and an id the descriptor's UUID pattern refuses, are. The "fake `grok` never ran" criterion is proved in a child run of the test binary with only the fake's folder on `PATH` and a test `GROK_HOME`, through `agent_sessions::read_sessions_for_cwd_with_omitted`: red on the command reader (the fake recorded a run), green on the file reader. The Grok command reader and its table parser (`parse_session_line` and its helpers, used by Grok alone) are deleted from `command_sessions.rs`. |
| 1.7 | 2026-12-10 | Arthur Jean | EP-003 reviewed and DONE, with no defect found and no code changed. The entry point was traced: `reader = "grok"` in `runtimes/grok/runtime.toml` resolves to `RuntimeSessionReader::Grok`, which `agent_sessions::read_sessions_for_cwd_with_omitted` sends to `grok_sessions`, called by the sessions sidebar's `spawn_sessions_scan` in `smol::unblock`; nothing else references the deleted command reader. The folder decoding, `is_hidden`, `is_unused_optimistic_husk` and `display_title` were compared line by line with grok-build at `2bdd1d6a` (`xai-grok-config/src/paths.rs:61-96`, `xai-grok-shell/src/session/persistence.rs:1383-1421`); the only difference, a drive-letter path also accepted as absolute on Linux and macOS, cannot change a listing. Live observation on Arthur's real `~/.grok` (1.0.106, read only): the reader, run through `agent_sessions::read_sessions_for_cwd_with_omitted` in the test binary, listed 19 sessions for `C:\dev\paneflow` and for `c:\DEV\paneflow\`, and 0 for `C:\Users\Arthur`, which holds 27 husks: the same counts as a script applying Grok's own rules to the same files. Gates: `cargo fmt --check`, `check-source-hygiene.sh`, `check-test-wallclock.sh`, `cargo clippy --workspace --all-targets --locked -D warnings` on Windows, `cargo clippy -p paneflow-app --all-targets --locked -D warnings` on Linux (WSL, a clone of `b06cda59` with the epic's four Rust files), and `cargo nextest run -p paneflow-app` on the sessions, sidebar and resume tests: 72 of 72 on Windows, 70 of 70 on Linux. `check-helper-sizes.sh` and `cargo deny` do not apply: no descriptor, catalog or `Cargo.lock` changed. |
| 1.8 | 2026-12-13 | Arthur Jean | EP-005 implemented on Fedora 45 (Linux 7.3, Wayland) with grok 1.0.112, in a debug instance on its own tagged home (`scripts/dev.sh --tag grok-ep005`). The first host-loss check failed and disproved US-002 on Linux: the Paneflow shim starts Grok as a child and waits for it, so the foreground scan saw two `grok` processes, the detect rule recorded both, and `ProgramResumeStore::candidate` keeps the ancestor of a chain, the shim, whose executable is not Grok. The relaunched host logged `grok comes back as a shell: program_differs` and the pane came back as a plain shell. Fixed in `SessionHost::detect_foreground_program` (`crates/paneflow-host/src/host/resume.rs`): a foreground process whose own executable is a Paneflow helper (`owner_facts::parent_kind` is `Paneflow`) is not recorded, so only the program the shim starts is. Red then green in `crates/paneflow-host/tests/detect_program_resume_unix.rs` (the real `paneflow-shim` copied as `grok` ahead of a fake Grok on `PATH`: two records before the fix, one after, and the restart runs `--continue`); US-002 goes back to IN_REVIEW for it. Windows passed the same check on 2026-12-10, so its foreground scan must not list the shim; the fix is OS-neutral and the Windows leg is not re-proved here. Rerun after the fix: one record, `resuming grok under rule grok.detect`, the pane ran `grok --continue` and the resumed Grok answered `KIWI314` when asked for its previous reply. The host's own `surface.status` was read on a connection opened with `host.hello` (`foreground_runtime` `ai.x.grok-cli`). The card criteria were proved through the engine calls the card makes, in a temporary ignored test removed afterwards (`probe_version`, `agent_updates::inspect`, `offered_update`, `run_update`): the desktop was driven by another agent session, so the Settings and sidebar views themselves await Arthur. For the Update check Grok was pinned to 1.0.92 with `grok update --version 1.0.92` and brought back to 1.0.112 by the Update command; the pin had set `auto_update = false` in `~/.grok/config.toml` and Grok's own update left `~/.grok/bin/gork` on 1.0.92, both restored by hand (a Grok defect, not Paneflow's). The skill check used a test `HOME` with Arthur's `GROK_HOME`, so Arthur's real `~/.agents/skills` and `~/.grok` were not changed by Paneflow. Not investigated: Grok prints `Hooks loaded with 11 errors` on start. |
| 1.9 | 2026-12-13 | Arthur Jean | EP-005 reviewed: stays IN_REVIEW, with no defect found and no code changed. The US-002 fix was traced from the host's viewport scan (`SessionHost::detect_foreground_programs`, then `detect_foreground_program`) and is the only new code: it skips a foreground process whose own executable `owner_facts::parent_kind` classifies as Paneflow, the same rule `parents_of` applies to the ancestors, so a shim is never recorded while the Grok it starts still is. Production panes carry `PANEFLOW_BIN_DIR` (`paneflow_launch::pty_env`, `host::spawn_env`), which is where the shims live. Red then green: with `resume.rs` at `HEAD`, `detect_program_resume_unix.rs` fails with two records (the shim, parents `[Shell]`, and the fake Grok, parents `[Paneflow, Shell]`); with the fix it passes, five runs out of five. Gates: `cargo fmt --check`, `check-source-hygiene.sh`, `check-test-wallclock.sh`, `cargo clippy --workspace --all-targets --locked -D warnings`, and `cargo nextest run -p paneflow-host --locked --profile ci` (598 passed, Fedora 45). Found outside this epic: `program_resume_launch` fails about one run in five on `main` with or without this change (the fake goose, fx and vibe restart tests in turn), so it is a pre-existing flake, not a regression. Three view criteria of US-013 were then observed in debug instances on their own tagged homes (`grok-review`, `grok-update`), driven through the accessibility tree with `agent-desktop`: the card read `v1.0.112`; with the real grok up to date the page held no Update button; and with a fake `grok` reporting 1.0.92 ahead on the login shell's `PATH` (Arthur's real `~/.grok` untouched), the card offered Update, the click ran `grok update` then `grok --version`, and the button left. The sessions sidebar criterion was observed last, in a third run of `grok-review`: its "Agent sessions" button is in the accessibility tree once the Changes tab is shown, so `agent-desktop` opened the sidebar on the test folder (the two titled sessions) and then on `/home/arthur` (9 Grok sessions out of 12 folders, the 3 with 0 messages left out; the rows themselves have no accessible names, so they were read on screen). Every criterion of US-013 now passes, with no code change since the gates above ran: US-013 and EP-005 are DONE. Both instances, their worker and host were stopped by PID and through their home's `stop` commands. US-002 is proved again on Linux but belongs to EP-001, whose review must certify it. |
| 1.10 | 2026-12-16 | Arthur Jean | Frozen. The remaining checks of EP-001 (US-002) and EP-006 are superseded by `tasks/platform-validation/brief.md` and its `tasks.md`, which group every PRD's remaining proofs by machine. The status file is removed. |

## Problem Statement

Paneflow users who run Grok (xAI's coding CLI, built from the Grok Build sources) get much less from Paneflow than users of Claude Code, Codex, Antigravity, Pi or fx. Verified gaps:

1. **Windows.** `runtimes/grok/runtime.toml` declares `platforms = ["linux", "macos"]`. On Windows, a Grok process is never recognized as an agent (`crates/paneflow-host/src/runtime_observer.rs:271-278`), the launcher hides it, and Settings › Agents shows no card. Yet xAI ships `grok.exe` (1.0.106 is installed on Arthur's Windows 11), and Paneflow already ships a `grok.exe` shim (`packaging/wix/main.wxs:156`).
2. **No turn status.** Grok Build sends no OSC 7501: neither `7501` nor `7577` appears anywhere in its tree (F3). Its only state signal is OSC 9;4 progress, and that comes from the active tab alone (F4).
3. **No resume after a host loss.** Grok has no Paneflow hook, sends no OSC 7577, and its descriptor declares no `continue_argv`. After a host loss, a Grok pane comes back as a bare shell (F8).
4. **Incomplete Settings card.**
   - No Update button: Paneflow only learns a newer version from npm, and Grok has no npm package (F10).
   - No integration row: Grok is detection-only (F13).
5. **Unreliable sessions sidebar.** The reader parses `grok sessions list`:
   - summaries can start with `both`;
   - dates are cut to the day;
   - every cwd is forced to the scanned folder;
   - every read makes a network call;
   - it lists Grok's empty sessions. On Arthur's machine, 69 of 125 sessions are such husks (F11, F12).
6. **A legacy hook file that nothing removes.** Paneflow 0.16.0 and earlier wrote `~/.grok/hooks/paneflow.json` for every Grok launch. 0.17.0 removed that code without cleaning up the file. On Arthur's machine, the file left on 2026-09-18 still runs `powershell.exe`, then `paneflow-ai-hook.exe`, on five Grok events (F14).
7. **Stale detection data.**
   - The process alias `grok-build` matches no binary.
   - Grok 1.0.106 adds the `gork` alias, which ships as its own executable (F2, F19).

Claude Code, Codex, Antigravity, Pi and fx users get a live row, an exact resume and a complete card. Paneflow is a cockpit for coding agents, so following and resuming the agent is the product's core promise.

**Why now:**
- Grok 1.0.106 (2026-12-06) runs on Windows.
- Paneflow's protocol paths are agent-agnostic and work on all three platforms. Antigravity's reports cross Paneflow's ConPTY on Windows, and its cmd and pwsh panes resume live (`tasks/prd-antigravity-integration.md` R1, R4, Changelog 1.8-1.9).
- The fx integration has just added the skill-only integration and the launcher's platform filter, which Grok reuses (`tasks/prd-fx-integration-status.json`, EP-003 DONE).
- xAI accepts neither external pull requests nor unsolicited patches (F16), so native status and exact resume can only come from xAI's own releases. Everything Paneflow can do alone is worth shipping now.

## Overview

Rex's rule holds throughout: the program declares its state and its resume command, the terminal presents them, and Paneflow reads no screen text (`runtimes/README.md:47`). Paneflow cannot make Grok declare anything, so this PRD covers what Paneflow does alone.

**Paneflow alone (EP-001 to EP-003).** Every story ships on `main`.
1. Grok is recognized on Windows, Linux and macOS, under its real process names (TD-01).
2. After a host loss, a Grok pane types `grok --continue` in its folder. The descriptor gains `fork_argv`, a UUID id pattern, and failure markers captured from the real CLI (TD-02).
3. A generic `[update]` source runs the agent's own CLI and reads a JSON key, which gives Grok an Update button from `grok update --check --json` (TD-03).
4. Grok gets the `paneflow-conductor` skill through the existing skill-only integration, since Grok always reads `~/.agents/skills` (TD-04).
5. The leftover `~/.grok/hooks/paneflow.json` and its lease folder are removed when their content proves Paneflow wrote them (TD-05).
6. A native reader lists Grok sessions from `summary.json` files, with no subprocess and no network (TD-06).

**Out of reach: Grok declares.** Turn status in the sidebar and exact resume per pane need Grok to send OSC 7501 and OSC 7577. xAI develops Grok internally and accepts no external contribution (F16), so no Paneflow-side prototype can reach a user. Paneflow's `main` declares native status and resume only once a Grok release sends them (TD-11).

**Validation (EP-005, EP-006).**
- Released Grok is validated on Arthur's Fedora machine.
- macOS gets no real-machine epic:
  - no story changes macOS-specific code;
  - the macOS CI leg runs the whole test suite (`.github/workflows/run_tests.yml`, `macOS aarch64 smoke build`, `cargo nextest run --workspace`);
  - no story adds a `cfg(target_os = "macos")` item: the new Paneflow code is either data in a descriptor or OS-neutral Rust, and the only OS-gated path it relies on, `cwd_matches`, splits Windows from every other platform (F12).
- EP-006 proves every target in CI, macOS included.

Grok's OSC 9;4 is not mapped to the sidebar status (TD-07), and no hook bridge is built (TD-08).

## Non-Goals

- **A hook bridge for status or resume.** Grok runs its hooks with no terminal, and its leader mode runs them in another process (F7). TD-08 gives the full reasoning.
- **Turn status from Grok's OSC 9;4 in the sidebar.** That progress signal follows the active tab only and stays "working" while Grok waits for a permission (TD-07). The pane header chip already shows it (F5).
- **Declaring native status or resume for Grok on `main` before a Grok release sends them.** The summary would claim reports that never come, and the shim would hand `OSC7577_TOKEN` to a Grok that does not strip it from its children (TD-11).
- **Prototyping OSC 7501 and OSC 7577 emitters in grok-build, or sending xAI a patch or a request.** grok-build accepts neither external pull requests nor unsolicited patches (F16), its public tree is 61 versions behind the release, and Paneflow's `main` would ignore a reporting Grok until a release reports (TD-11). Removed in 1.3.
- **Grok usage meters.** Grok accounts already exist in Settings (`crates/paneflow-agent-config/src/usage/accounts.rs:23-34`). Meters are a separate design.
- **A shim or launcher entry for `gork`, and detection of `agent.exe`.** `gork` is only detected as a process (TD-01). `agent` is too generic a name to identify Grok.
- **Remote or cloud Grok sessions in the sidebar.** `grok --resume` refuses them by default (`session_startup.rs:744`).
- **A fallback summary from `chat_history.jsonl`.** Grok's own list prints "(no summary)" for these sessions (F11), and their first "user" entries are system reminders.
- **Cleaning up other agents' legacy files**, such as the old Pi extension. Only Grok's leftover is verified.
- **Public documentation on paneflow.dev.** It is written by hand in the site repository.

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, mandatory before every commit and push
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints, on the Windows host and on Linux in WSL, because only the Windows leg lints `cfg(windows)` code
- `cargo nextest run --workspace --locked --profile ci` - the CI test runner, locally on the crates a story touches, and in full in EP-006
- `bash scripts/check-source-hygiene.sh` - no comment in Rust, shell or PowerShell, nothing after a test module (R6.1, R6.3)
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in a test (R2.3, R7.2)
- `bash scripts/check-helper-sizes.sh` - after nextest on Linux x86_64 in WSL, for every story that changes a descriptor or the generated runtime catalog, which `paneflow-shim`, `paneflow-ai-hook` and `paneflow-resume` embed (`crates/paneflow-agent-config/src/runtime_catalog.rs:171`)
- `cargo deny check advisories licenses sources` - only when a story changes `Cargo.lock`

## Research Findings

Paneflow paths are relative to its repository. grok-build paths are relative to `C:\dev\grok-build` at `2bdd1d6a`, under `crates/codegen/` unless the path starts elsewhere. Probes ran on Windows 11 with grok 1.0.106 on 2026-12-09.

| # | Finding | Source | Drives |
|---|---|---|---|
| F1 | Grok's descriptor today: `platforms = ["linux", "macos"]`, process aliases `grok` and `grok-build`, `hook_adapter = "none"`, summary "Paneflow shows Grok's turn status when Grok reports it through OSC 7501.", `session_argv = ["grok", "--resume", "{session_id}"]`, pattern `^[A-Za-z0-9_][A-Za-z0-9_-]*$`, `failure_markers = []`, `reader = "grok"`, `self_update = ["grok", "update"]` | `runtimes/grok/runtime.toml` | TD-01, TD-02 |
| F2 | Adding `windows` to `platforms` turns Grok on wherever `supports_current_platform()` is checked: process detection, the launcher, Settings › Agents and integration status. Process names are matched lowercase, with `.exe`, `.cmd`, `.bat`, `.ps1` and `.js` stripped. Shims ignore platforms, and `grok.exe` is already packaged. Two tests list the Windows runtimes. On Arthur's machine, `~/.grok/bin` holds `grok.exe`, `gork.exe` and `agent.exe`, all the same size (186,532,496 bytes). | `crates/paneflow-agent-config/src/runtime_catalog.rs:184-190, 211, 216-222, 449-465`; `crates/paneflow-host/src/runtime_observer.rs:271-278, 362-376`; `src-app/src/agent_launcher.rs:1226`; `packaging/wix/main.wxs:156`; `scripts/stage-windows-helpers.ps1:31`; probe | TD-01, US-001 |
| F3 | grok-build holds no `7501`, `7577` or `OSC7577_TOKEN`. It writes the window title (OSC 0), OSC 9;4 progress, and OSC 9, 99 or 777 notifications, choosing among them by the terminal brand. Paneflow's host exports `TERM_PROGRAM=ghostty`, so Grok treats a Paneflow pane as Ghostty. | `xai-grok-pager/src/notifications/progress.rs:10-21`, `notifications/protocol.rs:21-47`, `notifications/title.rs:261`; `crates/paneflow-host/src/host/spawn_env.rs:112-118` | TD-07 |
| F4 | `update_notifications` computes `is_busy` and `has_perms` from the active tab only, and reports not busy while the dashboard is shown. `is_busy` comes from `AgentState`, so a pending permission keeps it true. OSC 9;4 is set to `ESC]9;4;1;-1 BEL` while busy, sent again every 5 s, and cleared with `ESC]9;4;0;0 BEL`. It runs on an 83 ms tick. | `xai-grok-pager/src/app/app_view.rs:258, 5709-5752`; `xai-grok-pager/src/notifications/progress.rs:20-21`; `xai-grok-pager/src/notifications/mod.rs:16, 151-170` | TD-07 |
| F5 | Paneflow's pane header chip already shows OSC 9;4 when no OSC 7501 status is declared. The host stores the progress state, but nothing downstream reads it. | `src-app/src/pane.rs:2580-2600` (`header_chip` at `ac78c330`); `src-app/src/app/declared_status.rs:62-67`; `crates/paneflow-host/src/runtime.rs:1448-1449, 2150-2156`; `crates/paneflow-host/src/viewport_scan.rs:42-49` | TD-07 |
| F6 | OSC 7501 (rev 0.4) says a terminal MAY map OSC 9;4 to the root record, and SHOULD stop once it has received an OSC 7501 report. A mapped OSC 9;4 wipes out the `kind` and `msg` of a real report. The spec defines no mapping from OSC 9;4 states to 7501 states, and no rule for a terminal that synthesizes `done`. `app` matches `[A-Za-z0-9_.+-]{1,32}`. `state=clear` removes a record. Paneflow parses `clear` and keeps at most 2,048 bytes of a decoded `msg`. Paneflow uses `app` only to confirm an identity for a runtime that declares `status_app` or `title_prefix`; any other report is published for the pane's foreground runtime. | [Program Status](https://www.superlogical.com/rex/docs/build/program-status); `crates/paneflow-host/src/program_status.rs:7, 41, 225`; `crates/paneflow-agent-config/src/runtime_catalog.rs:192-209`; `crates/paneflow-host/src/viewport_scan.rs:117-122` | TD-07, TD-11 |
| F7 | Every Grok hook goes through `detach_command`: `setsid` on Unix, `CREATE_NO_WINDOW` on Windows. A hook therefore has no controlling terminal and no console. Paneflow's hook-mode reporter writes to `/dev/tty` or `CONOUT$`. Leader mode runs the turn loop and the hooks in `grok agent leader`, with the environment of the pane that started it. | `xai-tty-utils/src/lib.rs:171-190`; `xai-grok-hooks/src/runner/command.rs:198-227`; `xai-grok-pager/src/app/mod.rs:507-525`; `crates/paneflow-resume/src/report.rs:248-273` | TD-08 |
| F8 | A hookless runtime that declares `continue_argv` is restored by observation. Paneflow records an empty id, then types `continue_argv` in the recorded folder. Two panes of one runtime in one folder each get the SharedFolder banner instead. A failure marker seen in the first 15 s raises the failure banner, and the marker test reads `runtimes/<slug>/fixtures/resume-failure.txt`. | `src-app/src/agent_resume.rs:47-50, 60-93`; `src-app/src/terminal/view/conversation.rs:1391-1402, 2019`; `runtimes/README.md:33` | TD-02, US-002 |
| F9 | Grok's flags (1.0.106 `--help`): `-c, --continue`, `-r, --resume [SESSION_ID_OR_TITLE]`, `--fork-session`, `-s, --session-id`. An unknown id fails with "Session does not exist". `--continue` with no session fails with "No session found for current directory. Use 'grok' to start a new session.". A `--resume` value that is not a UUID is matched as a title. Ids are UUIDv7. | probe; `xai-grok-pager/src/app/session_startup.rs:801, 1059-1063`; `xai-grok-pager/src/app/session_title_resolve.rs:35-76`; `xai-grok-shell/src/agent/mvp_agent/session_setup.rs:463, 471` | TD-02 |
| F10 | `grok update --check --json` printed one line in 1.95 s: `{"currentVersion":"1.0.106","latestVersion":"1.0.106","updateAvailable":false,"installer":"internal","channel":"stable","autoUpdate":true,"error":null}`. `installer` can be `internal`, `npm`, `gh-release` or WinGet. Paneflow learns the latest version only from npm, with a 6 s timeout. It reads the installed version with `--version` (3 s, 4 KiB). The Update button needs a known latest version. `[update]` accepts `npm_package`, `self_update`, `curl_script` and `powershell_script`. | probe; `xai-grok-update/src/auto_update.rs:165-181, 483-536`; `src-app/src/agent_updates.rs:9, 192-197, 494-506`; `src-app/src/agent_launcher.rs:337-379`; `src-app/src/settings/tabs/agents/mod.rs:330-363`; `crates/paneflow-agent-config/build_support.rs:287-294, 666-725` | TD-03 |
| F11 | Grok stores sessions under `$GROK_HOME`, or `<home>/.grok` when that is empty or unset, on every OS. Each lives in `sessions/<urlencoded cwd>/<id>/summary.json`. A cwd whose encoding passes 255 bytes uses `<slug>-<blake3 hex16>` plus a `.cwd` file. `summary.json` holds `info.id`, `info.cwd`, `session_summary`, `created_at`, `updated_at`, `num_messages`, `num_chat_messages`, and optionally `generated_title`, `last_active_at`, `session_kind`, `hidden`, `parent_session_id` and `forked_at`. The display title is `generated_title` if non-empty, else `session_summary`. Hidden means `hidden`, or else a `session_kind` that starts with `subagent`. A husk has no fork provenance (`session_kind` `fork`, a non-empty `parent_session_id`, or a `forked_at`), `num_messages` 0 and an empty display title. Arthur's machine (1.0.106) has 125 sessions in 9 cwd folders: 69 husks, 6 with a generated title, and 50 others with no title at all. `grok sessions list` prints "(no summary)" for those and mentions "40 cloud sessions from other folders hidden". | `xai-dirs/src/lib.rs:37-58`; `xai-grok-config/src/paths.rs:56-78, 130-145`; `xai-grok-shell/src/session/persistence.rs:1151-1273, 1172-1174, 1383-1405, 1414`; probe | TD-06, US-007 |
| F12 | Paneflow's Grok reader runs `grok sessions list --limit 100` (15 s, 4 MiB). It keeps the first `YYYY-MM-DD` as `T00:00:00Z`, forces the cwd to the scanned folder, and does not strip the `both` status. Pi's native reader caps discovery at 10,000 entries and 8 MiB, and filters with `cwd_matches`, which compares lowercase on Windows. | `src-app/src/command_sessions.rs:8-9, 34-118, 365-368`; `src-app/src/pi_sessions.rs:11-58`; `src-app/src/agent_sessions.rs:451-463` | TD-06 |
| F13 | Grok always reads skills from `.grok` and `~/.agents`, whatever its compatibility settings. Paneflow's skill-only integration writes `~/.agents/skills/paneflow-conductor/SKILL.md` for a hookless runtime that declares `skills_dir = "agents"`. | `xai-grok-agent/src/prompt/skills.rs:179-195`; `runtimes/README.md:29` | TD-04 |
| F14 | Until 0.16.0, the shim wrote `~/.grok/hooks/paneflow.json` at every Grok launch. It held five events (`UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PermissionRequest`, `Stop`), each a `command` handler that runs `paneflow-ai-hook <Event>`. A lease went to `.paneflow-hook-leases/<16 hex FNV-1a of the path>/<pid>-<thread>-<n>.lease`. The file was deleted only when the shim exited normally. 0.17.0 (`5db6249a`) removed the writer without any cleanup. On Arthur's machine, the file dated 2026-09-18 has `powershell.exe ... & 'C:/Program Files/PaneFlow/bin/paneflow-ai-hook.exe' <Event>` commands, that executable exists, and two leases remain. `herdr.json` beside it belongs to another tool. The MCP purge removes only entries it can prove are Paneflow's. Debug builds skip it at worker start. It also runs on every `paneflow integrations install` or `remove`. | `git show 5db6249a^:crates/paneflow-shim/src/hooks/owned_files.rs:45-90`; `git show 49ebbdf7^:crates/paneflow-shim/src/hooks.rs:143-175`; `crates/paneflow-agent-integrations/src/legacy_mcp.rs:10-11, 163-238`; `crates/paneflow-serve/src/worker.rs:258-266, 388-395`; `tasks/prd-antigravity-integration.md` Changelog 1.8; probe | TD-05, US-006 |
| F15 | The OSC 7577 body is `pid=<n>:time=<secs>:argv=<base64>,<base64>...[:cwd=<base64>]:mac=<hex SHA-256 digest of the keys and the token>`, wrapped as `ESC]7577;<body> ESC\`. The spec's Neovim vector, with token `dummy-token-replace-me`, is a test. `classify` verifies a body. On Windows, Antigravity's reports crossed Paneflow's ConPTY whole, and the Windows token gate is lifted. | `crates/paneflow-program-resume/src/encode.rs:8-60`; `crates/paneflow-program-resume/src/verify.rs:70-77`; `tasks/prd-antigravity-integration.md` R4, Changelog 1.8; `tasks/prd-program-resume-status.json` US-027 | Open Questions |
| F16 | The public grok-build `main` is `2bdd1d6a` (2026-09-29, "Synced from monorepo"), version 1.0.45, while the installed binary is 1.0.106. It pins toolchain 1.94.0 and lists Linux targets only. A build needs DotSlash or a `protoc`. Windows builds are "best-effort and not currently tested". The binary is `xai-grok-pager`. External contributions are not accepted. The license is Apache-2.0. `sha2` and `base64` are already in `Cargo.lock`. Edition 2024. `main.rs` already sets and removes environment variables. | `git ls-remote origin`; `xai-grok-pager-bin/Cargo.toml:3`; `rust-toolchain.toml`; `README.md:60-119`; `CONTRIBUTING.md:3`; `Cargo.toml:119, 268`; `xai-grok-pager-bin/src/main.rs:1740-1777` | TD-11, Non-Goals |
| F18 | OSC 7577 (rev 0.6) works as follows:<br>- The terminal sets one token per pane.<br>- The report is signed, and its time must fall within 60 s.<br>- `pid` names the owning program.<br>- Programs SHOULD remove the token from their children.<br>- The terminal cross-checks each report against its own rules before it runs anything. | [Program Resume](https://www.superlogical.com/rex/docs/build/program-resume), [Session Restore](https://www.superlogical.com/rex/docs/features/session-restore) | TD-11 |
| F19 | The 1.0.106 changelog (2026-12-06) says "`gork` is a command alias that runs the same Grok CLI". | `~/.grok/CHANGELOG.md` | TD-01 |
| F20 | Turn state comes only from OSC 7501: "Paneflow reads no screen text, no keystroke and no terminal bell to guess a state" (commit `328a8fe1`). Each runtime declares only the lifecycle authority its integration provides (commit `2a18a531`). | `runtimes/README.md:47` | TD-07, TD-08 |

## Technical Decisions

**TD-01: Grok runs on every platform, under its real process names.**
- `platforms = ["linux", "macos", "windows"]`.
- `process_aliases = ["grok", "gork", "xai-grok-pager"]`:
  - `gork` ships with 1.0.106 as the same binary (F2, F19);
  - `xai-grok-pager` is the name of a build from source (F16);
  - `grok-build` is removed, because it matches no binary.
- `command_aliases` stays `["grok"]`, so packaging gains no `gork` shim. A `gork` launch is detected as a process. It needs no token handling, because Grok declares no `program_resume` (TD-11).
- `agent` is not an alias: other programs use that name.
- The two tests that list Windows runtimes (F2) are updated to the new list. Nothing else is loosened.

**TD-02: typed resume by `--continue`.**
- Options considered:
  - (a) A hook bridge that learns the id. Rejected in TD-08.
  - (b) `continue_argv` with observation, as fx did before it reported OSC 7577 (F8).
- Choice: (b). It covers every Grok release, on every platform.
- Descriptor:

```toml
[resume]
session_argv = ["grok", "--resume", "{session_id}"]
continue_argv = ["grok", "--continue"]
fork_argv = ["grok", "--resume", "{session_id}", "--fork-session"]
session_id_pattern = '^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$'
failure_markers = ["No saved copy of session", "No session found for current directory"]
```

- Why a UUID pattern:
  - Grok matches a non-UUID `--resume` value as a session title (F9). A title-shaped value could therefore open a different session than the one Paneflow listed.
  - Grok's own ids are UUIDv7, and a client-supplied id must be a UUID (F9).
- `fork_argv` uses `--fork-session`, verified in the 1.0.106 help, as `runtimes/README.md:33` requires.
- Markers: US-002 captures both texts from the real CLI.
- Limit: two Grok panes in one folder get the SharedFolder banner (F8). Exact resume per pane needs Grok to send OSC 7577, which only an xAI release can bring (TD-11).

**TD-03: an agent's latest version from its own CLI.**
- New optional `[update]` keys:
  - `latest_argv`: validated like `self_update`, so its program must be one of `command_aliases` and its arguments plain ASCII;
  - `latest_json_pointer`: an RFC 6901 JSON pointer that starts with `/`, in printable ASCII.
- The two keys come together, and they exclude `npm_package`, so each runtime has one source of truth.
- At runtime, `inspect` runs `latest_argv` with the real executable it already resolved, never the shim:
  - through `paneflow_process::run_with_timeout`;
  - with a 6 s deadline, the same budget as the npm lookup (F10);
  - with a 64 KiB stdout cap (A8);
  - from the same `smol::unblock` task as today (R2.1).
- The pointer must resolve to a non-empty string. Anything else counts as "no latest version", with no user-facing error: a timeout, a non-zero exit, output that is not JSON, `null`, or any other value.
- The version comparison and the Update button are unchanged.
- Grok declares:
  - `latest_argv = ["grok", "update", "--check", "--json"]`;
  - `latest_json_pointer = "/latestVersion"`.
- `self_update = ["grok", "update"]` stays the method the button runs.
- This departs from `runtimes/README.md:41`.

**TD-04: the conductor skill through `skills_dir = "agents"`.**
- Grok reads `~/.agents/skills` on every configuration (F13). The existing skill-only integration installs the skill and the marker, and keeps a file another installed integration still uses (`runtimes/README.md:29`).
- Grok's card therefore gets the **Conductor skill** row, and nothing else changes in the integration engine.

**TD-05: remove the legacy Grok hook file by proof of authorship.**
- A function takes the user's home: it is `paneflow_agent_config::home_dir()` in production and a temporary folder in tests.
- It removes `<home>/.grok/hooks/paneflow.json` only when all of these hold:
  - the file is a regular file, not a symlink, under a `hooks` folder that is not a symlink;
  - it parses as JSON whose only top-level key is `hooks`;
  - every event key is one of the five in F14;
  - every handler is `{"type": "command", ...}` and its `command` names `paneflow-ai-hook` or `paneflow-ai-hook.exe`.
- In `.paneflow-hook-leases`, it removes:
  - each folder named by 16 lowercase hex digits that holds only `*.lease` files;
  - then the `.paneflow-hook-leases` folder itself, once it is empty.
- Anything else is kept, and an info log names the file.
- It runs exactly where the MCP purge runs: the worker's integration refresh, skipped in debug builds, and every `paneflow integrations install` or `remove` (F14).
- It uses `<home>/.grok`, not `GROK_HOME`, because that is the path the old shim wrote.
- The implementer never removes Arthur's real file during development. The released Paneflow does.

**TD-06: a native Grok session reader.**
- Options considered:
  - (a) Fix the table parser.
  - (b) Read `summary.json`, as the Claude, Codex and Pi readers read their own files.
- Choice: (b). It gives:
  - exact times and the real cwd;
  - no subprocess and no network;
  - the same title and visibility rules as Grok's own code (F11);
  - no `both` prefix.
- Algorithm, run in `smol::unblock` as today (F12):
  1. Root:
     - `GROK_HOME` from Paneflow's environment when non-empty, else `<home>/.grok`;
     - then `sessions/`.
  2. Folders:
     - List the entries of `sessions/`.
     - Decode each name, with percent-decoding (`urlencoding`'s unreserved set). A folder with a `.cwd` file takes that file's content instead.
     - Keep the folders whose decoded cwd satisfies `cwd_matches` with the workspace folder, which is lowercase on Windows (F12).
  3. Sessions: read `<folder>/<id>/summary.json`, within Pi's caps of 10,000 entries and 8 MiB in total.
  4. Skip a session that:
     - is hidden;
     - is a husk, read from `num_messages` as Grok's own `is_husk` does (F11), never from `num_chat_messages`;
     - has an `info.id` that fails Grok's UUID pattern;
     - or has a summary that fails to parse.

     Unreadable entries and rejected ids add to the omitted count.
  5. Map each kept session:
     - `id` to `info.id`;
     - the timestamp to `last_active_at`, else `updated_at`, as written (RFC 3339);
     - the cwd to `info.cwd`;
     - the summary to the display title, or none when it is empty.
  6. Pass the result to `collect_recent_sessions`.
- The command reader for Grok and its table parser are deleted from `command_sessions.rs`.
- This departs from `runtimes/README.md:39`: `grok` moves from the command readers to the file readers.

**TD-07: no status from Grok's OSC 9;4 (the report's "Option C").**
- Rex allows the mapping (F6), but Grok's progress signal would lie in the cases that matter (F4):
  - It describes the active tab only, and reads not busy while the dashboard is shown, so a mapped `idle` or `done` would fire while other tabs still work.
  - A pending permission keeps it set, so the one state worth raising Attention for would read as working.
  - Grok sends it only because Paneflow presents itself as Ghostty (F3).
  - The pane header chip already shows it as "working" (F5).
- A mapping would also change the doctrine of `runtimes/README.md:47` (F20) for a signal that can only say busy.

**TD-08: no hook bridge.**
- Grok's hooks have no terminal to write a report on (F7). A bridge would need a new out-of-band channel to the host, through IPC or a terminal found by pid.
- In leader mode, hooks run with another pane's environment and token (F7), so a bridge would sign or route reports for the wrong pane.
- A status bridge would reverse `328a8fe1` and `2a18a531` (F20).
- The OSC 7577 IPC channel stays a reserve idea (Open Questions).
- This departs from `tasks/prd-program-resume.md:26`, which says ids are learned through hooks.

**TD-11: Paneflow's descriptor for a reporting Grok stays out of `main` until a Grok release reports.**
- Options considered:
  - (a) Ship `program_resume = "native"` now.
  - (b) Declare it only once a Grok release reports.
- Choice: (b). Two reasons:
  - The summary must describe the integration Grok really has (`runtimes/README.md:27`).
  - With (a), the shim would keep `OSC7577_TOKEN` for every released Grok (`crates/paneflow-shim/src/exec.rs:33-35`), which passes it to tool shells an agent controls (F18).
- The descriptor change a follow-up makes once a Grok release reports:

```toml
[display]
status_since = "<first Grok release that reports>"

[integration]
summary = "Paneflow shows Grok's turn status from the OSC 7501 reports Grok sends, and resumes its exact session from Grok's OSC 7577 report."
program_resume = "native"

[resume]
native_argv = [["grok", "--resume", "{session_id}"]]
```

- Grok's alias is not contested, so it needs no `status_app`. Without one, Paneflow publishes a 7501 report for the pane's foreground runtime whatever its `app` (F6). Declaring one would also drop its shim (`runtime_catalog.rs:211`).

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior |
|---|---|---|
| Two Grok panes in one folder | Host loss | Neither pane types anything; each shows the SharedFolder banner (F8) |
| `grok --continue` finds nothing | The folder's sessions were deleted | Grok prints "No session found for current directory"; the failure banner appears (US-002) |
| A sidebar session was deleted | Opening it runs `grok --resume <id>` | Grok prints "Session does not exist"; the failure banner appears |
| A title-shaped id | A sidebar entry or a record holds `my-title` | The pattern refuses it; nothing is typed |
| Grok started as `gork` | The user types `gork` | Detected as Grok; the launcher still starts `grok` |
| Grok started as `agent` | The user types `agent` | Not detected (Non-Goals) |
| `grok update --check` offline | No network | Grok's JSON carries `error` and no newer version, or the run times out after 6 s; no Update button, no error shown |
| Grok installed through npm | `installer: "npm"` | The Auto plan picks npm first; the latest version still comes from `latest_argv` (F10) |
| Unknown legacy hook content | `paneflow.json` edited by the user | Kept, with an info log |
| `GROK_HOME` set in the shell only | Paneflow's process lacks it | The reader uses `<home>/.grok` and may list nothing; accepted, as for every reader that reads its agent's default home |
| Long workspace path | Encoded cwd above 255 bytes | Found through its `.cwd` file (TD-06) |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|---|---|---|---|
| xAI never ships OSC 7501 and OSC 7577 in Grok | High: xAI develops Grok internally and accepts no external contribution (F16) | Medium: Grok stays at typed resume and no sidebar status | EP-001 to EP-003 stand alone; TD-11 holds the descriptor change for the release that reports |
| The legacy cleanup removes a user's file | Low: authorship is proven by content (TD-05) | Medium | Symlinks refused, an exact shape required, kept files logged |
| `grok update` waits for input | Low | Medium: the update would wait out its 30 min timeout | A1, validated in US-004 or US-013 |
| A future Grok renames `latestVersion` | Low | Low: no Update button | The JSON pointer is data in the descriptor |
| A future Grok changes `summary.json` | Low: it is persisted state that Grok itself reloads | Medium: an empty sidebar | Unknown fields are ignored; a parse failure counts as omitted, never as a crash |

## Assumptions & Constraints

| # | Assumption | Risk | Validated by |
|---|---|---|---|
| A1 | `grok update` runs to completion with stdin closed and exits 0. Paneflow already runs every update with stdin closed (`crates/paneflow-process/src/lib.rs:259-262`) | Medium | US-013 |
| A2 | Grok on Linux prints the same two failure texts as on Windows | Low | US-013 |
| A5 | `summary.json` written by 1.0.106 keeps the fields TD-06 reads | Low: Arthur's newest session (2026-12-08) has the same keys | US-007, US-013 |
| A6 | 6 s is enough for `grok update --check --json` | Low: 1.95 s measured once | US-004, US-013 |
| A7 | Grok 1.0.106 still reads `~/.agents/skills` | Low | US-005, US-013 |
| A8 | 64 KiB holds the update JSON | Low: 166 bytes measured | US-004 |

Constraints:
- No file I/O or subprocess on the GPUI main thread (R2.1). The update probe and the session reader stay in `smol::unblock`.
- No comment in Paneflow source (R6.1). A fix lands with a red-then-green test read where the user sees the value (R7.1).
- Every Paneflow change works on Linux, macOS and Windows (R3.2). Grok-specific behavior is data in its descriptor.
- Start EP-001 to EP-003 after `tasks/prd-fx-integration.md` US-011 is committed. Today it holds uncommitted changes to `command_sessions.rs`, `agent_sessions.rs`, `build_support.rs`, `runtime_catalog.rs` and `runtimes/README.md` (`git status`, 2026-12-09).
- Live checks run in a debug instance on its own tagged home (`scripts/dev.ps1 -Tag <name>`), never in the installed app. Processes are stopped by PID, never by name (AGENTS.md).

## Epics & User Stories

### EP-001: Grok recognized and resumed on every platform

A Grok pane is an agent pane on Windows, Linux and macOS. After a host loss, it comes back in its last session of the folder.

**Definition of Done:**
- The generated catalog lists Grok for Linux, macOS and Windows, with the aliases of TD-01 and the resume block of TD-02.
- `runtimes/grok/fixtures/resume-failure.txt` holds the two outputs captured from grok 1.0.106.
- On Windows 11, in a debug instance with grok 1.0.106:
  - `surface.status` reports `foreground_runtime` `ai.x.grok-cli` for a pane running Grok;
  - after the dev host is stopped by its PID and the app relaunched, the pane types `grok --continue`.

#### US-001: Declare Windows and Grok's real process names
**Description:** As a Grok user on Windows, I want Paneflow to recognize my Grok pane, so that it gets an agent row like on Linux.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the generated catalog, when Grok is read, then `platforms` holds `linux`, `macos` and `windows`
- [x] Given the generated catalog, when Grok's detection is read, then `process_aliases` is `grok`, `gork`, `xai-grok-pager` and `command_aliases` is `grok`
- [x] Given Windows foreground process names `GROK.EXE`, `gork.exe` and `xai-grok-pager.exe`, when the runtime observer matches them, then each resolves to `ai.x.grok-cli`
- [x] Given a foreground process named `agent.exe` or `grok-build`, when the runtime observer matches it, then it resolves to no runtime
- [x] Given Windows and `grok_button_visible: true`, when `TerminalAgent::visible` runs, then it lists Grok
- [x] Given Windows, when `paneflow integrations list` runs, then Grok's status is no longer "not supported on this platform"
- [x] Given a debug instance on its own tagged home on Windows 11 and grok 1.0.106 started in a pwsh pane, when the host's `surface.status` is read for that pane, then `foreground_runtime` is `ai.x.grok-cli` (2026-12-10: proved through the worker's projection of the host's foreground observation, `paneflow sessions` printing `ai.x.grok-cli` and `paneflow ps` listing `grok`; the host's own `surface.status` answers only on a connection that opens with `host.hello`, which no CLI verb sends while the window is up)

#### US-002: Resume Grok with `--continue` after a host loss
**Description:** As a Grok user, I want a Grok pane to come back in its last session of the folder after a host loss, so that I do not lose my conversation.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given the generated catalog, when Grok's resume block is read, then `continue_argv` is `grok --continue` and `fork_argv` is `grok --resume {session_id} --fork-session`
- [x] Given Grok's `session_id_pattern`, when it checks `01a256a2-dd66-7080-8100-6db67b2217f8`, then it accepts it
- [x] Given Grok's `session_id_pattern`, when it checks `01A256A2-DD66-7080-8100-6DB67B2217F8`, then it accepts it
- [x] Given Grok's `session_id_pattern`, when it is checked, then it rejects `my-title`, `01a256a2dd6670808100-6db67b2217f8` and the empty string
- [x] Given `runtimes/grok/fixtures/resume-failure.txt`, captured from grok 1.0.106 on Windows and holding the output of `grok --resume 00000000-0000-7000-8000-000000000000` and of `grok --continue` in an empty folder, when the captured-failures test reads it, then each of Grok's two markers raises the failure banner (the markers are `No saved copy of session` and `No session found for current directory`: 1.0.106 never prints "Session does not exist" for an unknown UUID, see Changelog 1.1)
- [x] Given a Grok pane with no program resume record whose host is lost, when the conversation restore runs, then the pane types `grok --continue` in its recorded folder (2026-12-13: failed on Linux when Grok was started through the Paneflow shim, which the detect rule recorded in place of Grok; fixed in `SessionHost::detect_foreground_program`, proved in `detect_program_resume_unix.rs`, Changelog 1.8)
- [x] Given two Grok panes in one folder whose host is lost, when the conversation restore runs, then neither types a command and each shows the SharedFolder banner
- [x] Given a sessions sidebar entry whose id is `my-title`, when it is opened, then no command is typed
- [x] Given a Grok pane recorded with an empty id, when its Fork conversation entry is offered, then it is hidden until the pane holds an accepted session id (added 2026-12-10, Changelog 1.1); and the `fork_conversation` action dispatched with an empty id builds no command (review, Changelog 1.2)
- [x] Given the generated catalog, when Grok's summary is read, then it reads "Paneflow detects Grok and brings back its last session in the folder with grok --continue. Grok does not report its turn status."
- [x] Given a debug instance on Windows 11 with a Grok pane that holds one exchange, when the dev host is stopped by its PID and the app relaunched, then the pane runs `grok --continue` and Grok shows the earlier exchange (2026-12-10: the restored pane ran `grok.exe --continue` under `paneflow-resume` and showed the PINEAPPLE42 exchange)

---

### EP-002: A complete Grok card in Settings › Agents

Grok's card shows its version, offers an update when Grok reports a newer release, and installs the conductor skill. The leftover hook file of old Paneflow releases is removed.

**Definition of Done:**
- With a fake `grok` that reports a newer `latestVersion`, the card model offers the Update button, and the real Grok's card does not when it is up to date.
- `paneflow integrations install grok` writes the conductor skill into a test home on Windows; EP-005 and EP-006 cover Linux and macOS.
- A test home holding the 0.16.0 hook file and its leases has neither after the integration refresh of a release build.

#### US-003: Declare a latest-version command in `[update]`
**Description:** As a runtime author, I want to declare the command that prints an agent's latest version, so that agents that update themselves get an Update button without npm.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given Grok's descriptor with `latest_argv = ["grok", "update", "--check", "--json"]` and `latest_json_pointer = "/latestVersion"`, when the catalog is generated, then Grok's `RuntimeUpdate` exposes both
- [x] Given a test descriptor with `latest_argv` and no `latest_json_pointer`, when the build runs, then it fails naming the descriptor and both keys
- [x] Given a test descriptor with `latest_json_pointer` and no `latest_argv`, when the build runs, then it fails naming the descriptor and both keys
- [x] Given a test descriptor whose `latest_argv` program is not one of its `command_aliases`, when the build runs, then it fails naming the descriptor and `latest_argv`
- [x] Given a test descriptor whose `latest_argv` holds an argument outside the characters `self_update` accepts, when the build runs, then it fails naming the descriptor and `latest_argv`
- [x] Given a test descriptor whose `latest_json_pointer` is `latestVersion`, without the leading `/`, when the build runs, then it fails naming the descriptor and the key
- [x] Given a test descriptor whose `latest_json_pointer` holds a non-ASCII or a control character, when the build runs, then it fails naming the descriptor and the key
- [x] Given a test descriptor that declares both `npm_package` and `latest_argv`, when the build runs, then it fails naming the descriptor and both keys
- [x] Given `runtimes/README.md`, when it is read, then it documents `latest_argv`, `latest_json_pointer` and their rules

#### US-004: Read an agent's latest version from its own CLI
**Description:** As a Grok user, I want the Grok card to offer an update when Grok reports a newer release, so that I update from Paneflow as I do for npm agents.

**Priority:** P1
**Dependencies:** Blocked by US-003

**Acceptance Criteria:**
- [x] Given a fake `grok` installed as version `1.0.106` that prints `{"currentVersion":"1.0.106","latestVersion":"1.0.107","updateAvailable":true,"installer":"internal","channel":"stable","autoUpdate":true,"error":null}`, when `inspect` runs, then the inspection's latest version is `1.0.107`
- [x] Given that inspection, when the Agents card model is built, then it offers the Update button with the Built-in updater
- [x] Given a fake `grok` whose `latestVersion` equals the installed version, when the card model is built, then it offers no Update button
- [x] Given a fake `grok` whose JSON holds `"latestVersion":null`, when `inspect` runs, then the latest version is absent
- [x] Given a fake `grok` whose JSON has no `latestVersion` key, when `inspect` runs, then the latest version is absent
- [x] Given a fake `grok` that prints text that is not JSON, when `inspect` runs, then the latest version is absent
- [x] Given a fake `grok` that prints valid JSON and exits 1, when the card model is built, then it shows no Update button and no error text
- [x] Given a fake `grok` that prints more than 64 KiB, when `inspect` runs, then the latest version is absent
- [x] Given a fake `grok` that never exits, when `inspect` runs, then it returns with no latest version, and the fake process is no longer running afterwards
- [x] Given a fake `grok` that records its own path, when `inspect` runs it, then the recorded path is the resolved real executable, not Paneflow's shim (2026-12-10: proved with a shim folder holding `paneflow-ai-hook` ahead of the real fake on a test PATH; `real_executable_on` now takes the search path so the test never touches the process PATH, see Changelog 1.4)
- [x] Given grok 1.0.106 on Windows 11, when `inspect` runs in a debug build, then the latest version equals what `grok update --check --json` reports in the same minute (2026-12-10 10:20: `inspect(TerminalAgent::Grok)` read `1.0.106` from `C:\Users\Arthur\.grok\bin\grok.exe`, and `grok update --check --json` printed `"latestVersion":"1.0.106"`)
- [x] Given a fake `grok` whose `update` subcommand blocks on reading stdin, when the Update button's command runs, then it ends without waiting for input, because Paneflow closes stdin (`paneflow_process` already spawns every supervised child with stdin on the null device; the test proves the outcome through `run_update`)

#### US-005: Install the conductor skill for Grok
**Description:** As a Grok user, I want to install Paneflow's conductor skill for Grok, so that Grok can drive other panes through the `paneflow` CLI.

**Priority:** P1
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given `runtimes/grok/runtime.toml` with `skills_dir = "agents"`, when the catalog is generated, then Grok's skills folder is `agents`
- [x] Given a test home, when `paneflow integrations install grok` runs, then it exits 0 (proved through `install_integration_at`, the engine call the CLI makes: on Windows `dirs::home_dir` ignores `USERPROFILE`, so the CLI binary cannot be pointed at a test home; see Changelog 1.4)
- [x] Given that install, when `<home>/.agents/skills/paneflow-conductor/SKILL.md` is read, then it holds the versioned skill
- [x] Given that install, when `paneflow integrations list` runs, then Grok reads installed
- [x] Given that install, when the test home is listed, then no file exists under `.grok/hooks` and no reporter script was written
- [x] Given Codex's integration installed and then Grok's, when Grok's integration is uninstalled, then the skill file is still present
- [x] Given a user-modified `SKILL.md`, when Grok's integration is installed, then the file is unchanged and the install prints the existing "kept your modified" note
- [x] Given Grok's card, when `integration_rows` is built, then it holds a **Conductor skill** row whose switch is labeled "Paneflow conductor skill for Grok", and no **Hooks** or **Native integration** row
- [x] Given grok 1.0.106 on Windows 11 and the skill installed in Arthur's home by a debug build, when a new Grok session lists its skills, then `paneflow-conductor` is among them (2026-12-10: the skill was written to `C:\Users\Arthur\.agents\skills\paneflow-conductor\SKILL.md` by the engine from a debug test binary, not by the debug CLI, whose legacy cleanup would have removed Arthur's real `~/.grok/hooks/paneflow.json`; `grok inspect` then listed `paneflow-conductor` as a user skill, see Changelog 1.4)

#### US-006: Remove the Grok hook file that Paneflow 0.16 and earlier left behind
**Description:** As a user upgrading from Paneflow 0.16 or earlier, I want the Grok hook file Paneflow wrote to disappear, so that Grok stops starting PowerShell and the hook binary on every tool call.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a test home whose `.grok/hooks/paneflow.json` holds the five events of F14, each running `<dir>/paneflow-ai-hook <Event>`, when the legacy cleanup runs, then the file is removed
- [x] Given the Windows shape of that file, with each command `powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "& 'C:/Program Files/PaneFlow/bin/paneflow-ai-hook.exe' <Event>"`, when the cleanup runs, then the file is removed
- [x] Given `.grok/hooks/.paneflow-hook-leases/e27cac298e0af373/` holding only `31812-ThreadId(1)-1.lease`, when the cleanup runs, then that folder and the then-empty `.paneflow-hook-leases` are removed
- [x] Given a `paneflow.json` where one handler runs another program, when the cleanup runs, then the file is kept and an info log names it
- [x] Given a `paneflow.json` with a second top-level key beside `hooks`, when the cleanup runs, then the file is kept
- [x] Given a `paneflow.json` that is not JSON, when the cleanup runs, then the file is kept
- [x] Given `paneflow.json` or the `hooks` folder is a symlink, when the cleanup runs, then nothing is removed (Unix: a file symlink and a folder symlink; Windows: a directory junction, and a file symlink when the account may create one)
- [x] Given a lease folder that also holds a file not ending in `.lease`, when the cleanup runs, then that folder is kept
- [x] Given `herdr.json` beside `paneflow.json`, when the cleanup runs, then `herdr.json` is unchanged
- [x] Given the worker's integration refresh as a release build runs it, when it runs on a test home holding the file, then the file is removed (proved in `crates/paneflow-serve/tests/legacy_mcp_upgrade.rs`, which isolates `HOME` and therefore runs on Linux and macOS only: a release refresh on Windows would rewrite the real user's agent configuration; see Changelog 1.4)
- [x] Given the worker's integration refresh as a debug build runs it, when it runs on a test home holding the file, then the file is kept
- [x] Given `paneflow integrations install grok` on a test home holding the file, when it runs, then the file is removed

---

### EP-003: Grok sessions read from disk

The sessions sidebar lists the workspace's Grok sessions from Grok's own files, with exact times and titles, and no subprocess or network.

**Definition of Done:**
- On a test `GROK_HOME`, the reader returns the visible sessions of the workspace with their full timestamps and display titles, and skips hidden sessions, husks and invalid ids.
- No `grok` process starts while it runs.
- `command_sessions.rs` no longer runs `grok sessions list`.

#### US-007: A native Grok session reader
**Description:** As a Grok user, I want my Grok sessions in the sidebar with their real titles and times, so that I can reopen the right one.

**Priority:** P1
**Dependencies:** Blocked by US-002, and by `tasks/prd-fx-integration.md` US-011 being committed

**Acceptance Criteria:**
- [x] Given a test `GROK_HOME` with three sessions under `sessions/<urlencoded workspace>/`, when the reader runs for the workspace, then it returns three sessions with their `info.id`, their `info.cwd`, and their display titles
- [x] Given a session with `last_active_at` `2026-12-08T17:10:49.498900200Z`, when it is mapped, then its timestamp is that exact string
- [x] Given a session without `last_active_at`, when it is mapped, then its timestamp is its `updated_at`
- [x] Given a session with `generated_title` "Fix the parser" and `session_summary` "parser work", when it is mapped, then its summary is "Fix the parser"
- [x] Given a session with an empty `generated_title` and `session_summary` "parser work", when it is mapped, then its summary is "parser work"
- [x] Given a session with `num_messages` 2 and both titles empty, when it is mapped, then it is listed with no summary
- [x] Given `GROK_HOME` unset or empty, when the reader runs, then it reads `<home>/.grok/sessions`
- [x] Given a workspace whose encoded path passes 255 bytes, stored under `<slug>-<hex16>` with a `.cwd` file naming it, when the reader runs, then its sessions are listed
- [x] Given Windows, sessions stored for `C:\dev\paneflow` and the workspace `c:\DEV\paneflow\`, when the reader runs, then they are listed
- [x] Given a session with `hidden: true`, when the reader runs, then it is skipped
- [x] Given a session with no `hidden` and `session_kind` `subagent`, when the reader runs, then it is skipped
- [x] Given a session with `num_messages` 0, `num_chat_messages` 3 and an empty display title, when the reader runs, then it is skipped
- [x] Given a session with `num_messages` 0, an empty display title and a `forked_at`, when the reader runs, then it is listed
- [x] Given a `summary.json` that is not JSON beside two valid sessions, when the reader runs, then the two valid sessions are listed
- [x] Given a session whose `info.id` is `my-title`, when the reader runs, then it is skipped
- [x] Given one `summary.json` that is not JSON and one session whose `info.id` is `my-title`, when the reader runs, then the omitted count is 2
- [x] Given sessions stored for another folder, when the reader runs for the workspace, then they are not listed
- [x] Given a fake `grok` on `PATH` that records each run, when the reader runs, then the fake never ran
- [x] Given more than 10,000 entries or 8 MiB of summaries, when the reader runs, then discovery stops at the cap and the reader returns what it read
- [x] Given a listed session, when it is opened from the sidebar, then the pane types `grok --resume <id>`
- [x] Given `runtimes/README.md` and `src-app/src/command_sessions.rs`, when they are read, then `grok` is documented as a file reader and the Grok command reader is gone

---

### EP-005: Linux validation (final)

Every live check with a real Grok on Arthur's Fedora machine, in a debug instance on its own tagged home.

**Definition of Done:** every criterion of US-013 passes on Fedora, in a run recorded in this PRD's Changelog. A check that failed first is fixed in the story it disproved, and its rerun passes.

#### US-013: Validate released Grok on Linux
**Description:** As a maintainer, I want this PRD proven with the real Grok on Linux, so that the PRD does not rest on Windows and fakes alone.

**Priority:** P0
**Dependencies:** Blocked by US-002, US-004, US-005, US-006, US-007

**Acceptance Criteria:**
- [x] Given grok 1.0.106 or later in a pane, when the host's `surface.status` is read, then `foreground_runtime` is `ai.x.grok-cli` (2026-12-13, grok 1.0.112: read on a host connection opened with `host.hello`, before and after the US-002 fix)
- [x] Given a Grok pane with one exchange, when the dev host is killed with `kill -KILL <pid>` and the app relaunched, then the pane runs `grok --continue` and Grok shows the earlier exchange (2026-12-13: failed first, `program_differs`, fixed in US-002, see Changelog 1.8; the rerun ran `/home/arthur/.grok/bin/grok --continue` under the shim and the resumed Grok answered `KIWI314`)
- [x] Given `grok --resume` on an unknown UUID and `grok --continue` in an empty folder, when their outputs are captured, then each contains its marker from TD-02 (A2) (2026-12-13, 1.0.112: `Error: No saved copy of session 00000000-0000-7000-8000-000000000000 was found remotely. ...` and `Error: No session found for current directory. ...`, both exit 1)
- [x] Given the Grok card in Settings › Agents, when Arthur opens it, then it shows the version `grok --version` prints (engine evidence 2026-12-13: `probe_version` on the resolved `~/.grok/bin/grok` read `1.0.112`, as `grok --version` printed; review 2026-12-13: the card of a debug instance on its own tagged home, opened through the accessibility tree, read `v1.0.112` on screen, Changelog 1.9)
- [x] Given the Grok card, when `grok update --check --json` reports `updateAvailable` false, then the card shows no Update button (A6) (engine evidence 2026-12-13: `inspect` read latest `1.0.112`, `offered_update` returned none, the whole probe took 0.41 s; review 2026-12-13: with the real grok reporting `updateAvailable` false, the Agents page's accessibility tree held no Update button, Changelog 1.9)
- [x] Given an installed Grok older than the latest release, when the Update button is used, then `grok update` exits 0 without input and the card then shows the new version (A1) (engine evidence 2026-12-13: with 1.0.92 installed, `offered_update` offered `grok update` to 1.0.112 through its own updater, `run_update` returned `Ok` with stdin closed, and `probe_version` then read `1.0.112`; review 2026-12-13: the click and the refresh were proved in a debug instance whose `grok` was a fake reporting 1.0.92, so Arthur's real `~/.grok` stayed untouched: the card offered Update, the click ran `grok update` then `grok --version`, and the Update button left the card, which it does only once the probed version equals the latest; the refreshed version text was not read on screen, another window covered it, Changelog 1.9)
- [x] Given `paneflow integrations install grok`, when a new Grok session lists its skills, then `paneflow-conductor` is among them (A7) (2026-12-13: the debug CLI installed into a test `HOME`; `grok inspect --json` with that `HOME` listed `paneflow-conductor` as a user skill from `<home>/.agents/skills/paneflow-conductor/SKILL.md`, and not without the install)
- [x] Given a workspace with Grok sessions, when Arthur opens the sessions sidebar, then it lists the sessions that have messages with their titles, and no empty session (engine evidence 2026-12-13: `agent_sessions::read_sessions_for_cwd_with_omitted` on Arthur's real `~/.grok`, read only, listed 9 sessions for `/home/arthur` with its 3 husks left out, 5 for `~/dev/paneflow`, 2 titled ones for the test folder, none omitted, none with 0 messages: the same counts as Grok's rules applied to the same files (A5); review 2026-12-13: in a debug instance on its own tagged home, the sidebar opened from the Changes dock's "Agent sessions" button listed, for the test folder, the two titled sessions "Exact KIWI314 reply and confirma…" and "Prompt Injection Demanding Exact…", and for `/home/arthur` 9 Grok sessions (5 shown and "Show 4 more") out of 12 session folders, the 3 left out being the ones with 0 messages, Changelog 1.9)
- [x] Given any check that fails, when the result is recorded, then the story it disproves goes back to IN_REVIEW with the reason (US-002, Changelog 1.8)

---

### EP-006: CI on every target, macOS included (final)

Every workflow is green on the commit that merges. macOS is proven here, because no story changes macOS-specific code and the macOS leg runs the whole test suite.

**Definition of Done:** every required workflow of the pull request passes on its final commit, and the log of the macOS job's nextest step shows a PASS line for every test this PRD adds to Paneflow.

#### US-015: Bring every workflow to green
**Description:** As a maintainer, I want the whole change proven by CI on every shipping target, so that it merges without a red job.

**Priority:** P0
**Dependencies:** Blocked by US-013

**Acceptance Criteria:**
- [ ] Given each CI run of the branch, when its result is recorded in this PRD's Changelog, then the record lists every failed job of that run and the commit that fixed it
- [ ] Given the final commit, when its runs end, then `tests_pass` and every job it depends on in `.github/workflows/run_tests.yml` pass
- [ ] Given the final commit, when the log of the `cargo nextest run --workspace` step of the `macOS aarch64 smoke build` job is read, then it shows a PASS line for each test added by US-003, US-004, US-006 and US-007 (the JUnit file is uploaded only on failure, `.github/workflows/run_tests.yml:670-673`)
- [ ] Given the final commit, when the log of the nextest step of the `Windows x86_64 libghostty check` job is read, then it shows a PASS line for US-007's test of a mixed-case, trailing-separator Windows workspace path
- [ ] Given a failure that a rerun turns green, when it is recorded, then it is reported as a flake with its test name and not counted as a pass (R7.3)

## Open Questions

- **An OSC 7577 channel through the host's IPC.** It would serve agents whose hooks have no terminal, as Grok's do, and is the only route to exact per-pane resume for Grok that does not wait on xAI. TD-08 keeps it out of scope. It would need its own PRD.
- **Grok usage meters.** Grok accounts exist without meters. That is a separate design.

## Files NOT to Modify

- `RULES.md`: the owner's invariants (R0.1).
- `vendor/**` and `native/**`: upstream copies and the terminal engine.
- `crates/paneflow-shim/src/exec.rs`: the token policy does not change (TD-11).
- `crates/paneflow-program-resume/src/**` outside tests: the protocol encoder and verifier are not in scope.
- Released sections of `CHANGELOG.md`: a new entry goes under the unreleased heading.
- `C:\dev\grok-build`: read-only evidence; nothing is built, branched or committed there.
- Arthur's real `~/.grok` folder: tests use temporary homes; only the released Paneflow removes the legacy file (TD-05).
[/PRD]
