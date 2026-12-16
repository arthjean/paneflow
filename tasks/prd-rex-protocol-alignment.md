[PRD]
# PRD: OSC 7501 and OSC 7577 to the letter of Rex

> **Frozen on 2026-12-16.** Every epic but the checks of EP-007 and EP-008 is done and recorded here. Those checks moved to [`platform-validation/tasks.md`](platform-validation/tasks.md), with the other PRDs' remaining proofs; this file stays as the reference for the design and its evidence.

## Changelog

| Version | Date | Author | Summary |
|---------|------|--------|---------|
| 1.0 | 2026-12-10 | Arthur Jean | Initial PRD. Sources: the Rex documentation read in Chrome and through fetches on 2026-12-10 (R1 to R7); three read-only audits of the Paneflow code at `205d295d` (OSC 7501 presentation, OSC 7577 report handling, the restore path); `claude --help` of Claude Code 2.1.341 on the Windows machine (R8). Constraints checked against `b06cda59`. 8 epics, 32 stories. |
| 1.1 | 2026-12-10 | Arthur Jean | EP-001 implemented. US-001: the conformance suite lives in the engine wrapper crate (`crates/paneflow-terminal-ghostty/tests/program_status_conformance.rs`), not a host-crate test, because the record store moved into the libghostty callback state (A5 confirmed); the pinned engine departs from R1 on no case tested. US-002: reports are applied in the callback, so the 256 KiB pending budget, its overflow event and its warning are gone; the host keeps its OSC 9;4 state through a flood. US-003: an error ending is a notification kind of its own (`errored`); a done without `msg` notifies with the per-state wording ("Done", "Needs input", "Failed"). US-005: the host publishes `program_status_reported` and the desktop chip reads it, since the desktop engine never parses OSC 7501. US-008: `detection.title_prefix` is removed from the descriptor schema, so serde names the key when a descriptor declares it; `runtimes/README.md` updated. The moved records test `ten_thousand_distinct_ids_stay_bounded` dropped its 1 s wall-clock assertion and its allowlist entry (R2.3). |
| 1.2 | 2026-12-10 | Arthur Jean | EP-001 reviewed and certified. Two defects fixed. (1) The worker reset its notified ending counts to zero whenever the host published no record (a typed key had dropped `done`) or no agent was identified yet, so the next report, which carries the host's cumulative counts, raised a second Finished or Errored notification: the worker now keeps its counts while no record is published, counts endings without an agent so a program's earlier reports are never the agent's, and takes a notification body from `msg` only while the record is in the state the notification names (US-003, US-007; `state.rs` `a_record_a_key_dropped_never_turns_the_next_report_into_another_ending`, `endings_reported_before_an_agent_is_identified_never_notify_for_it`, `a_turn_ended_before_the_scan_saw_it_never_borrows_the_next_record_message`). (2) The US-001 suite read records through the callback guard, so it could not tell a report the engine drops from one the guard drops: the records now count the reports the guard drops (`dropped_departures`), and `the_engine_passes_no_report_that_departs_from_r1` names every case that reached the callback. |
| 1.3 | 2026-12-10 | Arthur Jean | EP-002 implemented as the public `rules` module of `crates/paneflow-program-resume` (pure: injected facts and a `FileView` trait, no I/O; tests in `tests/rules_{load,trust,detect,program}.rs`). The resume-rules page re-read on 2026-12-10 gives no revision or date and adds details R3 left out, all implemented: a command element can be a list of alternatives (program names or words); a reported prompt and anything after a bare `--` are dropped, never refused; trailing empty arguments are ignored in detection; `under` in a detect rule also matches a path relative to the working directory; on Windows a path counts as its program name ignoring case and a `PATHEXT` extension; a rule naming a path is tried before one naming the program; `program_in_dir` does not apply when a match inside the directory is the running program; a mistake in a change to a built-in leaves the whole built-in out, and a change to a built-in that `defaults: false` or `agents.restore_conversations: false` turned off is warned about and not applied. Departures: (1) the TD-02 example pairs `run` with `detect: false`, which US-009's second criterion rejects, so the round-trip test uses `detect: true`; (2) in detection an unlisted flag gives `flag_not_listed` and an argument past the rule's words gives `extra_argument`, a word that does not match gives `no_rule`; (3) Rex's second `flags_differ` case (a saved command holding a flag the rule now drops) concerns stored records and is left to the host (EP-004, EP-006). Validation: 170 tests of the crate on Windows and in WSL (Ubuntu), clippy `-D warnings` on both. |
| 1.4 | 2026-12-10 | Arthur Jean | EP-002 reviewed and certified. Three defects fixed, each with a test that failed first. (1) `PathStyle::program_name` cut a file name at a byte offset, so a non-ASCII program name (`éaé`, a reported argv or a recorded executable) panicked on Windows in `evaluate_reported`, `evaluate_detected`, `is_shell`, `is_interpreter` and the `PATH` candidates: it now slices only on a character boundary (`rules_trust.rs` `a_program_name_that_is_not_ascii_is_judged_without_panicking`, `rules_program.rs` `shells_and_interpreters_are_named_by_their_stem`). (2) In a detect rule, `under` joined any argument Windows does not call absolute onto the working directory, so a rooted path (`\Windows\System32\config`, `/etc/x`) or a drive-relative one (`D:secret`) counted as inside `dir`: only a truly relative argument is joined now (`rules_detect.rs` `a_windows_rooted_or_drive_relative_path_is_never_under_the_working_directory`). (3) Rex's resume-rules page says a Windows path counts as its program name only when it starts with a drive letter; a UNC path matched by name and now does not (`a_windows_path_counts_as_its_program_name_only_from_a_drive_letter`). Two Rex details left open: R3's `wrapped` also exempts a parent that is the program itself (a program that restarts itself, such as Gemini CLI), which TD-04's three parent kinds cannot express, so EP-003 decides how the host classifies such a parent; and `values: 1` takes the next argument even when it starts with `-`, as R3 says, so a kept `--model --print` is trusted with `--print` as the model, safe only while the restored program parses a required value the same way. |
| 1.5 | 2026-12-10 | Arthur Jean | EP-003 implemented, handed off at `IN_REVIEW`. Owner facts are read by `crates/paneflow-host/src/owner_facts.rs` (Windows PEB through `NtQueryInformationProcess`, Linux `/proc`, macOS `proc_pidpath` and `KERN_PROCARGS2`) and stored on each record as the EP-002 `OwnerFacts` plus `user`; a fact read after the owner's start time changed is marked unreadable and the record is kept. A parent is `paneflow` when its executable sits in the pane's `PANEFLOW_BIN_DIR` or is named `paneflow`, `paneflow-resume` or `paneflow-shim`; a parent that is the program itself (the 1.4 open question) stays `other`, left to EP-004. Departures: (1) four existing tests encoded behavior this epic replaces and were rewritten, not weakened: a report from a reused pid now keeps the earlier owner's record (US-015), two accepted reports are two durable writes and the coalescing test now covers non-record metadata (US-017), a WSL pane now gets the token (US-016), and the Windows ConPTY test and one runtime test now use a Windows `cwd`, since R2 rejects `/home/...` on Windows; (2) `attempt_started` no longer drops a record of the same pid with another start time; (3) defect found by the Linux run: `paneflow-host session inspect` escaped `argv` and `cwd` but printed the owner facts raw, so a bidi control in the owner's command line reached the terminal; every string under `facts` and `user` is now escaped. The macOS reader criterion of US-014 stays unchecked (US-032). Validation: Windows fmt, workspace clippy, 854 tests of the touched crates; WSL (Ubuntu 26.04) workspace clippy and 231 targeted tests; source hygiene and wall-clock checks. |
| 1.6 | 2026-12-10 | Arthur Jean | EP-003 reviewed and certified. One defect fixed, with a test that failed first: an elevated host without `accept_elevated` gave its panes no token but still resumed the OSC 7577 records an earlier, non-elevated run had stored, so a command a program registered would have run elevated, against TD-09 (c) ("resumes nothing") and the "Elevated host" edge case. The host now refuses such a record with the new `ResumeRefusal::Elevated` (`elevated`), both in the restart plan and in the candidate it publishes, so the desktop shows the pane as blocked and starts a plain shell; a criterion recording it is added to US-016. Scope: only record resumes, since TD-09 (c) is about accepting reports; the catalog conversation path, which builds its command from hook session ids and which US-026 removes, is unchanged. Left open, not blocking: the 16-record cap of the store evicts its oldest record without a log line (TD-09 (g) names only the 24 KiB budget); a parent named `paneflow`, `paneflow-resume` or `paneflow-shim` counts as a Paneflow component wherever it lives, so a same-named wrapper outside `PANEFLOW_BIN_DIR` would not be `wrapped` (EP-004 may require the helper directory); and the Linux user is the owner of `/proc/<pid>`, which is root for a non-dumpable process, whose environment is unreadable anyway. Outside the epic, fixed because it turned the Linux suite red: `host::tests::a_process_named_fx_becomes_an_agent_only_once_its_title_confirms_it` (`#[cfg(unix)]`, so EP-001's Windows review never ran it) still expected the title removed by US-008 to confirm fx; it is now `a_process_named_fx_becomes_an_agent_only_once_it_reports_app_fx`, which titles the process like the agent, checks no row appears, then confirms fx with an OSC 7501 `app=fx` report; no production code changed. The macOS reader criterion of US-014 stays unchecked, deferred to US-032 as the Definition of Done allows. Validation: Windows fmt, workspace clippy, nextest of the three touched crates (841 passed), the desktop `terminal::program_resume` tests (34); WSL (Ubuntu 26.04) on a clone of `8f3ce49a` plus the epic's files, fmt, workspace clippy, nextest of the same crates (892 passed), the desktop tests (33), source hygiene and wall-clock checks. |
| 1.7 | 2026-12-10 | Arthur Jean | EP-004 implemented, handed off at `IN_REVIEW`. The host decides every resume: `crates/paneflow-host/src/resume_rules.rs` loads the built-in rules generated from each descriptor's `[[resume.trust]]` and the user's `terminal.program_resume`, and `host/resume.rs` gates a record (elevated, mode off, unsettled, first process, sandbox, shell, directory, user) before the rules rebuild its command; the desktop sends every record of a lost session to the host and paints no resume banner. Departures: (1) the built-in rules are named after the runtime slug (`claude-code`, `codex`, ...), not the program; (2) Pi's rule matches its session file with `under("/")` and `flags = {}`, opencode keeps `--standalone`, fx's root is `~/.fx/sessions/v2`; (3) an untrusted record is kept and its pane comes back as a plain shell in the record's directory, while `already_tried` and `dir_gone` drop it; (4) the `confirmed` flag of `session.resume` and `session.prepare_resume` is removed, since no path asks the user any more; (5) a program missing at resume is refused when the host decides, as `program_not_found`, and its record is kept; (6) `check_program` trusts a record only when its program resolves in the recorded `PATH` to the owner's executable, or the owner is node, bun or python running it, so a wrapper's child or a shell script program is `program_differs`; the Linux desktop test therefore links a tool to `/bin/sh` and keeps its script under the rule's `under` directory; since TD-05 skips a `PATH` match inside the working directory whenever another exists, the Linux host benches `program_resume_launch` and `hook_program_resume` now keep their tools outside the pane's directory, where they used to sit and were resolved past (`true` came back as `/usr/bin/true`, and the wrapper and script `agy` cases read `program_in_dir`); (7) a rule's literal word cannot be empty, start with `-` or hold whitespace, so the exact-argv tests use none; (8) the catalog conversation path (a command built from hook session ids) stays until US-026; (9) a failed resume no longer shows a banner: the host logs it (`<program> comes back as a shell: <reason>`), and the shared-folder banner is gone too, such a pane skipping its restore; (10) typed resume is removed for every program, so a shell without integration gets nothing; (11) `paneflow resume records` reads the new host method `session.resume_records` (audience anyone, open gate; `crates/paneflow-api/tests/decision_table.txt` regenerated); (12) `src-app/src/terminal/view/program_resume_banner.rs` is renamed `program_resume_restart.rs`; (13) the fx Linux host test sets `HOME`, which the `under(~/...)` root reads. Outside the epic, left as found: `agent_launcher::tests::fx_is_offered_on_linux_and_macos_and_never_on_windows` and `launch_presets_follow_catalog_platforms_without_hiding_presentation` fail on Windows because `20f93ca1` lists Windows in Grok's descriptor, which this epic does not touch, while both tests still expect seven built-in agents there. Validation: Windows fmt, workspace clippy, nextest of the seven touched crates (1049 passed) and of `cmd_program_resume` (10), 174 targeted desktop tests (the two Grok tests above fail); WSL (Ubuntu 26.04) on a clone of `087024f3` plus the epic's files, fmt, workspace clippy, nextest of the host, resume, rules, config and agent-config crates (1055, the three bench failures fixed and their 40 tests rerun green), 156 targeted desktop tests, helper sizes; source hygiene and wall-clock checks. |
| 1.8 | 2026-12-10 | Arthur Jean | EP-004 reviewed and certified. One defect fixed, with a test that failed first in its intent: `paneflow resume records` printed the reported `cwd`, the program, the session and the rule raw, so a bidi control a program put in its OSC 7577 `cwd` (the parser refuses control characters, not U+202E) reached the terminal, the case Changelog 1.5 fixed for `paneflow-host session inspect`; each field now goes through `escape_for_display` (`cli::resume_cmd::tests::a_record_line_shows_reported_text_with_its_controls_disarmed`). Proof added: US-020's second criterion was proven only at the launcher's `program_of`; `cmd_program_resume::a_trusted_record_starts_from_its_program_path_when_the_launchers_own_path_lacks_it` now restores a record in a cmd pane whose `PATH` holds only the system folders and checks the program ran from the recorded `PATH`. Cleanup: `paneflow_config::schema::is_bare_program_name`, left without a caller once `trusted_programs` went, is removed with its test. US-021's on-screen criteria rest on the deleted banner code and the GPUI draw test `any_record_goes_to_the_host_and_the_pane_paints_no_resume_banner`; no agent-desktop screenshot was taken. Outside the epic, left as found: the two Grok tests named in 1.7 still fail on Windows. Validation on Windows: fmt, workspace clippy `-D warnings`, nextest of the seven touched crates (1053 passed), 383 targeted desktop tests (381 passed, the two Grok tests failed), source hygiene and wall-clock checks. The review changed no `cfg(unix)` code, so the WSL run of 1.7 stands. |
| 1.9 | 2026-12-10 | Arthur Jean | EP-005 implemented and handed off at `IN_REVIEW`, every story included. Claude Code and Codex are in hook mode: their descriptors declare `program_resume = "hook"` and a `[program_resume_hook]` table, the install and the worker refresh add a `SessionStart` group running `paneflow-resume program-resume <slug>` beside the user's own hooks, `failure_markers` is a retired key the catalog rejects by name, the captured `resume-failure.txt` files and screen fixtures are deleted, and the desktop no longer resumes a conversation from a hook IPC session id (only the empty-id observation records of Grok, fx and opencode until EP-006), with no failure banner, no duplicate banner and no screen polling; the hook ids still feed the sidebar's fork. Departures: (1) `PANEFLOW_AGENT_ARGV` holds the argv the user typed, before the shim's own additions (`--no-daemon` for Codex, `--session-id` for Claude); the reporter writes the rule's command, then every typed flag with its values whatever its action, and the host keeps, drops or refuses. (2) US-023 ran the real reporter instead of `paneflow-session-fixture`; the fixture gained a hook mode for the Windows integration test. (3) Windows transport: Claude Code starts its hooks with `CREATE_NO_WINDOW`, a hidden private console, so a report written to `CONOUT$` never reached the pane; the reporter calls `FreeConsole` and `AttachConsole(PANEFLOW_AI_PID)` before opening `CONOUT$`, the shim relay of US-023's last criterion (`attach_console_of` in `crates/paneflow-resume/src/report.rs`, red then green in `crates/paneflow-host/tests/hook_program_resume_windows.rs`). (4) Caller identity, decided by Arthur on 2026-12-10, departing from Changelog 1.10 of `tasks/prd-program-resume.md` ("a process in some other job is never walked"): `paneflow_peer::windows::classify` walks the parents of any process outside every pane job of the host, each started no later than its child, to a recorded pane leader. Cause: the Microsoft Store pwsh starts its children in no job, and Claude Code's Bun binary then creates a job of its own, so its report was refused (`OSC 7577 owner ... is not a process of the pane`); a process in another pane's job still belongs to that pane, and a process outside the leader's lineage is still refused. Test `a_child_in_a_job_of_its_own_is_found_through_its_parents_and_a_stranger_never_is` (red with `NotInPane` before the change, green after) replaces `a_process_in_another_job_or_outside_the_shell_lineage_is_never_walked_to_the_pane`. The same classification serves the IPC caller identity. (5) Codex's trust rule lists its flags, decided by Arthur on 2026-12-10, departing from TD-06 and R3: the 29 options of `codex --help` and `codex resume --help` 0.175.0 (fixtures `runtimes/codex/fixtures/help-0.175.0.txt` and `resume-help-0.175.0.txt`), `--no-daemon`, `--model`, `--profile`, `--enable`, `--disable`, `--oss`, `--local-provider`, `--search`, `--no-alt-screen` and `--strict-config` kept, `--config`, the image, sandbox, approval, directory and picker options dropped, `--remote`, `--remote-auth-token-env`, `--cloud`, `--env`, `--help` and `--version` refused (`resume_rules::tests::every_option_of_codex_0_175_0_has_its_action_and_its_help_value_count`, `a_codex_report_keeps_its_model_and_daemon_choice_and_drops_its_sandbox`, `a_codex_report_of_a_remote_or_cloud_session_is_refused`, `report::tests::a_codex_typed_with_a_model_and_a_sandbox_resumes_with_its_model_only`). The shim already adds `--no-daemon` to a Codex started in a pane since `9f7a95f4`, so its hooks run in the pane; the earlier reading that Codex reported only when the user typed `--no-daemon` was wrong (`a_codex_in_a_pane_runs_without_the_daemon_and_reports_only_what_the_user_typed`, Unix). (6) Codex's memories job runs the user's `SessionStart` hooks as a session of its own (`SessionSource::Internal(MemoryConsolidation)`, cwd `$CODEX_HOME/memories`, `codex-rs/memories/write/src/phase2.rs:315-320` and `codex-rs/core/src/hook_runtime.rs:166-183` in the Codex source), with no payload field that marks it: it replaced a pane's record once, and the resume then failed with `No saved session found`. `[program_resume_hook]` gains `ignored_cwds`, entries anchored at `~/` or `$NAME/`; Codex declares `["$CODEX_HOME/memories", "~/.codex/memories"]`, and the reporter writes nothing for a session whose cwd is at or inside one (`report::tests::a_session_codex_starts_in_its_memories_directory_writes_no_report`, red with a signed report while the descriptor lacked the entry, green after; `build_support::tests::ignored_hook_cwds_compile_when_anchored_and_are_rejected_otherwise`). (7) Defect found by the live pass and fixed, red then green: a pane whose host died while it followed ended with `host_replaced()`, carrying no resume candidate, and its Restart button never planned a resume; the follower now asks the new host for the session (`end_from_host`) and the Restart plans the record (`TerminalView::plan_user_restart`); tests `program_resume_restart::tests::restarting_a_pane_its_host_lost_while_it_ran_resumes_its_record` (failed before the fix) and `host_link::resume_tests::a_pane_following_its_host_when_the_host_dies_ends_with_its_record_to_resume` (passes on Linux). (8) `ResumeRequest { argv }` stays for Grok until EP-006, and `runtimes/README.md` is left to US-029. (9) Outside the epic: `host::resume_tests::session_inspect_shows_the_owner_facts...` (EP-003) sorts its keys, whose order depended on serde_json's `preserve_order` feature unification; three Unix tests that install Claude Code or Codex into a fake home (`cli_without_bridge`, `fx_cli`, `legacy_mcp_upgrade`) now place `paneflow-resume` beside the hook helper, as the real home does. Observed, not fixed: Codex fires `SessionStart` for a resume only when the first turn is submitted (`codex-rs/core/src/session/turn.rs:391`), so between a restore and that turn the pane holds only the previous generation's record, which the host lists untrusted (`program_differs` when its owner pid was reused); a second host loss before the user types brings Codex back as a plain shell. On Windows, Codex 0.175 does not submit a prompt typed through `paneflow send --submit` or `paneflow key enter` (paste-burst window and win32-input-mode, `codex-rs/tui/src/bottom_pane/paste_burst.rs:160-171`, `codex-rs/tui/src/tui/windows_console.rs:85-118`); a keyboard Enter does. `paneflow-serve::worker_fx_status::an_fx_row_survives_a_retitle_and_the_end_of_its_records` fails on Linux on `4db9491b` as well, before this epic. Live evidence (local, `tasks/rex-ep005/`, not tracked), tagged debug instance on Windows 11: in cmd panes, `claude --model opus "..."` recorded `claude --resume <id> --model opus`, `/clear` replaced it with the new session, and after `Stop-Process` of the host Claude came back through a desktop restart and through the pane's Restart; in Microsoft Store pwsh 7.7.1 panes with built-in rules only, `claude --model opus` and `codex` typed alone were both trusted (`trusted by claude-code`, `trusted by codex`), and after `Stop-Process` of the host and a desktop restart Claude answered `otter` and Codex `lynx`, the words they had been given; the resumed Codex's first turn reported a new trusted record. Validation after the last code change. Windows: `cargo fmt --check`; workspace clippy `--all-targets -D warnings`; nextest of paneflow-agent-config, paneflow-agent-integrations, paneflow-program-resume, paneflow-resume, paneflow-shim, paneflow-peer and paneflow-host, 993 passed; 88 targeted desktop tests (desktop code unchanged since); source hygiene and wall-clock checks. Ubuntu 26.04 under WSL, on a clone of `4db9491b` plus this diff: fmt, workspace clippy `-D warnings`, hygiene, wall-clock, 142 targeted desktop tests, the touched crates plus paneflow-ai-hook, paneflow-serve and paneflow-peer (1474 run, all pass after the three fake-home fixes except the fx test above), helper sizes (`paneflow-shim` 403,904 B, `paneflow-ai-hook` 372,480 B, `paneflow-resume` 485,504 B, all under their caps), and the `/dev/tty` probe. Not run: the identity suite of `scripts/sandbox-matrix.sh` (no KVM on this machine), whose code path is Linux and unchanged; the change in `crates/paneflow-peer` is Windows-only. |
| 1.10 | 2026-12-10 | Arthur Jean | EP-005 reviewed and certified. One defect fixed, with a test that failed first: once US-026 removed the conversation banner, the palette context set `conversation_notice` from the pending write request, so a pane asking for an agent write offered "Dismiss conversation notice" beside "Deny agent write", and both denied the write; the command, the `Needs::ConversationNotice` context and its field are removed, and "Dismiss" from the keyboard still denies a write through `dismiss_conversation_notice` (`command_palette::catalog::tests::the_palette_offers_no_resume_or_new_session_entry_only_the_write_actions`, red with the extra command listed, green after). The caller identity change of 1.9 (4) was rechecked: a process outside every pane job reaches a pane only through a parent chain whose start times never increase, ending on a recorded leader, so a reused parent pid stops the walk. US-023's third criterion stays deferred to EP-007, as Arthur accepted and as the Definition of Done (Windows) allows; the live criteria rest on the local evidence of 1.9 (`tasks/rex-ep005/`, not tracked), whose screenshots match it. Left open, not blocking: `runtimes/README.md` still documents `failure_markers` and the screen captures, left to US-029 as 1.9 (8) says. Outside the epic, left as found: the two Grok tests of 1.7 still fail on Windows. Not run: `scripts/sandbox-matrix.sh --suite identity` (no KVM on this machine); the `crates/paneflow-peer` change is `cfg(windows)` only, which that Linux suite does not compile, and its Windows test passes. Validation on Windows after the last change: `cargo fmt --check`; workspace clippy `--all-targets --locked -D warnings`; nextest `--profile ci` of paneflow-agent-config, paneflow-agent-integrations, paneflow-program-resume, paneflow-resume, paneflow-shim, paneflow-peer, paneflow-host and paneflow-serve (1299 tests, all pass once the workspace binaries are built for `cmd_program_resume` and `hook_program_resume_windows`); 152 targeted desktop tests (150 pass, the two Grok tests fail); source hygiene and wall-clock checks. The review changed no `cfg(unix)` code, so the WSL run of 1.9 stands. |
| 1.11 | 2026-12-10 | Arthur Jean | EP-006 implemented and handed off at `IN_REVIEW`. The host records a foreground program that matches a detect rule: the viewport scan hands the commands its foreground walk saw (`ForegroundCache::commands`) to `SessionHost::detect_foreground_programs` whenever the set of foreground commands changes, which admits the process as a pane owner, refuses it when a parent is of kind `other` or unknown, matches it with `resume_rules::detected`, and stores a record with `source: detected` (`Store::detect`), removed 2 s after its owner exits through the existing exit watch. `candidate()` prefers a reported record over any detected one, and a report from a detected owner replaces its detected record. A runtime descriptor declares its detect rule under `[resume.detect]`, generated as the built-in `<slug>.detect`; Grok's lists the 46 options of `grok --help` 1.0.106 and its 25 subcommands with the aliases `disk-usage` and `v`, and `run` is `["grok", "--continue"]`. The desktop's observation path is gone: `continues_by_observation`, `record_observed_conversation`, the empty-id `AgentSessionRef`, the conversation restore queue and its `RestorePhase` machinery, `TerminalEvent::ConversationReady` and `AgentDeclared`; an empty-id entry left in `session.json` is dropped on restore. Departures: (1) the host's `ResumeRequest { argv, cwd }` branch, which only the desktop's catalog conversation used, is removed with it, as 1.9 (8) planned; `ResumeRequest` carries only `record`, and a request without one is `invalid_command`. (2) The shared-folder restriction of TD-07 is a host refusal, `shared_folder`, judged at restore for a detected record whose rule runs fixed words when another session holds a detected record of the same rule in the same directory; it replaces the desktop's shared-folder plan. (3) `grok "prompt"` is not detected (`extra_argument`), as R3 states; only a Grok started with listed flags comes back. (4) Launch flags (`agents.*_bypass_permissions`) are appended to a reported command only, never to a detect rule's fixed `run`. (5) Detection runs when the set of foreground commands of a session changes, not on every 500 ms scan; a command already seen is not matched again. (6) `program_resume_records` lists `source` as `report` or `detected`; the manifest stores `detected` and omits the field for a reported record, so manifests written before EP-006 read as reported. (7) fx and opencode lose their observation resume too, as 1.9 announced; neither has a detect rule yet. Validation after the last code change. Windows: `cargo fmt --check`; workspace clippy `--all-targets --locked -D warnings`; nextest `--profile ci` of paneflow-agent-config, paneflow-program-resume, paneflow-resume, paneflow-host and paneflow-serve, 1148 passed, the five `detect_program_resume_windows` tests included; 277 targeted desktop tests, 275 pass and the two Grok tests of 1.7 still fail as before; source hygiene and wall-clock checks. Ubuntu 26.04 under WSL, on a clone of `7d906501` plus this diff: fmt, workspace clippy `-D warnings`, hygiene, wall-clock, 890 tests of the four host-side crates, 285 targeted desktop tests (`host_link::resume_tests` included), all pass; helper sizes `paneflow-shim` 403,904 B, `paneflow-ai-hook` 372,480 B, `paneflow-resume` 488,032 B, all under their caps. Not run: a live pass with the real Grok CLI, which EP-007 carries. |
| 1.12 | 2026-12-10 | Arthur Jean | EP-006 reviewed and certified. One defect fixed, with a test that failed first: a detected record refused with `shared_folder` stayed in its session, like every kept refusal, while its pane came back as a plain shell, so at the next host loss that pane offered `grok --continue` although it ran no Grok, and its stale record refused every later Grok in the folder as `shared_folder`. A restart refused with `shared_folder` now drops the record and the host keeps it in memory for the rest of its lifetime, so the other panes of the same restore still see it and are refused too, whatever their order (`detect_program_resume_windows::a_grok_pane_comes_back_once_the_pane_it_shared_a_folder_with_runs_no_grok`, red with the plain pane's stale `grok` record as its candidate, green after; `two_grok_panes_in_one_folder_both_come_back_as_plain_shells` still green). Left open, not blocking: (1) every other refusal that keeps a record (`program_not_found`, `resume_off`, `user_differs`, ...) also keeps it across the plain shell's generation, so a cause that later disappears resumes the program at a following host loss in a pane that no longer ran it; this is EP-004's record policy (1.7 (3)) and applies to reported records as well; (2) `RuntimeResume::continue_argv` has no production reader left once the desktop's observation path went (only catalog tests read it); Grok's detect rule `run` duplicates it, and US-029 can drop the key with the descriptor documentation; (3) a foreground command is matched once, when it first appears, so a detection that fails for a transient reason (owner facts unreadable during the read) is not retried while that process runs. Validation on Windows after the last change: `cargo fmt --check`; workspace clippy `--all-targets --locked -D warnings`; nextest `--profile ci` of paneflow-agent-config, paneflow-program-resume, paneflow-resume, paneflow-host and paneflow-serve, 1149 passed, the six `detect_program_resume_windows` tests included; 454 targeted desktop tests (`conversation`, `agent_resume`, `program_resume`, `host_link`, `agent_launcher`, `session`), 452 pass and the two Grok tests of 1.7 still fail, outside the epic; source hygiene and wall-clock checks. The fix is platform-neutral host code with no `cfg`, compiled and linted by the Windows run; the WSL run of 1.11 stands for the rest. |
| 1.13 | 2026-12-16 | Arthur Jean | Frozen. The remaining checks of EP-007 and EP-008 are superseded by `tasks/platform-validation/brief.md` and its `tasks.md`, which group every PRD's remaining proofs by machine. The status file is removed. |

## Problem Statement

Paneflow implements both Superlogical protocols: OSC 7501 (program status) and OSC 7577 (program resume). Their philosophy, stated by Rex, is that the program that knows its state reports it, through the terminal stream, and the terminal presents it and keeps the last word. Heuristics (title parsing, screen matching, program-specific plugins) are what the protocols replace (R1, R2). Rex goes further on resume: it "doesn't trust a program's report", and explicit rules decide what restarts (R3).

The audits found that parsing and verification conform, but the layers around them still guess, read the screen, use side channels and trust by name:

1. **Resume reads the screen.** After a conversation resumes, the desktop polls the pane text for each runtime's `failure_markers` for 15 s, and counts a non-zero exit before any state change as a failure (`src-app/src/terminal/view/conversation.rs:15`, `:276-305`).
2. **Resume trusts by name.** A non-agent record resumes on its own when `mode` is `auto` (any program, any flags) or when its bare `argv[0]` is in `trusted_programs`, whatever its flags (`src-app/src/terminal/program_resume.rs:171-214`, `crates/paneflow-config/src/schema/program_resume.rs:108-113`). Agent records match exact `native_argv` templates. None of Rex's checks exist: no flag keep, drop or refuse, no directory allow-list, no excluded subcommands, no check that the running process is the program the command starts, no check that it is wrapped (R3).
3. **Resume guesses from process names.** A hook-less runtime with `continue_argv` (Grok today) is recognized by its executable name or through wrappers (`node`, `bun`, `python`, `sh -c`, `env`, `npx`), recorded with an empty id, and restored with `continue_argv` plus the launch flags from the config, dropping every flag the user typed (`crates/paneflow-host/src/runtime_observer.rs:247-297`, `src-app/src/agent_resume.rs:47-104`).
4. **Resume travels outside the pty for Claude Code and Codex.** Their session ids arrive through the hook IPC (`ai.session_start`, `src-app/src/app/conversation_restore.rs:165-171`) and Paneflow builds the command from its catalog: the approach R2 names, custom APIs outside the terminal pty, as the one it replaces.
5. **Resume builds shell text and retries.** The typed fallback and the "New session" button type a rendered shell command (`conversation.rs:153-166, 819-823, 1015-1017`); an unsettled record offers "Try again?" (`program_resume.rs:190, 318`). R2 forbids shell source text and asks not to retry.
6. **Resume ignores the program's own `PATH`.** The launcher searches its own `PATH` (the shell's, after its startup files), uses a fixed extension list on Windows instead of `PATHEXT`, and only checks that an absolute `argv[0]` exists (`crates/paneflow-resume/src/launcher.rs:150-218`). Rex looks bare names up in the `PATH` the program was started with (R3).
7. **Status presentation departs in places.** A queue overflow clears every record, `done` and `error` included (`crates/paneflow-host/src/runtime.rs:1468-1477`); the worker publishes a `Busy` state the host never published when a turn ended between two 500 ms scans (`crates/paneflow-serve/src/state.rs:903-910`); the sidebar turns `done` into Idle once seen while the host still holds `done` (`src-app/src/app/sidebar/agents.rs:18-30`); OSC 9;4 progress comes back after a prompt clears the records, without a full reset (`src-app/src/pane.rs:2786-2805`); invisible-formatting stripping misses U+061C, U+FEFF and U+2060 to U+2064 (`src-app/src/app/declared_status.rs:106-115`); only the program path rate-limits notifications (`declared_status.rs:13`); hook text (`last_result`, the hook message, the active tool) fills rows and notifications where the record's `msg` belongs (`crates/paneflow-serve/src/state.rs:1028-1040`, `src-app/src/app/host_agents.rs:355-365`); and a title prefix confirms an agent's identity (`crates/paneflow-host/src/viewport_scan.rs:112-130`).
8. **Several OSC 7577 rules are not met to the letter.** Paths are judged with the host OS's rules instead of R2's (`crates/paneflow-program-resume/src/parse.rs:283-291`); WSL panes get no token although every pty's first process must (`crates/paneflow-host/src/program_resume.rs:37-42`); a root or elevated host accepts reports without an opt-in; removals ignore the owner's start time (`crates/paneflow-program-resume/src/store.rs:516-519, 561-565`); records carry no user; record changes wait up to 250 ms before reaching disk (`crates/paneflow-host/src/persistence.rs:692`).

Every Paneflow user is affected, because every pane runs under these rules, and agent users most, since agents are the programs that report.

**Why now:** Arthur asked to follow Rex's approach and philosophy to the letter. OSC 7577 is at revision 0.6 (2026-12-01), past the 0.5 that `tasks/prd-program-resume.md` was written against, and Rex now publishes its rule model (R3, R5). Claude Code reports OSC 7501 itself from 2.1.295, as do Antigravity 1.5.25, fx 0.0.14 and OpenCode 2.1.0 (`src-app/src/app/sidebar/agents_section.rs:1672-1684`), so hook text is no longer needed to present a turn. And the observation path just grew: Grok's resume (US-002 of `tasks/prd-grok-integration.md`) is the newest program restored by name.

## Overview

Paneflow keeps its architecture (the host is the terminal, a pure crate holds the protocol logic, a launcher runs every resume) and removes every guess around it.

**One boundary (TD-01).** The two protocols own two things: the state a program is in, and the command that brings it back. Only reports that travel in the pane's terminal stream decide either. The hook IPC keeps what the protocols do not cover, naming the agent in a pane and feeding the usage ledger, and never decides a state, a message, a notification or a resume. The terminal's own machinery (the launcher's attempt reports, typed input settling an attempt, a user's restart) is not a program report and stays.

**Status to the letter (EP-001, TD-08, TD-10).** A suite drives the real libghostty with R1's limit cases and the host drops whatever the engine lets through. Reports are applied without a budget that can drop them, so `done` and `error` survive any flood. The host counts `done` and `error` reports and the worker notifies on the count instead of inventing a state. One acknowledgement rule holds everywhere: the record shown is the host's record until the host drops it; seeing a row clears only its unread emphasis. OSC 9;4 stops after the first OSC 7501 report until a full reset. Unicode format characters are stripped from displayed text. One 10 s limiter covers every notification a record causes. Rows and notifications show record fields only, and no title confirms an identity.

**Rules decide every resume (EP-002 to EP-004, TD-02 to TD-05).** The pure crate gains Rex's rule model: command words with the matchers `uuid`, `id`, `name`, `under(dir)` and `any`, plus `prefix`; flags kept, dropped or refused, with `none`, `1`, `optional` or `many` values; excluded subcommands; a directory allow-list; and `detect` rules with a fixed `run` command. Built-in rules live in the runtime descriptors and replace `native_argv`. User rules live in `terminal.program_resume.rules` and combine by name as Rex's do. The host records, for each owner, the facts the checks need, evaluates the chosen record at restore, resolves the program in the recorded `PATH`, and hands the launcher an absolute `program_path` with the rebuilt command. A record no rule trusts comes back as a plain shell in its directory, as in Rex: no offer banner, no "Try again?", no typed command (TD-03). `paneflow resume records` lists each record with Rex's fields and reasons, and `paneflow resume rules` checks the configuration without a host, like `rex config check`.

**Agents report through the pty (EP-005, TD-06).** Claude Code and Codex move to the hook mode Antigravity already uses: their `SessionStart` hook runs `paneflow-resume`, which writes a signed OSC 7577 report to the pane's terminal. The report is the rule's command with the session id followed by every flag the user typed, so the host's rule decides what is kept, dropped or refused. A validation story first proves that both agents' hooks reach the terminal on Windows and Linux. The host-loss conversation path (session ids from the hook IPC, failure markers, typed commands, conversation banners) is removed; the sessions sidebar keeps its open and fork actions, which a user starts.

**Detect rules replace observation (EP-006, TD-07).** The host records, while it runs, a foreground program that matches a `detect` rule word for word with only listed flags and no wrapper. A reporting program always wins. Grok gets a built-in detect rule whose `run` is `grok --continue`.

**Letter fixes (EP-003, TD-09).** Bare names and absolute paths follow R2 on every OS. A WSL pane's first process gets its token, never forwarded through `WSLENV`. A root or elevated host sets no token without an opt-in. Owners are keyed by pid and start time. Records carry their user and resume only as that user. Every record change is written before the next report is processed.

**Validation.** Code and its Windows proofs are done on Windows 11; `cfg(unix)` code is linted and its Linux tests run in WSL. EP-007 validates live on Arthur's Fedora machine. Every visual pass is run by the implementing agent itself, never handed to Arthur: the stories whose criteria are seen on screen (US-004 to US-008, US-021, US-023, US-030) are checked with the `agent-desktop` skill, which reads the window's accessibility tree, clicks, types and takes screenshots, on a tagged debug instance (`scripts/dev.sh --tag <name>`, `dev.ps1 -Tag <name>`) and never on the installed app. The agent targets the window of the PID it started, brings it to the front and checks it before any input, and stops the instance through its home's `stop` commands. A screenshot of each visual criterion goes into the story's local evidence. EP-008 brings every CI leg to green on the pushed branch: the macOS owner-fact readers cannot build on Windows, so the macOS CI leg is their proof, and no story needs a real Mac.

**Documents this PRD departs from.** `tasks/prd-program-resume.md` TD-10 (failure markers), TD-11 (`ask`, `auto`, `trusted_programs`), TD-12 (`native_argv`), TD-13 (catalog conversations and their banners) and its Non-Goal "Paneflow as an OSC 7577 emitter"; `runtimes/README.md` (`title_prefix`, `failure_markers`, `native_argv`, the observation paragraph); `tasks/prd-grok-integration.md` US-002 (observation); `tasks/prd-fx-integration.md` (`title_prefix`); `tasks/prd-antigravity-integration.md` and `tasks/prd-opencode-integration.md` (`native_argv`, offer banners). US-029 adds a pointer to this PRD in each of their changelogs.

## Non-Goals

- **Agent identity from hooks, and the usage ledger.** The hook IPC still names the agent in a pane (`state.rs:464-473`) and feeds `TurnSignal` (`state.rs:686-707`). Neither protocol defines identity or usage (TD-01).
- **Programs inside WSL reporting or resuming.** The token stops at `wsl.exe` (TD-09 b), so a Linux program in a WSL pane never reports, and its pane comes back as a shell.
- **Resuming a record whose owner is the pane's first process.** R2 makes resumption a hint whose timing is the terminal's choice, Paneflow always starts a shell first, and no evidence shows the case occurs. The refusal stays (`crates/paneflow-host/src/host/resume.rs:301-302`).
- **OSC 7 as a working directory source.** R2 requires an opt-in, and Paneflow offers none.
- **Lua configuration.** Rex rules live in `init.lua` (R5); Paneflow keeps `paneflow.json` with the same model (TD-02).
- **An action that writes a rule from the UI**, such as "Always resume nvim like this" (Q1).
- **Windows ACLs on the manifest and the handoff file**, owned by US-028 of `tasks/prd-program-resume.md`.
- **Detect rules for runtimes without a verified continue command**: Gemini, Amp, Copilot, Factory, Hermes, Muse and OpenClaw have no `continue_argv`.
- **Restoring the environment or a development shell**, which R4 does not restore either.
- **The reply terminator of the OSC 7501 query**, which R1 does not tie to the query's.
- **The sessions sidebar's open and fork actions** (`src-app/src/app/sessions_sidebar.rs:961-963`): launches a user starts, not resumes.
- **Changes to libghostty**: the host handles what the engine does (TD-10).
- **User documentation on paneflow.dev**, written in the site repository after this PRD.

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, mandatory before every commit and push
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints, on the Windows host and on Linux in WSL, because only the Windows leg lints `cfg(windows)` code and only Linux lints `cfg(unix)` code
- `cargo nextest run --workspace --locked --profile ci` - the CI test runner, locally on the crates a story touches, and in full in EP-007 and EP-008
- `bash scripts/check-source-hygiene.sh` - no comment in Rust, shell or PowerShell, nothing after a test module (R6.1, R6.3)
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in a test (R2.3, R7.2)
- `bash scripts/check-helper-sizes.sh` - after nextest on Linux x86_64 in WSL, for every story that changes `paneflow-shim`, `paneflow-resume`, a runtime descriptor or the generated runtime catalog, which the helpers embed
- `bash scripts/sandbox-matrix.sh --suite identity` - only when a story changes `crates/paneflow-peer/**` or `crates/paneflow-host/src/peer.rs`
- `cargo deny check advisories licenses sources` - only when a story changes `Cargo.lock`

## Research Findings

| # | Finding | Source | Shapes |
|---|---------|--------|--------|
| R1 | OSC 7501 revision 0.4 (2026-10-10). A report over a limit, with bad base64 or with a control character is discarded whole. Limits: sequence 4096 B, key 16 B, `msg` 2732 B encoded and 2048 decoded, `title` 256 and 192, `app` 32, `id` 128 B in segments of 32 B over 8 levels, 256 records (64 at least) with least-recently-updated eviction. Each report replaces its record; an invalid id is ignored; the last repeated key wins; unknown keys are ignored. States idle, working, done, blocked, error, clear. On process exit or a new prompt the terminal MUST drop working and blocked; done and error survive, and "the terminal decides when to stop showing them". The terminal MAY map OSC 9;4 to the root record and SHOULD stop once it has an OSC 7501 report, "until the next full reset". The terminal MUST NOT read meaning into `msg`, SHOULD disarm bidi and invisible formatting, and SHOULD rate-limit what a record causes outside the terminal. The query reply's terminator is not tied to the query's. Title parsing, screen matching and program-specific plugins are what the protocol replaces. | [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status), read 2026-12-10 | TD-08, TD-10 |
| R2 | OSC 7577 revision 0.6 (2026-12-01). `argv[0]` is a bare name (no `/`, `\` or drive letter, not starting with `-`) or an absolute path; on Windows `\code`, `/code`, `C:code` and `/C:/...` are not absolute. The token goes to the first process of each pty; a multiplexer "sets its own token for each pane"; a terminal "MUST NOT pass on a token from its own environment"; a program "SHOULD NOT forward the token off the machine", and forwarding it over ssh or into a container lets programs there register commands that run on the local machine. A root or elevated terminal "SHOULD NOT accept reports without an explicit opt-in". Records are saved on every change and resume as the user they ran as. Restore runs in the user's shell after its startup files, passes each element as one argument, never builds shell source text, and does not retry a failed resume. The terminal "MAY confirm" commands and "MAY resume without asking only" those on a trust list. The specification contrasts itself with process detection and with custom APIs outside the pty. | [Program Resume Protocol](https://www.superlogical.com/rex/docs/build/program-resume), read 2026-12-10 | TD-01, TD-03, TD-09 |
| R3 | Rex resume rules. A rule has `command`, `flags`, `dir`, `except`, `detect` and `run`. Matchers: `uuid`; `id` ("1 to 128 letters, digits and underscores"); `name` (examples `my-proj`, `1234.tty.host`, `deploy/web`, no character set given); `under(dir)` ("an absolute path inside dir, but not dir itself", compared as text, rechecked after symlinks); `any` (one non-empty argument not starting with `-`, detect only); `prefix` on `uuid`, `id` and `name`. Flags: `keep`, `drop`, `refuse` (`false` = refuse); values `none`, `1` (next argument even if it starts with `-`), `optional` (next unless it starts with `-`), `many` (up to the next `-` argument); `--name=value` carries its value. "A program started with a flag the rule doesn't list is not resumed." `except` applies to the first plain argument and requires `flags`. `dir` allows subdirectories; on Windows it ignores case and treats `/` as `\`. `run` is fixed words: "Nothing from the command line is added to it". Detect: foreground only, "Only flags the rule lists may come before, between or after its words". Untrusted reasons: `no_rule`, `program_differs`, `program_not_found`, `program_in_dir`, `wrapped` ("runs under something other than a shell, such as a sandbox"), `flag_not_listed`, `flag_value`, `word_excepted`, `flags_differ`, `extra_argument`, `dir_not_allowed`, `launch_unreadable`, `config_incomplete` (the configuration failed before it finished loading). No setting trusts every report; an untrusted record comes back "as a plain shell, in the same directory". Built-ins: `claude` (`claude --resume <uuid>`, 44 flags kept, 12 dropped, `--print` and unlisted flags refused, `except` includes `mcp`, `ultrareview`, `attach`, `agents`) and `codex` (`codex resume <uuid>`, no flags). | [Resume rules](https://www.superlogical.com/rex/docs/customize/resume-rules.md), read 2026-12-10 | TD-02 to TD-07 |
| R4 | Rex session restore: a report plus a trust rule, a detect rule, otherwise a shell in the saved directory; a reporting program always wins; `sudo` or a wrapper means no resume; no environment or development shell is restored; an already-tried record is never resumed twice. `program_resume_records` shows `owner` (pid, name), `program`, `program_path`, `cwd`, `reported_at`, `chosen`, `trusted`, `rule`, `command` (only the program name for an untrusted record a rule names), `reported_command`, `untrusted_reason`, `source` (`detected`). Logs name the program, never the command. "Rex's hook reports the session" of Claude Code. | [Session restore](https://www.superlogical.com/rex/docs/features/session-restore.md), read 2026-12-10 | TD-03, TD-05, TD-06 |
| R5 | Rex rules live in `init.lua`; a new name adds a rule, a built-in name is changed in place, a rule set in full replaces the built-in, `false` removes it, `resume.defaults = false` turns built-ins off. `rex config check` lists the rules in force and what the file changed, warns with a line number, ignores a bad rule, and exits 1 on an error. | [Config](https://www.superlogical.com/rex/docs/customize/config.md), read 2026-12-10 | TD-02, US-022 |
| R6 | `rex skill setup` installs a skill and a hook (`~/.claude/settings.json`, `~/.codex/hooks.json`); the page does not say which channel the hook reports through. | [Agent skill](https://www.superlogical.com/rex/docs/automate/agent-skill.md), read 2026-12-10 | TD-06, A1 |
| R7 | Rex positions the program as the source of its state and the terminal as its presenter. | [What is Rex](https://www.superlogical.com/rex/docs/what-is-rex), read 2026-12-10 | Problem Statement |
| R8 | Claude Code 2.1.341 has 67 options and 19 subcommands (`claude --help`, run on the Windows machine on 2026-12-10). | Local probe | TD-06, US-018 |

Rex is the reference for every decision below, and its pages change: OSC 7577 went from revision 0.5, which `tasks/prd-program-resume.md` cites, to 0.6. Before implementing a story that rests on R1 to R6, re-read the cited page with the `chrome-browser` skill (Claude in Chrome), or a plain fetch for an agent without it. When the revision, the date or a quoted rule differs from what is cited here, record the change in the Changelog and in the TD it affects before writing code.

Code facts come from three read-only audits of `205d295d`, each tied to a file and line; the load-bearing ones were reread directly. Not verified: how the pinned libghostty enforces R1 (US-001), Windows argument quoting for `.cmd` targets (A10), and whether Claude Code and Codex hooks reach the terminal (US-023).

## Technical Decisions

**TD-01: the pty is the only channel that decides a state or a resume.** Options: (a) keep every side channel; (b) remove the hook IPC; (c) the pty decides the protocols' domains and the IPC keeps the rest. Chosen: (c). R1 and R2 reject program-specific plugins and custom APIs for status and resume, but define neither identity nor usage, and the usage ledger needs the transcript path the hook sends (`state.rs:686-707`). The hook IPC no longer reaches turn status, row text, notification text or resume. Terminal-internal calls are not program reports: `session.resume_attempt` comes from Paneflow's launcher, authenticated by peer identity and the attempt id (`crates/paneflow-host/src/server.rs:814-885`), and typed input settling an attempt or a user's restart is the terminal acting on its own records.

**TD-02: Rex's rule model in JSON and TOML.** Options: Lua as Rex (R5), or Paneflow's JSON config. Chosen: JSON for user rules and TOML for descriptors, because `paneflow.json` is Paneflow's only configuration and descriptors are TOML. A `rules` module in `crates/paneflow-program-resume` (pure, I/O-free) holds the model and its evaluation. A rule:

```json
{
  "command": ["claude", "--resume", {"match": "uuid"}],
  "flags": {"--model": {"action": "keep", "values": 1}, "--continue": "drop", "--print": "refuse"},
  "except": ["mcp", "agents"],
  "dir": ["~/code"],
  "detect": false,
  "run": ["grok", "--continue"]
}
```

A flag maps to `"keep"`, `"drop"`, `"refuse"`, `false` (refuse) or an object with `action` (default `keep`), `values` (`"none"` by default, `1`, `"optional"`, `"many"`) and `aliases` (other spellings, such as `-c` for `--continue`). Matchers are `{"match": "uuid" | "id" | "name" | "any"}` or `{"match": "under", "dir": "<dir>"}`, with an optional `"prefix"` on `uuid`, `id` and `name`. `uuid` accepts the 8-4-4-4-12 hexadecimal form in either case. `id` is R3's. `name` accepts 1 to 128 bytes of ASCII letters, digits, `.`, `_`, `-` and `/`, not starting with `-` or `/`, with no `..` component (A8). `any` and `run` are valid only with `detect: true`, and `except` only with `flags` (R3). `~` is the home of the user the host runs as. R3 names no reason for a refused flag, so Paneflow reports `flag_refused`. Built-in rules come from the descriptors: `[[resume.trust]]` tables named `<runtime id>`, `<runtime id>.2` and so on, and one optional `[resume.detect]` named `<runtime id>.detect`. User rules live in `terminal.program_resume.rules`, keyed by name. Combination follows R5 as JSON can express it: a new name adds a rule; an object under a built-in name changes it key by key and flag by flag; `false` removes it; `terminal.program_resume.defaults: false` drops every built-in; `agents.restore_conversations: false` (`crates/paneflow-config/src/schema/agent_panel.rs:49,61-62`) drops the built-in rules of agent runtimes. An invalid rule is ignored with a warning naming its JSON path, and the others apply. A `paneflow.json` that does not parse leaves no rule in force and every record untrusted with `config_incomplete`, R3's reason for a configuration that did not finish loading. Departure from Rex: the syntax, and a rule "set in full" is written as `false` plus a new name.

**TD-03: an untrusted record comes back as a plain shell.** Options: (a) keep the offer banner, which R2 allows ("MAY confirm"); (b) Rex's plain shell in the saved directory. Chosen: (b). Arthur asked for Rex to the letter; R3 says Rex does not trust a report and has no prompt; and a one-click offer asks the user to approve a command a program chose. The resume offer, unsettled ("Try again?"), blocked, shared-folder and "Resume failed" banners go, with the typed fallback, the "New session" button and the typed launcher path for a live shell (`src-app/src/terminal/program_resume.rs:431-452`); the banner frame stays for write approvals (`src-app/src/app/write_approvals.rs`). A record already tried is dropped, never retried (R2, R4). `terminal.program_resume.mode` becomes `on` (default) or `off`; `ask` and `auto` are read as `on` with a warning that untrusted commands no longer run, and `trusted_programs` is ignored with a warning naming `terminal.program_resume.rules`. The key has no published documentation (`schemas/paneflow.schema.json` holds no `program_resume`; Changelog 1.3 of `tasks/prd-program-resume.md`), so few configurations depend on it. This decision rests on the thinnest evidence (Q1).

**TD-04: the host records the owner's facts at admission.** Options: (a) read them at restore, when the owner is gone; (b) ask programs to report them, which R2 has no key for; (c) read them when the report is accepted. Chosen: (c). Stored per record: executable path, the environment's `PATH` and, on Windows, `PATHEXT`, the OS-read working directory, the user (uid, or token user SID), and the kind of each parent up to the pane shell. Kinds: `shell` (by executable stem, case-insensitive on Windows: `sh`, `bash`, `zsh`, `fish`, `dash`, `ksh`, `mksh`, `tcsh`, `csh`, `nu`, `xonsh`, `elvish`, `pwsh`, `powershell`, `cmd`), `paneflow` (the shim, the launcher), and `other` (anything else: `sudo`, `env`, `npx`, `tmux`, `ssh`, sandboxes) (A11). Readers: Linux `/proc/<pid>/exe`, `environ`, `cwd`; macOS `proc_pidpath`, the environment block of `KERN_PROCARGS2` (`crates/paneflow-host/src/process.rs:945-958` parses its argv), `PROC_PIDVNODEPATHINFO`; Windows `QueryFullProcessImageNameW` and the `Environment` and `CurrentDirectory` fields of the process parameters, read with the `NtQueryInformationProcess` and `ReadProcessMemory` path that reads the command line today (`process.rs:1015-1030`). A fact that cannot be read is stored as unreadable and yields `launch_unreadable`. Windows owners gain an OS-read working directory, which they lack today (`crates/paneflow-host/src/program_resume.rs:371`).

**TD-05: the host evaluates rules at restore and hands the launcher a resolved path.** Options: (a) the desktop decides, as `restore_state_for` does today, without the owner facts; (b) the host decides, holding the facts and the config and outliving the desktop. Chosen: (b), and the host, not the launcher, resolves the program, because R4's listing shows `program_path`, the file a restart runs. At restore the host loads the rules, evaluates the chosen record (reported first, then detected, R4), and computes `program_path`: an absolute `argv[0]` as is; a bare name searched in the recorded `PATH`, absolute entries only, never the working directory, with the recorded `PATHEXT` on Windows or `.COM;.EXE;.BAT;.CMD` when it is absent (the launcher's list today, `launcher.rs:190-199`). Checks: `program_not_found`; `program_in_dir` when every match lies inside the working directory; `program_differs` when `program_path` is not the recorded executable or, for an interpreter (`node`, `bun`, `python*`, the observer's list at `runtime_observer.rs:247-297`), when its script argument is not `program_path`; `wrapped` when a parent between the owner and the pane shell is of kind `other`. A Paneflow shim is a terminal component: a resolution that reaches the shim runs the shim and is compared through the shim's own resolution of its runtime (`crates/paneflow-resume/src/report.rs:218-222` already finds the owner below the shim). The rebuilt command is the rule's words, then the kept flags with their values in typed order; dropped flags are left out. For agent runtimes the host then appends the launch flags Paneflow's own config defines (`agent_launcher.rs:170-177`): a report cannot raise privileges, the user's config can. The handoff carries `program_path` and the rebuilt argv; the launcher executes `program_path` (Unix `exec` with `argv[0]` as rebuilt, Windows spawn through `std::process::Command`, A10) and no longer searches `PATH`.

**TD-06: Claude Code and Codex report through the pty in Antigravity's hook mode.** Options: (a) keep the hook IPC for session ids; (b) the hook writes OSC 7577 to the terminal; (c) a detect rule with `--continue`. Chosen: (b), as Antigravity does today (`runtimes/antigravity/runtime.toml:27-38`, `crates/paneflow-resume/src/report.rs`). R4 says Rex's hook reports Claude Code's session and R6 does not name its channel; the pty is the channel R2 asks for. Both descriptors get `program_resume = "hook"` and a `[program_resume_hook]` table for `SessionStart` with `session_id_field = "session_id"`. The reporter writes the runtime's first trust rule's `command` with the session id, followed by every flag of the agent's own argv in typed order, each with the values its rule entry gives it, and an unlisted flag alone; plain arguments (the prompt, a subcommand) are left out. The host's rule then keeps, drops or refuses, so a flag the rule does not list makes the record untrusted, as R3 requires. The reporter reads the argv from `PANEFLOW_AGENT_ARGV`, which the shim sets to the unpadded base64url of the NUL-joined argv it starts the agent with: no OS read of another process, and nothing secret, since the process list shows the same argv. The shim keeps `OSC7577_TOKEN` for these runtimes, as for every `program_resume` runtime (`crates/paneflow-shim/src/exec.rs:33-35`); their tools inherit it, a case R2 leaves open ("fewer rights"). Rules bound the damage, and the `claude-code` rule drops every flag that could widen what a session may do or run, unlike Rex's 44 kept flags (R3):

| Action | Claude Code 2.1.341 options (R8) |
|--------|----------------------------------|
| keep | `--model`, `--fallback-model`, `--effort`, `--agent`, `-n`/`--name`, `--autocompact`, `--ax-screen-reader`, `--brief`, `--verbose`, `--chrome`, `--no-chrome`, `--ide`, `--prompt-suggestions`, `--disable-slash-commands`, `--restricted`, `--safe-mode`, `--strict-mcp-config`, `--disallowed-tools`/`--disallowedTools`, `--exclude-dynamic-system-prompt-sections` |
| drop | `-c`/`--continue`, `-r`/`--resume`, `--session-id`, `--fork-session`, `--from-pr`, `--cloud`, `--desktop`, `--bg`/`--background`, `--teleport`, `--remote-control`, `--remote-control-session-name-prefix`, `-w`/`--worktree`, `--tmux`, `--file`, `--dangerously-skip-permissions`, `--allow-dangerously-skip-permissions`, `--permission-mode`, `--permission-prompts`, `--add-dir`, `--allowed-tools`/`--allowedTools`, `--tools`, `--agents`, `--mcp-config`, `--plugin-dir`, `--plugin-url`, `--settings`, `--setting-sources`, `--system-prompt`, `--system-prompt-snapshot`, `--append-system-prompt`, `--betas`, `--bare`, `-d`/`--debug`, `--debug-file`, `--environment`, `--max-budget-usd`, `--allow-account-switch`, `--json-schema`, `--forward-subagent-text`, `--include-hook-events`, `--include-partial-messages`, `--replay-user-messages`, `--input-format`, `--output-format` |
| refuse | `-p`/`--print`, `--no-session-persistence` (no saved session to resume), `-h`/`--help`, `-v`/`--version` |

Each option's `values` follows its `--help` signature: `<x>` is `1`, `<x...>` is `many`, `[x]` is `optional`, nothing is `none`. `except` lists the 19 subcommands. `codex`'s rule is `codex -c check_for_update_on_startup=false resume {uuid}` with no flags: Rex's command (R3) plus the two words the catalog's `session_argv` already passes (`runtimes/codex/runtime.toml:30`), fixed words that widen nothing. (Amended 2026-12-10, Changelog 1.9: Codex's rule lists its flags, unlike Rex's, because every flag typed to a rule with no flag table makes the record `flags_differ`.) If US-023 shows a hook cannot open the terminal on a platform, the reporter hands its signed report to the shim, which starts the agent as its child, holds the pty and writes it; US-023 records the choice in the changelog.

**TD-07: detect rules replace observation, recorded by the host while it runs.** Options: (a) keep the desktop's observation (today); (b) drop detection, and Grok loses its resume; (c) the host records detect matches. Chosen: (c). On each foreground observation (`runtime_observer.rs:461-490`), the host matches the foreground job's argv against the detect rules; a match is persisted as a record with `source: detected`, its argv, OS working directory and owner facts, and removed 2 s after its process exits, like a reported record (TD-06 of `tasks/prd-program-resume.md`). Matching follows R3: words exactly, only listed flags before, between or after them, `--flag=value` accepted, `except` on the first plain argument, any other argument is `extra_argument`; an interpreter counts only in the TD-05 form; a parent of kind `other` makes it `wrapped`. Restore runs `run` exactly, resolved as in TD-05. Paneflow adds one restriction Rex does not state: when two panes match one detect rule in one directory and `run` holds no session argument, neither resumes, because `--continue` opens the directory's latest conversation in both, the case the shared-folder banner covers today (`src-app/src/app/conversation_restore.rs:225-228`).

**TD-08: status presentation follows the record.** (a) Options for the flood: enlarge the 256 KiB pending budget (`crates/paneflow-terminal-ghostty/src/callbacks.rs:17`), or apply reports to the record store in stream order with no budget that can drop them. Chosen: the latter; if the callback cannot own the store (A5), an overflow drops only working, blocked and idle records. (b) Options for turns: push every transition to the worker, or count. Chosen: the host counts accepted `done` and `error` reports per record, extending the turn counter (`crates/paneflow-host/src/program_status.rs:82-88`); the worker notifies once per counted report and publishes no state the host did not publish, so `pass_through_missed_turn` goes. A `blocked` record replaced before the next 500 ms scan (`viewport_scan.rs:15`) raises nothing, because the record no longer says blocked and R1 presents the current record. (c) The displayed state is the host's record; seeing a row clears only its unread emphasis; the host's typed-key acknowledgement (`runtime.rs:1580`) is the one rule that drops done and error, and the desktop's acknowledgement by sight (`declared_status.rs:273-282`) goes. Superseded by TD-09 of `tasks/prd-rex-pane-info.md`: the typed-key acknowledgement goes too, because Rex's server has no such rule, and the desktop's seen receipts decide when done and error stop calling for attention. (d) The host latches "OSC 7501 seen" per terminal, cleared only by RIS; while set, OSC 9;4 shows nothing. (e) Every character of Unicode's general category Cf is stripped from displayed `msg`, `title` and `app`. (f) One limiter, 10 s per pane and per kind (the program path's interval, `declared_status.rs:13`), covers every notification a record causes; the kinds are Finished (`done`), Needs input (`blocked`) and Errored (`error`). (g) Row text and notification bodies come from `msg`, else from the per-state wording (`declared_status.rs:19-24`), never from hook `last_result`, message or tool. (h) `detection.title_prefix` goes; a contested alias requires `status_app`, which reads only the record's declared `app` (`viewport_scan.rs:117-127`).

**TD-09: OSC 7577 letter fixes.** (a) A bare name has no `/`, `\` or drive letter on every OS; absolute is `/` on Unix and a drive letter with a separator or a UNC path on Windows (R2). (b) Options for WSL: no token (today, breaks R2's MUST), forward through `WSLENV` (programs in the Linux VM could register commands, which R2 warns against for a container, and the host cannot validate Linux pids), or the token on `wsl.exe` only. Chosen: the last; any `OSC7577_TOKEN` entry in the inherited `WSLENV` is removed. (c) A host whose effective uid is 0, or whose Windows token is elevated (`TokenElevation`), sets no token and resumes nothing unless `terminal.program_resume.accept_elevated` is `true` (R2's opt-in). (d) Record replacement and removal key on pid and start time. (e) Each record stores its owner's user; a record of another user is never resumed and is listed with `user_differs`. (f) A record change is written with the manifest's durable atomic write (`write_atomically_with(.., durable: true)`, `crates/paneflow-host/src/manifest.rs:232-301`, which calls `sync_all`) on the session thread, before the next report is processed; other metadata keeps the 250 ms coalescing. (g) The 24 KiB store eviction (`crates/paneflow-host/src/program_resume.rs:231-245`) and an unreadable start time (`runtime.rs:1251,1486`) each log one line naming the program, never the command (R4).

**TD-10: libghostty's OSC 7501 handling is tested, not assumed.** Options: trust the engine; parse the raw sequence again in the host; test the engine and drop in the callback. Chosen: the last, since the engine parses OSC 7501 natively (`native/libghostty/prebuilt/*/include/ghostty/vt/terminal.h:1306`) and `native/**` is not modified. For every case the engine accepts against R1, the host callback (`crates/paneflow-terminal-ghostty/src/callback_ffi.rs:468-520`) drops the report whole. Paneflow's cuts of `app`, `title` and `msg` to 256 and 2048 bytes (`crates/paneflow-host/src/program_status.rs:39-41`) go, since R1 discards an over-limit report instead of shortening it.

## Assumptions & Constraints

| # | Assumption | Risk | Validation |
|---|------------|------|------------|
| A1 | Claude Code and Codex hooks can open the pane's terminal (`/dev/tty`, `CONOUT$`). Antigravity's hook does on Windows (Changelog 1.9 of `tasks/prd-program-resume.md`), and `--no-daemon` keeps Codex hooks in the pane's environment (`crates/paneflow-shim/src/codex.rs:3`). macOS follows the POSIX controlling-terminal rules Linux follows. | High | US-023 on Windows and Linux; macOS accepted on the shared POSIX rules |
| A2 | Claude Code sends a non-empty `msg` with `done`; otherwise rows and notifications show the per-state wording. | Low | US-030 records it |
| A3 | fx reports a state at startup, before any input, so its row appears without its title. | Low | US-030 |
| A4 | The pinned libghostty enforces R1's limits; where it does not, the host drop covers it. | Medium | US-001 |
| A5 | The OSC 7501 callback can apply reports to the record store directly. | Medium | US-002 |
| A6 | Another same-user process's environment and directory are readable through the PEB on Windows 11, whatever its job (Changelog 1.10 of `tasks/prd-program-resume.md`). | Medium | US-013 |
| A7 | `KERN_PROCARGS2` exposes the environment of a same-user process on macOS. | Low | US-032 |
| A8 | The `name` matcher's character set covers Pi's and fx's session ids; R3 gives none. | Low | US-018 |
| A9 | A flag added by a later CLI version is unlisted, so its records become untrusted, never wrongly resumed. | Low | US-018, US-024 |
| A10 | Rust's `std::process::Command` passes an argument to a `.cmd` or `.bat` target intact or refuses it (its batch escaping since Rust 1.77.2); the toolchain is pinned at 1.100.0. | Medium | US-020 |
| A11 | The TD-04 shell list covers the shells users start programs from. | Low | US-030; `wrapped` in `paneflow resume records` shows a miss |

Constraints:
- EP-002 of `tasks/prd-grok-integration.md` is committed (`b06cda59`). Its EP-003 is uncommitted in the shared checkout (`src-app/src/agent_sessions.rs`, `command_sessions.rs`, `main.rs`, `grok_sessions.rs`, `runtimes/README.md`, `CHANGELOG.md`); no story edits those files before that work is committed.
- `paneflow-resume` stays under 512 KiB and `paneflow-shim` under its cap (AGENTS.md, R5.1).
- No comment in source code (R6.1); every OS has a working path (R3.2).
- No story is blocked as human-only: live and visual passes run through the `agent-desktop` skill on a tagged debug instance (Overview, Validation).

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior | User message |
|----------|---------|-------------------|--------------|
| Reported and detected records in one pane | A program reports and matches a detect rule | The reported record is chosen | None |
| Two reported records | A program and its child report | The ancestor is chosen (`store.rs:371-381`) | None |
| Untrusted record | `nvim -S s.vim` with no rule | Plain shell in the record's directory | None; `paneflow resume records` shows `no_rule` |
| Unlisted flag | Claude Code started with `--foo` | The report carries `--foo`; untrusted, `flag_not_listed` | None |
| Dropped flag | Claude Code started with `--add-dir x` | Trusted; the rebuilt command omits it | None |
| Refused flag | Claude Code started with `--no-session-persistence` | Untrusted, `flag_refused` | None |
| Directory gone | The record's `cwd` was deleted | Plain shell in the spawn directory, record dropped, `dir_gone` logged | None |
| Already tried | The host died before a resume settled | Record dropped, plain shell, `already_tried` logged | None |
| Program inside the directory | Every `PATH` match is under the cwd | `program_in_dir` | None |
| Facts unreadable | The owner exited during the read | `launch_unreadable` | None |
| Shim in `PATH` | `claude` resolves to the Paneflow shim | The shim runs; compared through its runtime | None |
| Two Grok panes, one folder | Both match `grok.detect` | Neither resumes | None |
| Elevated host | Paneflow started as administrator | No token, no resume, unless `accept_elevated` | One log line |
| `WSLENV` names the token | Inherited from the user's environment | The entry is removed for the pane | None |
| Invalid user rule | `"flags": {"--x": "keepp"}` | Rule ignored, others apply | Warning naming the JSON path |
| Unparseable config | `paneflow.json` is not JSON | No rule in force, `config_incomplete` | Existing config error |
| OSC 7501 flood | Reports past the 256 KiB pending budget in one write | Last report wins per id; done and error of other ids survive | None |
| Format characters | `msg` holds U+202E or U+2060 | Stripped before display | None |
| OSC 9;4 after a prompt | 7501 report, prompt, then 9;4 | No chip until RIS | None |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|------|-------------|--------|------------|
| Users of `nvim`, REPLs or debuggers lose the one-click offer | High | Medium | `paneflow resume records` names the reason; `terminal.program_resume.rules` restores automatic resume; Q1 |
| A token-holding agent tool aims the next resume at another session | Medium | Medium | Rules accept only the agent's command shape; widening flags dropped, permission flags re-applied from config (TD-05, TD-06) |
| Hooks cannot reach the terminal on a platform | Medium | High | US-023 runs before the rest of EP-005; shim relay (TD-06) |
| A macOS hook cannot reach the terminal although Linux can | Low | Medium | Accepted on the shared POSIX rules (A1); the shim relay is the fix if a user reports it |
| Built-in flag tables drift from new CLI versions | High | Low | A9: a new flag makes records untrusted, never wrongly resumed |
| The PEB reader fails for some pane processes | Medium | Medium | `launch_unreadable` keeps the record untrusted; US-013 covers Store PowerShell children |

## Epics & User Stories

### EP-001: OSC 7501 to the letter

Status presentation follows the record and R1, and nothing else.

**Definition of Done:** US-001 to US-008 pass on Windows; every R1 limit has a conformance case through the real engine; with an agent in each state, rows, chips and notifications show only record fields.

#### US-001: Engine conformance suite for OSC 7501 (validation)
**Description:** As a maintainer, I want R1's parsing rules proven through the real libghostty so that Paneflow knows where the engine departs (A4).

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a host test writing through the real engine, when a report of exactly 4096 bytes arrives, then it reaches the record store (reworded in practice: the suite is `crates/paneflow-terminal-ghostty/tests/program_status_conformance.rs`, through the real `DisplayTerminal`, because US-002 moved the record store into the engine wrapper's callback state; see Changelog 1.1)
- [x] Given a report of 4097 bytes, when it arrives, then no record changes
- [x] Given a `msg` of 2733 encoded bytes, when it arrives, then no record changes
- [x] Given a `msg` that decodes to 2049 bytes within 2732 encoded, when it arrives, then no record changes
- [x] Given a `title` of 193 decoded bytes, when it arrives, then no record changes
- [x] Given an `app` of 33 bytes, when it arrives, then no record changes
- [x] Given an `id` with a 33-byte segment, when it arrives, then no record changes and the root record is untouched
- [x] Given an `id` of 9 levels, when it arrives, then no record changes
- [x] Given a decoded `msg` holding U+0007, when it arrives, then no record changes
- [x] Given an unknown state, when it arrives, then no record changes
- [x] Given a key repeated twice, when it arrives, then the last value is kept
- [x] Given an unknown key, when it arrives, then the report is applied without it
- [x] Given a case the engine accepts against R1, when it reaches the host callback, then the callback drops it whole and the suite names the case (the pinned engine passes no such case, `the_engine_passes_no_report_that_departs_from_r1`, which since Changelog 1.2 reads the guard's `dropped_departures` count so a case the engine passes is named rather than hidden by the guard; the callback guard is proven with nine named cases in `callback_ffi.rs` `the_callback_drops_whole_every_report_an_engine_could_pass_against_r1`)
- [x] Given an `app` of 32 bytes, a `title` of 192 decoded bytes and a `msg` of 2048, when they are stored, then none is cut

#### US-002: Done and error survive any flood
**Description:** As a user, I want a finished or failed program to stay marked when another program floods the terminal so that I do not miss a result.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a record `a` in `done` and reports for `b` totalling at least twice the 256 KiB pending budget in one write, when the write is processed, then `a` is still `done`
- [x] Given the same flood, when it is processed, then `b` holds its last report
- [x] Given the same flood, when it is processed, then the progress is kept and no "every declared status and the progress were cleared" warning is logged (the host keeps its OSC 9;4 state and the warning no longer exists: reports are applied in the callback, so no pending budget can overflow; the published progress follows the US-005 latch)
- [x] Given a RIS after the flood, when it is processed, then every record is removed

#### US-003: Turn endings are counted, never invented
**Description:** As a user, I want one notification per turn that really ended so that the sidebar never shows a state the program did not report.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `working` then `done` between two scans, when the worker receives the scan, then it emits one Finished notification (and no second one when a typed key drops the record before the next turn, Changelog 1.2)
- [x] Given the same sequence, when the worker publishes, then no `agent.state_changed` event names `busy`
- [x] Given `error` reported twice between two scans, when the scan arrives, then the error count rises by 2 (the error ending is its own notification kind, `errored`, shown as "<runtime> failed")
- [x] Given `blocked` replaced by `working` before the next scan, when the scan arrives, then no Needs-input notification is raised

#### US-004: One acknowledgement rule
**Description:** As a user, I want the pane chip and the sidebar row to agree on whether a program is done so that I can trust either.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given an agent whose record is `done`, when its row is seen without input, then the row still ranks as Done and only its unread emphasis clears (`sidebar/agents.rs` `a_done_record_seen_without_input_still_ranks_done_until_a_key_drops_it`; the desktop acknowledgement by sight is removed)
- [x] Given a record in `error`, when the pane is seen without input, then the pane chip still shows the error (screenshot `us004-error.png`, local evidence in `tasks/rex-ep001-evidence/`, not tracked)
- [x] Given a `done` record, when the user types a key in the pane, then the row and the chip both drop the done state (screenshots `us004-done-before-key.png`, `us004-done-after-key.png`) (superseded by TD-09 of `tasks/prd-rex-pane-info.md`: Rex has no typed-key rule, a key no longer drops `done`, and a result stops calling for attention once seen)
- [x] Given a `done` record, when OSC 133 A arrives, then the record stays `done` (screenshot `us006-cf.png`: the shell prompt after the report keeps the done chip)

#### US-005: OSC 9;4 stops after OSC 7501 until a full reset
**Description:** As a user, I want OSC 9;4 progress never to hide a program's real status so that the chip is never stale.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a terminal that never received OSC 7501, when OSC 9;4 sets 40 %, then the chip shows 40 % (`pane.rs` `osc_9_4_shows_until_an_osc_7501_report_and_again_after_a_full_reset`)
- [x] Given an OSC 7501 report followed by a prompt that clears it, when OSC 9;4 sets 40 %, then no chip shows (the host publishes `program_status_reported` and the desktop chip reads it; screenshots `us005-after-reports.png`, `us006-cfonly.png`)
- [x] Given the same terminal after RIS, when OSC 9;4 sets 40 %, then the chip shows again (screenshot `us005-after-ris.png`)

#### US-006: Displayed text carries no invisible formatting
**Description:** As a user, I want no hidden character in a program's message so that a message cannot disguise itself (R1).

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a `msg` with U+061C, U+FEFF, U+2060, U+2064, U+202E and U+200D, when it is displayed, then none remains (screenshot `us006-cf.png`; one shared Cf table, `paneflow_host::program_status::is_format_character`)
- [x] Given a `title` or `app` with a Cf character, when it is displayed, then the character is stripped (screenshot `us006-cf.png`, where `app` and `title` carried U+2060 and U+FEFF)
- [x] Given a `msg` made only of Cf characters, when it is displayed, then the per-state wording shows instead of an empty line (screenshot `us006-cfonly-held.png`; `a_message_of_format_characters_only_shows_the_state_wording`)

#### US-007: Rows and notifications show record fields under one limit
**Description:** As a user, I want an agent's row and notifications to say what the agent reported, at most once per 10 s per pane and kind, so that Paneflow never speaks for the program.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a `done` report with `msg` and a hook `last_result`, when the Finished notification fires, then its body is the `msg` (`state.rs` `a_declared_turn_runs_busy_and_its_done_notifies_finished_once`)
- [x] Given a `done` report without `msg`, when the notification fires, then its body is the per-state wording ("Done"; `controller_conformance.rs` and `worker_lifecycle.rs` assert it end to end)
- [x] Given a hook `PreToolUse` naming a tool, when the row renders, then the tool name is not shown (`host_agents.rs` projection test: no hook tool name or message reaches the row; no screenshot, because a hooked agent in a debug home needs its hooks installed in the user's own agent config)
- [x] Given two agent Finished notifications for one pane 3 s apart, when they fire, then the second is suppressed (one limiter per pane and kind, shared by worker and program notifications: `two_notifications_of_one_kind_for_one_pane_three_seconds_apart_send_one`)
- [x] Given a Finished and a Needs-input notification for one pane 3 s apart, when they fire, then both show (`a_finished_and_a_needs_input_for_one_pane_three_seconds_apart_both_show`)

#### US-008: Agent identity without title parsing
**Description:** As a maintainer, I want identity confirmed only by declared fields so that no title is parsed.

**Priority:** P2
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a descriptor with `detection.title_prefix`, when the catalog builds, then it is rejected naming the key (`a_descriptor_that_declares_a_title_prefix_is_refused_naming_the_key`: the key left the schema, so serde names it)
- [x] Given a contested alias without `status_app`, when the catalog builds, then it is rejected (`a_contested_alias_is_confirmed_by_its_declared_status_app_and_the_app_is_validated`)
- [x] Given an `fx` process whose title starts with `fx v` and no OSC 7501 report, when the scan runs, then no fx row appears (`an_fx_process_titled_like_the_agent_is_no_agent_until_it_reports_app_fx`; screenshot `us008-fx-title-only.png`)
- [x] Given the same process after a report with `app=fx`, when the scan runs, then the fx row appears (same host test; fx declares only Linux and macOS, so no fx row can appear on Windows (`us008-fx-reported.png` shows the report applied and no row); the row is seen live on Fedora in US-030)

---

### EP-002: The resume rule engine

Rex's rule model as a pure, tested library.

**Definition of Done:** US-009 to US-012 pass; every R3 reason except `config_incomplete` (produced by the host, US-019) has a test that produces it; the module performs no I/O.

#### US-009: Rule model, loading and combination
**Description:** As a maintainer, I want rules loaded from descriptors and config with Rex's combination so that one model serves built-in and user rules.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the TD-02 JSON rule, when it is loaded, then every field round-trips into the model (`rules_load.rs` `every_field_of_the_td02_rule_round_trips_into_the_model`, with `detect: true`, since the TD-02 example pairs `run` with `detect: false`, which the next criterion rejects; `every_matcher_flag_form_and_alternative_round_trips`)
- [x] Given `any` or `run` in a rule without `detect: true`, when it is loaded, then it is rejected naming its JSON path (`any_or_run_without_detect_is_rejected_naming_its_json_path`, `mistakes_are_named_at_their_json_path`)
- [x] Given `except` without `flags`, when it is loaded, then it is rejected (`except_without_flags_is_rejected`)
- [x] Given a user rule named like a built-in with only `flags`, when they combine, then the built-in keeps its `command` and gains the flags (`a_user_rule_named_like_a_built_in_with_only_flags_keeps_the_command_and_gains_the_flags`)
- [x] Given a user rule set to `false`, when they combine, then the built-in is gone (`a_user_rule_set_to_false_removes_the_built_in`)
- [x] Given `defaults: false`, when they combine, then only user rules remain (`defaults_false_leaves_only_user_rules`)
- [x] Given `agents.restore_conversations: false`, when they combine, then the built-in rules of agent runtimes are gone and the others remain (`restore_conversations_off_drops_the_agent_built_ins_and_keeps_the_others` (the flag is `CombineOptions::agent_builtins`; US-019 reads the key))
- [x] Given one invalid user rule among three, when they combine, then two apply and one warning names the invalid one (`one_invalid_user_rule_among_three_is_ignored_with_one_warning_naming_it`)

#### US-010: Trust evaluation of a reported command
**Description:** As a maintainer, I want a reported argv judged against the rules so that only rule-shaped commands are trusted.

**Priority:** P0
**Dependencies:** Blocked by US-009

**Acceptance Criteria:**
- [x] Given `claude --resume <uuid> --model opus` and a rule keeping `--model`, when it is evaluated, then it is trusted with that command (`rules_trust.rs` `a_kept_flag_is_trusted_with_the_reported_command`)
- [x] Given a dropped flag, when it is evaluated, then the rebuilt command omits it and the verdict is trusted (`a_dropped_flag_and_a_prompt_are_left_out_of_a_trusted_command`)
- [x] Given a refused flag, when it is evaluated, then it is untrusted with `flag_refused` (`a_refused_flag_is_flag_refused`)
- [x] Given an unlisted flag, when it is evaluated, then it is untrusted with `flag_not_listed` (`an_unlisted_flag_is_flag_not_listed`)
- [x] Given `--model` with `values: 1` and no next argument, when it is evaluated, then it is untrusted with `flag_value` (`a_flag_without_its_value_is_flag_value`)
- [x] Given `--model=opus`, when it is evaluated, then the value comes from the same argument (`a_value_given_with_equals_comes_from_the_same_argument`)
- [x] Given `-c` declared as an alias of `--continue`, when it is evaluated, then it follows `--continue`'s action (`an_alias_follows_the_action_of_its_flag`)
- [x] Given a first plain argument in `except`, when it is evaluated, then it is untrusted with `word_excepted` (`an_excepted_first_plain_argument_is_word_excepted`)
- [x] Given a `cwd` outside `dir`, when it is evaluated, then it is untrusted with `dir_not_allowed` (`a_cwd_outside_dir_is_dir_not_allowed`)
- [x] Given Windows facts, a `dir` of `C:\Code` and a `cwd` of `c:/code/app`, when it is evaluated, then the directory is allowed (`a_windows_dir_ignores_case_and_slash_direction`)
- [x] Given no rule naming the program, when it is evaluated, then it is untrusted with `no_rule` (`no_rule_naming_the_program_is_no_rule`)
- [x] Given a rule without `flags` and a command with an extra flag, when it is evaluated, then it is untrusted with `flags_differ` (`a_rule_without_flags_and_an_extra_flag_is_flags_differ`)
- [x] Given `uuid`, when `0199ABCD-0000-4000-8000-000000000000` and a 35-character string are evaluated, then the first matches and the second does not (`uuid_matches_the_8_4_4_4_12_form_in_either_case`)
- [x] Given `id`, when `a_1` and `a-1` are evaluated, then the first matches and the second does not (`id_matches_letters_digits_and_underscores`)
- [x] Given `name`, when `deploy/web`, `-x` and `a/../b` are evaluated, then only `deploy/web` matches (`name_rejects_a_dash_a_root_and_a_parent_component`)
- [x] Given `id` with `prefix: "ses_"`, when `ses_abc` and `SES_abc` are evaluated, then only `ses_abc` matches (`a_prefix_must_match_exactly_case_included`)
- [x] Given `under("/home/u/s")`, when `/home/u/s/x`, `/home/u/s` and `/home/u/s/../t` are evaluated, then only the first matches (`under_matches_a_path_strictly_inside_its_dir_as_text`)
- [x] Given random argvs (property test with `proptest`), when a trusted verdict's rebuilt command is evaluated again, then it is trusted with the same command (`a_trusted_command_is_trusted_again_with_the_same_command` (proptest))

#### US-011: Detect evaluation of a foreground argv
**Description:** As a maintainer, I want a running program matched word for word so that only explicitly allowed commands are detected.

**Priority:** P0
**Dependencies:** Blocked by US-009

**Acceptance Criteria:**
- [x] Given a detect rule `grok` listing `--model` and the argv `grok --model x`, when it is evaluated, then it matches and its restore command is exactly `run` (`rules_detect.rs` `a_matching_argv_restores_exactly_run`)
- [x] Given a listed flag before, between and after the words, when each is evaluated, then each matches (`listed_flags_may_come_before_between_and_after_the_words`)
- [x] Given an unlisted argument, when it is evaluated, then it does not match, with `extra_argument` (`an_unlisted_argument_is_extra_argument`; an unlisted flag gives `flag_not_listed` (`an_unlisted_flag_is_flag_not_listed`))
- [x] Given a first plain argument in `except`, when it is evaluated, then it does not match (`an_excepted_first_plain_argument_does_not_match`)
- [x] Given `any` in the command and the argument `-x`, when it is evaluated, then it does not match (`any_refuses_an_argument_that_starts_with_a_dash`)
- [x] Given a trust rule, when a foreground argv is evaluated, then it never matches (`a_trust_rule_never_matches_a_foreground_argv`)

#### US-012: Program checks on recorded facts
**Description:** As a maintainer, I want Rex's program checks computed from injected facts so that the host can trust what it runs.

**Priority:** P0
**Dependencies:** Blocked by US-009

**Acceptance Criteria:**
- [x] Given a bare name and a relative `PATH` entry holding it, when it is resolved, then the relative entry is skipped (`rules_program.rs` `a_relative_path_entry_is_skipped`)
- [x] Given no absolute entry holding the name, when it is resolved, then the reason is `program_not_found` (`no_absolute_entry_holding_the_name_is_program_not_found`)
- [x] Given every match inside the working directory, when it is resolved, then the reason is `program_in_dir` (`every_match_inside_the_working_directory_is_program_in_dir`)
- [x] Given Windows facts with `PATHEXT=.EXE;.CMD` and only `claude.cmd`, when `claude` is resolved, then `program_path` ends in `claude.cmd` (`windows_resolution_uses_the_recorded_pathext`)
- [x] Given Windows facts without `PATHEXT`, when a name is resolved, then `.COM;.EXE;.BAT;.CMD` is tried in that order (`windows_resolution_without_pathext_tries_com_exe_bat_cmd_in_order`)
- [x] Given a resolved path different from the recorded executable, when it is checked, then the reason is `program_differs` (`a_resolved_path_other_than_the_recorded_executable_is_program_differs`)
- [x] Given a `node` executable whose script argument is the resolved path, when it is checked, then it passes (`a_node_executable_running_the_resolved_script_passes`)
- [x] Given a resolution reaching a Paneflow shim whose runtime resolves to the recorded executable, when it is checked, then it passes and `program_path` is the shim (`a_shim_whose_runtime_resolves_to_the_recorded_executable_passes_as_the_shim`)
- [x] Given a parent of kind `other` between the owner and the shell, when it is checked, then the reason is `wrapped` (`a_parent_of_kind_other_is_wrapped`)
- [x] Given parents of kinds `shell` and `paneflow` only, when it is checked, then it is not wrapped (`shell_and_paneflow_parents_are_not_wrapped`)
- [x] Given an unreadable fact, when it is checked, then the reason is `launch_unreadable` (`an_unreadable_fact_is_launch_unreadable`)

---

### EP-003: The host holds what the rules need

Owner facts on three OS, and every OSC 7577 rule met to the letter.

**Definition of Done:** US-013 to US-017 pass, Windows criteria on Windows and Linux criteria in WSL; the macOS reader criterion of US-014 stays unchecked with its deferral to US-032, since macOS code cannot build on Windows.

#### US-013: Owner facts on Windows, stored and inspectable
**Description:** As a maintainer, I want each Windows record to carry its owner's executable, environment paths, directory, user and parent kinds so that rules can be checked at restore.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given an accepted report on Windows, when the record is stored, then it holds the owner's executable path
- [x] Given the same report, when the record is stored, then it holds the owner's `PATH` and `PATHEXT`
- [x] Given the same report, when the record is stored, then it holds the owner's token user SID
- [x] Given a report without `cwd`, when the record is stored, then its directory comes from the owner with source `owner`
- [x] Given an owner below the shim in a PowerShell pane, when the record is stored, then its parents read `paneflow`, `shell`
- [x] Given a child of the Store PowerShell, when it reports, then its environment and directory are read (A6)
- [x] Given an owner that exits during the read, when the record is stored, then the missing facts are marked unreadable and the record is kept
- [x] Given `paneflow-host session inspect`, when it prints a record, then the facts appear and no environment variable other than `PATH` and `PATHEXT` does

#### US-014: Owner facts on Linux and macOS
**Description:** As a maintainer, I want the same facts read on Linux and macOS so that rules hold on every OS.

**Priority:** P0
**Dependencies:** Blocked by US-013

**Acceptance Criteria:**
- [x] Given an accepted report on Linux (WSL), when the record is stored, then it holds the `/proc` executable, `PATH`, directory and uid
- [x] Given an owner below `sudo` on Linux, when the record is stored, then that parent reads `other` (proven where the kind is decided, `owner_facts::parent_kind` and `parents_of` in WSL; no test runs a real `sudo`, which needs a password)
- [ ] Given the macOS readers, when their unit tests run on `aarch64-apple-darwin`, then each reads its own process's executable, `PATH`, directory and uid (deferred to US-032) Unchecked: macOS code cannot build on Windows.
- [x] Given a process of another user on Linux, when its environment is read, then the fact is unreadable and nothing panics

#### US-015: Reports and owners to the letter
**Description:** As a maintainer, I want paths, owners and users judged as R2 states so that no OS-specific shortcut decides.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `foo\bar` as `argv[0]` on Linux, when it is parsed, then the report is rejected
- [x] Given `C:code` as `argv[0]` on Linux, when it is parsed, then the report is rejected
- [x] Given `/code` as `argv[0]` on Windows, when it is parsed, then the report is rejected
- [x] Given `/C:/x` or `\code` as `cwd` on Windows, when it is parsed, then the report is rejected
- [x] Given `\\server\share\x` as `cwd` on Windows, when it is parsed, then it is accepted
- [x] Given a record owned by pid 4242 started at T1, when a report from pid 4242 started at T2 arrives, then the first record is neither replaced nor removed

#### US-016: Token boundaries
**Description:** As a user, I want the token in every pane that may use it and in none that should not so that no other system or elevated shell can register commands.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a WSL pane, when it spawns, then `wsl.exe` has `OSC7577_TOKEN`
- [x] Given the same pane, when `echo $OSC7577_TOKEN` runs inside Linux, then it prints an empty line
- [x] Given an inherited `WSLENV` of `FOO/u:OSC7577_TOKEN`, when a WSL pane spawns, then its `WSLENV` is `FOO/u` (the desktop hands the inherited `WSLENV` to the host in the spawn environment; the host strips every token entry from the final environment, whatever its source)
- [x] Given a host with an elevated token on Windows, when a pane spawns, then it has no token
- [x] Given the same host, when an OSC 7577 report arrives in a pane, then no record is stored (a pane spawned without a token has no report origin, so the runtime drops every report before ingestion)
- [x] Given the same host with `terminal.program_resume.accept_elevated: true`, when a pane spawns, then it has a token
- [x] Given the uid-0 check fed uid 0 on Linux, when a pane spawns, then it has no token
- [x] Given the same elevated host and a record stored by an earlier run, when the desktop restores or a restart names the record, then it is refused with `elevated` and the pane is a plain shell, unless `accept_elevated` is `true` (added at review: TD-09 (c) says an elevated host "resumes nothing", which no criterion carried; `resume_tests.rs` `an_elevated_host_resumes_no_reported_record_unless_accept_elevated_is_set`, `program_resume_tests.rs` `a_blocked_summary_blocks_the_pane_and_requests_nothing`)

#### US-017: Record changes are durable at once, and evictions are logged
**Description:** As a user, I want every record change saved before the next one so that a crash loses no report (R2).

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given an accepted report, when the next report is processed, then the manifest on disk already holds the first record
- [x] Given a metadata change that is not a record, when it occurs, then it keeps the 250 ms coalescing
- [x] Given records past the 24 KiB store budget, when one is evicted, then one log line names its program and not its command
- [x] Given a pane whose start time cannot be read, when a report is dropped, then one log line says so (the notice is taken once per pane at the drop site; no test makes a live start time unreadable)

---

### EP-004: Rules decide every resume

Restore runs only what a rule trusts, exactly as rebuilt, and nothing else.

**Definition of Done:** US-018 to US-022 pass on Windows; after a host kill, a trusted record resumes as rebuilt and an untrusted one comes back as a plain shell with its reason listed.

#### US-018: Built-in trust rules in the runtime descriptors
**Description:** As a maintainer, I want each reporting runtime's trust rules declared in its descriptor so that one source serves the reporter and the host.

**Priority:** P0
**Dependencies:** Blocked by US-009, US-010

**Acceptance Criteria:**
- [x] Given `runtimes/claude-code/runtime.toml`, when the catalog builds, then its rule's command is `claude --resume {uuid}`
- [x] Given a captured `runtimes/claude-code/fixtures/help-2.1.341.txt`, when the catalog suite runs, then every option it lists has the action TD-06's table gives it
- [x] Given the same fixture, when the catalog suite runs, then every option's `values` follows its signature
- [x] Given the same fixture, when the catalog suite runs, then `except` lists its 19 subcommands
- [x] Given `codex`, when the catalog builds, then its rule is `codex -c check_for_update_on_startup=false resume {uuid}` with no flags (amended 2026-12-10, Changelog 1.9: the rule now lists the 29 options of Codex 0.175.0 and its `resume`, each with an action, so a typed `--model` or the `--no-daemon` the shim relies on keeps the record trusted)
- [x] Given `antigravity`, `pi`, `opencode` and `fx`, when every argv their `native_argv` templates accept today is evaluated, then each is trusted (1.7: the rules are named after the runtime slug; Pi's rule matches its session file with `under("/")` and `flags = {}`, opencode keeps `--standalone`)
- [x] Given Pi's `--agent-dir` shape, when it is evaluated, then it is untrusted with `flag_not_listed`, as it gets no automatic resume today (Changelog 1.7 of `tasks/prd-program-resume.md`)
- [x] Given fx's session-folder report, when it is evaluated, then it is trusted through `under(<fx sessions root>)`, the root cited from fx's source or documentation in the test (1.7: the root is `~/.fx/sessions/v2`)
- [x] Given a rule whose program is not one of the runtime's `command_aliases`, when the catalog builds, then it is rejected

#### US-019: User rules and mode in `paneflow.json`
**Description:** As a user, I want to write rules and turn resume off in my config so that I decide what comes back.

**Priority:** P0
**Dependencies:** Blocked by US-009

**Acceptance Criteria:**
- [x] Given `terminal.program_resume.rules` with a valid `nvim` rule, when the config loads, then the rule is in force
- [x] Given `mode: "ask"`, when the config loads, then resume is on and one warning says untrusted commands no longer run
- [x] Given `mode: "auto"`, when the config loads, then resume is on with the same warning
- [x] Given `trusted_programs`, when the config loads, then it is ignored with a warning naming `terminal.program_resume.rules`
- [x] Given `mode: "off"`, when a pane spawns, then it has no token and nothing is detected or resumed
- [x] Given a `paneflow.json` that does not parse, when the rules load, then no rule is in force and evaluating any record yields `config_incomplete`
- [x] Given `schemas/paneflow.schema.json`, when it is read, then it documents `mode`, `defaults`, `accept_elevated` and `rules`

#### US-020: Restore runs only trusted records, as rebuilt
**Description:** As a user, I want a lost pane to come back with exactly the trusted command, resolved in the program's own `PATH`, or as a plain shell so that nothing untrusted runs.

**Priority:** P0
**Dependencies:** Blocked by US-012, US-013, US-014, US-018, US-019

**Acceptance Criteria:**
- [x] Given a trusted record, when Paneflow restores the lost session, then the launcher executes `program_path` with the rebuilt argv
- [x] Given a launcher whose own `PATH` lacks the program, when a trusted record restores, then the program still starts from `program_path`
- [x] Given a trusted `claude-code` record and `claude_code_bypass_permissions: true`, when it restores, then the rebuilt argv ends with Paneflow's permission flags
- [x] Given an untrusted record, when it restores, then the pane is a plain shell in the record's directory and no banner shows (1.7: an untrusted record is kept, so `paneflow resume records` can still show it; a refused record whose program is missing is `program_not_found`, decided before the launch)
- [x] Given a record whose attempt never settled, when it restores, then it is dropped, the pane is a plain shell and `already_tried` is logged (1.7: a `dir_gone` record is dropped the same way)
- [x] Given a record whose directory is gone, when it restores, then the pane is a plain shell in the spawn directory and `dir_gone` is logged
- [x] Given a record whose stored user differs from the host's, when it restores, then the pane is a plain shell and `user_differs` is logged
- [x] Given an argv element `a&b` and a `.cmd` `program_path` on Windows, when it restores, then the program receives `a&b` or the launcher reports a failure, and nothing else runs (A10)
- [x] Given any restore, when its log lines are read, then they name the program and never the command

#### US-021: Offer, retry and typed paths removed
**Description:** As a user, I want no resume path to ask me or type into my shell so that the rules are the only gate.

**Priority:** P0
**Dependencies:** Blocked by US-020

**Acceptance Criteria:**
- [x] Given an unsettled record, when it restores, then no "Try again?" banner appears
- [x] Given a record whose directory is gone, when it restores, then no banner appears
- [x] Given a live shell and an untrusted record, when the pane is shown, then nothing is typed into the shell (1.7: typed resume is gone for every program; a shell without integration gets nothing, and a pane whose conversation folder another pane shares skips its restore instead of showing a banner)
- [x] Given the command palette on a restored pane, when it opens, then it offers no resume or new-session entry (1.7: the two palette icons only these entries used are deleted)
- [x] Given a write request, when it is shown, then its banner still renders
- [x] Given a descriptor with `[resume] native_argv`, when the catalog builds, then it is rejected naming `[[resume.trust]]`

#### US-022: `paneflow resume records` and `paneflow resume rules`
**Description:** As a user, I want to see why a program did or did not come back and to check my rules so that I can fix them without reading logs.

**Priority:** P1
**Dependencies:** Blocked by US-020

**Acceptance Criteria:**
- [x] Given a session with records, when `paneflow resume records --json` runs, then each record shows `owner`, `program`, `program_path`, `cwd`, `reported_at`, `chosen`, `trusted`, `rule`, `command`, `reported_command`, `untrusted_reason` and `source`
- [x] Given an untrusted record whose program a rule names, when it is listed, then `command` holds only the program name (1.7: backed by the new host method `session.resume_records`)
- [x] Given no running host, when `paneflow resume records` runs, then it exits non-zero with a one-line reason
- [x] Given valid rules, when `paneflow resume rules` runs without a host, then it lists the rules in force, marks the parts the user's config changed, and exits 0
- [x] Given an invalid user rule, when `paneflow resume rules` runs, then it names the rule's JSON path and exits 1

---

### EP-005: Agents report their sessions through the pty

Claude Code and Codex sessions become OSC 7577 records written by their hooks into the pane's terminal.

**Definition of Done:** US-023 to US-026 pass on Windows; after a host kill, a Claude Code pane and a Codex pane resume their sessions from records.

#### US-023: Agent hooks reach the pane terminal (validation)
**Description:** As a maintainer, I want proof that Claude Code and Codex hooks can write to the pane's terminal so that TD-06's transport is settled (A1).

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given Claude Code on Windows with a `SessionStart` hook running `paneflow-session-fixture`, when a session starts in a pane of a tagged debug instance, then the host receives the fixture's OSC 7577 report (changed: the live pass ran the real `paneflow-resume program-resume claude-code` hook, Claude Code 2.1.341 in a cmd pane of a tagged instance; the fixture path is `crates/paneflow-host/tests/hook_program_resume_windows.rs::a_hook_run_without_a_console_reports_through_the_shims_console`; a Microsoft Store pwsh pane is admitted since the caller identity change of Changelog 1.9)
- [x] Given Codex through the shim on Windows, when the same hook runs, then the host receives the report (live with `codex` typed alone in cmd and Store pwsh panes: the shim adds `--no-daemon` to a Codex started in a pane, which keeps its hooks in the pane; see Changelog 1.9)
- [ ] Given Claude Code and Codex in WSL under `script`, when the same hook writes to `/dev/tty`, then the sequence appears in the captured pty stream (deferred to EP-007 on Fedora, accepted by Arthur on 2026-12-10: neither agent is installed in WSL and their credentials may not be copied there; the transport is proven on Ubuntu 26.04 under WSL: the real `paneflow-resume program-resume claude-code`, run below a process named `claude` below the shim's pid, wrote `ESC ] 7577` with `claude --resume <id> --model opus` into the `script` capture)
- [x] Given a hook that cannot open the terminal on a platform, when the check runs, then the failure is recorded and the shim relay becomes that platform's transport in the changelog (Windows: Claude Code starts hooks with a hidden private console, so `CONOUT$` never reached the pane; the reporter now attaches to the shim's console through `PANEFLOW_AI_PID`, Changelog 1.9)

#### US-024: The reporter writes the rule's command and the typed flags
**Description:** As a user, I want the resumed agent to keep the flags I started it with that its rule keeps so that it comes back as I left it.

**Priority:** P0
**Dependencies:** Blocked by US-018, US-023

**Acceptance Criteria:**
- [x] Given the shim starting `claude --model opus "fix it"`, when the agent starts, then `PANEFLOW_AGENT_ARGV` holds that argv NUL-joined in unpadded base64url
- [x] Given that environment and a `SessionStart` payload with `session_id`, when the reporter runs, then it writes `claude --resume <id> --model opus` signed for the owner below the shim
- [x] Given a typed `--foo`, when the reporter runs, then the report holds `--foo` and the host lists it untrusted with `flag_not_listed` (proven through the built-in rules' evaluation, `report.rs::an_unlisted_flag_is_reported_alone_and_leaves_the_record_untrusted`)
- [x] Given a typed `--add-dir x`, when the reporter runs and the host restores, then the rebuilt command omits it
- [x] Given a missing or malformed `PANEFLOW_AGENT_ARGV`, when the reporter runs, then it writes the rule's command alone
- [x] Given a `session_id` the rule's matcher refuses, when the reporter runs, then nothing is written

#### US-025: Claude Code and Codex in hook mode
**Description:** As a user, I want Paneflow's integration to install the reporter for Claude Code and Codex so that their sessions resume without setup.

**Priority:** P0
**Dependencies:** Blocked by US-024

**Acceptance Criteria:**
- [x] Given `paneflow integrations install claude-code`, when it runs, then `~/.claude/settings.json` gains a `SessionStart` hook running `paneflow-resume` for `claude-code`
- [x] Given `paneflow integrations install codex`, when it runs, then `~/.codex/hooks.json` gains the same for `codex`
- [x] Given a user's own `SessionStart` hook already in `settings.json`, when the install runs, then it is kept
- [x] Given a `settings.json` that does not parse, when the install runs, then the file is unchanged and the install reports the parse error
- [x] Given an integration installed by an earlier Paneflow, when the worker starts, then `refresh_integrations` (`crates/paneflow-serve/src/worker.rs:252`) adds the hook without a prompt
- [x] Given a Claude Code or Codex pane, when the agent starts, then it keeps `OSC7577_TOKEN`
- [x] Given `/clear` in Claude Code, when the new session starts, then the record holds the new session's command

#### US-026: The host-loss conversation path is retired
**Description:** As a user, I want an agent's return after a host loss to depend only on its record so that no hook side channel or screen text decides it.

**Priority:** P0
**Dependencies:** Blocked by US-020, US-025

**Acceptance Criteria:**
- [x] Given a host kill, when a Claude Code pane restores, then its session comes back through its record with no hook IPC session id read on that path (proven live in a cmd pane, after a desktop restart and through the pane's Restart, and in a Microsoft Store pwsh pane after a desktop restart, Claude Code and Codex together; see Changelog 1.9)
- [x] Given Claude Code without the reporter hook, when the host dies, then the pane comes back as a plain shell
- [x] Given a resumed Claude Code whose screen shows "No conversation found", when 15 s pass, then no banner appears and no failure is recorded from the screen
- [x] Given a descriptor with `failure_markers`, when the catalog builds, then it is rejected naming the key
- [x] Given the repository, when `runtimes/*/fixtures/resume-failure.txt` is listed, then no file exists
- [x] Given the sessions sidebar, when a user opens or forks a past session, then it starts as before

---

### EP-006: Detect rules replace observation

Programs that do not report come back only through an explicit detect rule.

**Definition of Done:** US-027 and US-028 pass on Windows; after a host kill, a Grok pane started with listed flags resumes with `grok --continue`, and one started with an unlisted flag comes back as a plain shell.

#### US-027: The host records detected programs
**Description:** As a maintainer, I want the host to record a foreground program that matches a detect rule while it runs so that a host loss can restore it.

**Priority:** P0
**Dependencies:** Blocked by US-011, US-013, US-014

**Acceptance Criteria:**
- [x] Given a foreground `grok --model x` and a detect rule listing `--model`, when the host observes it, then the manifest holds a record with `source: detected` and its facts (`detect_program_resume_windows::a_grok_with_listed_flags_is_recorded_as_detected_and_removed_once_it_exits`; store: `a_detected_program_is_stored_as_detected_with_its_owner_directory`)
- [x] Given that process exiting, when 2 s pass, then the record is removed (same Windows test; store: `a_detected_record_leaves_two_seconds_after_its_owner_exits`)
- [x] Given the same pane holding a reported record, when the host chooses the record to restore, then the reported record is chosen (`detect_program_resume_windows::a_reported_record_is_chosen_over_a_detected_grok_in_the_same_pane`; store: `a_reported_record_is_chosen_over_a_newer_detected_one`)
- [x] Given `npx grok`, when the host observes it, then no record is stored (`detect_program_resume_windows::a_wrapped_grok_or_one_with_an_unlisted_argument_is_observed_and_never_recorded`)
- [x] Given `sudo grok`, when the host observes it, then no record is stored (same test: the wrapper is a parent of kind `other`)
- [x] Given an unlisted argument, when the host observes it, then no record is stored (same test, `--frobnicate` and a plain prompt; rules: `a_grok_with_an_unlisted_or_refused_argument_or_a_subcommand_is_not_detected`)

#### US-028: Grok resumes through its detect rule
**Description:** As a Grok user, I want Grok to come back with `grok --continue` only when its command matched its rule so that observation by name disappears.

**Priority:** P0
**Dependencies:** Blocked by US-020, US-027

**Acceptance Criteria:**
- [x] Given a captured `grok --help` fixture at the installed version, when the catalog suite runs, then `[resume.detect]` lists every option it shows (`runtimes/grok/fixtures/help-1.0.106.txt`, 46 options; `resume_rules::tests::the_grok_detect_rule_lists_every_option_of_grok_1_0_106_with_its_help_value_count`)
- [x] Given the same fixture, when the catalog suite runs, then `except` lists every subcommand it shows (`resume_rules::tests::the_grok_detect_rule_excepts_every_subcommand_grok_1_0_106_shows`, 25 subcommands and the aliases `disk-usage` and `v`)
- [x] Given `runtimes/grok/runtime.toml`, when it is read, then `run` is `["grok", "--continue"]` (`resume_rules::tests::the_grok_detect_rule_runs_grok_continue`, `runtime_catalog` grok test)
- [x] Given a detected Grok record, when the host dies and Paneflow restores, then the launcher runs `grok --continue` from the resolved `program_path` (`detect_program_resume_windows::a_detected_grok_comes_back_as_grok_continue_and_an_unlisted_one_as_a_plain_shell`: the launched argv[0] is the resolved `grok.exe`)
- [x] Given two Grok panes in one directory, when they restore, then both are plain shells (`detect_program_resume_windows::two_grok_panes_in_one_folder_both_come_back_as_plain_shells`, refusal `shared_folder`; the refused records are dropped so neither pane resumes at a later host loss, `a_grok_pane_comes_back_once_the_pane_it_shared_a_folder_with_runs_no_grok`, Changelog 1.12)
- [x] Given a Grok pane recorded by the old observation in `session.json`, when it restores, then it is not resumed from that entry (`conversation::tests::a_pane_recorded_by_the_old_observation_in_session_json_is_not_resumed_from_that_entry`, Grok, fx and opencode)

---

### EP-007: Linux validation on Fedora, and documentation

The whole feature live on Arthur's Fedora machine, and the repository documents updated.

**Definition of Done:** US-029 to US-031 pass, with US-030's runs recorded as local evidence under `tasks/rex-alignment-evidence/` (not tracked).

#### US-029: Repository documentation
**Description:** As a contributor, I want the descriptor guide and the changelog to state the new model so that no document describes the removed paths.

**Priority:** P1
**Dependencies:** Blocked by US-008, US-021, US-026, US-028

**Acceptance Criteria:**
- [ ] Given `runtimes/README.md`, when it is read, then it documents `[[resume.trust]]` and `[resume.detect]`
- [ ] Given `runtimes/README.md` and `AGENTS.md`, when they are searched for `native_argv`, `failure_markers`, `title_prefix` and the resume banners, then no instruction still describes them
- [ ] Given `CHANGELOG.md`, when it is read, then the unreleased section describes rules, the removed banners and `paneflow resume`
- [ ] Given each document in the Overview's departures, when its changelog is read, then it holds one line pointing to this PRD and the TD that supersedes it

#### US-030: Live end-to-end run on Fedora
**Description:** As a maintainer, I want every protocol path proven with real programs on Linux so that the Windows-built code holds there.

**Priority:** P0
**Dependencies:** Blocked by US-001, US-002, US-003, US-004, US-005, US-006, US-007, US-008, US-009, US-010, US-011, US-012, US-013, US-014, US-015, US-016, US-017, US-018, US-019, US-020, US-021, US-022, US-023, US-024, US-025, US-026, US-027, US-028

**Acceptance Criteria:**
- [ ] Given Claude Code, Codex, Pi, OpenCode, Antigravity and Grok in panes of a tagged debug instance, when the host is killed and Paneflow restores, then each resumes its session
- [ ] Given `nvim` with no rule, when it restores, then the pane is a plain shell and `paneflow resume records` shows `no_rule`
- [ ] Given a user rule for `nvim -S`, when it restores, then nvim resumes with its session file
- [ ] Given Claude Code finishing a turn, when its record is inspected, then the evidence records whether `msg` was empty, and the notification body is `msg` when it is not (A2)
- [ ] Given fx started in a pane, when no key has been typed, then its row appears (A3)
- [ ] Given an agent row in `done`, when it is seen without input, then it still shows done until a key is typed
- [ ] Given an agent started from each shell of TD-04 available on Fedora, when its record is listed, then it is not `wrapped` (A11)

#### US-031: Linux-only checks
**Description:** As a maintainer, I want the Linux readers and boundaries proven on Linux hardware so that EP-003 holds outside Windows.

**Priority:** P0
**Dependencies:** Blocked by US-014, US-016

**Acceptance Criteria:**
- [ ] Given a pane process on Fedora, when it reports, then its record holds its `/proc` executable, `PATH`, directory and uid
- [ ] Given Paneflow run as root, when a pane spawns, then it has no token
- [ ] Given Paneflow run as root with `accept_elevated: true`, when a pane spawns, then it has a token

---

### EP-008: CI to green, macOS included

Every required job green on the pushed branch, which also proves the macOS readers.

**Definition of Done:** US-032 passes on the branch's final commit.

#### US-032: Every CI leg green
**Description:** As a maintainer, I want every required job green on the exact commit so that the work can merge.

**Priority:** P0
**Dependencies:** Blocked by US-029, US-030, US-031

**Acceptance Criteria:**
- [ ] Given the pushed branch's final commit, when `run_tests` completes, then every required job is `success`
- [ ] Given the macOS job, when it runs, then the owner-fact reader tests pass on `aarch64-apple-darwin`, the `KERN_PROCARGS2` environment read included (A7)
- [ ] Given a red job, when it is fixed, then the fix is verified on the OS that failed and recorded in this PRD's changelog

## Open Questions

- **Q1:** Should Paneflow add an action that writes a user rule from a restored pane ("Always resume nvim like this") to make up for the removed offer (TD-03)? It goes beyond Rex. Depends on feedback after US-030.
- **Q2:** Should `agents.restore_conversations` stay, or give way to `defaults` and per-rule `false`? Both work after US-019; removing it is a breaking config change.

## Files NOT to Modify

- `RULES.md`: the owner's invariants (R0.1).
- `native/**` and `vendor/**`: the terminal engine and upstream copies (TD-10).
- `crates/paneflow-host/src/sandbox/**`: no sandbox change.
- `.github/workflows/**`: no change expected; US-032 changes a workflow only to fix a red job, with `bash scripts/check-workflows.sh` and zizmor.
- `src-app/src/app/sessions_sidebar.rs` open and fork actions, and `src-app/src/app/write_approvals.rs`: launches and write approvals stay (Non-Goals).
- The usage ledger's hook inputs (`TurnSignal`, `crates/paneflow-serve/src/state.rs:686-707`): outside TD-01.
- The files of the uncommitted Grok EP-003 work, until it is committed (Constraints).
- Released sections of `CHANGELOG.md`: new entries go under the unreleased heading.
[/PRD]
