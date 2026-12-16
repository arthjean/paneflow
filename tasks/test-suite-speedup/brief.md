# Brief: A test suite that proves the shipped code in half the time

**Why:** Arthur's agents run the suite after most changes, and he waits on it. At `c32177ab` a full local run took 1,578.4 s summed on Windows and 1,793.6 s in WSL, and its cost sits where it proves least: tests that wait out production timings in real time (30 s idle slices, 9 s launch budgets, 500 ms CLI ticks), a test-only in-process PTY runtime no pane runs since `9b76760e`, a separate link per integration test file, and every change rerunning about 7,000 tests that never touch the changed lines.

**Built so far:** a single documented runner and the four defects the audit suspected (EP-001), 325 tests that proved nothing removed (EP-002), and the mechanical speedups (EP-003). All three were certified on 2026-12-16; their record and measurements are in the frozen [PRD](../prd-test-suite-speedup.md), Changelog 1.1 to 1.12.

**Outcome:** an agent's inner loop runs only the tests its change can affect, and the full suite, which CI still runs on every push, takes half the time it did.

**Done when:**
- A full local run (`cargo nextest run --workspace --locked --profile ci`, on the Windows host and then in WSL) sums to at most half the `c32177ab` baseline on each platform, and no test runs longer than 20 s.
- No test waits out a production timing at its production value, and no flag, config key or environment variable of a release build changes one.
- `libghostty-linux.yml` and `scripts/qualify-libghostty-windows.ps1` gate leaks, creation latency and close order on `paneflow-host` sessions, and the in-process PTY runtime is gone.
- `cargo run -p paneflow-test-select -- run` runs only the tests a change can affect, its selection includes a failing test for each of ten seeded breaks, and AGENTS.md tells agents when to use it.
- Each crate links one integration test binary, except the targets that stay separate, each kept with its reason.

**Not now:** replacing nextest or adopting a third-party selector; selection in CI, which keeps the full suite; the about 470 app tests the audit timed but did not read; CI legs, runners and caches (`tasks/prd-ci-hardening.md`); new latency budgets; doctest coverage; splitting src-app into a library crate.

## Decisions

| Decision | Choice | Why |
|---|---|---|
| Timing seams (PRD D1) | A settings struct whose `Default` holds today's values: `HostTimings` passed to `SessionHost::open`, fields added to `Launching`, a `PollProfile` for the CLI, a parameter per leaf crate | `cfg(test)` constants do not reach integration tests, and an environment variable read in release would let a user's environment change production timing |
| Out-of-process overrides (PRD D2) | `PANEFLOW_TEST_<NAME>_MS`, read only inside a `#[cfg(debug_assertions)]` function whose release twin returns the defaults | The precedent exists (`PANEFLOW_TEST_SPAWN_DELAY_MS`, `paneflow-host/src/runtime.rs`); test builds are debug builds |
| Proof | Local runs only, on the Windows host and in WSL, below normal priority, one heavy run at a time; a timing task is measured on the tests it touches, against the same tests in the baseline JUnit | Arthur, 2026-12-15 (PRD Changelog 1.3, 1.4): CI does not reflect the code while the Rex client/server work runs; a 7,000-test run to time 200 tests defeats the purpose (Changelog 1.9) |
| In-process PTY runtime (PRD D7, D8) | Its gates move to host sessions with the same thresholds, then it leaves; the idle-wakeup metrics leave with it, and so do the serve `Controller`, `EventStream` and `FollowSession` | No shipped pane runs it; idle cost on the shipped path is gated by the `perf_gates` idle scenarios |
| Test binaries (PRD D4) | One integration binary per crate (`autotests = false`, one `[[test]]` declaring each former file as a module), decided after measuring | Each binary is a separate link and, on Windows, a PDB of about 250 MB |
| Selection (PRD D5, D6) | Native: per-test LLVM coverage through a nextest wrapper, a map built on a schedule on `main` for Linux and Windows, and a workspace binary `crates/paneflow-test-select` that diffs the worktree against the map's commit and falls back to wider sets | Arthur ruled out third-party selectors on 2026-12-15; a per-package selector cannot split `paneflow-app`'s 4,200 tests |

**References:**
- The frozen PRD [`tasks/prd-test-suite-speedup.md`](../prd-test-suite-speedup.md): the problem's evidence, the decisions D1 to D10, the assumptions A1 to A11, the constraints on worklist rows, and the acceptance criteria of US-033 to US-055 that this brief replaces.
- The audit evidence, local and untracked on the Windows main checkout: `tasks/test-audit/worklist-{host-serve,infra-crates,terminal-diff,app-ui,cli-rest}.md` (every row by ID: `HSnnn`, `ICnnn`, `TD-nnn`, `AU-nnn`, `CR-nn`), `durations.tsv`, `verification.md`. Copy the folder first on another machine.
- `RULES.md`, which wins over this brief: R7.1 to R7.3 on tests, R2.3 on duration budgets (the wall-clock allowlist only shrinks), R6.1 and R6.4, R3.2 and R3.3 on platforms, and the tests it names as a rule's enforcement, which keep their names.

**Unknowns:**
- Whether per-test coverage works through nextest on Windows MSVC, and whether a full instrumented run and its map stay under 90 min and 200 MB (A3): a spike settles it before the selector is built.
- Whether merging integration binaries cuts link time and PDB volume enough to be worth it (A5): measured before the first merge.
- Whether a median selected share under 10 % is reachable (A6): the ten seeded breaks settle it.
- The thresholds for adopting `debug = "line-tables-only"` (10 % faster build) and tree-sitter `opt-level = 3` (20 % faster tests, at most 5 % slower build) are the PRD's (A7): Arthur can overturn them.
- Should Mistral Vibe's rejected sessions count as "older sessions hidden", a label that speaks of age? Arthur decides; today the reader counts them, as Grok's does.
- The host and server files EP-004's first tasks touch are also what `tasks/rex-client-server/` changes: the branch that lands second rebases on the first.
