[PRD]
# PRD: goose integration through its own OSC 7501 reports and an upstream OSC 7577

> **Frozen on 2026-12-16.** Every epic but the checks of EP-006 and EP-008 is done and recorded here. Those checks moved to [`platform-validation/tasks.md`](platform-validation/tasks.md), with the other PRDs' remaining proofs; this file stays as the reference for the design and its evidence.

## Changelog

| Version | Date | Author | Change |
|---|---|---|---|
| 1.0 | 2026-12-11 | Arthur Jean | Initial PRD, from the Paneflow code at `f3f8c3ac`, the goose code at `90c4ba604` (version 1.63.0, tag `v1.63.0`), goose 1.63.0 installed on this Windows machine, the Rex documentation read in Chrome on 2026-12-11 (Program Status, Program Resume, Resume Rules), and the exploration report of 2026-12-11 (local, `C:\Users\Arthur\AppData\Local\Temp\claude\s\892135359502\scratchpad\goose-report\index.html`, published as a private artifact). Turn status first (EP-001), then the Settings row, the sessions sidebar, a local goose branch that emits OSC 7577, Paneflow's resume of it, the upstream issue and pull request, a Fedora validation epic and a final CI epic. 8 epics, 15 stories. Departures: `runtimes/README.md` still documents the retired `[resume] native_argv` (TD-04); its fix stays with US-029 of `tasks/prd-rex-protocol-alignment.md`. |
| 1.1 | 2026-12-11 | Arthur Jean | EP-001 implemented, IN_REVIEW. Departures: (1) `runtimes/goose/runtime.toml` carries `[[suggested_presets]]` from US-001, because the catalog build refuses a descriptor without it; (2) runtime id `org.aaif.goose`, display order 9 (after Gemini); (3) `agents/goose.svg` crops its view box to `100 100 400 400`, the tiles draw the glyph at `translate(14.7 2) scale(0.15)` on `#f4f4f2` (light) and `#101010` (dark); (4) `agent_launcher::tests::catalog_tables_match_the_pre_catalog_reference` already failed at `f3f8c3ac` (it predates the Vibe session reader of `26b35927`): its reference now names the `vibe` reader and the Vibe session group; (5) `worker_fx_status::an_fx_row_survives_a_retitle_and_the_end_of_its_records` fails at `f3f8c3ac` in WSL before and after this epic (the fx title no longer confirms the runtime): out of scope, left as found. US-004 ran live on Windows 11 with goose 1.63.0 (`chatgpt_codex`, session `20261211_5`) in a debug build on `~/.paneflow-dev-goose`. |
| 1.2 | 2026-12-11 | Arthur Jean | EP-001 reviewed and DONE, no finding. The epic diff (the files above, `runtimes/goose/` and the three SVGs) was certified apart from the concurrent host, sidebar and `icon_fit` changes of the same worktree. Linux: a WSL clone at `f3f8c3ac` plus the epic files only passed `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, the 7 `worker_goose_status` tests (then 5 more runs, all green), `paneflow-agent-config` and `paneflow-config` (341), the `agent_launcher` tests (36) and `check-helper-sizes.sh` (shim 404,032 B, ai-hook 372,672 B, resume 492,216 B). Windows: the same suites (340 and 36), clippy of the four touched crates, source hygiene and the wall-clock check. The glyph path of `agents/goose.svg` and both tiles was compared byte for byte with `glyph.svg` at `90c4ba604`. US-004 was replayed live on goose 1.63.0 in a fresh workspace (session `20261211_9`): Thinking, then Need you on the shell approval, then Done, with the goose icon in the sidebar; no goose row with `GOOSE_CLI_PROGRAM_STATUS=false`, with `goose run -t` or with `timeout.exe` renamed `goose.exe`; `goose --version` still ` 1.63.0`, `config.yaml` last written before the story. goose's approval menu ignores `paneflow send --submit`, so the approval key was typed with agent-desktop into the debug window. |
| 1.3 | 2026-12-11 | Arthur Jean | EP-002 implemented, IN_REVIEW. `runtimes/goose/runtime.toml` gains `skills_dir = "agents"` and `[update] self_update = ["goose", "update"]`. Departures: (1) the goose card shows no "Native integration" row: `integration_rows` draws it only for `program_resume = "native"`, so it appears with US-008; (2) `integrations::tests::only_claude_code_codex_grok_vibe_fx_and_antigravity_have_an_installer` now lists goose and is renamed `..._vibe_goose_fx_...`; (3) the Settings › Agents lists take their "installed" test from a predicate (`agents_missing_from`), so the "More agents" criterion is proven against an empty `PATH`; (4) the DoD's live Conductor switch was not toggled in the debug build on Windows: `~/.agents/skills/paneflow-conductor` already exists there, installed by the live app's Codex integration, and a debug home does not hold that record, so turning the switch off in the debug build would delete the user's live copy; the switch is proven through `install_integration_at` and `remove_integration_at`, which the Settings switch calls through `install_integration` and `remove_integration`; (5) the card drawing 1.63.0 rests on `goose --version` printing ` 1.63.0` on this machine and on `parse_version` reading it, not on a screenshot (the visual pass is Arthur's). Validation: Windows 11, `cargo fmt --check`, clippy `--all-targets -D warnings` on `paneflow-agent-config`, `paneflow-agent-integrations` and `paneflow-app`, nextest 257/257 on the two crates and 105/105 on the `agent_launcher`, `agent_updates` and Settings agents tests, source hygiene and the wall-clock check. WSL (Ubuntu, HEAD `98956218` plus the descriptor and the two crate files): fmt, clippy, nextest 267/267, `check-helper-sizes.sh` (shim 404,032 B, ai-hook 372,672 B, resume 492,312 B). |
| 1.4 | 2026-12-11 | Arthur Jean | EP-002 reviewed and DONE, no blocking finding. Reachability: the Settings switch (`change_integration`) calls `install_integration` / `remove_integration`, which run `install_integration_at` / the generic `remove_conductor_skill` (a removal keeps the shared `~/.agents/skills` copy while Codex or Vibe holds a marker); an install error lands in `integration_errors` and is drawn by `render_agent_integration_rows`; the self-update plan is reached through `agent_updates::inspect` and shown as the "Update command" row of goose's settings dialog. Observation left to Arthur: with no latest-version source (TD-09), `offered_update` is always `None`, so goose's card, like Hermes Agent's, never shows an Update button and Paneflow never runs `goose update` itself; `goose update` at `90c4ba604` always downloads the `stable` release without asking, so a button offered whenever a self-updater exists and the latest version is unknown would work, but it changes Hermes too and stays out of this epic. Validation: Windows 11, `cargo fmt --check`, clippy `--all-targets -D warnings` on `paneflow-agent-config`, `paneflow-agent-integrations` and `paneflow-app`, nextest 257/257 on the two crates and 105/105 on the `agent_launcher`, `agent_updates` and Settings agents tests, source hygiene, the wall-clock check, and `goose --version` printing ` 1.63.0`. WSL (Ubuntu, a worktree at `98956218` plus the descriptor and the two crate files): fmt, clippy, nextest 267/267 on the two crates and 57/57 on `paneflow-shim`, `check-helper-sizes.sh` (shim 404,032 B, ai-hook 372,672 B, resume 492,312 B). |
| 1.5 | 2026-12-11 | Arthur Jean | EP-003 implemented, IN_REVIEW. `runtimes/goose/runtime.toml` gains `[sessions] reader = "goose"`; `src-app/src/goose_sessions.rs` runs `goose session list --format json` through `command_sessions::run_list_command` and the sidebar groups now end with goose before fx. Departures: (1) the reader also leaves out a session whose `archived_at` is set, as goose's own clients hide archived sessions; (2) it runs the listing without `-w` and without a working folder, because goose's `-w` filter is a substring on the stored path and would drop a Windows session whose separators differ, and the exact match of TD-08 is done by `cwd_matches`; (3) its stdout cap is 32 MiB, since 1.63.0 prints about 2.5 KB per session (the `extension_data` of each); (4) the live criterion (A7) was run through the reader itself against the installed goose 1.63.0: given the debug workspace folder of US-004 written in lower case with forward slashes and a trailing slash, it listed `20261211_11`, `20261211_10` and `20261211_9` (the session of US-004, started by `goose session` in a debug Paneflow workspace) newest first with their names; the drawn sidebar was not captured (the visual pass is Arthur's); (5) the sidebar opening criterion is proven at `sessions_sidebar::resume_command`, the builder the sidebar's open action calls. Validation: Windows 11, `cargo fmt --check`, clippy `--all-targets -D warnings` on `paneflow-agent-config` and `paneflow-app`, nextest 60/60 on the goose, session reader, sidebar resume, catalog and OpenCode reader tests, source hygiene and the wall-clock check. WSL (Ubuntu, a clone at `c5e0b3c4` plus the epic files): fmt, `cargo clippy --workspace --all-targets --locked -- -D warnings`, nextest 228/228 (`paneflow-agent-config`, `paneflow-shim` and the goose and session tests of `paneflow-app`, the Unix test that runs a fake `goose session list` included), `check-helper-sizes.sh` (shim 404,032 B, ai-hook 372,672 B, resume 492,312 B). |
| 1.6 | 2026-12-11 | Arthur Jean | EP-003 reviewed and DONE, no finding. Reachability: opening the sessions sidebar runs `enabled_session_agents_from_config` (goose is a session agent once its button is visible), then `spawn_sessions_scan`, then `agent_sessions::read_sessions_for_cwd_with_omitted`, whose `RuntimeSessionReader::Goose` arm calls `goose_sessions`; `SESSION_AGENT_COUNT` comes from the generated catalog, so the per-agent arrays grow with goose; the open action calls `resume_command`. Checked against goose at `90c4ba604`: `--format json` prints `serde_json::to_string(&sessions)` (an empty listing is `[]`, never "No sessions found"), `session_type` is snake case, `archived_at` is a field of `Session`, and the reader's order (`last_message_at`, else `updated_at`) is goose's own `session_activity_at`; goose 1.63.0 prints whole-second UTC stamps, so the string order is the time order. Departures (1) to (5) of 1.5 stand. A7 replayed live: a temporary ignored Windows test, removed before the final run, called `read_sessions_for_cwd_with_omitted` against the installed goose 1.63.0 for the US-004 folder written in lower case with forward slashes and a trailing slash, and listed `20261211_11`, `20261211_10` and `20261211_9` with their names, nothing omitted. Validation after the last change: Windows 11, `cargo fmt --check`, clippy `--all-targets -D warnings` on `paneflow-agent-config` and `paneflow-app`, nextest 599/599 (`paneflow-agent-config` and the goose, session, launcher and resume tests of `paneflow-app`) then 48/48 on the reader, sidebar and session tests, source hygiene and the wall-clock check. WSL (Ubuntu, a clone at `c5e0b3c4` plus the epic files only, `goose_sessions.rs` byte-identical to the Windows copy): fmt, `cargo clippy --workspace --all-targets --locked -- -D warnings`, nextest 666/666 (`paneflow-agent-config`, `paneflow-shim` and the goose, session, launcher and resume tests of `paneflow-app`, the 7 `goose_sessions` tests included), `check-helper-sizes.sh` (shim 404,032 B, ai-hook 372,672 B, resume 492,312 B). |
| 1.7 | 2026-12-11 | Arthur Jean | EP-004 implemented, IN_REVIEW. `C:\dev\goose`, branch `local/osc7577` from `90c4ba604`, changes left uncommitted on that branch and never pushed: a new `crates/goose-cli/src/session/program_resume.rs`, `pub mod program_resume` and three calls in `session/mod.rs` (`enable` and a report in `interactive()`, a report after `/new` in `handle_new`, `report_clear` in the `result.is_ok()` branch), and `take_token_from_env()` as the first statement of `main`. Departures: (1) goose's default features do not build on Windows or in WSL without libclang and cmake (`llama-cpp-sys-2`, feature `local-inference`); both came from the PyPI wheels `libclang` 18.1.1 and `cmake` 4.5.1 in scratch folders (Windows: a venv with `LIBCLANG_PATH`; WSL: the Linux wheels extracted under `~/.goose-tools`, plus `BINDGEN_EXTRA_CLANG_ARGS` pointing at gcc's builtin headers), nothing installed system-wide; (2) on Windows, `cargo clippy --workspace --all-targets -- -D warnings` stops on `goose-mcp/src/subprocess.rs:1` (unused `OnceLock`) and `cargo test -p goose-cli` fails 3 tests (`test_validate_entry_path_rejects_absolute`, `test_home_directory_conversion`, `test_build_switched_model_config_rebuilds_target_model_settings`); a clean worktree at `90c4ba604` reproduces all four on Windows, so the Linux run in WSL is the gate of record (Quality Gates); Windows clippy without `-D` reports nothing in the changed files; (3) the redirection criterion: with stdout redirected to a file, goose 1.63's interactive session starts (its banner lands in the file) then its line editor fails with `os error 1`, as at `90c4ba604`; the file holds no OSC 7577 and no OSC 7501 byte; (4) the ending criterion was proven with `/exit`; Ctrl+D takes the same `result.is_ok()` branch; (5) the 2048-byte rule is proven by the unit test on `session_sequence` (a 1,401-byte folder reports in 2,047 bytes, a 1,501-byte one sends `clear`), not live, since such a folder exceeds Windows' default path limit; (6) `GOOSE_CLI_PROGRAM_RESUME` is read through `Config::get_param`, so the environment variable and a `config.yaml` key both work, default true. Live proof: a debug Paneflow on `~/.paneflow-dev-goose` (host logs at debug), the built `goose.exe` run by its absolute path in a pane of `C:\Users\Arthur\goose-ep004\a`, records read with `paneflow resume records --json` (the record listing of `paneflow host status`'s host): session `20261211_14` gave an accepted record `goose session --resume --session-id 20261211_14` with that folder as `cwd` (untrusted `no_rule` until EP-005); `/new` replaced it with `20261211_15`; the shell tool ran `cmd /c "if defined OSC7577_TOKEN ..."` and printed `token-absent` while the pane's shell held a 43-character token; `/exit` sent a `clear` the host accepted and the record left; with `GOOSE_CLI_PROGRAM_RESUME=false` the host logged no OSC 7577 at all while the OSC 7501 row still showed goose. A trap for EP-005 and US-010: a goose worktree built with the user-wide `CARGO_TARGET_DIR` overwrote the branch's `goose-cli` artifacts under the same hashes, and `cargo build` then called them fresh and kept a `goose.exe` without OSC 7577; touching the changed files forced the rebuild, checked by the strings `OSC7577_TOKEN` and `GOOSE_CLI_PROGRAM_RESUME` in the binary. Validation after the last change: WSL (Ubuntu, a clone at `90c4ba604` plus the branch diff): `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --locked -p goose-cli` 327 passed, 1 ignored (the 4 `program_resume` tests included). Windows: `cargo fmt --check`, the 4 `program_resume` tests, the live run above; installed `goose --version` still ` 1.63.0`, `goose.exe` last written 2026-12-10, `config.yaml` last written 13:45, before the epic. New goose sessions `20261211_12` to `20261211_17` were created by the live run. |
| 1.8 | 2026-12-11 | Arthur Jean | EP-004 reviewed and DONE, no blocking finding. Reachability: `main` calls `take_token_from_env` before the `goose-cli-main` thread starts; `interactive()` calls `enable` and `report_resume_command` after `program_status::enable`, `report_clear` in its `result.is_ok()` branch (`/exit`, `/quit`, Ctrl+D and Ctrl+C at the prompt all return `InputResult::Exit`, then `Ok`); `handle_new` reports after `self.session_id` changes, the only assignment of that field; no CLI path changes a live session's `working_dir`. Departures (1) to (6) of 1.7 stand; the work is still uncommitted on `local/osc7577`, which has no upstream. Live replay, independent of 1.7: copies of the debug `paneflow.exe`, `paneflow-host.exe` and of the branch's `goose.exe` (built 18:51:29, after the last source change at 18:51:03, holding the strings `OSC7577_TOKEN` and `GOOSE_CLI_PROGRAM_RESUME`) on `~/.paneflow-dev-goose`, host resume logs at debug, records read with `paneflow resume records --json`, in a pwsh pane whose shell held a 43-character token: session `20261211_18` gave the record `goose session --resume --session-id 20261211_18` with the pane's folder as `cwd`; goose's shell tool printed `token-absent`; `/new` replaced it with `20261211_19`; Ctrl+D sent a `clear` the host accepted and the record left; `GOOSE_CLI_PROGRAM_RESUME=false` (session `20261211_20`) and a shell without `OSC7577_TOKEN` (session `20261211_21`) added no OSC 7577 line to the host log while `paneflow ps` still listed goose; `cmd /c "goose.exe session > redirect.bin"` with the token (session `20261211_22`) wrote its 268-byte banner and no `ESC ] 7577` or `ESC ] 7501` byte, then the line editor failed with `os error 6`. The instance was stopped by PID and through `serve stop` and `host stop`. Validation after the last change: WSL (Ubuntu, the clone at `90c4ba604` whose three files are byte-identical to the Windows branch), toolchain 1.99.0: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --locked -p goose-cli` with `RUST_MIN_STACK=8388608` and `GOOSE_DISABLE_KEYRING=1`, 327 passed, 1 ignored, the 4 `program_resume` tests included. Windows: `cargo fmt --check` in `C:\dev\goose`. Installed goose still ` 1.63.0`, `goose.exe` last written 2026-12-10, `config.yaml` last written 13:45. New goose sessions `20261211_18` to `20261211_22` were created by the replay. |
| 1.9 | 2026-12-11 | Arthur Jean | EP-005 implemented, IN_REVIEW. `runtimes/goose/runtime.toml` gains `program_resume = "native"`, the `[[resume.trust]]` rule of TD-04 and a summary that names the resume; the Settings card of goose now draws its "Native integration" row (departure (1) of 1.3 resolved, `the_goose_card_names_its_native_integration_and_offers_the_conductor_skill_switch`). US-008 is proven by `runtime_catalog::tests::goose_is_confirmed_by_its_own_status_reports_on_every_platform` (trust spec, `keeps_program_resume_token("goose")`) and four `resume_rules::tests::a_goose_*` tests on the Unix and Windows built-in rule sets; US-009 by three `program_resume_launch::*goose*` host tests, for which `paneflow-session-fixture` gains a `session` mode that dumps its argv as `--resume` and `--session` do. Departures: (1) **run by its absolute path, the branch goose is never trusted**: both records of a first pass were `program_differs`, because goose reports the bare name `goose` and the owner check resolves it through the reporting process's `PATH`, where the installed 1.63.0 comes first; that is the check working as designed, so US-010 ran `goose session` by name with the branch's folder first in `terminal.env.PATH` of the throwaway home, which models a user who installed a goose that carries the change; consequence for Arthur and the upstream issue: a goose started by a path that is not the `PATH` resolution of `goose` (a second install, a development build) is never resumed, unless goose reports its own path as argv[0]; (2) **the restored exchange is not drawn**: goose renders a resumed session's messages only with `--history` (`cli.rs:970-976`), which the report of TD-04 does not carry, so the panes showed the resume banner of goose and its context gauge at 8k tokens; each resumed goose then answered its own earlier word (`alpha-marker` in folder a, `bravo-marker` in folder b), which proves the exchange came back; drawing it would need goose to report `--history` and the trust rule to keep that flag, a decision left to Arthur; (3) the pass used `~/.paneflow-dev-goose-ep005`, a fresh home, because `~/.paneflow-dev-goose` holds the EP-004 sessions whose records the new rule would now trust and resume; (4) records were read with `paneflow resume records --json`, as in EP-004; (5) the debug `paneflow.exe` and `paneflow-host.exe` were copies of the shared worktree's debug build (both hold the goose trust spec), which also carries another session's uncommitted `crates/paneflow-host/src/host.rs` change. Live proof on Windows 11, branch goose built 18:51:29 from `local/osc7577`: sessions `20261211_25` (folder a) and `20261211_26` (folder b) gave trusted records with `program_path` the branch `goose.EXE`; after the host and window were stopped by PID and the app relaunched, `paneflow-resume.exe` started `goose.EXE session --resume --session-id 20261211_25` and `... 20261211_26` in their own panes and folders, with no Paneflow banner (window capture) and no goose folder question, and the records moved to the new pids; a second loss brought both back again; the resumed goose's shell tool printed `absent`; after `/exit` in b (goose printed "session closed"), a third loss resumed only a and brought b back as a pwsh in its folder. New goose sessions `20261211_23` to `20261211_26` were created. Validation after the last code change: Windows 11, `cargo fmt --check`, clippy `--all-targets -D warnings` on `paneflow-agent-config`, `paneflow-host` and `paneflow-app`, nextest 141/141 on `paneflow-agent-config`, 38/38 on the host's `resume_rules` tests and 109/109 on the app's launcher, Settings agents, resume, goose and integration tests. WSL (Ubuntu, a clone at `2d99fb77` plus the six epic files): `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, nextest 340/340 (`paneflow-agent-config`, `paneflow-shim`, the host's `resume_rules` tests and all 20 `program_resume_launch` tests, and the app's launcher, Settings agents, goose and program resume tests), `check-helper-sizes.sh` (shim 404,080 B, ai-hook 372,672 B, resume 492,576 B), source hygiene and the wall-clock check. Installed goose still ` 1.63.0`, `goose.exe` last written 2026-12-10, `config.yaml` last written 13:45. |
| 1.10 | 2026-12-11 | Arthur Jean | EP-005 reviewed and DONE, no blocking finding. Reachability: `runtimes/goose/runtime.toml` generates the `goose` entry of `RUNTIME_TRUST_RULES`, which the host loads through `resume_rules::builtin_rules` into the `RuleSet` every report is judged by (`ResumeRules::from_config`); `program_resume = "native"` is read by `integration_rows`, which the Settings card draws as its "Native integration" row; goose has no shim, so `keeps_program_resume_token("goose")` changes nothing at runtime today. Mutation proof: with the descriptor of `2d99fb77` (no `program_resume`, no trust rule) in a WSL clone, the four positive goose tests fail (`a_goose_report_of_its_exact_session_is_trusted_and_restarts_that_argv`, `a_goose_named_by_its_path_matches_the_rule_and_restarts_that_path`, `a_goose_report_with_an_extra_flag_is_refused_as_flags_differ`, `a_killed_host_restarts_the_exact_session_a_fake_goose_reported_in_its_folder_without_a_banner`); the clear and deleted-folder host tests pass either way, as their criteria expect. US-010 corroborated from the files of `~/.paneflow-dev-goose-ep005`: `host/host.log` logs "resuming goose under rule goose" for both panes after the first and second loss and for pane a only after the third; pane a's manifest still holds `goose session --resume --session-id 20261211_25` with folder a as `cwd` and the branch `goose.exe` as executable, pane b's holds no record. Departures (1) to (5) of 1.9 stand; (1) and (2) are decisions left to Arthur for the upstream issue (EP-006): a goose started by a path other than the `PATH` resolution of `goose` is resumed only if goose reports its own path as argv[0], and a resumed pane draws the earlier exchange only if goose reports `--history` and the trust rule keeps that flag (`cli.rs:970-976`, `requires = "resume"`). Validation after the last change (no code change in this review): WSL (Ubuntu, a clone at `2d99fb77` plus the six epic files): `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, nextest 340/340 (`paneflow-agent-config`, `paneflow-shim`, the host's `resume_rules` and all `program_resume_launch` tests, the app's Settings agents, goose, launcher and program resume tests), then the 24 goose tests by name, `check-helper-sizes.sh` (shim 404,080 B, ai-hook 372,672 B, resume 492,576 B), source hygiene and the wall-clock check. Windows 11: `cargo fmt --check`, clippy `--all-targets --locked -D warnings` on `paneflow-agent-config`, `paneflow-host` and `paneflow-app`, nextest 263/263 (`paneflow-agent-config`, the host's `resume_rules` tests, the app's goose, Settings agents, launcher and program resume tests). |
| 1.11 | 2026-12-11 | Arthur Jean | EP-006 run: US-011 implemented, IN_REVIEW; US-012 and US-013 `BLOCKED`. The French draft is `tasks/goose-upstream/issue.md` (local evidence, not tracked: `/tasks/*` is ignored), on goose's "Feature request" template: the problem and who it affects first, then the outcome, a solution direction in prose (the report with the session's folder, the token removal at start-up, `clear` only when the user ends goose, never on a signal, the 2048-byte rule), the Rex Program Resume and Resume Rules links, PR #12928 (v1.56.0) as the OSC 7501 sibling, and the evidence of US-007 and US-010 as its verification plan. It holds no fenced block and none of the branch's Rust identifiers (checked against every `fn`, `const`, `static` and `mod` name of `program_resume.rs` and of the branch diff), nor the config key's name. Departure: the draft adds three open points for the discussion that the criteria did not name: the config switch (Open Question 2), and the two decisions 1.9 and 1.10 left to Arthur (argv[0] as the bare name `goose` versus goose's own path, and `--history` on resume). A read-only `gh search issues --repo aaif-goose/goose` for `7577`, `program resume` and `terminal resume session restart` found no existing issue. Nothing was posted or pushed. US-012 is `BLOCKED`: the issue is not posted, so it has no board state; it resumes when the issue reaches Ready and Arthur asks for the pull request. US-013 is `BLOCKED`: no pull request exists. |
| 1.12 | 2026-12-11 | Arthur Jean | US-011 draft rewritten on Arthur's request in the format of his Mistral Vibe issues (`mistralai/mistral-vibe` #1838, #1775, #1461): a first-person context line, the problem, a "Cause" paragraph with goose's own `file:line` at `90c4ba604` (`cli.rs:948` resume without id, `session/builder.rs:524` folder question, `session/program_status.rs:35-41,98`, `cli.rs:973` `--history`), **Attendu** / **Actuel**, a numbered direction with bold leads, the open points, then the environment and the evidence of US-007 and US-010 as a fenced log block. Departure: the US-011 criterion "no fenced code block" no longer holds for that log block (Arthur's request wins); the block holds evidence, not solution code, and the draft still names no Rust identifier of the branch. Arthur then found it too long: the final draft keeps his section order in under half the length, with the problem and one `file:line`, the outcome, a three-point direction (report, token removal, `clear` on a user exit only), the two open points (a dedicated switch, `--history`) and the evidence in one paragraph; the log block is gone, so the criterion holds again. |
| 1.13 | 2026-12-11 | Arthur Jean | Issue posted at Arthur's request: [aaif-goose/goose#14211](https://github.com/aaif-goose/goose/issues/14211), the English translation of the approved French draft of `tasks/goose-upstream/issue.md` (same sections and content; links added for `cli.rs:948` at `90c4ba604` and for Program Resume). Departures from TD-06: Arthur approved the French draft and asked for the English version to be posted directly, rather than writing it himself; the title follows goose's plain-sentence issue titles (`CLI: report the session's resume command (OSC 7577) so a terminal can restore goose after a restart`) instead of the drafted `feat:` prefix. Right after posting, the issue is open with no label, no issue type and no project item: it is not on the Goose Issues board yet, so US-012 stays `BLOCKED` on that state. |
| 1.14 | 2026-12-13 | Arthur Jean | EP-007 implemented, IN_REVIEW: US-014 passed every check on Fedora 45 (kernel 7.3.8, zsh, GNOME Wayland) with the installed goose 1.63.0 (`chatgpt_codex`) and a debug Paneflow on `~/.paneflow-dev-goose-fedora`, driven through its own `paneflow` CLI with the pane markers of the calling shell unset and `ipc.scripting` on in that home. Departures: (1) **the branch was rebuilt on Fedora**: `local/osc7577` exists only on the Windows machine (uncommitted, never pushed), so `~/dev/goose-osc7577` is a new local branch `local/osc7577` from `90c4ba60480c` written again from US-007 and the reachability notes of 1.7 and 1.8 (`session/program_resume.rs`, `pub mod program_resume`, `enable` and a report in `interactive()`, a report after `/new` in `handle_new`, `report_clear` in the `result.is_ok()` branch, `take_token_from_env()` first in `main`), uncommitted, no upstream; it is not byte-identical to the Windows copy; its 3 unit tests pass, the mac of the Rex specification example (`c3060336...7c93`) included; built with the system `libclang` (`LIBCLANG_PATH=/usr/lib64`) and `cmake`; (2) **the drawn UI was not captured**: another agent's neo-compute session held the desktop for the whole run, so no click reached the debug window; status was read through `paneflow ps` (the same agent state the sidebar row draws) and the sidebar's goose glyph and Done group through its accessibility tree; the sessions sidebar and the Settings card are proven through the functions they call (A3, A4 below); the visual pass is Arthur's; (3) the Conductor switch is proven through `paneflow integrations install goose`, which calls the same `install_integration(slug, binaries, false)` as the Settings switch (`settings/tabs/agents/mod.rs:615`, `integrations.rs:905`); `~/.agents/skills/paneflow-conductor` did not exist before, and was removed afterwards with `paneflow integrations remove goose` from the same throwaway home, so the machine is as found. Evidence: A1 pane of `~/goose-us014/a`, session `20261213_2`, a no-tool prompt sampled every 500 ms: `thinking` then `finished`; A2 session `20261213_3` with `GOOSE_MODE=approve`, `ls -la` through the shell tool: `thinking` then `waiting_for_input` on goose's approval menu, then after Enter (`paneflow send --force`) `thinking` then `finished`; A3 the branch goose first on `PATH` (`terminal.env.PATH` of the home and the pane's shell), session `20261213_4`: the record `goose session --resume --session-id 20261213_4` with `cwd` `~/goose-us014/a` and executable `~/dev/goose-osc7577/target/debug/goose`; the dev host killed by its PID (`kill -9`), the desktop stopped by its PID and relaunched: `host.log` logs `resuming goose under rule goose` and attempt `Started`, the pane draws goose's `resuming` banner for `20261213_4`, and `/proc` shows `goose session --resume --session-id 20261213_4` from the branch binary in `~/goose-us014/a`; A4 a temporary ignored test, removed before the end, called `agent_sessions::read_sessions_for_cwd_with_omitted` for goose on `~/goose-us014/a/` (trailing slash) against the installed goose: `20261213_4`, `20261213_3`, `20261213_2` newest first with their names, nothing omitted; A5 a temporary ignored test called `TerminalAgent::Goose.refresh_version()` then `cached_version()`, the value the card reads (`settings/tabs/agents/mod.rs:330`): `1.63.0` from `~/.local/bin/goose`; A6 `~/.agents/skills/paneflow-conductor/SKILL.md` written (17,475 B, `paneflow-version: "0.20.0"`) with its markers `goose.json` and `goose.paneflow-conductor.json` in the home. Observation left to Arthur: while the goose of A3 was live, `paneflow resume records --json` listed its record as untrusted `shell_unsupported` although the session manifest holds the zsh integration `ZDOTDIR` and the restore then resumed it under rule `goose`; the listing's judgement of a live zsh pane may be wrong, outside this epic. The instance was stopped by PID and through `serve stop` and `host stop --force`. No Paneflow source changed. |
| 1.15 | 2026-12-13 | Arthur Jean | EP-007 reviewed and DONE, no blocking finding. The epic changes no Paneflow source: its diff is this PRD and its status file (the uncommitted `crates/paneflow-host/src/host/resume.rs` change and `crates/paneflow-host/tests/detect_program_resume_unix.rs` of the same worktree belong to `tasks/prd-grok-integration.md` and were left out). Evidence re-read independently on the Fedora machine: `~/.paneflow-dev-goose-fedora/host/host.log` logs `resuming goose under rule goose` then attempt `Started` for session `3af8ba40` at 19:00:45Z, right after the restart; that session's manifest keeps `cwd` `~/goose-us014/a` and the zsh integration `ZDOTDIR`; the home's `terminal.env.PATH` starts with `~/goose-us014/bin`, whose `goose` links to `~/dev/goose-osc7577/target/debug/goose`; that branch is `local/osc7577` at `90c4ba60480c` with only `main.rs`, `session/mod.rs` and the new `session/program_resume.rs` changed (token taken and removed first in `main`, `enable` gated on text output, a token, a terminal stdout and `GOOSE_CLI_PROGRAM_RESUME`, a report in `interactive()` and after `/new`, `clear` in the `result.is_ok()` branch only, the 2048-byte rule), and the binary (19:58:29) is newer than every changed source (19:55:27) and holds `OSC7577_TOKEN`; `goose session list --format json` lists `20261213_4` (CLI Session), `20261213_3` (Directory listing) and `20261213_2` (Geese poem) in `~/goose-us014/a`, the installed goose prints ` 1.63.0` and `~/.local/bin/goose` is dated 2026-12-10; `~/.agents/skills/paneflow-conductor` is absent and the home's `integrations` folder empty, as 1.14 says. Reachability: the Settings switch calls `paneflow_agent_integrations::install_integration(&slug, &binaries, false)` (`settings/tabs/agents/mod.rs:615`), the same call `paneflow integrations install goose` makes (`integrations.rs:905`, `args.len() == 3` false); the card reads `agent.cached_version()` (`settings/tabs/agents/mod.rs:330`); the sidebar path to `read_sessions_for_cwd_with_omitted` stands as certified in 1.6. A1 and A2 rest on the `paneflow ps` samples of 1.14, which left no file to re-read; goose's session titles corroborate both turns. Departures (1) to (3) of 1.14 stand; the drawn sidebar and card remain Arthur's visual pass. Outside this epic, the observation of 1.14 is confirmed as a defect: `SessionHost::resume_records` (`crates/paneflow-host/src/host/resume.rs:701-717`) judges every record of `paneflow resume records` without a session through `self.list(None)`, which empties `launch.env` (`without_launch_environment`, `host.rs:955`), so `resume_launch::zsh_integration` never sees `ZDOTDIR` and a live zsh pane is listed `shell_unsupported` while the restore, which reads the full manifest, resumes it; the listing for one session goes through `inspect` and keeps the environment; the fix (judge from the summaries before the environment is stripped) is left to Arthur, since that file carries another session's uncommitted work. Validation after the last change (no code change in this review): a detached worktree at `56283e9f` (HEAD, the epic's committed code without the unrelated uncommitted changes): `cargo fmt --check`, `bash scripts/check-source-hygiene.sh`, and `cargo nextest run --workspace --locked --profile ci -E 'test(/goose/)'`, 36/36 passed. |
| 1.16 | 2026-12-16 | Arthur Jean | Frozen. The remaining checks of EP-006 and EP-008 are superseded by `tasks/platform-validation/brief.md` and its `tasks.md`, which group every PRD's remaining proofs by machine. The status file is removed. |

## Problem Statement

Paneflow users who run goose (the open source coding agent of the Agentic AI Foundation, `aaif-goose/goose`) in a pane get nothing from Paneflow: no agent row, no turn status, no Settings row, no sessions in the sidebar and no resume after a host loss. The catalog has no `runtimes/goose/` descriptor, and `crates/paneflow-agent-config/src/runtime_catalog.rs:352` asserts 15 runtimes.

goose already speaks half of Paneflow's protocols. Its interactive CLI writes OSC 7501 reports with `app=goose` by default since `v1.56.0`: `working` when a turn starts, `done`, `error` or `idle` when it ends, `blocked:kind=permission` while a tool waits for approval, `blocked:kind=question` while goose asks the user, and `idle` at every prompt (F1, F2). Paneflow takes a turn state only from OSC 7501 (F9), so the status costs Paneflow a descriptor and nothing in goose.

goose does not emit OSC 7577 (F3). Without it, Paneflow cannot bring a goose pane back to its own session after a host loss: `goose session --resume` without an id reopens the most recent session of the whole machine (F4), which is the wrong one as soon as two panes run goose.

**Why now:** the Rex protocol alignment (`tasks/prd-rex-protocol-alignment.md`, EP-001 to EP-006 DONE) made OSC 7501 the only source of turn state and put every resume behind one rule engine, and the Mistral Vibe integration (`tasks/prd-vibe-integration.md`) proved the pattern for an agent that reports natively. goose is the next agent on the announced list, and the only one that already reports its status without any Paneflow code on its side.

## Overview

The integration follows Rex's model: the program declares its state and its resume command, the terminal presents them, and a trust rule bounds what Paneflow runs without asking (F8).

1. **Turn status (EP-001, P0).** A `runtimes/goose/runtime.toml` descriptor on Linux, macOS and Windows, with `detection.status_app = "goose"` because `goose` is also the name of another command-line program (TD-02), and `status_since = "1.56.0"` (TD-03). Icons and the visibility key ship in the same epic, so a release cut after it never draws goose without its icon. A worker test proves each state on Unix, and real goose 1.63.0 proves it on this Windows machine.
2. **Settings › Agents (EP-002).** The Conductor skill switch through `skills_dir = "agents"` (goose reads `~/.agents/skills/`, F11), the update through `goose update` (F12), and a launch preset.
3. **Sessions sidebar (EP-003).** A reader that runs `goose session list --format json`, as the OpenCode reader does (TD-08).
4. **goose reports its resume command (EP-004).** A local branch of `C:\dev\goose` adds a `program_resume` module beside `program_status`: it removes `OSC7577_TOKEN` from goose's own environment at the top of `main`, reports `goose session --resume --session-id <id>` with the session's folder as `cwd`, reports again after `/new`, and sends `clear` when the user ends the session (TD-07). Nothing is pushed.
5. **Paneflow resumes goose (EP-005).** The descriptor declares `program_resume = "native"` and a trust rule; a host test proves the restore on Unix with a fake goose, and the locally built goose proves it on Windows.
6. **Upstream (EP-006).** goose requires an issue that reaches **Ready** on its board before any pull request (F13). The epic drafts that issue in French for Arthur, who writes and posts it himself, then opens the pull request only once the issue is Ready and Arthur asks for it (TD-06).
7. **Validation and CI (EP-007, EP-008).** Real goose on Arthur's Fedora machine, then every CI workflow green. macOS is covered by the CI leg that runs the Unix tests on `macos-15`: nothing in this PRD has macOS-specific code.

The status (EP-001 to EP-003) does not depend on goose accepting anything. The resume (EP-005) works with any goose that emits OSC 7577, so it lands before the upstream change is released and stays latent until then.

## Research Findings

| ID | Finding | Source |
|---|---|---|
| F1 | goose-cli writes `ESC ] 7501 ; state=<s>[:kind=<k>]:app=goose[:msg=<base64>] ESC \` to stdout, only when the output format is text, stdout is a terminal, and the config key `GOOSE_CLI_PROGRAM_STATUS` is true, its default. The module has no `cfg`. | `C:\dev\goose\crates\goose-cli\src\session\program_status.rs:35-41,68-98` |
| F2 | Emission points: `idle` at each prompt unless the last report was `done` or `error` (`mod.rs:676`); `working` when a turn starts (`:1384`); `blocked:kind=permission` with the tool name, then `working` (`:1416-1423`); `done`, `error` or `idle` (cancelled) at the end of a turn (`:1690-1701`); `blocked:kind=question` around an elicitation (`:2403-2415`); `clear` on a normal exit and `error` on a failed one (`:614-622`). Only `interactive()` enables it (`:606`), so `goose run` sends nothing. First release: `v1.56.0` (`git tag --contains 5eca48621`, PR #12928). | `C:\dev\goose\crates\goose-cli\src\session\mod.rs` |
| F3 | No occurrence of `7577` or `OSC7577_TOKEN` in `crates/` or `ui/`. | grep at `90c4ba604` |
| F4 | `goose session --resume` (`-r`) with `--session-id <id>` (alias `--id`) or `-n/--name` resumes that session; `--resume` alone resumes the most recent one; `--session-id` without `--resume` is refused; `--fork` copies a session. | `C:\dev\goose\crates\goose-cli\src\cli.rs:93-104,461-463,940-980` |
| F5 | A new session id is generated by goose as `YYYYMMDD_N` (UTC date, then a counter), before the first turn. `create_session_with_id` (`:480`) accepts any id, but only tests call it, so production code generates only that shape at `90c4ba604`. | `C:\dev\goose\crates\goose\src\session\session_manager.rs:1865-1873` |
| F6 | On resume, goose compares the current folder with the session's stored `working_dir`; when they differ, the interactive CLI asks a yes/no question before switching. From the stored folder, no question is asked. | `C:\dev\goose\crates\goose-cli\src\session\builder.rs:515-561` |
| F7 | `goose session list --format json` prints a JSON array of sessions with `id`, `name`, `working_dir`, `session_type` (snake case: `user`, `scheduled`, ...), `created_at`, `updated_at`, `last_message_at`, `message_count`. It lists `user` and `scheduled` sessions only. `-w/--working_dir` filters by case-insensitive substring. | `C:\dev\goose\crates\goose-cli\src\commands\session.rs:194-240`, `session_manager.rs:60-108,2599-2602`, `cli.rs` `List` |
| F8 | Rex: OSC 7501 records are replaced whole by each report and dropped on process exit or a new prompt; OSC 7577 reports carry `pid`, `time`, base64 `argv`, optional `cwd` and a `mac` that is the SHA-256 of the body, `:` and the pane token; a reporting program removes the token from its children; it sends `clear` when the user ends it and never on SIGHUP or SIGTERM; it reports again when its resume command changes. | [Program Status](https://www.superlogical.com/rex/docs/build/program-status), [Program Resume](https://www.superlogical.com/rex/docs/build/program-resume), [Resume Rules](https://www.superlogical.com/rex/docs/customize/resume-rules) |
| F9 | The worker maps a declared `error` to `Errored` whether or not the process runs, `working` to `Busy` and `blocked` to `Attention` while it runs, and every other state (`idle`, `done`, `clear`) to `Idle`. A `Finished` notice is raised only when a new `done` report arrives, an `Errored` notice when a new `error` arrives, so `idle` after a cancelled turn raises none. A hook never moves the state, and a declaration counts only while a runtime is identified. | `crates/paneflow-serve/src/state.rs:379-396,416-428,1669` |
| F10 | A runtime whose alias is in `CONTESTED_ALIASES` must declare `detection.status_app`; such a runtime is confirmed only by an OSC 7501 report carrying that `app`, and gets no launch shim. The list holds `fx` only. | `crates/paneflow-agent-config/build_support.rs:94,508-514`; `crates/paneflow-host/src/viewport_scan.rs:149-159`; `runtimes/README.md:5-7` |
| F11 | goose loads skills from `~/.agents/skills/`, `~/.agents/plugins/*/skills/` and the project's `.agents/skills/`. | `C:\dev\goose\crates\goose\src\agents\state_machine\ops_skills.rs:10-14` |
| F12 | `goose update` downloads the release archive for the running OS, Windows included (`goose-x86_64-pc-windows-msvc.zip`). goose is not published on npm or PyPI, and has no command that prints its latest version as JSON. | `C:\dev\goose\crates\goose-cli\src\commands\update.rs:55-71,308,355-358` |
| F13 | goose's contribution process: open an issue, written by the human, describing the problem and at most a solution direction, never detailed code; no implementation or pull request before the issue reaches **Ready** on the Goose Issues board; a pull request that does not link a Ready issue is closed; every Codex review comment gets a fix or a one-line answer. | `C:\dev\goose\CONTRIBUTING.md` "How to Contribute", "From Issue to Pull Request", "AI Code Reviews"; `.github/pull_request_template.md` |
| F14 | goose-cli spawns children from many sites with no common builder (developer shell tool, MCP stdio extensions, hooks run through `sh -c`, `GOOSE_STATUS_HOOK`, the editor, CLI providers); all inherit goose's environment. The workspace is edition 2021, so `std::env::remove_var` is safe to call, and the top of `fn main` runs before any thread. `sha2` and `base64` are already dependencies of goose-cli. `/new` is the only path that changes `self.session_id` inside one process. Interactive mode installs no SIGHUP or SIGTERM handler. | `C:\dev\goose\crates\goose-cli\src\main.rs:37-49`; `session/mod.rs:1148-1188`; `Cargo.toml:8,31,80`; `crates/goose-cli/Cargo.toml:58,73`; `crates/goose/src/hooks/mod.rs:1088-1101` |
| F15 | goose's gates: toolchain 1.99.0; `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --locked` (with `RUST_MIN_STACK=8388608` and `GOOSE_DISABLE_KEYRING=1`), and a Windows `cargo build --target x86_64-pc-windows-msvc` in CI. | `C:\dev\goose\rust-toolchain.toml:2`; `Justfile:8-15`; `.github/workflows/ci.yml:83,101-108,289,344` |
| F16 | goose 1.63.0 is installed at `C:\Users\Arthur\.local\bin\goose.exe`; `goose --version` prints ` 1.63.0`, which `parse_version` reads as `1.63.0`. Its config and sessions live under `%APPDATA%\Block\goose\`. | `goose --version` on 2026-12-11; `src-app/src/agent_launcher.rs:361-380` |
| F17 | A rule without `flags` trusts a report whose argv is exactly the rule's command and refuses any extra argument (`flags_differ`). The `id` matcher accepts 1 to 128 letters, digits and underscores. | `crates/paneflow-program-resume/src/rules/evaluate.rs:213-218`; `rules/load.rs:250-252`; Resume Rules (F8) |
| F18 | OSC 7577 reports cross ConPTY whole on Windows, and Claude Code's native OSC 7501 is shown on Windows with a single `status_since`. | `crates/paneflow-host/tests/program_resume_windows.rs:153,208`; `runtimes/claude-code/runtime.toml` |
| F19 | Paneflow accepts an OSC 7577 sequence of up to 4096 bytes; Rex requires a terminal to accept at least 2048, and Paneflow's own test pins that minimum. | `crates/paneflow-program-resume/src/parse.rs:7`; `crates/paneflow-program-resume/src/verify.rs:455-458`; Program Resume (F8) |

## Technical Decisions

**TD-01. Status comes from goose's own OSC 7501, and nothing else.** goose already reports every state Paneflow shows (F1, F2), and Paneflow reads only OSC 7501 (F9). No hook, no `GOOSE_STATUS_HOOK` (it reports only `thinking` and `waiting`, with no turn end and no permission state), no title or screen reading. Considered and rejected: a goose plugin hook, which would add Paneflow code for a state goose already reports.

**TD-02. `goose` is a contested alias.** `goose` is also the command of pressly's database migration tool, a widely installed Go CLI (assumption A2: not measured on a machine). Adding `goose` to `CONTESTED_ALIASES` forces `status_app = "goose"`, so a process named `goose` becomes the agent only after a report with `app=goose`, which goose sends at its first prompt (F2). Consequences accepted: goose gets no launch shim (F10), so nothing changes in `packaging/wix/main.wxs` or `scripts/stage-windows-helpers.ps1`; and a goose run with `GOOSE_CLI_PROGRAM_STATUS=false` gets no agent row at all, as an fx without reports does today.

**TD-03. `status_since = "1.56.0"`, one version for all three platforms.** The module has no `cfg` (F1), goose enables VT processing on Windows (`main.rs:38-39`), and OSC sequences cross ConPTY to libghostty (F18). US-004 proves it live on Windows before the epic is certified.

**TD-04. Resume command, trust rule and session pattern.** goose chooses the exact argv it reports, so the report is always `goose session --resume --session-id <id>` with `cwd` set to the session's stored folder, which avoids goose's folder question at restore (F6). The trust rule has no `flags`, so any extra argument in a report is refused (F17):

```toml
[resume]
session_argv = ["goose", "session", "--resume", "--session-id", "{session_id}"]
continue_argv = ["goose", "session", "--resume"]
session_id_pattern = '^[0-9]{8}_[0-9]+$'

[[resume.trust]]
command = ["goose", "session", "--resume", "--session-id", { match = "id" }]
```

The pattern is narrower than the `id` matcher on purpose: the sidebar (EP-003) checks ids against it, and goose generates only that shape (F5). The flags a user typed (`--with-extension`, `--container`, `--provider` ...) are never restored by a report; goose keeps the session's extensions in the session itself (`extension_data`, `session_manager.rs:94`). `runtimes/README.md` still describes `[resume] native_argv`, which the build refuses (`build_support.rs:1063-1065`): this PRD departs from it and leaves its fix to US-029 of `tasks/prd-rex-protocol-alignment.md`.

**TD-05. Native OSC 7577 in goose, not a plugin hook, not a detect rule.** A goose plugin hook on `SessionStart` could run `paneflow-resume program-resume goose`, but goose runs every hook through `sh -c` with no Windows branch (`hooks/mod.rs:1088-1101`), so on Windows it fails without a visible error when `sh` is not on `PATH`; it also needs a fourth `RuntimeProgramResumeHookConfig` variant and an installer for `~/.agents/plugins/`. A detect rule cannot know the session id and would reopen the most recent session of the machine (F4). Native emission is Rex's model (F8), needs no file in the user's home, and serves every terminal that implements the protocol.

**TD-06. The upstream path follows goose's rules, so no direct pull request.** F13 closes any pull request that does not link a Ready issue. The PRD therefore: (1) proves the change on a local branch first (EP-004, EP-005), so the issue can state verified behavior; (2) drafts the issue in French for Arthur, with the problem, who it affects, the Rex specification, the evidence and a solution direction without code, because goose asks the human to write the issue; Arthur writes the English version and posts it; (3) opens the pull request only when the issue is Ready and Arthur asks for it in chat. Each outward step is Arthur's (posting, pushing).

**TD-07. Shape of the goose change.** All anchors are verified in F14.
- `main` (`main.rs:37`) removes `OSC7577_TOKEN` from goose's environment as its first statement, before the `goose-cli-main` thread starts at `main.rs:41`, and keeps the value in a process-wide cell; with many spawn sites and no common builder, this is the only single choke point, and it covers every child (Rex: a reporting program removes the token from its children).
- A pure function builds the report body and its `mac` (`sha2`, `base64`), unit-tested like `program_status::encode`.
- `interactive()` reports right after `program_status::enable`, and `handle_new` reports again after `self.session_id` changes.
- The `result.is_ok()` branch of `interactive()` sends `clear` (the paths the user chooses: `/exit`, `/quit`, `exit`, Ctrl+D, Ctrl+C twice); no signal handler is added, so SIGHUP and SIGTERM never send it.
- The same gate as OSC 7501 (text output, stdout terminal) plus a config key `GOOSE_CLI_PROGRAM_RESUME`, true by default; without a token nothing is written.
- A whole sequence stays within 2048 bytes, the minimum every Rex terminal accepts (F19), not Paneflow's 4096, so the report works in any terminal; above it goose sends `clear`, because a stale record would resume the wrong session.

**TD-08. Sessions through goose's own JSON listing.** `goose session list --format json` (F7), run through `command_sessions::run_list_command` as `opencode_sessions.rs` does, keeps Paneflow free of SQLite and of goose's storage layout. The reader keeps `session_type == "user"` sessions whose `working_dir` is the workspace folder, compared exactly (case and separators ignored on Windows), because goose's own `-w` filter matches substrings.

**TD-09. Settings row.** `skills_dir = "agents"` for the Conductor skill (F11), as Mistral Vibe declares it. `[update] self_update = ["goose", "update"]` (F12), with no latest-version source: goose has neither a package registry entry nor a JSON version command, so the card behaves as Hermes Agent's does (`runtimes/hermes/runtime.toml`). No usage rows: `UsageAgent` covers subscription accounts, and goose uses the provider the user configures.

**TD-10. Icons.** `agents/goose.svg` reproduces the path of goose's own `ui/desktop/src/images/glyph.svg` (Apache-2.0, `C:\dev\goose\LICENSE`), filled with `currentColor`; the commit names the source file and the license, as `d22fc273` did for Mistral Vibe. The two tiles take the geometry of `src-app/assets/icons/tiles/vibe.svg` (a `0 0 120 94` view box and its rounded clip path) and draw the glyph path inside it, the glyph `#101010` on a light tile in `goose.svg` and white on a dark tile in `goose-dark.svg`. icons.paneflow.dev has no goose mark to copy, so the glyph is the only first-party source; a later dedicated tile replaces both files without touching the descriptor.

## Non-Goals

- **goose Desktop** (the Electron app under `ui/`). It does not run in a terminal pane.
- **`goose run` status.** goose sends no OSC 7501 outside interactive mode (F2), which is correct under Rex: a headless run has no turn to show.
- **Any change to the installed goose** (`C:\Users\Arthur\.local\bin\goose.exe`, `%APPDATA%\Block\goose\config\`, and the sessions that existed before this work). EP-004 builds its own `goose.exe` and runs it directly. The live stories (US-004, US-006, US-010, US-014) create new goose sessions, which goose stores beside the user's; they never edit or delete an existing one.
- **A goose plugin or hook installed by Paneflow** (TD-05).
- **Restoring the flags a goose was started with** (TD-04).
- **goose usage meters** (TD-09).
- **A latest-version source for goose** (GitHub Releases API or similar). It would be the catalog's first non-package source; Hermes Agent lives without one.
- **Pushing, posting or opening anything on GitHub without Arthur's explicit go** (TD-06).
- **Public documentation on paneflow.dev.** It is written by hand in the site repository.
- **`runtimes/README.md`.** Its update belongs to US-029 of `tasks/prd-rex-protocol-alignment.md`.
- **WSL panes.** WSLENV never forwards the pane token into Linux (`a_wsl_pane_gets_a_token_that_wslenv_never_forwards`), so a goose inside WSL cannot sign a report.

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, mandatory before every commit and push
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints, on the Windows host and on Linux in WSL
- `cargo nextest run --workspace --locked --profile ci` - the CI test runner, on the crates a story touches locally, and in full in EP-008
- `bash scripts/check-source-hygiene.sh` - no comment in Rust, shell or PowerShell, nothing after a test module (R6.1, R6.3)
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in a test (R2.3, R7.2)
- `bash scripts/check-helper-sizes.sh` - after nextest on Linux x86_64, for every story that changes the generated runtime catalog, which `paneflow-shim` embeds (R5.1)
- `cargo deny check advisories licenses sources` - only when a story changes `Cargo.lock`
- `cargo fmt --check` - EP-004 only, run in `C:\dev\goose` with its pinned toolchain 1.99.0
- `cargo clippy --workspace --all-targets -- -D warnings` - EP-004 only, in `C:\dev\goose`
- `cargo test --locked -p goose-cli` - EP-004 only, in `C:\dev\goose`, with `RUST_MIN_STACK=8388608` and `GOOSE_DISABLE_KEYRING=1` as goose's CI sets them; on Linux in WSL when a test does not build on Windows, recorded in the Changelog

## Assumptions & Constraints

| ID | Assumption | Risk | Validated by |
|---|---|---|---|
| A1 | goose's OSC 7501 reaches libghostty through ConPTY on Windows unchanged. | High: Windows status depends on it | US-004 |
| A2 | Another program named `goose` (pressly's migration tool) is installed often enough to matter. | Low: the guard costs nothing when absent | Accepted without validation |
| A3 | A goose provider is configured on this Windows machine and on Fedora for live turns (the Windows config holds `chatgpt_codex`, `gemini_oauth` and `xai_oauth` folders). | Medium: live stories stop without it | US-004, US-014 |
| A4 | goose's OSC 7501 encoding stays as in F1 in later releases. | Low | Unix tests of US-003 pin the shape Paneflow reads |
| A5 | goose maintainers accept native OSC 7577. | High for the resume reaching users; none for the status | US-012 (issue triage) |
| A6 | goose's own tests build on Windows. | Medium: Mistral Vibe's did not | US-007, else WSL (Quality Gates) |
| A7 | On Windows, goose stores a session's `working_dir` as the path the user's shell gave it, so it equals the workspace folder once case and separators are ignored (TD-08). | Medium: sessions would be missing from the sidebar | US-006 (live criterion) |

Constraints: R3.2 (every shipping target), R5.1 (the shim embeds the catalog), R6.1 (no comments), R8.1 and R8.2 (no AI attribution, `Refs #`), and goose's CONTRIBUTING (F13) for everything in `C:\dev\goose`.

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior |
|---|---|---|
| Another `goose` program | `goose up` of the migration tool in a pane | No agent row: no report carries `app=goose` (TD-02) |
| Status turned off | `GOOSE_CLI_PROGRAM_STATUS=false` | No agent row (TD-02) |
| Headless run | `goose run -t "..."` | No status, no row |
| Cancelled turn | Ctrl+C during a turn | `idle`, the row leaves Thinking without a Finished notice |
| New session inside goose | `/new` | goose reports the new resume command; the restore reopens the new session |
| User ends goose | `/exit`, Ctrl+D | goose sends `clear`; the restore brings back a plain shell |
| Terminal goes away | host killed | no `clear`; the record stays and the restore resumes goose |
| Session folder deleted | `cwd` of the record no longer exists | no resume (Rex Restoring, existing engine behavior) |
| A report with extra arguments | a goose build that appends a flag | refused, `flags_differ` (F17) |
| goose not on PATH | sidebar listing | no goose sessions, logged, no error shown (`run_list_command`) |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|---|---|---|---|
| goose declines OSC 7577 or asks for another design | Medium | Resume stays latent | Status epics do not depend on it; EP-005 works with any goose that reports the TD-04 form; the issue carries the design discussion (TD-06) |
| A goose child still sees the token | Low | A child could register a command | Removal at the top of `main` before any thread (TD-07); US-010 checks it from the shell tool |
| goose changes its session id shape | Low | Sidebar and rule refuse new ids | US-006 logs and skips a rejected id; the pattern lives in one descriptor |
| Windows ConPTY alters OSC 7501 | Low (F18) | No Windows status | US-004 before certification |

## Epics & User Stories

### EP-001: goose turn status in every pane

A goose pane gets its agent row, its icon and its live turn status on Linux, macOS and Windows.

**Definition of Done:** the catalog lists goose on all three platforms with 16 runtimes, the worker tests of US-003 pass on Unix, and real goose 1.63.0 shows Thinking, Waiting and Finished in a debug Paneflow on this Windows machine.

#### US-001: Declare goose's descriptor and its contested alias
**Description:** As a goose user, I want Paneflow to know goose, so that my pane gets an agent row and a turn status.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `runtimes/goose/runtime.toml` with `platforms = ["linux", "macos", "windows"]`, `command_aliases = ["goose"]`, `process_aliases = ["goose"]`, `status_app = "goose"`, `status_since = "1.56.0"`, `hook_adapter = "none"` and the `[resume]` table of TD-04 without `[[resume.trust]]` and without `program_resume`, when the catalog is built, then it builds
- [x] Given the catalog's runtime count test, when it runs, then it asserts 16
- [x] Given `CONTESTED_ALIASES`, when it is read, then it holds `goose` beside `fx`
- [x] Given a goose descriptor without `status_app`, when the catalog is built, then the build fails naming the alias `goose`
- [x] Given the catalog, when the Windows packaging test compares its shim lists with the shimmed runtimes, then it passes with `packaging/wix/main.wxs` and `scripts/stage-windows-helpers.ps1` unchanged. *(1.1: the descriptor also carries `[[suggested_presets]]` `goose`, which the catalog build requires; US-005 keeps its own preset criterion.)*
- [x] Given the catalog tests that list the agents per platform and the agents with a resume, when they run, then they include goose

#### US-002: goose icons and visibility key
**Description:** As a user, I want goose to look like itself in the launcher and in Settings, and to hide its button like any other agent's.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given `src-app/assets/agents/goose.svg`, when its `path` elements are read, then their `d` attributes equal those of `C:\dev\goose\ui\desktop\src\images\glyph.svg` at `90c4ba604` and their fill is `currentColor` *(1.1: checked by a byte comparison with `glyph.svg` at `90c4ba604`, not by a repository test, since no test can read `C:\dev\goose`; the view box is cropped to `100 100 400 400` around the glyph)*
- [x] Given `src-app/assets/agents/goose.svg`, when `agent_launcher::tests::icon_paths_are_embedded_assets` and `every_badge_icon_is_an_embedded_svg` run, then both pass with goose in the catalog
- [x] Given `src-app/assets/icons/tiles/goose.svg` and `goose-dark.svg`, when they are read, then each has the view box `0 0 120 94` and holds the `d` attribute of `glyph.svg`
- [x] Given those tiles, when the descriptor names them as `badge_icon_light` and `badge_icon_dark`, then the catalog builds
- [x] Given `goose_button_visible: false` in `paneflow.json`, when the launcher is drawn, then it holds no goose button
- [x] Given `goose_button_visible: false`, when the config is validated against `schemas/paneflow.schema.json`, then it is valid
- [x] Given `goose_button_visible: "yes"`, when the config is loaded, then validation reports the key and the button keeps its default visibility

#### US-003: Prove goose's states through the worker
**Description:** As a maintainer, I want each goose state proven through the real worker, so that the row does not rest on the catalog alone.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given a `cfg(unix)` worker test where a foreground process named `goose` reports `state=idle:app=goose`, when the worker publishes the pane, then its row's runtime is goose, its status is `Idle`, and no notice is raised
- [x] Given that process, when it reports `state=working:app=goose`, then the row's status is `Busy`
- [x] Given that process, when it reports `state=blocked:kind=permission:app=goose:msg=<base64 of "shell">`, then the row's status is `Attention`
- [x] Given that process after `working`, when it reports `state=done:app=goose`, then the row's status is `Idle` and one `Finished` notice is raised
- [x] Given that process after `working`, when it reports `state=idle:app=goose` (a cancelled turn), then the row's status is `Idle` and no notice is raised
- [x] Given that process, when it reports `state=error:app=goose`, then the row's status is `Errored` and one `Errored` notice is raised
- [x] Given a foreground process named `goose` that sends no OSC 7501 report, when the worker publishes the pane, then the pane has no goose row
- [x] Given a foreground process named `goose` that reports `state=working:app=other`, when the worker publishes the pane, then the pane has no goose row

#### US-004: Validate goose's status on Windows
**Description:** As a maintainer, I want real goose 1.63.0 proven on this Windows machine, so that Windows does not rest on ConPTY assumptions (A1).

**Priority:** P0
**Dependencies:** Blocked by US-002, US-003

**Acceptance Criteria:**
- [x] Given a debug Paneflow on its own tagged home (`scripts/dev.ps1 -Tag goose`), when `goose session` reaches its first prompt in a pane, then the sidebar shows a goose row with the goose icon
- [x] Given that pane, when a prompt is submitted, then the row shows Thinking during the turn *(1.1: read as `thinking` through `paneflow status`, sampled every 1.5 s)*
- [x] Given goose in approve mode, when a turn asks to run a shell command, then the row shows waiting for input until the prompt is answered
- [x] Given that turn, when it ends, then the row shows Finished *(1.1: the sidebar labels it "Done")*
- [x] Given `GOOSE_CLI_PROGRAM_STATUS=false` in the pane's environment, when goose runs a turn, then the pane has no goose row
- [x] Given `goose run -t "<prompt>"` in a pane, when it runs, then the pane has no goose row
- [x] Given a fixture executable renamed `goose.exe` that prints nothing, when it runs in a pane, then the pane has no goose row
- [x] Given the installed goose, when the story ends, then `goose --version` still prints ` 1.63.0` and `%APPDATA%\Block\goose\config\config.yaml` is unchanged

---

### EP-002: A complete goose row in Settings › Agents

goose gets its Settings card: version, Conductor skill switch, Update button and launch preset.

**Definition of Done:** the Settings card of a debug build on Windows shows goose 1.63.0, its Conductor skill switch installs and removes `~/.agents/skills/paneflow-conductor`, its Update plan runs `goose update`, and the goose launcher button opens a pane running `goose`.

#### US-005: Skill, update and preset for goose
**Description:** As a goose user, I want goose's Settings card to match the other agents', so that I can install the Conductor skill, update goose and launch it from Paneflow.

**Priority:** P1
**Dependencies:** Blocked by US-002

**Acceptance Criteria:**
- [x] Given `skills_dir = "agents"` in the descriptor, when the integration status is read on a home without the skill, then it is `NotInstalled`
- [x] Given that status, when the Conductor skill switch is turned on, then `~/.agents/skills/paneflow-conductor/SKILL.md` exists
- [x] Given the skill written by the switch, when the integration status is read again, then it is `Installed`
- [x] Given the installed skill, when the switch is turned off, then the folder is removed and the status is `NotInstalled`
- [x] Given an `.agents/skills` path that is a file, when the switch is turned on, then the card shows the install error and no file is written *(1.3: proven on the integration and on the card's rows; the switch was not toggled live, see 1.3)*
- [x] Given `[update] self_update = ["goose", "update"]`, when the card inspects an installed goose, then the self-update plan runs `goose update` and no latest version is shown
- [x] Given the probe of `C:\Users\Arthur\.local\bin\goose.exe`, when the card is drawn, then it reads goose 1.63.0 *(1.3: `goose --version` prints ` 1.63.0` and `parse_version` reads `1.63.0`; the drawn card was not captured)*
- [x] Given the first `[[suggested_presets]]` entry `id = "goose"`, `command = "goose"`, when the launcher button is clicked, then the pane runs `goose`
- [x] Given goose not on `PATH`, when Settings › Agents is drawn, then goose is listed under "More agents" with no Update button

---

### EP-003: goose sessions in the sessions sidebar

The sessions sidebar lists the goose sessions of the workspace folder, and opening one resumes it.

**Definition of Done:** a workspace with goose sessions lists them newest first, and opening one types `goose session --resume --session-id <id>` into its pane.

#### US-006: A goose session reader
**Description:** As a goose user, I want my recent goose sessions in the sidebar, so that I can reopen one without goose's own commands.

**Priority:** P2
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given `[sessions] reader = "goose"`, when the catalog is built, then it builds and the runtime's reader is `RuntimeSessionReader::Goose`
- [x] Given an unknown reader, when the catalog is built, then its error lists `goose` among the accepted readers
- [x] Given a committed fixture in the shape of `goose session list --format json` 1.63.0, with synthetic ids, names and folders only, when the reader parses it for the workspace folder, then it lists each `user` session of that folder with its id and its name as summary
- [x] Given sessions with and without `last_message_at`, when they are listed, then they are ordered newest first by `last_message_at`, else `updated_at`
- [x] Given a `scheduled` session in the workspace folder, when the reader runs, then it is not listed
- [x] Given a session whose `working_dir` is a subfolder of the workspace, when the reader runs, then it is not listed
- [x] Given a Windows session whose `working_dir` differs from the workspace folder only by case or separators, when the reader runs, then it is listed
- [x] Given an id that `session_id_pattern` rejects, when the reader runs, then that session is skipped and logged
- [x] Given output that is not a JSON array, when the reader runs, then it returns no session and logs the cause
- [x] Given a listed session, when it is opened from the sidebar, then the pane receives `goose session --resume --session-id <id>` *(1.5: proven at `resume_command`, which the sidebar's open action calls)*
- [x] Given the installed goose 1.63.0 on Windows and a session started by `goose session` in a debug Paneflow workspace folder, when the sidebar is opened, then that session is listed (A7) *(1.5: proven through the reader against the real goose 1.63.0 listing, not on the drawn sidebar)*

---

### EP-004: goose reports its resume command (local branch)

A local branch of goose emits OSC 7577 as Rex specifies, passes goose's own gates, and is never pushed by this epic.

**Definition of Done:** the branch `local/osc7577` of `C:\dev\goose` passes goose's gates (Quality Gates); unit tests prove the report encoding and the mac; the process criteria of US-007 (token removal, `/new`, exit, redirection, the config key, the size rule) are proven by running the built goose in a pane of a tagged debug Paneflow and reading the pane's records with `paneflow host status`, or the redirected file's bytes; and nothing is pushed.

#### US-007: Emit OSC 7577 from goose-cli
**Description:** As a goose user in a terminal that supports Program Resume, I want goose to report how to resume my exact session, so that a restarted terminal brings it back.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a local branch `local/osc7577` from `90c4ba604`, when a unit test of `crates/goose-cli/src/session/program_resume.rs` builds a report for pid 42, time 1795543200, id `20261211_3`, folder `/work` and a token, then the sequence is `ESC ] 7577 ; pid=42:time=1795543200:argv=<b64 goose>,<b64 session>,<b64 --resume>,<b64 --session-id>,<b64 20261211_3>:cwd=<b64 /work>:mac=<sha256 hex of body + ":" + token> ESC \`
- [x] Given the token `dummy-token-replace-me` and the body `pid=74877:time=1795543200:clear=1`, when the mac is computed, then it is `c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93`, the value of Rex's specification example
- [x] Given `OSC7577_TOKEN` set when goose starts, when any child process of goose reads its environment, then the variable is absent *(1.7: proven live through goose's shell tool, `token-absent`)*
- [x] Given no `OSC7577_TOKEN`, when an interactive session starts, then goose writes no OSC 7577 sequence *(1.7: `enable` requires the token taken at `main`; 1.8: proven live, session `20261211_21` started after `Remove-Item Env:OSC7577_TOKEN` and the host logged no OSC 7577 line)*
- [x] Given a token and an interactive session on a terminal, when the session starts, then goose writes one report naming its session id
- [x] Given that session, when the user runs `/new`, then goose writes a report naming the new id
- [x] Given that session, when the user ends it with `/exit` or Ctrl+D, then goose writes a `clear` report *(1.7: proven with `/exit`; 1.8: proven with Ctrl+D)*
- [x] Given stdout redirected to a file, when an interactive session starts, then the file holds no OSC 7577 sequence *(1.7: the session starts, then goose's line editor fails as at `90c4ba604`)*
- [x] Given `GOOSE_CLI_PROGRAM_RESUME=false`, when a session starts with a token, then goose writes no OSC 7577 sequence
- [x] Given a session folder whose base64 would make the whole sequence exceed 2048 bytes (TD-07, F19), when goose would report, then it sends `clear` instead *(1.7: unit test on the builder `report_session` calls)*
- [x] Given the branch, when the story ends, then it exists only locally and the installed goose is unchanged *(1.7: uncommitted on the local branch, no upstream)*

---

### EP-005: Paneflow resumes goose's exact session

Paneflow trusts goose's reports and brings each goose pane back to its own session after a host loss.

**Definition of Done:** the catalog declares goose's native resume, a fake goose resumes end to end through the host on Unix, and the goose built in US-007 resumes after a host kill on this Windows machine without a banner and without goose's folder question.

#### US-008: Declare goose's native resume
**Description:** As a goose user, I want Paneflow to trust goose's own resume reports, so that my session comes back after a host loss.

**Priority:** P1
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given `program_resume = "native"` and the `[[resume.trust]]` rule of TD-04, when the catalog is built, then it builds
- [x] Given the catalog, when the shim token policy is generated, then `keeps_program_resume_token("goose")` is true
- [x] Given a report `goose session --resume --session-id 20261211_3`, when the engine evaluates it with the built-in rules, then it is `Trusted` and its command is the same argv
- [x] Given a report `goose session --resume --session-id 20261211_3 --with-extension "npx x"`, when it is evaluated, then it is not `Trusted` (`flags_differ`)
- [x] Given a report `goose session --resume`, when it is evaluated, then it is not `Trusted`
- [x] Given a report `goose run --session-id 20261211_3`, when it is evaluated, then it is not `Trusted`
- [x] Given a report whose argv[0] is `C:\Users\Arthur\.local\bin\goose.exe` or `/home/u/.local/bin/goose`, when it is evaluated, then it matches the built-in rule

#### US-009: Prove goose's resume through the host on Unix
**Description:** As a maintainer, I want goose's resume proven through the real host, so that the chain does not rest on the engine's unit tests alone.

**Priority:** P1
**Dependencies:** Blocked by US-008

**Acceptance Criteria:**
- [x] Given a `cfg(unix)` host test where the session fixture, copied as `goose`, reports `goose session --resume --session-id 20261211_3` with a `cwd`, when the host is killed and the session restored, then the restarted command is that argv in that folder *(1.9: `program_resume_launch::a_killed_host_restarts_the_exact_session_a_fake_goose_reported_in_its_folder_without_a_banner`; the fixture gains a `session` mode that dumps its argv)*
- [x] Given that restore, when the pane is shown, then no banner is offered *(1.9: same test, outcome `Prepared` with no reason, and the lost session's candidate is not blocked)*
- [x] Given the same fixture after it sends `clear`, when the host is killed and the session restored, then the pane comes back as a plain shell *(1.9: `a_fake_goose_that_sent_clear_comes_back_as_a_plain_shell_after_a_killed_host`)*
- [x] Given a report whose `cwd` folder was deleted before the restore, when the session is restored, then nothing runs *(1.9: `a_fake_goose_record_whose_folder_was_deleted_runs_nothing_after_a_killed_host`: candidate blocked `dir_gone`, attempt refused, plain shell)*

#### US-010: Validate goose's resume on Windows
**Description:** As a maintainer, I want the goose of US-007 proven on this Windows machine, so that the resume does not rest on fixtures.

**Priority:** P1
**Dependencies:** Blocked by US-004, US-007, US-008

**Acceptance Criteria:**
- [x] Given a debug Paneflow on `~/.paneflow-dev-goose` and the `goose.exe` built from `local/osc7577`, run by its absolute path, when a session has completed one turn, then `paneflow host status` lists a trusted goose record naming that session id *(1.9: run by name with the branch's folder first on the pane's `PATH`, on `~/.paneflow-dev-goose-ep005`, read with `paneflow resume records --json`; by its absolute path the record is `program_differs`, see 1.9)*
- [x] Given that pane, when the dev host is stopped by its PID and the app relaunched, then the pane runs `goose session --resume --session-id <id>` and shows the earlier exchange *(1.9: goose prints the history only with `--history`; the restored exchange is proven by asking the resumed goose its previous answer)*
- [x] Given that restore, when the pane is shown, then no Paneflow banner and no goose working-directory question appear
- [x] Given the restarted goose, when the host is stopped and the app relaunched a second time, then the same session comes back again
- [x] Given the restarted goose, when its shell tool runs `if defined OSC7577_TOKEN (echo present) else (echo absent)` in `cmd`, then it prints `absent`
- [x] Given a pane where the user ended goose with `/exit`, when the host is stopped and the app relaunched, then the pane comes back as a plain shell
- [x] Given two panes in two folders each running the built goose, when the host is stopped and the app relaunched, then each pane resumes its own session

---

### EP-006: Upstream: goose reports its resume command

Arthur gets a ready issue for goose and, once the issue is Ready, a pull request that implements it.

US-012 and US-013 each wait for an outside event (the issue reaching **Ready**, a goose release). `/implement-epic` sets such a story `BLOCKED` with the event as its reason; once the event has happened, the story's own work fits one session. A change a goose maintainer asks for after US-012 is done is handled by a new run of US-012, not by reopening EP-004.

**Definition of Done:** the French draft exists under `tasks/goose-upstream/` (local evidence, not tracked); the pull request is open on `aaif-goose/goose` linking a Ready issue, or US-012 is `BLOCKED` with the issue's board state as the reason; and US-013 records the goose release that ships the change, or is `BLOCKED` with the pull request's state as the reason.

#### US-011: Draft the upstream issue
**Description:** As Arthur, I want a short issue for goose in French first, so that I can understand it and write the English version myself, as goose asks.

**Priority:** P1
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [x] Given F13, when the draft is written, then it is a feature request that describes the problem (a terminal cannot bring a goose session back after a restart), who it affects and why it matters, before any solution
- [x] Given the draft, when it is read, then it links the Rex Program Resume specification and names goose's existing OSC 7501 support (PR #12928) as the sibling
- [x] Given the draft, when it is read, then its solution direction names the report, the token removal and the `clear` rule in prose, with no code
- [x] Given the draft, when it is read, then its verification plan states the evidence of US-007 and US-010
- [x] Given the draft, when it is saved, then it is French, under `tasks/goose-upstream/issue.md`
- [x] Given the draft, when it is searched, then it holds no fenced code block and no Rust identifier of the US-007 branch *(1.12: shortened on Arthur's request; no fenced block, no Rust identifier of the branch)*
- [x] Given `tasks/goose-upstream/`, when the story ends, then it holds no English version of the issue (Arthur writes it after approving the French one)
- [x] Given the story, when it ends, then nothing was posted to GitHub or any other service

#### US-012: Open the pull request once the issue is Ready
**Description:** As Arthur, I want the pull request opened as soon as goose accepts the design, so that the resume reaches goose users without delay.

**Priority:** P1
**Dependencies:** Blocked by US-011

**Acceptance Criteria:**
- [x] Given the issue Arthur posted, when its status on the Goose Issues board is not **Ready**, then the story is `BLOCKED` with that status as the reason and no branch is pushed *(1.13: #14211 is not on the Goose Issues board yet; story `BLOCKED`, nothing pushed)*
- [ ] Given a Ready issue and Arthur's go in chat, when the branch is prepared, then it is rebased on goose's current `main`, its scope matches the issue, and design changes the issue asked for are applied
- [ ] Given that branch, when goose's gates run on it, then they pass (Quality Gates)
- [ ] Given the pull request, when it is opened, then its title is a Conventional Commit, its body follows goose's template with `Fixes #<issue>`, and its Testing section states the verification plan's results
- [ ] Given the commits, when they are read, then they carry Arthur's identity and no AI attribution or `Co-authored-by` trailer
- [ ] Given the Codex review comments posted on the opened pull request, when the story ends, then each has a fix or a one-line answer

#### US-013: Record the goose release that emits OSC 7577
**Description:** As a maintainer, I want the first goose release with OSC 7577 recorded, so that the Settings card and the docs can say from which version goose resumes.

**Priority:** P2
**Dependencies:** Blocked by US-012

**Acceptance Criteria:**
- [ ] Given the merged upstream pull request, when goose publishes a release that contains it, then its version is recorded in this PRD's Changelog and in the descriptor's `[integration] summary`
- [ ] Given no merged pull request, when this PRD is otherwise DONE, then this story is `BLOCKED` with the issue's state as the reason

---

### EP-007: Linux validation (final)

Real goose on Arthur's Fedora machine confirms the status and the resume on Linux.

**Definition of Done:** every US-014 check passes on Fedora and is recorded in this PRD's Changelog; a check that fails sets its story back to IN_REVIEW with the reason, and the epic is not done until that story passes the check again.

#### US-014: Validate goose on Fedora
**Description:** As a maintainer, I want goose proven on Linux with a real install, so that Linux does not rest on fixtures and WSL.

**Priority:** P1
**Dependencies:** Blocked by US-005, US-006, US-010

**Acceptance Criteria:**
- [x] Given a debug Paneflow on a tagged home on Fedora and goose 1.56.0 or later, when a turn runs, then the row shows Thinking, then Finished *(1.14: `paneflow ps`, `thinking` then `finished`, session `20261213_2`)*
- [x] Given a permission prompt, when it is shown, then the row shows waiting for input *(1.14: `waiting_for_input` on goose's approval menu, session `20261213_3`)*
- [x] Given the goose of `local/osc7577` built on Fedora, when the host is killed and the session restored, then the pane runs `goose session --resume --session-id <id>` *(1.14: on a branch rebuilt on Fedora from US-007, session `20261213_4`; dev host killed by PID and app relaunched)*
- [x] Given a workspace with goose sessions, when the sidebar is opened, then it lists them newest first *(1.14: through `read_sessions_for_cwd_with_omitted`, the reader the sidebar calls; not captured drawn)*
- [x] Given Settings › Agents, when goose's card is drawn, then it shows the installed goose version *(1.14: `cached_version()`, the value the card reads, is `1.63.0`; not captured drawn)*
- [x] Given goose's card, when the Conductor skill switch is turned on, then `~/.agents/skills/paneflow-conductor/SKILL.md` exists *(1.14: through `install_integration`, the call the switch makes, from `paneflow integrations install goose`)*
- [x] Given a check that fails, when the story ends, then the failing story is set back to IN_REVIEW with the reason in the Changelog *(1.14: no check failed)*

---

### EP-008: CI (final)

Every workflow of the pull request passes on its final commit, macOS included.

**Definition of Done:** every required workflow of the pull request passes on its final commit, and the log of the macOS leg shows a `PASS` line for each Unix test of US-003 and US-009.

#### US-015: Bring every workflow to green, macOS included
**Description:** As a maintainer, I want CI green on the final commit, so that the epics' local validation holds on every shipping target.

**Priority:** P0
**Dependencies:** Blocked by US-001 to US-010, US-014

**Acceptance Criteria:**
- [ ] Given the pull request's final commit, when its workflows finish, then every required job passes
- [ ] Given the macOS leg's log, when it is read, then each Unix test of US-003 and US-009 has a `PASS` line
- [ ] Given a failing job, when it is fixed, then the fix lands as its own commit with a test that failed first where it is a bug (R7.1)
- [ ] Given `.config/nextest.toml`, when the story ends, then its quarantine holds no goose test (R7.3)

## Open Questions

1. **A dedicated goose tile.** TD-10 ships the glyph on the standard tile; a designed tile on icons.paneflow.dev would replace both files later.
2. **A `GOOSE_CLI_PROGRAM_RESUME` key.** goose's maintainers may prefer to reuse `GOOSE_CLI_PROGRAM_STATUS` or no switch at all; the issue discussion decides (TD-06).
3. **Scheduled sessions in the sidebar.** goose lists them (F7); this PRD leaves them out as non-interactive runs. Reconsider if users ask.

## Files NOT to Modify

- `RULES.md`: the owner's invariants (R0.1).
- `vendor/**` and `native/**`: upstream copies and the terminal engine.
- `runtimes/README.md`: its update belongs to US-029 of `tasks/prd-rex-protocol-alignment.md` (TD-04).
- `crates/paneflow-shim/src/exec.rs`: the token policy is generated from the catalog.
- `packaging/wix/main.wxs` and `scripts/stage-windows-helpers.ps1`: goose gets no shim (TD-02).
- Released sections of `CHANGELOG.md`: a new entry goes under the unreleased heading.
- The installed goose (`C:\Users\Arthur\.local\bin\goose.exe`, `%APPDATA%\Block\goose\config\`, and the goose install on Fedora) and every goose session that existed before this work: the user's working copy and history. New sessions the live stories create are allowed.
- `C:\dev\goose` outside the local branch `local/osc7577`: EP-004 works on its own branch, and only US-012 pushes, on Arthur's go.
[/PRD]
