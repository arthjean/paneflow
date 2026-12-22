# Performance gates

The `perf_gates` job of `run_tests.yml` turns work counters and allocation
columns into budgets that block a pull request. Reproduce it locally on Linux:

```bash
benchmarks/gates.sh                           # needs Xvfb, xdotool and Mesa lavapipe; XVFB=<path> overrides the Xvfb binary
benchmarks/gates.sh --refresh-alloc-baselines # rewrites benchmarks/{terminal,editor}-alloc.linux-x86_64.json; refused from a dirty tree
```

- Every budget is a constant in
  `crates/paneflow-host/tests/persistent_baseline/gates.rs`, with its unit,
  scenario and margin. Never raise one to make a run pass (R0.2).
- The allocation columns of every terminal and editor metric must match the
  committed Linux baselines within 1 % either way: a drop of more than 1 %
  fails too, and the fix is to refresh the baseline in the same pull request.
- A missing measurement fails its budget. Check for a dead fixture, a
  `pending` counter, a restart during sampling, or a desktop that failed to start.
- A failure prints `counter | measured | budget | excess | scenario` and the
  command that reproduces it. The report is `target/perf-gates/perf-gates.json`,
  uploaded as the `perf-gates` artifact.
- The script uses the `gates` profile. To isolate a build, follow the
  [project conventions](../../../../AGENTS.md#project-conventions).

## Real-time A/B

```bash
benchmarks/ab.sh <base-commit> <head-commit>   # or benchmarks/ab.ps1 <base> <head>
```

The script builds both commits in detached worktrees outside the repository
and copies the untracked native archives. It refuses a dirty tree when either
commit resolves to `HEAD`. By default, it runs 10 rounds in base, head, head,
base order for the terminal, editor, and active server.

The script compares the base against itself (A/A) to check stability.
A median that moves by more than 5 % in A/A makes the metric `uncalibrated`.
A slowdown over 10 % counts at the median or, if stable within 5 % in A/A,
at the 95th percentile. A regression verdict requires the same metric to
regress in two attempts.

| Exit code | Meaning |
|---|---|
| 0 | Pass or unconfirmed regression |
| 1 | Regression |
| 2 | Usage error, dirty tree, or missing measurement |
| 3 | Base unavailable |
| 4 | Head unavailable |
| 5 | Uncalibrated |

The output lands in `target/perf-ab/`
(`PANEFLOW_PERF_AB_DIR` overrides it).

Instruction counts (Callgrind) run before the timed rounds and fail above
+2 % on their own. They need Valgrind and `gungraun-runner` at the version of
`gungraun` in `Cargo.lock` (`cargo install gungraun-runner --version 0.20.0 --locked`).
`benchmarks/ab.ps1` reports them as `not_measured`. To investigate code
placement in the shipping profile, set `PERF_AB_PROFILE=release` for both builds.

The [A/B workflow](../../../../.github/workflows/perf-ab.yml) runs nightly
and on pull requests that touch the terminal, the app, the server, the host
or worker crates, or `Cargo.lock`. CI sets
`PERF_AB_TIMED_EDITOR=0`, so the editor contributes instruction counts only.
Instruction regressions block the change. Timing regressions are advisory.

To make timing regressions blocking, cite the output of
`benchmarks/ab-promotion.sh` in the pull request. It requires 30 consecutive
counted runs over at least 21 days, at least 27 calibrated, with no reset.
