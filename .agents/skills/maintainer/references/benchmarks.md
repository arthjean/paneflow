# Benchmarks

Run from the repository root. Keep raw results in `benchmarks/results/`.
Quote the measurement supporting a performance claim in the commit message
or pull request (R2.2, R6.4). Only commit the baselines the suites maintain.

| Suite | Test | Script | Baseline |
|---|---|---|---|
| terminal | `terminal::perf_bench::terminal_pipeline_benchmark` | `benchmarks/terminal.sh` / `.ps1` | `benchmarks/terminal.<os>-<arch>.json` |
| editor | `app::diff_dock::code::perf_bench::editor_pipeline_benchmark` | `benchmarks/editor.sh` / `.ps1` | `benchmarks/editor.<os>-<arch>.json` |
| tree | `app::files_sidebar::perf_bench::tree_pipeline_benchmark` | `benchmarks/tree.sh` / `.ps1` | `benchmarks/tree.<os>-<arch>.json` |
| startup | `startup_bench::startup_first_frame_benchmark` | `benchmarks/startup.sh` / `.ps1` | `benchmarks/startup.<os>-<arch>.json` |
| persistent | `persistent_session_baseline` in `crates/paneflow-host/tests/persistent_baseline.rs` | `benchmarks/persistent.sh` / `.ps1` | `benchmarks/persistent.<os>-<arch>.json` |
| server round trips | `round_trip::server_round_trip_benchmark` in the `paneflow-server` package's `workspace_view` test | `benchmarks/worker.sh` / `.ps1` | none, no budget |

Read each metric's `note` for its meaning and the suite source for the
scenario. The terminal, editor, and tree suites share
`src-app/src/bench_harness.rs`: the metric type, the JSON document, the
comparison table, and the single `#[global_allocator]` of `cfg(test)` builds,
which counts allocated bytes, allocation calls and live bytes.

## Running a suite

```bash
benchmarks/terminal.sh                 # or editor, tree, startup; .ps1 on Windows
benchmarks/editor.sh --help            # options and the environment variables the suites honor
benchmarks/terminal.sh --set-baseline  # also copies the result over the platform's baseline
```

- Use `PANEFLOW_BENCH_ALLOW_DEBUG=1` to override the shared harness's
  debug build check only while developing a suite.
- A suite compares only against its own platform's baseline (`<os>-<arch>` is
  Rust's `std::env::consts::OS` and `ARCH`) and never falls back to another
  one. Without a baseline it prints the table without its comparison columns.
- `--set-baseline` (`-SetBaseline`) refuses a dirty tracked tree, and the
  persistent suite also refuses untracked files. Commit the change, then
  record the baseline and commit it on top. The terminal, editor, and tree scripts
  also refuse a run whose `cpu_share` is below 0.90.
- A change that moves a metric updates its baseline in the same pull request.
- The non-ignored tests
  `bench_harness::tests::every_committed_baseline_is_clean_current_and_on_its_platform`
  and `every_committed_persistent_baseline_is_clean_current_and_on_its_platform`
  fail on a baseline from a dirty tree, of another schema, or recorded on
  another platform than its name says.
- Compare only runs from the same machine, profile, grid sizes and seed. Treat
  a timing change under 5 % as noise unless the allocation columns, which are
  deterministic, moved with it. A run that prints `PANEFLOW_BENCH_WARNING` got
  less than 90 % of a core and is not a comparison. `PANEFLOW_BENCH_SKIP_IDLE=1`
  skips the terminal suite's idle probes.
- In the table, `Change` reads `-50.0% (2.00x)` for a cost that halved, and
  `Alloc/iter` is exact.
- The startup suite launches the release binary with the trace of
  `src-app/src/startup_trace.rs` on a seeded `PANEFLOW_HOME`, and needs
  `PANEFLOW_BENCH_EXE` (the scripts set it). Each trace mark is a metric, so a
  new mark adds a metric. The suite seeds the four home files (`session.json`,
  `paneflow.json`, `window-state.json`, `telemetry_id`) before its first
  launch. Seed the same files for a manual measurement.
- `tree_memory_probe` (ignored, same file as the editor suite) fails when
  `MAX_HIGHLIGHT_BYTES` or `MAX_MARKDOWN_HIGHLIGHT_BYTES` lets a file at its
  cap hold 128 MiB of tree-sitter tree or more:
  `cargo test --release --locked -p paneflow-app --bin paneflow app::diff_dock::code::perf_bench::tree_memory_probe -- --ignored --exact --nocapture`.
- `layout::render::tests::editor_scroll_frame_by_pane_count`
  (`cargo test --locked -p paneflow-app --release -- --ignored layout::render`) compares
  scroll frames with 0, 2 and 6 terminal panes. It runs on `NoopTextSystem`,
  so its numbers compare configurations and never bound a real frame.

## Persistent sessions

Run `benchmarks/persistent.sh` or `benchmarks/persistent.ps1`. The
`paneflow-server` package owns the test target in `crates/paneflow-host/tests/`.
The scripts supply the fixtures and explicitly select ignored measurements.
See [persistent qualification](../../../../.claude/skills/release/references/persistent-qualification.md)
for workloads, options, and thresholds. Keep the result even if the run fails.
Record the server and desktop measurements from the same build and profile.
Old results for separate host and worker processes describe that topology.
The independent worker replacement scenario is `pending` with the integrated
server.

## Work counters

Read the integrated server's counters through `server.status`. The server
answers independently of the GPUI thread. For desktop counters, call
`client.list` with `{"performs": "counters"}`, match the `pid` to the launched
desktop, and call `client.perform` with its `client_id` and the `counters`
action. `crates/paneflow-host/src/work_counters.rs` holds the
vocabulary and the reader: a missing counter reads `pending`, never 0, and a
changed `process_identity` invalidates a window instead of producing a delta.
`host.status` also reports each live session's terminal memory under
`resources.sessions[]`. Budget against `memory.resident_bytes`.

See [performance gates](performance-gates.md) for budgets and A/B comparisons
and [desktop tests](desktop-testing.md) for the Linux display setup.
