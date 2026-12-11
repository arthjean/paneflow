[PRD]
# PRD: Mistral Vibe integration through declared identity and open terminal protocols

## Changelog

| Version | Date | Author | Change |
|---|---|---|---|
| 1.0 | 2026-12-10 | Arthur Jean | Initial PRD, from the Paneflow code at `0e025a6f`, the Mistral Vibe code at `56f94359` (tag `v3.2.2`), a live probe of vibe 3.2.2 on Windows 11, and the Rex documentation. A launcher-aware owner check for resume reports, a Mistral Vibe descriptor with turn status and exact resume, a complete Settings › Agents row, vibe sessions in the sessions sidebar, a proven upstream change for OSC 7501 on Windows, then a Fedora validation epic and a final CI epic that proves macOS. 7 epics, 18 stories. Departures: `tasks/prd-rex-protocol-alignment.md` TD-04 and TD-05 and its Changelog 1.7 point 6 (three parent kinds, an owner must be the program or its interpreter), `runtimes/README.md` (`display.status_since` is a single version, session readers are a closed list), and the exploration report of 2026-12-10, which planned an upstream pull request that Mistral Vibe does not accept (F11). See TD-01, TD-02, TD-03 and TD-07. |
| 1.1 | 2026-12-10 | Arthur Jean | EP-001 implemented (IN_REVIEW). `OwnerFacts.parent_programs` records, per parent, its executable and its first argument that does not start with `-` (`ParentProgram`), read at admission and checked against the parent's start time; `check_program` takes the runtime's `exec_into` names and a new `FileView::real_path`; `[resume] exec_into` is generated into `RuntimeResume.exec_into` and the host looks it up from the report's argv[0] through `ResumeConfig.handoffs`. Departures: (1) the US-001 Linux test uses `/bin/sh <script>` and the Windows test `powershell.exe -File <script>`, real interpreters available on every runner, instead of `python`; (2) the US-004 host tests run the session host in process and judge the stored record with `resume_rules::decide` and an injected `ExecHandoff` for `x`, since no catalog runtime is named `x`; the restore through a killed host with the real catalog is US-008; (3) locally, clippy ran on the three touched crates (`paneflow-program-resume`, `paneflow-host`, `paneflow-agent-config`) on Windows and in WSL rather than on the workspace, and `check-helper-sizes.sh` was not run (every runtime gains an empty `exec_into` slice); both are left to CI in EP-007; (4) the US-001 macOS criterion stays open until the macOS CI leg runs it; (5) the `runtimes/README.md` entry for `exec_into` waits for US-029 of `tasks/prd-rex-protocol-alignment.md` (still TODO), per the Constraint. An exec handoff now fails when the owner's real path cannot be resolved. |
| 1.2 | 2026-12-10 | Arthur Jean | EP-001 reviewed and DONE. One blocking defect fixed: the direct parent vouched for its owner through any branch of `runs`, so a parent whose executable is the program file itself made its child the program. Paneflow's own shim, when it is not recognized as one (outside the host's helper folder), then trusted a `/bin/sh` script below it, and the existing Linux test `hook_program_resume::an_agy_hook_below_the_shim_records_the_exact_conversation_and_a_script_agy_stays_untrusted` failed (`Prepared` instead of `Refused`). The direct parent now counts as the program only when it is an interpreter whose script is the program (`parent_interprets` in `program.rs`); a parent that is the program file still exempts itself from `wrapped`. Regression test `rules_program::a_program_file_that_spawns_a_script_owner_does_not_vouch_for_it`, red then green. This departs from TD-01's wording ("when its direct parent does"): every launcher TD-01 targets is interpreted (vibe's Python, npm's node script), and a native launcher that spawns its program declares it through `exec_into` (TD-02). The macOS run of US-001's admission test moves to US-018, like US-004's. Gates of the review: `cargo fmt --check`, clippy on the three touched crates on Windows and in WSL Ubuntu 26.04, the engine and catalog suites and the resume tests of `paneflow-host` on both, `check-helper-sizes.sh` in WSL (shim 403,904 B, ai-hook 372,480 B, resume 488,032 B, all under their caps), source hygiene and wall-clock. Workspace clippy was not run locally (no `src-app` code changed; EP-007 runs it). |
| 1.3 | 2026-12-11 | Arthur Jean | EP-002 implemented: US-005 to US-009 IN_REVIEW. `display.status_since` takes a single version or a table per platform (`StatusSince` in `build_support.rs`, `RuntimeStatusSince` and `RuntimeStatusSupport` in `runtime_catalog.rs`), and the sidebar's no-status tooltip says when an agent never reports on the current platform (`no_status_tooltip_on`). `runtimes/vibe/runtime.toml` declares Mistral Vibe with the values of TD-04 and TD-05; `packaging/wix/main.wxs` and `scripts/stage-windows-helpers.ps1` ship its shim. Departures: (1) the live Windows run found that vibe 3.2.2 reports its argv[0] as `C:\Users\Arthur\.local\bin\vibe`, without `.exe`, which the engine refused (`program_not_found`): an absolute Windows program path now resolves through the recorded `PATHEXT` like a bare name (`resolve` in `program.rs`), proven red then green by `rules_program::an_absolute_windows_path_without_an_extension_resolves_through_the_recorded_pathext`, and a Unix absolute path still resolves only as written; (2) the descriptor leaves out `[sessions]` (EP-004) and the badge tiles (EP-003), and `icon_asset_path` names `agents/vibe.svg`, which US-010 adds; (3) US-008's "default ask mode" is read as the default config, whose mode is now `on` (`ask` maps to it); (4) US-009 turns session logging off through `VIBE_SESSION_LOGGING__ENABLED=false` (vibe's `VIBE_` environment layer, `__` nesting) instead of editing the user's config; (5) US-006's row criteria are proven by the worker tests, `cfg(unix)` and run in WSL Ubuntu 26.04, plus the live Windows row; (6) the `runtimes/README.md` entries for `exec_into`, the per-platform `status_since` and the `vibe` descriptor wait for US-029 of `tasks/prd-rex-protocol-alignment.md` (still TODO), per the Constraint; (7) the US-007 Windows token criterion is proven live by US-009's pane (shim on `PATH`, 43-character token, reports received). US-009 first stopped on the account: the key in `~/.vibe` was a Studio key, which draws on the API allowance the Free plan does not include, so vibe refused every model with `requires a plan upgrade`; a key generated under Code › Extensions › Vibe CLI › Clés API Vibe draws on the Vibe allowance (8.50 € a month on Free) and unblocked it on 2026-12-12. Two findings of the live run, left open for a decision: (a) vibe stores the approval policy in the session, so a restore that drops `--auto-approve` still resumes in auto-approve, and the restarted vibe reports `--approval-policy auto-approve`; TD-05's intent (a restore never re-grants approval) would need the rule to add `--approval-policy ask` rather than only drop flags; (b) after a restore the pane loses its agent row (`paneflow ps` reads `vibe unknown_running`, no pane; the sidebar reads "No agents running"), because the row came from the launch shim and the restart runs vibe's launcher by its absolute path; this holds for any runtime without a hook adapter. A4, keys of the 3.2.2 session `20057289-d6ac-b1cf-5ca9-36c21fdd6efd` read on 2026-12-12: `archived_at`, `artifacts`, `awaiting_answer_from`, `bumped_at`, `checkout_root`, `child_sessions`, `cleared_into`, `config` (`active_model`, `model_name`), `context_tokens`, `context_tokens_position`, `created_worktree`, `dismissed_artifacts`, `earlier_session_ids`, `end_time`, `environment` (`working_directory`), `experiments`, `git_branch`, `git_commit`, `import_provenance`, `loops`, `origin_directory`, `owed_replies`, `parent_session_id`, `pending_context_notes`, `pinned_at`, `project`, `repository_root`, `retried_turn_ids`, `runtime`, `runtime_path`, `seen_at`, `session_id`, `skill_pins`, `spawned_by_session_id`, `start_time`, `started_by_session_id`, `started_session_ids`, `title`, `title_source`, `unseen_at`, `username`, `worktrees`; every key of F10 is still there. The three October sessions held a subset: `archived_at`, `bumped_at`, `child_sessions`, `config`, `created_worktree`, `end_time`, `environment` (`working_directory`), `experiments`, `git_branch`, `git_commit`, `import_provenance`, `loops`, `origin_directory`, `parent_session_id`, `pinned_at`, `seen_at`, `session_id`, `start_time`, `title`, `title_source`, `unseen_at`, `username`; 3.2.2 cannot load those sessions. vibe 3.2.2's session ids are 8-4-4-4-12 hex but not RFC 4122 (`20057289-d6ac-b1cf-...`), which the rule's pattern accepts. Live facts on Windows: `VIBE_HOME` is honored by vibe-rs; without a saved session vibe reports its launch argv, with no `--resume`, and the restore refuses it (`no_rule`). Gates: `cargo fmt --check`; clippy `-D warnings` on `paneflow-agent-config`, `paneflow-host`, `paneflow-shim`, `paneflow-serve`, `paneflow-program-resume` and `paneflow-app` on Windows, and on the first five in WSL Ubuntu 26.04; the targeted suites on Windows and 217 of 217 in WSL; `check-helper-sizes.sh` in WSL (shim 404,000 B, ai-hook 372,624 B, resume 490,488 B, all under their caps); source hygiene; wall-clock. |
| 1.4 | 2026-12-11 | Arthur Jean | EP-002 reviewed and DONE (US-005 to US-009). No blocking defect. Two fixes: (1) `RuntimeStatusSince::on_current_platform` had no caller (the sidebar goes through `no_status_tooltip_on` and `current_platform()`), so it was removed; (2) `worker_vibe_status::a_foreground_vibe_rs_process_is_the_mistral_vibe_runtime` sent an `app=vibe` report before reading the row, so it could not tell process detection from the report; it now prints a plain title instead and asserts that the row holds no declared status, which proves the `vibe-rs` process alias alone names Mistral Vibe. The two findings of Changelog 1.3 stay open for Arthur: (a) the restore drops `--auto-approve` but vibe restores the approval policy from the session, so a resumed vibe runs with the policy the user chose for that session (not a raised privilege, but TD-05's dropped flags do not bound it); (b) on Windows the restored pane loses its agent row because the row came from the launch shim and the restart runs the launcher by its absolute path. Until EP-003 lands, `agents/vibe.svg` does not exist and `vibe_button_visible` is not in the schema, so a release cut between the two epics would draw Mistral Vibe without its icon. Gates of the review, after the last change: `cargo fmt --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings` on Windows 11 and in WSL Ubuntu 26.04 (a clone of `5ae27871` plus the epic's files); nextest on `paneflow-agent-config`, `paneflow-program-resume`, `paneflow-shim`, the resume tests of `paneflow-host` and the tooltip tests of `paneflow-app`, 447 of 447 on Windows, and the same plus `worker_vibe_status`, `program_resume_launch` and `hook_program_resume`, 477 of 477 in WSL; `check-helper-sizes.sh` in WSL (shim 404,000 B, ai-hook 372,624 B, resume 490,488 B, all under their caps); source hygiene; wall-clock. The live Windows evidence of US-009 is the implementer's record (Changelog 1.3), not re-observed by the review. |
| 1.5 | 2026-12-11 | Arthur Jean | EP-003 implemented: US-010 to US-013 IN_REVIEW. `[update] pypi_package` is generated into `RuntimeUpdate.pypi_package` (exclusive with `npm_package` and `latest_argv`, validated as a PyPI project name); `agent_updates.rs` reads the latest stable release from the PEP 691 Simple API (`pypi_latest_version`, `latest_stable_release`) and plans `UpdateMethod::Uv` (`uv tool upgrade <package>`) when the executable's real path lies in `<uv tool dir>/<package>/` or the package's `uv-receipt.toml` lists it as an entry point (`plan_update_with_uv_tools`, `uv_tool_dir`, `uv_tool_owns`). Vibe declares its tiles, `agents/vibe.svg` and `vibe_button_visible` (schema and loader). `needs_hook_helpers` lets the CLI (`launch.rs`, `run_integrations_cli`) and the Settings switch (`integration_binaries`) install a skill-only runtime without extracting the hook helpers, which closes `tasks/prd-fx-integration.md` Changelog 1.8. Departures: (1) the CLI verb is `paneflow integrations remove`, not `uninstall`; (2) a non-boolean `*_button_visible` value is reported as a load warning by `loader::agent_button_visibility_errors` and the button keeps its default, since the loader logs schema errors rather than refusing the file; (3) "stable" means all-numeric dotted versions, so post-releases and dev releases are skipped like pre-releases, and a `yanked` reason string counts as yanked; (4) the live US-013 run could not use the installed vibe (Non-Goals): a scratch uv tool folder held vibe 3.2.2 (`UV_TOOL_DIR`, `UV_TOOL_BIN_DIR`, its `bin` first on `PATH`), with the `==3.2.2` specifier that `uv tool install mistral-vibe==3.2.2` writes removed from its receipt so it matches the real install's unpinned receipt; the installed vibe stayed at 3.2.2; (5) two launcher tests were red on `main` before this epic, because their Windows lists predate Grok on Windows (`20f93ca1`) and Mistral Vibe (EP-002): `launch_presets_follow_catalog_platforms_without_hiding_presentation` and `fx_is_offered_on_linux_and_macos_and_never_on_windows` now expect both, and the visibility reference table and the installer list gained vibe; (6) the US-010 commit message criterion stays open until the epic is committed; (7) no `CHANGELOG.md` entry, like EP-001 and EP-002. Finding: on Windows, `paneflow integrations install <any agent>` under an isolated `PANEFLOW_HOME` still purges the legacy `paneflow` MCP entries of the real `~/.claude.json` and `~/.codex/config.toml` (MCP removal PRD); the live run removed them and they were restored by hand. Gates, after the last code change: `cargo fmt --check`; clippy `--all-targets -D warnings` on `paneflow-agent-config`, `paneflow-agent-integrations`, `paneflow-config` and `paneflow-app` on Windows 11 and in WSL Ubuntu 26.04 (a clone of `95604464` plus the epic's files); nextest on the three crates, 450 of 450 on Windows and 461 of 461 in WSL (`tests/vibe_cli.rs` included), and on the `agent_updates`, `agent_launcher` and Settings agents tests of `paneflow-app`, 162 of 162 on Windows and 98 of 98 in WSL; `check-helper-sizes.sh` in WSL (shim 404,000 B, ai-hook 372,624 B, resume 490,856 B, all under their caps); source hygiene; wall-clock. Workspace clippy and the full suites are left to EP-007. |
| 1.6 | 2026-12-11 | Arthur Jean | EP-003 reviewed and DONE (US-010 to US-013). The last open criterion of US-010 closed once Arthur authorized the commit: `d22fc273` adds `agents/vibe.svg` and its message names `distribution/zed/icons/mistral_vibe.svg` and Apache-2.0. One blocking defect fixed: Settings saves the update method `uv` under `agents.update_methods`, but `schemas/paneflow.schema.json` listed only `auto`, `self`, `npm`, `bun`, `pnpm`, `yarn` and `script`, so a config holding Mistral Vibe's chosen method failed the public schema in an editor. The enum and its description now name `uv`, and `agent_updates::tests::the_public_schema_accepts_every_update_method_settings_can_save` pins the enum to `UpdateMethod::ALL` (red then green). `runtimes/README.md` documents `pypi_package` in the `[update]` paragraph (the Constraint defers only `exec_into`, the per-platform `status_since` and the `vibe` reader). Reverified by the review: the two tiles hash identically to the live `/mistral.svg` and `/mistral-dark.svg`, and the ten paths of `agents/vibe.svg` match `distribution/zed/icons/mistral_vibe.svg` of the local mistral-vibe clone. The live Windows runs of US-011 and US-013 are the implementer's record (Changelog 1.5), not re-observed. Outside the epic, left for Arthur: the MCP purge of the real `~/.claude.json` and `~/.codex/config.toml` under an isolated `PANEFLOW_HOME` (Changelog 1.5), and the Spaces tab's `integration_binaries` (`src-app/src/settings/tabs/spaces.rs`), which still extracts the hook helpers before installing every runtime of a target, so a failed extraction also fails skill-only runtimes there. Gates of the review, after the last change, on Windows 11: `cargo fmt --check` on the touched crates and files; `cargo clippy -p paneflow-agent-config -p paneflow-agent-integrations -p paneflow-config -p paneflow-app --all-targets --locked -- -D warnings`; nextest `--profile ci` on the three crates, 450 of 450, and on the `agent_updates`, `agent_launcher`, Settings agents and editor schema tests of `paneflow-app`, 99 of 99; source hygiene; wall-clock. The review's changes touch no `cfg(unix)` code, so the implementer's WSL run (Changelog 1.5) stands for Linux. |
| 1.7 | 2026-12-11 | Arthur Jean | EP-004 implemented: US-014 IN_REVIEW. `[sessions] reader = "vibe"` joins the closed reader enum (`SessionReader::Vibe` in `build_support.rs`, `RuntimeSessionReader::Vibe`), and `src-app/src/vibe_sessions.rs` reads `<save_dir>/unified/*/meta.json` as TD-08 describes, dispatched from `agent_sessions::read_sessions_for_cwd_with_omitted`, so the sessions sidebar lists Mistral Vibe with no change of its own. Details the PRD left open: (1) `save_dir` follows vibe's own resolution: a leading `~` expands to the home folder, and a relative value, which vibe resolves against its process folder, is read against the workspace folder; a `config.toml` above 1 MiB or not TOML is ignored and logged, and the default store is read; `VIBE_HOME` also expands a leading `~`; (2) an unreadable, oversized or invalid `listing-summary.json` counts as no summary, so the session is listed, like a missing one (TD-08); (3) skipped sessions are logged and not added to the sidebar's "older sessions hidden" count, which counts only sessions past the cap (F13); the Grok reader adds them, so the two readers differ there; (4) a session with none of the three timestamps sorts last; vibe writes every stamp in UTC with `+00:00`, so the string order the sidebar uses is the time order; (5) the fixture store writes its folders as the placeholders `@WORKSPACE@` and `@ELSEWHERE@`, which the tests replace with a folder of the host OS; (6) the `runtimes/README.md` entry for the `vibe` reader waits for US-029 of `tasks/prd-rex-protocol-alignment.md`, per the Constraint (Changelog 1.6). Gates, after the last code change: `cargo fmt --check`; `cargo clippy -p paneflow-agent-config -p paneflow-app --all-targets --locked -- -D warnings` on Windows 11, and the same plus `paneflow-shim` in WSL Ubuntu 26.04 (a clone of `6e34540a` plus the epic's files); nextest `--profile ci` on `paneflow-agent-config` (138 of 138) and the reader, sidebar, catalog and Mistral Vibe tests of `paneflow-app` (78 of 78) on Windows, and 190 of 190 plus `paneflow-shim` 57 of 57 in WSL; `check-helper-sizes.sh` in WSL (shim 404,000 B, ai-hook 372,624 B, resume 490,856 B, all under their caps); source hygiene; wall-clock. Workspace clippy and the full suites are left to EP-007. No live run against a real vibe store in the sidebar: the visual pass is Arthur's. |
| 1.8 | 2026-12-11 | Arthur Jean | EP-004 reviewed and DONE. One blocking defect fixed: the reader listed archived sessions, which vibe's own picker hides (`vibe/cli-rust/src/sessions_page/model.rs:135`, `session.archived_at.is_some() != query.archived`, the archived view off by default) and its app server drops unless asked (`vibe/app_server/_session_projection.py:837-838`, `include_archived`). F10 and TD-08 missed that filter, against the goal of reading the store "with the filters vibe applies to its own picker": a session whose `meta.json` holds a non-null `archived_at` is now not listed, like a subagent session, and not counted as skipped. Proven red then green by `vibe_sessions::tests::an_archived_session_is_not_listed`, a criterion added to US-014. Left open, not blocking: (1) the reader takes `session_logging.save_dir` from `$VIBE_HOME/config.toml` only, while vibe merges more layers (a trusted project's `.vibe/config.toml`, the organization's config, the `VIBE_` environment layer), so a store moved by another layer lists nothing, as in the A6 limitation; (2) vibe's picker also hides a session whose folder no longer exists (`cwd_missing`), which the reader still lists when its origin is the workspace; (3) a relative `VIBE_HOME` resolves against Paneflow's process folder where vibe resolves it against its own. Gates after the fix, on Windows 11: `cargo fmt --check`; `cargo clippy -p paneflow-agent-config -p paneflow-app --all-targets --locked -- -D warnings`; nextest `--profile ci` on `paneflow-agent-config` and the vibe, sessions, catalog and resume tests of `paneflow-app` (385 of 385); source hygiene; wall-clock. The fix is platform-neutral and touches no catalog, so the WSL runs and helper sizes of 1.7 stand. |
| 1.9 | 2026-12-11 | Arthur Jean | EP-005 implemented: US-015 and US-016 IN_REVIEW. The local branch `local/osc7501-windows` of `C:\dev\mistral-vibe` (from `56f94359`, uncommitted, never pushed; diff in `tasks/vibe-upstream/osc7501-windows.diff`, local evidence) makes `supported()` read `reports_supported(stdout().is_terminal())`, which is the terminal check alone, and gates `Detection::query` on `sends_query`, `cfg!(unix) && supported`. Live on Windows 11 in a debug Paneflow on `~/.paneflow-dev-vibe-ep005`: the locally built `vibe-rs.exe` read `thinking (vibe)` for the 6 s of a turn and `finished (vibe)` after it, and the sidebar showed the row under Working, then Done (`tasks/vibe-upstream/row-thinking.png`, `row-finished.png`, local evidence); with `VIBE_EXPERIMENTAL_ENABLE_TAB_STATUS=false` the pane read `idle` for 25 samples across a whole turn; a headless turn with stdout redirected wrote 40 bytes and no ESC; the 8,683 files of the installed vibe kept their SHA-256. The French draft is `tasks/vibe-upstream/demande-amont.md` (local evidence), a feature-request issue, nothing posted. Departures: (1) vibe's Rust gates do not build on Windows at `56f94359`, branch or not: `cargo clippy` stops on 9 errors in Windows-only code (`theme_detection/windows.rs`, `server/connect.rs`, `paste_image.rs`, `update_notifier/update.rs`, `shared_server/environment.rs`), the `units` test binary does not compile (Unix sockets, `libc`), and 17 `run_server_*` tests fail, the same on a clean worktree of `56f94359`; the gates were therefore run on the branch in WSL Ubuntu, the platform of vibe's CI, all green (fmt, both clippy runs, nextest 801 passed, `units` 3,570 passed), and on Windows the library tests ran; (2) the two tests live in a `#[cfg(test)]` module of `program_status/detection.rs` rather than in `tests/units`, which cannot build on Windows, and need the two small functions `reports_supported` and `sends_query` to take the terminal state as an argument: with the old `cfg!(unix)` put back they failed on Windows, then passed; (3) vibe refuses interactive mode when stdout is not a terminal ("Interactive mode needs a terminal"), so the redirected-stdout turn is a headless `-p` turn; (4) vibe 3.2.3 was released during the run and vibe's update dialog appeared at launch; the run chose "Continue with current version" and set `VIBE_ENABLE_AUTO_UPDATE=false`, and the install hash shows no change; (5) the draft is a feature-request issue rather than an Ideas discussion: `CONTRIBUTING.md` offers both for an improvement, and the issue template has the fields the request needs. |
| 1.10 | 2026-12-11 | Arthur Jean | EP-005 reviewed: US-016 DONE, US-015 stays IN_REVIEW, so EP-005 stays IN_REVIEW. One blocking finding, in Paneflow rather than in vibe: after the turn of the live run ended, the Mistral Vibe row left the Agents section ("No agents running") and the tab went back to the terminal icon with vibe's own title, while vibe still ran at its prompt; only the workspace row's `Done` badge, which comes from the declared status (`src-app/src/app/declared_status.rs`), was left (`tasks/vibe-upstream/row-finished.png`, local evidence). Changelog 1.9's "then Done" describes that badge, not the agent row that showed Working. Mechanism, read in the code: the pane's runtime comes only from the host's foreground process observation (`crates/paneflow-host/src/runtime_observer.rs`, the `vibe-rs` alias, no install-folder check and no use of the report's `app` field, since vibe declares no `status_app`); each scan overwrites that observation (`crates/paneflow-host/src/viewport_scan.rs`, `commit_scan`), and the desktop drops a `Finished` row whose runtime is empty (`src-app/src/app/host_agents.rs:337`, `projected_session`). During the turn the state was busy, so the row survived an empty observation; after `done` it did not, and a vibe silent at its prompt triggers no rescan. So the observation was empty when the turn ended, and why is not established: the Windows walk returns nothing when the shared process listing fails or is stale, or when a process fails the liveness or start-time check (`runtime_observer.rs`, `foreground_job`). Nothing on this path depends on the binary being a local build outside the install folder, so a released vibe that sends reports on Windows would meet the same code. Next step: reproduce the turn on a tagged home and read `paneflow host status` (`runtime.current_observation`) right after `done`. US-017's "the row shows Finished" on Fedora will tell whether Linux shares it. Verified by the review on Windows 11: the branch diff is identical to `tasks/vibe-upstream/osc7501-windows.diff` and is the one the WSL gates ran on; the two vibe tests pass, and each fails under its own mutation (the upstream report gate `cfg!(unix) && stdout_is_terminal` fails `reports_are_supported_on_every_os_when_stdout_is_a_terminal` only; a query without its own Unix gate fails `the_support_query_is_sent_on_unix_only` only), which corrects 1.9's "with the old `cfg!(unix)` put back they failed": only the first test fails on the upstream code; `Detection::query` is the only writer of `ESC ] 7501 ; ?` and is reached from `terminal_events::spawn`; `supported()` is read once, by `main.rs:360` (`enable_program_reports`); the install hash lists before and after are byte-identical; no remote branch holds the work and the branch has no upstream. The French draft wrongly said both tests fail on the current code; it now says the first fails on it and the second fails when the query loses its own Unix gate. |
| 1.11 | 2026-12-11 | Arthur Jean | Diagnosis of the 1.10 finding: not reproduced, so US-015 stays IN_REVIEW with its sixth criterion open. Each loop drove the turn as 1.9's run did (pwsh in the pane, then `& vibe-rs.exe` with the same `VIBE_` variables) or fed the host a fixture renamed `vibe-rs.exe`. In every run the Mistral Vibe identity held after `done`: (1) the real host with a fixture that declares `working` then `done`, once and in 30 cycles, the second time under heavy process creation (`cmd /c exit` in 6 loops), and the fixture's `stream` mode for 60 s, unloaded and under 20 CPU-bound jobs, sampled every 50 ms; (2) the real host driving the real vibe-rs build for one turn, `current_observation` read for 15 s after `done`; (3) a debug desktop, worker and host on a tagged home: 21 real turns, short and long, with the window focused and unfocused, unloaded, under Windows CPU load and under 16 CPU-bound loops in WSL (1.9's run started vibe's WSL gates 4 s before its failing turn), with the worker's `foreground_runtime_id` sampled every 0.5 s for 10 s after each `done`, and two screenshots showing the row under Done with the Mistral icon. Tagged debug logs in the Windows walk never recorded a failed process listing or a skipped vibe-rs. One run did reproduce 1.9's exact picture (terminal icon, vibe's title, "No agents running", the workspace row's `Done` badge): vibe-rs started outside the pane's process tree (`cmd /c start /b`), which leaves the host no observation at all, so 1.9's run most likely ended its turn with no observation. Why it had none remains unknown. One fragility stands, unproven as the cause: a scan that cannot observe (`ForegroundRuntime::Unobservable`: leader not provably live, or no process listing) is written as "no runtime" (`crates/paneflow-host/src/viewport_scan.rs`, `observe_foreground`), replacing a known identity, and a silent agent triggers no rescan to restore it. The probes and debug logs were removed; local evidence (not tracked) is in the session scratchpad. |
| 1.12 | 2026-12-11 | Arthur Jean | Cause of the 1.10 finding found and fixed in Paneflow, not in vibe. The host keeps a runtime identity only while its walk of the pane's process tree reaches the process: a scan that did not reach it (`ForegroundRuntime::Observed(None)`) or could not run (`Unobservable`) wrote "no runtime" over a known identity (`crates/paneflow-host/src/viewport_scan.rs`, `observe_foreground`). A live vibe-rs drops out of the walk as soon as its parent exits, and a silent pane never rescans to restore it, which leaves exactly 1.9's picture. The 1.11 loops never broke the walk; the walk is lost when the agent's parent is gone and the shared process listing (up to 1 s old) has refreshed. Fix, in the Rex record-lifetime spirit and without letting a report claim an identity (`runtimes/README.md`, Turn status): a scan that does not reach the held process keeps its identity while that same process (pid and start time) is provably alive and, when the walk ran, while the pane's program has reported OSC 7501 since the last shell prompt (OSC 133 `A`); the process exiting or a new prompt releases it (`held_unless_disproved`). Proof: (1) `crates/paneflow-host/tests/declared_observation_hold_windows.rs` drives the real host, observes a fixture renamed `vibe-rs.exe`, kills its `cmd /c` parent, waits past one listing refresh and makes it report again; red before the fix (`current_observation` None), green after, and the identity is released once the process exits; (2) the unit test `a_walk_that_no_longer_reaches_a_live_agent_keeps_its_identity_until_disproved` covers every branch; (3) live on Windows 11 with the local vibe branch in a debug desktop: vibe-rs started through `cmd /c` under `Wait-Process`, its `cmd` parent killed, then a turn: the pre-fix build lost the identity in 20 of 20 samples after `done` and showed the terminal icon and "No agents running", the fixed build kept it in 20 of 20 and showed the Mistral tab and the "Done 1" row, and ending vibe released it. Evidence screenshots are local (`live-red.png`, `live-green.png` in the session scratchpad, not tracked). Why 1.9's vibe-rs left the walk is not proved; this fix covers every such cause while the process lives. Review verdict: criterion 6 PASS, US-015 and EP-005 DONE. |

## Problem Statement

Paneflow users who run Mistral Vibe (`vibe`, Mistral AI's coding agent CLI) in a pane get nothing from Paneflow: no agent row, no turn status, no session resume after a host loss, no Settings row. The catalog has no `runtimes/vibe/` descriptor, and `crates/paneflow-agent-config/src/runtime_catalog.rs:298` asserts 14 runtimes.

vibe already speaks both of Paneflow's protocols. It sends OSC 7501 status reports with `app=vibe` (F1) and signed OSC 7577 resume reports (F2). A descriptor alone does not fix the resume, because Paneflow would refuse every vibe report on every OS:

1. **Linux and macOS.** vibe's Python launcher replaces itself with the native `vibe-rs` binary through `os.execvpe` (F4). The process that sends the report is `vibe-rs`, while the report names the launcher `vibe`. `check_program` accepts an owner only when it is the program's own file or an interpreter running it (`crates/paneflow-program-resume/src/rules/program.rs:172-228`), so the report fails with `program_differs`.
2. **Windows.** The launcher spawns instead of replacing itself. The live chain, measured on 2026-12-10, is `vibe.exe` (uv's trampoline) → `python.exe` → `python.exe` → `vibe-rs.exe` (F5). The owner `vibe-rs.exe` fails with `program_differs`, and the three parents above it are `Other`, which also fails with `wrapped` (`program.rs:223-226`).
3. **Windows status.** vibe sends OSC 7501 only on Unix (`vibe/cli-rust/src/program_status.rs:7-10`), so a Windows pane would show no turn state.

Claude Code, Codex, Antigravity, OpenCode, Pi and fx users get a live row and an exact resume. Paneflow is a cockpit for coding agents, and following and resuming the agent is that promise.

**Why now:** the Rex protocol alignment work (`tasks/prd-rex-protocol-alignment.md`, EP-001 to EP-006 DONE) put every resume decision behind one rule engine, so the launcher shape is now the single blocker. The same gap blocks a program that restarts itself, such as Gemini CLI, which that PRD recorded but could not express (its Changelog 1.4).

## Overview

The integration follows Rex's model: the program declares, the terminal presents, and a trust rule bounds what Paneflow runs without asking. Rex states that a rule naming a program by name trusts a report whose path leads to the running program or to a launcher of it (F15). Paneflow's owner check does not yet implement the launcher half.

1. **A launcher-aware owner check (EP-001).** Generic, with no vibe name in the engine. The host records, for each parent of a reporting process, its executable and the first argument after its flags. At restore, a parent that runs the program (the program's own file, or an interpreter whose script is the program) counts as the program itself: it is not a wrapper, and its direct child may report for it (TD-01). For an exec handoff (on Unix, a launcher that replaces itself), a runtime declares in its descriptor the executable names its launcher becomes, and the owner must lie inside the launcher's install folder (TD-02).
2. **The Mistral Vibe descriptor (EP-002).** Identity, OSC 7501 status, OSC 7577 resume with a trust rule that drops every approval, trust and folder-access flag (TD-05), a Windows launch shim, and a status version that can differ per platform, so the Windows tooltip tells the truth (TD-03). A live run on this Windows machine proves the resume.
3. **Settings › Agents (EP-003).** Icons, the visibility key, the generic skill-only integration (vibe reads `~/.agents/skills` on every OS, F9), and an Update button backed by PyPI and uv, the two sources vibe's own updater uses (F8, TD-06).
4. **Sessions sidebar (EP-004).** A file reader on vibe's session store, with the filters vibe applies to its own picker (F10, TD-08).
5. **Upstream (EP-005).** A local branch of vibe proves that sending OSC 7501 on Windows works in Paneflow, and a French draft of the upstream request waits for Arthur's approval. Mistral Vibe accepts issues and discussions, not pull requests (F11, TD-07).
6. **Validation and CI (EP-006, EP-007).** Real vibe on Arthur's Fedora machine, then every CI workflow green. macOS is proven by the CI leg that runs the whole test suite on `macos-15` (F14): vibe's launcher has no macOS-specific branch (F4), and every Unix test of this PRD is gated on `cfg(unix)`, so no check needs the Scaleway Mac.

## Non-Goals

- **Any change to the installed vibe.** `%APPDATA%\uv\tools\mistral-vibe` and `~\.local\bin\vibe.exe` stay as installed. EP-005 builds its own `vibe-rs.exe` and runs it directly.
- **Pushing anything to Mistral's repository.** EP-005 ends with a draft. Posting it needs Arthur's explicit approval, outside this PRD.
- **Trusting argv[0].** Any process can set its own argv[0], so an exec handoff is proven only by the executable's real path (TD-02).
- **Rewriting the restart command's program.** Paneflow restarts the program the report names, as it does for every runtime (`crates/paneflow-program-resume/src/rules/evaluate.rs:214`), even when vibe names its launcher by absolute path (F3).
- **Interpreter flags that take a value.** `runs` reads the first argument that does not start with `-` (`program.rs:191-195`), so `python -X utf8 script.py` reads `utf8`. vibe's chain has no such flag (F5), and the limitation predates this PRD.
- **A hook adapter for vibe.** vibe needs no hook for status or resume.
- **vibe usage meters.** No local usage source was found in vibe's CLI.
- **pip, pipx or a curl script as update methods.** vibe's own updater knows only uv and Homebrew (F8). Any other install gets the existing message "Update Mistral Vibe with the installer you used." (`src-app/src/agent_updates.rs:440`).
- **Legacy (pre-unified) vibe session folders.** vibe imports them on its own (`vibe/app_server/_legacy_import.py`), and their ids follow another scheme (F10).
- **vibe's own presentation on Windows** (dropping its bell and title spinner once the terminal confirms OSC 7501). It depends on vibe reading the terminal's reply from console input, which is vibe's work (F1).
- **WSL panes.** WSLENV never forwards the pane token into Linux (`crates/paneflow-host/src/program_resume.rs:64`, test `a_wsl_pane_gets_a_token_that_wslenv_never_forwards`), so a vibe inside WSL cannot sign a report.
- **Public documentation on paneflow.dev.** It is written by hand in the site repository.
- **vibe-acp and the Zed integration.** Out of Paneflow's scope.

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, mandatory before every commit and push
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints, on the Windows host and on Linux in WSL
- `cargo nextest run --workspace --locked --profile ci` - the CI test runner, on the crates a story touches locally, and in full in EP-007
- `bash scripts/check-source-hygiene.sh` - no comment in Rust, shell or PowerShell, nothing after a test module (R6.1, R6.3)
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in a test (R2.3, R7.2)
- `bash scripts/check-helper-sizes.sh` - after nextest on Linux x86_64, for every story that changes the generated runtime catalog, which `paneflow-shim` embeds (R5.1)
- `cargo deny check advisories licenses sources` - only when a story changes `Cargo.lock`
- `cargo fmt --manifest-path vibe/cli-rust/Cargo.toml --check` - EP-005 only, run in `C:\dev\mistral-vibe`
- `cargo clippy --manifest-path vibe/cli-rust/Cargo.toml --all-targets --no-default-features -- -D warnings` and `cargo clippy --manifest-path vibe/cli-rust/Cargo.toml --all-targets -- -D warnings` - EP-005 only, the two clippy runs of vibe's `Makefile` `lint_test`
- `cargo nextest run --manifest-path vibe/cli-rust/Cargo.toml --no-default-features -E "not binary(units)"` and `cargo test --manifest-path vibe/cli-rust/Cargo.toml --no-default-features --test units` - EP-005 only, vibe's Rust tests (`Makefile` `test_rust`)

## Research Findings

- **F1. OSC 7501 in vibe.** vibe appends `:app=vibe` to every report (`vibe/cli-rust/src/program_status.rs:131`). `supported()` is `cfg!(unix) && stdout().is_terminal()` (`program_status.rs:7-10`), unchanged since the v3.0.0 squash commit `a0c78d0a`, with no recorded reason. A report is sent when reports are enabled from `supported()` (`main.rs:360`) and the tab status is on (`terminal_notifier.rs:145`), which the setting `experimental_enable_tab_status` controls, `true` by default (`vibe/core/config/vibe_schema.py:1643`). The `ESC ] 7501 ; ?` query is also gated on `supported()` (`program_status/detection.rs:23`), and its reply only switches vibe's own presentation, its bell and title (`terminal_notifier.rs:244-250`). The reply is read from raw input bytes (`terminal_input_filter.rs:96`), the likely reason Windows is gated, since console input arrives as key events.
- **F2. OSC 7577 in vibe.** Reports are sent on every OS whose stdout is a terminal (`vibe/cli-rust/src/program_resume/mod.rs:26`). The token is read and removed from the environment before any thread or child starts (`main.rs:20-21`). The argv is `<invocation> --resume <id>` followed by kept flags (`invocation/mod.rs:111-185` and the end of `append_missing_canonical`): `--agent V`, `--approval-policy V`, `--smart-approve`, `--auto-approve` (or `--yolo` as typed), `--enabled-tools V` and `--disabled-tools V` once per tool, `--trust`, and `--add-dir <dir>` once per workspace root (flag declared at `cli.rs:190-192`). A flag typed as `--flag=value` is kept as typed. `--model` and `--thinking` appear only without `--resume`, and `--resume` is left out when the session is not saved (`program_resume/mod.rs:132-156`).
- **F3. The reported program name.** `VIBE_INVOCATION_BIN` from the launcher, else argv[0], else the current executable (`invocation/mod.rs:41-80`). The launcher sets the bare name only when the first executable of that name on `PATH` is the same file, and the absolute path otherwise (`vibe/cli/launcher.py:101-140`). Paneflow's shim folder precedes the real vibe on a pane's `PATH`, so inside Paneflow vibe names its launcher by absolute path: `C:\Users\Arthur\.local\bin\vibe.exe` on Windows, `~/.local/bin/vibe` for a uv install on Linux. Paneflow keeps the reported program in the restart command (`crates/paneflow-program-resume/src/rules/evaluate.rs:214`).
- **F4. vibe's launcher.** On Unix it runs `os.execvpe(binary, [invocation, *args], env)`: the reporting process is `vibe-rs` with the launcher's pid. On Windows it runs `subprocess.run([vibe-rs.exe, *args])`. There is no macOS-specific branch (`vibe/cli/launcher.py`).
- **F5. Live Windows chain.** Probe of 2026-12-10, vibe 3.2.2 installed by uv, every process stopped by PID afterwards. `C:\Users\Arthur\.local\bin\vibe.exe` (uv's trampoline, a 47,104-byte copy, not a link) → `%APPDATA%\uv\tools\mistral-vibe\Scripts\python.exe` (command line `python.exe "C:\Users\Arthur\.local\bin\vibe.exe"`) → the base `python.exe` 3.14 (same command line) → `...\Lib\site-packages\vibe\_bin\vibe-rs.exe` (command line: its own path only) → `vibe-app-server.exe` → two `python.exe`.
- **F6. Paneflow's owner check.** `runs` (`program.rs:172`) accepts the program's own file, or an interpreter (`node`, `bun`, `python*`, `program.rs:95-104`) whose first argument not starting with `-` is that file. `check_program` (`program.rs:199-228`) returns `program_differs` otherwise, and `wrapped` when any parent is `ParentKind::Other`. `OwnerFacts` is defined in the pure crate (`program.rs:38-51`) and holds parent kinds only; the host fills it (`crates/paneflow-host/src/owner_facts.rs:15, 80`) from the lineage that `crates/paneflow-host/src/program_resume.rs:332-363` reads at admission.
- **F7. Install layouts.** uv keeps tools in `$XDG_DATA_HOME/uv/tools`, else `~/.local/share/uv/tools`, with `UV_TOOL_DIR` as override, and links executables into `~/.local/bin` on Unix but copies them on Windows (docs.astral.sh/uv/reference/storage). On this Windows machine the tool folder is `%APPDATA%\uv\tools` and holds `mistral-vibe\uv-receipt.toml`, whose `entrypoints[].install-path` names `C:/Users/Arthur/.local/bin/vibe.exe` (observed). The receipt is undocumented (uv-tool crate source). vibe's `scripts/install.sh` installs with uv on Linux and macOS. Homebrew's `mistral-vibe` formula (3.1.2) uses `virtualenv_install_with_resources` (homebrew-core formula source).
- **F8. vibe's own updater.** It runs `uv tool upgrade mistral-vibe`, then `brew upgrade mistral-vibe` (`vibe/cli-rust/src/update_notifier/update.rs:19`), and notes that `uv tool upgrade` exits 0 on "Nothing to upgrade" (`update.rs:300`). It polls PyPI's Simple API, `https://pypi.org/simple/mistral-vibe/`, and picks the highest version that has a non-yanked file (`update_notifier/gateway.rs:13, 168, 266-292`; PEP 691 defines the JSON form). `vibe update` is `--check-upgrade`, an interactive check (`cli.rs:203-215`). `vibe --version` prints `vibe 3.2.2` (observed).
- **F9. Skills.** vibe reads `~/.agents/skills` on every OS (`vibe/core/paths/_agents_home.py`, `vibe/app_server/_local_skills.py:91`).
- **F10. Sessions.** The store is `$VIBE_HOME/logs/session/unified/<id>/`, with `~/.vibe` as default home, `VIBE_HOME` as override, and the config key `session_logging.save_dir` as another override (`vibe/core/paths/_vibe_home.py:18`, `vibe/utils/vibe_home.py:8-14`, `vibe/core/config/models.py:120-138`). A folder without a `CURRENT` file is not listed (`mistralai_vibe_local_harness/vibe/_session_catalog.py:1218-1220`). New ids are UUID-shaped lowercase hex (`_session_id.py`), and the store accepts `^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$` (`_storage.py:263`). `meta.json` holds `session_id`, `start_time`, `end_time`, `environment.working_directory`, `origin_directory`, `title`, `bumped_at` and `parent_session_id` (observed in the 3 local sessions; `vibe/core/types.py:115`). vibe's picker orders by `bumped_at`, then by the update time (`vibe/cli-rust/src/sessions_page/row.rs:101-104`). vibe keeps a session whose folder equals the asked folder or its origin folder (`_host.py:5805`), and drops a subagent session (`_host.py:5801-5804`), whose identity has `kind = "subagent"` (`_subagents/_models.py:90-95`) and is cached as `entry.identity` in `listing-summary.json`, a file vibe caps at 1 MiB (`_session_catalog.py:80-81, 415-439`).
- **F11. Upstream contributions.** "Mistral Vibe does not accept pull requests from the community." Bugs go to an issue, improvements to an Ideas discussion (`CONTRIBUTING.md:5-7, 293-295`).
- **F12. Icons.** icons.paneflow.dev serves `/mistral.svg` and `/mistral-dark.svg` (index read on 2026-12-10). vibe ships its own monochrome mark, `distribution/zed/icons/mistral_vibe.svg` (28x28), under the repository's Apache-2.0 license.
- **F13. Paneflow catalog facts.** A `program_resume` runtime keeps the pane token through its launch shim (`crates/paneflow-agent-config/build_support.rs:1335-1347`, `crates/paneflow-shim/src/exec.rs:34-35`). Every runtime without identity confirmation gets a launch shim (`runtime_catalog.rs:218`). Session readers are a closed enum (`runtime_catalog.rs:109-117`, `build_support.rs:273-276`). Windows ships its shims from two lists (`packaging/wix/main.wxs:151-165`, `scripts/stage-windows-helpers.ps1:25-39`). `display.status_since` is one version (`build_support.rs:53, 524-529`), shown by `no_status_tooltip` (`src-app/src/app/sidebar/agents_section.rs:519-527`). `plan_update` covers npm managers, Homebrew and self-update (`src-app/src/agent_updates.rs:393-441`). Install detection checks `command_aliases[0]` on `PATH` (`src-app/src/agent_launcher.rs:189`). Visibility keys live in `schemas/paneflow.schema.json` and the default list of `crates/paneflow-config/src/schema.rs:131-143`. A session reader logs an unreadable file and skips it (`src-app/src/agent_sessions.rs:722`); the sidebar's only count is "N older sessions hidden", for sessions past the cap (`src-app/src/app/sessions_sidebar.rs:898-903`).
- **F14. CI on macOS.** The `macOS aarch64 smoke build` job runs `cargo nextest run --workspace --locked --profile ci --target aarch64-apple-darwin` on `macos-15` (`.github/workflows/run_tests.yml:659-662`). Its JUnit report is uploaded only on failure (`run_tests.yml:669`), and the `ci` profile keeps nextest's default output, which prints one `PASS` line per test in the job log (`.config/nextest.toml`).
- **F15. Rex.** A rule that names the program by name trusts a report whose path leads to the running program or to a launcher of it, such as npm's node script; `wrapped` exempts a parent that is the program itself (superlogical.com/rex, read for the exploration report of 2026-12-10).

## Technical Decisions

**TD-01. A parent that runs the program counts as the program (spawning launchers).**
Options considered: (a) a per-runtime list of wrapper executables (`python.exe`, uv's trampoline); (b) accept any owner with the program somewhere among its ancestors; (c) record what each parent runs and judge it at restore.
Choice: (c). `OwnerFacts` (`program.rs:38-51`) gains a `#[serde(default)]` field holding, for each parent, its executable and its first argument that does not start with `-`, which the host fills at admission. At restore, a parent runs the program when `runs` (`program.rs:172`) accepts it against the resolved program. Such a parent is the program itself, so it is not `wrapped`. The owner passes the program check when it runs the program itself, or when its direct parent is an interpreter whose script is the program (review of 1.2: a direct parent whose executable is the program file does not vouch for its child; a native launcher declares its program through TD-02).
Evidence: (a) depends on the installer (uv, pip, pipx, Homebrew each place other wrappers) and on the OS. (b) would let any descendant of the program report, so a tool subprocess two levels down could name the session. (c) reuses the existing `runs` test, matches Rex's wording (F15), and also covers Gemini CLI's self-restart, where a `node` parent runs the same script as its `node` child. A record written before this change has no parent programs and keeps today's verdict.
Departs from: `tasks/prd-rex-protocol-alignment.md` TD-04 and TD-05 (three parent kinds) and its Changelog 1.7 point 6.

**TD-02. An exec handoff is declared by the runtime and bounded by the install folder.**
On Unix, vibe's launcher replaces itself with `vibe-rs` (F4), so no parent runs the program and TD-01 cannot apply.
Options considered: (a) trust the owner's argv[0]; (b) accept any owner inside the launcher's install folder; (c) accept an owner by its executable name alone; (d) require a declared name and the install folder together.
Choice: (d). A new descriptor key, `[resume] exec_into = ["vibe-rs"]`, lists the executable names a runtime's launcher may become. The host passes the declarations to `check_program`, keyed by the program name of the report's argv[0] against each runtime's `command_aliases`, so a user rule that names `vibe` gets them too. The owner passes when its executable's file name is declared and its real path lies inside the install folder: the parent of the folder that holds the real file of the resolved program, after the Paneflow shim is skipped (`shim_target`). A filesystem or drive root is never an install folder.
Evidence: (a) is set by the process itself. (b) is too wide where the install folder is shared, as `~/.local` is for `pip install --user`. (c) would trust a `vibe-rs` anywhere. With (d), every layout vibe documents holds `vibe-rs` inside the folder: uv `~/.local/share/uv/tools/mistral-vibe/bin/vibe` (folder `.../mistral-vibe`), Homebrew `Cellar/mistral-vibe/<version>/libexec/bin/vibe` (folder `.../libexec`), pipx and `pip --user` likewise (F7). The Linux layout is verified live in US-017 (A1).
Security note: the owner check is a consistency check, not a boundary against a hostile process in the same pane, since a token holder can already name any process of the pane. vibe removes the token from its environment before starting any child (F2).

**TD-03. The status version can differ per platform.**
`display.status_since` accepts either one version, as today, or a table per platform, such as `{ linux = "3.0.0", macos = "3.0.0" }`. A platform missing from the table gets the tooltip "{label} does not report its status on {OS name}." instead of "reports it from version ...".
Evidence: vibe never sends OSC 7501 on Windows (F1), so the current tooltip would state a falsehood on Windows. When Mistral ships the change, adding `windows = "<version>"` is a one-line descriptor edit.
Departs from: `runtimes/README.md`, which documents a single version.

**TD-04. The descriptor's values.**
`id = "ai.mistral.vibe"`, `slug = "vibe"`, `label = "Mistral Vibe"`, all three platforms, `display.order = 7` (free between 6 and 8), `command_aliases = ["vibe"]`, `process_aliases = ["vibe", "vibe-rs"]`, no `title_prefix` or `status_app` (`vibe` is not a contested alias, `build_support.rs:66`), `hook_adapter = "none"`, `skills_dir = "agents"`, `program_resume = "native"`, `session_argv = ["vibe", "--resume", "{session_id}"]`, `session_id_pattern = '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'`, no `continue_argv`, `exec_into = ["vibe-rs"]`, `status_since = { linux = "3.0.0", macos = "3.0.0" }`, and `[sessions] reader = "vibe"`.
Evidence: on Unix the foreground process is named `vibe-rs` after the exec (F4), so detection needs both names. The label is the product's own name (vibe's README, its Zed icon `mistral_vibe.svg`, the `mistral-vibe` package); "Vibe" alone is a common word. New ids are UUID-shaped lowercase hex (F10). `vibe --continue` exists, but Paneflow only types a continue command for runtimes without native reports. The v3.0.0 squash commit `a0c78d0a` holds the OSC 7501 code (F1).

**TD-05. The trust rule keeps tool removal and drops every approval, trust and folder-access flag.**
Rule: `command = ["vibe", "--resume", { match = "uuid" }]`. Flags: `--disabled-tools` kept (one value per occurrence); `--agent`, `--approval-policy`, `--enabled-tools`, `--add-dir` (one value each), `--smart-approve`, `--auto-approve` (alias `--yolo`) and `--trust` dropped.
Options considered: keep vibe's whole reported command, or keep everything but `--auto-approve`.
Evidence: what Paneflow runs without asking must not raise privilege. Claude Code's rule already drops `--dangerously-skip-permissions`, `--permission-mode`, `--allowed-tools`, `--tools`, `--agents` and `--add-dir` (`runtimes/claude-code/runtime.toml:75-82`). `--agent` cannot be kept, because an approval policy name given to `--agent` selects that policy (`vibe/cli-rust/src/cli.rs:127-130`). `--enabled-tools` adds tools in an interactive session, and `--add-dir` grants file access to another folder. `--disabled-tools` only removes tools. A flag the rule does not list rejects the whole report (`crates/paneflow-program-resume/src/rules/flags.rs:22`), so every flag of F2 must be listed. A user who wants `--agent` kept can write a user rule of the same name (`crates/paneflow-program-resume/src/rules/combine.rs`). See Open Questions.

**TD-06. Latest version from PyPI's Simple API, update through uv.**
`[update] pypi_package = "mistral-vibe"` adds a second registry beside `npm_package`. Paneflow asks `https://pypi.org/simple/mistral-vibe/` for the PEP 691 JSON form and takes the highest version that has a non-yanked file and is not a pre-release (PEP 440 `a`, `b`, `rc`, `dev`). A new `UpdateMethod::Uv` runs `uv tool upgrade mistral-vibe`, chosen automatically when the real path of the found `vibe` lies inside the uv tool folder of its package, or when that package's `uv-receipt.toml` lists it as an entry point's `install-path`. A receipt that cannot be read or parsed is ignored. Homebrew keeps its existing path rule.
Options considered: the PyPI JSON API's `info.version` (the docs never define whether it can name a pre-release or a yanked release); `vibe update` as self-update (it is an interactive check, F8); vibe's `install.sh` as script (it installs a second copy beside a pip install).
Evidence: the Simple API is what vibe's own updater reads, and the two commands are the two vibe itself runs (F8). Unlike vibe, Paneflow skips pre-releases: a stable install is never offered one. The receipt check is needed on Windows, where uv copies the executable instead of linking it (F7).

**TD-07. Upstream: a proven local change and an issue, not a pull request.**
EP-005 makes two edits on a local branch: `supported()` becomes `stdout().is_terminal()` on every OS, and `Detection::query` gains its own `cfg!(unix)` gate so the `7501;?` query stays Unix-only (`program_status/detection.rs:23`). It proves them with a locally built `vibe-rs.exe` inside Paneflow, and drafts the request in French for Arthur.
Evidence: Mistral Vibe accepts issues and discussions, not pull requests (F11). Sending reports does not depend on the query's reply (F1). Keeping the query on Unix avoids a reply that vibe cannot read from Windows console input.
Departs from: the exploration report of 2026-12-10, which planned a pull request.

**TD-08. The session reader reads vibe's files.**
vibe has no command that lists sessions as JSON; its picker gets them from its app server. The `vibe` reader walks `<save_dir>/unified/*/meta.json`, where `save_dir` comes from `VIBE_HOME` and `session_logging.save_dir` as vibe resolves them (F10). A session is listed when its folder holds `CURRENT`, its `meta.json` holds a string `session_id` that matches the descriptor's pattern and a string `environment.working_directory`, and it is not a subagent session (`entry.identity.kind == "subagent"` in its `listing-summary.json`; a missing summary does not exclude it, so a subagent session that vibe never listed or flushed, and therefore has no summary yet, is listed: `_session_catalog.py:1086-1098, 1290-1300`). `parent_session_id` is not the test, because a fork carries it too. It matches the workspace folder against `environment.working_directory` or `origin_directory` with `cwd_matches` (`src-app/src/agent_sessions.rs:451`), which also normalizes case and separators on Windows where vibe compares exact strings. It orders sessions by `bumped_at`, else `end_time`, else `start_time`, newest first, like vibe's picker. It bounds the walk like the Grok reader (`src-app/src/grok_sessions.rs`, 10,000 entries), and reads no `meta.json` above 1 MiB, a bound Paneflow sets itself from vibe's cap for its own listing rows (F10). A session that fails any test is skipped and logged, like every other reader's unreadable file (F13).

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior | User message |
|---|---|---|---|
| Unsaved session | Session logging off, so the report has no `--resume` (F2) | No rule matches; Paneflow does not run it without asking | The existing untrusted-report banner |
| Launcher named by absolute path | Paneflow's shim precedes vibe on `PATH` (F3) | The restart command runs that path; the pane's environment still holds the token | None |
| `vibe-rs` outside the install folder | A development override of the binary | `program_differs`; not resumed without asking | The existing untrusted-report banner |
| Record from an older Paneflow | Owner facts without parent programs | Today's verdict, unchanged | None |
| A parent's command line unreadable | The parent exited, or access was denied | That parent is judged by its kind only, as today | The existing untrusted-report banner if it is `Other` |
| Approval or access flags in the report | `--auto-approve`, `--yolo`, `--agent`, `--trust`, `--add-dir` | Resumed without them | None |
| vibe's tab status off | `experimental_enable_tab_status = false` (F1) | No OSC 7501 on any OS; the row has no turn state | The "no status" tooltip |
| Update while vibe runs on Windows | uv cannot replace files in use | The update fails and the next check still offers it | uv's error, as for other methods |
| Nothing to upgrade | `uv tool upgrade` exits 0 without upgrading (F8) | The installed version is read again; no new version is claimed | None |
| PyPI unreachable or malformed | Network error, bad JSON | No update offered | None |
| Latest is a pre-release or yanked | PyPI lists `3.3.0rc1` or a yanked file | Not offered | None |
| `VIBE_HOME` set only in a shell | Paneflow's environment lacks it | The reader reads `~/.vibe` and may list nothing | None (limitation, A6) |
| Unreadable session | Missing `CURRENT`, malformed `meta.json`, more than 1 MiB | Skipped and logged | None |
| Windows without the upstream change | vibe sends no OSC 7501 | The row exists, without turn state | "Mistral Vibe does not report its status on Windows." |
| Skill install with hook helpers missing | The helper extraction fails | The skill is still installed, because it needs no helper | None |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|---|---|---|---|
| A vibe release moves `vibe-rs` outside the install folder | Low | Unix resume falls back to the banner | US-017 checks the real layout; the folder rule is generic, so a fix is a descriptor or rule change |
| A vibe release reports a flag the rule does not list | Medium | Every resume falls back to the banner | The rule follows F2; US-009 and US-017 resume real sessions |
| uv changes its receipt format | Medium | Windows uv installs show "the installer you used" | The real-path check covers Unix; an unreadable receipt is ignored (TD-06) |
| vibe changes `meta.json` | Medium | The sidebar lists no vibe session | Only two fields are required (TD-08), a fixture in vibe 3.2.2's shape (US-014), and an empty list rather than an error |
| Mistral does not take the Windows change | Medium | No turn state on Windows | The tooltip says so (TD-03); Arthur decides on posting the request (US-016) |
| Conflict with the Rex PRD's README rewrite | High | Merge conflict in `runtimes/README.md` | Edit the README after `tasks/prd-rex-protocol-alignment.md` US-029 lands (Assumptions) |
| The descriptor grows the shim past R5.1 | Low | Helper size gate fails | `check-helper-sizes.sh` on every catalog story |

## Assumptions & Constraints

- **A1 (high risk).** On Linux and macOS, the reporting `vibe-rs` lies inside the install folder of TD-02 for uv and Homebrew installs. Verified on Windows only (F5, where TD-01 applies instead); US-017 checks a uv install on Fedora. macOS is argued from the launcher (F4) and the Homebrew formula (F7), not observed.
- **A2.** `uv tool upgrade mistral-vibe` keeps the Python version recorded at install (`python = "3.14"` in the receipt) and never waits for input. The uv docs leave both open; US-013 runs it for real on Windows and US-017 on Fedora.
- **A3.** Paneflow's pinned ConPTY passes vibe's OSC 7577 and OSC 7501 to the host, as it does for Claude Code and Codex. US-009 checks OSC 7577, and US-015 checks OSC 7501.
- **A4.** vibe 3.2.2 still writes the fields of F10 in `meta.json`; observed only on sessions from October. US-009 records the keys of a 3.2.2 session.
- **A5.** Arthur's Mistral account runs real turns on both machines.
- **A6.** `VIBE_HOME` is read from Paneflow's own environment. A home set only inside one shell is not seen by the sidebar.
- **A7.** A restart that runs vibe's launcher by absolute path, outside Paneflow's shim (F3), still receives the pane token, which lives in the pane's environment. US-009 and US-017 check that the restarted vibe reports again.
- **Constraint.** `runtimes/README.md` is rewritten by US-029 of `tasks/prd-rex-protocol-alignment.md` (TODO). The documentation of `exec_into`, the per-platform `status_since` and the `vibe` reader goes in after that rewrite, or into it if it has not landed.
- **Constraint.** Concurrent agent sessions share this worktree: commit from a temporary index with an explicit file list, never stage a directory, never stash.
- **Constraint.** Never stop a Paneflow process by name; stop a dev instance through its home's `stop` commands or by PID.

## Epics & User Stories

### EP-001: A launcher and its program pass the owner check

A resume report from a process that a launcher spawned, or that a launcher became, passes the program check, on every OS, with no runtime name in the engine.

**Definition of Done:** the Windows vibe chain of F5 and a Unix exec handoff both reach `Trusted`, an older record keeps every verdict its existing tests expect, and a wrapper that runs another program is still `wrapped`.

#### US-001: Record what each parent runs
**Description:** As the host, I want to record each parent's executable and its first argument after its flags when I admit a report, so that a later restore can tell a launcher from a wrapper.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a report from a process whose parent was started as `<interpreter> <script>`, when the host admits it on Linux, then the stored owner facts hold that parent's executable path and the script path (`program_resume::tests::a_parent_started_as_an_interpreter_with_a_script_is_recorded_with_both`, `cfg(unix)`, with `/bin/sh <script>` as the interpreter, passed in WSL Ubuntu 26.04)
- Moved to US-018 (Changelog 1.2): the macOS run of the same `cfg(unix)` test, on the `macOS aarch64 smoke build` leg
- [x] Given the same report, when the host admits it on Windows, then the stored owner facts hold the same two values (`program_resume::tests::a_windows_parent_started_as_an_interpreter_with_a_script_is_recorded_with_both`, `powershell.exe -File <script>`, passed on Windows 11)
- [x] Given a parent started as `python -u script.py`, when it is recorded, then the stored argument is `script.py`, the first argument that does not start with `-`
- [x] Given a stored record written before this change, when the host loads it, then it loads without error and its parent programs read as unknown
- [x] Given a parent whose command line cannot be read, when the host admits the report, then that parent's program is recorded as unknown and its kind is recorded as before
- [x] Given any parent, when its facts are stored, then none of its other arguments is stored

#### US-002: A parent that runs the program counts as the program
**Description:** As a user of a CLI that a launcher spawns, I want Paneflow to accept its report when its parent runs the program, so that the session resumes without a banner.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given the owner facts of F5 (owner `vibe-rs.exe`, parents `python.exe` with script `C:\Users\Arthur\.local\bin\vibe.exe` twice, then `vibe.exe`, then a Paneflow shim, then `pwsh.exe`), when `check_program` judges `C:\Users\Arthur\.local\bin\vibe.exe`, then it returns the program path and no error
- [x] Given a `node` owner running `gemini.js` whose parent is a `node` running the same `gemini.js`, when `check_program` judges `gemini`, then it does not return `wrapped`
- [x] Given an owner whose direct parent does not run the program but whose grandparent does, when `check_program` judges it, then it returns `program_differs`
- [x] Given a parent that runs another program (`python other.py`) between the owner and the shell, when `check_program` judges it, then it returns `wrapped`
- [x] Given an owner `/bin/sh <script>` whose direct parent's executable is the resolved program file itself, when `check_program` judges it, then it returns `program_differs` (added by the review, Changelog 1.2: `rules_program::a_program_file_that_spawns_a_script_owner_does_not_vouch_for_it`, and the existing `hook_program_resume::an_agy_hook_below_the_shim_records_the_exact_conversation_and_a_script_agy_stays_untrusted`, passed in WSL)
- [x] Given the owner facts of every `check_program` test that exists at `0e025a6f`, without parent programs, when they run after this change, then each returns the verdict its test expects

#### US-003: Judge an exec handoff by declared name and install folder
**Description:** As the resume engine, I want to accept an owner whose executable a runtime declared and that lies inside its launcher's install folder, so that a launcher that replaces itself on Unix can be trusted.

**Priority:** P0
**Dependencies:** Blocked by US-002

**Acceptance Criteria:**
- [x] Given the declared name `x-rs`, an owner `<root>/lib/x-rs`, and a resolved program whose real file is `<root>/bin/x`, when `check_program` judges it, then it returns the program path and no error
- [x] Given the same declaration and an owner named `x-rs` outside `<root>`, when `check_program` judges it, then it returns `program_differs`
- [x] Given the same declaration and an owner `<root>/lib/other`, when `check_program` judges it, then it returns `program_differs`
- [x] Given no declaration for the program, when `check_program` judges an owner `<root>/lib/x-rs`, then it returns `program_differs`
- [x] Given a resolved program `/usr/x`, whose install folder would be `/`, when `check_program` judges an owner `/lib/x-rs` declared for it, then it returns `program_differs`
- [x] Given a resolved program `C:\x.exe`, whose install folder would be a drive root, when `check_program` judges an owner `C:\lib\x-rs.exe` declared for it, then it returns `program_differs`
- [x] Given a resolved program that is Paneflow's shim, when the install folder is computed, then it is computed from the shim's target, not from the shim

#### US-004: Declare an exec handoff in the catalog
**Description:** As a maintainer, I want a runtime to declare the executables its launcher becomes, and the host to use the declaration at restore, so that the handoff needs no code per runtime.

**Priority:** P0
**Dependencies:** Blocked by US-003

**Acceptance Criteria:**
- [x] Given a descriptor with `[resume] exec_into = ["x-rs"]`, when the catalog is built, then the generated catalog exposes those names for that runtime
- [x] Given `exec_into` on a runtime without `program_resume`, when the catalog is built, then the build fails and names the runtime and the key
- [x] Given `exec_into` holding an empty name or a name with a path separator, when the catalog is built, then the build fails and names the runtime and the key
- [x] Given a user rule in `paneflow.json` that names `x` with other arguments, when it matches a report, then the declaration of the runtime whose `command_aliases` holds `x` applies to its owner check
- [x] Given a `cfg(unix)` host test where a shell script named `x` execs a fixture copied as `<root>/lib/x-rs` with argv[0] `x`, and the fixture sends a signed report, when the host decides the restore, then the verdict is `Trusted` (Linux in WSL; the macOS `PASS` line is EP-007's US-018)
- [x] Given the same host test with the fixture copied outside `<root>`, when the host decides the restore, then the verdict is `program_differs` (Linux in WSL; macOS in US-018)
- [x] Given the host tests of this story, when their gate is read, then it is `cfg(unix)`, not a Linux-only gate

---

### EP-002: Mistral Vibe in the catalog, with status and exact resume

A vibe pane gets its agent row, its turn status where vibe reports it, and its exact session back after a host loss, on Linux, macOS and Windows.

**Definition of Done:** the catalog lists Mistral Vibe on all three platforms, a fake vibe resumes end to end through the host on Unix, and real vibe 3.2.2 resumes after a host kill on this Windows machine without a banner.

#### US-005: A status version per platform
**Description:** As a user, I want the "no status" tooltip to say whether an agent reports its status on my OS, so that it never promises a report that will not come.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `status_since = { linux = "3.0.0", macos = "3.0.0" }` on a runtime labeled `X`, when the catalog is built, then it builds and the runtime reports version 3.0.0 on Linux and macOS (`build_support::tests::a_status_since_table_generates_one_version_per_listed_platform`, `runtime_catalog::tests::a_status_version_per_platform_reports_only_the_platforms_it_names`)
- [x] Given that table on Windows, when the sidebar shows the runtime with no status, then the tooltip reads "X does not report its status on Windows." (`agents_section::tests::the_no_status_tooltip_says_when_an_agent_never_reports_on_this_platform`, on the real vibe runtime through `no_status_tooltip_on`; seen live by US-009)
- [x] Given `status_since = "0.0.14"`, as fx declares, when the sidebar shows fx with no status, then the tooltip is the same as at `0e025a6f` (`agents_section::tests::the_no_status_tooltip_names_the_version_only_when_the_catalog_knows_it`, unchanged, and the fx case of the Windows test above)
- [x] Given a table naming a platform the descriptor's `platforms` does not list, when the catalog is built, then the build fails and names the runtime and the key (`build_support::tests::a_status_since_table_naming_an_unlisted_platform_fails_naming_the_runtime_and_the_key`)
- [x] Given a table value that is not an `X.Y.Z` version, when the catalog is built, then the build fails and names the runtime and the key (`build_support::tests::a_status_since_table_value_that_is_not_a_release_version_fails_naming_the_runtime_and_the_key`)

#### US-006: Declare Mistral Vibe's descriptor
**Description:** As a vibe user, I want Paneflow to know vibe, so that my pane gets an agent row, a turn status and a trusted resume.

**Priority:** P0
**Dependencies:** Blocked by US-004, US-005

**Acceptance Criteria:**
- [x] Given `runtimes/vibe/runtime.toml` with the values of TD-04 and TD-05, when the catalog is built, then it lists 15 runtimes (`runtime_catalog::tests::mistral_vibe_resumes_its_reports_natively_and_names_its_launcher_handoff`. The descriptor leaves out `[sessions]` (EP-004) and the badge tiles; `icon_asset_path` names `agents/vibe.svg`, which US-010 adds)
- [x] Given the catalog's runtime count test, when it runs, then it asserts 15 (`runtime_catalog::tests::catalog_has_fifteen_complete_runtime_packages`)
- [x] Given a pane whose foreground process is named `vibe-rs`, when the host observes it, then the pane's runtime is Mistral Vibe (`worker_vibe_status::a_foreground_vibe_rs_process_is_the_mistral_vibe_runtime`, with no OSC 7501 report since the review, Changelog 1.4; Unix, run in WSL; on Windows the live `paneflow ps` row of US-009)
- [x] Given an OSC 7501 report `state=working` with `app=vibe` from that pane, when the worker publishes the pane, then its row shows Mistral Vibe thinking (`worker_vibe_status::a_vibe_working_report_shows_mistral_vibe_thinking`: the worker's row, which the sidebar draws, reads `thinking` with runtime Mistral Vibe; Unix, run in WSL)
- [x] Given a report `vibe --resume <uuid> --disabled-tools bash --auto-approve --agent explore --add-dir /tmp/other`, when the engine evaluates it with the built-in rules, then it is `Trusted` (`resume_rules::tests::a_vibe_report_keeps_tool_removal_and_drops_approval_and_folder_access`)
- [x] Given that report, when its command is built, then it is `vibe --resume <uuid> --disabled-tools bash` (same test)
- [x] Given a report `vibe --resume <uuid> --yolo --trust --approval-policy auto-approve --smart-approve --enabled-tools bash`, when it is evaluated, then the command is `vibe --resume <uuid>` (`resume_rules::tests::a_vibe_report_drops_every_approval_trust_and_tool_grant_flag`)
- [x] Given a report `vibe --resume <uuid> --agent=explore --disabled-tools=bash`, when it is evaluated, then the command is `vibe --resume <uuid> --disabled-tools=bash` (`resume_rules::tests::a_vibe_flag_typed_with_equals_is_kept_or_dropped_as_typed`)
- [x] Given a report `vibe --resume not-a-uuid`, when it is evaluated, then it is not `Trusted` (`resume_rules::tests::a_vibe_report_without_a_uuid_session_or_with_an_unknown_flag_is_not_trusted`)
- [x] Given a report `vibe --agent explore` without `--resume`, when it is evaluated, then it is not `Trusted` (same test; live in US-009: `refused`, `no_rule`)
- [x] Given a report `vibe --resume <uuid> --unknown-flag`, when it is evaluated, then it is not `Trusted` (same test)
- [x] Given a report whose argv[0] is `C:\Users\Arthur\.local\bin\vibe.exe` or `/home/u/.local/bin/vibe`, when it is evaluated, then it matches the built-in rule and the command starts with that same path (`resume_rules::tests::a_vibe_launcher_named_by_its_path_matches_the_rule_and_restarts_that_path`. Live, vibe 3.2.2 reports `C:\Users\Arthur\.local\bin\vibe` without `.exe`; see Changelog 1.3 and `rules_program::an_absolute_windows_path_without_an_extension_resolves_through_the_recorded_pathext`)
- [x] Given the catalog, when the launch shim's token policy is generated, then `keeps_program_resume_token("vibe")` is true (`runtime_catalog::tests::mistral_vibe_resumes_its_reports_natively_and_names_its_launcher_handoff`, `program_resume_token::vibe_reports_natively_and_keeps_the_token`)

#### US-007: A Windows launch shim for vibe
**Description:** As a Windows user, I want Paneflow's `vibe.exe` shim installed, so that a vibe started in a pane carries the pane's markers and token like the other agents.

**Priority:** P0
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given `packaging/wix/main.wxs`, when it is read, then it installs `vibe.exe` beside the other agent shims (`packaging_tests::windows_packaging_ships_one_shim_per_shimmed_catalog_runtime`)
- [x] Given `scripts/stage-windows-helpers.ps1`, when it runs, then it stages `vibe.exe` beside the other agent shims (same test, which reads the staging list)
- [x] Given a pane where Paneflow's helper folder precedes `~\.local\bin` on `PATH`, when the user types `vibe`, then the real vibe starts and receives `OSC7577_TOKEN` (live on Windows, US-009: `Get-Command vibe` resolves the dev home's `cache\bin\0.20.0\vibe.exe`, the pane holds a 43-character token, and the real vibe's reports reach the host as records; Unix: `program_resume_token::vibe_reports_natively_and_keeps_the_token`)
- [x] Given no other `vibe.exe` on `PATH`, when the shim runs, then it exits with its existing not-found error and starts nothing (`nested_helper_dirs::a_vibe_shim_without_a_real_vibe_on_path_fails_with_127_and_starts_nothing`, Windows and Linux)
- [x] Given a test that compares the two Windows lists with the catalog's runtimes that support Windows and have a launch shim (`runtime_catalog.rs:218`), when a runtime is missing from either list, then the test fails and names it (existing `packaging_tests::windows_packaging_ships_one_shim_per_shimmed_catalog_runtime` and `a_fixture_runtime_without_a_wix_entry_fails_naming_its_alias`)

#### US-008: Prove vibe's resume end to end through the host
**Description:** As a maintainer, I want vibe's resume proven through the real host on Unix and through the restore decision on Windows, so that the chain does not rest on the engine's unit tests alone.

**Priority:** P0
**Dependencies:** Blocked by US-006, US-007

**Acceptance Criteria:**
- [x] Given a `cfg(unix)` host test where a script `<root>/bin/vibe` execs the session fixture copied as `<root>/lib/python3.14/site-packages/vibe/_bin/vibe-rs` with argv[0] `vibe`, and the fixture reports `<root>/bin/vibe --resume <uuid>`, when the host is killed and the session restored, then the restarted command is `<root>/bin/vibe --resume <uuid>` (`program_resume_launch::a_killed_host_restarts_a_fake_vibe_launcher_that_execs_its_binary_inside_its_install_folder`, run in WSL)
- [x] Given that restore, when the pane is shown, then no banner is offered (same test: outcome `Prepared`, no reason)
- [x] Given the same test with the fixture copied outside `<root>`, when the session is restored, then the restore is offered behind the banner and nothing runs (`program_resume_launch::a_fake_vibe_binary_outside_its_launcher_install_folder_is_untrusted_and_nothing_runs`: `program_differs`, plain shell)
- [x] Given a Windows restore decision test on the owner facts of F5 and the report `C:\Users\Arthur\.local\bin\vibe.exe --resume <uuid>`, when it runs on Windows, then the decision is to resume that command in the default ask mode without a banner (`resume_rules::tests::a_windows_vibe_report_from_its_python_launcher_chain_resumes_with_the_default_config`, on `ResumeConfig::from_text(None)`: the default mode is now `on`, which `ask` maps to. The test also runs the argv[0] without `.exe` that vibe really reports)

#### US-009: Validate Mistral Vibe on Windows
**Description:** As a maintainer, I want real vibe 3.2.2 proven on this Windows machine, so that Windows does not rest on recorded process trees.

**Priority:** P0
**Dependencies:** Blocked by US-008

**Acceptance Criteria:**
- [x] Given a debug Paneflow on its own tagged home (`scripts/dev.ps1 -Tag vibe`), when `vibe` runs in a pane, then the sidebar shows a Mistral Vibe row (2026-12-11, debug build on `~/.paneflow-dev-vibe` launched directly, as `dev.ps1` does: the Agents section shows the row with a `No status` badge, and `paneflow ps` lists tool `vibe`)
- [x] Given that row with no OSC 7501 received, when its status is hovered, then the tooltip reads "Mistral Vibe does not report its status on Windows." (hovered with agent-desktop on 2026-12-11: the tooltip reads exactly that)
- [x] Given a vibe pane after one saved turn, when the dev host is stopped by its PID with `Stop-Process -Id <pid> -Force` and the app relaunched, then the pane runs `C:\Users\Arthur\.local\bin\vibe.exe --resume <id>` (2026-12-12, after a Vibe-allowance key replaced the Studio key that drew on the API allowance the Free plan lacks: one turn saved session `20057289-d6ac-b1cf-5ca9-36c21fdd6efd`, vibe reported `C:\Users\Arthur\.local\bin\vibe --resume 20057289-... --auto-approve`; after `Stop-Process -Id` on the host and the window and a relaunch, `resume_attempt` read `settled` and the pane ran `"C:\Users\Arthur\.local\bin\vibe.EXE" --resume 20057289-d6ac-b1cf-5ca9-36c21fdd6efd`, the file `PATHEXT` resolved)
- [x] Given that restore, when the pane is shown, then no banner is offered (screenshot of the window after the restore: no banner)
- [x] Given that restarted vibe, when it opens, then it shows the earlier exchange (the pane shows the prompt, the `PANEFLOWPONG` answer, then `Resumed session 1fdd6efd.`)
- [x] Given that restarted vibe, when the dev host is stopped and the app relaunched a second time, then the pane resumes the same session again (A7) (the restarted vibe, run outside the shim, reported again as record 6; the second kill and relaunch ran `vibe.EXE --resume 20057289-...` again and showed the same exchange)
- [x] Given a vibe started with `--auto-approve`, when the same restore runs, then the restarted command holds no `--auto-approve` (the restarted command line holds only `--resume <id>`. Open decision: vibe stores the approval policy in the session, so the resumed vibe still runs in auto-approve, shows `auto approve` in its footer, and reports `--approval-policy auto-approve`, which the rule drops again; see Changelog 1.3)
- [x] Given a vibe whose session logging is off in its config, when the same restore runs, then the pane runs nothing without the user's click (2026-12-11: logging turned off with `VIBE_SESSION_LOGGING__ENABLED=false`, vibe's environment layer, rather than by editing the user's `~/.vibe/config.toml`. vibe reported `C:\Users\Arthur\.local\bin\vibe --auto-approve` with no `--resume`; after `Stop-Process -Id` on the host and the window and a relaunch, `resume_attempt` read `refused`, `no_rule`, the pane came back as a plain shell, and no vibe process ran)
- [x] Given the session of the third criterion, when its `meta.json` is read, then its key names are recorded in this PRD's Changelog (A4) (Changelog 1.3)

---

### EP-003: A complete Mistral Vibe row in Settings › Agents

Mistral Vibe gets its icons, its launcher button, its skill integration and an Update button, on every OS.

**Definition of Done:** the Settings card shows Mistral Vibe with its icon, its native integration row, a working skill switch on Windows and Unix, and an Update button that plans `uv tool upgrade mistral-vibe` for a uv install.

#### US-010: Icons and visibility key
**Description:** As a user, I want Mistral Vibe to look like itself in the launcher and in Settings, and to hide its button like any other agent's.

**Priority:** P1
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given `src-app/assets/icons/tiles/vibe.svg`, when it is compared with icons.paneflow.dev's `/mistral.svg`, then they are byte for byte identical (SHA-256 of the file and of the live `/mistral.svg` identical, 2026-12-11)
- [x] Given `src-app/assets/icons/tiles/vibe-dark.svg`, when it is compared with icons.paneflow.dev's `/mistral-dark.svg`, then they are byte for byte identical (SHA-256 identical to the live `/mistral-dark.svg`, 2026-12-11)
- [x] Given `src-app/assets/agents/vibe.svg`, when its paths are compared with vibe's `distribution/zed/icons/mistral_vibe.svg`, then they draw the same glyph, filled with `currentColor` (the ten paths compared by script with `mistral_vibe.svg` at mistral-vibe `72bf84d8`; `fill="currentColor"`; drawn in the live Settings card)
- [x] Given the commit that adds `agents/vibe.svg`, when its message is read, then it names the source file and its Apache-2.0 license (`d22fc273`: "reproduces the paths of `distribution/zed/icons/mistral_vibe.svg` from mistralai/mistral-vibe, licensed under Apache-2.0")
- [x] Given `vibe_button_visible: false` in `paneflow.json`, when the launcher is drawn, then it holds no Mistral Vibe button (`agent_launcher::tests::a_hidden_mistral_vibe_button_is_left_out_of_the_launcher`, through `paneflow_config::loader::try_parse_and_validate` and `TerminalAgent::visible`)
- [x] Given `vibe_button_visible: false`, when the config is validated against `schemas/paneflow.schema.json`, then it is valid (`schema::tests::the_public_schema_accepts_a_boolean_mistral_vibe_visibility_and_refuses_a_string`)
- [x] Given `vibe_button_visible: "yes"`, when the config is loaded, then validation reports the key and the button keeps its default visibility (`a_mistral_vibe_visibility_that_is_not_a_boolean_is_reported_and_left_at_its_default`; reported as a load warning by `loader::agent_button_visibility_errors`, see Changelog 1.5)

#### US-011: Skill-only integration on Windows
**Description:** As a Windows user, I want `paneflow integrations install vibe` to install the conductor skill where vibe reads it, so that vibe can drive Paneflow.

**Priority:** P1
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given Windows, when `paneflow integrations install vibe` runs, then `%USERPROFILE%\.agents\skills\paneflow-conductor\SKILL.md` exists (live, debug build on `~/.paneflow-dev-vibe-update`, 2026-12-11; Unix: `tests/vibe_cli.rs`)
- [x] Given that install, when the command ends, then it exits 0 (live on Windows, exit 0; `vibe_cli::the_integrations_cli_installs_the_vibe_skill_without_the_hook_helpers` in WSL)
- [x] Given that install, when `paneflow integrations uninstall vibe` runs, then the skill folder is removed unless another runtime's record still uses it (the verb is `remove`, see Changelog 1.5: `vibe_cli` test and `integrations::tests::removing_vibe_keeps_the_skill_while_codex_still_records_it`)
- [x] Given a skills folder that cannot be written, when the install runs, then it exits non-zero (`integrations::tests::a_vibe_install_into_an_unwritable_skills_folder_fails_naming_it_and_writes_no_marker`)
- [x] Given that failure, when its error is read, then it names the folder (same test: the error holds the `.agents/skills` path)
- [x] Given that failure, when the integration markers are read, then none was written for vibe (same test: no marker and no record)
- [x] Given hook helpers that fail to extract, when the user turns on vibe's integration in Settings, then the skill is still installed, which closes the gap left open in `tasks/prd-fx-integration.md` Changelog 1.8 (`settings::tabs::agents::tests::a_skill_only_switch_installs_without_the_hook_helpers_and_a_hooks_switch_needs_them`: a skill-only runtime never calls the extractor; the CLI skips it too, `launch.rs`)
- [x] Given the Settings card, when Mistral Vibe is shown, then it has a native integration row and a skill row (`dialogs::tests::the_mistral_vibe_card_names_its_native_integration_and_offers_the_conductor_skill`, and the live dialog on Windows)

#### US-012: Latest version from PyPI
**Description:** As a user, I want Paneflow to know vibe's latest release, so that the Update button appears when one exists.

**Priority:** P1
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given `[update] pypi_package = "mistral-vibe"`, when the catalog is built, then the runtime exposes the package (`build_support::tests::a_pypi_package_is_generated_as_the_runtime_update_registry`, `runtime_catalog::tests::mistral_vibe_resumes_its_reports_natively_and_names_its_launcher_handoff`)
- [x] Given a runtime declaring both `npm_package` and `pypi_package`, when the catalog is built, then the build fails and names both keys (`build_support::tests::a_pypi_package_is_rejected_beside_an_npm_package_or_when_it_is_not_a_project_name`)
- [x] Given a recorded PEP 691 response listing `3.2.1`, `3.2.2` and `3.3.0rc1`, when the latest version is computed, then it is `3.2.2` (`agent_updates::tests::the_latest_pypi_release_skips_pre_releases_and_yanked_files`)
- [x] Given a response whose highest version has only yanked files, when the latest version is computed, then the next highest version with a non-yanked file is chosen (same test)
- [x] Given a network error, when the latest version is requested, then no version is returned and no update is offered (`agent_updates::tests::a_pypi_body_that_is_not_the_expected_json_or_a_network_error_offers_no_update`, a closed local port)
- [x] Given a body that is not the expected JSON, when the latest version is requested, then no version is returned and no update is offered (same test, an HTML body served locally)
- [x] Given `vibe --version` printing `vibe 3.2.2`, when the installed version is read, then it is `3.2.2` (`agent_launcher::tests::the_mistral_vibe_version_line_reads_as_its_release`; live row read `v3.2.2`)
- [x] Given the request, when it is sent, then its `Accept` header is `application/vnd.pypi.simple.v1+json` and its URL holds no user data (`agent_updates::tests::the_pypi_request_asks_for_the_simple_json_form_of_the_public_project_page`: request line `GET /simple/mistral-vibe/`)

#### US-013: Update through uv
**Description:** As a user who installed vibe with uv, I want the Update button to run `uv tool upgrade mistral-vibe`, so that I update vibe the way it was installed.

**Priority:** P1
**Dependencies:** Blocked by US-012

**Acceptance Criteria:**
- [x] Given a `vibe` whose real path lies under `<uv tool dir>/mistral-vibe/`, when the update is planned, then the method is uv and the command is `uv tool upgrade mistral-vibe` (`agent_updates::tests::a_vibe_whose_real_file_lies_in_its_uv_tool_folder_is_updated_with_uv`)
- [x] Given a Windows `vibe.exe` copy that `<uv tool dir>/mistral-vibe/uv-receipt.toml` lists as an entry point's `install-path`, when the update is planned, then the method is uv (`agent_updates::tests::a_vibe_copy_that_the_uv_receipt_lists_as_an_entry_point_is_updated_with_uv`; live dialog read "Automatic (uv)")
- [x] Given `UV_TOOL_DIR` set, when the uv tool folder is resolved, then it is that folder (`agent_updates::tests::the_uv_tool_folder_follows_uv_tool_dir_then_the_platform_default`)
- [x] Given `UV_TOOL_DIR` unset on Linux or macOS, when the uv tool folder is resolved, then it is `$XDG_DATA_HOME/uv/tools` when `XDG_DATA_HOME` is set, else `~/.local/share/uv/tools` (same test)
- [x] Given `UV_TOOL_DIR` unset on Windows, when the uv tool folder is resolved, then it is `%APPDATA%\uv\tools` (same test)
- [x] Given a `vibe` under a Homebrew `Cellar/mistral-vibe/` path, when the update is planned, then the command is `brew upgrade mistral-vibe` (`agent_updates::tests::a_vibe_installed_by_neither_uv_nor_homebrew_is_refused_and_homebrew_keeps_its_rule`)
- [x] Given a `vibe` neither uv nor Homebrew installed, when the update is planned, then it is refused with "Update Mistral Vibe with the installer you used." (same test)
- [x] Given a malformed receipt and no other match, when the update is planned, then it is refused as in the previous criterion (`agent_updates::tests::a_vibe_copy_that_the_uv_receipt_lists_as_an_entry_point_is_updated_with_uv`)
- [x] Given the update command, when it runs, then its stdin is closed, as for every other method (`agent_updates::tests::the_uv_update_runs_with_stdin_closed`)
- [x] Given an older vibe installed with uv on this Windows machine and PyPI's latest newer, when the Update button runs in a debug Paneflow on its own tagged home, then `uv tool upgrade mistral-vibe` upgrades vibe without input (A2) (live 2026-12-11: a scratch uv install of 3.2.2, see Changelog 1.5; the row went to "Downloading mistral-vibe (39.7MiB)", then `vibe --version` read `vibe 3.2.3`, no input)
- [x] Given that upgrade, when the installed version is read again, then the row shows the new version and offers no update (live: the row read "v3.2.3 · Updated" with no Update button)

---

### EP-004: Mistral Vibe sessions in the sessions sidebar

The sessions sidebar lists the vibe sessions of the workspace folder, and opening one resumes it.

**Definition of Done:** a workspace with vibe sessions lists them newest first, and opening one types `vibe --resume <id>` into its pane.

#### US-014: A vibe session reader
**Description:** As a vibe user, I want my recent vibe sessions in the sidebar, so that I can reopen one without vibe's picker.

**Priority:** P2
**Dependencies:** Blocked by US-006, US-009

**Acceptance Criteria:**
- [x] Given `reader = "vibe"`, when the catalog is built, then it builds (`runtimes/vibe/runtime.toml` `[sessions]`; `runtime_catalog::tests::mistral_vibe_resumes_its_reports_natively_and_names_its_launcher_handoff` reads `RuntimeSessionReader::Vibe`)
- [x] Given an unknown reader, when the catalog is built, then its error lists `vibe` among the accepted readers (`build_support::tests::an_unknown_session_reader_fails_listing_the_accepted_readers`)
- [x] Given a fixture store in the shape of vibe 3.2.2's files, with synthetic ids, titles and folders only, when it is committed, then it holds no title or path from Arthur's real sessions (`src-app/tests/fixtures/vibe-store/`, folders written as the placeholders `@WORKSPACE@` and `@ELSEWHERE@`, pinned by `vibe_sessions::tests::the_committed_fixture_holds_only_synthetic_folders_and_users`; a one-off comparison on 2026-12-11 found none of the 7 titles, folders, ids or user names of the 4 real sessions in `~/.vibe` inside the fixture)
- [x] Given that fixture under a test `VIBE_HOME`, when the reader runs for the workspace folder, then it lists each session of that folder with its id (`vibe_sessions::tests::the_fixture_lists_the_workspace_sessions_newest_first_with_their_titles`, through `read_sessions_under`, the function the sidebar's dispatch calls with `VIBE_HOME` and the home folder)
- [x] Given a listed session with a `title`, when it is shown, then the title is its summary (`vibe_sessions::tests::the_fixture_lists_the_workspace_sessions_newest_first_with_their_titles`)
- [x] Given sessions with `bumped_at`, with only `end_time`, and with only `start_time`, when they are listed, then they are ordered newest first by `bumped_at`, else `end_time`, else `start_time` (same test: the fixture holds one session of each kind)
- [x] Given a session whose `origin_directory` is the workspace folder and whose `working_directory` is not, when the reader runs, then it is listed (`vibe_sessions::tests::a_session_whose_origin_is_the_workspace_is_listed_from_its_worktree`)
- [x] Given `session_logging.save_dir` in `$VIBE_HOME/config.toml`, when the reader runs, then it reads that folder's `unified` store instead (`vibe_sessions::tests::the_configured_save_dir_replaces_the_default_store`; a leading `~` expands to the home folder, `vibe_sessions::tests::a_save_dir_under_the_home_folder_expands_its_tilde`)
- [x] Given a session folder without `CURRENT`, when the reader runs, then that session is skipped and logged (`vibe_sessions::tests::a_session_folder_without_current_is_skipped_and_logged`)
- [x] Given a `meta.json` that is not JSON or lacks a string `session_id` or `environment.working_directory`, when the reader runs, then that session is skipped and logged (`vibe_sessions::tests::a_meta_that_is_not_json_or_lacks_its_strings_is_skipped_and_logged`)
- [x] Given a `meta.json` above 1 MiB, when the reader runs, then it is not read, and that session is skipped and logged (`vibe_sessions::tests::a_meta_above_one_mebibyte_is_not_read`: the size is read from the file's metadata before any byte)
- [x] Given an id the descriptor's pattern rejects, when the reader runs, then that session is skipped and logged (`vibe_sessions::tests::an_id_the_descriptor_pattern_rejects_is_skipped_and_logged`)
- [x] Given a session whose `listing-summary.json` holds `entry.identity.kind = "subagent"`, when the reader runs, then it is not listed (`vibe_sessions::tests::a_subagent_session_is_not_listed`)
- [x] Given a session whose `meta.json` holds a non-null `archived_at`, when the reader runs, then it is not listed, as vibe's picker hides it (`vibe_sessions::tests::an_archived_session_is_not_listed`; added by the review, Changelog 1.8)
- [x] Given a Windows store whose `working_directory` differs from the workspace folder only by case or separators, when the reader runs, then the session is listed (`vibe_sessions::tests::a_windows_folder_differing_by_case_or_separators_is_the_workspace`, `cfg(windows)`, run on Windows 11)
- [x] Given a store with more entries than the walk budget, when the reader runs, then it stops at the budget and returns what it read (`vibe_sessions::tests::the_walk_stops_at_its_entry_budget_and_keeps_what_it_read`; the budget is 10,000 entries, like the Grok reader)
- [x] Given a listed session, when it is opened from the sidebar, then the pane receives `vibe --resume <id>` (`vibe_sessions::tests::a_listed_session_opens_as_vibe_resume_with_its_id` feeds a session the reader listed to `sessions_sidebar::resume_command`, the command both sidebar open paths type, `resume_session_from_sidebar` and the split in `event_handlers`; `sessions_sidebar::tests::resume_command_renders_expected_agent_commands` gained the Mistral Vibe row)

---

### EP-005: Upstream: vibe reports its status on Windows

A local vibe branch proves that vibe can send OSC 7501 on Windows inside Paneflow, and Arthur gets a ready request to send to Mistral.

**Definition of Done:** a locally built `vibe-rs.exe` shows Thinking and Finished in a debug Paneflow, vibe's own gates pass on the branch, and the French draft exists. Nothing is pushed or posted.

#### US-015: Prove the change on a local vibe branch
**Description:** As a Windows vibe user, I want vibe to report its turn state on Windows, so that the sidebar shows Thinking and Finished.

**Priority:** P1
**Dependencies:** Blocked by US-009

**Acceptance Criteria:**
- [x] Given a local branch of `C:\dev\mistral-vibe` from `56f94359`, when `program_status::supported()` is read, then it is `stdout().is_terminal()` on every OS (through `reports_supported`, see Changelog 1.9)
- [x] Given Windows, when vibe starts, then it does not send the `ESC ] 7501 ; ?` query
- [x] Given vibe's stdout redirected to a file, when a turn runs, then the file holds no OSC 7501 sequence (a headless `-p` turn; interactive mode refuses a non-terminal stdout, see Changelog 1.9)
- [x] Given vibe's own test suite on the branch, when it runs on Windows, then a test proves each of the first two criteria (library tests, red then green on Windows; vibe's `units` binary does not build on Windows at `56f94359`, see Changelog 1.9)
- [x] Given the locally built `vibe-rs.exe` run directly in a debug Paneflow on its own tagged home, with `VIBE_INVOCATION_BIN` set to `vibe.exe` and `VIBE_APP_SERVER_BIN` set to the installed app server, when a turn runs, then the row shows Thinking during the turn
- [x] Given that turn, when it ends, then the row shows Finished (review 2026-12-11 failed it, see Changelog 1.10; fixed in Paneflow and proved on Windows 2026-12-11, see Changelog 1.12: the row stays under Done with the Mistral icon, also when the walk from the pane no longer reaches vibe-rs)
- [x] Given `experimental_enable_tab_status = false` in vibe's config, when the same turn runs, then the row shows no turn state (set through `VIBE_EXPERIMENTAL_ENABLE_TAB_STATUS=false`, vibe's environment layer)
- [x] Given the installed vibe under `%APPDATA%\uv\tools\mistral-vibe`, when the story ends, then its files are unchanged
- [x] Given the branch, when the story ends, then it exists only locally: nothing was pushed

#### US-016: Draft the upstream request
**Description:** As Arthur, I want a short request for Mistral in French first, so that I can approve it before anything is posted.

**Priority:** P2
**Dependencies:** Blocked by US-015

**Acceptance Criteria:**
- [x] Given F11, when the draft is written, then it is an issue or an Ideas discussion, not a pull request, and it says why
- [x] Given the draft, when it is read, then it states the two edits of TD-07 and the evidence of US-015
- [x] Given the draft, when it is saved, then it is French, under `tasks/vibe-upstream/` (local evidence, not tracked), with no English version until Arthur approves the French one
- [x] Given the story, when it ends, then nothing was posted to GitHub or any other service

---

### EP-006: Linux validation (final)

Every live check with real vibe, on Arthur's Fedora dual boot, in a debug instance on its own tagged home.

**Definition of Done:** every US-017 check is recorded with its result in this PRD's Changelog, and a failed check has set its story back to IN_REVIEW with the reason.

#### US-017: Validate Mistral Vibe on Fedora
**Description:** As a maintainer, I want each behavior proven with real vibe on Linux, so that the Unix resume does not rest on a fixture alone.

**Priority:** P0
**Dependencies:** Blocked by US-008, US-010, US-011, US-013, US-014

**Acceptance Criteria:**
- [ ] Given vibe installed with `uv tool install mistral-vibe` on Fedora, when the real path of `vibe-rs` is read, then it lies inside the install folder of TD-02 (A1)
- [ ] Given a vibe pane, when a turn runs, then the row shows Thinking during it
- [ ] Given that turn, when it ends, then the row shows Finished
- [ ] Given a vibe pane after one saved turn, when the dev host is killed with `kill -KILL <pid>` and the app relaunched, then the pane runs `<path of the vibe launcher> --resume <id>`
- [ ] Given that restore, when the pane is shown, then no banner is offered
- [ ] Given that restarted vibe, when it opens, then it shows the earlier exchange
- [ ] Given that restarted vibe, when the dev host is killed and the app relaunched a second time, then the pane resumes the same session again (A7)
- [ ] Given a vibe started with `--yolo`, when the same restore runs, then the restarted command holds no `--yolo`
- [ ] Given `paneflow integrations install vibe`, when vibe lists its skills, then `paneflow-conductor` is among them
- [ ] Given a workspace with vibe sessions, when the sessions sidebar opens, then it lists them newest first
- [ ] Given a listed session, when it is opened, then vibe resumes it
- [ ] Given an installed version older than PyPI's latest, when the Update button runs, then `uv tool upgrade mistral-vibe` upgrades vibe without input
- [ ] Given that upgrade, when `uv tool list --show-python` or the receipt is read, then the Python version is the one recorded before it (A2)
- [ ] Given the launcher and Settings, when Mistral Vibe is shown, then its icon is the one of US-010
- [ ] Given any check that fails, when the result is recorded, then the story it disproves is set back to IN_REVIEW with the reason

---

### EP-007: CI (final)

Every workflow is green on the commit that merges, and the macOS leg proves the Unix tests on Apple silicon.

**Definition of Done:** every required workflow of the pull request passes on its final commit, and the log of the macOS leg shows a `PASS` line for each Unix test of US-004 and US-008.

#### US-018: Bring every workflow to green, macOS included
**Description:** As a maintainer, I want the whole change proven by CI on every shipping target, so that it merges without a red job and without a hand check on a Mac.

**Priority:** P0
**Dependencies:** Blocked by US-017

**Acceptance Criteria:**
- [ ] Given each CI run of the branch, when its result is recorded in this PRD's Changelog, then the record lists every failed job of that run and the commit that fixed it
- [ ] Given the final commit, when its runs end, then `tests_pass` and every job it depends on in `.github/workflows/run_tests.yml` pass
- [ ] Given the final commit, when the log of the `macOS aarch64 smoke build` job is read with `gh run view --log`, then it shows a `PASS` line for each exec handoff host test of US-004 and for `program_resume::tests::a_parent_started_as_an_interpreter_with_a_script_is_recorded_with_both` of US-001
- [ ] Given the same log, when it is read, then it shows a `PASS` line for each vibe host test of US-008
- [ ] Given the final commit, when the log of the `Windows x86_64 libghostty check` job is read, then it shows a `PASS` line for each Windows test of US-002, US-007, US-008 and US-011
- [ ] Given a failure that a rerun turns green, when it is recorded, then it is reported as a flake with its test name and not counted as a pass (R7.3)

## Open Questions

- **Keep `--agent` when its value is not an approval policy?** It needs a value-conditional flag action that the rule grammar lacks. Until then a user rule can keep it. Nothing in this PRD depends on the answer.
- **A dedicated Mistral Vibe tile.** The tile is Mistral's brand mark from icons.paneflow.dev; a Vibe tile would need to be added to that site first.
- **A second rule `["vibe"]`.** It would restart an unsaved session fresh without asking. A fresh start resumes nothing, so this PRD leaves it out.
- **Windows status version.** Once Mistral ships the change, `status_since` gains `windows = "<version>"`.
- **Legacy session folders** in the sidebar, if users of vibe 2.x ask for them.

## Files NOT to Modify

- `RULES.md`: the owner's invariants (R0.1).
- `vendor/**` and `native/**`: upstream copies and the terminal engine.
- `crates/paneflow-shim/src/exec.rs`: the token policy is generated from the catalog and does not change.
- Released sections of `CHANGELOG.md`: a new entry goes under the unreleased heading.
- The installed vibe (`%APPDATA%\uv\tools\mistral-vibe`, `C:\Users\Arthur\.local\bin\vibe.exe`, and the uv install on Fedora outside the Update button's own run): the user's working copy.
- `C:\dev\mistral-vibe` outside a local branch: EP-005 works on its own branch and never pushes.
[/PRD]
