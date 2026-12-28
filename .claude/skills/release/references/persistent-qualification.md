# Persistent-path qualification runbook

This runbook freezes what a qualification of the persistent session path
exercises, on which candidate, with which inputs, and what counts as evidence.
It is the platform-neutral half; the per-OS qualification epics execute it on
native machines and produce the reports. Nothing here depends on a developer
machine: every input is a tracked script, a tracked fixture, or a documented
environment requirement.

## Candidate identity

One candidate is one commit SHA plus one artifact manifest. Produce the
manifest with the tracked script after building the release artifacts:

```bash
cargo build --release --locked -p paneflow-app -p paneflow-server
scripts/candidate-manifest.sh                      # writes target/candidate-<sha12>-<target>.json
```

```powershell
cargo build --release --locked -p paneflow-app -p paneflow-server
scripts/candidate-manifest.ps1
```

Both scripts read the binaries from `target/` under the repository root, so
build with `CARGO_TARGET_DIR` unset (see
[Environment requirements](#environment-requirements)).

The manifest records `candidate_sha`, `dirty`, the target triple, and the
SHA-256 and size of each artifact:

| Key | Artifact | Location |
|---|---|---|
| `desktop` | `paneflow` | `target/release/` (or `target/<target>/release/`) |
| `host` | `paneflow-server` | same directory as the desktop |
| `fixture` | `paneflow-session-fixture` (optional: a missing fixture does not fail `preflight`) | same directory as the desktop |
| `helper.paneflow-shim`, `helper.paneflow-ai-hook` | embedded helpers | `target/embed-build/<target>/release-min/` |
| `engine.manifest`, `engine.<archive>` | libghostty pin and the prebuilt archives | `native/libghostty/manifest.toml`, `native/libghostty/prebuilt/<target>/lib/` |
| `conpty.manifest`, `conpty.dll`, `conpty.openconsole` | bundled ConPTY: the manifest is required on every target, the DLL and `OpenConsole.exe` on Windows targets only | `native/conpty/manifest.json`, `native/conpty/prebuilt/<target>/` |

`preflight` is `fail` when a required artifact is missing or, on Unix, when a
binary is not executable, and the script exits nonzero. Qualification never
starts on a `fail` manifest or on a `dirty: true` manifest. Package
preparation enforces the same placement rules on the existing routes of
`.github/workflows/release.yml` and the per-platform workflows it calls: the
Linux package smokes require an executable `paneflow-server` next to the
installed desktop with a matching `--version`, the
`Validate Windows helper packaging set` step of
`.github/workflows/release-windows.yml` requires every embedded helper to
match the WiX `HelperBinaries` entries, and the Windows MSI smoke exercises the
silent install and the update relay. At runtime the desktop's update preflight
refuses to stop a retained host when the replacement or a helper is missing
(`replacement_preflight_and_wrong_home_never_stop_live_sessions` in
`crates/paneflow-host/src/bootstrap.rs` and
`an_update_preflight_defers_a_missing_replacement_and_counts_the_host_sessions`
in `src-app/src/app/quit_dialog.rs`).

All implementation stories of the persistent-session PRD must have completed
review before an OS qualification starts. A candidate produced from a branch
still under review is a rehearsal, not evidence.

## Candidate change during qualification

A change to the candidate after evidence has been collected records the
boundaries it touched and invalidates the evidence that depends on them:

| Changed boundary | Files | Invalidated evidence |
|---|---|---|
| Session lifecycle, ownership, persistence | `crates/paneflow-host/src/{host,runtime,process,persistence,manifest,cold_text,viewport_scan,tail,stream}.rs`, `crates/paneflow-host/src/host/` | Every cell on every OS |
| IPC protocol or framing | `crates/paneflow-host/src/{protocol,server,client,control}.rs`, `crates/paneflow-ipc-client/` | The D-cells and the Linux host checks |
| Terminal engine pin or PTY adapter | `native/libghostty/`, `native/conpty/`, `crates/paneflow-host/src/pty.rs`, `crates/paneflow-host/src/pty/`, `vendor/portable-pty/` | Every cell on the affected OS |
| Worker projection | `crates/paneflow-serve/` | D-02 and D-03 on every OS |
| Desktop entry points | `src-app/src/terminal/host_link.rs`, `src-app/src/app/{hosted_sessions,quit_dialog,close_policy,bootstrap}.rs`, `src-app/src/app/event_handlers/` | The D-cells on every OS |
| Packaging or update relay | `packaging/`, `src-app/src/app/bootstrap.rs`, `src-app/src/app/self_update_flow.rs`, `src-app/src/app/ipc_handler/` | Package preparation and upgrade cells on the affected OS |
| Scripts, fixtures, tests only | `scripts/`, `crates/paneflow-host/src/bin/`, `crates/paneflow-host/tests/` | Nothing |

A change confined to `#[cfg(test)]` code in a file of this table invalidates
nothing when two candidate manifests (`scripts/candidate-manifest.sh`), built
for the same target before and after the change, record the same SHA-256 for
the desktop, the host, the fixture, every helper, and every engine archive.
A differing hash, or a manifest pair that cannot be compared, applies the
file's row. The report names both manifests and the commits between them.

Shared lifecycle, IPC, or engine changes therefore require renewed core
evidence on all four shipping triples, not only on the OS where the
change was noticed. The rerun records the new `candidate_sha`; earlier
artifacts stay archived under their own SHA and are not merged.

## Platform matrix

| Cell | OS | Architecture | Package route | Required |
|---|---|---|---|---|
| WIN10 | Windows 10 x64 | x86_64 | MSI | no: assumed equivalent to WIN11 and recorded as untested in the report |
| WIN11 | Windows 11 x64 | x86_64 | MSI | yes |
| LIN-X64 | Fedora x86_64 natively (GNOME Wayland, and X11 through XWayland); Ubuntu, Debian, Arch, and openSUSE as host-only containers | x86_64 | tarball built like `release.yml` (ubuntu-22.04) | yes; per-distribution Wayland and X11 smokes and a native Xorg session are recorded `unavailable` |
| LIN-ARM64 | Linux aarch64 | aarch64 | none exercised | yes, through the native `Linux aarch64` job of `run_tests.yml` (clippy, workspace tests, release build) at the candidate SHA; render smoke is recorded `unavailable` |
| MAC-ARM | macOS Apple Silicon | aarch64 | DMG/app bundle | yes |
| MAC-X64 | macOS Intel | x86_64 | none | no: not a shipping target. `src-app/build.rs` refuses to build for macOS on any architecture but aarch64, and `native/libghostty/manifest.toml` pins no `x86_64-apple-darwin` archive; recorded as `unavailable`, never as passed |

Every required cell has an explicit result at the candidate SHA. A skipped
required cell is a release blocker (NFR-14).

## Environment requirements

- The tracked toolchain from `rust-toolchain.toml`; a release build of
  `paneflow-app` and `paneflow-server` (`cargo build --release --locked`).
- `CARGO_TARGET_DIR` unset, so Cargo builds into `target/` under the
  repository root, where `scripts/candidate-manifest.sh` and `.ps1` read the
  binaries. With the variable set, the manifest misses them or picks up stale
  copies left in `target/`.
- The libghostty archives fetched by `scripts/fetch-libghostty.sh` or `.ps1`.
- An isolated `PANEFLOW_HOME`, never the operator's real home.
- A graphical session for the native desktop cells; Wayland and X11 are
  separate cells on Linux.
- Windows: the bundled ConPTY from `native/conpty/manifest.json` must be the
  one the host loads; the run records the loaded module path, version, and
  SHA-256, taken from the `OpenConsole.exe` command line of a live session and
  the files under `%USERPROFILE%\.paneflow\cache\conpty\<version>\<target>\`
  (`host.status` does not report it).
- Linux: the socket directory (`XDG_RUNTIME_DIR`, else `TMPDIR`, else
  `/tmp`) must keep the host endpoint path short: it has no length check of
  its own, and binding it is left to the kernel's `sun_path` limit, 108 bytes
  on Linux.

## Automated checks

`cargo nextest run --workspace --locked --profile ci` covers the session
lifecycle, faults, and recovery; the [coverage ledger](#coverage-ledger) maps
each requirement to its tests. The fixtures are modes of
`paneflow-session-fixture`
(`crates/paneflow-host/src/bin/paneflow-session-fixture.rs`).

### Linux host lifecycle checks

`scripts/qualify-linux-host.sh` drives the packaged `paneflow-server` (and the
desktop's `paneflow host` verbs when the desktop loads) through the Unix
ownership cases on any distribution, in a private home and socket directory,
and writes one tab-separated ledger row per check: L02 socket mode, L03
process groups, L04 owner lock, L05 occupied endpoint, L06 a descendant that
holds the PTY after its root exits, L07 SIGSTOP/SIGCONT during output, L08
missing runtime libraries, L09 a read-only sessions directory, L10 host
SIGKILL then restart (lost state, no launch), L11 a corrupt manifest, L12 an
explicit restart, L13 detached `paneflow host start` and `server stop`, L14 no
surviving fixture. It exits nonzero when a check fails. L09 needs a non-root
user.

```bash
scripts/qualify-linux-host.sh --app <extracted paneflow.app> \
  --fixture target/release/paneflow-session-fixture \
  --out <evidence dir>/ledger.tsv --route "<distribution and install route>"
```

Each distribution runs it twice: in the bare image, where the desktop cannot
load and L08 proves the missing-library path leaves the host untouched, and
again after installing the runtime libraries the `.deb` and `.rpm` declare in
`src-app/Cargo.toml`.

### macOS on the hosted runner

The `MAC-ARM` cell is qualified on the hosted `macos-15` runner, an Apple
Silicon virtual machine with a console graphical session. Two runs at the
candidate SHA make the evidence. `run_tests.yml` takes no inputs and runs the
head of the ref it is given, so the first command qualifies the candidate only
while the candidate is the head of `main`:

```bash
gh workflow run run_tests.yml --ref main
gh workflow run macos_qualification_package.yml -f candidate_ref=<sha>
```

The first forces every leg, including `macOS aarch64 smoke build` (fmt,
clippy, workspace tests), `macOS aarch64 release build` and `macOS aarch64
render smoke (visual)`. The second builds the qualification package described in
[macos-rental.md](macos-rental.md#package-contents),
extracts it on the same runner, and runs `scripts/qualify-macos-preflight.sh`
from it, without Cargo. The job fails when M07, M12, M13, or M14 does not
pass. M04 fails on this VM, because `system_profiler` reports no Metal support
there, while M13 renders the desktop window under GPUI and captures it; the
report records both as observed.

The job summary carries the package SHA-256, the preflight exit code, and the
preflight ledger. The artifact `<package>-evidence` holds the preflight
directory with its screenshot for 30 days; the report cites that artifact.

An interactive manual smoke on a physical Mac is recorded `unavailable`.
Renting a physical Mac to fill that cell is optional and follows
[macos-rental.md](macos-rental.md).

## Report

The per-OS report gives the OS edition and build, architecture, package
identity and installed paths, the candidate manifest, screenshots or
recordings for the interactive cells, and one row per cell of the matrix above
with `pass`, `fail`, `unavailable`, or `pending` and a reason. The report goes
in the commit message or pull request (RULES.md R6.4).

## Platform flush contract

Metadata, critical, and final revisions leave the PTY path through the
persistence writer thread (`crates/paneflow-host/src/persistence.rs`). The
guarantees differ by failure mode and the report states which one each cell
exercised:

- Process crash of the host: every revision is written to a unique temporary
  file and renamed over the manifest, so a reader sees either the previous or
  the new complete revision on every OS (`write_atomically_with` in
  `crates/paneflow-host/src/manifest.rs`).
- Power loss or OS crash: critical and final revisions call `sync_all`
  (`fsync` on Unix, `FlushFileBuffers` on Windows) on the temporary file
  before the rename, and on Unix the parent directory is synced after the
  rename. Metadata revisions are not synced; they are reconstructed from the
  next observation.
- Denied rename on Windows (antivirus or indexer holding the target): the
  rename is retried five times over 100 ms before the revision is reported as
  a storage failure. Only a final revision is then kept and retried every 5 s;
  a failed critical or metadata revision is reported and not retried.

## Native UI exercise cells

These are executed by hand on each OS cell with the release desktop and
recorded with a screenshot or recording. They cover the desktop lifecycle and
recovery actions.

| Cell | Action | Expected |
|---|---|---|
| D-01 | Close the desktop with Keep sessions running, kill the host process, reopen the saved layout | Every pane shows the lost state with Restart; no shell launched; fixture PIDs unchanged or provably absent |
| D-02 | Kill the worker while 10 fixtures run, let it restart, then type in a focused pane | Child identities and generations unchanged; the next input echoes once |
| D-03 | Replace the worker binary with the candidate build while sessions run | Same as D-02 through the build-replacement route |
| D-04 | Quit with Keep sessions running, create one more session with `paneflow-server session create`, reopen Paneflow | The restored panes reattach; the extra session, which no view holds, is stopped and `paneflow-server session list` no longer shows it |
| D-05 | Close a pane restored onto a lost record (the D-01 state) | The pane closes at once without a "may still be running" toast; `paneflow-server session list` no longer shows the record |
| D-06 | Let a fixture exit with code 0 and with code 3, with and without prior input, in a tiled pane, a floating pane, and the diff dock | Passive final view on every surface; no auto-close; explicit close removes it |
| D-07 | Reopen a saved layout whose session ended while Paneflow was closed | Bounded final text opens read-only in the pane; evicted text is reported as unavailable |
| D-08 | Close a pane whose agent is working by shortcut, then a tab, then a workspace | Each closes at once without a dialog; `Cmd/Ctrl+Shift+T` within 5 s reattaches the pane or tab with its agent still running; afterwards `paneflow-server session list` shows none of the closed sessions |
| D-09 | Stop everything and quit while one fixture ignores termination (`blocked-stdin` plus a held descendant) | Desktop stays open with the unresolved identity, Retry stopping, Keep running and quit, Cancel |
| D-10 | Stop everything and quit with the host data directory made read-only | Confirmed exits and unconfirmed durability are reported separately; Quit anyway exits only the desktop |
| D-11 | Force-terminate the desktop process while 10 fixtures run, then reopen the saved layout | Fixture PIDs and generations unchanged; every pane reattaches without a create or restart RPC |

## Coverage ledger

Automated cases are named by their test function. Platform evidence names the
matrix cell or the D-cell. Missing coverage is a release blocker, not an
inferred pass.

The idle-control test idles for 3 s on a 500 ms idle slice by default and
runs in every test pass. With `PANEFLOW_TEST_IDLE_SECS` set it idles that
long on the shipped 30 s slice instead: its 61 s, 300 s, and 1,800 s runs are
the same test:

```bash
PANEFLOW_TEST_IDLE_SECS=61 cargo nextest run --locked -p paneflow-host --lib -E 'test(=server::tests::a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once)'
PANEFLOW_TEST_IDLE_SECS=300 cargo nextest run --locked -p paneflow-host --lib -E 'test(=server::tests::a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once)'
PANEFLOW_TEST_IDLE_SECS=1800 cargo nextest run --locked -p paneflow-host --lib -E 'test(=server::tests::a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once)'
```

```powershell
$env:PANEFLOW_TEST_IDLE_SECS = "61"; cargo nextest run --locked -p paneflow-host --lib -E 'test(=server::tests::a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once)'
$env:PANEFLOW_TEST_IDLE_SECS = "300"; cargo nextest run --locked -p paneflow-host --lib -E 'test(=server::tests::a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once)'
$env:PANEFLOW_TEST_IDLE_SECS = "1800"; cargo nextest run --locked -p paneflow-host --lib -E 'test(=server::tests::a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once)'
Remove-Item Env:PANEFLOW_TEST_IDLE_SECS
```

### Audit findings

| Finding | Automated cases | Platform evidence |
|---|---|---|
| A01 | `replacement_preflight_and_wrong_home_never_stop_live_sessions`, `a_client_from_another_release_attaches_when_protocol_and_engine_agree`, `an_update_preflight_defers_a_missing_replacement_and_counts_the_host_sessions` | upgrade cells, D-03 |
| A02 | `end_states_carry_their_exit_and_restartability` | D-01 |
| A03 | `a_natural_exit_keeps_a_cold_record_releases_the_runtime_and_removal_drops_the_text`, `records_past_their_retention_release_their_cold_text_under_an_injected_clock` | none required |
| A04 | `a_follower_resumes_after_the_checkpoint_survives_idle_keepalives_and_sees_the_exit` | none required |
| A05 | `a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once` at 61 s, 300 s, and 1,800 s, `a_connection_lost_before_the_input_ack_reports_unknown_delivery_without_a_resend` | none required |
| A06 | `metadata_revisions_coalesce_to_the_latest_and_a_critical_barrier_completes`, `an_older_revision_queued_behind_a_newer_one_never_regresses_the_file`, `a_metadata_write_starts_within_the_flush_bound`, `metadata_admission_respects_the_byte_budget_and_reservations` | none required |
| A07 | `a_stop_of_generation_one_never_writes_exited_into_generation_two`, `a_stop_racing_a_natural_exit_settles_on_a_single_confirmed_exit` | none required |
| A08 | `a_restart_whose_persist_fails_restores_the_prior_record_without_a_stranded_start`, `concurrent_restarts_of_one_generation_commit_at_most_one_new_generation` | D-10 |
| A09 | `a_startup_deadline_then_cancellation_retains_the_late_child`, `a_cancelled_launch_terminates_the_late_child_instead_of_publishing_it`, `h02_a_requester_that_disconnects_mid_create_leaves_the_host_owning_the_child` | none required |
| A10 | `a_delayed_seed_write_never_recreates_a_removed_session_directory`, `a_revision_queued_before_removal_cannot_resurrect_the_record`, `a_duplicate_hook_retries_failed_seed_persistence_without_another_notification` | none required |
| A11 | `a_child_wait_failure_stays_unverified_without_a_fabricated_exit`, `an_unverifiable_pid_stays_non_resumable_and_is_never_signaled` | process-safety cells |
| A12 | `every_retained_end_state_restores_without_creating_a_process`, `restoration_and_stale_restart_do_not_launch_through_host_ipc`, `a_requested_session_id_is_created_once_and_never_silently_replaced` | D-01, D-07 |
| A13 | `a_stop_all_outcome_separates_unresolved_ownership_from_durability_failures`, `shutdown_keeps_unsaved_final_state_owned_until_retry_succeeds`, `a_forced_shutdown_with_unresolved_ownership_keeps_the_host_serving` | D-09, D-10 |
| A14 | `a_stopped_session_leaves_no_record_behind` | D-08 |
| A15 | `every_ended_record_no_view_holds_is_forgotten_whoever_owns_it`, `a_live_orphan_is_stopped_only_by_the_sweep_that_follows_a_restore` | D-04, D-05 |
| A16 | `natural_exit_retains_the_final_view_on_every_branch`, `an_exit_without_output_ends_the_follower_and_leaves_an_empty_completed_text` | D-06 |
| A17 | `a_scan_waiting_to_persist_cannot_overwrite_a_restarted_generation`, `a_scan_waiting_to_persist_cannot_recreate_a_removed_record`; cancellation markers were removed with screen detection, so no marker case remains | none required |
| A18 | `h01_root_exit_and_pty_hangup_do_not_prove_descendant_exit`, `descendants_remain_recoverable_after_the_parent_exits`, `a_held_open_descendant_bounds_the_final_drain_and_marks_the_output_incomplete`, `a_descendant_started_just_before_the_root_exits_stays_owned_until_the_stop` (Linux and macOS) | D-09, Linux L06 |

### Functional requirements

| FR | Automated cases | Platform evidence |
|---|---|---|
| FR-01 | `a_requested_session_id_is_created_once_and_never_silently_replaced`, `concurrent_restarts_of_one_generation_commit_at_most_one_new_generation`, `session_remove_refuses_a_live_session_and_deletes_an_ended_manifest` | none required |
| FR-02 | `h02_a_requester_that_disconnects_mid_create_leaves_the_host_owning_the_child`, `replacement_preflight_and_wrong_home_never_stop_live_sessions`, `repeated_disconnects_deliver_each_input_once_and_release_every_connection_thread` | D-01, D-02, D-11 |
| FR-03 | `a_session_runs_a_shell_answers_input_and_checkpoints_atomically`, `a_checkpoint_survives_a_partial_escape_sequence`, `output_before_the_tail_is_reported_as_evicted_not_fabricated` | none required |
| FR-04 | `a_stop_of_generation_one_never_writes_exited_into_generation_two`, `an_ungated_agent_event_from_a_previous_generation_is_refused` | none required |
| FR-05 | `a_child_wait_failure_stays_unverified_without_a_fabricated_exit`, `a_new_host_instance_marks_inherited_running_records_lost_and_never_signals_them`, `a_record_owned_by_a_previous_host_reconnects_as_host_replaced` | D-01 |
| FR-06 | `a_forced_shutdown_with_unresolved_ownership_keeps_the_host_serving`, `a_stop_all_outcome_separates_unresolved_ownership_from_durability_failures` | D-09 |
| FR-07 | `a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once` at 61 s, 300 s, and 1,800 s, `a_connection_lost_before_the_input_ack_reports_unknown_delivery_without_a_resend` | none required |
| FR-08 | `a_metadata_write_starts_within_the_flush_bound`, `a_stalled_exclusive_job_times_out_the_waiter_without_losing_the_queue`, `parallel_hook_commits_publish_in_revision_order_before_returning_acknowledgements` | none required |
| FR-09 | `a_natural_exit_keeps_a_cold_record_releases_the_runtime_and_removal_drops_the_text`, `final_text_keeps_its_tail_on_a_char_boundary`, `eviction_drops_the_oldest_final_output_first_and_keeps_identities` | D-06, D-07 |
| FR-10 | `the_allocation_never_exceeds_the_physical_budget_while_filling`, `a_child_that_stops_reading_its_input_never_starves_the_control_path`, `checkpoint_staging_admits_two_captures_and_the_third_waits_for_a_release`, `streaming_followers_leave_reserved_slots_for_control_requests`, `an_output_flood_reaches_every_follower_and_a_paused_follower_never_stalls_control`, `metadata_admission_respects_the_byte_budget_and_reservations` | none required |
| FR-11 | `a_session_finished_yesterday_is_forgotten_and_a_fresh_one_is_kept`, `a_session_the_machine_rebooted_under_is_kept_for_a_month`, `a_live_session_is_never_forgotten_however_old_it_is` | none required |
| FR-12 | `cargo nextest run --workspace --locked --profile ci` on all four triples in `run_tests.yml` | every matrix cell |
| FR-13 | `a_new_host_instance_marks_inherited_running_records_lost_and_never_signals_them`, `an_explicit_restart_starts_a_new_generation_as_an_ordinary_shell` | D-01 |
| FR-14 | `host_status_reports_queue_capacities_and_reserved_control_slots`, `a_stop_all_outcome_separates_unresolved_ownership_from_durability_failures` | none required |
| FR-15 | `every_retained_end_state_restores_without_creating_a_process`, `restoration_and_stale_restart_do_not_launch_through_host_ipc` | D-01, D-04, D-07 |
| FR-16 | `every_ended_record_no_view_holds_is_forgotten_whoever_owns_it`, `a_live_orphan_is_stopped_only_by_the_sweep_that_follows_a_restore` | D-04, D-05 |
| FR-17 | `a_stopped_session_leaves_no_record_behind`, `an_update_restart_never_pretends_sessions_can_be_kept`, `shutdown_keeps_unsaved_final_state_owned_until_retry_succeeds` | D-08, D-09, D-10 |

### Non-functional requirements

| NFR | Automated cases | Platform evidence |
|---|---|---|
| NFR-02 | `a_follower_resumes_after_the_checkpoint_survives_idle_keepalives_and_sees_the_exit` | none required |
| NFR-04 | `a_natural_exit_keeps_a_cold_record_releases_the_runtime_and_removal_drops_the_text` | none required |
| NFR-06 | `a_staged_checkpoint_releases_its_admission_when_dropped`, `an_oversized_control_frame_is_rejected_without_buffering_it` | none required |
| NFR-07 | `a_metadata_write_starts_within_the_flush_bound`, `a_stalled_exclusive_job_times_out_the_waiter_without_losing_the_queue`, `a_failed_final_revision_is_retained_and_retried_after_storage_recovers`, `metadata_admission_respects_the_byte_budget_and_reservations` | D-10 |
| NFR-10 | `shutdown_deadline_is_shared_by_stalled_stops_and_keeps_inspection_responsive`, `a_startup_deadline_then_cancellation_retains_the_late_child`, `a_held_open_descendant_bounds_the_final_drain_and_marks_the_output_incomplete` | D-09 |
| NFR-11 | `concurrent_restarts_of_one_generation_commit_at_most_one_new_generation`, `a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once` at 61 s, 300 s, and 1,800 s | D-02, D-03 |
| NFR-13 | `an_oversized_control_frame_is_rejected_without_buffering_it`, `the_named_pipe_acl_has_no_world_or_authenticated_user_grant`, `the_unix_socket_is_owner_read_write_only`, `a_served_endpoint_is_never_taken_over_while_a_stale_one_is_reclaimed`, `an_unverifiable_pid_stays_non_resumable_and_is_never_signaled` | process-safety cells, Linux L02, L05 |
| NFR-14 | this ledger | one row per required cell in each report |
| NFR-15 | `every_retained_end_state_restores_without_creating_a_process`, `a_stop_all_outcome_separates_unresolved_ownership_from_durability_failures`, `a_live_orphan_is_stopped_only_by_the_sweep_that_follows_a_restore` | D-01, D-04, D-09 |

### Unhappy paths

| Path | Automated cases | Platform evidence |
|---|---|---|
| 1 Empty home | `the_host_assigns_durable_ids_persists_manifests_and_stops_owned_processes` | first-launch cell |
| 2 Launch still pending | `a_create_queued_behind_eight_stuck_launches_is_refused_at_its_admission_deadline`, `a_startup_deadline_then_cancellation_retains_the_late_child` | none required |
| 3 Host compatibility mismatch | `an_incompatible_or_missing_handshake_is_refused_before_any_effect`, `a_client_from_another_release_attaches_when_protocol_and_engine_agree` | upgrade cells |
| 4 Replacement unavailable | `replacement_preflight_and_wrong_home_never_stop_live_sessions`, `an_update_preflight_defers_a_missing_replacement_and_counts_the_host_sessions` | upgrade cells |
| 5 Restart persistence failure | `a_restart_whose_persist_fails_restores_the_prior_record_without_a_stranded_start` | D-10 |
| 6 Ambiguous input delivery | `a_connection_lost_before_the_input_ack_reports_unknown_delivery_without_a_resend` | none required |
| 7 Idle control | `a_control_connection_idle_for_over_a_minute_still_delivers_the_first_key_once` at 61 s, 300 s, and 1,800 s | none required |
| 8 Slow output client | `an_output_flood_reaches_every_follower_and_a_paused_follower_never_stalls_control` | none required |
| 9 Output eviction | `output_before_the_tail_is_reported_as_evicted_not_fabricated` | none required |
| 10 Stop cannot be confirmed | `a_child_wait_failure_stays_unverified_without_a_fabricated_exit`, `a_forced_shutdown_with_unresolved_ownership_keeps_the_host_serving` | D-09 |
| 11 Child exits before EOF | `natural_exit_drains_the_final_output_before_the_stream_ends`, `a_held_open_descendant_bounds_the_final_drain_and_marks_the_output_incomplete` | none required |
| 12 Old callback/write | `a_scan_waiting_to_persist_cannot_overwrite_a_restarted_generation`, `an_older_revision_queued_behind_a_newer_one_never_regresses_the_file` | none required |
| 13 Host dies | `a_new_host_instance_marks_inherited_running_records_lost_and_never_signals_them`, `every_retained_end_state_restores_without_creating_a_process` | D-01 |
| 14 Cold text unavailable | `a_lost_data_directory_reports_unavailable_text_without_blocking_retirement`, `a_missing_data_directory_refuses_the_write_instead_of_recreating_it` | D-07 |
| 15 Over limit | `an_oversized_control_frame_is_rejected_without_buffering_it`, `oversized_terminal_dimensions_are_refused_before_reaching_the_engine`, `a_create_queued_behind_eight_stuck_launches_is_refused_at_its_admission_deadline`, `accepted_hook_frames_fit_the_reload_limit_and_oversized_events_never_commit` | none required |
| 16 Concurrent create/restart/remove | `concurrent_restarts_of_one_generation_commit_at_most_one_new_generation`, `a_requested_session_id_is_created_once_and_never_silently_replaced` | none required |
| 17 Permission revoked | `a_failed_final_revision_is_retained_and_retried_after_storage_recovers`, `a_lost_data_directory_reports_unavailable_text_without_blocking_retirement` | D-10 |
| 18 Close of a busy agent | `a_stopped_session_leaves_no_record_behind` | D-08 |
| 19 Hosted macOS runner unavailable | none; the qualification stays incomplete and is recorded in the macOS report | MAC cells |
| 20 Runtime panic | `a_panicked_runtime_keeps_ownership_until_a_stop_confirms_the_exit`, `a_runtime_panic_keeps_the_child_owned_until_an_explicit_stop_confirms_its_exit` | none required |
| 21 Restore absent/ended session | `every_retained_end_state_restores_without_creating_a_process`, `end_states_carry_their_exit_and_restartability` | D-07 |
| 22 Stop-all is incomplete | `a_stop_all_outcome_separates_unresolved_ownership_from_durability_failures`, `shutdown_keeps_unsaved_final_state_owned_until_retry_succeeds` | D-09, D-10 |
| 23 Session no view holds | `every_ended_record_no_view_holds_is_forgotten_whoever_owns_it`, `a_live_orphan_is_stopped_only_by_the_sweep_that_follows_a_restore` | D-04, D-05 |
| 24 Lost record closed | `every_ended_record_no_view_holds_is_forgotten_whoever_owns_it` | D-05 |
| 25 Natural exit | `natural_exit_retains_the_final_view_on_every_branch`, `a_natural_exit_keeps_a_cold_record_releases_the_runtime_and_removal_drops_the_text` | D-06 |
| 26 Worker restarts | `a_host_restart_marks_a_busy_record_stale_instead_of_idle`, `revisioned_host_snapshots_recover_a_lost_event_and_reject_queued_older_events` | D-02, D-03 |
| 27 Detached list fails | `an_unreadable_record_is_skipped_and_the_rest_of_the_listing_survives` | none required |
| 28 Occupied endpoint | `a_served_endpoint_is_never_taken_over_while_a_stale_one_is_reclaimed` | Linux L05 |

## Agent Runtime System integration

The worker (`crates/paneflow-serve`) is the Agent Runtime System's consumer of
host state. Its tracker is not edited by this qualification. The contract both
sides already share is the one qualified here: every host snapshot, agent
event, and viewport scan carries the session generation and a revision; the
host refuses an agent event from a generation the session has left
(`an_ungated_agent_event_from_a_previous_generation_is_refused`), and the
worker refuses older revisions and generations and rebuilds its projection
from the accepted state
(`revisioned_host_snapshots_recover_a_lost_event_and_reject_queued_older_events`,
`an_older_generation_snapshot_cannot_roll_back_a_current_worker_row`). Desktop, host,
worker, and the packaged update routes report identity and uncertainty through
the same `SessionLifecycle` and reconnection states, so the D-02 and D-03
cells are mandatory candidate evidence, not a
separate PRD's certification.
