[PRD]
# PRD: Antigravity CLI integration through open terminal protocols

## Changelog

| Version | Date | Author | Change |
|---|---|---|---|
| 1.0 | 2026-12-07 | Arthur Jean | Initial PRD, from the code at `c58b0e1ca`, live probes of agy 1.5.25 on Windows 11 (local evidence under `tasks/antigravity-evidence/`), and the Rex documentation. Turn status by descriptor only; exact conversation resume through OSC 7577 reports that a hook emits on agy's behalf; the Windows pieces that `tasks/prd-program-resume.md` EP-007 does not cover. 3 epics, 10 stories. Relation to `tasks/prd-program-resume.md`: US-008 implements its TD-05 rule that an owner runs as the host's user, which the Windows code skips (`crates/paneflow-host/src/program_resume.rs:328-331`) and its US-028 does not test. US-009 departs from its US-029 and US-022, which leave cmd panes with a banner and a typed command. US-001 departs from `runtimes/README.md:21`, which asks for the first release confirmed in the agent's changelog (1.4.0 for agy); see TD-01. |
| 1.1 | 2026-12-07 | Arthur Jean | EP-001 implemented (US-001 IN_REVIEW). Departure on US-001's second criterion: no Settings › Agents surface renders a runtime's `integration.summary` (`src-app/src/settings/tabs/agents/dialogs.rs:345-365` hides detection-only rows and shows `HOOKS_DESCRIPTION`), so the summary is proven on the `IntegrationStatus` that `list_integrations` gives Settings; it reaches a rendered row only once US-005 gives agy an installer. `runtimes/README.md` now allows a `status_since` observed by a live probe, which resolves the TD-01 departure. |
| 1.2 | 2026-12-07 | Arthur Jean | EP-001 reviewed: US-001 DONE. Every criterion passes from a real entry point: the generated catalog, the rendered sidebar row, and a real host and worker. The second criterion is accepted in its reworded form (Changelog 1.1). Review fix: the two tests in `crates/paneflow-serve/tests/worker_lifecycle.rs` both set the process-wide `PANEFLOW_HOME`, so under `cargo test` (one process, parallel threads) one could resolve the other's home or lose it; they now take a shared lock before setting it. Gates run after the fix: `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, the targeted tests and `scripts/check-test-wallclock.sh`, on Windows 11 and on Linux in WSL. |

## Problem Statement

Paneflow users who run Google's Antigravity CLI (`agy`) in a pane get detection only. The descriptor says so (`runtimes/antigravity/runtime.toml:22`, PR #166). A Paneflow host loss (crash, update, reboot) brings the pane back as a plain shell, and the conversation is lost from the pane. The sidebar also never names the agy version that reports turn status. Claude Code and Codex users get both: an exact conversation resume (`runtimes/claude-code/runtime.toml`, `runtimes/codex/runtime.toml`) and a status hint (`status_since = "2.1.295"` for Claude Code).

The gap matters because Paneflow is a multiplexer for coding agents, and resuming the agent after a host loss is part of that promise (`ARCHITECTURE.md`, "Program resume (OSC 7577)").

**Why now:** agy 1.5.25 already reports turn status over OSC 7501 in a Paneflow ConPTY (R1), and its hooks can report the conversation over OSC 7577 in its place (R4, R5). The protocol core, host, launcher and restore policy for OSC 7577 shipped for Linux and macOS (`tasks/prd-program-resume-status.json`: EP-001 to EP-006 and EP-008 DONE). The remaining work is a descriptor change, a reporter mode, an installer, and two Windows host changes, and it follows the open-protocol model that Rex uses for Claude Code (R8).

## Overview

The integration uses the open terminal protocols, never screen scraping or agy's private files:

1. **Turn status (EP-001).** agy speaks OSC 7501, and Paneflow's path for it is agent-agnostic (`crates/paneflow-host/src/runtime.rs:1087, 1431-1432, 1451-1460`; `crates/paneflow-serve/src/state.rs:343-345, 375-387`). Only the descriptor changes: `status_since = "1.5.25"` and a truthful `summary`.
2. **Exact resume (EP-002).** agy does not emit OSC 7577 (R2). A hook does it on agy's behalf: the OSC 7577 specification defines `pid` as the program to bring back, which may differ from the process that writes the report (R8). A new descriptor mode, `program_resume = "hook"`, keeps the pane token in agy's environment as `native` does for Pi. A new reporter mode, `paneflow-ai-hook program-resume <slug>`, signs the report and writes it to the terminal. An installer adds the hook to agy's `hooks.json`. agy is then wired like Pi (`runtimes/pi/runtime.toml:21-33`): its `native_argv` is the trust rule that lets Paneflow resume it without asking (`src-app/src/terminal/program_resume.rs:136-137`).
3. **Windows (EP-003).** Paneflow does not advertise OSC 7577 on Windows yet (`crates/paneflow-host/src/program_resume.rs:67-69`). `tasks/prd-program-resume.md` EP-007 owns lifting that gate. This PRD adds what EP-007 lacks: the owner user check that `tasks/prd-program-resume.md` TD-05 requires but the Windows code skips (`program_resume.rs:328-331`), and a cmd.exe delivery. It then proves agy end to end on Windows.

When agy emits OSC 7577 itself, the descriptor switches from `hook` to `native` and the hook entry is removed. No other part of the design changes.

## Non-Goals

- **`agy --continue` as a resume path.** It reopens the latest conversation of the folder from agy's own global cache, which every agy instance writes. That is a guess, and Rex does not make it (R8). Paneflow's shared-folder guard (`src-app/src/app/conversation_restore.rs:36-56`) cannot see a conversation opened elsewhere in that folder. No `continue_argv`.
- **Reading agy's private state or screen.** No reading of `last_conversations.json` or the SQLite conversation stores. No parsing of the exit hint "Resume with". These are private formats or screen scraping, and SQLite would add a dependency (none in `Cargo.lock`).
- **A private hook channel for agy (`hook_adapter = "antigravity"`).** The reporter does not send the conversation id to the host over Paneflow's IPC (`crates/paneflow-ai-hook/src/runtime.rs:38-46`). That path is specific to one terminal, which is the problem OSC 7577 replaces (R8). It is a fallback only if EP-003 stalls (Open Questions).
- **An Update button for agy.** Paneflow only learns a newer version from npm (`src-app/src/agent_updates.rs:197`), and the install scripts serve that button alone (`agent_updates.rs:255-279`). agy updates itself (`AGY_CLI_DISABLE_AUTO_UPDATE` and `agy update` are in the binary). No `[update]` block.
- **Sessions sidebar, automatic tab titles, usage meters, the conductor skill, permission answers from Paneflow, fork.** None is needed for status or resume. Permission prompts stay in the pane, where `blocked` already maps to Attention (`crates/paneflow-serve/src/state.rs:375-387`). agy has no fork flag (`agy --help`). `agy usage --json` exists for a later usage story.
- **WSL panes.** The token is never set for them (`crates/paneflow-host/src/program_resume.rs:37-42`), by design of `tasks/prd-program-resume.md`.
- **Lifting the Windows token gate.** That stays with `tasks/prd-program-resume.md` US-027.
- **Filing the upstream request.** Asking Google for native OSC 7577 is Arthur's action outside the repository (Open Questions).
- **Public documentation on paneflow.dev.** `docs/user/` is a mirror synced from the site repository. Its update happens there.

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, mandatory before every commit and push
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints; run on Linux (or WSL) and natively on Windows whenever `cfg(windows)` code changes, because only the Windows leg lints it
- `cargo nextest run --workspace --locked --profile ci` - the CI test runner
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in a test
- `bash scripts/check-helper-sizes.sh` - after nextest on Linux x86_64, for every story that changes `paneflow-ai-hook` or `paneflow-shim`: `paneflow-ai-hook` stays under its 375 KiB cap and the pair under the combined cap in `src-app/build.rs`
- `cargo deny check advisories licenses sources` - only when a story changes `Cargo.lock`

## Research Findings

Local evidence paths are untracked and exist on the Windows machine only.

| # | Finding | Source | Drives |
|---|---|---|---|
| R1 | agy 1.5.25 sends `ESC]7501;?` 0.5 s after start. After Paneflow's exact answer, it reports `state=idle:app=antigravity`, then `working` 40 to 60 ms after Enter, then `done` with `msg` (the reply in base64) at the end of the turn, then `idle` after Ctrl+C. The sequence was identical on 3 runs. `blocked` was not observed, because no permission prompt occurred. | `tasks/antigravity-evidence/runs/pty-run{1,3,4}-events.txt` (portable-pty from `vendor/`, `conpty.dll` and `OpenConsole.exe` from `native/conpty/prebuilt`, answer from `crates/paneflow-host/src/runtime.rs:2749`) | TD-01, US-001 |
| R2 | The agy binary contains no `OSC7577_TOKEN` and no `]7577;`. At exit it prints `agy --conversation=<id>`. | `grep -a` on `agy.exe`; `pty-run1-events.txt` capture | TD-02 |
| R3 | Hooks get agy's environment, `OSC7577_TOKEN` included, in `-p` and interactive modes. On Windows, each hook runs under `cmd.exe`, a direct child of `agy.exe`. It shares agy's ConPTY console: `GetConsoleProcessList` includes agy's pid, and `CONOUT$` opens for writing. | `tasks/antigravity-evidence/hook-dump.ps1`, `runs/pty-run4-hooks.jsonl` | TD-05, TD-06 |
| R4 | A hook wrote a signed report (`pid` of agy, `argv` `agy --conversation <uuid>`, `cwd`) to `CONOUT$`. It crossed the ConPTY whole, and `paneflow_program_resume::classify` returned `Accepted`. | `runs/pty-run4-events.txt`, `tasks/antigravity-evidence/report-check/` | TD-02, TD-06 |
| R5 | `SessionStart` fires on the first prompt of a new conversation, not at launch. It does not fire on relaunch with `--conversation` or `--continue` (`-p` mode). `PreInvocation` fires on every turn with `conversationId`. The payload is camelCase: `conversationId`, `rootConversationId`, `cwd` (absolute), `workspacePaths`, `transcriptPath`, `hookEventName`, and others. | `runs/pty-run2-events.txt` (no prompt, no hook), `runs/pty-run4-hooks.jsonl`, `-p` probe | TD-07 |
| R6 | A workspace `.agents/hooks.json` shaped `{"<name>": {"<Event>": [{"type": "command", "command": "...", "timeout": N}]}}` runs its commands. The workspace was marked trusted for the session through `--settings`. The global `~/.gemini/config/hooks.json` path comes from agy's documentation only. On this machine `~/.gemini/config/` exists and holds no `hooks.json`. | `tasks/antigravity-evidence/workspace-hooks.json`; [docs/hooks](https://antigravity.google/docs/hooks/) | A1, US-002, US-005 |
| R7 | `--conversation <id>` reopens that conversation. An unknown id prints `Error: conversation "<id>" not found` and exits with code 1 (`-p`). | `runs/print-run{1,2}.json` (same `conversation_id`). The unknown-id output was seen once and not kept, so its text and exit code stay unverified until US-007 | Edge cases |
| R8 | Rex resumes a program only when it reports, or through an explicit detection rule. Rex's own hook reports for Claude Code. Every report is cross-checked against trust rules. Codex and Gemini CLI do not resume because nothing reports for them. In the OSC 7577 specification, `pid` names the owning program, and a hook may report for it. Rex resumes on Windows in PowerShell, cmd, nushell and Git Bash. | [Session Restore](https://www.superlogical.com/rex/docs/features/session-restore), [Resume Rules](https://www.superlogical.com/rex/docs/customize/resume-rules), [OSC 7577](https://www.superlogical.com/rex/docs/build/program-resume), [Windows](https://www.superlogical.com/rex/docs/windows/running) | TD-02, TD-09 |
| R9 | The shim spawns the real binary as a child, sets `PANEFLOW_AI_PID` to its own pid, and removes `OSC7577_TOKEN` unless the agent reports program resume. | `crates/paneflow-shim/src/exec.rs:24-36` | TD-05, US-003 |
| R10 | `paneflow-peer` reads a process's ancestors with pid, start time, name and executable up to a leader stamp, on Linux, macOS and Windows. Its only dependency is `windows-sys`, already in `paneflow-ai-hook`'s tree through `paneflow-ipc-client`. | `crates/paneflow-peer/src/lineage.rs:6-62`; `cargo tree -p paneflow-ai-hook` | TD-04, TD-05 |
| R11 | portable-pty quotes each Windows argument with MSVC rules, so an embedded `"` becomes `\"`, which cmd.exe does not read. cmd's `/K` strips the outer quotes when the text between them contains one of `&<>()@^|`. | `vendor/portable-pty/src/cmdbuilder.rs:668-745`; `cmd /?` on Windows 11 26300 | TD-09, US-009 |
| R12 | Today the only resume deliveries are bash, zsh, fish and PowerShell. cmd gets none. | `crates/paneflow-host/src/resume_launch.rs:27-51, 238` | US-009 |

## Technical Decisions

**TD-01: status by descriptor only.** The OSC 7501 path needs no agent-specific code (R1, `runtime.rs` and `state.rs` above). Options for `status_since`: `1.4.0`, the first release agy's own changelog names (`tasks/antigravity-evidence/agy-changelog.txt:659-660`), as `runtimes/README.md:21` asks; or `1.5.25`, the only version a probe has proven. Choice: `1.5.25`, because this PRD trusts only observed behavior, and the same changelog records a status change in 1.5.10 (working held during background tasks, `agy-changelog.txt:307, 331`), so releases before it behave differently. The tooltip only tells a user on an older release to update, which is safe advice. This departs from `runtimes/README.md:21`.

**TD-02: resume transport is OSC 7577, reported by a hook.**
- Options considered:
  - (a) `continue_argv`: a guess (Non-Goals).
  - (b) A private IPC adapter: works on Windows today, but it is a channel for one terminal only.
  - (c) Reading agy's files or screen: private formats.
  - (d) Waiting for native OSC 7577 from Google: no date.
  - (e) A hook emits OSC 7577 for agy.
- Choice: (e). It is proven end to end on Windows at the protocol level (R4). It is the mechanism Rex uses for Claude Code (R8). It reuses the certified host and restore path. It turns into (d) with one descriptor change.

**TD-03: descriptor shape.** `[integration] program_resume = "hook"` plus a required table, whose values the installer and the reporter read from the generated catalog rather than hard-coding them:

```toml
[program_resume_hook]
config = "antigravity"
events = ["SessionStart", "PreInvocation"]
session_id_field = "conversationId"
```

- `config` is a closed enum naming the file location and format the installer writes. `antigravity` means `<home>/.gemini/config/hooks.json`, named entries (R6).
- The report argv is `[resume].session_argv` with the id substituted. The build requires that argv to match one `native_argv` template, so every report the hook sends is one Paneflow auto-resumes.
- `hook_adapter` stays `none`: that field names the IPC lifecycle adapters (`runtimes/README.md:27`).
- The generated `reports_program_resume_natively` (`crates/paneflow-agent-config/build_support.rs:922-926`) is renamed `keeps_program_resume_token` and returns true for `native` and `hook`. The shim calls it (`crates/paneflow-shim/src/exec.rs:33`).

**TD-04: the reporter lives in `paneflow-ai-hook`.**
- It is a new argv[1] mode, `program-resume <slug>`, dispatched like `resume-attempt` (`crates/paneflow-ai-hook/src/runtime.rs:38-59`).
- New workspace dependencies: `paneflow-program-resume` for `signed_body` and `osc_sequence` (`crates/paneflow-program-resume/src/encode.rs:8, 29`), and `paneflow-peer` for lineage (R10).
- It does not check `session_id_pattern`, so no regex crate. The restore side checks it already (`src-app/src/terminal/program_resume.rs:91-114`). A report with a non-matching id is offered, never auto-run.
- If the binary exceeds its 375 KiB cap, US-004 stops at BLOCKED with the measured size. The alternative is a separate helper with its own cap in `src-app/build.rs`.

**TD-05: owner identification.** The owner is the process on the reporter's ancestry that is a direct child of the shim (`PANEFLOW_AI_PID`, R9), and whose executable stem is one of the runtime's `process_aliases`. The lineage leader stamp is the shim's pid and start time. No `PANEFLOW_AI_PID`, no matching child, or a broken lineage means no report. This needs no depth limit, and it rejects a hook run by any other program.

**TD-06: terminal write.** On Linux and macOS, the reporter opens `/dev/tty` write-only with `O_NOCTTY | O_CLOEXEC`. On Windows, it opens `CONOUT$` with `GENERIC_WRITE` (proven, R3, R4). Each report is one write call. Failure to open means no report, silently. The reporter writes nothing to stdout, because agy reads hook stdout. It never writes the token anywhere.

**TD-07: events.** Hook entries go on `SessionStart` and `PreInvocation`. `SessionStart` alone misses every relaunch (R5). `PreInvocation` re-reports at each turn, which also follows `/clear` and `/resume` at the next turn. Each entry has `timeout` 5, from `HOOK_TIMEOUT_SECS` (`crates/paneflow-agent-integrations/src/integrations.rs:998`).

**TD-08: report content.** `pid` is the owner. `time` is now. `argv` is the session argv with the payload id. `cwd` is the payload `cwd` when it is absolute, else omitted. Windows has no API to read another process's directory, so the host would fall back to the spawn directory (`tasks/prd-program-resume.md` TD-05). An id that is empty or contains a control character is not reported, because the protocol forbids control characters (R8).

**TD-09: Windows.**
- Owner user check: compare the owner's token user SID with the host's. A token that cannot be read counts as another user.
- cmd delivery: `cmd.exe /k <session dir>\resume-<attempt>.cmd`, a one-line script that runs the launcher with the handoff path. A single quoted path is the only form that survives portable-pty's quoting and cmd's quote rule (R11). A script path containing `&<>()@^|%"` gets no delivery, and the existing offer banner is shown. `/d` is not passed, so cmd's AutoRun startup runs first, as the specification asks for shells (R8).
- Lifting the token gate stays with `tasks/prd-program-resume.md` US-027. That PRD should make its gate lift depend on US-008 here.

## Assumptions & Constraints

| # | Assumption | Risk | Validated by |
|---|---|---|---|
| A1 | A command in the global `~/.gemini/config/hooks.json` runs in an untrusted folder without an approval step. | High | US-002 |
| A2 | On Linux and macOS, agy runs hooks with the pane's controlling terminal, so `/dev/tty` opens. | High | US-002 |
| A3 | Whether agy waits for a `PreInvocation` hook before the model call is unknown. If it waits, every turn includes the reporter's run time. | Medium | US-002 |
| A4 | `paneflow-ai-hook` with the two new dependencies stays under 375 KiB. | Medium | US-004 |
| A5 | agy passes `OSC7577_TOKEN` to its tool subprocesses as it does to hooks. Not tested. | Medium | Accepted risk (Risks) |
| A6 | agy keeps `conversationId` and the `--conversation` flag stable across versions. | Low | US-007, US-010 |
| A7 | Through the Paneflow shim, the real agy is the shim's direct child on every platform, and each hook runs below it. The Windows probe ran without the shim (`runs/pty-run4-hooks.jsonl`: parents `cmd.exe`, `agy.exe`). | High | US-002 |

Constraints:
- The render thread never blocks (`AGENTS.md`).
- No comments in Rust, shell or PowerShell sources (`AGENTS.md`).
- A new `cfg(windows)` item goes before any `mod tests` in its file (`AGENTS.md`).
- Every change works on Linux, macOS and Windows, or names its fallback.
- Installers never touch config outside a test home in tests.

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior |
|---|---|---|
| Hook runs outside Paneflow | The global hooks file is shared with the Antigravity App and IDE | No `OSC7577_TOKEN` or `PANEFLOW_SESSION_ID`, so the reporter exits 0 at once |
| agy launched inside another agent | e.g. Claude Code runs `agy -p` | The shim stripped the token from the outer agent, so there is no report |
| Two agy panes in one folder | Each has its own token and owner | Each record carries its own conversation id |
| `/clear` or `/resume` mid-session | The conversation changes without a new turn | The record still holds the old id until the next `PreInvocation` |
| `agy -p` during a host loss | A one-shot run reported a record | The record is removed when the owner exits. Only a host loss during the run leaves it, and restore then reopens that conversation interactively |
| Conversation deleted | Record id no longer known to agy | agy prints its not-found error and exits 1 (R7, unverified until US-007). The pane returns to the shell, and the attempt is not retried |
| Mode `off` | `terminal.program_resume.mode = "off"` | No token, no report, no record |
| Malformed hooks.json | The user's file does not parse | The installer refuses and leaves the file untouched |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|---|---|---|---|
| A tool run by agy forges a report with the inherited token (A5) | Medium | Medium | Agent argv auto-resumes only on a `native_argv` match. Any other argv is offered in the default `ask` mode (`program_resume.rs:136-148`). A forged `agy --conversation <other uuid>` does match and auto-runs: accepted, because it only reopens another conversation of the same user, with no other command. This is Pi's exposure today. Ask Google to strip the token from tool subprocesses (Open Questions). |
| The reporter's OSC interleaves with agy's own output and is lost | Low | Low | One write per report, repeated on every `PreInvocation`. R4 saw both reports arrive whole. |
| Global hooks need approval (A1) | Medium | High | US-002 records the step. US-005 shows it as `post_install_step`. |
| Hooks have no controlling terminal on Unix (A2) | Medium | High | US-004 depends on US-002. A failure blocks EP-002 on that platform and reopens TD-02 for the IPC fallback. |
| The shim chain differs from TD-05 (A7) | Medium | High | US-002 reads the real chain on Linux, macOS and Windows before US-004 is built. |
| Binary size over cap (A4) | Medium | Low | TD-04 fallback. |

## Epics & User Stories

### EP-001: Antigravity turn status

agy's OSC 7501 reports drive the sidebar like any agent's, and the sidebar names the version that reports them.

**Definition of Done:** the generated catalog holds `status_since = "1.5.25"` for `antigravity`. A test drives an `agy`-named process through a hosted pane: its `working` report becomes Busy for the antigravity runtime, and its `done` report becomes a Finished notice.

#### US-001: Declare agy's status version and truthful summary
**Description:** As an agy user, I want Paneflow to show agy's turn status and to name the version that reports it, so that a silent row tells me what to upgrade.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `runtimes/antigravity/runtime.toml`, when the runtime catalog is generated, then the antigravity runtime's `display.status_since` is `1.5.25` (proof: `runtime_catalog::tests::claude_code_names_the_version_that_reports_osc_7501_and_no_version_is_invented`)
- [x] Given the antigravity descriptor, when Settings › Agents lists it, then its summary reads "Paneflow shows Antigravity's turn status from the OSC 7501 reports agy sends." (proof: `integrations::tests::the_antigravity_status_names_its_osc_7501_turn_status`, on the status list Settings reads; no Settings surface renders the summary today, see Changelog 1.1)
- [x] Given an agy pane that sent no OSC 7501 report within the 3 s grace (`src-app/src/app/sidebar/agents_section.rs:48`), when its row tooltip is built, then it reads "No OSC 7501 status received. Antigravity reports it from version 1.5.25." (proof: `agents_section::tests::a_row_is_a_list_item_named_by_agent_title_workspace_and_state` reads it from the rendered row, and `the_no_status_tooltip_names_the_version_only_when_the_catalog_knows_it`)
- [x] Given a hosted pane whose foreground process is named `agy`, when it writes `ESC]7501;state=working ESC\`, then the worker publishes agent state Busy for the antigravity runtime (proof: `paneflow-serve` `worker_lifecycle::an_agy_process_drives_the_antigravity_row_from_its_osc_7501_reports`, a real host and worker, run on Windows 11 and on Linux in WSL)
- [x] Given that pane, when it then writes `ESC]7501;state=done ESC\`, then the worker publishes a Finished notice for it (proof: `paneflow-serve` `worker_lifecycle::an_agy_process_drives_the_antigravity_row_from_its_osc_7501_reports`, a real host and worker, run on Windows 11 and on Linux in WSL)
- [x] Given that pane, when it writes `ESC]7501;state=blocked:kind=permission ESC\`, then the worker publishes Attention and a needs-input notice (proof: `paneflow-serve` `worker_lifecycle::an_agy_process_drives_the_antigravity_row_from_its_osc_7501_reports`, a real host and worker, run on Windows 11 and on Linux in WSL)

---

### EP-002: Hook-reported program resume

A runtime that has hooks but does not speak OSC 7577 gets exact resume through a signed report that a hook writes on its behalf. agy is the first such runtime, on Linux and macOS.

**Definition of Done:**
- On Linux, a fake `agy` behind the shim whose hook runs `paneflow-ai-hook program-resume antigravity` produces the record `agy --conversation <uuid>` in `paneflow session inspect`.
- After a `SIGKILL` of the host and a restore, that pane runs `agy --conversation <uuid>` without an offer banner.
- `paneflow integrations install antigravity` writes the hook entry.
- Every US-002 check passed, and US-007 passed on Linux and macOS. A failed or blocked check keeps the epic open.
- `runtimes/README.md` documents `program_resume` (`native`, `hook`) and the `[program_resume_hook]` fields, and `ARCHITECTURE.md`, "Program resume (OSC 7577)", describes the hook mode and its owner rule.

#### US-002: Validate agy hooks through the shim (validation)
**Description:** As a maintainer, I want A1, A2, A3 and A7 settled on real agy so that the reporter and installer rest on observed behavior.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given agy 1.5.25 or later on Linux, started through the Paneflow shim in a dev instance, and a test entry in `~/.gemini/config/hooks.json` of that dev home, when a first prompt runs in an untrusted folder, then whether the `SessionStart` and `PreInvocation` commands ran, or the approval step agy showed (quoted verbatim), is recorded in this PRD's Changelog
- [ ] Given that hook on Linux, when it opens `/dev/tty` for writing and writes a test OSC 7577 report signed with the pane token, then whether `paneflow session inspect` shows the record is recorded
- [ ] Given that hook, when it reads its ancestry, then whether the direct child of the `PANEFLOW_AI_PID` process is the real `agy` is recorded
- [ ] Given a `PreInvocation` hook that sleeps 2 s, when a prompt is sent, then whether the `working` report comes more than 2 s later than without the sleep is recorded. 2 s is far above the observed 40 to 60 ms from Enter to `working` (R1), so a wait is unambiguous
- [ ] Given the macOS Scaleway Apple silicon host and the same global entry, when a first prompt runs in an untrusted folder, then whether the commands ran, or the approval step quoted verbatim, is recorded
- [ ] Given that macOS hook, when it writes the signed test report to `/dev/tty`, then whether `paneflow session inspect` shows the record is recorded
- [ ] Given that macOS hook, when it reads its ancestry, then whether the direct child of the `PANEFLOW_AI_PID` process is the real `agy` is recorded
- [ ] Given Windows 11 with agy started through the Paneflow shim in a dev instance, when a hook reads its ancestry, then whether the direct child of the `PANEFLOW_AI_PID` process is the real `agy.exe`, with the hook below it, is recorded
- [ ] Given any check that fails, when the result is recorded, then the stories it invalidates (US-004, US-005) are set to BLOCKED with the reason

#### US-003: `program_resume = "hook"` descriptor mode
**Description:** As a runtime author, I want to declare that a runtime's hooks report its resume command, so that Paneflow keeps the token for it and knows how to install and run the reporter.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given a descriptor with `program_resume = "hook"` and a `[program_resume_hook]` table with `config = "antigravity"`, `events` and `session_id_field`, when the build runs, then it succeeds and the generated catalog exposes those three values for the runtime
- [ ] Given `program_resume = "hook"` without a `[program_resume_hook]` table, when the build runs, then it fails naming the descriptor and the missing table
- [ ] Given `[program_resume_hook]` with `config = "unknown"`, when the build runs, then it fails naming the descriptor, the field and the accepted values
- [ ] Given `[program_resume_hook]` with `program_resume` absent or `native`, when the build runs, then it fails naming the descriptor
- [ ] Given `program_resume = "hook"` whose `session_argv` matches none of its `native_argv` templates, when the build runs, then it fails naming the descriptor
- [ ] Given a hook-mode agent launched through the shim, when its real binary starts, then `OSC7577_TOKEN` is in its environment
- [ ] Given an agent with neither `native` nor `hook`, when its real binary starts through the shim, then `OSC7577_TOKEN` is absent

#### US-004: Reporter mode `paneflow-ai-hook program-resume <slug>`
**Description:** As an agy user, I want each agy hook to report the exact resume command over OSC 7577, so that the host records my conversation.

**Priority:** P0
**Dependencies:** Blocked by US-002, US-003

**Acceptance Criteria:**
- [ ] Given a Linux PTY whose chain is shim, real `agy`, `sh`, reporter, with the pane token and stdin `{"conversationId":"<uuid>","cwd":"<absolute dir>"}`, when the reporter runs, then the PTY master reads one OSC 7577 sequence that `paneflow_program_resume::classify` accepts with that token
- [ ] Given that sequence, when it is parsed, then `pid` is the real agy's pid, `argv` decodes to `agy`, `--conversation`, `<uuid>`, and `cwd` decodes to the payload's directory
- [ ] Given the same chain on Windows with the reporter under `cmd.exe`, when it runs, then the report is written to `CONOUT$` and the ConPTY master reads it whole
- [ ] Given no `OSC7577_TOKEN`, when the reporter runs, then it exits 0 and writes nothing to the terminal
- [ ] Given no `PANEFLOW_AI_PID`, or a value that is not an ancestor, when the reporter runs, then it exits 0 and writes nothing to the terminal
- [ ] Given a direct child of the shim whose executable stem is not in the runtime's `process_aliases`, when the reporter runs, then nothing is written
- [ ] Given a payload without `conversationId`, or with an empty value or one containing a control character, when the reporter runs, then nothing is written
- [ ] Given a payload `cwd` that is relative, when the reporter runs, then the report has no `cwd` key
- [ ] Given an unknown slug argument, when the reporter runs, then it exits 0, writes nothing to the terminal, and the hook log records the unknown runtime
- [ ] Given any run, when it ends, then nothing was written to stdout, and the token appears neither on the terminal nor in the hook log

#### US-005: Antigravity hook installer and Settings row
**Description:** As an agy user, I want to install Paneflow's hook for agy from Settings or the CLI, so that resume works without editing agy's files by hand.

**Priority:** P1
**Dependencies:** Blocked by US-002, US-003, US-004

**Acceptance Criteria:**
- [ ] Given a test home with no `.gemini/config/hooks.json`, when `paneflow integrations install antigravity` runs, then the file holds an entry named `paneflow` with one command per event of the descriptor's `[program_resume_hook].events` (`SessionStart`, `PreInvocation`), each running the reporter with `program-resume antigravity` and `timeout` 5
- [ ] Given a file with other named entries, when the install runs, then every other entry keeps its JSON value
- [ ] Given a `paneflow` entry pointing at an older reporter path, when the install runs, then the entry points at the current reporter and appears once
- [ ] Given that older entry and an installed marker, when the desktop's existing refresh `adopt_and_refresh_installed` runs (`crates/paneflow-agent-integrations/src/integrations.rs:827-836`), then the entry points at the current reporter and appears once
- [ ] Given a file that is not valid JSON, when the install runs, then it fails with an error naming the file, and the file's bytes are unchanged
- [ ] Given an installed entry, when `paneflow integrations remove antigravity` runs, then only the `paneflow` entry is gone
- [ ] Given Windows, when the entry is written, then its command is the quoted absolute path of `paneflow-ai-hook.exe` followed by `program-resume antigravity`
- [ ] Given Linux or macOS, when the entry is written, then its command runs the `paneflow-ai-hook.sh` wrapper
- [ ] Given Settings › Agents, when the Antigravity row is shown, then its state is Installed or Not installed, not detection only
- [ ] Given US-002 recorded an approval step, when the row is shown, then that step is its `post_install_step`
- [ ] Given US-002 recorded no approval step, when the row is shown, then it shows no post-install step

#### US-006: agy in hook mode, restored after a host loss on Linux
**Description:** As an agy user on Linux, I want my agy pane to come back in the same conversation after the host dies, so that a crash or update costs me nothing.

**Priority:** P0
**Dependencies:** Blocked by US-003, US-004

**Acceptance Criteria:**
- [ ] Given `runtimes/antigravity/runtime.toml`, when the catalog is generated, then antigravity's reporting mode is `hook` with `config` `antigravity`
- [ ] Given that catalog, when its hook table is read, then `events` is `SessionStart`, `PreInvocation` and `session_id_field` is `conversationId`
- [ ] Given that catalog, when its resume templates are read, then `session_argv` is `["agy", "--conversation", "{session_id}"]` and `native_argv` holds exactly that one template
- [ ] Given antigravity's `session_id_pattern`, when it is matched, then it accepts `89169f59-ed6b-4397-b314-c3cea259fb35` and rejects `89169f59`
- [ ] Given the descriptor, when Settings › Agents lists it, then its summary reads "Paneflow shows Antigravity's turn status from the OSC 7501 reports agy sends, and resumes the exact conversation after a host loss through OSC 7577 once its Paneflow hook is installed."
- [ ] Given a hosted Linux pane running a fake `agy` through the shim that runs the reporter with a UUID payload, when `paneflow session inspect` runs, then the record argv is `agy --conversation <uuid>`
- [ ] Given that record, when the host is killed with `SIGKILL` and the desktop restores the session, then the pane runs `agy --conversation <uuid>` and shows no offer banner
- [ ] Given a payload id that does not match the UUID pattern, when the session is restored, then the command is offered in a banner and not run
- [ ] Given the fake agy exits on its own before the host loss, when the session is restored, then the pane is a plain shell
- [ ] Given `agents.restore_conversations = false`, when the session is restored, then the command is offered and not run

#### US-007: Live agy resume on Linux and macOS (validation)
**Description:** As a maintainer, I want the whole path proven with a real agy, so that the fake-agy test is not the only evidence.

**Priority:** P1
**Dependencies:** Blocked by US-002, US-005, US-006

**Acceptance Criteria:**
- [ ] Given a Linux dev instance with the integration installed, when a real agy pane runs one prompt, then `paneflow session inspect` shows `agy --conversation <id>`, and `<id>` is the id agy prints at exit
- [ ] Given that pane, when the dev host is stopped by its PID with `SIGKILL` and the session restored, then agy reopens the same conversation
- [ ] Given that pane, when `/clear` runs and one more prompt is sent, then the record holds the new conversation id
- [ ] Given a record edited to a UUID agy does not know, when the session is restored, then agy prints its not-found error, the pane returns to the shell, and no second attempt runs
- [ ] Given macOS on the Scaleway host, when a real agy pane runs one prompt, then `paneflow session inspect` shows `agy --conversation <id>` with the id agy prints at exit
- [ ] Given that macOS pane, when the dev host is killed by its PID and the session restored, then agy reopens the same conversation

---

### EP-003: Windows resume for agy

On Windows, OSC 7577 records have the same owner checks as on Unix. cmd panes can resume, and a real agy resumes its conversation once `tasks/prd-program-resume.md` EP-007 lifts the token gate.

**Definition of Done:**
- On Windows 11 x64, a report whose owner runs as another user is rejected.
- A cmd pane resumes a record with its exact argv.
- A real agy pane resumes its conversation after a host loss in pwsh and in cmd. The epic stays open while `tasks/prd-program-resume.md` US-027 keeps the gate closed.
- `tasks/prd-program-resume.md` records in its Changelog that US-029's cmd banner and US-022's cmd fallback are replaced by US-009 here.

#### US-008: Owner user check on Windows
**Description:** As a Windows user, I want records accepted only from my own processes, so that another account's process in the pane cannot plant a command that runs as me.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given a report whose owner pid runs under the host's user SID and belongs to the pane, when the host admits it, then it is admitted
- [ ] Given the pid of a process running as LocalSystem, when the host's owner check runs on it, then it is rejected
- [ ] Given a pid whose token cannot be opened, when the owner check runs, then it is rejected
- [ ] Given a pid that exited before the check, when the owner check runs, then it is rejected

#### US-009: Resume delivery for cmd.exe panes
**Description:** As a cmd user on Windows, I want resumes to run in my cmd pane, so that cmd is not the one shell where programs never come back.

**Priority:** P2
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given a record and a cmd pane, when the pane restarts with a resume handoff, then the pane's arguments are `/k` and the absolute path of `resume-<attempt>.cmd` in the session directory, and do not include `/d`
- [ ] Given that pane, when the launcher runs the record's 9-element argv from `tasks/prd-program-resume.md` US-015, then the dumped argv equals it element for element
- [ ] Given a script path containing any of `&<>()@^|%"`, when delivery is planned, then no delivery happens and the pane shows the existing offer banner
- [ ] Given an attempt that started or failed, when it ends, then no `resume-*.cmd` file remains in the session directory
- [ ] Given a catalog conversation in a cmd pane, when it resumes, then it uses the same delivery

#### US-010: Live agy resume on Windows (validation)
**Description:** As a Windows agy user, I want the whole path proven on Windows hardware, so that resume works on the platform where the protocol probes ran.

**Priority:** P1
**Dependencies:** Blocked by US-005, US-006, US-008, US-009. External: `tasks/prd-program-resume.md` US-027, US-028, US-029

**Acceptance Criteria:**
- [ ] Given Windows 11 x64 with the token gate lifted and the integration installed, when a real agy pane in pwsh runs one prompt, then `paneflow session inspect` shows `agy --conversation <id>`, and `<id>` is the id agy prints at exit
- [ ] Given that pane, when the dev host is stopped by its PID and the session restored, then agy reopens the same conversation in pwsh
- [ ] Given a cmd pane, when the same steps run, then agy reopens the same conversation in cmd
- [ ] Given a WSL pane running agy, when a prompt runs, then no record appears
- [ ] Given the gate still closed, when this story is attempted, then it is set to BLOCKED naming `tasks/prd-program-resume.md` US-027

## Open Questions

- **Upstream request to Google.** Ask for three things. (1) Native OSC 7577 reporting of `agy --conversation <id>` on new, resumed, cleared and forked conversations. (2) Removing `OSC7577_TOKEN` from tool subprocesses (A5). (3) A fork flag. When (1) ships, antigravity moves from `hook` to `native` and the installer removes its entry. Arthur files it; the reply drives no story here.
- **Merge EP-003 into `tasks/prd-program-resume.md` EP-007?** Keeping them apart avoids rewriting a tracked PRD. The cost is a cross-PRD dependency on US-010. Arthur decides. Either way, US-027 there should depend on US-008 here.
- **IPC fallback.** If US-002 finds no controlling terminal for hooks on a Unix platform, should the reporter send the signed report body to the host over IPC, for verification with the pane token? Decide after US-002.

## Files NOT to Modify

- `vendor/**`: upstream copies. US-009's script delivery exists precisely to avoid changing portable-pty's quoting.
- `native/**`: pinned engine and ConPTY archives.
- `crates/paneflow-program-resume/src/parse.rs`, `crates/paneflow-program-resume/src/verify.rs`: the certified protocol core. The reporter only calls `encode.rs` and `classify`.
- `src-app/src/terminal/program_resume.rs`: the restore decision is reused unchanged. agy enters it through `native_argv`.
- `runtimes/pi/runtime.toml`, `runtimes/claude-code/**`, `runtimes/codex/**`: other agents are out of scope.
- `crates/paneflow-shim/src/main.rs`: agy needs no argument rewriting.
- `docs/user/**`: a mirror synced from the site repository.
[/PRD]
