[PRD]
# PRD: A test suite that proves the shipped code in half the time

> **Frozen on 2026-12-16.** EP-001 to EP-003 are done and recorded here. The remaining work moved to [`test-suite-speedup/brief.md`](test-suite-speedup/brief.md) and [`test-suite-speedup/tasks.md`](test-suite-speedup/tasks.md); this file stays as the reference for the evidence, the decisions D1 to D10 and the assumptions A1 to A11.

## Changelog

| Version | Date | Author | Summary |
|---------|------|--------|---------|
| 1.0 | 2026-12-15 | Arthur Jean | Initial PRD, from the read-only audit of every Paneflow test on 2026-12-15 (HEAD `042d16d6`, CI durations of run 49131109087 on `da496152`). Seven epics: one documented runner and four defects, lossless removals, mechanical speedups, injectable production timings, removal of the test-only in-process PTY runtime after its gates move to the host, lighter test binaries, and native coverage-based test selection. |
| 1.1 | 2026-12-15 | Arthur Jean | EP-001 implemented, at `IN_REVIEW`. US-001: AGENTS.md, CONTRIBUTING.md, the pull request template, the release runbook and also the release skill's Step 1 (`.claude/skills/release/SKILL.md`, which said `cargo test`) name `cargo nextest run --workspace --locked --profile ci`; the runbook is ignored by git in the uncommitted sweep (`.gitignore` line `**/.claude/`), so its edit ships only once the sweep tracks it. US-002: A8 held: with the `server::Server` error text, both engine tests failed before the fix (split: `CliError "the layout op split was refused: pane_limit (refused)"`; send: `instance unreachable: ... (bad_request)`). The fix classifies the transport's `IpcCallError` instead of parsing a `paneflow error N:` prefix: `Failed` and `Busy` fail the step, `Unreachable` and `TimedOut` abort as unreachable; the report is built by `Engine::report_document`, which the tests read. US-003: the Vibe reader adds `Listing.rejected` to its omitted count, as Grok does; the red test failed before the fix with `left: None, right: Some("1 older session hidden")`. Its proof reads the reader the sidebar scan calls (`vibe_sessions::read_sessions_under`, now `pub(crate)`) and the note the sidebar renders (`hidden_sessions_note`, factored out of `render_sessions_group`), not a GPUI render. US-004: the profiling build of the baseline also picks `paneflow-server` or `paneflow-host` by the baseline tree, as US-006 does. US-005, A10: CI run 49538481432 (`042d16d6`, Performance gates green) measured a dead worker: its `worker` pid 54111 was the exited `serve run` (1 thread, `cpu_ns` 10,000,000 before and after the 30 s window), so `worker.idle.cpu_ms` passed vacuously at 0 ms; the worker counters (15 sweeps, 0 snapshots) were live, read from the server's in-process worker on the same endpoint. The harness now measures an in-server worker as the server process (`worker.idle.cpu_ms` then counts the whole `paneflow-host` process, 20 ms in that run against the 30 ms bound) and records W04 and the endurance worker cycles as pending for it. |
| 1.2 | 2026-12-15 | Arthur Jean | EP-001 review on Windows (uncommitted tree on `49c1e92a`). US-001, US-002 and US-003 are `DONE`; US-004, US-005 and US-006 stay `IN_REVIEW`, each on its one criterion only CI on a pushed commit proves (the macOS qualification dispatch, the `Performance gates` run, the `perf-ab.yml` dispatch with an empty base). Entry points checked: `paneflow flow run` reaches `flow_cmd::run` through `cli::dispatch` with `server::Server`, whose `try_call` maps `unreachable` and `disconnected` to `Unreachable` and every other refusal to `Failed`; the sidebar scan reaches `vibe_sessions::read_sessions_for_cwd_with_omitted` through `agent_sessions.rs:401`. Red runs reproduced by the reviewer: with the old prefix parse put back in `request_refusal`, the split and send tests fail (`instance unreachable: the layout op split was refused: pane_limit (refused)`); without `listing.rejected` in the Vibe count, the note test fails (`left: None`). Gates: `cargo fmt --check`, workspace clippy, `check-source-hygiene.sh`, `check-test-wallclock.sh`, `check-workflows.sh` and zizmor pass; nextest passes the 48 flow, sidebar and Vibe tests of `paneflow-app` and the 57 non-ignored tests of `paneflow-server --test persistent_baseline`; `cargo test -p paneflow-host --test persistent_baseline --no-run` fails with "no test target named `persistent_baseline`". Outside this epic: `release-linux.yml`, `release-macos.yml`, `release-windows.yml`, `run_tests.yml` (macOS smoke build) and `libghostty-linux.yml` still build `-p paneflow-host`, which declares no binary since `e5613f9a`, while the bundle scripts expect `target/.../paneflow-host` from `paneflow-server`. |
| 1.3 | 2026-12-15 | Arthur Jean | Arthur's decision: no criterion of this PRD is proven by CI while the client/server rework of `tasks/prd-rex-client-server.md` is in progress, because CI does not reflect the real state of the code until it ends. EP-001 is `DONE` on local proof: US-004's dispatch criterion is dropped, US-005's gates run after the fix and US-006's "base is measured" are reworded to their local proof (see each criterion). What the pushed commit `e28d11e1` showed anyway: perf-ab run 49558764290 built the `v0.20.0` base from `paneflow-host`, then its active scenario stopped with `the detached host starts: ExitedEarly` (exit 2), because the head harness starts the host with `--maintain-integrations` (`paneflow-host/src/bootstrap.rs`, added by `e5613f9a`), which a host older than that commit refuses; an A/B against any base before `e5613f9a` cannot measure until the harness starts an older host without it. Its instruction-count regression is in the editor benchmarks (`editor::open_300kb_highlighted` +305 %), outside this epic. run_tests 49558737984 failed `ipc_endpoint_fallback::a_root_owned_xdg_runtime_dir_keeps_ipc_reachable_from_an_external_terminal` on both Linux legs and the `paneflow-ai-hook` size cap (387,008 B against 384,000 B), both already failing identically on `49c1e92a` (run 49553988372). |
| 1.4 | 2026-12-15 | Arthur Jean | Following 1.3, every CI-based proof of EP-002 to EP-007 becomes a local measurement (Arthur's choice): the Goals compare a full local run on the Windows host and in WSL against a local baseline taken before EP-002, since the CI numbers of run 49131109087 are not comparable with a local machine; the Definitions of Done of EP-003, EP-004 and EP-005 and the criteria of US-019, US-028/029, US-030, US-032, US-040 and US-051 name local runs (see the Constraint "No proof on CI"). EP-002's removed-test seconds come from `durations.tsv`. US-052's nightly workflow stays a deliverable as written; only its proof is local. |
| 1.5 | 2026-12-15 | Arthur Jean | EP-002 implemented in the working tree, uncommitted. **Local baseline** (Goal row 1), at `c32177ab` before the epic's first change, `cargo nextest run --workspace --locked --profile ci -j 4` below normal priority: Windows host 7,053 tests run, 1,578.4 s summed, longest 98.1 s (`git_command_tests::agent_commits_never_hit_index_lock_while_probes_run`), 25 tests over 10 s and 11 over 20 s, one failure that predates the epic (`ui_primitives::view_cache::tests::production_code_caches_views_only_through_view_cache` names `redraw_guard.rs:111`); WSL Linux (clean clone) 7,371 tests run, 1,793.6 s summed, of which 620 s are two `paneflow-launch::resume_handoff` tests killed at the 310 s timeout, longest otherwise 62.3 s (`data_streams::a_ticket_and_a_token_past_sixty_seconds_are_unknown`), 17 over 10 s and 11 over 20 s, 7 failing tests that predate the epic (`resume_handoff` x2, `program_resume` x2, `an_elevated_host_gives_a_pane_no_token_unless_accept_elevated_is_set`, `ipc_endpoint_fallback::a_root_owned_xdg_runtime_dir_keeps_ipc_reachable_from_an_external_terminal`, and `validates_the_reviewed_macos_bundle_as_one_unit`, which needs the macOS archive the clone lacks). `cargo nextest list --workspace` in WSL: 7,365 tests at `042d16d6`, 7,371 at `c32177ab`. **Rows**, per story as applied / kept / stale, with the removed tests' seconds in `durations.tsv` (Linux, Windows): US-007 DUPLICATE 28/0/0, 24 tests removed, 37.4 s, 8.8 s. US-008 VACUOUS 10/1/0 (HS010 kept: the host dispatch is a `match` with no list to derive from and an undescribed method skips authorization, so the hand list is the only guard; HS001 counted applied by US-005), DEAD-CODE 4/0/0, TEST-ONLY-COPY 1/0/0, 11 tests, 0.8 s, 0.8 s; HS003 to HS005 make the helper-subprocess tests `#[ignore]` and spawn them with `--ignored`; HS006 adds the work counter `core_snapshot_fetches` to the worker so the push test asserts that no full snapshot is fetched. US-009 VACUOUS 25/1/0 (IC006 kept: a `cfg(unix)` backlog test whose behavior differs between Linux and macOS, not runnable on the Windows host), 18 tests, 0.2 s, 0.6 s; IC011 moves the platform check into the injected detection so the test bites on Windows; IC014 now asserts no `.{name}.{pid}.{seq}.tmp` file remains and fails when the rename is replaced by a copy. US-010 DUPLICATE 22/0/0 (IC044 applied with US-008's files; IC028 rewritten as an end-to-end loud-stderr run), 24 tests, 3.8 s, 39.4 s. US-011 DUPLICATE 22/0/0, 28 tests, 0.6 s, 2.1 s; IC069 makes OpenCode timestamps reuse `agent_sessions::unix_millis_to_iso8601`, so they keep their milliseconds. US-012 DEAD-CODE 7/0/0, TEST-ONLY-COPY 2/1/0 (IC080 kept: routing the 13 word-oracle fixtures through `compare_and_split` changes what each checks and needs a per-fixture review), 23 tests, 0.1 s, 0.3 s; D10 applied. US-013 VACUOUS 13/0/0, DUPLICATE 15/0/0, TEST-ONLY-COPY outside the PTY runtime table 1 applied (TD-050), TD-048 and TD-049 left to EP-005, 58 tests, 5.7 s, 9.0 s; TD-050 keeps `GhosttySession::extract_scrollback`, still called by three `attached_runtime.rs` tests, and the empty-terminal case moves to `display_terminal.rs`. US-014 VACUOUS 24/2/0 (AU-008 kept: it drives the shipped `resolved_event_surface_id`; AU-015 kept: its order assertion is the only check of the full group order its name states), DEAD-CODE 1/0/0, 14 tests, 0.2 s, 0.5 s; `ThemePalette::from_theme` removed, its 54 test callers use `with_generation`. US-015 DUPLICATE 30/1/0 (AU-029 and AU-032 moved into `paneflow-ipc-client`; AU-040 kept: the only test that removes a file then relists its folder; AU-056 and AU-057 applied by US-013), TEST-ONLY-COPY 6/0/0, 45 tests, 1.3 s, 2.3 s; AU-062 adds three layout pins in `app/layout_pins/settings_writes.rs` that drive the shipped settings writers. US-016 VACUOUS 29/1/0 (CR-04 kept: `reject_legacy_error` runs in every control command and these four tests are its only proof; CR-02 and CR-03 counted applied by US-002, CR-16 to CR-26 and CR-31 applied by US-009 on the same tests), DEAD-CODE applied by US-003, TEST-ONLY-COPY 3/0/0, 23 tests, 0.3 s, 0.6 s. US-017 DUPLICATE 22/0/0, 42 tests, 0.4 s, 1.0 s. US-018 DUPLICATE 22/0/0 (CR-57 and CR-59 to CR-68 applied by US-010 and US-011, CR-58 by US-008; inside CR-75 `cli_do.rs::with_no_server_running_a_script_method_starts_the_server_and_returns_its_result` stays, the only proof that a script starts the server), 15 tests, 1.2 s, 0.4 s. No row was stale. In all, 325 tests removed. **Pub items found with only test callers, recorded and kept** (US-012): `IdSource::is_leased`, `IdSource::await_lease`, `IdSource::release_lease` (`paneflow-layout/src/ids.rs`). |
| 1.6 | 2026-12-15 | Arthur Jean | EP-002 validation, at `IN_REVIEW`. Beyond the rows: AGENTS.md loses its `cargo test -p paneflow-app --test flex_nchild` line (the file is gone, CR-79); `src-app/tests/mcp_bridge_is_gone.rs` drops `crates/paneflow-serve/src/integrations.rs` from its allowlist (HS008 removed its only bridge line) and lowers the `build_support.rs` budget from 6 to 3; `display_terminal.rs` asserts that an empty terminal extracts no scrollback, the case TD-050's removed test held. The two sidebar pins `pin_rounded_panes_rise_into_the_title_row_beside_the_window_controls_card` and `pin_dock_tabs_wear_their_surface_badge` now set reduce motion themselves: at `c32177ab` the first fails when run alone (3 of 3 in WSL) and passed in the pin runner only because `create_close`'s reduce-motion pin leaves `reduce_motion: true` in the shared pin home's config, so they never measured a pane in motion (`pane_motion.rs` animates on `Instant::now()`); US-015's new `settings_writes` pins rewrite and remove that config and exposed it. After the fix both pass alone and in the runner on Windows and in WSL (3 of 3). **Runs after the epic** (same command as the baseline): Windows 6,775 tests, 1,452.2 s summed (baseline 1,578.4 s), longest 98.3 s, 23 over 10 s; it failed the MCP guard and the pin runner, both fixed above and rerun green, and the `view_cache` guard that predates the epic. WSL (clean clone of `c32177ab` plus the epic's diff) 7,069 tests, 1,668.9 s summed (baseline 1,793.6 s); clippy `--workspace --all-targets -D warnings` clean; failures: the 7 that predate the epic and the pin runner, fixed above. `cargo nextest list --workspace` in WSL counts 7,069 tests, 296 fewer than the 7,365 at `042d16d6`. Windows clippy `--workspace --all-targets -D warnings`, `cargo fmt --check`, `check-source-hygiene.sh`, `check-test-wallclock.sh`, `check-workflows.sh` and zizmor pass. Not proven: the red run of the `settings_writes` pin on an unwritable config (a second mutation in the same build masked it); macOS-only edits (`update/macos/dmg.rs`, `fonts.rs`, `paneflow-peer/src/macos.rs`) are reviewed by reading only. |
| 1.7 | 2026-12-15 | Arthur Jean | EP-002 review on Windows (uncommitted tree on `c32177ab`), in a fresh session. US-008, US-012, US-013, US-015, US-016 and US-018 are `DONE`. US-007, US-009, US-010, US-011, US-014 and US-017 stay `IN_REVIEW` on one criterion each, the commit that lists every removed test: nothing is committed, and the drafts in the local `tasks/test-audit/ep002/` hold the lists. No blocking finding, no production change by the review. Checked: every covering test the zone notes cite exists in the tree, and none of the 325 removed names survives except homonyms in other modules and the `dmg.rs` `copy_and_swap_*` tests, which now run on macOS only against the shipped `cp` (so they count as removed on Linux and Windows); the authorization removals (HS032, HS035, HS036) are covered by `decision_table.rs` (pane, external and unverified rows of the six methods) and by `control_lane.rs`, which drives the same table through `ControlLane::call`; the rule-named tests of the Constraints and the tests AGENTS.md names still exist; the production edits change no shipped behavior except IC069 (OpenCode timestamps now carry milliseconds, which the sidebar's string sort and `format_relative_time` accept) and the `core_snapshot_fetches` key added to `worker.status` (not in `WORKER_COUNTERS`, so no perf gate reads it). Red run reproduced by the reviewer: with `Allocator::allocate` no longer marking an overdraft, `leases::a_leased_source_walks_its_blocks_in_order_and_reports_an_overdraft` fails; restored, the 84 `paneflow-layout` tests pass. One independent read-only reviewer found no regression. Not applied, minor: `installed_binary_reads_never_scan_on_the_caller_thread_once_warm` catches a scan through `refresh_installed_binaries` (it moves `checked_at`) but not an ad hoc `which` on the caller thread; the HS006 counter assertion cannot tell a removed increment from a push. Still not proven: the red run of the unwritable `settings_writes` pin (Changelog 1.6). Gates after the last change: `cargo fmt --check`, `check-source-hygiene.sh`, `check-test-wallclock.sh` and Windows clippy `--workspace --all-targets -D warnings` pass; the full Windows run (`cargo nextest run --workspace --locked --profile ci -j 4`, below normal priority) runs 6,775 tests, 6,774 pass, the one failure is the `view_cache` guard that fails at `c32177ab` too. Linux rests on the WSL run of 1.6 (no code changed since but the pin fix, rerun there); `cargo nextest list --workspace` in WSL counts 7,069 tests against 7,365 at `042d16d6` (296 fewer). |
| 1.8 | 2026-12-15 | Arthur Jean | EP-002 committed on `c32177ab`, one commit per story: US-007 `355a4f7a`, US-008 `cade37aa`, US-009 `9cf9918a`, US-010 `26a6901c`, US-011 `488b5e2d`, US-012 `7f17a9b7`, US-013 `37c286df`, US-014 `c83e569d`, US-015 `2794c34f`, US-016 `42384502`, US-017 `d9759012`, US-018 `a5b8f6ea`. Each message lists every test the commit removes, by path and name, with its covering test for the duplicate stories and its rewrite for the rewritten ones; a script checked each list against the tests that commit's own diff removes, and every cited test name against the tree. Every one of the 12 commits passes `cargo clippy --workspace --all-targets --locked -- -D warnings` on Windows, so each builds on its own. The tree of the last commit is byte-identical to the tree reviewed in 1.7, so the 1.7 gates and the full Windows nextest run certify it. US-007, US-009, US-010, US-011, US-014 and US-017 tick their commit criterion and move to `DONE`; EP-002 is `DONE`. |
| 1.9 | 2026-12-15 | Arthur Jean | EP-003 implemented in the working tree, uncommitted, at `IN_REVIEW` except US-026 and US-028 (`BLOCKED`, each below its row threshold). **Definition of Done, measured on the touched tests only** (departure: Arthur's call during the run, a 7,000-test run to time about 200 tests defeats the PRD's purpose; EP-004 to EP-007 should word their DoD the same way). The touched set is every test named by the REDUCE, MERGE, SOURCE-SCAN, WALLCLOCK-GAP, WAIT-FIXED, SLOW-OTHER, SILENT-SKIP and GLOBAL-STATE rows plus AU-100, and every test function the epic adds, compared with the 1.5 baseline JUnit by name: Windows (full run, below normal priority, `-j 4`) 214 tests 626.3 s before, 188 tests 246.0 s after, ratio 0.393 (HS056, restored to 32 MiB after that run, adds about 6.5 s, 0.403); WSL (`cargo nextest run --profile ci -E` on the touched names) 234 tests 666.9 s before, 206 after, 137.2 s, ratio 0.206. The two `resume_handoff` tests that time out at 310 s in the baseline are out of both sums. Longest pin shard in WSL 7.6 s (`lua`). Failures in these runs: Windows, `data_streams::a_stalled_client_costs_the_program_nothing_and_is_closed_with_1013` flaky at 12 MiB (ConPTY re-renders the flood and one run received 12,582,292 of 12,582,912 bytes), so HS056 is kept at 32 MiB and passes again in 13.8 s; WSL, `ipc_endpoint_fallback::a_root_owned_xdg_runtime_dir_keeps_ipc_reachable_from_an_external_terminal`, which fails at `c32177ab` too, and `viewport_scan::an_agent_that_exits_is_released_as_soon_as_the_shell_prompt_returns`, which timed out with a fake agent that blocks on `read` (never observed); the original ticking agent is back and the test passes in 3.2 s (15.4 s before). **Rows**, applied / kept / stale. US-019 REDUCE: `AGENT_COMMITS` 500 to 50 (no count goes red with `GIT_OPTIONAL_LOCKS=0` removed, at 50 or at 500; the new deterministic test is the guard); `PROBE_ROUNDS` kept at 40 (the racy-index variants escape at 10 and fail at 40); the truncating-write diff-stats test folds into `race_truncating_writes`; IC101 and CR-85 merge the three hostile-repo tests into `a_probe_never_runs_repository_code_or_rewrites_the_index_of_stat_dirty_files`. US-020: IC081 30 steps (racy entries never hashed passes at 20 and fails at step 26; stat-dirty never hashed fails at step 5), IC082 kept at 40 (escapes at 15), IC083 `is_clean_with_cap(cap=1)` on 2 files, IC084 64 files (the raw-diff mutation passes at 1,300 and at 64, so the size adds no power), IC085 step 2 (never red), IC086 8 rounds and IC087 1,000 lines (both red with the fix reverted), HS047 kept at 1,000 (in WSL it passes with `unlink_then_drain` removed at 250 and at 1,000: the race is macOS-only, #127). US-021 18/1/0 (HS056 kept, above). US-022 17/4/0 (AU-066, AU-070, TD-055, TD-056 kept). US-023 MERGE 15/5/0: HS059 and AU-075 kept (nextest runs one process per test, so a shared template is never reused), CR-84 kept (unix, not attempted), TD-062, TD-066 and TD-067 kept (different fixtures); HS058 merges the four `worker_*_status.rs` files into `worker_agent_status.rs` (local `tasks/vibe-ep002-handoff/wsl-gate.sh` still names the old files); AU-074 merges two of the three conformance groups, `system_describe_answers_over_the_real_endpoint` stays apart. US-024 SOURCE-SCAN 17/3/0 of the 20 in scope (IC103 and TD-068 are named by RULES.md): AU-078 kept (the three `layout_bridge/guard.rs` rules need a function-body parser the script lacks; 12.5 s on Windows, the largest remaining cost), HS063 kept (reads `Cargo.toml`), HS064 stays a test (a compile-time check). The script now lists tracked and untracked non-ignored files, reads CRLF as LF, and its run grows from 6.9 s to 8.1 s on Windows. Open: `.github/workflows/perf-ab.yml` triggers on neither `crates/paneflow-server/**` nor the worker crate, so a server-only change never runs the A/B (HS062 keeps today's list). US-025 WALLCLOCK-GAP 8/0/2 (AU-096 and IC124 already converted); the checker learns `as_secs`/`as_millis`/`as_micros`/`as_nanos` with `_f32`/`_f64`, `duration_since` and `saturating_duration_since`, a percentile read by indexing a sorted vector, and a best-of-N `min`/`max` variable; 10 fixture cases fail all six detections against the previous checker; five allowlist entries leave across the epic (HS106, AU-102, CR-96, AU-093, TD-075), none is added. US-026 WAIT-FIXED 9/3/0 (HS090, HS093, HS102: no counter exists, none added). US-027 WAIT-FIXED 20/0/0; test-only `HoldForTest` mailbox message and `search_generation_for_test` in `ghostty_session`. US-028 SLOW-OTHER 19/11/0: HS127 to HS130 (no fix), HS117 (the reporter must outlive the origin check, which the test cannot observe), HS119 (the time is ConPTY teardown after the outcome), HS121 and IC138 (tried, no gain), IC135 (needs a new `windows-sys` feature), IC139 (the rustc spawn is the only compile check), IC140 (needs a production fsync seam); IC133 counted in US-023. US-029 SLOW-OTHER 14/5/0: TD-087, CR-106, CR-107, CR-112, CR-116 kept (CR-116 tried, slower). US-030 SILENT-SKIP 13/0/0; IC128 and IC129 run with `cargo test -p paneflow-lsp --test client -- --ignored <name>`; `.config/nextest.toml` shows the skip lines of these tests with `success-output = "immediate"`. US-031 GLOBAL-STATE 6/0/0: `flow` and `up` take their config (`run_with_config`, `up_with_config`), `worker_structural` writes `ipc.orchestration` instead of setting a variable, and `bench_harness` gains a per-thread allocation counter for AU-099. US-032: 16 shards plus `every_layout_pin_module_runs_in_a_shard_of_its_own`. **Gates after the last change**: `cargo fmt --check`, `check-source-hygiene.sh`, `check-test-wallclock.sh`, `test-ci-scripts.sh` (329 cases) pass; clippy `--workspace --all-targets -D warnings` passes on Windows and in WSL. Not run: `benchmarks/gates.sh`, the macOS-only edits (HS116, HS124's macOS test), the red runs of IC118, IC119, TD-077, TD-079 and three TD-076 tests. |
| 1.10 | 2026-12-16 | Arthur Jean | EP-003 unblocked (Arthur's call after 1.9: add the counters rather than keep the sleeps, and size US-028's threshold on the rows that have a fix). **US-026 12/0/0.** Two counters join the production work-counter vocabulary of `work_counters.rs`: `viewport_scans` in `HOST_COUNTERS` (`host.status`, one per pass of the viewport scan loop) and `usage_probes` in `WORKER_COUNTERS` (`worker.status`, one per usage probe the worker starts). HS090 (`a_foreground_agent_process_is_observed_without_any_hook_and_a_stale_hook_is_not`) and HS093 (`a_pane_whose_facts_do_not_change_is_not_published_again`) wait until `viewport_scans` has moved by three, the passes their sleep covered, then assert absence; HS102 (`opening_the_bubble_probes_each_requested_account_through_its_real_binary_once_per_floor`) reads `usage_probes` before and after the refresh inside the floor, so it asserts that no probe started instead of sleeping 1.5 s for a file that never appears (its allowlisted `elapsed() < 5 s` stays, the allowlist is unchanged at 80). Departure from US-026's third criterion: the counters are product observability that the perf baseline and gates sample with every other counter, not a test-only hook. Reds, each with the mutation reverted after: HS090 fails when the scan fabricates an observation for a pane with a stale hook; HS102 fails when `claim_probes` ignores the floor; HS093 fails when `scan_once` commits every pass and `commit_reporting_change` dates an unchanged metadata write (removing the `write_due`/`facts_moved` guard alone is not observable, since the commit compares the manifest before dating it). **US-028 20/6/4.** IC135 applied: the test opens each job process with `OpenProcess` and waits on its handle (`WaitForSingleObject`) instead of polling `tasklist`, through a `windows-sys` dev-dependency of `paneflow-process` (`Win32_System_Threading`, already in the lockfile); 0.985 s with `tasklist`, 0.70 s and 0.96 s with handles on Windows (the second on a loaded machine), and red (still running two minutes after the drop) when `Job::terminate` disarms kill-on-close and skips `TerminateJobObject`. HS127 to HS130 are not applicable: the audit gives them no fix. Kept with their reason in 1.9: HS117, HS119, HS121, IC138, IC139; IC140 moves to US-037, since its fix is a production fsync seam in `paneflow-home`. The criterion is reworded to at least 20 of the 26 rows that have a fix (25 of 30 assumed every row had one). **Proof after the last change.** Windows, `--profile ci`: the three rewritten tests, IC135, `host_status_reports_named_work_counters_with_the_process_identity`, `one_sweep_counts_one_sweep_and_one_snapshot_broadcast_in_worker_status` and the seven `work_counters::tests`, 13 passed (HS090 2.20 s, HS093 2.64 s, HS102 0.85 s). WSL, `--profile ci` on the same set without IC135 (Windows-only): 12 passed (HS090 2.03 s, HS093 2.03 s, HS102 0.30 s), and clippy `--all-targets -D warnings` on the four changed packages passes. `cargo fmt --check`, `check-source-hygiene.sh` and `check-test-wallclock.sh` pass; clippy `--all-targets -D warnings` on `paneflow-host`, `paneflow-serve`, `paneflow-server` and `paneflow-process` passes on Windows. |
| 1.11 | 2026-12-16 | Arthur Jean | EP-003 review on Windows and WSL (uncommitted tree on `73aaa1db`), in a fresh session. US-021, US-022, US-024 to US-032 are `DONE`; US-019, US-020 and US-023 stay `IN_REVIEW` on their commit criterion only (nothing is committed), and US-019's first criterion also carries the CR-81 departure (500 to 50 although no count goes red), Arthur's to accept. **Fixed (blocking):** AU-091 (`git_watch::an_idle_git_event_wait_is_never_woken_until_an_event_arrives`) slept 50 ms, shorter than the 200 ms `GIT_EVENT_TICK`, so an idle wait that also wakes on a tick passed unseen; it now sleeps `GIT_EVENT_TICK * 2`. Red with `next_git_refresh` racing `events.recv()` against a `GIT_EVENT_TICK` timer (it passed at 50 ms, fails at two ticks), green on the shipped code (0.41 s in WSL). **Reds by the reviewer**, each mutation reverted after: CR-97 fails at its 300 ms check when `wait_idle` ignores turn ends; with the owner check removed from `TerminalElement::track_drag_beyond_the_pane`, the two TD-076 tests on a pane clicked earlier fail at `selects_once_settled`; the other three TD-076 tests pass under that mutation and under two more (no gesture guard in `drag_selection`, `ClearSelection` keeping the terminal's selection), and pass the same way with the old 2 s poll put back, so the barrier loses no detection. **Production edits** are the two work counters of 1.10 (`viewport_scans` bumped by `scan_loop`, read by `host.status`; `usage_probes` bumped by `spawn_probe`, read by `worker.status`), test seams that keep the shipped value (`is_clean_with_cap`, `build_diff_dock_within`, `record_offset_within`, `parse_inner` with a node cap, `svg_source_within`, `DiffStatCaps`), `flow_cmd::run_with_config` and `up_cmd::up_with_config` (the config loads before the spec file is read; no shipped behavior changes), and `cfg(test)`-only hooks (`HoldForTest`, the wakeup counter of `queue_wakeup`, the per-thread allocation counter of the test allocator). **Gates after the last change**: `cargo fmt --check`, `check-source-hygiene.sh` (its only errors name `tasks/rex-client-server/`, untracked files of another session), `check-test-wallclock.sh` (80 entries) pass on Windows; Linux clippy of `paneflow-app --all-targets -D warnings` passes after the fix. Before it, on the same tree: Windows clippy `--workspace --all-targets -D warnings`, `test-ci-scripts.sh` (329 cases) and `check-workflows.sh` pass; WSL clippy `--workspace --all-targets -D warnings` passes. **WSL runs** (clean clone of `73aaa1db` plus the epic's diff, zsh and fish extracted with `dpkg -x` on `PATH`): every test of the 18 changed crates plus the changed `paneflow-app` test functions, 2,529 tests, 2,520 pass; failures: the two bash `resume_handoff` timeouts and `ipc_endpoint_fallback`, which predate the epic (1.5); the two zsh tests, which fail the same way on `73aaa1db` (the extracted zsh lacks its modules, so `zle` never loads); `program_resume` x3 and `an_elevated_host_gives_a_pane_no_token_unless_accept_elevated_is_set`, which fail only under the full run's load and pass 3 of 3 alone on this tree, and alone on `73aaa1db`. Layout pin shards: 18 of 18 pass, longest 7.5 s (`lua`). `benchmarks/gates.sh` (Xvfb and xdotool extracted, Xvfb in a user namespace) exits 0 with 161 of 161 budgets; its ungated `worker` suite fails on `HostExecutableMissing` because the script builds the host after it, outside this epic. **Not run:** the Windows targeted replay after the review, stopped during its build by Claude Code because the system ran low on memory; Windows proof rests on the runs of 1.9 and 1.10 and the gates above. Not reproduced by the reviewer: the CR-81 and IC084/IC085 counts that never go red (1.9). |
| 1.12 | 2026-12-16 | Arthur Jean | Arthur accepts the CR-81 departure (50 agent commits): the probes also pass `diff.autoRefreshIndex=false`, so removing `GIT_OPTIONAL_LOCKS=0` alone never makes them take `index.lock`, and two deterministic tests guard the regression (`every_probe_command_disables_optional_locks_and_a_user_action_keeps_them`, and `a_probe_never_runs_repository_code_or_rewrites_the_index_of_stat_dirty_files`, which asserts `.git/index` is not rewritten). EP-003 lands as one commit per story, `d038dfb5` (US-019) to `96ebb38b` (US-032), built from the reviewed tree, whose final state it matches file for file; each of the 14 commits passes `cargo fmt --check` and clippy `--workspace --all-targets --locked -D warnings` on Windows. US-019, US-020 and US-023 tick their commit criterion, and EP-003 is DONE. |
| 1.13 | 2026-12-16 | Arthur Jean | Frozen. EP-004 to EP-007 (US-033 to US-055) are superseded by `tasks/test-suite-speedup/brief.md` and its `tasks.md`, which plan the work in waves of reviewable tasks; wave 1 covers EP-004. Measurements from here on go into each task's notes (RULES.md R6.4, amended the same day). The status file is removed. |

## Problem Statement

**Reference convention.** Paths and lines name Paneflow at `042d16d6`. On 2026-12-15 an uncommitted change in the main checkout (about 700 files: the `docs/` tree, subdirectory READMEs and comments in YAML and TOML, under R6.1 and R6.4) shifts lines in several workflows, `AGENTS.md`, `CONTRIBUTING.md` and the two hygiene scripts; for those files this PRD names steps and sections rather than lines. The audit evidence is local and untracked (AGENTS.md: everything under `tasks/` but the PRDs and their status files is local), on the Windows main checkout: `tasks/test-audit/worklist-{host-serve,infra-crates,terminal-diff,app-ui,cli-rest}.md` list every finding with its HEAD `file:line`, its CI cost and its proposed change, under item IDs `HSnnn`, `ICnnn`, `TD-nnn`, `AU-nnn` and `CR-nn`; `tasks/test-audit/durations.tsv` holds the per-test durations of CI run 49131109087 (columns leg, seconds, binary, test); `tasks/test-audit/verification.md` holds the lead's check of each zone report. An implementer on another machine copies `tasks/test-audit/` first (Assumption A11). The audit doc for Arthur is <https://claude.ai/artifact/EEkmmB6M9vHmu4MB7gMfb1>.

Arthur's agents run the test suite after most changes, and he waits on it. The suite holds about 7,200 tests on Linux and 6,900 on Windows, and its cost sits in a few places that prove little:

1. **A handful of tests sets the floor.** On CI run 49131109087 the per-test durations sum to 1,003 s on Linux and 1,832 s on Windows. 11 Linux tests over 10 s cost 253 s, more than the 5,931 tests under 50 ms (75 s). On Windows, 23 tests over 10 s cost 790 s. The longest runs 144 s on Windows (`git_command_tests::agent_commits_never_hit_index_lock_while_probes_run`, 500 iterations), 61 s on every leg (`server.rs:3944`, which sleeps through two 30 s `CONTROL_IDLE_SLICE`s) and 36 s (`upstream_fixes.rs:721`, 1,000 identical decodes that commit `e61c32e5` says pass on the buggy engine anyway).
2. **About half the waste is production constants waited out in real time.** Tests cannot shorten `CONTROL_IDLE_SLICE` (30 s), `FOLLOW_KEEPALIVE` (2 s), `LAUNCH_RESPONSE_BUDGET` (9 s), `STOP_ACTION_BUDGET` (5 s), the CLI's `TICK` (500 ms) and `SETTLE_FLOOR` (1,800 ms), `SUBMIT_START_TIMEOUT` (5 s), `DEFAULT_ASK_WAIT` (20 s) or the LSP `EXIT_GRACE` (5 s), because they are module constants. The WAIT-CONST rows of the five worklists sum to about 276 s on Linux and 255 s on Windows, before the paneflow-server tests that postdate the CI run (`data_streams.rs:1016` sleeps 62 s, `one_server.rs:797` waits about 29 s).
3. **Hundreds of tests prove nothing the rest of the suite does not.** The worklists hold 106 VACUOUS rows (a filter that cannot match, `config_writer.rs:880`; a tautology, `self_update_flow.rs:752`; a budget that only runs in release, `usage/page.rs:1281`), 162 DUPLICATE rows, 13 DEAD-CODE rows and 35 TEST-ONLY-COPY rows; a row can hold several tests. About 2,000 lines of production code have no caller outside tests, the largest being the in-process PTY runtime (`GhosttySession::start`, `ghostty_session/mod.rs:335`; `run_runtime`, `pty_runtime.rs:340`), which no shipped pane runs since `9b76760e`.
4. **The documented command is three times slower than the CI runner.** `AGENTS.md`, `CONTRIBUTING.md`, `.github/PULL_REQUEST_TEMPLATE.md` and the release runbook (`docs/release/runbook.md` at `042d16d6`, which the uncommitted change moves under `.claude/skills/release/references/`) present `cargo test --workspace` as the suite command, `AGENTS.md` as equivalent to nextest. `cargo test` runs the test binaries one after another (148 hold tests on Linux, 131 on Windows); on a 16-thread machine the audit's model gives about 490 s against about 145 s for nextest on Windows. Several tests also break under `cargo test`'s threads, because they read process-global state (`control_link.rs:443`, `flow_cmd.rs:61-62`, `worker_structural.rs:328`).
5. **The audit found four suspected defects outside the tests.** `paneflow flow` aborts the whole run instead of failing a step when a split or a send is refused (CR-01, traced through the code, not yet shown by a failing test). Mistral Vibe drops the count of rejected sessions that Grok reports (IC131). `macos_qualification_package.yml` builds `-p paneflow-host --test persistent_baseline`, a target that moved to paneflow-server. The perf harness starts its worker with `paneflow serve run` (`persistent_baseline/processes.rs:19-35`), which `serve_cmd.rs:55-77` refuses when the server already serves the home, so worker budgets may pass against a dead process.
6. **Every change runs every test.** An agent that edits one file reruns about 7,000 tests, most of which never execute the changed lines.

**Why now:** the Rex client/server PRD (`tasks/prd-rex-client-server.md`) adds integration tests to paneflow-server with each epic, and two of them already wait 62 s and 29 s on every leg. Arthur's agents run the suite in their inner loop daily, so every second saved is saved many times a day.

## Overview

The PRD keeps nextest as the runner, makes it the only documented full-suite command, and then removes cost in the order of risk: what is provably useless, what is slow for a mechanical reason, what needs a production seam, the structure of the build, and last a native selector that runs only the tests a change can affect. CI keeps running the full suite on every push.

Key decisions and their evidence:

- **nextest stays the runner.** A 2026 web survey found no replacement, only complements (rstest, cargo-mutants, cargo-llvm-cov) that run on top of it ([comparison, 2026-08-25](https://www.pistack.xyz/posts/2026-08-25-rust-testing-cargo-test-nextest-rstest-comparison/)). Its one-process-per-test model is also what the selector needs, since each test process carries `NEXTEST_TEST_NAME` (nextest 0.9.116 and later; CI pins 0.9.146 in `run_tests.yml`).
- **Every removal names what keeps the behavior proven.** R7.3 forbids deleting a test to pass. A test leaves only as VACUOUS (it asserts nothing real), as DUPLICATE (another named test proves the same behavior), or with the production code it alone kept alive.
- **A race test keeps the power to catch its race.** A smaller count on a test that reproduces a race (#124, the git index lock) lands only after the test fails at the new count with the fix reverted, in the spirit of R7.1.
- **Timings become settings with production defaults, never runtime switches in a release build.** In-process tests pass short values through a settings struct (the serve crate already has one, `Launching`, `paneflow-serve/src/worker.rs:231`). Out-of-process tests use a `#[cfg(debug_assertions)]` override, the pattern `PANEFLOW_TEST_SPAWN_DELAY_MS` already follows (`paneflow-host/src/runtime.rs:1206-1213`).
- **The in-process PTY runtime leaves after its gates move to the host.** Its three stress gates measure the app process, which no user runs; the shipped path is a `paneflow-host` session. The persistent baseline's W05 workload already measures runtime release, memory, threads and handles on real host sessions (`persistent_baseline/workloads.rs:763-960`), so the leak, creation and close-order gates join it as new workloads with the same thresholds.
- **Selection is built in the repository.** Arthur decided on 2026-12-15 to build coverage-based selection natively instead of adopting a third-party tool such as cargo-affected or cargo-tia. LLVM source coverage (`-C instrument-coverage`, `llvm-profdata`, `llvm-cov` from the `llvm-tools` rustup component) gives each test the lines it executes ([rustc book](https://doc.rust-lang.org/stable/rustc/instrument-coverage.html)).

## Goals

| Goal | Baseline | Target | Measured by |
|------|------|--------|-------------|
| Less summed test time | the local baseline: a full local run (`cargo nextest run --workspace --locked --profile ci` on the Windows host and in WSL Linux, one after the other, its `target/nextest/ci/junit.xml` parsed like `durations.tsv`) at the commit before EP-002's first change, recorded in the Changelog by EP-002's first story (CI run 49131109087 gave 1,003 s Linux, 1,832 s Windows) | half the local baseline or less on each platform once EP-001 to EP-005 are done | the same local run after EP-005, recorded in the Changelog |
| A lower floor for one local run | the longest test of the local baseline on each platform (61 s Linux, 144 s Windows on CI run 49131109087) | no test above 20 s on either platform | same local run |
| A faster inner loop | every change runs every test | median selected share under 10 % over the ten replays of US-054 | US-054 |
| No lost detection | n/a | each of the ten seeded breaks of US-054 is caught by the selected tests | US-054 |

The first two targets come from the audit's estimated savings (about 590 s of 1,003 s on Linux, 988 s of 1,832 s on Windows on CI), with margin for the tests added since `da496152` (Assumption A1). They are measured locally, never on CI (Changelog 1.3).

## Research Findings

- No Rust test runner more capable than nextest exists as of December 2026; the tools aimed at agents are selectors that run beside a runner ([cargo-affected](https://github.com/max-sixty/cargo-affected), per-test LLVM coverage; [cargo-tia](https://github.com/agentools-labs/cargo-tia), per package). A per-package selector would not help here: `paneflow-app` is one crate of about 4,200 tests (4,189 on Linux in `durations.tsv`).
- nextest sets `NEXTEST_TEST_NAME` and `NEXTEST_BINARY_ID` in every test process, and wrapper scripts (`[scripts.wrapper.<name>]`, applied by profile rules) can set a test's environment before it runs; a setup script does not receive the test name (nexte.st, configuration/env-vars and wrapper-scripts, through Context7 `/websites/nexte_st`).
- `LLVM_PROFILE_FILE` accepts `%p` (process id) and `%m` (binary signature); profiles merge with `llvm-profdata merge -sparse`, and `llvm-cov export` reads them with every instrumented binary passed as `-object` ([rustc book, instrument-coverage](https://doc.rust-lang.org/stable/rustc/instrument-coverage.html)). Doctest coverage needs a nightly flag; no workflow runs doctests today, so nothing is lost.
- Not confirmed by documentation, so validated by US-051: the size limit of a nextest filterset of hundreds of `test(=name)` terms, the `llvm-cov export` JSON layout, and the cost of an instrumented run.

## Assumptions & Constraints

**Assumptions**

| # | Assumption | Risk if wrong | Validated by |
|---|------------|---------------|--------------|
| A1 | The worklists' savings hold within 25 % once applied | Goal rows 1 and 2 missed | The Definition of Done of EP-003 to EP-005 records measured local sums; EP-005 checks the goal |
| A2 | The cut counts the race rows propose (500 to 50 and 40 to 10 in US-019; 40 to 15, 40 to 8, 1,000 to 250 and the others of US-020's rows) still reproduce their races with the fix reverted | A cut hides the race | US-019 and US-020 red runs; a row that does not go red keeps its count |
| A3 | Per-test coverage through a nextest wrapper works on Linux and Windows MSVC, and an instrumented full run fits a 90 min CI job | EP-007 needs another collection method | US-051 |
| A4 | A selection that unions coverage hits with a crate-level fallback for unmapped lines misses no test a seeded break makes fail | False confidence in a green selection | US-054 |
| A5 | Merging a crate's integration tests into one binary cuts Windows link time and PDB volume without slowing nextest's listing | EP-006 merges not worth doing | US-044 measures, US-045 compares |
| A6 | A median selected share under 10 % is reachable | Selection brings little | US-054 |
| A7 | A profile setting is worth adopting only above the thresholds US-049 (10 % build time) and US-050 (20 % test time, 5 % build growth) state | A useful setting rejected, or a marginal one adopted | US-049 and US-050 record the numbers; Arthur can overturn |
| A8 | CR-01 is a real defect: the refusal text reaching `request_refusal` lacks the `paneflow error N:` prefix | US-002 changes working code | US-002's first criterion: a test fails before the fix, or the story closes with no production change |
| A9 | The Vibe reader should count rejected sessions in its omitted count, as Grok does, although the sidebar labels that count "older sessions hidden" | The label over-reports | US-003; Arthur can overturn (Open Questions) |
| A10 | The harness worker of US-005 may be dead during measurement | Worker budgets pass vacuously | US-005 makes a dead worker fail either way and records what one gates run shows |
| A11 | Implementers work on the Windows main checkout, which holds `tasks/test-audit/`, or copy it first | Stories of EP-002 and EP-003 lose their row lists | Each story names its rows by ID range or by category (Constraints); a row is re-derived from its `file:line` and category |

**Constraints**

- RULES.md wins over this PRD and AGENTS.md. R7.1 (a fix lands red-then-green, read where the user sees it), R7.2 and R2.3 (no new duration assertion in a unit test; the wall-clock allowlist only shrinks), R7.3 (no test deleted to pass; a missing prerequisite is ignored with its reason or prints why), R6.1 (no comments), R6.3 (nothing after a test module), R6.4 (no new documentation file: measurements go into this Changelog), R3.2 and R3.3 (every shipping target; Windows proven on real hardware).
- Tests RULES.md names as a rule's enforcement keep their name and stay tests: `only_reviewed_files_resolve_a_platform_state_directory` (R1.5, row IC103), `no_lockfile_resolves_an_in_process_git_implementation` (R1.4), `the_conductor_skill_states_the_fence_rule_and_the_cli_surface_and_names_no_mcp_tool` (R4.1), `alacritty_is_absent_from_the_app_crate` (R1.1).
- Heavy local runs on Arthur's machine: one targeted run at a time, below normal priority; the full suite runs in CI.
- **No proof on CI** (Arthur, 2026-12-15, Changelog 1.3): while the client/server rework of `tasks/prd-rex-client-server.md` is in progress, CI does not reflect the real state of the code, so no criterion and no measurement of this PRD rests on a CI run. A measurement is a full local run (`cargo nextest run --workspace --locked --profile ci` on the Windows host and in WSL Linux, one after the other, its `target/nextest/ci/junit.xml` parsed like `durations.tsv`), run below normal priority with no other heavy run; a Linux-only check runs in WSL.
- **Rows shared between worklists.** The infra worklist's scope includes some src-app tests, so a test can appear under an `IC` row and a `CR`, `TD` or `AU` row (74 location matches, for example IC014 and CR-17 on `config_writer.rs:880`). The story with the lower ID handles the test once, and the later story counts that row as applied. When the two rows disagree, the change that keeps a behavior asserted wins (a rewrite over a deletion). Stories that share rows list the earlier one as a dependency.
- **A story that names a category covers every row of that category** in the worklists it names, minus the rows another story claims by ID.
- **Allowlist counts.** A story that removes or converts a budget listed in `scripts/wallclock-allowlist.txt` lowers that entry's count in the same commit.
- Every story of EP-002 and EP-003 records in this Changelog, per worklist category it covers, the count of rows applied, kept (each kept row with its ID and reason) and stale. A row is kept only when applying it would lose a behavior no other test proves, or when its measurement or red run says so.

## Technical Decisions

| # | Decision | Options considered | Evidence |
|---|----------|--------------------|----------|
| D1 | Timing seams: a `HostTimings` struct passed to `SessionHost::open` (`host.rs:370`, the only constructor), fields added to `Launching` for paneflow-serve, a `PollProfile` for the CLI engines, a parameter or field per leaf crate | Env vars read in every build; `cfg(test)` constants | `cfg(test)` constants do not reach integration tests (separate crates); an env var read in release would let a user's environment change production timing. A struct whose `Default` holds today's values keeps production unchanged |
| D2 | Out-of-process overrides read `PANEFLOW_TEST_<NAME>_MS` only inside a function compiled under `#[cfg(debug_assertions)]`, whose release twin returns the defaults | A test-only RPC | The precedent exists (`runtime.rs:1206`); test builds are debug |
| D3 | Source-reading guards move into `scripts/check-source-hygiene.sh` with a fixture case each in `scripts/test-ci-scripts.sh`, except the tests RULES.md names | Keep them as tests and cache the walk | Five src-app guards cost 22 s Linux and 25 s Windows walking 533 files; the hygiene script already walks `git ls-files` once |
| D4 | One integration binary per crate: `autotests = false`, one `[[test]]` whose root declares each former file as a module | Keep per-file binaries | Each binary is a separate link and, on Windows, a PDB of about 250 MB (audit); measured first in US-044 |
| D5 | The selector is a workspace binary crate, `crates/paneflow-test-select` (`publish = false`, never packaged), run as `cargo run -p paneflow-test-select -- <command>` | Bash or PowerShell script; third-party tool | One implementation for Windows and Unix; Arthur ruled out third-party selectors on 2026-12-15 |
| D6 | The coverage map is produced by a scheduled CI workflow on `main` for `linux-x86_64` and `windows-x86_64` and uploaded as an artifact; the selector diffs the worktree against the map's commit, so every line changed since the map counts | Map per PR; map committed to git | A per-PR map doubles CI time; a committed map churns history daily |
| D7 | The terminal bench drops `idle_wakeups_shell_per_s` and `idle_wakeups_display_per_s` with the in-process runtime | Port them onto an attached session | They measure a runtime no pane runs; idle cost on the shipped path is gated by the `perf_gates` idle scenarios (`host_worker_idle`, `desktop_idle_*`) |
| D8 | The serve `Controller`, `EventStream`, `FollowSession`, `EventFrame` and `FollowFrame` leave with their conformance suite; `ControllerError`, `row_fingerprint`, `ROW_FIELDS`, `ROW_ACTIVITY_FIELDS`, `CLIENT_NAME` and `EventOpen`, which only those items use at `042d16d6`, leave too; `Bootstrap` and `EventRequest` stay because the CLI imports them (`cli/sessions_cmd.rs:4`, `cli/events_cmd.rs:3`) | Port the conformance cases to the CLI's `server::Server` client | No production path builds a `Controller`, an `EventStream` or a `FollowSession` (`src-app/src/control_link.rs:624-625` forbid `Controller::connect(` and `EventStream::open(`); the CLI's own commands are covered by the `cli_*` integration tests |
| D9 | Uncovered optional tools (zsh, fish, zls, rust-analyzer, WSL, a real agent binary) make their test print a skip line or carry `#[ignore = "<reason and command>"]`; no CI leg gains an install | Install zsh and fish on one Linux leg | macOS runners run zsh by default; an install adds minutes to a leg for two tests |
| D10 | `upstream_fixes.rs:708` and `:721` run once instead of 1,000 times and keep their names; no attempt is made to reproduce the defect on the old engine revision | Delete them; rewrite against the old engine | Commit `e61c32e5` says they pass on the buggy engine, so repetition proves nothing more than one run; one run still pins the narrowing contract |

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, mandatory before every commit
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints on the host target
- `cargo nextest run --workspace --locked --profile ci` - the CI runner (CI runs the full suite; locally run the tests the story touches)
- `bash scripts/check-source-hygiene.sh` - R6.1, R6.3, R6.4
- `bash scripts/check-test-wallclock.sh` - R2.3 and R7.2
- `bash scripts/test-ci-scripts.sh` - when a CI script changes
- `bash scripts/check-workflows.sh` - when `.github/**` changes
- `uvx zizmor@1.32.0 --config .github/zizmor.yml --min-severity high .github` - when `.github/**` changes
- `cargo deny check advisories licenses sources` - when dependencies change

## Epics & User Stories

### EP-001: One documented runner and four suspected defects settled

The documented suite command is the CI runner, and each defect the audit suspected outside the tests is fixed with a test that failed before, or recorded as absent.

**Definition of Done:** `git grep "cargo test --workspace"` matches no file outside `tasks/` that presents it as the suite command; US-002 and US-003 each land a test that failed before their fix, or record why no fix was needed; the macOS qualification workflow and `benchmarks/ab.sh` name a package that declares their target; the perf harness fails on a dead worker.

#### US-001: nextest is the only documented full-suite command
**Description:** As an agent or contributor reading the repository guidance, I want one documented command for the whole suite so that I run the CI runner instead of a three times slower one.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `AGENTS.md`, `CONTRIBUTING.md`, `.github/PULL_REQUEST_TEMPLATE.md` and the release runbook, when they name a full-suite command, then it is `cargo nextest run --workspace --locked` (also `.claude/skills/release/SKILL.md` Step 1; see Changelog 1.1 on the runbook being ignored by git)
- [x] Given `AGENTS.md`'s gates block, when read, then no line says `cargo test --workspace` runs the same suite
- [x] Given `AGENTS.md`, when it introduces nextest, then one sentence states that nextest runs each test in its own process while `cargo test` runs binaries one after another and shares process globals between a binary's tests
- [x] Given a targeted command such as `cargo test -p paneflow-config`, when the story is done, then it is unchanged, because targeted runs stay valid
- [x] Given a contributor without cargo-nextest installed, when they read CONTRIBUTING.md, then it names the install command (`cargo install cargo-nextest --locked`) next to the suite command

#### US-002: a refused split or send fails its flow step instead of aborting the run
**Description:** As a user running `paneflow flow`, I want a refused `surface.split` or `surface.send_text` to fail its step with the refusal reason so that the flow report shows what went wrong.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the engine tests `flow_cmd.rs:1385` and `:1435` with a fake transport that returns the `server::Server` error text `"{message} ({code})"` (`cli/server.rs:133`), when run before the fix, then both fail; if they pass, the story records that A8 was wrong and changes no production code
- [x] Given a flow whose split the worker refuses with `the layout op split was refused: pane_limit`, when the flow runs, then the printed flow report marks the step failed with that message
- [x] Given a flow whose multi-line send the host refuses with a `bad_request` error, when the flow runs, then the printed report shows the bracketed-paste hint of `send_refusal_reason` instead of `instance unreachable`
- [x] Given a transport error that is not a refusal (connection lost), when the flow runs, then the run still aborts as unreachable (`a_lost_connection_on_a_split_or_a_send_still_aborts_the_run_as_unreachable`)

#### US-003: Mistral Vibe counts rejected sessions in the hidden-sessions count
**Description:** As a user browsing Mistral Vibe sessions in the sessions sidebar, I want rejected session folders counted like Grok counts them so that the sidebar does not under-report what it left out.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a Vibe sessions folder with one valid session and one folder whose meta is not JSON, when the sessions sidebar scans it, then the Vibe section renders the label `older_sessions_hidden_label` builds (`app/sessions_sidebar.rs:444-452`) with a count that includes the rejected folder, as `grok_sessions.rs:72` counts it; this test fails before the fix (proven through the reader the scan calls and the note the render shows, not a GPUI render; Changelog 1.1)
- [x] Given no rejected folder and no other omission, when the sidebar scans, then the Vibe section renders no hidden-sessions label
- [x] Given row CR-76 (`vibe_sessions.rs:123-124`), when the story is done, then `Listing.rejected` feeds the omitted count and its assertions stay
- [x] Given the walk stops at its entry budget, when the scan returns, then the stop is still logged and the sessions read before the stop are kept

#### US-004: the macOS qualification workflow builds the moved persistent baseline target
**Description:** As the release owner qualifying macOS, I want the workflow to build the target from the package that declares it so that the qualification job runs.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `.github/workflows/macos_qualification_package.yml`, when the story is done, then its test step runs `-p paneflow-server --test persistent_baseline`
- [x] Given the same workflow's build step, when the story is done, then it builds `paneflow-host` from `paneflow-server`, which declares that binary (`crates/paneflow-server/Cargo.toml:11-13`)
- [x] Given `cargo test -p paneflow-server --test persistent_baseline --no-run --locked`, when run on any host, then it resolves the target
- [x] Given `cargo test -p paneflow-host --test persistent_baseline --no-run --locked`, when run, then it still fails, proving the old command was broken (review: "no test target named `persistent_baseline` in `paneflow-host` package")
- [x] ~~Given a `workflow_dispatch` of the job on a macOS runner, when it runs, then the build steps pass~~ Dropped by Arthur on 2026-12-15 (Changelog 1.3): no criterion of this PRD is proven by CI. The dispatch of run 49558759367 was never picked up by a macOS arm64 runner (capacity)

#### US-005: the perf harness refuses to measure a worker that never answered
**Description:** As the owner of the performance gates, I want the harness to fail when its worker is not running so that a worker budget can never pass against a dead process.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `WorkerProcess::start_enabled` (`persistent_baseline/processes.rs:19-35`), when the spawned `serve run` exits before the measurement, then the scenario fails with the worker's exit status and log tail
- [x] Given `worker.status` does not answer within the harness deadline, when the scenario starts, then it fails naming the worker endpoint instead of measuring
- [x] Given a scenario whose host is the `paneflow-server` binary, when it needs worker counters, then it reads them through that server's `worker.status` (`paneflow-serve/src/protocol.rs:21`) and spawns no `serve run`
- [x] Given the harness after the fix, then every `worker.*` budget reads counters of a live worker, and this Changelog records whether the budgets passed vacuously before the fix (A10) (reworded on 2026-12-15, Changelog 1.3: the run of `benchmarks/gates.sh` after the fix is dropped with every CI proof of this PRD; the live worker is proven by `a_server_serving_the_worker_endpoint_is_measured_through_its_worker_status_without_a_serve_run`, which reads measured `sweeps` from the server's `worker.status`, and A10 is recorded in Changelog 1.1 from CI run 49538481432)

#### US-006: the A/B benchmark builds an older base from the package it had
**Description:** As the owner of the nightly A/B, I want a base that predates paneflow-server built from `paneflow-host` so that the nightly comparison against the last release is measured.

**Priority:** P2
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a base commit whose workspace has no `paneflow-server` package, when `benchmarks/ab.sh` builds it, then it builds the host from `paneflow-host` (reworded on 2026-12-15, Changelog 1.3: "and the base is measured" is dropped. perf-ab run 49558764290 built `v0.20.0` with `Compiling paneflow-host v0.20.0`; its measurement then stops on an incompatibility outside this epic, recorded in Changelog 1.3)
- [x] Given a base with `paneflow-server`, when built, then the command is unchanged
- [x] Given a base where neither package builds, when built, then the script exits 3 with the build log, as before (`ab::tests::an_unbuildable_base_is_reported_unavailable_with_its_own_exit_code` runs the real `ab.sh`, or `ab.ps1` on Windows, with a failing `cargo` and asserts exit 3 and "the build failed"; passed on Windows in review)
- [x] Given `benchmarks/ab.ps1`, when the story is done, then it applies the same rule

---

### EP-002: Tests and code that prove nothing are gone

The VACUOUS, DUPLICATE, DEAD-CODE and TEST-ONLY-COPY rows of the five worklists, except the PTY runtime of EP-005, are applied, each with the test that keeps its behavior proven.

**Definition of Done:** the local baseline of Goal row 1 is recorded in this Changelog before the epic's first change; `cargo nextest list --workspace` on Linux counts at least 200 fewer tests than at `042d16d6`; every production item of the DEAD-CODE rows is gone or recorded as kept; this Changelog holds, per story, the applied, kept and stale counts and the summed seconds of the removed tests in `durations.tsv`.

Shared rules, restated as criteria in each story: a test leaves only when its row names a covering test that exists and asserts the behavior, or when it is VACUOUS; a VACUOUS test whose name states a real contract no other test covers is rewritten to assert it; the commit lists every removed test by path and name (R8.5).

#### US-007: host, server and API crates: duplicate tests
**Description:** As a maintainer, I want the duplicate tests of paneflow-host, -server, -serve, -api, -layout and -wire gone so that the host suite only runs tests that prove something new.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the 28 DUPLICATE rows of `worklist-host-serve.md`, when the story is done, then at least 24 are applied and each kept row is recorded with its reason
- [x] Given a DUPLICATE row whose covering test, on reading, does not assert the duplicated behavior, when found, then the row is kept and recorded
- [x] Given `HS039`, a row marked uncertain for host-protocol-only methods, when handled, then the shape check stays for those methods
- [x] Given the commit, when read, then it lists every removed test by path and name (commit `355a4f7a`)

#### US-008: host, server and API crates: vacuous tests and dead code
**Description:** As a maintainer, I want the vacuous host tests gone or made to assert their contract, and the serve `Controller`, `Model::view`, `Model::complete_spawn` and `IdSource::grant` removed, so that no host test is empty and no production code exists only for its tests.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `crates/paneflow-serve/src/controller.rs`, when the story is done, then `Controller`, `EventStream`, `FollowSession`, `EventFrame`, `FollowFrame`, `ControllerError`, `row_fingerprint`, `ROW_FIELDS`, `ROW_ACTIVITY_FIELDS`, `CLIENT_NAME`, `EventOpen` and their tests are gone, `tests/controller_conformance.rs` is removed, and the re-export at `paneflow-serve/src/lib.rs:49` names `Bootstrap` only (D8)
- [x] Given `Bootstrap` and `EventRequest`, when the story is done, then they stay and `src-app/src/cli/sessions_cmd.rs` and `cli/events_cmd.rs` build unchanged
- [x] Given the forbidden-call list of `src-app/src/control_link.rs:622-625`, when the story is done, then its `Controller::connect(` and `EventStream::open(` entries are gone and its `HostClient::connect(` and `HostControl::connect(` entries stay
- [x] Given `paneflow events` pointed at a silent endpoint and a server that restarts (`src-app/tests/cli_events.rs:123`, `:175`) and `cli_controller.rs:129`, when the story is done, then those tests pass unchanged
- [x] Given `Model::view` (`paneflow-layout/src/lib.rs:171`), `Model::complete_spawn` (`:353`) and `IdSource::grant`, when removed with their tests, then `cargo build --workspace --all-targets` finds no caller
- [x] Given `CAPABILITY_SESSION_RUNTIME_RESUME`, when the story is done, then it stays, since `cli/sessions_cmd.rs:5` uses it
- [x] Given the TEST-ONLY-COPY row of `worklist-host-serve.md`, when the story is done, then it is applied or recorded
- [x] Given the 11 VACUOUS rows HS001 to HS011, when the story is done, then at least 9 are applied, each kept row is recorded, and a rewritten test fails when the code under it is broken on purpose in a scratch copy

#### US-009: infrastructure and agent crates: vacuous tests
**Description:** As a maintainer, I want the vacuous tests of the other workspace crates gone or made to assert their contract so that each test can fail.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the 26 VACUOUS rows of `worklist-infra-crates.md`, when the story is done, then at least 22 are applied and each kept row is recorded with its reason
- [x] Given a VACUOUS test whose name states a contract no other test covers, when handled, then it is rewritten to assert that contract and fails when the code under it is broken on purpose in a scratch copy
- [x] Given the commit, when read, then it lists every removed and rewritten test (commit `9cf9918a`)

#### US-010: infrastructure and agent crates: duplicate tests, first half
**Description:** As a maintainer, I want the first half of the duplicate tests of the other workspace crates gone so that each behavior is proven once.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the 22 DUPLICATE rows IC027 to IC048, when the story is done, then at least 18 are applied and each kept row is recorded with its reason
- [x] Given a covering test that does not assert the duplicated behavior on reading, when found, then the row is kept
- [x] Given the commit, when read, then it lists every removed test and its covering test (commit `26a6901c`)

#### US-011: infrastructure and agent crates: duplicate tests, second half
**Description:** As a maintainer, I want the second half of the duplicate tests of the other workspace crates gone so that each behavior is proven once.

**Priority:** P0
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [x] Given the 22 DUPLICATE rows IC049 to IC070, when the story is done, then at least 18 are applied and each kept row is recorded with its reason
- [x] Given a covering test that does not assert the duplicated behavior on reading, when found, then the row is kept
- [x] Given the commit, when read, then it lists every removed test and its covering test (commit `488b5e2d`)

#### US-012: infrastructure and engine crates: dead code and test-only copies
**Description:** As a maintainer, I want the production items only tests call, and the test-only copies tested in place of shipped paths, removed so that tests exercise what ships.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `accepts_source`, `reduce_lifecycle_event`, `jsonrpc_error_message` and `listed_sessions_only` (paneflow-ipc-client), `is_unsupported` (paneflow-lsp) and `upsert_entry` (`paneflow-agent-config/src/jsonc.rs:31`), when removed with their tests, then the workspace builds with no caller left
- [x] Given the by-character comparison of paneflow-textdiff (`by_char.rs`, `lib.rs:90`, `oracle/chars.rs`), when removed, then `compare_punctuation`, the only shipped entry, keeps its tests
- [x] Given the 3 TEST-ONLY-COPY rows of `worklist-infra-crates.md` (IC078 to IC080), when the story is done, then each is applied or recorded
- [x] Given `upstream_fixes.rs:708` and `:721`, when the story is done, then each runs its scenario once and keeps its name (D10)
- [x] Given a pub item whose only caller is a test, found beyond the listed ones, when met, then it is recorded in this Changelog, not removed silently

#### US-013: terminal, diff and editor modules of src-app
**Description:** As a maintainer, I want the vacuous, duplicate and test-only-copy tests of the terminal and editor modules gone so that the src-app unit suite proves shipped behavior.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the 13 VACUOUS and 15 DUPLICATE rows of `worklist-terminal-diff.md`, when the story is done, then at least 24 are applied and each kept row is recorded with its reason
- [x] Given the TEST-ONLY-COPY rows of `worklist-terminal-diff.md` that do not appear in its "PTY runtime dependents" table, when the story is done, then each is applied or recorded
- [x] Given `oracle.rs:427`, which compares `language_for_path(sample)` with itself, when handled, then it asserts the language against an independent expected value
- [x] Given the 16 `compiles!` tests of `parity_tests.rs`, when removed, then `query_guard.rs:85` still compiles every query
- [x] Given a row from the "PTY runtime dependents" table, when met, then it is left to EP-005

#### US-014: app and UI modules of src-app: vacuous tests and dead code
**Description:** As a maintainer, I want the vacuous app and UI tests gone or made to assert their contract so that each remaining test can fail.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the 26 VACUOUS rows and the DEAD-CODE row of `worklist-app-ui.md`, when the story is done, then at least 22 are applied and each kept row is recorded with its reason
- [x] Given `usage/page.rs:1281`, whose 16 ms budget only runs in release, when handled, then the duration assertion leaves (R7.2) and the test keeps its outcome assertion
- [x] Given `ThemePalette::from_theme` (`theme/palette.rs:29`), when every caller is confirmed to sit in a test module, then it is removed and its callers use the shipped palette path; otherwise it is recorded as kept
- [x] Given the commit, when read, then it lists every removed and rewritten test (commit `c83e569d`)

#### US-015: app and UI modules of src-app: duplicates and test-only copies
**Description:** As a maintainer, I want duplicate app tests gone and the test-only copies of pane and workspace mutations replaced by the shipped functions so that UI tests exercise what ships.

**Priority:** P0
**Dependencies:** Blocked by US-013

**Acceptance Criteria:**
- [x] Given the 31 DUPLICATE rows of `worklist-app-ui.md`, when the story is done, then at least 26 are applied and each kept row is recorded with its reason
- [x] Given the `#[cfg(test)]` copies `push_surface` and `remove_surface_at` (`pane.rs:1336`, `:1416`), `open_tab`, `close_tab` and `reorder_tab` (`workspace/mod.rs:302-339`) and `min_main_axis_px` (`layout/tree.rs:142`), when removed, then their behaviors are asserted on `project_surfaces`, `project_tabs` and `docked_min_main_axis_px`
- [x] Given one of those shipped functions broken on purpose in a scratch copy, when the rewritten tests run, then at least one fails

#### US-016: CLI, update, IPC and the rest of src-app: vacuous tests and dead code
**Description:** As a maintainer, I want the vacuous CLI, update and integration tests gone or made to assert their contract so that src-app's integration binaries run only tests that can fail.

**Priority:** P0
**Dependencies:** Blocked by US-002, US-003, US-009

**Acceptance Criteria:**
- [x] Given the 30 VACUOUS, 1 DEAD-CODE and 3 TEST-ONLY-COPY rows of `worklist-cli-rest.md`, CR-76 excepted (applied by US-003), when the story is done, then at least 28 are applied and each kept row is recorded with its reason
- [x] Given `config_writer.rs:880`, which filters on `".tmp."` while temporary files are named `.{name}.{pid}.{seq}.tmp` (`write.rs:130`), when handled, then it asserts no file of the real pattern remains and fails when the cleanup is removed
- [x] Given `self_update_flow.rs:752`, a tautology, when handled, then it asserts a value the code under test produces, or leaves
- [x] Given CR-01's two engine tests, when met, then they stay as US-002 left them

#### US-017: CLI, update, IPC and the rest of src-app: duplicate tests, first half
**Description:** As a maintainer, I want the first half of the duplicate CLI and integration tests gone so that each behavior is proven once.

**Priority:** P0
**Dependencies:** Blocked by US-011

**Acceptance Criteria:**
- [x] Given the 22 DUPLICATE rows CR-32 to CR-53, when the story is done, then at least 18 are applied and each kept row is recorded with its reason
- [x] Given a covering test that does not assert the duplicated behavior on reading, when found, then the row is kept
- [x] Given the commit, when read, then it lists every removed test and its covering test (commit `d9759012`)

#### US-018: CLI, update, IPC and the rest of src-app: duplicate tests, second half
**Description:** As a maintainer, I want the second half of the duplicate CLI and integration tests gone so that each behavior is proven once.

**Priority:** P0
**Dependencies:** Blocked by US-017

**Acceptance Criteria:**
- [x] Given the 22 DUPLICATE rows CR-54 to CR-75, when the story is done, then at least 18 are applied and each kept row is recorded with its reason
- [x] Given `tests/flex_nchild.rs`, which tests a hand copy of `layout/render.rs:325`, when removed, then the flex behavior stays asserted by the render tests
- [x] Given a covering test that does not assert the duplicated behavior on reading, when found, then the row is kept

---

### EP-003: Mechanical speedups with no production change

Iterations, fixtures, fixed waits, source scans and skips are cut where the code under test does not change.

**Definition of Done:** in the full local run after the epic, the summed seconds of the tests EP-003 touched are at most half their sum in the local baseline, on the Windows host and in WSL, recorded in this Changelog; `scripts/check-test-wallclock.sh` detects every budget form of US-025; no layout pin shard runs above 20 s in WSL.

#### US-019: src-app git race tests run fewer rounds after proving they still catch the race
**Description:** As a maintainer, I want `git_command_tests`' race tests to run fewer rounds only where the smaller count still fails without the fix so that their 144 s and 171 s on Windows fall without losing the races.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `agent_commits_never_hit_index_lock_while_probes_run` (CR-81, IC088), when its count drops from 500 to 50, then a Windows run with `GIT_OPTIONAL_LOCKS=0` removed from probes (`paneflow-git/src/command.rs:32`) fails at 50, and the commit names that run (departure, Changelog 1.9, accepted by Arthur in 1.12: with `GIT_OPTIONAL_LOCKS=0` removed it passes at 50 and at 500 on Windows, so no count catches it; the count is 50 because the deterministic environment test of the fourth criterion is the guard; `d038dfb5` names the run)
- [x] Given the four truncating-write tests (CR-82, IC089), when `PROBE_ROUNDS` drops from 40 to 10, then a Windows run with the #124 fix reverted fails at 10 (kept at 40 under the third criterion and A2, Changelog 1.9: with the #124 fix reverted the racy-index variants pass at 10 and fail at 40)
- [x] Given a row whose test does not fail at the lower count with the fix reverted, when tried, then the count stays and this Changelog records the count tried (except CR-81, see the first criterion)
- [x] Given every `GitProfile::Probe` command, when a new deterministic test builds one, then it asserts `GIT_OPTIONAL_LOCKS=0` is set (`paneflow-git` `command_tests.rs::every_probe_command_disables_optional_locks_and_a_user_action_keeps_them`)
- [x] Given a local run on the Windows host after the story, when measured, then `agent_commits_never_hit_index_lock_while_probes_run` runs under 20 s (10.2 s in the Windows run of Changelog 1.9)

#### US-020: crate race tests run fewer rounds after proving they still catch the race
**Description:** As a maintainer, I want the paneflow-git, shell, pipe and listener race tests cut the same way so that their Windows cost falls without losing their races.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given rows IC081 to IC087 and HS047, when each count drops to the row's proposal (IC081 to 20 iterations), then a run on the row's platform with the fix it guards reverted fails at the new count, and the commit names that run (Changelog 1.9: IC081 goes to 30, not 20, and fails at step 26 with racy entries never hashed; IC086 and IC087 fail at the new count; IC084 and IC085 never fail, at either count; IC082 and HS047 keep their count; `8d18ab4c` names each run)
- [x] Given a row whose test does not fail at the lower count, when tried, then the count stays and this Changelog records it
- [x] Given IC083 (6,000 files), when replaced by a private `is_clean_with_cap(cap=1)` call on 2 files, then the test still asserts that a capped status reports the worktree unclean

#### US-021: crate tests on deterministic input run the smallest input that exercises their path
**Description:** As a maintainer, I want crate tests on deterministic inputs to stop repeating identical work so that they cost what one case costs.

**Priority:** P1
**Dependencies:** Blocked by US-012

**Acceptance Criteria:**
- [x] Given rows IC090 to IC098, HS045, HS046, HS048 to HS052 and HS055 to HS057 (HS053 and HS054 need the timing seam of US-035), when the story is done, then at least 15 of these 19 rows are applied and each kept row is recorded (18 of 19, HS056 kept)
- [x] Given a row whose larger count a perf gate needs (HS048, IC090), when reduced, then the gate still sets its count through the environment variable the row names, and `benchmarks/gates.sh` passes it (review, Changelog 1.11: `gates.sh` passes in WSL, 161 of 161 budgets, its `host-status` step measures 64 sessions)
- [x] Given a reduced corpus whose test asserts a property of large inputs (compressed pages, IC094), when reduced, then the test asserts the property still occurs, so a too-small input fails
- [x] Given IC097 and IC098, when reduced, then their names no longer state "five hundred" and their duration assertion leaves (R7.2)

#### US-022: src-app tests on deterministic input run the smallest input that exercises their path
**Description:** As a maintainer, I want src-app tests on deterministic inputs cut the same way so that the unit suite stops repeating identical work.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the REDUCE rows of `worklist-terminal-diff.md` and `worklist-app-ui.md` and CR-80, when the story is done, then at least 17 of their 21 rows are applied and each kept row is recorded (17 of 21)
- [x] Given `parity_tests.rs:186-224`, which filters every capture for every row, when the story is done, then captures are grouped by row once and the test asserts the same parity
- [x] Given a reduced test whose property needs a minimum input size, when reduced, then it asserts that the property still occurs

#### US-023: tests that rebuild one expensive fixture share it
**Description:** As a maintainer, I want tests that each rebuild the same expensive fixture merged so that the fixture is built once per process.

**Priority:** P1
**Dependencies:** Blocked by US-007, US-011

**Acceptance Criteria:**
- [x] Given the MERGE rows HS058 to HS060, IC099 to IC102, CR-83 to CR-85 and the MERGE rows of `worklist-terminal-diff.md` and `worklist-app-ui.md`, when the story is done, then at least 15 of their 20 rows are applied and each kept row is recorded (15 of 20)
- [x] Given a merged test, when one of its former cases fails, then the failure message names that case
- [x] Given the four `worker_*_status.rs` files (HS058), when merged into one harness, then the five cases the row keeps pass and the commit names the covering test of each dropped case (the five cases pass in WSL; `375e3fbe` states that no case is dropped and names the five tests)
- [x] Given `paneflow-git`'s `fixture.rs` (IC133), when the story is done, then `core.autocrlf=false` is written into `.git/config` without spawning git and `init_with` folds into `init`

#### US-024: source-reading guards run once in the hygiene script
**Description:** As a maintainer, I want the tests that read the repository's sources moved into the hygiene script so that the source tree is walked once per CI run instead of once per test.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the SOURCE-SCAN rows of the five worklists except IC103 and any other test RULES.md names, when the story is done, then at least 17 of their 21 rows are enforced by `scripts/check-source-hygiene.sh` with their test removed, and each kept row is recorded (17 of 21)
- [x] Given each moved rule, when `scripts/test-ci-scripts.sh` runs, then a fixture case violates the rule and the hygiene script fails naming the file
- [x] Given a rule the script cannot express (HS064, a compile-time check), when met, then it becomes a compile-fail check or stays a test, recorded in this Changelog (HS064 stays a test)
- [x] Given a test RULES.md names, when the story is done, then it exists under the same name

#### US-025: the wall-clock checker sees every form of duration budget
**Description:** As the owner of R2.3, I want `scripts/check-test-wallclock.sh` to catch every way a test compares a duration so that no budget slips into a unit test unseen.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a test comparing `as_secs()`, `as_millis()` or `as_secs_f64()` with a number, `saturating_duration_since(...)` with a `Duration`, a percentile read by indexing a sorted vector, or a best-of-N local variable, when the script runs, then it fails naming the file and line
- [x] Given each new form, when `scripts/test-ci-scripts.sh` runs, then one fixture case proves it is detected and one with an outcome deadline proves it is not
- [x] Given the WALLCLOCK-GAP rows of the five worklists, when the checker learns the new forms, then each budget is converted to an outcome deadline or moved to the perf gates in the same story
- [x] Given `scripts/wallclock-allowlist.txt`, when the story is done, then it has gained no line and no count went up
- [x] Given a budget form the checker newly detects in a test that no story converts, when the story is done, then that test's budget is converted in this story rather than allowlisted (`process_listing.rs::a_failed_listing_is_delivered_and_retried_only_at_the_next_interval`)

#### US-026: fixed waits of the host crates become barriers or counters
**Description:** As a maintainer, I want host tests that sleep to prove that nothing happens to wait on a signal instead so that they cost the time of the event, not a guess.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the WAIT-FIXED rows HS089 to HS096 and HS101 to HS104 (HS097 to HS100 need the timing seam of US-035), when the story is done, then at least 10 of these 12 rows are applied and each kept row is recorded (12 of 12: HS090, HS093 and HS102 wait on the `viewport_scans` and `usage_probes` work counters added in 1.10)
- [x] Given a negative assertion ("nothing is published"), when rewritten, then it waits until a work counter or event shows the observed loop ran at least as many times as the original sleep covered, then asserts absence (HS090 and HS093 wait for three viewport scans, HS102 compares the probe count; HS091, HS101 and HS103 guard a timer rather than a loop, a panic window, a save debounce and a grant expiry, so their rows shorten the sleep that spans it)
- [x] Given a row that needs a counter that does not exist, when met, then the row keeps its sleep and is recorded, rather than adding a counter only for the test (departure, 1.10: the counters HS090, HS093 and HS102 needed were added to the production work-counter vocabulary, not as test-only hooks)
- [x] Given a rewritten negative test, when the behavior it guards is broken on purpose in a scratch copy, then it still fails (HS090, HS093 and HS102 reds in 1.10)

#### US-027: fixed waits of the other crates and src-app become barriers or counters
**Description:** As a maintainer, I want the remaining tests that sleep to prove that nothing happens to wait on a signal so that they cost the time of the event.

**Priority:** P1
**Dependencies:** Blocked by US-026

**Acceptance Criteria:**
- [x] Given the WAIT-FIXED rows IC117 to IC122, CR-96 to CR-98 and those of `worklist-terminal-diff.md` and `worklist-app-ui.md`, when the story is done, then at least 16 of these 20 rows are applied and each kept row is recorded (20 of 20)
- [x] Given a negative assertion, when rewritten, then it waits until a counter or event shows the observed loop ran at least as many times as the original sleep covered, then asserts absence (departure: CR-97 and AU-091 have no signal to wait on and shorten their sleep instead; review, Changelog 1.11: AU-091's 50 ms missed a wait that wakes on the 200 ms `GIT_EVENT_TICK`, so it now sleeps two ticks; CR-97's 300 ms fails when the waiter ignores turn ends)
- [x] Given a row that needs a counter that does not exist, when met, then it keeps its sleep and is recorded
- [x] Given a rewritten negative test, when the behavior it guards is broken on purpose in a scratch copy, then it still fails (review, Changelog 1.11: TD-076, CR-97 and AU-091 reds; the three TD-076 tests no mutation reached pass under the old 2 s poll too, so the barrier loses no detection; IC118, IC119, TD-077 and TD-079 assert an outcome, not an absence)

#### US-028: slow crate tests lose their slow children and long test deadlines
**Description:** As a maintainer, I want the crate tests that wait on long-lived child processes or long test-side deadlines shortened so that they cost the event they test.

**Priority:** P1
**Dependencies:** Blocked by US-023

**Acceptance Criteria:**
- [x] Given the SLOW-OTHER rows HS112 to HS130 and IC132 to IC142, when the story is done, then at least 20 of the 26 rows that have a fix are applied and each kept row is recorded (reworded in 1.10 from 25 of 30, since HS127 to HS130 have no fix in the audit: 20 applied with IC135, HS117, HS119, HS121, IC138 and IC139 kept, IC140 moved to US-037)
- [x] Given a refused-connection case that retries about 2 s on Windows (IC136, IC141), when rewritten, then it uses a local listener that accepts and drops
- [x] Given a shortened child lifetime, when the test runs inside a full local run, then its outcome deadline still has at least the margin of the original (a child that must outlive a check is still checked alive)

#### US-029: slow src-app tests lose their slow children and long test deadlines
**Description:** As a maintainer, I want the src-app tests of the SLOW-OTHER rows shortened the same way so that the unit and integration suites stop waiting on avoidable time.

**Priority:** P1
**Dependencies:** Blocked by US-028

**Acceptance Criteria:**
- [x] Given the SLOW-OTHER rows of `worklist-terminal-diff.md` and `worklist-cli-rest.md`, and those of `worklist-app-ui.md` other than AU-100 (the pin runner, US-032), when the story is done, then at least 14 of their 19 rows are applied and each kept row is recorded (14 of 19)
- [x] Given `view.rs:2918`'s `eventually`, which sleeps 5 ms per retry, when the story is done, then it waits on the view's notification instead, and its callers keep their assertions (departure: `display_only_for_test` drops the event channel, so the view is never notified; `eventually` waits on a test-only counter that `queue_wakeup`, the call that would notify the view, bumps)
- [x] Given a row the audit marked uncertain, when its measurement shows no gain, then it is kept and recorded

#### US-030: tests without their prerequisite say so
**Description:** As a maintainer, I want a test whose tool is missing to be ignored with its reason or to print why it skips so that a green run never hides an untested contract (R7.3).

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the SILENT-SKIP rows of the five worklists, when the story is done, then each test either carries `#[ignore = "<reason and the command that runs it>"]` or prints one line naming the missing tool before returning (D9)
- [x] Given a test that needs a real agent binary (HS109) or a language server (IC128, IC129), when handled, then it is ignored with the command that runs it on demand (departure: HS109 carries its command; libtest-mimic 0.8.2, which runs IC128 and IC129, has an ignored flag but no reason text, so their command lives in Changelog 1.9)
- [x] Given a Linux environment without zsh or fish (IC127, HS108; WSL with both off `PATH`), when the test runs, then the nextest output shows its skip line
- [x] Given the tool is installed, when the test runs, then it asserts as before (review, Changelog 1.11: with fish on `PATH`, `fish_delivers_the_same_exact_argv_after_a_config_that_never_sees_the_handoff` asserts and passes in WSL; the zsh tests gain only the skip line before their `return`, so their asserting branch is unchanged)

#### US-031: tests stop sharing process-global state
**Description:** As a contributor who runs `cargo test`, I want no test to depend on running alone in its process so that the suite passes under both runners and merged binaries stay safe.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the GLOBAL-STATE rows CR-104, CR-105 (IC130), HS110, HS111 and the GLOBAL-STATE row of `worklist-app-ui.md`, when the story is done, then each test passes the state it needs explicitly instead of through a process-wide variable or registry
- [x] Given `control_link.rs:443`, when another test opens a link in the same process, then the test still passes, because it counts only its own endpoint
- [x] Given `cargo test -p paneflow-app --bin paneflow cli::flow_cmd` and `cargo test -p paneflow-serve --test worker_structural`, when run with default threads, then they pass (18 and 5 passed on Windows, 7 for `worker_structural` in WSL)
- [x] Given `worker_structural.rs:255`, which returns without asserting when its variable is set, when the story is done, then it asserts in every case

#### US-032: the layout pins run as one nextest process per module
**Description:** As a maintainer, I want the layout pins split into one parent test per pin module so that nextest runs them in parallel and the 99 s Windows pin run falls to its longest module.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the 16 pin modules declared under `app/layout_pins/`, when the story is done, then each of the 15 that `mod.rs:60` runs today gets its own parent `#[test]` running its child with the filter `app::layout_pins::<module>::` and `--test-threads=1`, as `team_tokens.rs:25` already does for the sixteenth
- [x] Given a shard whose child reports fewer passed pins than that module's `PINS` constant, when it runs, then it fails naming the module (red: with `lua::PINS` at 4 the shard fails "only 3 of the 4 layout pins of lua ran")
- [x] Given a pin module added without a shard, when the suite runs, then a guard test fails naming it, by comparing the modules the child lists under `--list --ignored` with the shard list (red: with `ids` out of `pin_shards!` the guard fails naming `["ids"]`)
- [x] Given a local run in WSL after the story, when measured, then no pin shard runs above 20 s (longest 7.6 s, `lua`)

---

### EP-004: Production timings that tests can shorten

Every production timing a test waits out in real time becomes a setting whose production default is today's value.

**Definition of Done:** the 48 WAIT-CONST rows of the five worklists are applied or recorded as kept; no test sleeps through `CONTROL_IDLE_SLICE`, `FOLLOW_KEEPALIVE`, a launch budget, `SUBMIT_START_TIMEOUT`, `DEFAULT_ASK_WAIT`, `TICK` or `EXIT_GRACE` at its production value; in the full local run after the epic, the summed seconds of the WAIT-CONST tests are at most a quarter of their sum in the local baseline, on the Windows host and in WSL, recorded in this Changelog.

#### US-033: host timings are a setting of SessionHost
**Description:** As a maintainer, I want the host's deadlines, budgets and keepalives grouped in a `HostTimings` struct passed to `SessionHost::open` so that in-process tests run them at a tenth of their production value.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given `HostTimings::default()`, when a test compares it with the literal values of the constants at `server.rs:71-72`, `host.rs:42-58`, `persistence.rs:17`, `runtime.rs:32-39`, `viewport_scan.rs:22` (`FACTS_REFRESH`), `bootstrap.rs:27` and `paneflow-program-resume/src/store.rs:11` at `042d16d6`, then every value is equal
- [ ] Given `crates/paneflow-server/src/main.rs:193`, when the server starts, then it opens the host with `HostTimings::default()`
- [ ] Given rows HS065 to HS080 and HS082 (the 11 `pane_facts` tests that wait on `FACTS_REFRESH`), when the story is done, then each test sets the short value its row names and passes
- [ ] Given `server.rs:3944`, when the story is done, then it defaults to a 3 s idle with a 500 ms slice, and `PANEFLOW_TEST_IDLE_SECS` still sets a long soak
- [ ] Given a timing set to zero, when the host runs, then it treats it as an immediate deadline and never spins without sleeping

#### US-034: integration tests shorten host and server timings without a release switch
**Description:** As a maintainer, I want out-of-process host and server tests to shorten a timing through a debug-only override so that they stop waiting 9 s, 30 s or 62 s.

**Priority:** P1
**Dependencies:** Blocked by US-033

**Acceptance Criteria:**
- [ ] Given a debug build of `paneflow-host` started with `PANEFLOW_TEST_<NAME>_MS` set for a `HostTimings` field, when it opens the host, then the field takes that value
- [ ] Given the override reader, when the code is read, then it sits in a function compiled only under `#[cfg(debug_assertions)]` whose release twin returns `HostTimings::default()`, and `git grep PANEFLOW_TEST_` shows no read outside such functions (D2)
- [ ] Given `data_streams.rs:1016` (HS087), when the story is done, then ticket expiry and resume-token expiry are unit-tested with `DataBook::with_lifetime`, and the 62 s integration test is removed
- [ ] Given `one_server.rs:797` (HS088), when the story is done, then the 30 s clamp of `api_lane.rs:221-226` is unit-tested and the integration test calls with `timeout_ms` 200
- [ ] Given HS081 and HS083, when the story is done, then each uses the override and passes

#### US-035: paneflow-serve timings join Launching
**Description:** As a maintainer, I want the worker's keepalive, reload settle, Lua memory cap, usage import limits and core-link retry delays set through `Launching` so that serve tests wait milliseconds.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given `Launching::default()`, when a test compares it with the literal values at `server.rs:31-33`, `config_runtime.rs:24-25`, `usage/backfill.rs:13-15` and the retry delays of `core_link.rs:103-128` at `042d16d6`, then every value is equal
- [ ] Given rows HS053, HS054, HS084 to HS086 and HS097 to HS100, when the story is done, then each sets its short value and passes
- [ ] Given HS084 under `PANEFLOW_GATE_WORKER_STOP_OUT`, when `benchmarks/gates.sh` runs it, then it still measures 4 keepalives at the production period
- [ ] Given a keepalive of 0 ms, when the worker serves a follower, then it never sends keepalives in a busy loop

#### US-036: the CLI polls with a profile tests can shorten
**Description:** As a maintainer, I want `flow`, `wait`, `send` and `ask` to read their tick, settle, poll and timeout values from a `PollProfile` so that CLI tests stop waiting 500 ms ticks and 5 s timeouts.

**Priority:** P1
**Dependencies:** Blocked by US-002

**Acceptance Criteria:**
- [ ] Given `PollProfile::default()`, when a test compares it with every value of the "CLI wait constants" table of `worklist-cli-rest.md` at `042d16d6`, then every value is equal
- [ ] Given `send_cmd.rs:200`, when the story is done, then `SendOptions` carries the submit-start timeout instead of hardcoding `SUBMIT_START_TIMEOUT`
- [ ] Given rows CR-88 to CR-93, when the story is done, then each test sets its short profile and passes
- [ ] Given a user running `paneflow flow`, `wait`, `send` or `ask`, when the CLI starts, then it uses the default profile, and no flag, config key or environment variable of a release build changes it

#### US-037: leaf-crate and app timings are parameters
**Description:** As a maintainer, I want the remaining waited-out constants passed as parameters so that the leaf crates and app modules test them in milliseconds.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given rows IC109 to IC116, CR-94, CR-95 and the WAIT-CONST rows of `worklist-terminal-diff.md` and `worklist-app-ui.md`, when the story is done, then at least 15 of their 18 rows are applied and each kept row is recorded
- [ ] Given `paneflow-lsp`'s `EXIT_GRACE` (`client.rs:28`) and `paneflow-script`'s `TERM_GRACE` (`exec.rs:20`), when the story is done, then production callers pass today's value and `lifecycle.rs:103` and `exec.rs:196` set 50 ms and 100 ms
- [ ] Given `agent_updates.rs:1030`, when the story is done, then it passes a 200 ms timeout and the shipped caller keeps 6 s
- [ ] Given a new parameter, when added, then it is not exposed in config, flags or environment
- [ ] Given IC140 (moved from US-028 in 1.10: eight `paneflow-agent-integrations` tests stall on `sync_all` in `paneflow-home`'s `write.rs`), when the story is done, then those tests skip the fsync through a parameter the shipped callers never set, or the row is recorded as kept

---

### EP-005: The in-process PTY runtime leaves, its gates move to the host

The three stress gates and the behaviors only the in-process runtime tests are proven on `paneflow-host` sessions, then the runtime and its test-only code are removed.

**Definition of Done:** `libghostty-linux.yml` and `qualify-libghostty-windows.ps1` run the host workloads; each of the 12 "Must port" rows of the "PTY runtime dependents" table of `worklist-terminal-diff.md` cites a test on the shipped path, except the stress gates (moved by US-038 to US-040) and the idle probes (TD-049, dropped under D7); `GhosttySession::start`, `run_runtime`, `ghostty_stress.rs` and the `portable-pty` dev-dependency of `paneflow-app` are gone; this Changelog records the summed durations of the full local run after the epic against Goal rows 1 and 2.

#### US-038: a spawn, resize and close leak gate on host sessions
**Description:** As the release owner, I want the leak gate to cycle real host sessions so that a leak in the shipped terminal path fails qualification.

**Priority:** P1
**Dependencies:** Blocked by US-005

**Acceptance Criteria:**
- [ ] Given the persistent baseline, when it runs the new workload, then it creates, resizes 200 times and stops a host session for 5 warm-up and 200 measured cycles through `HostClient::create`, `resize` and `stop` (`paneflow-host/src/client.rs:329`, `:438`, `:333`)
- [ ] Given the workload ends, when it decides, then it passes only when the host's handles (file descriptors on Unix) and resident memory after recovery are within 5 % of the warmed baseline and no cycle exceeded 8 s, the thresholds of `ghostty_stress.rs:13-30`
- [ ] Given a test build that leaks one PTY handle per cycle, when the workload runs, then it fails naming the resource and its growth
- [ ] Given macOS, where handles are not sampled, when the workload decides, then the handle decision is `pending` with its reason, never passed

#### US-039: host creation latency and 32-session close order gates
**Description:** As the release owner on Windows, I want the ConPTY creation and close-order gates measured on host sessions so that Windows qualification keeps both guarantees.

**Priority:** P1
**Dependencies:** Blocked by US-038

**Acceptance Criteria:**
- [ ] Given a release build on Windows, when the creation workload runs 5 warm-ups and 100 sequential session creations, then it records the median and p95 and fails when the p95 reaches 500 ms (`HOST_CREATION_P95_LIMIT`)
- [ ] Given 32 sessions resized 200 times each, when every even session is stopped first and then the odd ones in reverse order, then each odd session is live after the even ones stop and every descendant exits within the cleanup deadline
- [ ] Given a debug build, when the creation workload starts, then it refuses to run with its reason
- [ ] Given a non-Windows host, when the workloads run, then the 32-session workload runs and the creation workload records its numbers without the Windows limit

#### US-040: the qualification jobs run the host gates
**Description:** As the release owner, I want the Linux engine workflow and the Windows qualification script to call the host gates so that qualification measures the shipped path.

**Priority:** P1
**Dependencies:** Blocked by US-039

**Acceptance Criteria:**
- [ ] Given `.github/workflows/libghostty-linux.yml`'s stress step, when the story is done, then it runs the leak workload of US-038 instead of `ghostty_spawn_resize_close_stress_has_no_residual_growth`
- [ ] Given `scripts/qualify-libghostty-windows.ps1`'s stress section, when the story is done, then it runs the three host workloads and reads their records for its checks
- [ ] Given a host workload that fails, when the Windows script runs, then the script exits nonzero naming the workload
- [ ] Given `bash scripts/check-workflows.sh`, when run, then every script the workflow cites exists
- [ ] Given the leak workload, when the commands `libghostty-linux.yml` runs are run in WSL and `qualify-libghostty-windows.ps1` on the Windows host, then it passes

#### US-041: process behaviors only the in-process runtime proves are proven on the host
**Description:** As a maintainer, I want the process-level "Must port" behaviors tested on `paneflow-host` so that removing the runtime loses no process contract.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given `verified_process_group` (`paneflow-host/src/process.rs:134`), when the story is done, then a host test asserts it authenticates the session leader
- [ ] Given a child killed by a signal, when the host records its exit, then a host test asserts the signal name `exit_outcome` (`runtime.rs:2367`) reports
- [ ] Given a child that ignores SIGTERM, when the host stops it, then a host test asserts it is killed after the grace
- [ ] Given a Windows session with a non-ASCII environment value and working directory, when the host spawns it, then a host test asserts the child sees both unchanged
- [ ] Given each new test, when the host code under it is broken on purpose in a scratch copy, then the test fails
- [ ] Given a behavior for which a host test already exists under another name, when found, then the row cites it and adds no test

#### US-042: terminal behaviors only the in-process runtime proves are proven on the attached path
**Description:** As a maintainer, I want the terminal-level "Must port" behaviors tested on the attached runtime so that removing the in-process runtime loses no terminal contract.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given `process_output_batch` (shared with `attached_runtime.rs:644`), when a batch holds a dev-server URL, then a unit test asserts the service scan receives it
- [ ] Given a display-only terminal fed output, when the backend wakes, then a test asserts `output_generation` advances (`pty_session.rs:216`)
- [ ] Given a pane fed a huge grapheme cluster, when the attached runtime processes it, then a test asserts the pane keeps running
- [ ] Given the tests built on `promote_ghostty` (the three rows of the table), when the story is done, then they use `promote_hosted` (`pty_session.rs:264`) and keep their assertions
- [ ] Given `stopping_input_discards_queued_bytes_and_rejects_new_input`, when moved to the mailbox tests, then it passes unchanged
- [ ] Given each new test, when the code under it is broken on purpose in a scratch copy, then the test fails

#### US-043: the in-process runtime and its test-only code are removed
**Description:** As a maintainer, I want the test-only PTY runtime deleted so that 1,000 lines no user runs stop costing build and test time.

**Priority:** P1
**Dependencies:** Blocked by US-040, US-041, US-042

**Acceptance Criteria:**
- [ ] Given `GhosttySession::start`, `run_runtime`, every `#[cfg(test)]` item of `pty_runtime.rs`, `ghostty_stress.rs` and `simulate_worker_crash_for_test`, when the story is done, then they are gone, and so is each `#[cfg(test)]` constructor of `TerminalState` that no remaining test calls (`new_display_only` stays while US-042 and the view tests use it) and the workspace builds for every shipping target
- [ ] Given `src-app/Cargo.toml`, when the story is done, then `portable-pty` is no longer a dev-dependency of `paneflow-app`, and `Cargo.lock` is committed if it changes
- [ ] Given the terminal bench, when it runs, then `idle_wakeups_shell_per_s` and `idle_wakeups_display_per_s` are absent (D7) and the comparison against `benchmarks/terminal.linux-x86_64.json` lists them as not compared rather than failing
- [ ] Given AGENTS.md's terminal metric table, when the story is done, then it no longer names the two idle metrics
- [ ] Given a reference to a removed item left in a script or workflow, when `git grep` runs for the removed names, then it finds none outside `tasks/`

---

### EP-006: Fewer, lighter test binaries

Integration tests link once per crate, and the debug-info and optimization settings of the test build are decided by measurement.

**Definition of Done:** this Changelog records the measurements of US-044; `paneflow-serve`, `paneflow-scroll`, `paneflow-script`, `paneflow-app`, `paneflow-host` and `paneflow-server` each link one integration binary, or the Changelog names the targets kept separate and why; the two profile settings are adopted or rejected with their numbers.

#### US-044: measure the cost of the test build per binary
**Description:** As the PRD owner, I want the link time and debug-info size of every test binary measured so that the merges and profile changes of this epic rest on numbers.

**Priority:** P2
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given a clean `CARGO_TARGET_DIR` on Arthur's Windows machine, when `cargo nextest run --workspace --no-run --locked` builds with `--timings`, then this Changelog records the total build time, the link time and PDB size of the ten largest test binaries, and the total PDB volume
- [ ] Given the same build on Linux under WSL, when measured, then this Changelog records the total build time and debug-info volume
- [ ] Given a measurement whose process CPU share falls below 0.90 (the threshold of `benchmarks/*`), when detected, then it is discarded and repeated

#### US-045: one integration binary for paneflow-scroll and paneflow-script
**Description:** As a maintainer, I want these two crates to link one integration test binary each so that a full build performs 18 fewer links.

**Priority:** P2
**Dependencies:** Blocked by US-044, US-031

**Acceptance Criteria:**
- [ ] Given `paneflow-scroll` (10 files) and `paneflow-script` (10), when the story is done, then each has `autotests = false` and one `[[test]]` whose root declares each former file as a module
- [ ] Given the merged binary, when `cargo nextest list` runs, then it lists the same number of tests as before the merge
- [ ] Given a former file that set a process global (environment variable, global allocator, panic hook), when merged, then the conflict is resolved or the file stays its own binary, recorded in this Changelog
- [ ] Given the build of US-044 repeated, when measured, then this Changelog records the change in link time and PDB volume

#### US-046: one integration binary for paneflow-serve
**Description:** As a maintainer, I want paneflow-serve's 27 integration files linked as one binary so that a full build performs 26 fewer links.

**Priority:** P2
**Dependencies:** Blocked by US-045

**Acceptance Criteria:**
- [ ] Given `crates/paneflow-serve/tests` (27 files), when the story is done, then the crate has `autotests = false` and one `[[test]]` whose root declares each former file as a module
- [ ] Given the merged binary, when `cargo nextest list` runs, then it lists the same number of tests as before the merge
- [ ] Given a former file that sets a process global (`worker_structural.rs` among them), when merged, then the conflict is resolved or the file stays its own binary, recorded in this Changelog

#### US-047: one integration binary for src-app
**Description:** As a maintainer, I want src-app's integration tests linked once so that its about 25 integration binaries become one.

**Priority:** P2
**Dependencies:** Blocked by US-046

**Acceptance Criteria:**
- [ ] Given `src-app/tests`, when the story is done, then `paneflow-app` has one integration binary whose root declares each former file as a module
- [ ] Given every script and workflow that names a merged `--test <target>` of `paneflow-app`, when the story is done, then it names the merged target and `scripts/check-workflows.sh` passes
- [ ] Given the merged binary, when `cargo nextest list` runs, then it lists the same tests as before
- [ ] Given a former file whose process global conflicts, when merged, then it stays its own binary, recorded in this Changelog

#### US-048: one integration binary for paneflow-host and paneflow-server
**Description:** As a maintainer, I want the host's and the server's integration tests linked once per crate so that their 33 binaries shrink to a few.

**Priority:** P2
**Dependencies:** Blocked by US-046

**Acceptance Criteria:**
- [ ] Given the 7 targets of `paneflow-host` and the 26 of `paneflow-server` (22 of whose files live in `crates/paneflow-host/tests`), when the story is done, then each crate has one integration binary, except `persistent_baseline`, which benchmarks and workflows invoke by name
- [ ] Given every script, benchmark and workflow that names a merged `--test <target>`, when the story is done, then it names the merged target and `scripts/check-workflows.sh` passes
- [ ] Given the merged binaries, when `cargo nextest list` runs, then they list the same tests as before
- [ ] Given `benchmarks/gates.sh`, when it runs after the merge, then it finds every test it invokes
- [ ] Given a former file whose process global conflicts with another, when merged, then it stays its own binary, recorded in this Changelog

#### US-049: debug info of the test build is decided by measurement
**Description:** As a maintainer on Windows, I want `debug = "line-tables-only"` measured for the dev profile so that 13.2 GB of PDB per build shrinks if backtraces stay useful.

**Priority:** P2
**Dependencies:** Blocked by US-044

**Acceptance Criteria:**
- [ ] Given `[profile.dev] debug = "line-tables-only"` in a scratch build, when measured as in US-044, then this Changelog records the PDB volume, the link time and the build time against the default
- [ ] Given a test that panics in that build, when it fails, then its backtrace names the file and line of each frame
- [ ] Given the full test build time falls by at least 10 % (A7), when measured, then the setting lands in the root `Cargo.toml`; otherwise this Changelog records the rejection

#### US-050: tree-sitter optimization in the dev profile is decided by measurement
**Description:** As a maintainer, I want `[profile.dev.package.tree-sitter] opt-level = 3` measured so that the grammar-heavy tests run faster if the build does not slow down.

**Priority:** P2
**Dependencies:** Blocked by US-044

**Acceptance Criteria:**
- [ ] Given the setting in a scratch build, when the diff and editor test modules run, then this Changelog records their summed duration and the incremental build time of `paneflow-app` against the default
- [ ] Given the summed duration falls by at least 20 % and the incremental build grows by at most 5 % (A7), when measured, then the setting lands next to the existing per-package overrides of the root `Cargo.toml`; otherwise this Changelog records the rejection
- [ ] Given the setting lands, when `benchmarks/editor.sh` runs, then the release metrics are unchanged

---

### EP-007: Native selection of the tests a change can affect

A command built in the repository runs only the tests whose executed lines a change touches, and falls back to wider sets wherever the map cannot answer.

**Definition of Done:** `cargo run -p paneflow-test-select -- run` selects and runs tests on Linux and Windows from a map built by the US-052 build (built locally for the proof); all ten seeded breaks of US-054 are caught; the median selected share of US-054 is recorded against the 10 % goal; AGENTS.md tells agents when to use the selector and that CI keeps the full suite.

#### US-051: spike: per-test coverage through nextest on Linux and Windows
**Description:** As the PRD owner, I want per-test coverage proven on both platforms before building the selector so that EP-007 rests on a method that works (A3).

**Priority:** P2
**Dependencies:** None

**Acceptance Criteria:**
- [ ] Given a nextest wrapper script that sets `LLVM_PROFILE_FILE` from `NEXTEST_BINARY_ID` and `NEXTEST_TEST_NAME`, when `cargo nextest run` runs an instrumented build (`-C instrument-coverage`) of two crates on Linux and on Windows MSVC, then each test writes its own profile file
- [ ] Given those profiles, when `llvm-profdata` and `llvm-cov export` from the `llvm-tools` component process them, then a script lists for each test the files and line ranges it executed, and this Changelog records the JSON fields used
- [ ] Given a full instrumented run in WSL Linux, the local stand-in for the US-052 job, when measured, then this Changelog records its duration, the raw profile volume and the reduced map size, and a run above 90 min or a map above 200 MB (A3) ends the spike with the method marked not viable
- [ ] Given a nextest filterset of 2,000 `test(=name)` terms, when passed to `cargo nextest run`, then this Changelog records whether it runs and how the selector must pass large sets

#### US-052: the coverage map is built nightly on main
**Description:** As an agent, I want a current coverage map for my platform available as a CI artifact so that the selector has data without a local instrumented run.

**Priority:** P2
**Dependencies:** Blocked by US-051

**Acceptance Criteria:**
- [ ] Given `crates/paneflow-test-select` (`publish = false`, never packaged), when `map build` runs over the profiles of an instrumented run, then it writes one map file holding its source commit, platform and, per source file, the line ranges each test executed
- [ ] Given a scheduled workflow on `main` for `linux-x86_64` and `windows-x86_64`, when it runs, then it uploads the map as an artifact, and the workflow has a timeout, pins every action to a SHA and passes `scripts/check-workflows.sh` and zizmor
- [ ] Given an instrumented test that fails during the map run, when the workflow ends, then the map still records the lines that test executed and the job reports the failure
- [ ] Given a run that produces no map, when it ends, then the previous artifact stays the latest and the job is red
- The workflow stays a deliverable, but its proof is local (Changelog 1.3): `scripts/check-workflows.sh` and zizmor on the workflow, its build commands run in WSL and on the Windows host, and the upload, failure and no-map behaviors read from the workflow; no criterion waits for a scheduled run.

#### US-053: the selector picks and runs the affected tests
**Description:** As an agent, I want `paneflow-test-select run` to run only the tests a change can affect so that my inner loop takes seconds for a local change.

**Priority:** P2
**Dependencies:** Blocked by US-052

**Acceptance Criteria:**
- [ ] Given a map at commit M and a worktree with changes, when `run` executes, then it diffs the worktree against M and selects every test whose executed line ranges overlap a changed old-side hunk of a Rust source file
- [ ] Given a changed or new Rust file the map does not cover on this platform (a `cfg` for another OS, a file added since M), when selecting, then every test of the crate that owns the file is selected
- [ ] Given a change to a file that is not Rust source (`Cargo.toml`, `Cargo.lock`, `build.rs`, a fixture, a `.toml`, `.lua` or query file read at runtime), when selecting, then the whole suite runs, except files listed as inert (`*.md`, `tasks/**`)
- [ ] Given no map for this platform, or a map whose commit is not an ancestor of HEAD, when `run` executes, then it prints why and runs the whole suite
- [ ] Given any selection, when it starts, then it prints the map's commit and age
- [ ] Given `select --dry-run`, when executed, then it prints the selected tests and each fallback's reason without running anything

#### US-054: selection is proven not to miss a seeded break
**Description:** As Arthur, I want the selector replayed against deliberate breaks so that a fast green run can be trusted (A4, A6).

**Priority:** P2
**Dependencies:** Blocked by US-053

**Acceptance Criteria:**
- [ ] Given 10 seeded breaks, each a one-line change in a different crate or src-app module that makes at least one test fail under the full suite, when the selector runs on each, then its selected set contains a failing test every time, and this Changelog records the ten breaks and selected counts
- [ ] Given a break whose failing test was not selected, when found, then the cause is fixed in the selector or the map before the story closes
- [ ] Given the ten changes, when their selected shares are computed, then this Changelog records the median against the 10 % goal and names the modules where selection stays wide
- [ ] Given a change to a non-Rust input of the suite, when the selector runs, then it runs the whole suite

#### US-055: agents use the selector in their inner loop
**Description:** As an agent working in Paneflow, I want AGENTS.md to tell me when to run the selector and when to run everything so that I wait less without skipping the full suite where it matters.

**Priority:** P2
**Dependencies:** Blocked by US-054

**Acceptance Criteria:**
- [ ] Given AGENTS.md's gates section, when the story is done, then it names `cargo run -p paneflow-test-select -- run` for the inner loop and `cargo nextest run --workspace --locked --profile ci` as what CI runs on every push
- [ ] Given AGENTS.md, when read, then it lists the cases where the selector already runs everything
- [ ] Given an agent about to push, when it follows AGENTS.md, then nothing tells it to skip CI's full suite

## Edge Cases & Error States

| # | Scenario | Trigger | Expected behavior |
|---|----------|---------|-------------------|
| 1 | A worklist row is stale when its story starts | Code moved since `042d16d6` | The implementer re-derives it from `file:line` and category, and counts it stale in this Changelog |
| 2 | A covering test does not assert the duplicated behavior | DUPLICATE row on reading | Row kept and recorded (EP-002) |
| 3 | A timing set to zero | Test or override passes 0 | Immediate deadline, no busy loop (US-033, US-035) |
| 4 | Map older than HEAD by many commits | Nightly map failed for days | The diff against the map's commit still counts every changed line, and the selector prints the map's age (US-053) |
| 5 | Selector run on macOS | No macOS map (D6) | Runs the whole suite and prints why (US-053) |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|------|-------------|--------|------------|
| A removal hides a real contract | Medium | High | A named covering test per row; rows kept when unsure; each commit lists every removed test |
| An iteration cut loses a race | Medium | High | Red run at the new count with the fix reverted (US-019, US-020) |
| A timing seam changes production behavior | Low | High | `Default` asserted against the literal values of `042d16d6`; no seam exposed in config, flags or a release environment |
| Coverage misses runtime inputs (fixtures, queries, Lua) | High | Medium | Non-Rust changes run everything (US-053); CI keeps the full suite |
| Merged binaries collide on process globals | Medium | Low | US-031 is a dependency of US-045; a conflicting file keeps its own binary |
| Host gates measure less than the in-process ones | Low | Medium | Same thresholds and cycle counts; an injected leak must fail (US-038) |
| The uncommitted docs and comment sweep lands while this PRD runs | High | Low | The PRD names those files' steps and sections, not lines |

## Non-Goals

- **Replacing nextest or adopting a third-party selector.** nextest stays; selection is native (Arthur, 2026-12-15).
- **Selection in CI.** Every push still runs the full suite on every leg.
- **Rewriting the about 470 app tests the audit timed but did not read for VACUOUS or DUPLICATE** (sidebar, usage, prompts, palettes, ipc_handler registry and others, listed at the end of `worklist-app-ui.md`). A later audit covers them.
- **Changing CI legs, runners or caches.** `tasks/prd-ci-hardening.md` owns them.
- **New latency budgets.** R2.3: none is added to a unit test; a moved budget goes to the perf gates only where its row says so.
- **Doctest coverage.** No workflow runs doctests, and their coverage needs nightly.
- **Splitting src-app into a library crate** to shrink the about 1 GB Windows PDB of the `paneflow` unit-test binary. US-044's numbers can inform a later decision.

## Files NOT to Modify

- `RULES.md`: R0.1; it also holds an uncommitted change of Arthur's.
- `scripts/wallclock-allowlist.txt`: lines may only be removed (R2.3).
- `vendor/**`, `crates/*/vendor/**`, `native/**`: upstream and generated sources.
- `benchmarks/*.json` baselines: changed only by `--set-baseline` on a clean tree, per AGENTS.md.
- The tests RULES.md names as a rule's enforcement: kept under their names (Constraints).
- The files of the uncommitted docs and comment sweep: a story that must touch one (AGENTS.md, CONTRIBUTING.md, a workflow, a hygiene script) waits until that change is committed, or edits on top of it without reverting any of its hunks.

## Open Questions

- A9: should Vibe's rejected sessions count as "older sessions hidden", which the label words as age, not rejection? The PRD aligns with Grok; Arthur can instead ask both readers to stop counting rejections.
[/PRD]
