[PRD]
# PRD: fx integration through declared identity and open terminal protocols

> **Frozen on 2026-12-16.** Every epic but the checks of EP-006 is done and recorded here. Those checks moved to [`platform-validation/tasks.md`](platform-validation/tasks.md), with the other PRDs' remaining proofs; this file stays as the reference for the design and its evidence.

## Changelog

| Version | Date | Author | Change |
|---|---|---|---|
| 1.0 | 2026-12-09 | Arthur Jean | Initial PRD, from the Paneflow code at `5ed5fc91`, the fx code at `f539b45a9` (tag `v0.0.19`), and the Rex documentation. Turn status through a declared OSC 7501 identity, exact session resume through fx's own OSC 7577 reports, a complete Settings › Agents row, and fx sessions in the sessions sidebar. 7 epics, 14 stories. Departures: `runtimes/README.md:23` (a contested alias needs `title_prefix`), `runtimes/README.md:35` (every `native_argv` template holds `{session_id}` once), `runtimes/README.md:39` (closed list of session readers), `tasks/prd-mcp-removal.md` Q3 (skill-only install deferred until a user asks), and `tasks/prd-program-resume.md:26` (fx listed among the typed catalog resumes). See TD-01, TD-03, TD-05 and TD-07. |
| 1.1 | 2026-12-09 | Arthur Jean | The macOS validation epic is dropped, on Arthur's rule that a final validation epic exists only when a check needs a real machine. No story changes macOS-specific code, and fx's title, OSC 7501 and OSC 7577 code is the same on Linux and macOS. The macOS leg of CI already runs the whole test suite (`.github/workflows/run_tests.yml`, `macOS aarch64 smoke build`, `cargo nextest run --workspace`), so US-002 and US-007 now require their host tests to build for every Unix target, and US-013 checks that the macOS leg ran them. The Linux epic stays: fx runs only on Linux and macOS, so the live checks with a real fx (A1, A3, A4, A5) need a real Linux machine. Renumbered: EP-007 becomes EP-006, US-014 becomes US-013. 6 epics, 13 stories. |
| 1.2 | 2026-12-09 | Arthur Jean | EP-001 implemented (IN_REVIEW). Departures: (1) TD-01 said the worker is unchanged; US-003's last-but-two criterion (no second Finished after a blocked descendant clears over a root `done`) needed one: `crates/paneflow-serve/src/state.rs` now remembers the declared turn it last notified as Finished (`finished_turn`) and does not notify the same turn again; a `turns` of 0 keeps the previous behavior. (2) Confirmation applies to any runtime that declares `title_prefix` or `status_app`, not only to contested aliases, and `has_launch_shim()` is false for both keys. (3) US-002's desktop fixtures are worker rows recorded in WSL (Ubuntu 26.04) from `worker_fx_status::an_fx_row_survives_a_retitle_and_the_end_of_its_records`: the "before" row from the same tree with the `status_app` confirmation and the hold disabled, where that test fails at the retitle step with `foreground_runtime_id: null`. Linux-only host and worker tests were run in WSL, not on a Linux machine. |
| 1.3 | 2026-12-09 | Arthur Jean | EP-001 reviewed: US-001 and US-003 DONE, US-002 stays IN_REVIEW on its last criterion only (macOS compilation of its host and worker tests), which needs the `macOS aarch64 smoke build` leg on a pushed commit; no defect found. Evidence, local and not tracked: in WSL (Ubuntu 26.04) on a clone of `5ed5fc91` plus the epic's files only, clippy `--all-targets -D warnings` on `paneflow-agent-config`, `paneflow-host` and `paneflow-serve`, 438 tests of `paneflow-agent-config` and `paneflow-serve` (the 4 of `worker_fx_status` included), the 517 tests of `paneflow-host`, and `check-helper-sizes.sh` (shim and ai-hook identical to `5ed5fc91`). Red proof of US-002's first criterion: with the hold and `status_app` disabled in `ViewportTracker::observe`, `an_fx_row_survives_a_retitle_and_the_end_of_its_records` fails at the retitle with `foreground_runtime_id: null`. On Windows: clippy on the same three crates and `paneflow-app`, 410 tests of `paneflow-agent-config` and `paneflow-serve`, 55 of the `paneflow-host` library, and the two desktop tests of US-001 and US-002. |
| 1.4 | 2026-12-09 | Arthur Jean | US-002's last criterion (its host and worker tests compile for `aarch64-apple-darwin`) moves to US-013, which already reads the JUnit report of the `macOS aarch64 smoke build` job: only that leg, on a pushed commit, can prove it, and US-013 is where the PRD collects CI proof (Changelog 1.1). US-002, and with it EP-001, are DONE. US-007 keeps its own macOS criterion for now. |
| 1.5 | 2026-12-09 | Arthur Jean | EP-002 implemented (IN_REVIEW). Departures: (1) US-001's summary criterion is superseded by US-006's longer summary; its catalog test now checks the shared opening only. (2) US-007's third criterion is proven by the desktop decision test on the record's exact argv shape, not inside the host test: `paneflow-app` is a binary crate without a library target. (3) US-007's last criterion (macOS compilation of its host tests) stays unchecked: only the `macOS aarch64 smoke build` leg on a pushed commit can prove it, so it joins US-013 as US-002's did; `crates/paneflow-host/tests/program_resume_launch.rs` is `#![cfg(unix)]`. (4) The fake fx of US-007 is the host's session fixture copied as `fx`; the fixture now treats `--resume` like `argv-dump`, so the restarted `fx --resume <folder>` writes its argv and stays alive. (5) The restore decision takes the recorded program's shape as a parameter (`restore_state_for`), so US-005's test runtime `x` is matched by the same code as the catalog runtimes. Evidence: on Windows, clippy `--all-targets -D warnings` on `paneflow-agent-config`, `paneflow-host` and `paneflow-app`, 114 tests of `paneflow-agent-config`, 62 `program_resume` and `conversation` tests of `paneflow-app` through nextest; in WSL (Ubuntu 26.04) on a clone of `6eaaafc8` plus this epic's files only, `cargo fmt --check`, the same clippy, the same tests plus 36 tests of `program_resume_launch` and `program_resume` (the 2 fake fx tests included), `check-helper-sizes.sh`, `check-source-hygiene.sh` and `check-test-wallclock.sh`. Red proof of US-006's fourth criterion: with the descriptor of `6eaaafc8`, `an_fx_report_naming_its_session_folder_resumes_without_a_banner_in_ask_mode` returns `Offered(AgentShape)`. |
| 1.6 | 2026-12-09 | Arthur Jean | EP-002 reviewed: US-004 to US-007 DONE, no defect found. As for US-002 (Changelog 1.4), US-007's last criterion (its host tests compile for `aarch64-apple-darwin`) moves to US-013, which already reads the `macOS aarch64 smoke build` JUnit report for US-007: only that leg, on a pushed commit, can prove it. US-007's first criterion names `paneflow session inspect`; the command is the host's own CLI, `paneflow-host session inspect`, which the test runs. US-006's failure fixture holds fx's source text, not a capture of the real CLI: US-012 still captures it (A4). Evidence, local and not tracked: in WSL (Ubuntu 26.04) on a clone of `6eaaafc8` plus this epic's files only, `cargo fmt --check`, `check-source-hygiene.sh`, `check-test-wallclock.sh`, clippy `--all-targets -D warnings` on `paneflow-agent-config`, `paneflow-host` and `paneflow-app`, 114 tests of `paneflow-agent-config`, 36 of `program_resume_launch` and `program_resume` (the 2 fake fx tests included), 85 `program_resume`, `conversation` and `agent_resume` tests of `paneflow-app`, and `check-helper-sizes.sh` (shim 401,872 B, ai-hook 372,448 B, resume 444,984 B). Red proof of US-006's fourth criterion, rerun: with fx's descriptor of `6eaaafc8` the test fails with `Offered { .., reason: AgentShape }`, and passes with the epic's. On Windows: 33 `program_resume` and fx `conversation` tests of `paneflow-app` through nextest, `a_windows_session_dir_record_resumes_in_ask_mode` included. |
| 1.7 | 2026-12-09 | Arthur Jean | EP-003 implemented (IN_REVIEW). Departures: (1) A skill-only install fails when the skill cannot be written, where a hook installer only reports a note, because the skill is its whole integration; it then writes no marker. (2) A skill-only integration is never adopted at launch-time upgrade and is left out of `paneflow hooks setup` and `paneflow hooks uninstall`, which install hooks only. (3) Settings rows are built by `integration_rows` in `src-app/src/settings/tabs/agents/dialogs.rs`, which the agent card renders row for row; the US-009 criteria are proven on that model, not on a drawn window, because the card needs the whole `PaneFlowApp`. (4) The installed-state file list of US-008 also holds `agent-config.lock`, the config write lock every install takes; it is not a hook or reporter file. (5) No `CHANGELOG.md` entry: the file holds another session's uncommitted work. Evidence, local and not tracked: on Windows, clippy `--all-targets -D warnings` on `paneflow-agent-config`, `paneflow-agent-integrations` and `paneflow-app`, 206 tests of the two crates, 36 launcher and Settings tests of `paneflow-app`, and `check-source-hygiene.sh`; in WSL (Ubuntu 26.04) on a clone of `2e6d015c` plus this epic's files only, `cargo fmt --check`, the same clippy, 214 tests of the two crates (`fx_cli` and the skill-only tests included), 53 launcher and Settings tests of `paneflow-app`, `check-source-hygiene.sh`, `check-test-wallclock.sh` and `check-helper-sizes.sh` (shim 401,872 B, ai-hook 372,448 B, resume 444,984 B, unchanged). Red proof of US-010's first criterion: on Windows, without the platform filter in `launcher_runtimes`, `the_launcher_lists_fx_and_pi_only_where_they_run` fails with fx and Pi listed. |
| 1.8 | 2026-12-09 | Arthur Jean | EP-003 reviewed: US-008 to US-010 DONE after two fixes. (1) Blocking: the platform filter of US-010 broke `build_support::tests::a_runtime_added_without_rust_edits_compiles_into_the_launcher_and_visibility_table` on Windows and macOS, because its added runtime `alpha` declares `platforms = ["linux"]` and the generated launcher no longer lists it there (observed on Windows: `left: []`, `right: ["alpha"]`; Changelog 1.7 reported the two crates green on Windows). The fixture now declares all three platforms, and the generated program asserts that `launcher_runtimes` lists only runtimes that support the current platform. (2) Non-blocking: installing fx over a conductor skill that Codex wrote at an earlier Paneflow version reported "kept your modified" and wrote no fx record, which left the file orphaned once both were removed. An install now treats the recorded fingerprint of any runtime that shares the skill file as Paneflow's copy (`recorded_by_a_runtime_sharing`); red then green in WSL with `fx_updates_an_older_copy_another_integration_recorded_in_the_shared_folder`. Still open: the Settings switch extracts the hook helpers before a skill-only install, which needs none, so an extraction failure blocks the fx skill; and `CHANGELOG.md` has no EP-003 entry (Changelog 1.7, departure 5). Evidence, local and not tracked: on Windows, `cargo fmt --check` and clippy `--all-targets -D warnings` on `paneflow-agent-config`, `paneflow-agent-integrations` and `paneflow-app`, 206 tests of the two crates (`fx_integration_is_refused_on_windows` included) and 52 launcher and Settings tests of `paneflow-app` through nextest; in WSL (Ubuntu 26.04) on a clone of `2e6d015c` plus this epic's files only, `cargo fmt --check`, `check-source-hygiene.sh`, `check-test-wallclock.sh`, the same clippy, 215 tests of the two crates (`fx_cli` and the skill-only tests included), 53 launcher and Settings tests, and `check-helper-sizes.sh` (shim 401,872 B, ai-hook 372,448 B, resume 444,984 B, unchanged). US-009 is proven on the `integration_rows` model and the install path, not on a drawn Linux card; the live card is part of US-012. |
| 1.9 | 2026-12-09 | Arthur Jean | EP-004 implemented (IN_REVIEW). Departures: (1) The reader takes the program to run as a parameter, and its tests run a fake fx by absolute path rather than through `PATH`, because `PATH` is shared by every test of the process; "no fx on `PATH`" is proven with a program name absent from `PATH`, which takes the same not-found branch. (2) The error text of a failed `fx sessions --json` is proven by `fx_failure_text`, which builds the logged line, and by an end-to-end run with exit 1 that lists nothing; the log line itself is not captured. (3) Opening a session does not create a pane: the sidebar types `fx --resume <id>` into the pane it was opened from, after checking that the pane is still in the workspace folder the list was read for, as for every other reader. The proof is the resume command table; the live open is US-012's. (4) A skipped id adds to the omitted count the reader returns, beside the sessions dropped past the cap. (5) Out of scope but blocking the gate: `agent_sessions::tests::enabled_session_agents_from_config_uses_visible_session_capable_agents` failed on Windows since US-010, which hides OpenCode there; its expectation now keeps only the agents of the current platform, and it pins `fx_button_visible` to false. |
| 1.10 | 2026-12-09 | Arthur Jean | EP-004 reviewed: US-011 DONE, no defect found. Departure 3 of Changelog 1.9 was incomplete: a click on a row types `fx --resume <id>` into the pane the sidebar was opened from, after checking its folder, and dragging the row onto a pane opens a new pane in the session's `workspace_root` (`PaneEvent::DropSessionSplit`, `src-app/src/app/event_handlers/mod.rs`) and types the same command there, which is the Definition of Done's shape; both build the command through `resume_command`, proven by the resume command table, and the session's folder is `workspace_root`, proven by `fx_sessions_map_their_id_time_root_and_title`. A session whose id fx's pattern rejects joins the count shown as hidden older sessions, as the criterion asks. The sessions group of fx is scanned only where fx's runtime supports the platform, so Windows never runs `fx`. Evidence, local and not tracked: on Windows, 107 `command_sessions`, `sessions_sidebar`, `agent_sessions`, `runtime_catalog` and `build_support` tests of `paneflow-agent-config` and `paneflow-app` through nextest (the `fx.cmd` fake included); in WSL (Ubuntu 26.04) on a clone of `ac78c330` plus this epic's files only, `cargo fmt --check`, `check-source-hygiene.sh`, `check-test-wallclock.sh`, clippy `--all-targets -D warnings` on `paneflow-agent-config` and `paneflow-app`, the 114 tests of `paneflow-agent-config`, and 138 `command_sessions`, `sessions_sidebar`, `agent_sessions`, `program_resume` and `conversation` tests of `paneflow-app`, the shell fake fx of `the_fx_reader_runs_fx_sessions_json_in_the_workspace_folder` included. The live list and open with a real fx stay with US-012. |
| 1.11 | 2026-12-13 | Arthur Jean | EP-005 run on Arthur's Fedora 45 machine (GNOME, Wayland), in a debug instance of `67ea31f9` on its own home (`scripts/dev.sh --tag fxval` equivalent), with the official fx 0.0.20 build from `releases.fx.sh` (checksum checked) in a scratch folder put first on the panes' `PATH` through a scratch `ZDOTDIR`, so the installed fx 0.0.18 was never run or upgraded; fx kept its real `~/.fx`, so the resume rule `under(~/.fx/sessions/v2)` applied as written. The PRD was written against code that `tasks/prd-rex-protocol-alignment.md` has since replaced: `title_prefix`, `native_argv`, `failure_markers`, the offer banner and the typed `fx --continue` are gone, and resume is decided by the host's rules; each check was judged on the behavior it names. Results, evidence local and not tracked in `tasks/fx-ep005/`: (1) passed: `fx` showed an fx row before any key (`a3-fx-row-before-any-key.jpg`); after the first turn fx retitled the pane `Single-Word Reply Request` and the row stayed, Idle while the pane was shown (`c1-retitled-row-seen-idle.jpg`, the row's done was already seen) and in the Done group with its Done badge when the turn ended while another workspace was shown (`c1-retitled-row-done.jpg`). (2) passed: `fx -c` resumed the titled session, with no `fx v` title at any point, and `paneflow status` read the fx agent at the first 0.5 s poll, before any turn (`c2-fx-c-row-before-turn.jpg`; A2 holds). (3) passed: in `fx --ask`, a background subagent asked to run `touch probe.txt`, the worker published `waiting_for_input` with fx's message and the sidebar showed the row under Need you (`c3-need-you-lent-approval.jpg`; the session's `declared_status` read `blocked`, `kind` `permission`). fx 0.0.20 lends a waiting subagent's approval to the prompt of the agent on screen (`lendApproval`, `src/core/app/app_agents_runtime.zig:1881` at `v0.0.20`), so the root record was `blocked` too and TD-02's descendant escalation was not the path that carried it; a second run with the full transcript open, which skips the lending, had fx route the approval to the parent agent instead ("Answer with the subagent tool"), so nobody was asked and fx reported `working`. A3: a subagent did wait on the person; a blocked descendant under a root that is not blocked was not produced live, and stays proven by US-003's host tests only. (4) passed: after one saved turn, `paneflow resume records --session <id>` read `trusted by fx: fx --resume /home/arthur/.fx/sessions/v2/QvBbG5MNRoph`; `kill -KILL` of the dev host, then a relaunch of the desktop, brought the pane back running exactly that argv (from `/proc/<pid>/cmdline`, cwd the workspace folder), with no banner, and fx printed `session resumed` and the three earlier exchanges (`c4-host-killed.jpg`, `c4-resumed-after-relaunch.jpg`; A1 and A5 are moot, the banner no longer exists). (5) superseded, see the criterion: `fx --resume zzzzzzzzzzzz` printed `fx: saved session not found.` and exited 1 (A4 holds), and the folder form a restore runs, `fx --resume /home/arthur/.fx/sessions/v2/zzzzzzzzzzzz`, printed `fx: <folder> is not a session folder in this profile` and exited 2, which no marker of TD-04 would have matched (`c5-resume-unknown.txt`). (6) passed: `paneflow integrations install fx` with `HOME` and `PANEFLOW_HOME` in a scratch folder exited 0 and wrote only `.agents/skills/paneflow-conductor/SKILL.md` and its two integration records; fx started on that `HOME` (with `FX_HOME` naming the real `~/.fx` for its sign-in) listed `paneflow-conductor` under `/skills` as Agents, Global (`c6-fx-skills-lists-conductor.jpg`). (7) not run: `fx sessions --json --limit 100` in the workspace folder returned the session (`QvBbG5MNRoph`, `Single-Word Reply Request`), but the sidebar opens only from the dock's "Agent sessions" button, `client.dispatch_action` offers no action for it, and the desktop's input was held by another agent's neo-compute session for the whole run; US-012 stays BLOCKED on this check. Found, outside this PRD and not fixed: `paneflow resume records` without `--session` lists every record of a zsh pane as `untrusted (shell_unsupported)`, because `session.resume_records` reads `SessionHost::list`, which drops the launch environment since `dc315d1b` (`without_launch_environment`, `crates/paneflow-host/src/host.rs:340`), so the `ZDOTDIR` that `resume_launch::delivery` reads is missing; `--session` goes through `inspect`, which keeps it, and the restore itself is unaffected. Also found, not fixed: `paneflow send --submit` toward an fx pane delivers a bracketed paste, and fx 0.0.20 answers it with "The terminal blocked fx from reading the clipboard, so fx turned off paste events. Paste again." and drops the text, so the conductor skill's main write path does not reach fx; the run typed prompts with `paneflow send` (no paste) followed by `surface.send_text` with `submit` and `paste` false. Also observed for `tasks/prd-rex-protocol-alignment.md` US-030 (A3): fx started in a pane showed its row before any key. |
| 1.12 | 2026-12-13 | Arthur Jean | Check (7) of EP-005 passed in the same debug instance: the dock's "Agent sessions" button, pressed through the accessibility tree with `agent-desktop` once a Changes tab made the dock draw its header, opened the sessions sidebar for the `fxval` workspace, which listed the fx session `Single-Word Reply Request` (2h ago) under an fx group (`c7-sessions-sidebar-lists-fx.jpg`, local and not tracked). US-012 moves to IN_REVIEW. Found, not fixed: the sidebar's session rows carry no accessible role or label (`src-app/src/app/sessions_sidebar.rs`), so a screen reader or an accessibility client cannot read or open them; the proof had to come from a screenshot. |
| 1.13 | 2026-12-13 | Arthur Jean | EP-005 reviewed: US-012 DONE, no defect found. Every check is a manual observation, read back from the evidence of Changelog 1.11 and 1.12 (local and not tracked, `tasks/fx-ep005/`): the Done badge after the retitle, the row of `fx -c` before any turn, the Need you row of the lent approval, the resumed exchange with no banner, the two captured failure outputs, the conductor skill listed by fx, and the fx session in the sessions sidebar. Check (6) holds against the real skill folders: Arthur's `~/.claude/skills` already holds a `paneflow-conductor`, but fx listed only one skill, from its Agents source, which on the real `HOME` would list every skill of `~/.agents/skills`, and that folder has no conductor; the listed copy is the scratch install. Check (5) is accepted as superseded: the capture exists and `runtime_catalog::tests::no_runtime_keeps_a_captured_resume_failure` forbids the fixture file (rerun, passes). The epic changes no code. Outside this PRD, confirmed and not fixed: `SessionHost::resume_records` without a session reads `list`, whose summaries pass through `without_launch_environment` (`crates/paneflow-host/src/host.rs:340, 955`), so `shell_delivery` never sees `ZDOTDIR` and every zsh record reads `shell_unsupported` (`crates/paneflow-host/src/host/resume.rs:683-701`). Evidence: `cargo fmt --check`, `check-source-hygiene.sh`, and the 21 `runtime_catalog` tests of `paneflow-agent-config` on `4ac8c249` plus this PRD's files. |
| 1.14 | 2026-12-16 | Arthur Jean | Frozen. The remaining checks of EP-006 are superseded by `tasks/platform-validation/brief.md` and its `tasks.md`, which group every PRD's remaining proofs by machine. The status file is removed. |

## Problem Statement

Paneflow users who run fx (vercel-labs/fx) in a pane on Linux or macOS lose its agent row and its exact session. fx is one of the two agents in Paneflow's reference capture (`DESIGN.md` 1.4), yet its descriptor is detection only (`runtimes/fx/runtime.toml`: `hook_adapter = "none"`, no `program_resume`, no `native_argv`, no `[sessions]`).

The verified mechanism, from the code:

1. `fx` is a contested alias (the JSON viewer has the same name), so the host keeps an `fx` observation only while the pane title starts with `fx v` (`crates/paneflow-agent-config/build_support.rs:66, 446-453`; `crates/paneflow-host/src/viewport_scan.rs:117`).
2. fx replaces that title with the session title as soon as the session has one, and a resumed session has one from its first frame (fx `src/core/app/app_session_runtime.zig:4835-4851`).
3. From then on the worker publishes no `foreground_runtime_id` for the pane (`crates/paneflow-serve/src/state.rs:1162`), the desktop row loses its runtime (`src-app/src/app/host_agents.rs:226-229`), and a Finished row without a runtime is dropped (`src-app/src/app/host_agents.rs:343-345`). A resumed fx session never gets an agent row at all.
4. fx 0.0.19 (2026-12-08) sends a signed OSC 7577 report, and Paneflow already hands it the pane token, because fx has no launch shim to strip it (`runtime_catalog.rs:193-195`). The report's argv is `fx --resume <session folder>`, which no `native_argv` template can express. After a host loss, Paneflow therefore shows the offer banner "Paneflow does not recognize these agent arguments" and cancels the typed `fx --continue` it used to run (`src-app/src/terminal/program_resume.rs:137, 167-169`; `src-app/src/terminal/view/program_resume_banner.rs:39-44`).
5. The descriptor's id pattern `[A-Za-z0-9]{12}` rejects any fx id that holds `-` or `_`. fx ids are 12 base64url characters that never start with `-` (fx `src/core/session/session_layout.zig:71-79`), so about 31 % of them, 1 - (62/63)(62/64)^11, are rejected.

Claude Code, Codex, Antigravity and Pi users get a live row and an exact resume. This gap matters because Paneflow is a cockpit for coding agents, and following and resuming the agent is that promise.

**Why now:** fx already speaks both protocols, OSC 7501 since 0.0.14 and OSC 7577 since 0.0.19, and Paneflow's protocol paths are agent-agnostic and shipped (`tasks/prd-program-resume-status.json`, `tasks/prd-antigravity-integration-status.json`). Since 0.0.19, the restore of an fx pane has regressed from an automatic typed resume to a banner (point 4). Everything left is on Paneflow's side.

## Overview

The integration follows Rex's model: the program declares, the terminal presents, and a trust rule bounds what Paneflow runs without asking (R1, R2, R3). fx needs no change.

1. **Declared identity (EP-001).** A contested alias is confirmed by the `app` key of the pane's OSC 7501 report, which fx sends with every report (F1). The title prefix stays as a second proof, for fx before 0.0.14. Once a process is confirmed, the confirmation holds for that process's life. Separately, the host publishes a descendant record that is `blocked`, so a background subagent waiting on the user raises Attention (F3, R1).
2. **Exact resume (EP-002).** A new placeholder, `{session_dir}`, lets a `native_argv` template name a session folder by its shape: an absolute path whose parent ends with declared components and whose last component is a session id. fx then becomes a `native` runtime like Pi, and Paneflow resumes its report without asking (TD-03, TD-04).
3. **Settings › Agents (EP-003).** fx gets a skill-only integration that installs the `paneflow-conductor` skill into `~/.agents/skills`, which fx reads (F7). Native runtimes (fx, Pi) show a row naming their native integration instead of no row. fx and Pi leave the Windows launcher, where neither runs.
4. **Sessions sidebar (EP-004).** A session reader runs fx's public `fx sessions --json`, whose fields fx only ever adds (F6).
5. **Validation and CI (EP-005, EP-006).** Real fx on Fedora, then every CI workflow green. macOS is proven by the CI leg that runs the whole suite on macOS, including the Unix host tests of US-002 and US-007: no check needs a real Mac.

## Non-Goals

- **Any change to fx.** fx implements both specifications as written. Asking fx to keep `fx v` in its title would freeze a heuristic. Asking it to report the id instead of the folder would make the report depend on `FX_HOME` at restore time (R2).
- **Identifying a runtime from OSC 7501 alone.** `app` only confirms an observation whose process name is already one of the runtime's `process_aliases`. A program cannot claim an agent identity by printing `app=fx`.
- **An Update button for fx.** Paneflow learns a newer version only from npm (`src-app/src/agent_updates.rs:167, 197, 494-506`), and the fx CLI has no npm package (F8). fx also updates itself: it checks 10 s after start and then every 30 min, and restarts when idle (F8). No `[update]` block, as for Antigravity.
- **fx usage meters.** `fx usage --json` reports three different sources (AI Gateway budget, ChatGPT plan windows, Grok), needs a sign-in and the network, and exits 1 unless its status is `ready` (F9). Its ChatGPT windows describe the same account as Paneflow's Codex meter. Mapping it onto `UsageAgent` (`crates/paneflow-agent-config/src/usage/accounts.rs:23-31`) is a separate design. See Open Questions.
- **A hook adapter for fx.** fx needs no hook for status or resume, and its Claude settings bridge is off by default (fx `src/hooks/config.zig:45`).
- **A skill for Pi.** Pi's skill folder is not verified, and `runtimes/README.md:29` says to leave `skills_dir` out in that case.
- **Changing the worker's retention of the last observation** (`crates/paneflow-serve/src/state.rs:1163-1166`). It serves every runtime, and EP-001 removes the fx-specific loss without it. See Open Questions.
- **Escalating a descendant `working`, `done` or `error` record.** Only `blocked` waits on the user (TD-02).
- **WSL panes and Windows.** fx ships for Linux and macOS only (F10), and a WSL pane gets no OSC 7577 token (`crates/paneflow-host/src/program_resume.rs:37-42`).
- **Public documentation on paneflow.dev.** It is written by hand in the site repository.

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, mandatory before every commit and push
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints, on the Windows host and on Linux in WSL
- `cargo nextest run --workspace --locked --profile ci` - the CI test runner, on the crates a story touches locally, and in full in EP-006
- `bash scripts/check-source-hygiene.sh` - no comment in Rust, shell or PowerShell, nothing after a test module (R6.1, R6.3)
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in a test (R2.3, R7.2)
- `bash scripts/check-helper-sizes.sh` - after nextest on Linux x86_64, for every story that changes the generated runtime catalog, which `paneflow-shim` embeds (`crates/paneflow-shim/src/exec.rs:33-35`)
- `cargo deny check advisories licenses sources` - only when a story changes `Cargo.lock`

## Research Findings

Paneflow paths are relative to the repository. fx paths are relative to the fx repository at `f539b45a9`.

| # | Finding | Source | Drives |
|---|---|---|---|
| F1 | fx sends `ESC]7501;state=idle:app=fx ESC\` on the first tick of its main loop, before any turn, and `app=fx` in every later report. A test asserts the first idle report. fx never sends the `7501;?` query. It sends `state=clear` when it exits or suspends. | fx `src/ui/terminal/program_status.zig:16-19, 64-74, 127-147, 440-442`; `src/core/app/app_worker_runtime.zig:1085-1088, 1197-1205, 2896-2897` | TD-01, US-002 |
| F2 | The host keeps `app` on every record (`ProgramStatusReport`), and `published()` inherits it from an ancestor. Done and error records survive process exit and the prompt mark (OSC 133 A). Typed input removes them. Working, blocked and idle records are dropped on exit. | `crates/paneflow-terminal-ghostty/src/model.rs:464`; `crates/paneflow-host/src/program_status.rs:68-72, 127-143, 157-178`; `crates/paneflow-host/src/runtime.rs:1455-1460, 1579-1581, 1802` | TD-01 |
| F3 | fx writes one record per subagent, `id=subagent/<id>`, that can be `blocked` (permission or question) while the root record follows the agent on screen. The host publishes the root record whenever one exists. | fx `src/ui/terminal/program_status.zig:162-197, 700-706`; `app_worker_runtime.zig:1110-1125`; `crates/paneflow-host/src/program_status.rs:149-155` | TD-02, US-003 |
| F4 | The turn counter increments when `current()` moves from not working to working. | `crates/paneflow-host/src/program_status.rs:82-96` | TD-02 |
| F5 | fx's report argv is `[exe, "--resume", value]`. `exe` is `argv[0]` when it is a bare name, else the path of fx's own binary. `value` is the realpath of the session folder, or the bare id when the report would pass 2048 bytes. `--resume` with a value that starts with `/` resolves the realpath of the folder and refuses one that is not directly inside fx's own v2 sessions root. A report is sent only when the terminal set `OSC7577_TOKEN`, and only when the main chat's session changes. | fx `src/ui/terminal/program_resume.zig:61-107`; `src/main.zig:654-661`; `app_session_runtime.zig:4575-4589, 4630-4655, 4712-4718`; `src/core/session/session_layout.zig:21-62`; `src/core/cli/cli_surface.zig:161-168` | TD-03, TD-04 |
| F6 | `fx sessions --json` lists the current workspace (realpath of `.`) by default, newest first, with at most 100 sessions per page. Its shape is `{"kind":"sessions","count":N,"sessions":[{id,title,preview,workspace_root,origin_workspace_root,created_at_ms,updated_at_ms,history_len,conversation_language}]}`, with `has_more` and `next_cursor` when another page exists. A session without a title reads `"Untitled session"`. An empty list is `{"kind":"sessions","count":0,"sessions":[]}` with exit 0. A failure prints `{"kind":"sessions","error":..,"code":..}` and exits 1. fx's `RULES.md:56` states that `--json` fields are only added. | fx `src/core/cli/cli_surface.zig:487, 5284, 5344-5349, 7207-7240`; `src/core/output/output_contracts.zig:1224-1232, 3636-3715`; `src/core/session/session_display_metadata.zig:16`; `RULES.md:56` | TD-07, US-011 |
| F7 | fx reads global skills from `~/.agents/skills` and `~/.claude/skills`, among others. | fx `src/builtins/skills.zig:30-43` | TD-05, US-008 |
| F8 | fx installs to `~/.local/bin` and upgrades from `releases.fx.sh`. It checks for an update 10 s after start, then every 30 min, and restarts for it when idle. The only npm package in the repository is the `libfx` SDK. | fx `README.md:42`; `src/core/upgrade/auto_upgrade.zig:11-12`; `CHANGELOG.md` 0.0.19; `sdk/package.json` | Non-Goals |
| F9 | `fx usage --json` (schema 2) reports `source` `ai_gateway`, `chatgpt` or `grok`, needs a sign-in, and exits 1 unless its status is `ready`. | fx `src/core/output/output_contracts.zig:1269-1272, 1340-1353, 1420-1472`; `src/core/cli/cli_surface.zig:3271-3290` | Non-Goals |
| F10 | fx builds and upgrades for macOS and Linux only, on x86_64 and arm64. | fx `.github/workflows/ci.yml:545-551`; `src/core/upgrade/upgrade_helpers.zig:114-134` | Non-Goals |
| F11 | OSC 7501 first shipped in fx 0.0.14 ("Compatible terminals can show when fx is working, finished, or waiting for your input"), and OSC 7577 in 0.0.19. | fx `CHANGELOG.md` 0.0.14 and 0.0.19; commits `4681f7831` and `d116c8585` | US-001, Edge cases |
| F12 | The restore decision runs on the GPUI main thread: `plan_program_resume` calls `restore_state`, which matches templates in memory. `{absolute_path}` is checked with `Path::is_absolute()` only. `{session_id}` goes through `accepts_session_id`, which checks the shared id rule and the runtime pattern. | `src-app/src/terminal/view/program_resume_banner.rs:25-37`; `src-app/src/terminal/program_resume.rs:83-151`; `src-app/src/agent_resume.rs:25-45`; `src-app/src/agent_sessions.rs:423-430` | TD-03, US-005 |
| F13 | A runtime without a hook installer is `DetectionOnly`. Install refuses it, the skill is installed only after hooks, and the Settings row is hidden for it. Uninstall removes the shared skill file when its bytes are Paneflow's copy. | `crates/paneflow-agent-integrations/src/integrations.rs:52-61, 420-441, 583-634, 667-699, 715-730`; `src-app/src/settings/tabs/agents/dialogs.rs:345-398` | TD-05, TD-06 |
| F14 | The launcher list has no platform filter: `launcher_runtimes` keeps any runtime whose visibility key is true, although fx's and Pi's descriptors declare `platforms = ["linux", "macos"]` and `Runtime::supports_current_platform()` reads that list. The integration installer already refuses an unsupported platform. | `crates/paneflow-agent-config/src/runtime_catalog.rs:198-211`; `src-app/src/agent_launcher.rs:193-205`; `runtimes/fx/runtime.toml`, `runtimes/pi/runtime.toml`; `crates/paneflow-agent-integrations/src/integrations.rs:591-596` | US-008, US-010 |
| F15 | Command-based session readers (Gemini, Grok) run their CLI in the workspace folder with a 15 s deadline and a 4 MiB stdout cap, from `smol::unblock`. | `src-app/src/command_sessions.rs:8-9, 19-60`; `src-app/src/app/sessions_sidebar.rs:95` | TD-07 |
| R1 | OSC 7501: `app` is "a stable identifier for grouping, filtering, icons". A record's id is a path, so children nest under parents. When records disagree, "the terminal decides which to show". | [Program Status](https://www.superlogical.com/rex/docs/build/program-status) | TD-01, TD-02 |
| R2 | OSC 7577: the report names the program to bring back with resolved values, and the terminal cross-checks every report against its own rules before it runs anything. | [Program Resume](https://www.superlogical.com/rex/docs/build/program-resume), [Session Restore](https://www.superlogical.com/rex/docs/features/session-restore) | TD-03 |
| R3 | Rex's built-in rules match a command with matchers such as `rex.match.under(dir)`, which bounds a path to a folder. | [Resume Rules](https://www.superlogical.com/rex/docs/customize/resume-rules) | TD-03 |

## Technical Decisions

**TD-01: identity is the title or the declared `app`, held for the process's life.**
- Options considered:
  - (a) Ask fx to keep `fx v` in its title. That needs an fx change and keeps a heuristic.
  - (b) Hold the title confirmation for the process's life. That fixes a new session but not a resumed one, whose first title is the session title (Problem Statement, point 2).
  - (c) Confirm from the verified OSC 7577 report. fx reports only after its first saved turn, only from 0.0.19, and never in a WSL pane or with mode `off` (F5).
  - (d) Confirm from the published OSC 7501 record's `app`.
- Choice: (d), plus the title, plus a hold. A new descriptor key, `[detection] status_app`, names the expected `app`. A contested alias needs `title_prefix`, `status_app` or both. fx declares both. An observation is confirmed when the title starts with the prefix, or when the published record's `app` equals `status_app`, or when the previous confirmed observation has the same `identity()` (runtime id, pid and start time, `runtime_observer.rs:24-29`).
- Where: in the host's viewport scan, where the title check runs today (`ViewportTracker::observe`, `crates/paneflow-host/src/viewport_scan.rs:112-136`), which already holds the published record and the previous confirmed observation. The worker and the desktop are unchanged.
- Why the hold: typed input removes a `done` record (F2), so `app` vanishes between a turn's end and the next report.
- Stale records: a record from an earlier fx confirms a later JSON viewer only when fx died without clearing its records and the viewer started without typed input. fx clears its records when it exits or suspends (F1). Working and idle records are dropped at exit, and done and error records are dropped by typed input (F2). The remaining case is accepted (Risks).
- `has_launch_shim()` must stay false for every contested alias, whatever its keys: a shim named `fx` on `PATH` would shadow the JSON viewer. Today it reads only `title_prefix` (`runtime_catalog.rs:193-195`).
- This departs from `runtimes/README.md:23`.

**TD-02: publish a blocked descendant.**
- When the root record is not `blocked` and another record is, `published()` returns the most recently updated `blocked` record, with its `kind`, `msg` and inherited `app`.
- Every other choice is unchanged: the root wins, and with no root, the most recently updated record wins.
- The turn counter keeps counting on the root-first record (`current()`, F4), so a subagent's prompt neither starts nor ends a turn.
- Only `blocked` escalates. The specification defines it as the state that waits on the user (`kind` permission, question or auth, R1). A subagent's `working` or `done` under an idle root would delay or hide the end of the user's turn.

**TD-03: a `{session_dir}` placeholder, matched by shape.**
- Options considered:
  - (a) Relax the rule to accept `{absolute_path}` alone. That trusts any absolute path.
  - (b) Bound the folder to declared roots, as `rex.match.under` does (R3). This needs `FX_HOME` at restore time, and fx's realpath breaks a lexical match under a symlinked home. A filesystem check is not allowed in the decision, which runs on the main thread (F12, R2.1).
  - (c) A shape: the argument is an absolute path, every component is a normal name (no `.`, `..` or empty component), the components before the last one end with the runtime's `[resume] session_dir_parent`, and the last component passes `accepts_session_id`.
- Choice: (c), compared by path components, so it holds for every separator (R3.2): the argument is absolute (`Path::is_absolute`), and every component after its prefix and root (`Component::Prefix`, `Component::RootDir`) is a `Component::Normal`. It reads no file.
- Why it is enough:
  - fx refuses any folder that is not directly inside its own v2 root after resolving links (F5). A matching argv therefore reopens a real fx session of the same user, exactly what `{session_id}` already trusts.
  - The report is signed with the pane token, so only the pane can write it.
  - It is stricter than `{absolute_path}`, which Pi's template already trusts.
- Grammar:
  - A `native_argv` template holds exactly one of `{session_id}` or `{session_dir}`. The rules for `session_argv`, `continue_argv` and `fork_argv` do not change.
  - `{session_dir}` needs a non-empty `session_dir_parent`, whose components match `[A-Za-z0-9._-]+`, excluding `.` and `..`.
  - `{session_dir}` is refused in `session_argv`, `continue_argv` and `fork_argv`, because typed restore substitutes only `{session_id}` (`agent_resume.rs:60-93`).
- This departs from `runtimes/README.md:35`.

**TD-04: the fx resume descriptor.**

```toml
[integration]
program_resume = "native"

[resume]
session_argv = ["fx", "--resume", "{session_id}"]
continue_argv = ["fx", "--continue"]
session_id_pattern = '^(?:\d+-\d+-[0-9a-f]{16}|[A-Za-z0-9_][A-Za-z0-9_-]{11})$'
session_dir_parent = ["sessions", "v2"]
failure_markers = ["fx: saved session not found."]
native_argv = [
    ["fx", "--resume", "{session_dir}"],
    ["fx", "--resume", "{session_id}"],
]
```

- The second template covers the id fallback for long paths (F5).
- `continue_argv` stays for fx before 0.0.19, which sends no report.
- The marker is fx's stderr for an unknown session (fx `src/core/app/app_entry_runtime.zig:306-308`).
- The legacy alternative of the pattern is kept from the current descriptor.

**TD-05: a skill-only integration.**
- A runtime with no hook installer that declares `skills_dir` gets an installer that writes only the `paneflow-conductor` skill.
- fx declares `skills_dir = "agents"` (F7). The file is the one Codex's integration writes (`integrations.rs:272-278`).
- A skill-only install writes the skill and the integration marker only. It skips the hook binary check and `write_unix_reporter`, which today run before every installer (`integrations.rs:600-615`).
- New uninstall behavior: today uninstall removes the skill file when its bytes are Paneflow's copy (F13). It now keeps the file while another runtime whose integration marker is present (`write_marker`, `integrations.rs:630`) declares the same skills folder.
- This answers `tasks/prd-mcp-removal.md` Q3 for fx.

**TD-06: Settings rows.**
- A runtime whose `program_resume` is `native` shows a row titled **Native integration** whose line is its `integration.summary`, which no surface renders today (F13).
- A skill-only runtime shows a row titled **Conductor skill** with a switch.
- Claude Code, Codex and Antigravity keep their **Hooks** row.

**TD-07: the fx session reader.**
- `[sessions] reader = "fx"` runs `fx sessions --json --limit 100` in the workspace folder through the existing command reader (F15).
- 100 is fx's maximum page (F6) and Grok's limit. Later pages are not read.
- Mapping: `id` to the session id, `updated_at_ms` to the timestamp, `workspace_root` (else the workspace folder) to the cwd, and `title` (else `preview` when the title is `"Untitled session"`) to the summary.
- This departs from `runtimes/README.md:39`.

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior |
|---|---|---|
| fx before 0.0.14 | No OSC 7501 | Identity by the `fx v` title, held for the process; no turn status; the row tooltip reads "No OSC 7501 status received. fx reports it from version 0.0.14." |
| fx 0.0.14 to 0.0.18 | Status, no OSC 7577 | Turn status works; a host loss restores by the typed `fx --continue`, as today |
| fx launched by path | `~/.local/bin/fx` typed in the shell | The report's `argv[0]` is a path, so it matches no agent (`program_resume.rs:83-89`) and is offered as an untrusted program |
| Long session path | The report would pass 2048 bytes | fx reports the bare id; the `{session_id}` template matches |
| Symlinked fx home | `~/.fx` is a link | fx reports the realpath, and the shape still matches |
| Mode `off` or WSL pane | No token | No report, no record; the typed `fx --continue` applies |
| Two fx panes in one folder | Each pane has its own token | Each record holds its own session folder |
| Session deleted | `fx --resume` on a missing folder | fx prints `fx: saved session not found.` and exits 1; the launcher's existing failure handling applies |
| fx JSON viewer | `fx data.json` | No `fx v` title and no OSC 7501: no agent identity |
| Foreign `app` | A program in an `fx` process prints `app=jq` | No confirmation from it |
| Subagent prompt off screen | A background subagent reports `blocked` | The pane raises Attention with that record's message |
| Codex integration shares the skill | `~/.agents/skills/paneflow-conductor/SKILL.md` | Installing or uninstalling fx never removes a file another installed integration uses |
| Another program named `fx` at restore | `fx` on `PATH` now resolves to the JSON viewer | The pane runs the reported argv, and its shell resolves `fx` from `PATH` as when the user typed it; Paneflow adds no other command. What that program does with `--resume` is outside Paneflow |
| fx missing for the sessions list | `fx` not on `PATH` | Empty list, no error row |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|---|---|---|---|
| Escalating a blocked descendant changes another agent's row | Low: Claude Code, Codex, Antigravity and Pi are not known to send child records | Medium | Only `blocked` escalates; US-003 keeps root-only behavior under test |
| The hold keeps an identity after the program changed in place (`exec`) | Low | Low | The hold is keyed on pid and start time; an `exec` keeps the pid, and the process name check still runs on every scan |
| fx renames `--resume` or the session layout | Low: fx RULES.md R5.2 covers JSON, not flags | High | US-012 runs the real CLI; a mismatch falls back to the offer banner, never to a wrong command |
| A crashed fx leaves a `done` record and a JSON viewer starts without typed input | Low: fx clears its records when it exits or suspends (F1) | Low: the viewer shows as fx until it exits | Accepted |
| fx's Claude settings bridge runs Paneflow's Claude hooks | Low: off by default (fx `src/hooks/config.zig:45`) | Medium: the pane is labeled Claude Code | Accepted; see Open Questions |

## Assumptions & Constraints

| # | Assumption | Risk | Validated by |
|---|---|---|---|
| A1 | The fx row disappears as described in the Problem Statement, point 3: read from the code, not observed live | Medium | US-002's first criterion fails before the fix; US-012 |
| A2 | fx's first idle report reaches the host before the first 500 ms scan after start, so a resumed session gets its row at once | Low | US-012 |
| A3 | A real fx session can put a background subagent in `blocked` | Medium | US-012 records whether it was reproduced |
| A4 | fx's stderr for an unknown session is exactly the marker of TD-04 | Low | US-012 captures it |
| A5 | Since fx 0.0.19, a host loss shows the offer banner instead of resuming fx (Problem Statement, point 4): read from the code, not observed live | Medium | US-006's fourth criterion fails before the change; US-012 |

Constraints:
- No file I/O, git or subprocess on the GPUI main thread (R2.1). The resume decision stays in memory, and the session reader runs in `smol::unblock`.
- No comment in source (R6.1). A bug fix lands with a red-then-green test read where the user sees the value (R7.1).
- Every change keeps a working path on Linux, macOS and Windows (R3.2). fx-specific behavior is data in its descriptor.

## Epics & User Stories

### EP-001: fx turn status for the whole session

The fx row follows fx from its first frame to its exit, a renamed or resumed session included, and a subagent waiting on the user raises Attention.

**Definition of Done:**
- The generated catalog holds `status_app = "fx"` and `status_since = "0.0.14"` for fx.
- A host and worker test on Linux keeps `foreground_runtime_id = "sh.fx.cli"` for an `fx` process after its title becomes a session title, and gives none to an `fx` process without the title and without OSC 7501.
- A blocked subagent record makes the worker publish Attention.

#### US-001: Declare fx's status identity and version
**Description:** As a runtime author, I want to declare the OSC 7501 `app` that confirms a contested alias, so that fx is recognized without a title heuristic.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `runtimes/fx/runtime.toml` with `[detection] status_app = "fx"`, when the runtime catalog is generated, then fx's detection exposes `status_app` `fx`
- [x] Given a test descriptor whose contested alias declares `status_app` and no `title_prefix`, when the build runs, then it succeeds
- [x] Given a test descriptor whose contested alias declares neither `title_prefix` nor `status_app`, when the build runs, then it fails naming the descriptor and both keys
- [x] Given `status_app` empty or holding a character outside `[A-Za-z0-9._-]`, when the build runs, then it fails naming the descriptor and the key
- [x] Given a contested alias that declares only `status_app`, when the catalog is generated, then `has_launch_shim()` is false for it
- [x] Given the generated catalog, when fx is read, then `display.status_since` is `0.0.14` and `integration.summary` reads "Paneflow shows fx's turn status from the OSC 7501 reports fx sends."
- [x] Given an fx pane that sent no OSC 7501 report within the 3 s grace (`src-app/src/app/sidebar/agents_section.rs:48`), when its row tooltip is built, then it reads "No OSC 7501 status received. fx reports it from version 0.0.14."
- [x] Given `runtimes/README.md`, when it is read, then it documents `status_app` and the rule that a contested alias needs `title_prefix`, `status_app` or both

#### US-002: Confirm a contested alias from its OSC 7501 app and hold it for the process
**Description:** As an fx user, I want my fx pane to keep its agent row after fx renames the session or when I resume one, so that I see its state until fx exits.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given a hosted Linux pane whose foreground process is named `fx` with the title `fx v0.0.19 | repo`, when the title becomes `Fix the parser` and the process writes `ESC]7501;state=done:app=fx ESC\`, then the worker snapshot's `foreground_runtime_id` for the session is `sh.fx.cli` (this criterion fails before the change)
- [x] Given a hosted pane whose `fx` process sets the title `Fix the parser` before any report, when it writes `ESC]7501;state=idle:app=fx ESC\`, then `foreground_runtime_id` is `sh.fx.cli`
- [x] Given that confirmed pane, when typed input removes its `done` record and no record remains, then `foreground_runtime_id` stays `sh.fx.cli` on the next scan
- [x] Given that confirmed pane, when it writes `ESC]7501;state=working:app=fx ESC\`, then the worker publishes Busy for the fx runtime
- [x] Given the worker snapshot row recorded from that run before the change and the one recorded after it, both committed as fixtures, when the desktop projects each through `host_agents::row_from_snapshot` and `projected_session`, then the row recorded before the change projects to no fx row and the one recorded after it projects to an fx row in the Finished state
- [x] Given a hosted `fx` process that sets no `fx v` title and writes no OSC 7501, when the scan runs, then `foreground_runtime_id` is absent
- [x] Given a hosted `fx` process that writes `ESC]7501;state=working:app=jq ESC\` with no `fx v` title, when the scan runs, then `foreground_runtime_id` is absent
- [x] Given a confirmed `fx` process that exits, when a new `fx` process starts in the pane with no title and no report, then `foreground_runtime_id` is absent
- Moved to US-013 (Changelog 1.4): the compilation of this story's host and worker tests for `aarch64-apple-darwin`, which only the macOS CI leg can prove.

#### US-003: Publish a blocked descendant record
**Description:** As an fx user, I want a background subagent that waits for my permission or answer to flag the pane, so that it does not stall unseen.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given root `working:app=fx` and `blocked:kind=permission:id=subagent/a1` with a base64 `msg`, when the host publishes, then the record is `blocked`, `kind` `permission`, the decoded message, and `app` `fx`
- [x] Given that pane hosted with a worker, when the blocked record arrives, then the worker publishes Attention for the session
- [x] Given that pane hosted with a worker, when the blocked record arrives, then the worker publishes a needs-input notice for the session
- [x] Given two blocked descendants, when the host publishes, then it returns the more recently updated one
- [x] Given a blocked root and a blocked descendant, when the host publishes, then it returns the root
- [x] Given root `done`, when a descendant reports `blocked` and then `state=clear:id=subagent/a1`, then the published record is `done` again and the worker publishes no second Finished notice
- [x] Given root `working`, when a descendant reports `blocked` and then clears, then `turns()` is unchanged
- [x] Given root `idle` and a descendant `working` or `error`, when the host publishes, then it returns the root `idle` record
- [x] Given records of a root-only program (no child id), when the host publishes, then the result equals the one before the change, for each state

---

### EP-002: fx resumes its exact session after a host loss

A Paneflow host loss brings back each fx pane in its own session without a banner, from the report fx already sends.

**Definition of Done:**
- The generated catalog marks fx `native`, with the two templates of TD-04.
- On Linux, a host test records `fx --resume <home>/.fx/sessions/v2/<id>` from a fake fx's signed report. After a `SIGKILL` of the host, the pane restarts that argv, and the desktop decision for that record is `Resuming`.
- `runtimes/README.md` documents `{session_dir}` and `session_dir_parent`.

#### US-004: `{session_dir}` placeholder in the descriptor grammar
**Description:** As a runtime author, I want a template to name a session folder by its shape, so that an agent that reports its folder can be resumed without asking.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a test descriptor with the template `["x", "--resume", "{session_dir}"]` and `session_dir_parent = ["sessions", "v2"]`, when the build runs, then it succeeds and the catalog exposes the template and the parent components
- [x] Given `{session_dir}` without `session_dir_parent`, when the build runs, then it fails naming the descriptor and the key
- [x] Given a `native_argv` template holding both `{session_id}` and `{session_dir}`, or neither, when the build runs, then it fails naming the descriptor
- [x] Given a `session_dir_parent` component that is empty, `.`, `..`, or holds a character outside `[A-Za-z0-9._-]`, when the build runs, then it fails naming the descriptor and the key
- [x] Given `{session_dir}` in `session_argv`, `continue_argv` or `fork_argv`, when the build runs, then it fails naming the descriptor and the key
- [x] Given `runtimes/README.md`, when it is read, then it documents `{session_dir}`, `session_dir_parent` and the one-placeholder rule

#### US-005: Match `{session_dir}` at restore time
**Description:** As an fx user, I want Paneflow to trust an fx report that names a session folder, so that my session comes back without a banner.

**Priority:** P0
**Dependencies:** Blocked by US-004

**Acceptance Criteria:**
- [x] Given a test runtime with the template and parent of US-004 and a settled record `x --resume /home/u/.x/sessions/v2/9s89xjvfNpIu` in `ask` mode with conversation restore on, when `restore_state` runs, then it returns `Resuming`
- [x] Given the same record whose folder does not exist on disk, when `restore_state` runs, then it returns `Resuming` (the decision reads no file)
- [x] Given `/tmp/x/sessions/v1/9s89xjvfNpIu`, when `restore_state` runs, then it returns `Offered(AgentShape)`
- [x] Given `/home/u/.x/sessions/v2/../v2/9s89xjvfNpIu` or a path with an empty or `.` component, when `restore_state` runs, then it returns `Offered(AgentShape)`
- [x] Given a relative `.x/sessions/v2/9s89xjvfNpIu`, when `restore_state` runs, then it returns `Offered(AgentShape)`
- [x] Given a last component the runtime's pattern rejects, when `restore_state` runs, then it returns `Offered(AgentShape)`
- [x] Given `argv[0]` `/home/u/.local/bin/x`, when `restore_state` runs, then it returns `Offered(Untrusted)`
- [x] Given Windows and `C:\Users\u\.x\sessions\v2\9s89xjvfNpIu`, when `restore_state` runs, then it returns `Resuming`

#### US-006: Declare fx's native resume
**Description:** As an fx user, I want fx's descriptor to accept its own resume reports and all of its session ids, so that every fx session comes back.

**Priority:** P0
**Dependencies:** Blocked by US-004, US-005

**Acceptance Criteria:**
- [x] Given the generated catalog, when fx is read, then `program_resume` is `native` and `native_argv` holds the two templates of TD-04
- [x] Given fx's `session_id_pattern`, when it is checked, then it accepts `9s89xjvfNpIu`, `a-b_c1234567`, `_bcdefghijkl` and `1733750400-1-0123456789abcdef`
- [x] Given fx's `session_id_pattern`, when it is checked, then it rejects `-bcdefghijkl`, an 11-character id and a 13-character id
- [x] Given a settled record `fx --resume /home/u/.fx/sessions/v2/a-b_c1234567`, when `restore_state` runs, then it returns `Resuming` (this criterion fails before the change, with `Offered(AgentShape)`)
- [x] Given a settled record `fx --resume a-b_c1234567`, when `restore_state` runs, then it returns `Resuming`
- [x] Given `runtimes/fx/fixtures/resume-failure.txt` holding fx's unknown-session output, when the conversation failure watch reads it after a resume, then it reports a failure for fx
- [x] Given an fx pane with no program resume record (fx before 0.0.19) whose host is lost, when the conversation restore runs, then the pane types `fx --continue`
- [x] Given the generated catalog, when fx's summary is read, then it reads "Paneflow shows fx's turn status from the OSC 7501 reports fx sends, and resumes its exact session from fx's OSC 7577 report."

#### US-007: Prove fx resume end to end through the host
**Description:** As a maintainer, I want a real host to record and restart an fx report, so that the whole path is proven, not only the decision.

**Priority:** P0
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given a Linux pane running a fake `fx` (a process named `fx`) that writes a signed OSC 7577 report with argv `fx --resume <home>/.fx/sessions/v2/a-b_c1234567` using the pane's `OSC7577_TOKEN`, when `paneflow session inspect` runs, then the record holds that argv and the report's `cwd`
- [x] Given that record, when the host is killed with `SIGKILL` and the session is restored, then the pane's foreground process runs exactly that argv
- [x] Given that record, when the desktop decides its restore, then the state is `Resuming` and no banner is shown (proven on the same argv shape in `src-app/src/terminal/program_resume_tests.rs`, `an_fx_report_naming_its_session_folder_resumes_without_a_banner_in_ask_mode`: `paneflow-app` has no library target a host test could call, Changelog 1.5)
- [x] Given a report signed with another token, when it reaches the host, then no record is stored
- Moved to US-013 (Changelog 1.6): the compilation of this story's host tests for `aarch64-apple-darwin` (gated on `cfg(unix)`, not on Linux), which only the macOS CI leg can prove.

---

### EP-003: A complete fx row in Settings › Agents

fx's card names its native integration and installs the conductor skill. fx and Pi no longer appear in the Windows launcher.

**Definition of Done:**
- `paneflow integrations install fx` writes `~/.agents/skills/paneflow-conductor/SKILL.md`, and `paneflow integrations list` shows fx installed.
- Settings › Agents shows fx's **Native integration** and **Conductor skill** rows, and Pi's **Native integration** row.
- On Windows, `TerminalAgent::visible` lists neither fx nor Pi.

#### US-008: Skill-only integration for a hookless runtime
**Description:** As an fx user, I want to install Paneflow's conductor skill for fx, so that fx can drive other panes through the `paneflow` CLI.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `runtimes/fx/runtime.toml` with `skills_dir = "agents"`, when the catalog is generated, then fx's skills folder is `agents`
- [x] Given a test home on Linux, when `paneflow integrations install fx` runs, then it exits 0
- [x] Given that install, when `~/.agents/skills/paneflow-conductor/SKILL.md` is read, then it holds the versioned skill
- [x] Given that install, when `paneflow integrations list` runs, then fx reads installed
- [x] Given that install, when the test home is listed, then no hook file and no reporter script was written, for fx or for any other agent
- [x] Given Codex's integration installed (its marker present) and fx's then installed, when fx's integration is uninstalled, then the skill file is still present
- [x] Given both integrations uninstalled, when the test home is listed, then the skill file is gone
- [x] Given a user-modified `SKILL.md`, when fx's integration is installed, then the file is unchanged and the install prints the existing "kept your modified" note
- [x] Given Pi, which declares neither hooks nor `skills_dir`, when `paneflow integrations install pi` runs, then it fails with "Pi offers detection only"
- [x] Given Windows, when `paneflow integrations install fx` runs, then it fails with "fx integration is not supported on this platform"

#### US-009: Native integration and skill rows in Settings
**Description:** As an fx or Pi user, I want the agent's card to say what its integration is and to install the skill, so that the card is as complete as Claude Code's.

**Priority:** P1
**Dependencies:** Blocked by US-008

**Acceptance Criteria:**
- [x] Given Settings › Agents on Linux, when fx's card renders, then it shows a row titled **Native integration** whose line is fx's `integration.summary`
- [x] Given that card with the skill not installed, when it renders, then it shows a row titled **Conductor skill** with an off switch labeled "Paneflow conductor skill for fx"
- [x] Given that switch, when it is turned on, then the skill is installed and the switch renders on (proven in two halves, Changelog 1.7: `fx_cli.rs` installs through the same `install_integration` call the switch makes and reads the state `Installed`, and `integration_rows` renders that state as an on switch)
- [x] Given an install that fails, when the card renders, then the row shows the error line in danger ink
- [x] Given Pi's card, when it renders, then it shows the **Native integration** row and no **Conductor skill** row
- [x] Given Claude Code's and Codex's cards, when they render, then each shows its **Hooks** row as before

#### US-010: Keep Linux and macOS agents out of the Windows launcher
**Description:** As a Windows user, I want the launcher to list only agents that run on Windows, so that no entry fails when I pick it.

**Priority:** P2
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given Windows and `fx_button_visible: true` and `pi_button_visible: true`, when `TerminalAgent::visible` runs, then it lists neither fx nor Pi, because `launcher_runtimes` keeps only runtimes whose descriptor `platforms` include the current one (this criterion fails before the change)
- [x] Given Linux and `fx_button_visible: true`, when `TerminalAgent::visible` runs, then it lists fx

---

### EP-004: fx sessions in the sessions sidebar

The sessions sidebar lists the workspace's fx sessions, and opening one resumes it.

**Definition of Done:** with a fake `fx` on `PATH` that prints fx's documented JSON, the reader returns its sessions for the workspace folder, and opening one starts `fx --resume <id>` in its workspace root.

#### US-011: An `fx` session reader on `fx sessions --json`
**Description:** As an fx user, I want my fx sessions in the sessions sidebar, so that I can reopen one without typing its id.

**Priority:** P2
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given `[sessions] reader = "fx"` in fx's descriptor, when the build runs, then it succeeds and `runtimes/README.md` lists `fx` among the readers
- [x] Given a fake `fx` that prints two sessions in fx's documented shape, when the reader runs for the workspace folder, then it returns two sessions with their ids, `updated_at_ms` timestamps, `workspace_root` folders and titles
- [x] Given that run, when the fake records its arguments and folder, then they are `sessions --json --limit 100` and the workspace folder
- [x] Given a session titled `Untitled session`, when the reader maps it, then its summary is its `preview`
- [x] Given a session whose id is `a-b_c1234567`, when the reader maps it, then it is listed
- [x] Given a session id that fx's pattern rejects, when the reader maps it, then it is skipped and counted as omitted
- [x] Given `{"kind":"sessions","error":"..","code":".."}` with exit 1, when the reader runs, then it returns no session and logs the error text (Changelog 1.9: the logged text is proven through `fx_failure_text`)
- [x] Given output that is not JSON, or no `fx` on `PATH`, when the reader runs, then it returns no session
- [x] Given a listed session, when it is opened from the sidebar, then the new pane runs `fx --resume <id>` in its workspace root (Changelog 1.10: a click types it into the sidebar's own pane once its folder is checked; a drag onto a pane opens a new pane in the session's `workspace_root` and types it there)

---

### EP-005: Linux validation (final)

Every live check with a real fx, on Arthur's Fedora machine, in a debug instance on its own tagged home.

**Definition of Done:** every US-012 check is recorded with its result, and a failed check has set its story back to IN_REVIEW with the reason.

#### US-012: Validate fx on Linux
**Description:** As a maintainer, I want each behavior proven with real fx 0.0.19 or later, so that the PRD does not rest on fakes alone.

**Priority:** P0
**Dependencies:** Blocked by US-002, US-003, US-007, US-009, US-011

**Acceptance Criteria:**
- [x] Given a new fx session, when its first turn ends and fx retitles the pane, then the fx row stays in the sidebar in the Finished state (Changelog 1.11: the row stayed after the retitle to `Single-Word Reply Request`; it reads Done while its workspace is not shown, and Idle once the pane is seen, which is the "done, not yet seen" rule)
- [x] Given `fx -c` on a titled session, when the pane opens, then the fx row appears before any turn (Changelog 1.11)
- [x] Given a background subagent that asks for permission, when it waits, then the pane raises Attention, or the record states that no such prompt could be produced (A3) (Changelog 1.11: Attention was raised, carried by fx's root record, since fx 0.0.20 lends the subagent's approval to the root's prompt; a subagent record blocked under a root that is not was not produced)
- [x] Given an fx pane after one saved turn, when the dev host is killed with `kill -KILL <pid>` and the app relaunched, then the pane runs `fx --resume <session folder>` without a banner and fx shows the earlier exchange (Changelog 1.11)
- [x] Given `fx --resume` on an unknown id, when its output is captured, then `runtimes/fx/fixtures/resume-failure.txt` holds that exact output (A4) (superseded, Changelog 1.11: the output is captured, but `tasks/prd-rex-protocol-alignment.md` 1.9 retired `failure_markers` and deleted every `resume-failure.txt`, and `runtime_catalog::tests::no_runtime_keeps_a_captured_resume_failure` forbids the file, so none is written)
- [x] Given `paneflow integrations install fx`, when fx lists its skills, then `paneflow-conductor` is among them (Changelog 1.11)
- [x] Given a workspace with fx sessions, when the sessions sidebar opens, then it lists them (Changelog 1.12)
- [x] Given any check that fails, when the result is recorded, then the story it disproves is set back to IN_REVIEW with the reason (Changelog 1.11: no check disproved a story)

---

### EP-006: CI (final)

Every workflow is green on the commit that merges.

**Definition of Done:** every required workflow of the pull request passes on its final commit.

#### US-013: Bring every workflow to green
**Description:** As a maintainer, I want the whole change proven by CI on every shipping target, so that it merges without a red job.

**Priority:** P0
**Dependencies:** Blocked by US-012

**Acceptance Criteria:**
- [ ] Given each CI run of the branch, when its result is recorded in this PRD's Changelog, then the record lists every failed job of that run and the commit that fixed it
- [ ] Given the final commit, when its runs end, then `tests_pass` and every job it depends on in `.github/workflows/run_tests.yml` pass
- [ ] Given the final commit, when the JUnit report of the `macOS aarch64 smoke build` job is read, then it lists the host tests of US-002 and US-007 as passed
- [ ] Given the final commit, when the `macOS aarch64 smoke build` job builds the workspace for `aarch64-apple-darwin`, then the four tests of `crates/paneflow-serve/tests/worker_fx_status.rs` (US-002, gated on `cfg(unix)`, not on Linux) are compiled and run. Moved from US-002 (Changelog 1.4)
- [ ] Given the final commit, when the `macOS aarch64 smoke build` job builds the workspace for `aarch64-apple-darwin`, then the fx tests of `crates/paneflow-host/tests/program_resume_launch.rs` (US-007, gated on `cfg(unix)`, not on Linux) are compiled and run. Moved from US-007 (Changelog 1.6)
- [ ] Given a failure that a rerun turns green, when it is recorded, then it is reported as a flake with its test name and not counted as a pass (R7.3)

## Open Questions

- **fx usage meters.** Should Paneflow show `fx usage --json`? It needs a mapping of three sources onto `UsageAgent` and a decision on the ChatGPT windows that duplicate Codex's meter. Nothing in this PRD depends on it.
- **The worker's held observation.** `merge_core_row` keeps the last observation when the host stops reporting one (`crates/paneflow-serve/src/state.rs:1163-1166`), whatever the generation. It may attribute a later program's OSC 7501 to the earlier agent. It is not fx-specific, so it is left for its own issue.
- **fx's Claude settings bridge.** With `claude_settings: true`, fx runs `~/.claude/settings.json` hooks, so Paneflow's Claude hook may name an fx pane Claude Code. A fix needs a signal in the hook environment that is not yet verified.

## Files NOT to Modify

- `RULES.md`: the owner's invariants (R0.1).
- `vendor/**` and `native/**`: upstream copies and the terminal engine.
- `crates/paneflow-shim/src/exec.rs`: fx has no launch shim, and the token policy does not change.
- Released sections of `CHANGELOG.md`: they describe what shipped; a new entry goes under the unreleased heading.
- The fx repository (`C:\dev\fx`): no fx change is needed (Non-Goals).
[/PRD]
