# Tasks: A test suite that proves the shipped code in half the time

Brief: [brief.md](brief.md) · Branch: test/suite-speedup · Status: todo → running → to review → accepted → delivered, or blocked

Wave 1 turns every production timing a test waits out into a setting whose default is today's value (EP-004 of the frozen PRD, the 48 WAIT-CONST rows of the worklists). Earlier work (EP-001 to EP-003) is done and recorded in that PRD. Rows are named by their worklist IDs; `tasks/test-audit/` holds each row's test, location and proposed change.

## T1 · Group the host's timings in `HostTimings`
Status: todo
The host's deadlines, budgets and keepalives are module constants, so a test can only wait them out. They move into one `HostTimings` struct passed to `SessionHost::open`, whose `Default` holds today's values, so production keeps its behavior and in-process tests can pass short ones.
Done when: a test shows `HostTimings::default()` equals the literal values of the constants it replaces (`server.rs`, `host.rs`, `persistence.rs`, `runtime.rs`, `viewport_scan.rs`'s `FACTS_REFRESH`, `bootstrap.rs`, `paneflow-program-resume`'s store); the server opens its host with the default; a timing set to zero acts as an immediate deadline and the host never spins without sleeping.
Depends on: none
Review: read

## T2 · Run the in-process host tests on short timings
Status: todo
With `HostTimings` in place, the host tests that sleep through production deadlines pass short values instead. The longest, a control connection idle for over a minute, keeps a way to run as a long soak.
Done when: rows HS065 to HS080 and the 11 `pane_facts` tests of HS082 each set the short value their row names and pass; the idle test of HS065 defaults to a 3 s idle with a 500 ms slice, and `PANEFLOW_TEST_IDLE_SECS` still sets a long soak.
Depends on: T1
Review: read

## T3 · Let out-of-process host tests shorten a timing in debug builds only
Status: todo
Tests that start `paneflow-host` as a separate process cannot pass a struct. A debug build reads `PANEFLOW_TEST_<NAME>_MS` for a `HostTimings` field; a release build cannot, so no user environment changes production timing.
Done when: a debug `paneflow-host` started with the variable uses that value; the reader sits in a function compiled only under `#[cfg(debug_assertions)]` whose release twin returns the default, and `git grep PANEFLOW_TEST_` finds no read outside such functions; HS081 and HS083 use the override and pass.
Depends on: T1
Review: read

## T4 · Replace the 62 s and 30 s server tests with unit tests
Status: todo
Two `paneflow-server` integration tests wait out real lifetimes: ticket and token expiry (62 s) and the 30 s clamp on a client's answer timeout. Both rules can be proven directly where they are computed.
Done when: ticket and resume-token expiry are unit-tested through `DataBook::with_lifetime` and the 62 s test of HS087 is gone; the 30 s clamp of the API lane is unit-tested and the test of HS088 calls with `timeout_ms` 200; neither rule loses an assertion.
Depends on: none
Review: read

## T5 · Move the serve worker's timings into `Launching`
Status: todo
The worker's keepalive, reload settle, Lua memory cap, usage import limits and core-link retry delays become fields of `Launching`, the settings struct the worker already takes, so serve tests wait milliseconds.
Done when: a test shows `Launching::default()` equals the literal values it replaces; HS053, HS054, HS084 to HS086 and HS097 to HS100 each set a short value and pass; HS084 run by `benchmarks/gates.sh` under `PANEFLOW_GATE_WORKER_STOP_OUT` still measures 4 keepalives at the production period; a 0 ms keepalive never sends in a busy loop.
Depends on: none
Review: read

## T6 · Give the CLI's wait loops a `PollProfile`
Status: todo
`paneflow flow`, `wait`, `send` and `ask` poll on fixed 500 ms ticks and multi-second timeouts. They read these values from a `PollProfile` that tests can shorten; a user always gets the default.
Done when: a test shows `PollProfile::default()` equals every value of the "CLI wait constants" table of `worklist-cli-rest.md`; `SendOptions` carries the submit-start timeout instead of `SUBMIT_START_TIMEOUT`; CR-88 to CR-93 each set a short profile and pass; no flag, config key or environment variable of a release build changes the profile.
Depends on: none
Review: read

## T7 · Pass the leaf crates' timings as parameters
Status: todo
The remaining waited-out constants of the leaf crates become parameters whose shipped callers pass today's value: the LSP exit grace, the script terminate grace, the process reap interval and the others of IC109 to IC116, and the fsync that stalls eight `paneflow-agent-integrations` tests (IC140).
Done when: at least 7 of IC109 to IC116 are applied and each kept row is recorded with its reason; `paneflow-lsp`'s `EXIT_GRACE` and `paneflow-script`'s `TERM_GRACE` keep their values in production while their tests set 50 ms and 100 ms; the IC140 tests skip the fsync through a parameter the shipped callers never set, or the row is recorded as kept; no new parameter is exposed in config, flags or environment.
Depends on: none
Review: read

## T8 · Pass the app's waited-out timings as parameters
Status: todo
The same change for `paneflow-app`: the agent-update probe timeout (CR-94), the external launchers (CR-95), and the WAIT-CONST rows of `worklist-terminal-diff.md` and `worklist-app-ui.md`. A row whose test sits on the in-process PTY runtime can wait for that runtime's removal instead.
Done when: `agent_updates.rs`'s timeout test passes a 200 ms timeout while the shipped caller keeps 6 s; at least 8 of the 10 rows are applied and each kept row is recorded with its reason; no new parameter is exposed in config, flags or environment.
Depends on: none
Review: read

## T9 · Measure the wave against the baseline
Status: todo
The wave is worth its seams only if the waiting is gone. This task runs the tests the 48 WAIT-CONST rows name, on the Windows host and in WSL, and compares them with the same tests in the `c32177ab` baseline JUnit.
Done when: the summed seconds of those tests are at most a quarter of their baseline sum on each platform, recorded in this task's notes with the commands and machines; no test waits `CONTROL_IDLE_SLICE`, `FOLLOW_KEEPALIVE`, a launch budget, `SUBMIT_START_TIMEOUT`, `DEFAULT_ASK_WAIT`, `TICK` or `EXIT_GRACE` at its production value.
Depends on: T2, T3, T4, T5, T6, T7, T8
Review: trust (the same tests' durations in the baseline JUnit)

## Later

- Gate leaks, creation latency and close order on host sessions, then point `libghostty-linux.yml` and `qualify-libghostty-windows.ps1` at them (PRD US-038 to US-040).
- Prove on the host and on the attached path the behaviors only the in-process runtime tests today (US-041, US-042).
- Remove the in-process PTY runtime, its stress gates and the `portable-pty` dev-dependency (US-043), then measure the full local run against the brief's first Done-when line.
- Measure the test build per binary, merge each crate's integration tests into one binary, and decide the two profile settings by their numbers (US-044 to US-050).
- Spike per-test coverage through nextest on Linux and Windows (US-051); if it holds, build the nightly map, the selector, the ten seeded-break replay and the AGENTS.md guidance (US-052 to US-055).
