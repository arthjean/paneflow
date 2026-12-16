[PRD]
# PRD: Antigravity CLI integration through open terminal protocols

> **Frozen on 2026-12-16.** Every epic but the checks of EP-005 is done and recorded here. Those checks moved to [`platform-validation/tasks.md`](platform-validation/tasks.md), with the other PRDs' remaining proofs; this file stays as the reference for the design and its evidence.

## Changelog

| Version | Date | Author | Change |
|---|---|---|---|
| 1.0 | 2026-12-07 | Arthur Jean | Initial PRD, from the code at `c58b0e1ca`, live probes of agy 1.5.25 on Windows 11 (local evidence under `tasks/antigravity-evidence/`), and the Rex documentation. Turn status by descriptor only; exact conversation resume through OSC 7577 reports that a hook emits on agy's behalf; the Windows pieces that `tasks/prd-program-resume.md` EP-007 does not cover. 3 epics, 10 stories. Relation to `tasks/prd-program-resume.md`: US-008 implements its TD-05 rule that an owner runs as the host's user, which the Windows code skips (`crates/paneflow-host/src/program_resume.rs:328-331`) and its US-028 does not test. US-009 departs from its US-029 and US-022, which leave cmd panes with a banner and a typed command. US-001 departs from `runtimes/README.md:21`, which asks for the first release confirmed in the agent's changelog (1.4.0 for agy); see TD-01. |
| 1.1 | 2026-12-07 | Arthur Jean | EP-001 implemented (US-001 IN_REVIEW). Departure on US-001's second criterion: no Settings › Agents surface renders a runtime's `integration.summary` (`src-app/src/settings/tabs/agents/dialogs.rs:345-365` hides detection-only rows and shows `HOOKS_DESCRIPTION`), so the summary is proven on the `IntegrationStatus` that `list_integrations` gives Settings; it reaches a rendered row only once US-005 gives agy an installer. `runtimes/README.md` now allows a `status_since` observed by a live probe, which resolves the TD-01 departure. |
| 1.2 | 2026-12-07 | Arthur Jean | EP-001 reviewed: US-001 DONE. Every criterion passes from a real entry point: the generated catalog, the rendered sidebar row, and a real host and worker. The second criterion is accepted in its reworded form (Changelog 1.1). Review fix: the two tests in `crates/paneflow-serve/tests/worker_lifecycle.rs` both set the process-wide `PANEFLOW_HOME`, so under `cargo test` (one process, parallel threads) one could resolve the other's home or lose it; they now take a shared lock before setting it. Gates run after the fix: `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, the targeted tests and `scripts/check-test-wallclock.sh`, on Windows 11 and on Linux in WSL. |
| 1.3 | 2026-12-07 | Arthur Jean | EP-002 implemented except its live Unix validations. US-003 and US-006 IN_REVIEW; US-002, US-004, US-005 and US-007 BLOCKED. US-004 is BLOCKED by TD-04's size rule (A4 failed): built with `--profile release-min` on Linux x86_64 in WSL, `paneflow-ai-hook` is 434,728 B with the reporter against 375,808 B at `85543e28d`, +58,920 B, over its 384,000 B cap (`scripts/check-helper-sizes.sh` fails; the pair stays under the combined 908,288 B cap at 853,120 B). TD-04's alternative, a separate reporter helper with its own cap in `src-app/build.rs`, needs Arthur's decision; every US-004 criterion otherwise passes. US-002 Windows check (local evidence under `tasks/antigravity-evidence/runs/shim-probe-win/`, not tracked): agy 1.5.25 started through the debug `paneflow-shim` renamed `agy.exe` in a portable-pty ConPTY, with a workspace `.agents/hooks.json` holding the exact entry US-005 writes and a chain dump hook. Both hooks ran as `powershell.exe` or the reporter, under `cmd.exe`, under the real `agy.exe` (pid 83592), whose parent is the shim (pid 78984, `PANEFLOW_AI_PID`). The reporter wrote one OSC 7577 sequence on `SessionStart` and one on `PreInvocation` to `CONOUT$`; the ConPTY master read both whole, and `classify` accepted both with `pid` 83592, argv `agy --conversation a641dd0c-24d5-4ecf-b5a0-b6ed05cb1566` and the workspace `cwd`. Side observation for A3, not a measurement: `SessionStart`'s report came 6.2 s after Enter and `PreInvocation`'s 7 s later, the run time of the slow PowerShell dump hook between them, which suggests agy runs hooks in sequence and waits for them; agy answered the OSC 7501 query in that run but sent no state report. The Linux and macOS checks were not run: agy is not installed in WSL and needs a Google sign-in, and the macOS host is the rented Scaleway Mac. A1 (global hooks in an untrusted folder), A2 (`/dev/tty` from a real agy hook) and A3 stay open, so US-005's post-install step and US-007 wait on them. Departures: TD-05's owner match accepts the executable stem or the process name (`/proc/<pid>/comm`, `pbi_comm`, the image name on Windows), because a shebang script's executable is its interpreter; the shim spawns only the real target, so the name adds no other process. US-006's restore criterion is proven in two halves: the host test kills the host with `SIGKILL` and the restart runs `agy --conversation <uuid>` (`crates/paneflow-host/tests/hook_program_resume.rs`), and the desktop decision for that record requests the restart with no banner (`src-app/src/terminal/program_resume_tests.rs`). US-004's Windows criterion is proven by the live probe above, not by a repeatable test. Settings › Agents (US-005) is proven on the `IntegrationStatus` that `render_agent_integration_row` reads (`src-app/src/settings/tabs/agents/dialogs.rs:358-362` draws Installed and Not installed rows). `runtimes/README.md` now documents `native_argv`, `program_resume` and `[program_resume_hook]`. |
| 1.4 | 2026-12-08 | Arthur Jean | Every resume piece leaves `paneflow-ai-hook` and `paneflow-shim` for a third embedded helper, `paneflow-resume` (`crates/paneflow-resume`, US-011), on Arthur's decision of 2026-12-08: the OSC 7577 reporter (`program-resume <slug>`), the program resume launcher, and the `session.resume_attempt` relay, which the launcher now calls in process instead of spawning `paneflow-ai-hook resume-attempt`. Departures: TD-04 put the reporter in `paneflow-ai-hook` and named a separate helper only as its fallback; the fallback is taken, and for the launcher and the relay too, because the name `paneflow-ai-hook` covers lifecycle hooks, not resume. `tasks/prd-program-resume.md` shipped the launcher as a copy of the shim named `paneflow-resume` and its report as a `paneflow-ai-hook resume-attempt` subprocess; both are now the real `paneflow-resume` binary, signed and packaged on Windows as its own artifact (`scripts/stage-windows-helpers.ps1`), extracted beside the hook into `home/bin`, licensed (`scripts/generate-crate-licenses.sh`) and checked against the glibc floor (`release-linux.yml`). Sizes, `release-min` on Linux x86_64 in WSL against HEAD `54453902`: `paneflow-shim` 418,392 B to 401,840 B, `paneflow-ai-hook` 375,808 B to 372,448 B, `paneflow-resume` 442,616 B. Arthur set its cap at 512 KiB on its own (`RESUME_SIZE_LIMIT_BYTES` in `src-app/build.rs`, read by `scripts/check-helper-sizes.sh`); the 908,288 B combined cap stays on the shim and hook pair. RULES.md R5.1 still names two helpers and is Arthur's to amend. The resolved size rule unblocks US-004, now IN_REVIEW. The installed agy hook command becomes `<home>/bin/paneflow-resume program-resume antigravity` on every platform, quoted on Windows, without the `paneflow-ai-hook.sh` wrapper on Unix, so US-005's two command criteria are reworded. |
| 1.5 | 2026-12-08 | Arthur Jean | Every live check on Linux and on macOS leaves EP-002 for two final epics, on Arthur's decision of 2026-12-08: EP-004 (Linux validation) and, after it, EP-005 (macOS validation), so the code is built and proven cross-platform on the Windows host and in WSL first and the checks that need a signed-in agy run at the end. Moved: US-002's four Linux checks to US-012 and its three macOS checks to US-013, with its rule on a failed check copied into both; US-005's two `post_install_step` criteria to US-012, because they wait on A1, which the first Linux run answers; US-007 to EP-004, now Linux only, and its two macOS criteria to US-014. US-002 keeps its Windows check, which passed (Changelog 1.3), so US-002 and US-005 are IN_REVIEW and EP-002 is IN_REVIEW. EP-002's Definition of Done no longer requires the Linux and macOS checks. Departure: the Risks table had US-002 read the real chain on Linux and macOS before US-004 was built; US-004 is built on the Windows chain (Changelog 1.3) and the fake-agy Linux PTY test, and a different chain found by US-012 or US-013 sets US-004 back to BLOCKED. A1, A2, A3 and A7 stay open on Unix until those stories run. |
| 1.6 | 2026-12-08 | Arthur Jean | EP-002 reviewed: US-002, US-003, US-004, US-005, US-006 and US-011 DONE, EP-002 DONE. Every criterion passes from a real entry point: the generated catalog, the real shim, reporter and host binaries, `run_integrations_cli`, the desktop restore decision and helper extraction. The Windows checks of US-002 and US-004 were run again with the current `paneflow-resume.exe`, since the Changelog 1.3 probe ran the reporter when it still lived in `paneflow-ai-hook.exe` (local evidence under `tasks/antigravity-evidence/runs/resume-probe-win-20261208/`, not tracked): agy 1.5.25 through the debug shim renamed `agy.exe` in a portable-pty ConPTY, with the workspace hook command `"<dir>\bin\paneflow-resume.exe" program-resume antigravity`. The real `agy.exe` (pid 44840) is the shim's direct child (pid 34632, `PANEFLOW_AI_PID`) and both hooks run under `cmd.exe` below it; the ConPTY master read one OSC 7577 sequence on `SessionStart` and one on `PreInvocation`, and `classify` accepted both with `pid` 44840, argv `agy --conversation fa4dc0e6-3762-45a8-a6de-509b3492d907` and the workspace `cwd`, the id agy printed at exit. Review fix: `src-app/build.rs` watched `crates/paneflow-shim` and `crates/paneflow-ai-hook` but not `crates/paneflow-resume`, so a change to the reporter or launcher left the previous binary embedded in an incremental build; it now emits `rerun-if-changed` for `crates/paneflow-resume` (proof: the build script's recorded `RerunIfChanged` paths list it, and the `ai_hooks::extract` tests pass on the restaged helpers). The Quality Gates line on `scripts/check-helper-sizes.sh` now names `paneflow-resume` and its own cap. Gates after the fix: `cargo fmt --check`; `cargo clippy --all-targets --locked -D warnings` on `paneflow-resume`, `paneflow-agent-config`, `paneflow-agent-integrations`, `paneflow-shim` and `paneflow-ai-hook` on Windows 11, and on those plus `paneflow-host` on Linux in WSL; nextest on those crates (250 tests on Windows, 288 on Linux with `hook_program_resume` and `program_resume_launch`); the `paneflow-app` `program_resume` and `ai_hooks::extract` tests (44) on Windows; `scripts/check-helper-sizes.sh` in WSL (`release-min`, Linux x86_64: `paneflow-shim` 401,840 B, `paneflow-ai-hook` 372,448 B, `paneflow-resume` 442,712 B, pair 774,288 B); `scripts/check-test-wallclock.sh`; the helper size, candidate manifest, glibc floor and staging cases of `scripts/test-ci-scripts.sh` (its crate license cases need `jq`, absent from WSL, and run in CI); `cargo deny check advisories licenses sources`. Workspace clippy, the full suite and the Windows `paneflow-app` clippy leg run in CI. |
| 1.7 | 2026-12-08 | Arthur Jean | EP-003 implemented: US-008 and US-009 IN_REVIEW, US-010 BLOCKED by `tasks/prd-program-resume.md` US-027 (the Windows token gate is still closed, so no Windows pane can report). US-008: `paneflow_peer::process_runs_as_this_user` compares the owner's token user SID with the host's, and an owner whose process or token cannot be opened counts as another user; `program_resume::admit_pid` calls it on Windows, where it returned true. US-009: `Delivery::CmdScript` restarts a cmd pane as `cmd.exe /k <session dir>\resume-<attempt>.cmd`, a one-line script `@("<launcher>" "<handoff>" & del "%~f0" 2>nul & (goto) 2>nul)` written beside the handoff. A probe on Windows 11 26300 showed that the parenthesized line runs whole, so neither the script's own deletion nor the host's removal of it while the program runs prints "The batch file cannot be found", and cmd stays interactive. The host also removes the script when the launcher reports `started` or `failed`, before the next attempt, and when a restart fails. Departures: the argv criterion is reworded, because the Windows launcher spawns the resolved program path and the program sees that path as argv[0] (the same holds for pwsh, recorded in `tasks/prd-program-resume.md` Changelog 1.8 for its US-029); the unsafe path criterion shows the existing blocked banner, not an offer, and also refuses `!` (delayed expansion) and a launcher path cmd would interpret. `tasks/prd-program-resume.md` Changelog 1.8 records that US-009 replaces its US-029 cmd banner and US-022 cmd fallback, and US-027 now depends on US-008. |
| 1.8 | 2026-12-08 | Arthur Jean | `tasks/prd-program-resume.md` US-027 is IN_REVIEW (Changelog 1.9 there): the Windows token gate is lifted. US-010 ran live on Windows 11 26300 with agy 1.5.26 in a debug instance on its own home (`~/.paneflow-dev-agy010`), the integration installed. agy runs its hooks through `cmd.exe` with the pane's environment: the payload carries `conversationId`, and the chain is hook, `cmd.exe`, the real `agy.exe`, the shim `agy.exe` (`PANEFLOW_AI_PID`), the pane shell. cmd pane: the record was `agy --conversation dd97f433-c045-4658-96c4-d343212e93ae`, the id of the hook payload; after the dev host was stopped by its PID and the app relaunched, the pane ran `cmd.exe /k <session dir>\resume-<attempt>.cmd`, the launcher started `agy --conversation dd97f433-...`, agy showed the earlier exchange, the script had deleted itself, no "batch file cannot be found" appeared, agy printed `agy --conversation=dd97f433-c045-4658-96c4-d343212e93ae` at exit and cmd stayed interactive. WSL pane: `$OSC7577_TOKEN` was empty, the Windows agy run from it fired its hooks with an empty token, and the session holds no record (agy is not installed inside the distribution, so the Windows binary ran through interop). pwsh pane: BLOCKED. The hook's report reached the host and verified, then `admit_pid` rejected it with "owner 46872 is not a process of the pane": the pane shell is the Microsoft Store (MSIX) PowerShell 7.7, the only pwsh installed, and every process it starts (the agy shim, a plain `ping`) is in no job at all, while a cmd pane's children stay in the pane job. US-028 of `tasks/prd-program-resume.md` requires job membership, so no Store pwsh pane can hold a record. Departure: `paneflow integrations install antigravity` also removes the legacy `paneflow` MCP entries from the user's Claude, Codex, Gemini and OpenCode configs; they were restored by hand after the run. |
| 1.9 | 2026-12-08 | Arthur Jean | US-010 IN_REVIEW. The pwsh blocker of Changelog 1.8 is fixed in `crates/paneflow-peer/src/windows.rs` (scope added by Arthur on 2026-12-08; Changelog 1.10 of `tasks/prd-program-resume.md`). Cause, measured with a probe that places a shell in a job without breakaway and lists its descendants: the Microsoft Store (MSIX) PowerShell 7.7 creates its children outside its desktop app environment, which is Windows's default for a packaged process, and such a child (and `conhost`) is in no job at all while its parent is still pwsh; Windows PowerShell 5.1 and cmd keep theirs in the job. A child created from the Store pwsh with `PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY` set to `PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_DISABLE_PROCESS_TREE` stays in the job but inherits pwsh's package identity, so spawning the pane shell with that policy would run every program of the pane inside the package environment; it was rejected. Fix: `paneflow_peer::classify` (Windows) walks the parents of a process that is in no job at all, each started no later than its child, to a recorded pane leader whether or not that leader has a job; a process in some other job is never walked. The same classification serves `belongs_to_pane` and the IPC caller identity, which had the same defect: before the fix, `paneflow-session-fixture whoami` from a Store pwsh pane read `principal=external` and `in_pane=false` from the host and the window, and after it `principal=pane` with the pane's session, a `cmd` grandchild included. Tests: `a_child_that_left_every_job_is_found_through_its_parents_in_the_pane_of_its_shell` (red with `NotInPane` before the fix, green after; the child leaves every job through `CREATE_BREAKAWAY_FROM_JOB` from a leader created by WMI, so the test holds on a runner without the Store PowerShell) and `a_process_in_another_job_or_outside_the_shell_lineage_is_never_walked_to_the_pane`. Live, same debug instance and home, the integration's hooks restored from the installed copy rather than by a new install: in a Store pwsh 7.7 pane agy ran one prompt and the session held `agy --conversation 20690fe8-9ace-4627-a365-3490c4e43070`, its owner the real `agy.exe` and its ancestors the shim and pwsh; after the dev host was stopped by its PID and the app relaunched, the pane ran pwsh with `paneflow-resume.exe <handoff>`, the launcher started the shim and the real `agy --conversation 20690fe8-...`, agy showed the earlier exchange, and at `/quit` it printed `agy --conversation=20690fe8-9ace-4627-a365-3490c4e43070` with pwsh back at its prompt. US-010 no longer depends on US-028 of `tasks/prd-program-resume.md`. |
| 1.10 | 2026-12-08 | Arthur Jean | EP-003 reviewed: US-008, US-009 and US-010 DONE, EP-003 DONE. Review fix on US-009: a cmd pane whose home holds a non-ASCII character (`C:\Users\Jérôme`) never resumed. cmd reads a batch file in the console's code page (850 here), and the script held the launcher and handoff paths as UTF-8, so the launcher path it read did not exist; the test `a_cmd_pane_under_a_home_with_a_space_and_an_accent_resumes_its_record` failed with no dump after 60 s (a space alone passed, an accent alone failed). The script is now fixed ASCII text, `@(set "PANEFLOW_RESUME_LAUNCHER=" & "%PANEFLOW_RESUME_LAUNCHER%" "%~dpn0.handoff" & del "%~f0" 2>nul & (goto) 2>nul)`: the handoff path comes from the script's own path, which cmd holds from its Unicode command line, and the launcher path from `PANEFLOW_RESUME_LAUNCHER`, which the delivery sets in the pane's environment and the script clears in the same line before the launcher starts (cmd expands the whole parenthesized line when it reads it; probe: the value prints intact and `set` no longer lists the variable at the next command), so the resumed program never inherits it. The variable joins `is_resume_env_key`, so a client cannot supply it. The test passes after the fix, with the four other cmd tests. Review fix on US-008's fourth criterion: `a_process_that_exited_never_runs_as_this_user` failed once in the full `paneflow-peer` and `paneflow-host` run. A process that has exited stays openable while any handle keeps its object, and its token still names the user, so `process_runs_as_this_user` accepted it; the host itself holds such handles to watch owners exit. The new test `a_process_that_exited_while_a_handle_keeps_it_never_runs_as_this_user` keeps a handle across the exit and failed before the fix; `process_runs_as_this_user` now refuses a process whose exit time is set (`GetProcessTimes`). It replaces the former test, which checked a released pid that Windows may give to another process of the same user. Not applied (outside the criteria): a cmd pane started with its own arguments (for instance `/k VsDevCmd.bat`) loses them in the resumed restart, because the delivery replaces every argument with `/k <script>`; the next restart without a resume uses the recorded arguments again. Gates after the fix: `cargo fmt --check`; `cargo clippy -p paneflow-peer -p paneflow-host --all-targets --locked -D warnings` on Windows 11 and in WSL; nextest on `paneflow-peer` and `paneflow-host` on Windows 11; `scripts/check-source-hygiene.sh`; `scripts/check-test-wallclock.sh`. Workspace clippy, the full suite and the Windows `paneflow-app` clippy leg run in CI. |
| 1.11 | 2026-12-08 | Arthur Jean | The architecture document was deleted on 2026-12-08. Its citations are removed, and the EP-003 Definition of Done clause on it is dropped beside it. |
| 1.12 | 2026-12-13 | Arthur Jean | EP-004 run on Fedora 45 with a real, signed-in agy 1.5.30 (`~/.local/bin/agy`) in a debug instance of `95760877` on its own home (`~/.paneflow-dev-agy-ep004`), desktop on its own Xvfb display `:94` with lavapipe, panes driven by `paneflow send` and `xdotool`, the integration installed by `paneflow integrations install antigravity` (evidence local, not tracked, in `~/.cache/paneflow-agy-ep004/`). US-012 IN_REVIEW, US-007 BLOCKED on its fourth criterion. **A1 holds on Linux:** in a folder agy had never opened, agy first asked `Do you trust the contents of this project?` / `Antigravity CLI requires permission to read, edit, and execute files here.` / `> Yes, I trust this folder` / `No, exit`; the same prompt appears with no `hooks.json` at all (control folder `ws-control`), so it is agy's folder trust, not a hook approval, and after it both global commands ran at the first prompt with no other step. US-005's `post_install_step` therefore stays unset. **A2 holds:** the hook's stdin is not a terminal, `/dev/tty` opens for writing, and the reporter's sequence reached the host: `paneflow resume records --session <id>` (the CLI over `session.inspect` and `session.resume_records`; no `paneflow session inspect` verb exists) read `trusted by antigravity: agy --conversation a72630f0-53c0-4e6d-9d21-7540a70f1dac`, the `conversationId` of the hook payload. **A7 holds:** the chain is hook, the real `agy` (`/home/arthur/.local/bin/agy`), the shim `agy` (`PANEFLOW_AI_PID`), zsh, `paneflow-host`; no intermediate shell, unlike `cmd.exe` on Windows. **A3, measured twice per mode with a `PreInvocation` hook that sleeps 2 s:** the `busy` transition came 22 and 146 ms after the hook started without the sleep, 384 and 379 ms with it, so the `working` report does not wait for the hook (the host reads OSC 7501 on its 500 ms scan, which bounds these figures); the turn, `busy` to `idle`, took 1.5 s without the sleep and 3.5 s with it, so agy does wait for `PreInvocation` before the model call. The reporter itself, with the probe's ancestry dump, ran 31 ms from hook start to exit, which is the per-turn cost. **Defect found and fixed (US-004's reporter):** a pane restored by the launcher runs `agy --conversation <id>`, the shim exports that as `PANEFLOW_AGENT_ARGV`, and `typed_flags` copied the typed `--conversation` as an unknown flag without its value, so every later report read `agy --conversation <new> --conversation`, the host refused it as `flags_differ`, and a second host loss would have brought back a plain shell. Claude Code (`claude --resume <id>`) reported the same extra `--resume <old>` since `9c89e5f6` (unreleased), but its rule drops `--resume` with its value, so the host still trusted `claude --resume <new>` (review of 2026-12-13, probe of the former report against the built-in rule); only agy, whose rule lists no flag, was refused. `typed_flags` (`crates/paneflow-resume/src/report.rs`) now skips a typed flag that the trust rule's own command spells, with the `match` values that follow it in the command, in both `--flag value` and `--flag=value` forms; any other typed flag is still reported. Tests: `an_agy_resumed_with_its_conversation_reports_the_new_conversation_alone_and_stays_trusted`, `an_agy_resumed_with_another_typed_flag_still_reports_that_flag`, `a_claude_resumed_with_its_session_reports_the_new_session_alone`; all three fail with the skip disabled (the Claude one on the reported argv only, its verdict was already trusted). Live after the fix: in the resumed pane, `/clear` and one prompt gave the trusted record `agy --conversation eeaa7491-1e18-4416-9c9d-e2f6e3bc90a5`, and a second `SIGKILL` of the host and relaunch brought agy back on it (it recalled the word given before the loss). **Contradiction on US-007's fourth criterion:** with the record edited to `0badc0de-1111-4222-8333-944455556666`, the restore ran `agy --conversation 0badc0de-…` once (the record then read `already_tried`), but interactive agy 1.5.30 only printed `warning: conversation "0badc0de-1111-4222-8333-944455556666" not found` above its banner and opened a new, empty conversation (`f2545ca4-a8d3-4771-a79d-0906f0f44833`, which Paneflow then recorded), so the pane never returned to the shell. Only print mode refuses an unknown id (`agy --conversation <unknown> -p …` prints `error: conversation "…" not found` and exits 1). Paneflow's part of the criterion (one attempt, no second one) holds; its premise about agy does not, and rewording it is Arthur's decision. Outside this epic, not fixed: `paneflow resume records` without `--session` reports every zsh pane `untrusted (shell_unsupported)`, because `SessionHost::resume_records` judges the summaries of `list`, which drop the launch environment where `ZDOTDIR` names the zsh integration; with `--session` the same record reads trusted, and the restore path is not affected. Gates after the fix, on Fedora: `cargo fmt --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `scripts/check-source-hygiene.sh`; `scripts/check-test-wallclock.sh`; `cargo nextest run --profile ci` on `paneflow-resume`, `paneflow-host`, `paneflow-program-resume`, `paneflow-agent-integrations` and `paneflow-agent-config` (1114 passed); `scripts/check-helper-sizes.sh` (`paneflow-shim` 405,432 B, `paneflow-ai-hook` 374,544 B, `paneflow-resume` 497,272 B, pair 779,976 B). The full workspace suite and the Windows and macOS legs run in CI. |
| 1.13 | 2026-12-13 | Arthur Jean | US-007's fourth criterion reworded on Arthur's decision of 2026-12-13, which ends its BLOCKED status: US-007 and EP-004 are IN_REVIEW. The former wording expected agy to print its not-found error and the pane to return to the shell; interactive agy 1.5.30 instead opens a new, empty conversation (Changelog 1.12). The new wording states only what the terminal governs, as the Program Resume Protocol (OSC 7577, revision 0.6) divides it: the terminal runs a reported command once and never retries a failed resume, the program decides what to do with a session it no longer has (its guidance for state files is to start normally when the file is missing), and after a resume the record belongs to the restarted process until it reports again. Rex's Session Restore page promises nothing more for Claude Code. Rejected alternative: checking that the conversation exists before the restart, which would read agy's private conversation store (a Non-Goal) or depend on the output of `agy conversations list`. Consequence recorded here: agy reports only at its first prompt (`SessionStart` fires then), so a host lost again before that prompt leaves the record `already_tried` and the pane comes back as a shell, as the never-twice rule intends. No code changed. |
| 1.14 | 2026-12-13 | Arthur Jean | EP-004 reviewed: US-012 and US-007 DONE, EP-004 DONE. The reporter fix is reachable from `paneflow-resume program-resume <slug>` (`run`, `sequence`, `typed_flags`) and a probe confirms the defect it fixes: the former report `agy --conversation <new> --conversation` reads `Untrusted { reason: FlagsDiffer }` against agy's built-in rule. Review corrections to Changelog 1.12, no code changed: the same probe gives `Trusted` for the former Claude report `claude --resume <new> --resume <old> --model opus`, whose rule drops `--resume` with its value, so Claude Code was never refused and only its reported argv changes; and the unknown conversation run did print a line, `warning: conversation "0badc0de-…" not found`, before agy opened a new conversation (screenshot `05-unknown-uuid.png` of the local evidence). The live criteria rest on that local evidence: `records-1-session.txt` (trusted `agy --conversation a72630f0-…`), `probe.log` (ancestry hook, real `agy`, shim, zsh, `paneflow-host`; `/dev/tty` writable from a hook whose stdin is no terminal), `04-second-resume.png` (agy recalls the word after the second host loss), the dev host log (one `resume attempt … Started` per restore, three in all, none repeated) and agy's own store, which holds `f2545ca4-…`. Gates after the last change, on Fedora: `cargo fmt --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `scripts/check-source-hygiene.sh`; `scripts/check-test-wallclock.sh`; `cargo nextest run --locked --profile ci` on `paneflow-resume`, `paneflow-agent-integrations`, `paneflow-program-resume`, `paneflow-agent-config` and `paneflow-host` (1114 passed, 12 skipped); `scripts/check-helper-sizes.sh` (`paneflow-resume` 497,128 B of 524,288). |
| 1.15 | 2026-12-16 | Arthur Jean | Frozen. The remaining checks of EP-005 are superseded by `tasks/platform-validation/brief.md` and its `tasks.md`, which group every PRD's remaining proofs by machine. The status file is removed. |

## Problem Statement

Paneflow users who run Google's Antigravity CLI (`agy`) in a pane get detection only. The descriptor says so (`runtimes/antigravity/runtime.toml:22`, PR #166). A Paneflow host loss (crash, update, reboot) brings the pane back as a plain shell, and the conversation is lost from the pane. The sidebar also never names the agy version that reports turn status. Claude Code and Codex users get both: an exact conversation resume (`runtimes/claude-code/runtime.toml`, `runtimes/codex/runtime.toml`) and a status hint (`status_since = "2.1.295"` for Claude Code).

The gap matters because Paneflow is a multiplexer for coding agents, and resuming the agent after a host loss is part of that promise.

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
- **Public documentation on paneflow.dev.** It is written by hand in the site repository. Its update happens there.

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, mandatory before every commit and push
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints; run on Linux (or WSL) and natively on Windows whenever `cfg(windows)` code changes, because only the Windows leg lints it
- `cargo nextest run --workspace --locked --profile ci` - the CI test runner
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in a test
- `bash scripts/check-helper-sizes.sh` - after nextest on Linux x86_64, for every story that changes `paneflow-ai-hook`, `paneflow-shim` or `paneflow-resume`: `paneflow-ai-hook` stays under its 375 KiB cap, the pair under the combined cap in `src-app/build.rs`, and `paneflow-resume` under its own 512 KiB cap (`RESUME_SIZE_LIMIT_BYTES`, Changelog 1.4 and 1.6)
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
| A1 | A command in the global `~/.gemini/config/hooks.json` runs in an untrusted folder without an approval step. | High | US-012, US-013 |
| A2 | On Linux and macOS, agy runs hooks with the pane's controlling terminal, so `/dev/tty` opens. | High | US-012, US-013 |
| A3 | Whether agy waits for a `PreInvocation` hook before the model call is unknown. If it waits, every turn includes the reporter's run time. | Medium | US-012 |
| A4 | `paneflow-ai-hook` with the two new dependencies stays under 375 KiB. | Medium | US-004 |
| A5 | agy passes `OSC7577_TOKEN` to its tool subprocesses as it does to hooks. Not tested. | Medium | Accepted risk (Risks) |
| A6 | agy keeps `conversationId` and the `--conversation` flag stable across versions. | Low | US-007, US-014, US-010 |
| A7 | Through the Paneflow shim, the real agy is the shim's direct child on every platform, and each hook runs below it. The Windows probe ran without the shim (`runs/pty-run4-hooks.jsonl`: parents `cmd.exe`, `agy.exe`). | High | US-002 (Windows), US-012, US-013 |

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
| Global hooks need approval (A1) | Medium | High | US-012 records the step and has US-005's row show it as `post_install_step`; US-013 confirms it on macOS. |
| Hooks have no controlling terminal on Unix (A2) | Medium | High | US-012 and US-013 check it. A failure sets US-004 back to BLOCKED on that platform and reopens TD-02 for the IPC fallback. |
| The shim chain differs from TD-05 (A7) | Medium | High | US-002 read the real chain on Windows before US-004 was built; US-012 and US-013 read it on Linux and macOS after it (Changelog 1.5), and a different chain sets US-004 back to BLOCKED. |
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
- On Linux, a fake `agy` behind the shim whose hook runs `paneflow-resume program-resume antigravity` (Changelog 1.4; was `paneflow-ai-hook program-resume antigravity`) produces the record `agy --conversation <uuid>` in `paneflow session inspect`.
- After a `SIGKILL` of the host and a restore, that pane runs `agy --conversation <uuid>` without an offer banner.
- `paneflow integrations install antigravity` writes the hook entry.
- US-002's Windows check passed. The Linux and macOS checks belong to EP-004 and EP-005 (Changelog 1.5; was "every US-002 check passed, and US-007 passed on Linux and macOS").
- `runtimes/README.md` documents `program_resume` (`native`, `hook`) and the `[program_resume_hook]` fields. The clause on the architecture document is dropped (Changelog 1.11).

#### US-002: Validate agy hooks through the shim (validation)
**Description:** As a maintainer, I want A1, A2, A3 and A7 settled on real agy so that the reporter and installer rest on observed behavior.

Only the Windows check stays here; the Linux checks are US-012 and the macOS checks US-013 (Changelog 1.5).

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given Windows 11 with agy started through the Paneflow shim in a dev instance, when a hook reads its ancestry, then whether the direct child of the `PANEFLOW_AI_PID` process is the real `agy.exe`, with the hook below it, is recorded (proof: Changelog 1.3: the real `agy.exe` is the shim's direct child and both hooks run under `cmd.exe` below it; observed again with `paneflow-resume.exe` in Changelog 1.6)
- [x] Given any check that fails, when the result is recorded, then the stories it invalidates (US-004, US-005) are set to BLOCKED with the reason (proof: the Windows check passed, Changelog 1.3; the Linux and macOS checks moved to US-012 and US-013, Changelog 1.5)

#### US-003: `program_resume = "hook"` descriptor mode
**Description:** As a runtime author, I want to declare that a runtime's hooks report its resume command, so that Paneflow keeps the token for it and knows how to install and run the reporter.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a descriptor with `program_resume = "hook"` and a `[program_resume_hook]` table with `config = "antigravity"`, `events` and `session_id_field`, when the build runs, then it succeeds and the generated catalog exposes those three values for the runtime (proof: `build_support::tests::a_hook_mode_descriptor_compiles_and_exposes_its_hook_table`, and the real descriptor in `runtime_catalog::tests::antigravity_reports_its_resume_through_its_hook_with_one_trusted_template`)
- [x] Given `program_resume = "hook"` without a `[program_resume_hook]` table, when the build runs, then it fails naming the descriptor and the missing table (proof: `build_support::tests::a_hook_mode_without_its_table_fails_naming_the_descriptor_and_the_table`)
- [x] Given `[program_resume_hook]` with `config = "unknown"`, when the build runs, then it fails naming the descriptor, the field and the accepted values (proof: `build_support::tests::an_unknown_hook_config_fails_naming_the_field_and_the_accepted_values`)
- [x] Given `[program_resume_hook]` with `program_resume` absent or `native`, when the build runs, then it fails naming the descriptor (proof: `build_support::tests::a_hook_table_without_the_hook_mode_fails_naming_the_descriptor`)
- [x] Given `program_resume = "hook"` whose `session_argv` matches none of its `native_argv` templates, when the build runs, then it fails naming the descriptor (proof: `build_support::tests::a_hook_mode_whose_session_argv_is_no_native_template_fails_naming_the_descriptor`)
- [x] Given a hook-mode agent launched through the shim, when its real binary starts, then `OSC7577_TOKEN` is in its environment (proof: `paneflow-shim` `program_resume_token::a_hook_reported_agent_keeps_the_token_for_its_hooks`, the real shim binary, on Linux in WSL)
- [x] Given an agent with neither `native` nor `hook`, when its real binary starts through the shim, then `OSC7577_TOKEN` is absent (proof: `program_resume_token::claude_does_not_report_natively_and_loses_the_token`, on Linux in WSL)

#### US-004: Reporter mode `paneflow-resume program-resume <slug>`

The reporter moved from `paneflow-ai-hook` to `paneflow-resume` (US-011, Changelog 1.4); the proofs below name the moved tests: `program_resume_reporter::` is now `paneflow-resume`'s `reporter::`, and `program_resume::tests::` its `report::tests::`.
**Description:** As an agy user, I want each agy hook to report the exact resume command over OSC 7577, so that the host records my conversation.

**Priority:** P0
**Dependencies:** Blocked by US-002, US-003

**Acceptance Criteria:**
- [x] Given a Linux PTY whose chain is shim, real `agy`, `sh`, reporter, with the pane token and stdin `{"conversationId":"<uuid>","cwd":"<absolute dir>"}`, when the reporter runs, then the PTY master reads one OSC 7577 sequence that `paneflow_program_resume::classify` accepts with that token (proof: `paneflow-host` `hook_program_resume::an_agy_hook_below_the_shim_records_the_exact_conversation_and_a_killed_host_resumes_it`: a real host PTY, the real shim and reporter, a shell-script `agy`; the host admits the record only after `classify` accepts it, on Linux in WSL)
- [x] Given that sequence, when it is parsed, then `pid` is the real agy's pid, `argv` decodes to `agy`, `--conversation`, `<uuid>`, and `cwd` decodes to the payload's directory (proof: same test reads the record: argv, owner pid written by the fake agy, `cwd` with source `Report`; and `program_resume::tests::a_report_names_the_shims_child_and_the_exact_conversation_argv`)
- [x] Given the same chain on Windows with the reporter under `cmd.exe`, when it runs, then the report is written to `CONOUT$` and the ConPTY master reads it whole (proof: live probe, Changelog 1.3, run again with the current `paneflow-resume.exe` in Changelog 1.6: both reports read whole and accepted by `classify`)
- [x] Given no `OSC7577_TOKEN`, when the reporter runs, then it exits 0 and writes nothing to the terminal (proof: `program_resume_reporter::without_a_pane_token_the_reporter_exits_cleanly_and_writes_nothing`, the built binary)
- [x] Given no `PANEFLOW_AI_PID`, or a value that is not an ancestor, when the reporter runs, then it exits 0 and writes nothing to the terminal (proof: `program_resume_reporter::without_a_shim_pid_or_with_one_off_the_ancestry_nothing_is_reported`, the built binary on Windows and Linux)
- [x] Given a direct child of the shim whose executable stem is not in the runtime's `process_aliases`, when the reporter runs, then nothing is written (proof: `program_resume::tests::a_shim_child_that_is_not_the_runtime_is_never_reported_for`)
- [x] Given a payload without `conversationId`, or with an empty value or one containing a control character, when the reporter runs, then nothing is written (proof: `program_resume::tests::missing_empty_or_control_character_ids_are_never_reported`)
- [x] Given a payload `cwd` that is relative, when the reporter runs, then the report has no `cwd` key (proof: `program_resume::tests::a_relative_cwd_is_left_out_of_the_report`)
- [x] Given an unknown slug argument, when the reporter runs, then it exits 0, writes nothing to the terminal, and the hook log records the unknown runtime (proof: `program_resume_reporter::an_unknown_runtime_is_named_in_the_hook_log_and_never_reported`)
- [x] Given any run, when it ends, then nothing was written to stdout, and the token appears neither on the terminal nor in the hook log (proof: every `program_resume_reporter` test asserts an empty stdout and a hook log without the token; `a_report_names_the_shims_child_and_the_exact_conversation_argv` asserts the sequence holds no token)

#### US-005: Antigravity hook installer and Settings row
**Description:** As an agy user, I want to install Paneflow's hook for agy from Settings or the CLI, so that resume works without editing agy's files by hand.

**Priority:** P1
**Dependencies:** Blocked by US-002, US-003, US-004

**Acceptance Criteria:**
- [x] Given a test home with no `.gemini/config/hooks.json`, when `paneflow integrations install antigravity` runs, then the file holds an entry named `paneflow` with one command per event of the descriptor's `[program_resume_hook].events` (`SessionStart`, `PreInvocation`), each running the reporter with `program-resume antigravity` and `timeout` 5 (proof: `paneflow-agent-integrations` `antigravity_cli::the_integrations_cli_installs_and_removes_the_antigravity_hook_entry` through `run_integrations_cli`, on Linux in WSL, and `integrations::tests::the_antigravity_install_writes_one_paneflow_entry_per_descriptor_event`)
- [x] Given a file with other named entries, when the install runs, then every other entry keeps its JSON value (proof: `integrations::tests::the_antigravity_install_keeps_every_other_named_entry`)
- [x] Given a `paneflow` entry pointing at an older reporter path, when the install runs, then the entry points at the current reporter and appears once (proof: `integrations::tests::an_antigravity_entry_with_an_older_reporter_is_repointed_once`)
- [x] Given that older entry and an installed marker, when the desktop's existing refresh `adopt_and_refresh_installed` runs (`crates/paneflow-agent-integrations/src/integrations.rs:827-836`), then the entry points at the current reporter and appears once (proof: `integrations::tests::the_desktop_refresh_repoints_an_installed_antigravity_entry`)
- [x] Given a file that is not valid JSON, when the install runs, then it fails with an error naming the file, and the file's bytes are unchanged (proof: `integrations::tests::a_malformed_antigravity_hooks_file_is_refused_and_left_byte_for_byte`)
- [x] Given an installed entry, when `paneflow integrations remove antigravity` runs, then only the `paneflow` entry is gone (proof: `the_antigravity_install_keeps_every_other_named_entry` and `antigravity_cli`)
- [x] Given Windows, when the entry is written, then its command is the quoted absolute path of `paneflow-resume.exe` (reworded in Changelog 1.4; was `paneflow-ai-hook.exe`) followed by `program-resume antigravity` (proof: `integrations::tests::the_antigravity_command_quotes_the_resume_reporter_on_every_platform`; the live probe in Changelog 1.3 ran that command form with the reporter then in `paneflow-ai-hook.exe`, and the probe in Changelog 1.6 ran it with `paneflow-resume.exe`)
- [x] Given Linux or macOS, when the entry is written, then its command runs `<home>/bin/paneflow-resume` directly, shell-quoted (reworded in Changelog 1.4; was the `paneflow-ai-hook.sh` wrapper) (proof: `the_antigravity_command_quotes_the_resume_reporter_on_every_platform`, with a path holding a space, and `antigravity_cli`, on Linux in WSL)
- [x] Given the resume reporter missing from `<home>/bin`, when the install runs, then it is refused naming the missing reporter (added in Changelog 1.4) (proof: `integrations::tests::an_antigravity_install_without_the_resume_reporter_is_refused`)
- [x] Given Settings › Agents, when the Antigravity row is shown, then its state is Installed or Not installed, not detection only (proof: `integrations::tests::the_antigravity_row_reports_installed_or_not_installed_never_detection_only`, on the status Settings reads, see Changelog 1.3)

#### US-006: agy in hook mode, restored after a host loss on Linux
**Description:** As an agy user on Linux, I want my agy pane to come back in the same conversation after the host dies, so that a crash or update costs me nothing.

**Priority:** P0
**Dependencies:** Blocked by US-003, US-004

**Acceptance Criteria:**
- [x] Given `runtimes/antigravity/runtime.toml`, when the catalog is generated, then antigravity's reporting mode is `hook` with `config` `antigravity` (proof: `runtime_catalog::tests::antigravity_reports_its_resume_through_its_hook_with_one_trusted_template`)
- [x] Given that catalog, when its hook table is read, then `events` is `SessionStart`, `PreInvocation` and `session_id_field` is `conversationId` (proof: same test)
- [x] Given that catalog, when its resume templates are read, then `session_argv` is `["agy", "--conversation", "{session_id}"]` and `native_argv` holds exactly that one template (proof: same test)
- [x] Given antigravity's `session_id_pattern`, when it is matched, then it accepts `89169f59-ed6b-4397-b314-c3cea259fb35` and rejects `89169f59` (proof: same test)
- [x] Given the descriptor, when Settings › Agents lists it, then its summary reads "Paneflow shows Antigravity's turn status from the OSC 7501 reports agy sends, and resumes the exact conversation after a host loss through OSC 7577 once its Paneflow hook is installed." (proof: `integrations::tests::the_antigravity_status_names_its_turn_status_and_its_hook_resume`)
- [x] Given a hosted Linux pane running a fake `agy` through the shim that runs the reporter with a UUID payload, when `paneflow session inspect` runs, then the record argv is `agy --conversation <uuid>` (proof: `hook_program_resume::an_agy_hook_below_the_shim_records_the_exact_conversation_and_a_killed_host_resumes_it`, on Linux in WSL)
- [x] Given that record, when the host is killed with `SIGKILL` and the desktop restores the session, then the pane runs `agy --conversation <uuid>` and shows no offer banner (proof: same host test for the run, and `program_resume_tests::an_agy_conversation_reported_by_its_hook_resumes_without_a_banner_in_ask_mode` for the desktop decision, see Changelog 1.3)
- [x] Given a payload id that does not match the UUID pattern, when the session is restored, then the command is offered in a banner and not run (proof: `program_resume_tests::an_agy_id_outside_the_uuid_pattern_is_offered_and_not_run`)
- [x] Given the fake agy exits on its own before the host loss, when the session is restored, then the pane is a plain shell (proof: `hook_program_resume::an_agy_that_exits_on_its_own_leaves_no_record_to_resume`, on Linux in WSL)
- [x] Given `agents.restore_conversations = false`, when the session is restored, then the command is offered and not run (proof: `program_resume_tests::turning_conversation_restore_off_offers_an_agy_conversation`)

#### US-011: Resume helper `paneflow-resume`
**Description:** As a maintainer, I want every resume piece in one helper named for it, so that `paneflow-ai-hook` keeps its size cap and its name says what it does.

**Priority:** P0
**Dependencies:** Blocked by US-004

**Acceptance Criteria:**
- [x] Given the workspace, when `paneflow-resume` builds, then it holds the launcher, the OSC 7577 reporter and the `session.resume_attempt` relay, and neither `paneflow-shim` nor `paneflow-ai-hook` holds any of them (proof: `crates/paneflow-resume/src/{launcher,report,attempt}.rs`; `paneflow-shim` no longer depends on `paneflow-resume-handoff`, and `paneflow-ai-hook`'s manifest is back to HEAD)
- [x] Given a handoff, when the launcher runs, then it behaves as the shim copy did: exit 126 on an invalid handoff, 127 on a missing program, exec with the exact argv, and one `session.resume_attempt` per outcome (proof: `paneflow-resume` `launcher::` tests, moved from `paneflow-shim`'s `resume_launcher.rs`, now asserting the requests a mock host receives, on Windows and on Linux in WSL; `paneflow-host` `program_resume_launch::` 11 tests on the built binary, on Linux in WSL)
- [x] Given a resumed program, when the launcher reports, then the host accepts the call in process as a `Pane` principal of the same session (proof: `program_resume_launch::a_killed_host_resumes_the_program_in_bash_with_its_exact_argv_and_hands_it_the_record` and `resume_calls_from_outside_the_window_or_outside_the_pane_are_refused`)
- [x] Given `release-min` on Linux x86_64, when `scripts/check-helper-sizes.sh` runs, then `paneflow-resume` is under its own 512 KiB cap and stays out of the shim and hook pair total (proof: measured 442,616 B, pair 774,288 B, Changelog 1.4; `scripts/test-ci-scripts.sh` cases for the resume cap, its absence and an unreadable cap)
- [x] Given the Windows release, when the helpers are staged, then `paneflow-resume.exe` is built, signed, verified and shipped as its own artifact, not a copy of the shim (proof: `scripts/build-windows-helpers.ps1`, `stage-windows-helpers.ps1`, `verify-windows-authenticode.ps1`; `packaging_tests::windows_packaging_signs_and_ships_the_resume_helper_as_its_own_binary`)
- [x] Given the desktop, when it extracts helpers, then `paneflow-resume` lands in the versioned cache and in `home/bin` beside the hook (proof: `ai_hooks::extract` tests; since Changelog 1.6 `src-app/build.rs` restages it when `crates/paneflow-resume` changes)
- [x] Given the release, when crate licenses, candidate manifests and the glibc floor are produced, then they cover `paneflow-resume` (proof: `scripts/generate-crate-licenses.sh` roots, `candidate-manifest.{sh,ps1}`, `release-linux.yml`; `test-ci-scripts.sh` candidate manifest case)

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
- [x] Given a report whose owner pid runs under the host's user SID and belongs to the pane, when the host admits it, then it is admitted
- [x] Given the pid of a process running as LocalSystem, when the host's owner check runs on it, then it is rejected
- [x] Given a pid whose token cannot be opened, when the owner check runs, then it is rejected
- [x] Given a pid that exited before the check, when the owner check runs, then it is rejected (review, Changelog 1.10: also when a handle still keeps the exited process's object, `a_process_that_exited_while_a_handle_keeps_it_never_runs_as_this_user`)

#### US-009: Resume delivery for cmd.exe panes
**Description:** As a cmd user on Windows, I want resumes to run in my cmd pane, so that cmd is not the one shell where programs never come back.

**Priority:** P2
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a record and a cmd pane, when the pane restarts with a resume handoff, then the pane's arguments are `/k` and the absolute path of `resume-<attempt>.cmd` in the session directory, and do not include `/d`
- [x] Given that pane, when the launcher runs the record's 9-element argv from `tasks/prd-program-resume.md` US-015, then the dumped argv equals it element for element (reworded in Changelog 1.7: elements 1 to 8 are equal; element 0 is the absolute path of the resolved program, whose stem is the record's argv[0], because the Windows launcher spawns the resolved path and Windows has no separate argv[0])
- [x] Given a script path containing any of `&<>()@^|%"`, when delivery is planned, then no delivery happens and the pane shows the existing offer banner (Changelog 1.7: the record is blocked `shell_unsupported`, so the pane shows the existing blocked banner, "This shell cannot resume programs"; `!` is refused too, and the launcher path is checked the same way)
- [x] Given an attempt that started or failed, when it ends, then no `resume-*.cmd` file remains in the session directory
- [x] Given a catalog conversation in a cmd pane, when it resumes, then it uses the same delivery

#### US-010: Live agy resume on Windows (validation)
**Description:** As a Windows agy user, I want the whole path proven on Windows hardware, so that resume works on the platform where the protocol probes ran.

**Priority:** P1
**Dependencies:** Blocked by US-005, US-006, US-008, US-009. External: `tasks/prd-program-resume.md` US-027, US-028, US-029

**Acceptance Criteria:**
- [x] Given Windows 11 x64 with the token gate lifted and the integration installed, when a real agy pane in pwsh runs one prompt, then `paneflow session inspect` shows `agy --conversation <id>`, and `<id>` is the id agy prints at exit (2026-12-08: blocked first because the Store PowerShell's children leave the pane job, Changelog 1.8; proven after the `paneflow_peer::classify` fix with conversation `20690fe8-9ace-4627-a365-3490c4e43070`, Changelog 1.9)
- [x] Given that pane, when the dev host is stopped by its PID and the session restored, then agy reopens the same conversation in pwsh (2026-12-08, Changelog 1.9)
- [x] Given a cmd pane, when the same steps run, then agy reopens the same conversation in cmd (2026-12-08, conversation `dd97f433-c045-4658-96c4-d343212e93ae`, Changelog 1.8)
- [x] Given a WSL pane running agy, when a prompt runs, then no record appears (2026-12-08, the Windows agy through interop; agy is not installed inside WSL, Changelog 1.8)
- [x] Given the gate still closed, when this story is attempted, then it is set to BLOCKED naming `tasks/prd-program-resume.md` US-027 (2026-12-08: BLOCKED, US-027 is TODO and `advertised_on_this_platform` still returns false on Windows)

---

### EP-004: Linux validation (final)

Every check that needs a real, signed-in agy on Linux runs here, after the code epics, on Arthur's Fedora machine or in WSL. The code epics are proven on the Windows host and by the automated tests in WSL (Changelog 1.5).

**Definition of Done:**
- Every US-012 result is recorded in this PRD's Changelog, A1, A2, A3 and A7 are settled on Linux, and US-005's `post_install_step` follows the observed A1.
- US-007 passed on Linux. A failed or blocked check keeps the epic open.

#### US-012: Validate agy hooks through the shim on Linux (validation)
**Description:** As a maintainer, I want A1, A2, A3 and A7 settled on a real Linux agy, so that the reporter and installer rest on observed behavior.

**Priority:** P0
**Dependencies:** Blocked by US-002, US-005. External: a signed-in agy on Linux

**Acceptance Criteria:**
- [x] Given agy 1.5.25 or later on Linux, started through the Paneflow shim in a dev instance, and a test entry in `~/.gemini/config/hooks.json` of that dev home, when a first prompt runs in an untrusted folder, then whether the `SessionStart` and `PreInvocation` commands ran, or the approval step agy showed (quoted verbatim), is recorded in this PRD's Changelog (moved from US-002 in Changelog 1.5) *(Changelog 1.12: both commands ran; the only step was agy's folder trust prompt, quoted there, which also appears with no hooks)*
- [x] Given that hook on Linux, when it opens `/dev/tty` for writing and writes a test OSC 7577 report signed with the pane token, then whether `paneflow session inspect` shows the record is recorded (moved from US-002 in Changelog 1.5) *(Changelog 1.12: shown, read through `paneflow resume records --session`)*
- [x] Given that Linux hook, when it reads its ancestry, then whether the direct child of the `PANEFLOW_AI_PID` process is the real `agy` is recorded (moved from US-002 in Changelog 1.5) *(Changelog 1.12: yes)*
- [x] Given a `PreInvocation` hook that sleeps 2 s, when a prompt is sent, then whether the `working` report comes more than 2 s later than without the sleep is recorded. 2 s is far above the observed 40 to 60 ms from Enter to `working` (R1), so a wait is unambiguous (moved from US-002 in Changelog 1.5) *(Changelog 1.12: no, `working` comes before the hook ends; the turn itself lengthens by 2 s)*
- [x] Given this story recorded an approval step, when the row is shown, then that step is its `post_install_step` (moved from US-005 in Changelog 1.5) *(not applicable: no approval step was recorded, Changelog 1.12)*
- [x] Given this story recorded no approval step, when the row is shown, then it shows no post-install step (moved from US-005 in Changelog 1.5) *(the installer prints no step and `the_antigravity_row_reports_installed_or_not_installed_never_detection_only` asserts `post_install_step` is `None`)*
- [x] Given any check that fails, when the result is recorded, then the stories it invalidates (US-004, US-005) are set to BLOCKED with the reason (copied from US-002 in Changelog 1.5) *(no US-012 check failed; the reporter defect US-007 found is fixed, Changelog 1.12)*

#### US-007: Live agy resume on Linux (validation)

Moved from EP-002 in Changelog 1.5; its macOS criteria are US-014.
**Description:** As a maintainer, I want the whole path proven with a real agy, so that the fake-agy test is not the only evidence.

**Priority:** P1
**Dependencies:** Blocked by US-012, US-005, US-006

**Acceptance Criteria:**
- [x] Given a Linux dev instance with the integration installed, when a real agy pane runs one prompt, then `paneflow session inspect` shows `agy --conversation <id>`, and `<id>` is the id agy prints at exit *(Changelog 1.12: `a72630f0-…`, printed as `agy --conversation=a72630f0-…`)*
- [x] Given that pane, when the dev host is stopped by its PID with `SIGKILL` and the session restored, then agy reopens the same conversation *(Changelog 1.12: twice, the second time after the reporter fix)*
- [x] Given that pane, when `/clear` runs and one more prompt is sent, then the record holds the new conversation id *(Changelog 1.12: `eeaa7491-…`, trusted, after the reporter fix)*
- [x] Given a record edited to a UUID agy does not know, when the session is restored, then the restore runs `agy --conversation <that id>` once, no second attempt runs (the record reads `already_tried`), and the conversation agy opens instead becomes the pane's record once agy reports it *(reworded in Changelog 1.13; passed in the run of Changelog 1.12: one attempt, then the trusted record `agy --conversation f2545ca4-a8d3-4771-a79d-0906f0f44833`)*


---

### EP-005: macOS validation (final)

The same checks on the rented Scaleway Apple silicon Mac, after EP-004.

**Definition of Done:**
- Every US-013 result is recorded in this PRD's Changelog, and A1, A2, A3 and A7 are settled on macOS.
- US-014 passed. A failed or blocked check keeps the epic open.

#### US-013: Validate agy hooks through the shim on macOS (validation)
**Description:** As a maintainer, I want the Linux findings confirmed on a real macOS agy, so that resume rests on observed behavior on every Unix platform.

**Priority:** P0
**Dependencies:** Blocked by US-012. External: a signed-in agy on the Scaleway Mac

**Acceptance Criteria:**
- [ ] Given the macOS Scaleway Apple silicon host and the same global entry, when a first prompt runs in an untrusted folder, then whether the commands ran, or the approval step quoted verbatim, is recorded (moved from US-002 in Changelog 1.5)
- [ ] Given that macOS hook, when it writes the signed test report to `/dev/tty`, then whether `paneflow session inspect` shows the record is recorded (moved from US-002 in Changelog 1.5)
- [ ] Given that macOS hook, when it reads its ancestry, then whether the direct child of the `PANEFLOW_AI_PID` process is the real `agy` is recorded (moved from US-002 in Changelog 1.5)
- [ ] Given a macOS result that differs from US-012's on A1, when it is recorded, then US-005's `post_install_step` covers both platforms or names each one (added in Changelog 1.5)
- [ ] Given any check that fails, when the result is recorded, then the stories it invalidates (US-004, US-005) are set to BLOCKED with the reason (copied from US-002 in Changelog 1.5)

#### US-014: Live agy resume on macOS (validation)
**Description:** As a macOS agy user, I want the whole path proven on a real Mac, so that the Linux run is not the only Unix evidence.

**Priority:** P1
**Dependencies:** Blocked by US-007, US-013

**Acceptance Criteria:**
- [ ] Given macOS on the Scaleway host, when a real agy pane runs one prompt, then `paneflow session inspect` shows `agy --conversation <id>` with the id agy prints at exit (moved from US-007 in Changelog 1.5)
- [ ] Given that macOS pane, when the dev host is killed by its PID and the session restored, then agy reopens the same conversation (moved from US-007 in Changelog 1.5)

## Open Questions

- **Upstream request to Google.** Ask for three things. (1) Native OSC 7577 reporting of `agy --conversation <id>` on new, resumed, cleared and forked conversations. (2) Removing `OSC7577_TOKEN` from tool subprocesses (A5). (3) A fork flag. When (1) ships, antigravity moves from `hook` to `native` and the installer removes its entry. Arthur files it; the reply drives no story here.
- **Merge EP-003 into `tasks/prd-program-resume.md` EP-007?** Keeping them apart avoids rewriting a tracked PRD. The cost is a cross-PRD dependency on US-010. Arthur decides. Either way, US-027 there should depend on US-008 here.
- **IPC fallback.** If US-002 finds no controlling terminal for hooks on a Unix platform, should the reporter send the signed report body to the host over IPC, for verification with the pane token? Decide after US-012 and US-013.

## Files NOT to Modify

- `vendor/**`: upstream copies. US-009's script delivery exists precisely to avoid changing portable-pty's quoting.
- `native/**`: pinned engine and ConPTY archives.
- `crates/paneflow-program-resume/src/parse.rs`, `crates/paneflow-program-resume/src/verify.rs`: the certified protocol core. The reporter only calls `encode.rs` and `classify`.
- `src-app/src/terminal/program_resume.rs`: the restore decision is reused unchanged. agy enters it through `native_argv`.
- `runtimes/pi/runtime.toml`, `runtimes/claude-code/**`, `runtimes/codex/**`: other agents are out of scope.
- `crates/paneflow-shim/src/main.rs`: agy needs no argument rewriting.
[/PRD]
