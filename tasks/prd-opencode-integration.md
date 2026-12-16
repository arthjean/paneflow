[PRD]
# PRD: OpenCode integration through its own terminal reports

> **Frozen on 2026-12-16.** Every epic but the checks of EP-005 is done and recorded here. Those checks moved to [`platform-validation/tasks.md`](platform-validation/tasks.md), with the other PRDs' remaining proofs; this file stays as the reference for the design and its evidence.

## Problem Statement

Paneflow users who run OpenCode 2 in a pane get less from Paneflow than users of Claude Code, Codex, Antigravity, Pi or fx. Each gap below was read in the code or observed on OpenCode 2.5.0 on 2026-12-09:

1. **Windows shows nothing.** OpenCode 2 ships win32 builds (opencode `packages/cli/script/build.ts:58-60`), and the Paneflow MSI already installs an `opencode.exe` shim (`packaging/wix/main.wxs:153`). Yet `runtimes/opencode/runtime.toml` declares `platforms = ["linux", "macos"]`. The host therefore refuses to attribute an `opencode.exe` process (`crates/paneflow-host/src/runtime_observer.rs:271-277`), Settings › Agents hides the card (`src-app/src/settings/tabs/agents/mod.rs:55-61`), and since `fce05b0e` (US-010 of `tasks/prd-fx-integration.md`) the launcher drops the OpenCode button (`crates/paneflow-agent-config/src/runtime_catalog.rs:216-220`).
2. **A finished turn is silent.** OpenCode reports `working`, `blocked`, `idle` and `clear` over OSC 7501, never `done` or `error` (opencode `packages/tui/src/context/program-status.ts:10-94`). The worker raises a Finished notice and the unread mark only on `done` (`crates/paneflow-serve/src/state.rs:567-583`).
3. **A host loss returns a shell.** OpenCode has no hook and no `continue_argv`, so no conversation is recorded (`src-app/src/agent_resume.rs:47-50`, `src-app/src/terminal/view/conversation.rs:362-384`). OpenCode 2.5.0 deletes `OSC7577_TOKEN` at startup and sends no OSC 7577 report (opencode `packages/cli/src/index.ts:35-36`), and Paneflow's shim strips the token for any runtime without `program_resume` (`crates/paneflow-shim/src/exec.rs:33-35`).
4. **The update line is wrong.** `[update] npm_package = "opencode-ai"` reads the frozen OpenCode 1 package (1.19.5), so an OpenCode 2 install never sees an update, and `curl_script` installs OpenCode 1 (opencode `services/site/src/lib/install-commands.ts:10-12`).
5. **Tab auto-naming fails.** Paneflow runs `opencode run --pure --format default --dir <scratch> <prompt>` (`src-app/src/auto_naming.rs:341-346`). OpenCode 2.5.0 answers `ERROR Unrecognized flag: --pure in command opencode run` and exits 1 (probed on Windows 11).
6. **The card is incomplete.** OpenCode has no conductor skill row and no light and dark tiles (`src-app/assets/icons/tiles/` holds none).

**Why now:** the upstream work this integration needs is in review. PR anomalyco/opencode#66586 (open since 2026-11-26) makes the TypeScript TUI report OSC 7577. Issue #60411 asks for `done` and `error`, and its author has a working change. Paneflow can be ready before either lands. The fx integration has just shipped the skill-only integration, the program resume grammar this PRD reuses, and the launcher filter that hid OpenCode on Windows.

## Overview

OpenCode declares its state and its resume command; Paneflow presents them. This is the model of Rex (superlogical.com/rex), which `runtimes/README.md` (Turn status section) already follows: no screen reading, no keystroke inference, no plugin.

Most of the work is data in `runtimes/opencode/runtime.toml`, because the host, worker and desktop pipelines for OSC 7501 and OSC 7577 do not know which agent they serve (F11). Four changes need code:

- an `npm_postinstall` update key, so Bun and pnpm let OpenCode's postinstall link its binary (TD-04);
- an `update.min_version` key, so an OpenCode 1 install is not offered an OpenCode 2 update (TD-05);
- an auto-naming command line the OpenCode 2 CLI accepts (TD-06);
- an exact native template with no placeholder, so the `opencode` report OpenCode sends from its Home screen resumes without a banner (TD-08).

Resume comes in two layers. A `--continue` bridge covers every OpenCode release that sends no report (TD-07). Native resume accepts the three commands #66586 reports, so it starts working as soon as a release contains that PR, with no Paneflow release (TD-09).

Code is written and validated on the Windows host. Linux is validated live on Arthur's Fedora machine. macOS is proven by the macOS CI leg, because no behavior in this PRD is macOS-specific (F14).

## Research Findings

| # | Finding | Source |
|---|---|---|
| F1 | OpenCode emits OSC 7501 from v2.1.0: `packages/tui/src/context/program-status.ts` exists in the `v2.1.0` tree and not in `v2.0.30`. The changelog lists #55172 under v2.0.29, but that change was reverted and re-landed in `c7ddff776c` (#55339), which only `v2.1.0` and later contain. | `git show v2.1.0:packages/tui/src/context/program-status.ts`; opencode `CHANGELOG.md:2195` |
| F2 | Reports: `state=idle:app=opencode` at rest; a `working` root plus one child record per working session; `blocked` with `kind=permission` or `kind=question` and the message "Permission needs input" or "Input needs response"; "N sessions working" or "N sessions need input" over several tabs; `state=clear` without an id on exit. A finished turn goes back to `idle`. | opencode `program-status.ts:10-94`, `session-tabs.tsx:160-209` |
| F3 | Every TUI in one directory reports the sessions of the shared tab strip (`tabs.scope: cwd`, the default), so all OpenCode panes in one folder show the same state, and a fresh idle TUI can report another terminal's permission prompt. Open upstream. | anomalyco/opencode#63134, #67309 (closed as its duplicate) |
| F4 | `done` and `error` are an open feature request; the TUI already computes unread and `failed` for its tabs. | anomalyco/opencode#60411; `session-tabs.tsx:166-172` |
| F5 | PR #66586 reports `opencode --session <id>`, or `opencode` on Home, with `--standalone` when given, plus the starting directory. Nothing is reported with `--server`, from `mini` or `run`, or from a source build. Quitting clears the report; SIGHUP and SIGTERM keep it. It bumps OpenTUI from 0.9.13 to 0.9.17. | anomalyco/opencode#66586 (body), issue #66462 |
| F6 | The Rust client `opencode-native` reports `["opencode-native", "--session", id]` and is not shipped. | opencode `packages/cli-rs/crates/tui/src/features/program_resume.rs:31-42`, `packages/cli-rs/README.md` |
| F7 | Session ids are `ses_` plus 12 hex and 14 base62 characters. `--session` reopens a session or creates it when missing, so no failure text exists. `--continue` reopens the latest root session whose directory is exactly the current one. | opencode `packages/schema/src/identifier.ts:16-31`, `packages/cli/src/commands/commands.ts:82-90`, `packages/tui/src/app.tsx:717-743` |
| F8 | OpenCode 2 installs from npm `@opencode/cli` (Bun needs `--trust`, pnpm needs `--allow-build` for its postinstall), `https://opencode.ai/v2/install`, Homebrew `anomalyco/tap/opencode-v2`, AUR `opencode-beta`. OpenCode 1 keeps `opencode-ai`, `https://opencode.ai/install` and `anomalyco/tap/opencode`. There is no PowerShell installer. | opencode `services/site/src/lib/install-commands.ts:1-20` |
| F9 | OpenCode 1 and 2 share configuration locations, and the migration guide tells users to keep a copy of their V1 setup: moving to OpenCode 2 is the user's decision. | opencode `services/site/src/docs/content/migrate-v1.mdx:35-45` |
| F10 | `opencode --version` prints `opencode v2.5.0`; `parse_version` keeps `2.5.0`. | Probe on Windows 11; `src-app/src/agent_launcher.rs:360-372` |
| F11 | The pipelines are agent-agnostic: the host stores OSC 7501 records and verifies OSC 7577 reports for any pane, the worker maps states (`state.rs:384-397`), and the desktop matches a report against `native_argv` by literal comparison (`src-app/src/terminal/program_resume.rs:91-121`). The build requires exactly one `{session_id}` or `{session_dir}` per template (`crates/paneflow-agent-config/build_support.rs:893-898`). | Paneflow code |
| F12 | `opencode run` (v2) has no `--pure` and no `--dir`; it has `--archived` (keeps the session out of lists) and `--format default|json`. It uses the background service when one runs and never leaves a new one running. | opencode `commands.ts:420-470`, `packages/cli/src/commands/handlers/run.ts:9-12` |
| F13 | OpenCode reads skills from `~/.agents/skills`, the folder of `skills_dir = "agents"`. | opencode `services/site/src/docs/content/skills.mdx:40-49` |
| F14 | The `macos_check` job of `.github/workflows/run_tests.yml` runs `cargo nextest run --workspace --locked --profile ci` on `aarch64-apple-darwin`; its log names every test with its result, and the JUnit report is uploaded only when the job fails (`run_tests.yml:660-670`). Process name normalization (`runtime_observer.rs:362-376`) is shared by every platform, and the OSC 7577 session check by Linux and macOS. | `.github/workflows/run_tests.yml` (`macos_check`) |
| F15 | OpenCode TUIs share one `opencode serve --service`, which the first TUI starts with `detached: true` and `windowsHide` on every platform and with that TUI's whole environment, `PANEFLOW_*` included (opencode `packages/client/src/service-contender.ts:19-28`). On Unix, Paneflow classifies a caller by walking its parent chain up to a pane's shell (`crates/paneflow-peer/src/membership.rs:121-185`): while the starting TUI lives, the service's tool shells, those of other panes' sessions included, classify as the starting pane; once it exits, the service is reparented and they classify as outside every pane. On Windows, a pane job has no limits (`crates/paneflow-peer/src/windows.rs:227-253`) and a detached spawn asks for no breakaway, so the service stays in the starting pane's job. Both outcomes are read from code, not observed. | Code reading |
| F16 | OpenCode asks for a feature request and design approval before a feature PR, and closes long AI-written PR text. The three upstream gaps already have their own issue or PR. | opencode `CONTRIBUTING.md:12-17, 80-96` |

Web research used the GitHub CLI on anomalyco/opencode (issues and PRs read on 2026-12-09) and the Rex pages read earlier in the session. No Context7 lookup was run for Bun and pnpm flags; A6 tracks them.

## Technical Decisions

**TD-01: OpenCode is declared on Windows.** `platforms = ["linux", "macos", "windows"]`. Keeping Windows out was rejected: OpenCode 2 ships for win32 and runs on Arthur's Windows host, and the MSI already ships its shim. `runtimes/README.md` (the `[[suggested_presets]]` paragraph) still says a descriptor stays available for detection on every target; the code has refused detection off the declared platforms since `41f67ccc`, so the sentence is rewritten.

**TD-02: `status_since = "2.1.0"`.** Evidence is the release tree (F1). This departs from `runtimes/README.md`, which accepts only a live probe or the agent's changelog; here the changelog names 2.0.29, a release whose tree has no reporter. US-003 also observes the reports live on 2.5.x.

**TD-03: no `status_app` and no `title_prefix`.** No other runtime descriptor declares `opencode` (`runtimes/*/runtime.toml`), and the current descriptor already attributes the process by its name alone. Unlike `fx`, whose name a JSON viewer shares, no other program is known to install as `opencode` (A10).

**TD-04: `update.npm_postinstall`.** A boolean in `[update]`, valid only with `npm_package`. When true, the Bun plan becomes `bun add -g --trust <package>@<version>` and the pnpm plan `pnpm add -g --allow-build=<package> <package>@<version>`, both in the explicit method and in Auto. npm, Yarn and Volta plans are unchanged. OpenCode declares it (F8). Hardcoding the flags for OpenCode was rejected: the descriptor is where per-agent install facts live.

**TD-05: `update.min_version`.** An `X.Y.Z` version. When the installed version is below it, the card offers no update and reads "{label} {installed} is installed. Paneflow updates {label} {min_version} and later." OpenCode declares `2.0.0`. Migrating an OpenCode 1 install automatically was rejected (F9).

**TD-06: the auto-naming command.** For OpenCode 2, or a version Paneflow cannot read: `opencode run --archived --format default <prompt>`, run in the scratch directory, which `summarizer_command` already sets as the working directory. `--archived` keeps the naming session out of OpenCode's lists; the session itself stays in OpenCode's database, which no flag prevents (F12). OpenCode 1 rejects `--archived` and keeps today's command, `run --pure --format default --dir <scratch> <prompt>`: the summarizer picks the command from the installed version `opencode --version` reports (F10), probed off the main thread. A single command for both was rejected: without `--archived`, every naming run would add a visible session to OpenCode 2's lists.

**TD-07: the `--continue` bridge.** `continue_argv = ["opencode", "--continue"]`. OpenCode then joins the observation path fx uses (Claude Code records its sessions through its hook instead): the pane records "latest session of this folder", and after a host loss types `opencode --continue` in that folder. Two restored panes in one folder get the existing shared-folder banner instead (`src-app/src/app/conversation_restore.rs:54`). A native record takes precedence, because the conversation restore yields to program resume (`src-app/src/terminal/view/program_resume_banner.rs:39-43`). Inferring the exact session from OpenCode's database was rejected: it is the kind of guess Rex excludes.

**TD-08: exact native templates.** A `native_argv` template may hold no placeholder at all; it then matches only the identical argv. A template that holds a placeholder still holds exactly one of `{session_id}` or `{session_dir}`, and `{absolute_path}` alone is refused. An exact template carries no data from the report, so it is the narrowest form of trust. This departs from `runtimes/README.md` and TD-03 of `tasks/prd-fx-integration.md`. The alternative, leaving the Home report to the offer banner, would show a banner on every OpenCode pane restored from its Home screen, which a PR #66586 build reports from launch.

**TD-09: OpenCode's native resume.**

```toml
[integration]
program_resume = "native"

[resume]
session_argv = ["opencode", "--session", "{session_id}"]
continue_argv = ["opencode", "--continue"]
session_id_pattern = '^ses_[A-Za-z0-9_]+$'
failure_markers = []
native_argv = [
    ["opencode", "--session", "{session_id}"],
    ["opencode", "--session", "{session_id}", "--standalone"],
    ["opencode"],
]
```

- `program_resume = "native"` makes the generated `keeps_program_resume_token` keep the token for `opencode` (`build_support.rs:1183-1197`), so the shim passes it on. OpenCode 2.5.0 deletes it from its own environment at startup, which keeps this harmless before #66586.
- The id pattern stays: it already accepts every generated id (F7) and refuses a leading `-`.
- `failure_markers` stays empty, because `--session` creates a missing session (F7).
- `opencode-native` and `opencode2-node` are not declared (Non-Goals).

**TD-10: macOS is proven in CI.** The macOS CI leg runs the whole test suite (F14), and nothing in this PRD has a macOS-only branch. A live pass on the rented Scaleway Mac would repeat what the Linux pass proves for the same TypeScript TUI and the same Unix host code.

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior |
|---|---|---|
| OpenCode before 2.1.0 | No OSC 7501 | Row from the process name only; tooltip "No OSC 7501 status received. OpenCode reports it from version 2.1.0." |
| Two OpenCode panes in one folder | Shared tab strip (F3) | Both rows show the same state. Recorded as an upstream limitation, not fixed in Paneflow |
| A turn ends | OpenCode sends `idle` | Busy to Idle, no Finished notice, until OpenCode sends `done` (#60411) |
| OpenCode quits | `state=clear` without an id | Every record of the pane is cleared |
| OpenCode 2.5.0 and a host loss | No record | The bridge types `opencode --continue` in the recorded folder |
| A #66586 build on a session | Report `opencode --session <id>` | Resumed without a banner |
| A #66586 build on Home | Report `opencode` | Resumed without a banner |
| `--server` or `run` | No report | The bridge applies |
| `opencode-native` | Report `opencode-native ...` | Not an OpenCode alias: handled as any unknown program, by the user's program resume mode |
| OpenCode 1 installed | `opencode-ai` 1.19.5 | No update offered; the card says Paneflow updates OpenCode 2.0.0 and later |
| Bun install without `--trust` | Postinstall skipped | Never produced: the Bun plan always carries `--trust` |
| Windows and the script method | No PowerShell installer | "OpenCode has no official installer script." |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|---|---|---|---|
| Shared status across one folder (F3) misleads a user with two OpenCode panes there | High: `tabs.scope: cwd` is the default | Medium | Documented in this PRD; the fix belongs to #63134; US-003 and US-014 record the observed behavior |
| On Windows, closing the pane whose OpenCode started the service ends the service for other panes (F15) | Medium | High: interrupts their turns | US-003 measures it; a positive result becomes an Open Question for an upstream report, not a Paneflow change |
| Tool shells of every OpenCode pane run under the service the first pane started and are attributed to that pane (F15) | High: read from code on Unix and Windows | High: another pane's identity | US-007 probes it on Windows before the skill ships, US-014 on Linux; a misattribution keeps the skill out of the descriptor |
| #66586 changes its commands before merging | Low | Low: the report falls back to the offer banner | US-013 replays the check on the release that contains it |
| `min_version` hides the update from an OpenCode 1 user who wants 2 | Low | Low | The card line says why |

## Assumptions & Constraints

| # | Assumption | Risk | Validated by |
|---|---|---|---|
| A1 | ConPTY forwards OpenCode's OSC 7501 reports to the host | Medium | US-003 |
| A2 | Closing the pane whose OpenCode started the service leaves OpenCode running in the other panes | High | US-003 |
| A3 | A `paneflow` call from an OpenCode tool shell is never attributed to another pane. F15 suggests it is, on every platform, whenever two OpenCode panes share one service | High | US-007 (Windows), US-014 (Linux) |
| A4 | #66586 keeps the three commands of F5 when it merges | Medium | US-013 |
| A5 | The #66586 branch builds a compiled OpenCode binary on Windows with its own build script | Medium | US-013 |
| A6 | Bun accepts `add -g --trust` and pnpm accepts `add -g --allow-build=<package>` in the versions on the validation machines | Medium | US-004 (documentation lookup), US-014 (live Bun update) |
| A7 | icons.paneflow.dev offers an OpenCode light and dark tile | Medium | US-008 |
| A8 | `opencode run --archived --format default` prints the answer on stdout in a form `sanitize_response` accepts | Medium | US-006 (fake), US-014 (real CLI) |
| A9 | Arthur's OpenCode installs on Windows and Fedora have a working model provider for live turns | Low | US-003, US-014 |
| A10 | No other program installs a binary named `opencode` on the validation machines | Low | US-003, US-014 |
| A11 | `opencode session list --format json` still returns the fields `src-app/src/opencode_sessions.rs` reads (read in opencode `packages/cli/src/commands/handlers/session/list.ts:33-45`, not run against Paneflow's reader) | Low | US-003, US-014 |

Constraints:
- No file I/O, git or subprocess on the GPUI main thread (R2.1).
- No comment in source (R6.1). A bug fix lands with a red-then-green test read where the user sees the value (R7.1).
- Every change keeps a working path on Linux, macOS and Windows (R3.2); OpenCode-specific behavior is data in its descriptor.
- A live check runs in a debug build on its own tagged home (`scripts/dev.ps1 -Tag <name>`), never in the installed app, and a dev host is stopped by its PID or its home's `stop` command.

## Non-Goals

- **No code in the OpenCode repository.** OSC 7577 (#66586), `done` and `error` (#60411) and per-terminal status (#63134) each have an upstream owner. Paneflow is made ready for them; supporting them in public is Arthur's call.
- **No `opencode-native` or `opencode2-node` alias.** The Rust client is not shipped and reports another program name (F6); the Node build is a development channel.
- **No plugin, hook or database read to infer status or the session.** The TUI deletes the token before plugins load, and server plugins run in the shared service, outside the pane.
- **No automatic migration from OpenCode 1 to 2** (F9).
- **No usage meters for OpenCode.** `crates/paneflow-agent-config/src/usage/accounts.rs` covers Claude Code, Codex and Grok only.
- **No change to caller identity rules** in `crates/paneflow-peer` or `crates/paneflow-host/src/peer.rs`.
- **No sessions reader change.** `opencode session list --format json` already returns the fields `src-app/src/opencode_sessions.rs` reads (A11).
- **No live macOS pass** (TD-10).

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, run before every commit
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lint on the Windows host
- `cargo nextest run --workspace --locked --profile ci` - the CI test runner
- `bash scripts/check-source-hygiene.sh` - no comment in source, nothing after a test module
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in tests
- `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo nextest run --workspace --locked --profile ci` in a WSL clone of the commit (`git clone /mnt/c/dev/paneflow`, with only `native/libghostty/prebuilt/x86_64-unknown-linux-gnu/lib` copied in) - the `cfg(unix)` code and tests, which the Windows host never compiles
- `bash scripts/check-helper-sizes.sh` in that WSL clone after its test run - helper size caps, required when a descriptor changes, because the shim embeds the generated catalog

## Epics & User Stories

### EP-001: OpenCode turn status on Linux, macOS and Windows

An OpenCode pane gets its agent row and its turn status from OpenCode's own reports on all three platforms, and OpenCode appears in the launcher and Settings › Agents on Windows.

**Definition of Done:**
- The generated catalog lists Windows for `ai.opencode.cli` and `display.status_since` `2.1.0`.
- A host and worker test on Unix and one on Windows drive the OpenCode row through Busy, Attention and Idle from OpenCode's report shapes.
- The US-003 record holds a result for each of its checks.

#### US-001: Declare OpenCode on Windows with its status version
**Description:** As a Windows user, I want Paneflow to recognize OpenCode, so that its pane gets a row, a launcher button and a Settings card.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `runtimes/opencode/runtime.toml` with `platforms = ["linux", "macos", "windows"]`, when the catalog is generated on Windows, then `supports_current_platform()` is true for `ai.opencode.cli`
- [x] Given Windows, when the runtime observer resolves the process name `opencode.exe`, then it returns `ai.opencode.cli` (this criterion fails before the change)
- [x] Given Windows and `opencode_button_visible: true`, when `TerminalAgent::visible` runs, then it lists OpenCode (this criterion fails before the change)
- [x] Given Windows and `fx_button_visible: true` and `pi_button_visible: true`, when `TerminalAgent::visible` runs, then it still lists neither fx nor Pi
- [x] Given Windows, when Settings › Agents builds its installed and missing agent lists, then OpenCode is in one of them
- [x] Given the generated catalog, when OpenCode is read, then `display.status_since` is `2.1.0`
- [x] Given an OpenCode pane that sent no OSC 7501 report within the 3 s grace, when its row tooltip is built, then it reads "No OSC 7501 status received. OpenCode reports it from version 2.1.0."
- [x] Given `runtimes/README.md`, when it is read, then it states that detection, the launcher and Settings › Agents apply only on a descriptor's declared platforms, and that `status_since` may rest on the agent's release tree when its changelog is wrong

#### US-002: Drive the OpenCode row from OpenCode's report shapes
**Description:** As an OpenCode user, I want my pane's row to follow OpenCode's working, waiting and idle reports, so that I see which pane needs me.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given a hosted Unix pane whose foreground process is named `opencode`, when it writes `ESC]7501;state=idle:app=opencode ESC\`, then the worker snapshot's `foreground_runtime_id` for the session is `ai.opencode.cli`
- [x] Given that pane, when it writes a `working` root with `app=opencode` and a base64 `title`, then the worker publishes Busy for the OpenCode runtime
- [x] Given that pane, when it writes a root `blocked:kind=permission:app=opencode` whose `msg` is the base64 of "Permission needs input", then the worker publishes Attention and a needs-input notice for the session
- [x] Given a `working` root and a working child record `id=s1`, when the root becomes `idle` and the child is cleared with `state=clear:id=s1`, then the worker publishes Idle and no Finished notice
- [x] Given a session with root and child records, when the pane writes `state=clear` with no id, then the session holds no program status record
- [x] Given that pane, when it writes `state=done:app=opencode` after `working`, then the worker publishes one Finished notice
- [x] Given a hosted process named `opencode-native` that writes the same reports, when the scan runs, then `foreground_runtime_id` is absent
- [x] Given a hosted Windows pane whose foreground process is a copy of `PING.EXE` named `opencode.exe` while PowerShell writes the `working` report through ConPTY, when the scan runs, then the worker publishes Busy for the OpenCode runtime (the Antigravity pattern of `crates/paneflow-serve/tests/worker_lifecycle.rs:582-612`)

#### US-003: Validate OpenCode status on Windows with the real CLI
**Description:** As a maintainer, I want each status behavior checked with OpenCode 2.5 or later on Windows, so that the PRD does not rest on fakes alone.

**Priority:** P0
**Dependencies:** Blocked by US-001, US-002

**Acceptance Criteria:**
- [x] Given an OpenCode pane in a tagged debug instance, when a turn runs, then `paneflow ls` reports the pane's agent as OpenCode and working, then idle when the turn ends (A1)
- [x] Given a permission prompt in OpenCode, when it waits, then `paneflow ls` reports the pane as needing input
- [x] Given OpenCode panes in two different folders, when one works and the other rests, then each reports its own state
- [x] Given two OpenCode panes in one folder, when one works, then the record states what the other pane reports (F3), and a shared state is not counted as a failure
- [x] Given pane A whose OpenCode started the background service and pane B mid-turn, when pane A is closed, then the record states whether pane B's turn completes (A2)
- [x] Given a folder with OpenCode sessions, when the sessions sidebar opens on Windows, then it lists them
- [x] Given any check that fails, when the result is recorded, then the story it disproves is set back to IN_REVIEW with the reason

**Record (2026-12-09, Windows 11, OpenCode 2.5.0 from `~/.bun/bin`, debug build on `~/.paneflow-dev-opencode`, driven through the dev CLI and agent-desktop):** `paneflow ls` carries no agent state, so the states were read with `paneflow status <surface>` and `paneflow ps`, the same worker projection; that CLI names an agent at rest `finished`.
- A turn: `finished (opencode)` at rest, `thinking (opencode)` for the whole 50 s turn, `finished` once it ended; `ps` listed the tool as `opencode` (A1 holds).
- A question (OpenCode's question tool) and a real permission prompt (`bash: ask` in a project `opencode.json`, "Permission required" for `echo hello`) both read `waiting_for_input`.
- Two folders: pane B went `thinking` then `waiting_for_input` while pane A stayed `finished`.
- Two panes in one folder: while the first ran a 40 s turn, the second, on its Home screen, stayed `finished` throughout. The shared state of F3 did not appear in this setup.
- The service: once pane A's OpenCode had started `opencode serve --service` (a descendant of pane A's TUI), closing pane A's workspace mid-turn in pane B killed that service. Pane B's TUI started a new service within a second, and its turn completed (1 min 11 s, full text). The service dies with the pane that started it, but no turn was lost (A2).
- The Agent sessions panel opened from the Changes dock listed both OpenCode sessions of the folder ("Mountain village story request", "Bash hello command").

---

### EP-002: A complete OpenCode card in Settings › Agents

The OpenCode card updates OpenCode 2 through the channel that installed it, leaves an OpenCode 1 install alone, names tabs, offers the conductor skill and shows OpenCode's tiles.

**Definition of Done:**
- The OpenCode update plans read `@opencode/cli`, with `--trust` for Bun and `--allow-build` for pnpm.
- `summarize` returns a title from a fake OpenCode 2 CLI.
- `AgentUpdateState::newer_version` offers nothing for an installed OpenCode `1.19.5`.
- `paneflow integrations install opencode` writes `~/.agents/skills/paneflow-conductor/SKILL.md`, or US-007 is BLOCKED with the A3 evidence.
- The catalog names OpenCode's two tiles, or US-008 is BLOCKED because icons.paneflow.dev has none.

#### US-004: Update OpenCode 2 from its own channels
**Description:** As an OpenCode 2 user, I want the card to offer the real latest version and an update command that works, so that I can update from Paneflow.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the generated catalog, when OpenCode's update section is read, then `npm_package` is `@opencode/cli`, `curl_script` is `https://opencode.ai/v2/install`, `self_update` is `["opencode", "upgrade"]`, `npm_postinstall` is true and `powershell_script` is absent
- [x] Given an OpenCode executable under `~/.bun/bin` with `~/.bun/install/global/node_modules/@opencode/cli` present and latest `2.6.0`, when the Auto plan is built, then it runs `bun add -g --trust @opencode/cli@2.6.0`
- [x] Given the explicit pnpm method for OpenCode and latest `2.6.0`, when its plan is built, then it runs `pnpm add -g --allow-build=@opencode/cli @opencode/cli@2.6.0`
- [x] Given the explicit npm method for OpenCode and latest `2.6.0`, when its plan is built, then it runs `npm install -g @opencode/cli@2.6.0`
- [x] Given Codex under `~/.bun/bin`, when its Auto plan is built, then it still runs `bun add -g @openai/codex@<latest>` without `--trust`
- [x] Given a test descriptor with `npm_postinstall = true` and no `npm_package`, when the build runs, then it fails naming the descriptor and the key
- [x] Given Windows and the script method for OpenCode, when its plan is built, then it fails with "OpenCode has no official installer script."
- [x] Given `runtimes/README.md`, when it is read, then it documents `npm_postinstall`, and the flag syntax it states matches the Bun and pnpm documentation looked up for A6

#### US-005: Leave an OpenCode 1 install to the user
**Description:** As an OpenCode 1 user, I want Paneflow not to offer OpenCode 2 as an update of my install, so that I migrate when I choose.

**Priority:** P1
**Dependencies:** Blocked by US-004

**Acceptance Criteria:**
- [x] Given OpenCode's descriptor with `[update] min_version = "2.0.0"`, when the catalog is generated, then OpenCode's update section exposes `2.0.0`
- [x] Given installed `1.19.5` and latest `2.6.0`, when `AgentUpdateState::newer_version` runs, then it returns no version (this criterion fails before the change)
- [x] Given installed `1.19.5`, when the OpenCode card renders, then it shows "OpenCode 1.19.5 is installed. Paneflow updates OpenCode 2.0.0 and later." and no update button
- [x] Given installed `2.5.0` and latest `2.6.0`, when `newer_version` runs, then it returns `2.6.0`
- [x] Given a test descriptor whose `min_version` is not `X.Y.Z`, when the build runs, then it fails naming the descriptor and the key
- [x] Given `runtimes/README.md`, when it is read, then it documents `min_version`

#### US-006: Name tabs with the OpenCode 2 CLI
**Description:** As a user whose tab names come from OpenCode, I want auto-naming to call a command my OpenCode version accepts, so that my tabs get titles again.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a fake `opencode` that exits 1 with "Unrecognized flag: --pure in command opencode run" when its arguments hold `--pure` or `--dir`, and otherwise prints `Parser fix`, when `summarize` runs with OpenCode as summarizer, then it returns `Parser fix` (this criterion fails before the change, returning no title)
- [x] Given OpenCode 2.5.0 as summarizer, when `summarizer_command` builds the command, then its arguments are `run`, `--archived`, `--format`, `default`, then the prompt, and its working directory is the scratch directory
- [x] Given OpenCode with no readable version, when `summarizer_command` builds the command, then it is the OpenCode 2 command
- [x] Given OpenCode 1.19.5 as summarizer, when `summarizer_command` builds the command, then its arguments are `run`, `--pure`, `--format`, `default`, `--dir`, the scratch directory, then the prompt
- [x] Given a fake `opencode` that exits 1, when `summarize` runs, then it returns no title and logs the exit status at debug level

#### US-007: Install the conductor skill for OpenCode

**Status: CANCELLED (2026-12-09).** Arthur cancelled the story after its record disproved A3: a skill that lets one pane's agent act under another pane's identity does not ship. It returns with a caller identity signal OpenCode can send (Open Questions).
**Description:** As an OpenCode user, I want to install Paneflow's conductor skill from the OpenCode card, so that OpenCode can read and drive other panes through the `paneflow` CLI.

**Priority:** P1
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [ ] Given a tagged Windows debug instance where pane A's OpenCode started the background service, when an OpenCode session in pane B runs `paneflow ls` through its shell tool, then the host attributes the call to pane B or to no pane (A3) *(disproved, see the record below)*
- [x] Given that call attributed to pane A, when the result is recorded, then the story is set to BLOCKED with the host log line, `skills_dir` stays out of the descriptor, and the finding is added to Open Questions
- [ ] Given `runtimes/opencode/runtime.toml` with `skills_dir = "agents"`, when the catalog is generated, then OpenCode's skills folder is `agents`
- [ ] Given a test home on Linux, when `paneflow integrations install opencode` runs, then it exits 0 and `~/.agents/skills/paneflow-conductor/SKILL.md` holds the versioned skill
- [ ] Given a test home on Windows, when `paneflow integrations install opencode` runs, then `.agents\skills\paneflow-conductor\SKILL.md` under the test profile holds the versioned skill
- [ ] Given that install, when the test home is listed, then no hook file and no reporter script was written
- [ ] Given fx's integration installed and OpenCode's then installed, when OpenCode's integration is uninstalled, then the skill file is still present
- [ ] Given Settings › Agents, when OpenCode's card renders with the skill not installed, then it shows a **Conductor skill** row with an off switch labeled "Paneflow conductor skill for OpenCode"

**Record (2026-12-09, Windows 11, OpenCode 2.5.0 from `~/.bun/bin`, debug build on `~/.paneflow-dev-opencode`, US-007 BLOCKED):** the caller was read with `paneflow api call system.whoami`, the identity `paneflow ls` relies on, run by OpenCode's shell tool. Panes C and D ran Windows PowerShell 5.1 (`default_shell`), and from each pane's own prompt `whoami` named that pane (`fe706857…` for C, `cd57c008…` for D). Pane C's OpenCode started `opencode serve --service`; pane D's OpenCode used it and started none.
- With OpenCode's default shell, the Microsoft Store PowerShell 7.7.1, every call from either pane's OpenCode read `external`. The Store PowerShell's children leave every Job Object (a `ping` it started: `IsProcessInJob` false for any job), so the host's job check does not apply to them.
- The tool shell of pane D's session runs under pane C's containment: its `pwsh.exe` is a child of `opencode-pty.exe`, a child of the service, a descendant of pane C's TUI, and `opencode-pty.exe`, the service and the TUI are all in pane C's pane job (F15 holds on Windows).
- With `"shell"` set to Windows PowerShell 5.1 in pane D's `opencode.json`, the same call from pane D's session returned `{"principal": "pane", "session": "fe706857-caef-4f87-aeb8-d8f9f2dcee16"}`, pane C's identity. Window log: `[2026-12-09T19:31:32Z DEBUG paneflow_host::peer] paneflow window: process 77468 (GetNamedPipeClientProcessId) classified pane through peer.classify in 576 us`.
- A3 is disproved: a `paneflow` call from one OpenCode pane's tool shell is attributed to the pane that started the service whenever that shell stays in the job. `skills_dir` stays out of `runtimes/opencode/runtime.toml`; the finding is under Open Questions.

#### US-008: Show OpenCode's tiles
**Description:** As a user, I want OpenCode's pane tab badge and sidebar logo to use OpenCode's tiles, so that its panes read like the other agents'.

**Priority:** P2
**Dependencies:** None

**Acceptance Criteria:**
**Record (2026-12-09):** `https://icons.paneflow.dev/icons.json` first listed 97 icons and none for OpenCode, so the story was BLOCKED (A7). Arthur then drew the OpenCode tiles in the icon library (`C:\dev\pf-icons-library`, `src/icons/defs/opencode.ts`, not yet committed or deployed). The two files come from that library's build output `dist/`, whose `fx.svg`, `codex.svg` and `claude-code.svg` are byte-identical to the deployed site, and `cmp` reports `opencode.svg` and `opencode-dark.svg` identical to `dist/`. The review of 2026-12-09 downloaded both tiles from the deployed icons.paneflow.dev, whose `icons.json` now lists `opencode` (99 icons): `cmp` reports both identical to the files in `src-app/assets/icons/tiles/` (SHA-256 `866efef6…` light, `5706bd5c…` dark).

- [x] Given icons.paneflow.dev, when its OpenCode light and dark tiles are downloaded, then `src-app/assets/icons/tiles/opencode.svg` and `opencode-dark.svg` are byte-identical to them
- [x] Given the descriptor with `badge_icon_light = "icons/tiles/opencode.svg"` and `badge_icon_dark = "icons/tiles/opencode-dark.svg"`, when the catalog is generated, then OpenCode exposes both paths
- [x] Given a light theme, when an OpenCode tab badge is resolved, then it uses `opencode.svg`, and on a dark theme `opencode-dark.svg`
- [ ] Given icons.paneflow.dev offers no OpenCode tile, when the result is recorded, then the story is BLOCKED with that reason and no hand-made tile is added (A7) *(not applicable: the site offers both tiles)*

---

### EP-003: OpenCode comes back after a host loss

After a host loss, an OpenCode pane reopens the session OpenCode reported, or the folder's latest session when OpenCode sent no report.

**Definition of Done:**
- The generated catalog marks OpenCode `native` with the templates of TD-09 and keeps the token for `opencode`.
- A Unix host test restarts `opencode --session <id>` from a fake OpenCode's signed report after a `SIGKILL` of the host, and a Windows test stores a report sent through ConPTY.
- A desktop test types `opencode --continue` for a pane without a record. *(Reworded 1.10: since EP-006 of `tasks/prd-rex-protocol-alignment.md` the host restarts the pane, so the proof is the Unix host test `detect_program_resume_unix::an_opencode_that_sends_no_report_is_detected_through_the_shim_and_comes_back_with_continue`.)*

#### US-009: Continue the folder's latest OpenCode session
**Description:** As an OpenCode user on any released OpenCode, I want a lost host to bring my pane back into OpenCode, so that I do not reopen it by hand.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the generated catalog, when OpenCode's resume section is read, then `continue_argv` is `["opencode", "--continue"]`
- [x] Given a pane whose foreground agent is OpenCode, when the conversation is recorded, then the record names `ai.opencode.cli` with an empty session id and the pane's folder (this criterion fails before the change) *(reworded 1.10: an `opencode` started with only the flags of its `[resume.detect]` rule, through the Paneflow shim, is stored by the host as one `detected` record owned by the program the shim starts, with the pane's folder; `detect_program_resume_unix::an_opencode_that_sends_no_report_is_detected_through_the_shim_and_comes_back_with_continue`, failed at 60 s with the rule removed)*
- [x] Given that record and a lost host, when the conversation restore runs, then the pane types `opencode --continue` in the recorded folder *(reworded 1.10: after a `SIGKILL` of the host, the restart runs `opencode --continue` in the recorded folder, same test; `resume_rules::tests::an_opencode_with_listed_flags_is_detected_and_restores_exactly_opencode_continue`)*
- [x] Given two restored OpenCode panes recorded in one folder, when the restore runs, then each shows the shared-folder banner and neither types the command *(reworded 1.10: Rex TD-03 removed the banners; the host refuses both with `shared_folder` and both come back as plain shells, the rule shared by every detect rule that runs fixed words, `detect_program_resume_windows::two_grok_panes_in_one_folder_both_come_back_as_plain_shells`)*
- [x] Given conversation restore turned off, when the host is lost, then the pane types nothing *(reworded 1.10: `terminal.program_resume.mode = off` drops every built-in rule, `resume_rules::tests::defaults_off_and_restore_conversations_off_drop_the_built_ins`)*

**Back to IN_REVIEW (2026-12-13, US-014 check (3)):** on `main` after a host loss, an OpenCode pane comes back as a plain shell. EP-006 of `tasks/prd-rex-protocol-alignment.md` removed the observation path these criteria rest on (`continues_by_observation`, `record_observed_conversation`, the conversation restore queue), and OpenCode has no `[resume.detect]` rule that would replace it. Restoring the behavior means a detect rule for OpenCode whose `run` is `opencode --continue`, as Grok has; that is Arthur's call.

**Review (2026-12-13, DONE):** the review restored the bridge in the form EP-006 of `tasks/prd-rex-protocol-alignment.md` gives every program that does not report: `runtimes/opencode/runtime.toml` declares `[resume.detect]` with `run = ["opencode", "--continue"]`, the 18 subcommands of `opencode --help` 2.5.1 and its alias `update` in `except`, and its 12 flags (`runtimes/opencode/fixtures/help-2.5.1.txt`): `--continue`, `--session`, `--prompt`, `--auto` and `--server` dropped, `--standalone`, `--log-level` and `--print-logs` kept, `--wizard`, `--completions`, `--help` and `--version` refused. A positional directory is not detected (`extra_argument`). `--server` is dropped rather than refused so the pane comes back as US-013's third check states. The rule is data the existing grammar reads; no Rust path changed.

#### US-010: Accept an exact native template with no placeholder
**Description:** As a runtime author, I want to declare a resume command that carries no data, so that a report of exactly that command resumes without a banner.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a test descriptor with `native_argv = [["alpha"], ["alpha", "--session", "{session_id}"]]`, when the build runs, then it succeeds and the catalog exposes both templates
- [x] Given a template `["alpha", "{absolute_path}"]`, when the build runs, then it fails naming the descriptor and the template index
- [x] Given a template with `{session_id}` twice, when the build runs, then it fails as before
- [x] Given a test runtime with the template `["alpha"]` and a settled record `alpha` in `ask` mode, when `restore_state` runs, then it returns `Resuming`
- [x] Given the same runtime and a record `alpha --verbose`, when `restore_state` runs, then it returns `Offered(AgentShape)`
- [x] Given a record whose program is `/usr/bin/alpha` in `ask` mode with no trusted command, when `restore_state` runs, then it returns `Offered(Untrusted)`
- [x] Given `runtimes/README.md`, when it is read, then it documents the exact template and the rule that a template with a placeholder holds exactly one of `{session_id}` or `{session_dir}`

#### US-011: Declare OpenCode's native resume
**Description:** As an OpenCode user, I want Paneflow to trust the resume command OpenCode reports, so that the session I had open comes back as soon as my OpenCode sends it.

**Priority:** P0
**Dependencies:** Blocked by US-009, US-010

**Acceptance Criteria:**
- [x] Given the generated catalog, when OpenCode is read, then `program_resume` is `native` and `native_argv` holds the three templates of TD-09
- [x] Given the generated catalog, when `keeps_program_resume_token("opencode")` runs, then it returns true (this criterion fails before the change)
- [x] Given a settled record `opencode --session ses_0123456789abABCDEFGHIJKLMN`, when `restore_state` runs, then it returns `Resuming`
- [x] Given the same record with `--standalone` appended, when `restore_state` runs, then it returns `Resuming`
- [x] Given a settled record `opencode`, when `restore_state` runs, then it returns `Resuming`
- [x] Given a record `opencode --session ses_0123456789abABCDEFGHIJKLMN --server http://127.0.0.1:4096`, when `restore_state` runs, then it returns `Offered(AgentShape)`
- [x] Given a record `opencode --session -x`, when `restore_state` runs, then it returns `Offered(AgentShape)`
- [x] Given the generated catalog, when OpenCode's summary is read, then it reads "Paneflow shows OpenCode's turn status from its OSC 7501 reports. After a host loss it resumes the session OpenCode reports through OSC 7577, or the folder's latest session when OpenCode sent no report."
- [x] Given Settings › Agents, when OpenCode's card renders, then it shows a **Native integration** row whose line is that summary

#### US-012: Prove OpenCode resume through the host
**Description:** As a maintainer, I want a real host to record and restart an OpenCode report, so that the whole path is proven, not only the decision.

**Priority:** P0
**Dependencies:** Blocked by US-011

**Acceptance Criteria:**
- [x] Given a Unix pane running a fake `opencode` that writes a signed OSC 7577 report with argv `opencode --session ses_0123456789abABCDEFGHIJKLMN` and a `cwd` using the pane's `OSC7577_TOKEN`, when `paneflow session inspect` runs, then the record holds that argv and that `cwd`
- [x] Given that record, when the host is killed with `SIGKILL` and the session is restored, then the pane's foreground process runs exactly that argv
- [x] Given a report signed with another token, when it reaches the host, then no record is stored
- [x] Given a Windows pane where a copy of the resume fixture named `opencode.exe` sends a report with argv `opencode`, when the host reads it through ConPTY, then the record holds `opencode` (the pattern of `crates/paneflow-host/tests/program_resume_windows.rs`)
- [x] Given a desktop pane with both a settled native record and a conversation record, when the restore runs, then the native argv runs and `opencode --continue` is not typed

#### US-013: Validate native resume with a build of PR #66586 on Windows
**Description:** As a maintainer, I want the exact resume checked against OpenCode's real reporter, so that the templates match what OpenCode sends.

**Priority:** P1
**Dependencies:** Blocked by US-012

**Acceptance Criteria:**
- [x] Given the first OpenCode release that contains #66586, or else a compiled build of `refs/pull/66586/head` fetched into `C:\dev\opencode`, on PATH as `opencode` in a tagged debug instance, when a session has one exchange and the dev host is killed by its PID and the app relaunched, then the pane runs `opencode --session <id>` without a banner and OpenCode shows the earlier exchange
- [x] Given that build on its Home screen, when the dev host is killed and the app relaunched, then the pane runs `opencode` without a banner
- [x] Given that build started with `--server`, when the dev host is killed and the app relaunched, then the pane types `opencode --continue`
- [x] Given `paneflow session inspect` on the first pane before the kill, when it is read, then the record's argv matches one template of TD-09 (A4)
- [ ] Given the build cannot be produced, when the result is recorded, then the story is BLOCKED with the build log excerpt and US-012 remains the proof (A5) *(not applicable: the build was produced)*

**Record (2026-12-10, Windows 11, `refs/pull/66586/head` at `d7d560a3` compiled with `bun run script/build.ts --single --skip-web-ui` into `C:\dev\opencode-pr66586`, a worktree of `C:\dev\opencode`; it prints `opencode v0.0.0-detached-202612092121`, a `detached` channel, so it reports; debug build of the working tree on `~/.paneflow-dev-oc-resume`, the PR build first on `PATH`, the host and the window killed by PID with `Stop-Process`, the app relaunched):**
- Home: `paneflow-host session inspect` read the record `["opencode"]`, cwd from the report. After the kill and relaunch, `paneflow-resume.exe` ran the pane's handoff file and started `opencode` (the Paneflow shim, then the PR build) on its Home screen: the automatic path, which an offer banner never takes without a click.
- Session: after one prompt the record read `["opencode", "--session", "ses_da126b944ffeHETnEaIlOwUd9s"]`, the first TD-09 template (A4 holds). After the kill and relaunch, `paneflow-resume.exe` started exactly `opencode --session ses_da126b944ffeHETnEaIlOwUd9s`, and OpenCode showed the earlier exchanges. No model answered: OpenAI's stored OAuth returned `Request failed: 401` and DeepSeek `Insufficient Balance` (A9 fails today), so each exchange is the prompt and its error, which still identifies the session.
- `--server`: with `opencode --server http://127.0.0.1:4599` (a standalone `opencode serve` started outside Paneflow), the host stored no record. After the kill and relaunch, the pane ran `opencode --continue` through `paneflow-resume.exe`, which reopened the folder's latest session.

**Review replay (2026-12-10, Windows 11, the same PR build at `d7d560a3`, debug build of the working tree on a fresh `~/.paneflow-dev-oc-review`, the window observed with agent-desktop screenshots, the host and the window killed by PID and the app relaunched each time):**
- Home: `paneflow-host session inspect` read `["opencode"]` with `cwd_source: report`. After the relaunch the pane's process tree read `pwsh` → `paneflow-resume.exe` → the Paneflow shim `opencode.exe` → the PR build, with no argument, and the window showed OpenCode's Home screen and no banner.
- Session: one prompt (the model answered `Request failed: 401`, A9 still fails) changed the record to `["opencode", "--session", "ses_da0fb3ad5ffeuzE46Ecnupl5ph"]`. After the relaunch the tree ran exactly `opencode --session ses_da0fb3ad5ffeuzE46Ecnupl5ph`, and the window showed the prompt and its error, with no banner.
- `--server`: quitting OpenCode cleared the record. A standalone `opencode serve --port 4599`, started outside Paneflow with `OPENCODE_SERVER_PASSWORD` (the PR build's server refuses a client without it), then `opencode --server http://127.0.0.1:4599` in the pane: the host stored no record, and `session.json` held the conversation `{"runtime": "ai.opencode.cli", "id": "", "cwd": "<the work folder>"}`. After the relaunch the tree ran `opencode --continue` through `paneflow-resume.exe`, and the window showed the folder's latest session (the earlier prompt).
- The `opencode serve --service` that the first pane's OpenCode started outlived the kill of the host and of that pane, as F15 reads from code; it was stopped by PID at the end.


---

### EP-004: Linux validation (final)

Every live check with a real OpenCode 2, on Arthur's Fedora machine, in a debug instance on its own tagged home.

**Definition of Done:** every US-014 check is recorded with its result, and a failed check has set its story back to IN_REVIEW with the reason.

#### US-014: Validate OpenCode on Linux
**Description:** As a maintainer, I want each behavior proven with the latest OpenCode 2 on Fedora, so that Linux is verified on real hardware.

**Priority:** P0
**Dependencies:** Blocked by US-003, US-005, US-006, US-007, US-008, US-013

**Acceptance Criteria:**
- [x] Given an OpenCode pane, when a turn runs and a permission prompt waits, then the sidebar row shows working, then needs-input, then idle *(record (1))*
- [x] Given two OpenCode panes in two folders, when one works, then the other stays idle *(record (2))*
- [x] Given an OpenCode pane after one exchange with a release without #66586, when the dev host is killed with `kill -KILL <pid>` and the app relaunched, then the pane runs `opencode --continue` and OpenCode shows the earlier exchange *(failed in record (3) before the detect rule; passed in the review's replay, record (8), on `f07dc088`)*
- [x] Given the first release that contains #66586, or else a compiled build of `refs/pull/66586/head` made on Fedora with OpenCode's build script, when the same kill runs, then the pane runs `opencode --session <id>` without a banner *(record (4), with the Fedora build of `d7d560a3`)*
- [x] Given that neither exists nor builds on Fedora, when the result is recorded, then the check reads "not run" with the build log excerpt, and US-013 remains the proof of native resume *(not applicable: the build was produced)*
- [x] Given an OpenCode 2 installed with `bun install -g --trust` at a version older than the latest, when the card's update runs, then `opencode --version` prints the latest version (A6) *(partly run in record (5); the review clicked the card's button, record (8))*
- [x] Given OpenCode as the summarizer, when a session gets its first exchange, then the tab gets a title from OpenCode (A8) *(not applicable: `ab0204f7` (US-009 to US-011 of `tasks/prd-rex-pane-info.md`) removed tab auto-naming, so no summarizer exists to run; A8 was checked on the CLI, record (6))*
- [x] Given `paneflow integrations install opencode`, when OpenCode lists its skills, then `paneflow-conductor` is among them, unless US-007 is BLOCKED *(not applicable: US-007 is CANCELLED and the descriptor declares no `skills_dir`)*
- [x] Given two OpenCode panes where pane A started the background service, when a session of pane B runs `paneflow ls` through its shell tool, then the host attributes the call to pane B or to no pane; a call attributed to pane A sets US-007 back to IN_REVIEW and removes `skills_dir` from the descriptor (A3) *(run, record (7): the call is attributed to pane A, so A3 is disproved on Linux; the criterion's own outcome for that case holds, since US-007 is CANCELLED and the descriptor declares no `skills_dir`)*
- [x] Given any check that fails, when the result is recorded, then the story it disproves is set back to IN_REVIEW with the reason *(US-009 for check (3); check (7) disproves A3, whose story US-007 was already CANCELLED for it)*

**Record (2026-12-13, Fedora 45, GNOME on Wayland, debug build of `56283e9f` from a detached worktree with its own `CARGO_TARGET_DIR` under `~/.cache/paneflow-oc-ep004`, home `~/.paneflow-dev-ocval`; panes ran zsh through a scratch `ZDOTDIR` that sources `~/.zshrc`, then puts a chosen folder first on `PATH`; every live turn used `opencode/deepseek-v4.1-flash-free` through a project `opencode.json` that also sets `permission.bash` to `ask`; evidence local, not tracked, in `~/.cache/paneflow-oc-ep004/evidence/`):** A9 failed with Arthur's own providers on this day (OpenAI `Request failed: 401`, Mistral "You need a subscription to access this API."), so the free OpenCode Zen model stood in. A10 holds: `which -a opencode` outside the panes lists only `~/.opencode/bin/opencode` (2.5.1, the latest on npm) besides Paneflow's shims. A11 holds: `opencode session list --format json` returns `id`, `title`, `updated`, `created` and `directory`.
(1) Passed. OpenCode 2.5.1 in pane alpha, asked to run `touch probe.txt`: the worker read `thinking`, then `waiting_for_input` with "Permission needs input", then, once the prompt was allowed, `thinking` and `finished` (`paneflow status --json` every 0.5 s; `finished` is the CLI's word for the idle row, which it also reads before any turn). The sidebar showed the row under Need you with its badge (`c1-need-you.jpg`), under Working (`c1-c2-working-alpha-idle-beta.jpg`), then under Idle (`c1-idle.jpg`).
(2) Passed. With OpenCode in alpha and beta, two turns in alpha left beta at `finished` in every sample, and the sidebar showed Working 1 (alpha) and Idle 1 (beta) (`c1-c2-working-alpha-idle-beta.jpg`).
(3) Failed. After a turn in alpha, `paneflow resume records` read "No resume record."; `kill -KILL` of the dev host, then a relaunch of the desktop, brought both panes back as plain zsh, with no agent row (`c3-after-relaunch-plain-shell.jpg`). Cause, read in code: `tasks/prd-rex-protocol-alignment.md` EP-006 (its Changelog 1.11 (7)) removed the desktop's observation path, and with it every reader of `continue_argv` (1.12 (2)); OpenCode 2.5.1 sends no OSC 7577 report and its descriptor has no `[resume.detect]` rule, so nothing is recorded.
(4) Passed. `refs/pull/66586/head` at `d7d560a3`, compiled on Fedora with `bun run script/build.ts --single --skip-web-ui` (prints `opencode v0.0.0-detached-202612131920`), put after the pane's shim folder on `PATH`. After one message, `paneflow resume records --session b4b27890…` read `trusted by opencode: opencode --session ses_d8f1f4516ffe6w4O5ENzE42RDY`. `kill -KILL` of the dev host and a relaunch of the desktop brought the pane back running exactly `.../pr-bin/opencode --session ses_d8f1f4516ffe6w4O5ENzE42RDY` (`/proc/<pid>/cmdline`, cwd the workspace folder), with no banner, OpenCode showing the earlier message (`c4-native-resume-no-banner.jpg`). The free tier refused to answer the build ("OpenCode 1.18.0 or newer is required to use the free tier", its version reads 0.0.0), so the session holds the message and that error; the resume check does not need an answer. Without `--session`, `paneflow resume records` lists the same record `untrusted (shell_unsupported)`, the listing defect recorded by `tasks/prd-fx-integration.md` 1.11.
(5) Partly run. `@opencode/cli@2.5.0` was installed with `bun add -g --trust` into a scratch `BUN_INSTALL` whose path ends in `/.bun`, so `package_manager_plan` picks Bun, and the desktop was relaunched with it first on `PATH`. The card's update button was not clicked: neo-compute refused every click because another agent's session held the desktop's input for the whole run (`client.dispatch_action open_settings` opened Settings, but no action selects the Agents page or presses Update). The command the plan builds (`agent_updates.rs:329`, test `bun add -g --trust @opencode/cli@2.6.0`) was run instead with the latest version, `bun add -g --trust @opencode/cli@2.5.1`: it ran the postinstall and `opencode --version` then printed `opencode v2.5.1`. A6 holds for Bun 1.4.5; the click through the card remains to be done by hand.
(6) Superseded. `ab0204f7` (US-009 to US-011 of `tasks/prd-rex-pane-info.md`) removed `auto_naming` and `automation.tab_auto_naming`: Paneflow no longer generates tab titles, so no summarizer runs. A8 was checked on the CLI instead: in a scratch folder, `opencode run --archived --format default -m opencode/deepseek-v4.1-flash-free "<naming prompt>"` exited 0 and printed only `Fix login redirect bug` on stdout, the model banner going to stderr. Observed, contrary to F12: the sessions those runs created are listed by `opencode session list --format json` (titles "Auth middleware login redirect", "Login redirect bug in auth middleware").
(7) A3 disproved, as on Windows. Beta's OpenCode (2.5.0 from the scratch Bun install) started `opencode.exe serve --service` (pid 1444025, parent beta's `opencode`, environment `PANEFLOW_SURFACE_ID=2054`), and alpha's OpenCode used it without starting another. Alpha's session (`b4b27890…`) ran `paneflow api call system.whoami` through its shell tool (the identity `paneflow ls` relies on, as in US-007's record): the answer was `"principal": "pane", "session": "cd958ccd-3f2c-4e14-87b9-e55bffad0c5c"`, beta's session (`c9-whoami-alpha.txt`); the tool shell's parent chain runs through the service to beta's OpenCode, as F15 reads it. A3 is disproved on Linux too.

**Review record (2026-12-13, Fedora 45, debug build of `f07dc088` in a detached worktree, home `~/.paneflow-dev-ocreview`, desktop on its own Xvfb display `:93` with lavapipe, panes driven by `paneflow send` and `xdotool`; evidence local, not tracked, in `~/.cache/paneflow-oc-ep004/evidence/review-2026-12-13/`):** (8) Check (3) passed: OpenCode 2.5.1 from `~/.opencode/bin`, behind the dev shim, answered one message in folder alpha. `paneflow resume records --session …` read `trusted by opencode.detect: opencode --continue`. After `kill -KILL` of the dev host and a relaunch of the desktop, a new host brought the pane back running `opencode --continue` (shim, then `~/.opencode/bin/opencode --continue`, cwd alpha), and OpenCode showed the earlier exchange (`r4-after-relaunch.png`). Check (4) was replayed because the detect rule now also matches the build of #66586: in folder gamma, the record read `trusted by opencode: opencode --session ses_…`, and after the kill the pane ran exactly `opencode --session ses_…` with no banner (`r11-after-second-kill.png`). The report won over the detect rule. Check (5) passed: `@opencode/cli@2.5.0` installed with `bun add -g --trust` into the scratch `BUN_INSTALL`, first on the desktop's `PATH`. The card read "v2.5.0 · v2.5.1 available" (`r6.png`); a click on Update turned it into "v2.5.1 · Updated" (`r7-clicked.png`), and that install's `opencode --version` printed `opencode v2.5.1`.
The replay found a defect check (3) does not cover: a pane brought back by `--continue` came back as a plain shell after a second host loss. Its record listed `untrusted (program_differs)`. `paneflow-resume` reports the PID it execs, which is the Paneflow shim, so `attempt_started` moved the record to the shim; the detect scan then saw the real OpenCode, the shim's child, and recorded a second record descending from the first; `RecordStore::candidate` keeps the ancestor, whose program is not OpenCode. `99c63ef5` had fixed this for a first detection only. Grok has the same path. The review fixed it (Changelog 1.11). With the fix, in folder delta, two exchanges, then a typed key to settle the resume, then a second `kill -KILL`, brought the pane back running `opencode --continue` both times, with both exchanges shown (`r13-delta-after-second-loss.png`).

---

### EP-005: CI (final)

Every workflow is green on the commit that merges, and the macOS CI leg proves the Unix code on `aarch64-apple-darwin`.

**Definition of Done:** every required workflow of the pull request passes on its final commit, and the `macos_check` and `windows_check` job logs show this PRD's platform tests passing.

#### US-015: Bring every workflow to green
**Description:** As a maintainer, I want the whole change proven by CI on every shipping target, so that it merges without a red job and macOS needs no live pass.

**Priority:** P0
**Dependencies:** Blocked by US-014

**Acceptance Criteria:**
- [ ] Given each CI run of the branch, when its result is recorded in this PRD's Changelog, then the record lists every failed job of that run and the commit that fixed it
- [ ] Given the final commit, when its runs end, then `tests_pass` and every job it depends on in `.github/workflows/run_tests.yml` pass
- [ ] Given the final commit, when the `macos_check` job log is read (`gh run view --log`), then nextest reports the Unix tests of US-002 and US-012 as PASS
- [ ] Given the final commit, when the `windows_check` job log is read, then nextest reports the Windows tests of US-002 and US-012 as PASS
- [ ] Given a failure that a rerun turns green, when it is recorded, then it is reported as a flake with its test name and not counted as a pass (R7.3)

## Open Questions

- **Upstream support.** Should Arthur comment on or test #66586, #60411 and #63134? Nothing in this PRD waits on it; each landing improves OpenCode in Paneflow without a Paneflow release.
- **The service on Windows.** If US-003 shows that closing the pane that started OpenCode's service ends other panes' turns (A2), it is OpenCode's process launch to change, not Paneflow's pane cleanup. Reporting it upstream is Arthur's call.
- **Caller identity from a shared service.** US-007 showed it on Windows (see its record): a `paneflow` call from pane D's OpenCode tool shell is attributed to pane C, whose OpenCode started the shared service, once the shell stays in the job. The identity model needs a signal OpenCode does not send today, so the conductor skill stays off for OpenCode until it has one. The same question exists for Codex's shared daemon.
- **The Microsoft Store PowerShell escapes pane jobs.** Found during US-007, outside this PRD: the children of the Store build of PowerShell 7 leave every Job Object, so a `paneflow` call from a plain pane whose shell is that PowerShell reads `external`, never its pane. Paneflow's Windows default shell is `pwsh.exe`, which resolves to the Store build on Arthur's machine. A fix belongs to caller identity (`crates/paneflow-peer`), out of scope here.

## Files NOT to Modify

- `RULES.md`: the owner's invariants.
- `vendor/**` and `native/**`: upstream copies and the terminal engine.
- `crates/paneflow-shim/src/exec.rs`: the token policy is generated from descriptors (TD-09).
- `crates/paneflow-peer/**` and `crates/paneflow-host/src/peer.rs`: identity rules are out of scope.
- `runtimes/fx/**` and `tasks/prd-fx-integration*`: the fx integration is still in progress in another session.
- `C:\dev\opencode`: no upstream code; US-013 only fetches and builds `refs/pull/66586/head` locally.
- Released sections of `CHANGELOG.md`: a new entry goes under the unreleased heading.

## Changelog

- 1.0 (2026-12-09): written from the exploration report "Intégration d'opencode" and the upstream state of anomalyco/opencode on 2026-12-09.
- 1.1 (2026-12-09): rubric review fixes. F15 rewritten (the service is spawned detached on every platform; Unix callers classify by parent chain), A3 raised to every platform, TD-06 keeps OpenCode 1's naming command, US-015 reads job logs because JUnit reports upload only on failure, US-014 gains a Linux build path for #66586.
- 1.2 (2026-12-09): EP-001 implemented. US-001 and US-002 are proven by tests on Windows (ConPTY included) and in a WSL clone for the Unix tests; the Windows-dependent tests were checked red with `windows` removed from the descriptor. The US-002 Unix tests live in `crates/paneflow-serve/tests/worker_opencode_status.rs` rather than `worker_lifecycle.rs`, which keeps only the Windows ConPTY test. The README's sentence on platforms now also says Settings › Agents and the launcher follow the declared platforms (TD-01). US-003 was recorded live on Windows the same day (see its record): every check holds; F3 did not reproduce, and closing the pane that started OpenCode's service kills the service, but the other pane's OpenCode starts a new one and finishes its turn.
- 1.3 (2026-12-09): EP-001 reviewed and DONE. The Windows ConPTY test `an_opencode_exe_drives_the_opencode_row_from_reports_sent_through_conpty` now also drives Attention (a `blocked:kind=permission` report, with its needs-input notice) and Idle (no Finished notice), as the epic's Definition of Done asks of the Windows test; before the review it stopped at Busy. US-003's first criteria name `paneflow ls`, which prints no agent state (`src-app/src/cli/read_cmds.rs`); the record reads the same worker projection through `paneflow status` and `paneflow ps` instead, and that substitution is accepted as the criterion's proof.
- 1.4 (2026-12-09): EP-002 implemented, US-004 to US-006 IN_REVIEW, US-007 and US-008 BLOCKED. `[update]` gains `npm_postinstall` and `min_version`; OpenCode reads `@opencode/cli`, `https://opencode.ai/v2/install` and `2.0.0`. A6 was looked up rather than assumed: `bun add --help` (Bun 1.4.5) lists `--trust`, `pnpm add --help` (pnpm 11.29.0) lists `--allow-build`, and Context7 `/pnpm/pnpm` (`pnpm/docs/global-packages.md`) gives `pnpm add -g --allow-build=<pkg> <pkg>`. The card line of TD-05 is built by `agent_card_status` in `src-app/src/settings/tabs/agents/mod.rs`, which `render_agent_head` calls; its test reads that line and the absent update offer, not a drawn window. TD-06's version is probed by `summarize` itself, on the naming thread, through `agent_launcher::probe_version`. US-007 is BLOCKED: A3 is disproved on Windows (see its record), so `skills_dir` stays out of the descriptor. US-008 is BLOCKED: icons.paneflow.dev has no OpenCode tile. Scope correction: four tests on `main` were red since EP-001 and `dc0de1fb` (fx sessions) and are updated to the committed descriptors: `descriptor_policies_match_the_epic_contract` and `fx_is_offered_on_linux_and_macos_and_never_on_windows` (Windows list with OpenCode), `launch_presets_follow_catalog_platforms_without_hiding_presentation` (7 Windows launchers), and `catalog_tables_match_the_pre_catalog_reference` (fx's session reader). Validation on the Windows host: fmt, clippy, source hygiene and wall-clock pass; the workspace suite ran 6534 tests with one failure, `ui_primitives::view_cache::tests::production_code_caches_views_only_through_view_cache`, which names `src-app/src/app/sidebar/lane.rs`, uncommitted work of another session. In a WSL clone of `3b33fb3b` with only this epic's diff applied: clippy and the helper size caps pass; of 6848 tests, `paneflow-host::program_resume` failed two tests at 30 s under the full-suite load and passed 23 of 23 alone, `validates_the_reviewed_macos_bundle_as_one_unit` needs the macOS libghostty archive the clone lacks, and two `paneflow-launch::resume_handoff` tests hung on an interactive bash until their 300 s timeout; none touches a file of this epic.
- 1.5 (2026-12-09): US-007 CANCELLED by Arthur (A3 disproved, see its record). US-008 implemented from the tiles Arthur drew in the icon library: `src-app/assets/icons/tiles/opencode.svg` and `opencode-dark.svg` are byte-identical to the library's `dist/`, and `badge_icon_light` and `badge_icon_dark` replace OpenCode's `badge_tile` in the descriptor. The comparison with the deployed icons.paneflow.dev waits for the library's deployment. `src-app/src/pane.rs` follows: the drawn badge strip of `twelve_tab_badges_build_one_path_per_painted_shape_on_every_frame` uses OpenClaw instead of OpenCode, which no longer draws its badge, and the round badge table (uncommitted work of another session) maps the two OpenCode tiles to the round copies already in `icons/tiles/round/`. EP-002 moves to IN_REVIEW.
- 1.6 (2026-12-09): EP-002 reviewed and DONE (US-004, US-005, US-006, US-008; US-007 stays CANCELLED, which the Definition of Done accepts in place of BLOCKED). Every criterion traces from a real entry point: the card through `render_agent_head` (`agent_card_status`, `AgentUpdateState::newer_version`, `offers_update`), the update plans through `plan_update` and `method_plan`, naming through `app/auto_naming.rs` on `smol::unblock` into `summarize`, and the badge through `pane.rs` (`badge_icon(light)`). Both bug-fix tests were checked red: with `opencode_rejects_archived` forced true, `an_opencode_2_cli_names_the_tab` returns `None`; with the `min_version` gate removed, both minimum-version tests fail. US-008's first criterion is now proven against the deployed icons.paneflow.dev (see its record). The review added the two `CHANGELOG.md` entries the epic lacked (update channel and OpenCode 1 line under Changed, tab naming under Fixed). Validation on the Windows host after the last change: `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, source hygiene and wall-clock pass; 215 targeted tests pass (all of `paneflow-agent-config`, and the `agent_updates`, `auto_naming`, `settings::tabs::agents`, `agent_launcher` and badge tests of `paneflow-app`). The full suite and the WSL clone run were not repeated: no code changed since the implementation run recorded in 1.4.
- 1.7 (2026-12-10): EP-003 implemented, US-009 to US-013 IN_REVIEW. OpenCode's descriptor declares `continue_argv`, `program_resume = "native"`, the three TD-09 templates and the new summary. `validate_native_argv` (`crates/paneflow-agent-config/build_support.rs`) accepts an exact template with no placeholder and still refuses `{absolute_path}` alone; the existing test that expected `["alpha", "--resume"]` to fail now uses `["alpha", "--resume", "{absolute_path}"]`, and `runtimes/README.md` documents the rule (this departs from TD-03 of `tasks/prd-fx-integration.md`, as TD-08 states). `paneflow-session-fixture` also dumps its argv when its first argument is `--session`, so a copy named `opencode` serves as the resumed program of the Unix host test, as `--resume` already did for fx. US-009's first two proofs start at the worker row: `row_from_snapshot` and `host_observed_agent` feed `record_observed_conversation`, the call `apply_host_observed_agents` makes; the shared-folder proof runs `plan_restore_order` then the view's restore. US-011's Settings row is proven through `integration_rows`, with the state `list_integrations` gives. The record test and the catalog test were checked red with `continue_argv` and `program_resume` removed. US-013 was run live on Windows (see its record); A9 failed on that day, so no model answered. Validation after the last code change: on the Windows host `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, source hygiene and wall-clock pass, and the targeted tests pass (`paneflow-agent-config` 119 of 119, 155 targeted `paneflow-app` tests, `program_resume_windows`). In a WSL clone of `fc82f7dd` with this epic's diff: clippy and the helper size caps pass; the full suite ran 6863 tests with 4 failed and 2 timed out, all kill-and-restart host tests (`program_resume_launch`, `hook_program_resume`, `linux_kernel_matrix`) at their 30 s deadline under the full-suite load, fx's included; the three binaries alone passed 19 of 19 once the fixture learned `--session`, and the OpenCode one had failed alone before that fix. On Windows, `a_report_of_4000_bytes_crosses_conpty_whole_and_is_accepted` failed 1 run of 4 with this change and passed once without it; its padding steps depend on the reporter's PID, which the fixture change does not touch, so it reads as a flake that predates this epic, not proven.
- 1.8 (2026-12-10): EP-003 reviewed and DONE (US-009 to US-013). Every criterion traces from a real entry point: the observation record through `apply_host_observed_agents` to `record_observed_conversation`, gated by `continues_by_observation`; the typed restore through `conversation_command`; the shared-folder banner through the `plan.shared_folder` loop of `app/conversation_restore.rs`; the shim's token through the generated `keeps_program_resume_token` that `paneflow-shim/src/exec.rs` calls; native resume through `restore_state` and `matches_resume_templates`, whose literal arm is what makes a template with no placeholder exact; the Settings row through `integration_rows`. US-013 is a manual proof, replayed by the review on Windows (see its record). No defect was found and no code changed in review. The review reran the two red checks in a WSL clone of `fc82f7dd` with this epic's diff: with `continue_argv` and `program_resume` removed from the descriptor, the catalog test and the record test fail, and both pass once they are restored. Validation in that clone: `cargo clippy --workspace --all-targets --locked -- -D warnings` passes, `program_resume_launch` and `hook_program_resume` pass 17 of 17 after `cargo build --workspace`, 113 targeted `paneflow-app` tests pass, `paneflow-agent-config` and `paneflow-shim` pass, and the helper size caps pass (`paneflow-shim` 401,904 B, `paneflow-ai-hook` 372,448 B, `paneflow-resume` 446,040 B). On the Windows host, on the shared working tree: `cargo fmt --check`, clippy, source hygiene and wall-clock pass, and 232 targeted tests (`paneflow-agent-config`, `program_resume_windows`, the resume and OpenCode tests of `paneflow-app`) pass, with `a_report_of_4000_bytes_crosses_conpty_whole_and_is_accepted` failing once ("the records never reached the expected state: []") and passing on its retry. That test came with `0ada882a`, and this epic changes neither its `sized:` report path nor the host, so it is a flake outside this epic; nextest's `ci` profile reports it FLAKY and fails the job, so EP-005 meets it, and it has no tracking issue yet.
- 1.9 (2026-12-13): EP-004 run on Fedora and handed off at IN_REVIEW (see US-014's record). Passed: turn status (working, needs-input, idle), two folders kept apart, and native resume through a Fedora build of #66586. Failed: the `--continue` bridge, because EP-006 of `tasks/prd-rex-protocol-alignment.md` removed the observation path and OpenCode has no detect rule, so US-009 and EP-003 go back to IN_REVIEW; and A3, attributed to the pane that started the service, as on Windows, with nothing to change since US-007 is CANCELLED. Partly run: the Bun update, whose command ran live while the card's button could not be clicked. Superseded: tab naming, removed by `ab0204f7`; A8 was checked on the CLI. A9 failed with Arthur's providers (OpenAI 401, Mistral without subscription); a free OpenCode Zen model carried the turns.
- 1.10 (2026-12-13): EP-003 reviewed again and DONE. US-009 had gone back to IN_REVIEW (1.9) because EP-006 of `tasks/prd-rex-protocol-alignment.md` removed the observation path; that PRD's Changelog 1.11 (7) left OpenCode without a detect rule. The review added one to `runtimes/opencode/runtime.toml` (see US-009's review note), with the help fixture `runtimes/opencode/fixtures/help-2.5.1.txt`, and reworded US-009's criteria and the third Definition of Done bullet to the host's detect path; the banners those criteria named left with Rex TD-03. New tests: five `resume_rules::tests` for the rule (every flag of the fixture with its value count, every subcommand excepted, `run`, detected argvs, refused argvs), `an_opencode_report_with_a_server_an_extra_flag_or_a_dash_session_is_not_trusted` (US-011's two negative criteria, which no test on `main` covered since `native_argv` became `[[resume.trust]]`), and `detect_program_resume_unix::an_opencode_that_sends_no_report_is_detected_through_the_shim_and_comes_back_with_continue`, which runs the real host and shim; the Grok test of that file now shares its body. Red checks: with `[resume.detect]` removed, the five rule tests and the host test fail (the host test at its 60 s deadline), and the Grok host test stays green. `runtime_catalog::tests::opencode_resumes_its_reports_natively_and_continues_the_folder_otherwise` now also asserts the detect rule. US-010 to US-013 hold in the current model: `native_argv` and the offer banners were replaced by `[[resume.trust]]` and the host's decision (Rex PRD, TD-03 and TD-12 departures), and `every_argv_the_retired_native_templates_accepted_is_trusted` proves the three TD-09 argvs, `program_resume_launch` the Unix host restart and the foreign token, `program_resume_windows` the ConPTY report, and the store's `a_reported_record_is_chosen_over_a_newer_detected_one` that a report wins over the folder rule. Their criteria still name `restore_state`, `Resuming` and `Offered(...)`; they are left as written and read as superseded by that PRD, whose US-029 adds its pointer here. Validation on Fedora after the last change: `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, source hygiene, wall-clock, nextest `--profile ci` of paneflow-agent-config, paneflow-program-resume, paneflow-shim, paneflow-host and paneflow-serve (1359 passed), 190 targeted `paneflow-app` tests (resume, opencode, catalog, conversation, launcher, runtime), helper sizes (`paneflow-shim` 405,432 B, `paneflow-ai-hook` 374,544 B, `paneflow-resume` 495,128 B). Not run: Windows, where the rule is the same data and `detect_program_resume_windows` covers the path with Grok; a live OpenCode turn, which US-014 check (3) replays.
- 1.11 (2026-12-13): EP-004 reviewed and DONE. The review replayed the checks left open on `f07dc088` (record (8)): (3) now passes through the detect rule of 1.10; (5) passes with a real click on the card's Update button; (4) was replayed because the detect rule also matches the #66586 build, and the report still wins. Check (6) is marked not applicable, because `ab0204f7` removed the summarizer it names. Check (7) is ticked because its criterion states the outcome for a call attributed to pane A, and that outcome holds: US-007 is CANCELLED and the descriptor has no `skills_dir`. A3 remains disproved, see Open Questions. Fixed, outside this epic's own diff: a pane resumed through the Paneflow shim lost its record on the next host loss. `RecordStore::hand_to_child` (`crates/paneflow-program-resume/src/store.rs`) gives a record to the direct child of its owner. `detect_foreground_program` (`crates/paneflow-host/src/host/resume.rs`) calls it when the detected program's direct parent is a Paneflow process that owns a record, and otherwise records as before. The condition reads the live parent kind, not the record's `facts`, which describe `paneflow-resume` once an attempt starts. Tests: `a_record_handed_from_a_restarted_shim_to_its_child_stays_the_one_candidate`, and both tests of `detect_program_resume_unix.rs` now go through a second host loss after a typed line. Without the host change both fail on two records. A `CHANGELOG.md` entry under Fixed records it. Not verified: Windows, where the shim also runs the agent as its child and the same code applies; only inspection covers it. Validation on Fedora after the last change: `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, source hygiene, wall-clock, nextest `--profile ci` of paneflow-program-resume, paneflow-host, paneflow-shim, paneflow-serve and paneflow-agent-config (1360 passed), helper sizes (`paneflow-shim` 405,432 B, `paneflow-ai-hook` 374,544 B, `paneflow-resume` 495,128 B).
- 1.12 (2026-12-16): Frozen. The remaining checks of EP-005 are superseded by `tasks/platform-validation/brief.md` and its `tasks.md`, which group every PRD's remaining proofs by machine. The status file is removed.
[/PRD]
