# Tasks: A test suite that proves the shipped code in half the time

Brief: [brief.md](brief.md)
Branch: test/suite-speedup
Prior evidence: cd19416fcf1f9d4b2a908e74296763ba33ede931 (local commit body, by task ID)

Wave 1 turns every production timing a test waits out into a setting whose default is today's value (EP-004 of the frozen PRD, the 48 WAIT-CONST rows of the worklists). Earlier work (EP-001 to EP-003) is done and recorded in that PRD. Rows are named by their worklist IDs; `tasks/test-audit/` holds each row's test, location and proposed change.

Keep measurements and review decisions in commit messages (R6.4).

## T1 · Group the host's timings in `HostTimings`
Status: integrated
Kind: change
The host's deadlines, budgets and keepalives are module constants, so a test can only wait them out. They move into one `HostTimings` struct passed to `SessionHost::open`, whose `Default` holds today's values, so production keeps its behavior and in-process tests can pass short ones.
Done when: a test shows `HostTimings::default()` equals the literal values of the constants it replaces (`server.rs`, `host.rs`, `persistence.rs`, `runtime.rs`, `viewport_scan.rs`'s `FACTS_REFRESH`, `bootstrap.rs`, `paneflow-program-resume`'s store); the server opens its host with the default; a timing set to zero acts as an immediate deadline and the host never spins without sleeping.
Covers: C1, C2
Depends on: none
Review: read
Task branch: test/T1-host-timings
Commit: 3047616aeea90be9093fc28eb1577a8a1b70cc5f
Tree: 7fa9e50546843f5eba39b5864de0d9a6b0b69498
Landed: 3047616aeea90be9093fc28eb1577a8a1b70cc5f
Pending CI: macOS and repository CI

## T2 · Run the in-process host tests on short timings
Status: integrated
Kind: change
With `HostTimings` in place, the host tests that sleep through production deadlines pass short values instead. The longest, a control connection idle for over a minute, keeps a way to run as a long soak.
Done when: rows HS065 to HS080 and the 11 `pane_facts` tests of HS082 each set the short value their row names and pass; the idle test of HS065 defaults to a 3 s idle with a 500 ms slice, and `PANEFLOW_TEST_IDLE_SECS` still sets a long soak.
Covers: C1, C2
Depends on: T1, T10
Review: read
Task branch: test/T2-host-short-timings
Commit: 95d079d876c5fea82927bccb9e41cf3d764df974
Tree: 0a82fea67369fa2097345d52257d384e95f75b18
Landed: 95d079d876c5fea82927bccb9e41cf3d764df974
Pending CI: macOS and repository CI

## T3 · Let out-of-process host tests shorten a timing in debug builds only
Status: integrated
Kind: change
Tests that start `paneflow-host` as a separate process cannot pass a struct. A debug build reads `PANEFLOW_TEST_<NAME>_MS` for a `HostTimings` field; a release build cannot, so no user environment changes production timing.
Done when: a debug `paneflow-host` started with the variable uses that value; the reader sits in a function compiled only under `#[cfg(debug_assertions)]` whose release twin returns the default, and `git grep PANEFLOW_TEST_` finds no read outside such functions; HS081 and HS083 use the override and pass.
Covers: C1, C2
Depends on: T1
Review: read
Task branch: test/T3-host-debug-overrides
Commit: e8b68006cc29a297dd40db4661b11042cfff7053
Tree: 1fd260a012d6b195240f139850c4845e2669bbf1
Landed: e8b68006cc29a297dd40db4661b11042cfff7053
Pending CI: macOS and repository CI

## T4 · Replace the 62 s and 30 s server tests with unit tests
Status: integrated
Kind: change
Two `paneflow-server` integration tests wait out real lifetimes: ticket and token expiry (62 s) and the 30 s clamp on a client's answer timeout. Both rules can be proven directly where they are computed.
Done when: ticket and resume-token expiry are unit-tested through `DataBook::with_lifetime` and the 62 s test of HS087 is gone; the 30 s clamp of the API lane is unit-tested and the test of HS088 calls with `timeout_ms` 200; neither rule loses an assertion.
Covers: C1, C2
Depends on: none
Review: read
Task branch: test/T4-server-unit-expiry
Commit: 153d902ccb651be28453675559958cfb88c144f9
Tree: c48d3a0914617941e160ea86e36da2d7398dbe65
Landed: 153d902ccb651be28453675559958cfb88c144f9
Pending CI: Linux and macOS tests

## T5 · Move the serve worker's timings into `Launching`
Status: integrated
Kind: change
The worker's keepalive, reload settle, Lua memory cap, usage import limits and core-link retry delays become fields of `Launching`, the settings struct the worker already takes, so serve tests wait milliseconds.
Done when: a test shows `Launching::default()` equals the literal values it replaces; HS053, HS054, HS085, HS086 and HS097 to HS100 each set a short value and pass; HS084 keeps the production keepalive period (a short one races its end frame) and waits for 1 keepalive by default, and run by `benchmarks/gates.sh` under `PANEFLOW_GATE_WORKER_STOP_OUT` still measures 4 keepalives at that period; a 0 ms keepalive never sends in a busy loop.
Covers: C1, C2
Depends on: none
Review: read
Task branch: test/T5-serve-launching
Commit: 479022fc52b96fe6438906dd2987dd20af07200e
Tree: 6a319af689ffe66a02557771e251113f336c96e4
Landed: 479022fc52b96fe6438906dd2987dd20af07200e
Pending CI: Performance gates and macOS CI

## T6 · Give the CLI's wait loops a `PollProfile`
Status: integrated
Kind: change
`paneflow flow`, `wait`, `send` and `ask` poll on fixed 500 ms ticks and multi-second timeouts. They read these values from a `PollProfile` that tests can shorten; a user always gets the default.
Done when: a test shows `PollProfile::default()` equals every value of the "CLI wait constants" table of `worklist-cli-rest.md`; `SendOptions` carries the submit-start timeout instead of `SUBMIT_START_TIMEOUT`; CR-88 to CR-93 each set a short profile and pass; no flag, config key or environment variable of a release build changes the profile.
Covers: C1, C2
Depends on: none
Review: read
Task branch: test/T6-cli-poll-profile
Commit: 38fd250dde381a41c223d320b06b549b3548c03b
Tree: 2ef9fcb803ae3e48711244441a62810ea7a845bf
Landed: 38fd250dde381a41c223d320b06b549b3548c03b
Pending CI: macOS and repository CI

## T7 · Pass the leaf crates' timings as parameters
Status: integrated
Kind: change
The remaining waited-out constants of the leaf crates become parameters whose shipped callers pass today's value: the LSP exit grace, the script terminate grace, the process reap interval and the others of IC109 to IC116, and the fsync that stalls eight `paneflow-agent-integrations` tests (IC140).
Done when: at least 7 of IC109 to IC116 are applied and each kept row is recorded with its reason; `paneflow-lsp`'s `EXIT_GRACE` and `paneflow-script`'s `TERM_GRACE` keep their values in production while their tests set 1 s and 100 ms (the LSP kill test's fake must log `exit` before the grace ends, so 50 ms races it); the IC140 tests skip the fsync through a parameter the shipped callers never set, or the row is recorded as kept; no new parameter is exposed in config, flags or environment.
Covers: C1, C2
Depends on: none
Review: read
Task branch: test/T7-leaf-timing-params
Commit: 0d17673bbf6145ae6fd9a1fa143486b9d1649192
Tree: db78f486479ef732c468dd975216047cc3b2874b
Landed: 0d17673bbf6145ae6fd9a1fa143486b9d1649192
Pending CI: macOS and repository CI

## T8 · Pass the app's waited-out timings as parameters
Status: integrated
Kind: change
The same change for `paneflow-app`: the agent-update probe timeout (CR-94), the external launchers (CR-95), and the WAIT-CONST rows of `worklist-terminal-diff.md` and `worklist-app-ui.md`. A row whose test sits on the in-process PTY runtime can wait for that runtime's removal instead.
Done when: `agent_updates.rs`'s timeout test passes a 200 ms timeout while the shipped caller keeps 6 s; at least 8 of the 10 rows are applied and each kept row is recorded with its reason; no new parameter is exposed in config, flags or environment.
Covers: C1, C2
Depends on: T1
Review: read
Task branch: test/T8-app-timing-params
Commit: 352cb4719a3855d55c45f1766bf9ff90450d288e
Tree: 22b74f83e91dafdcc476dc99aeebb1209bf7254b
Landed: 352cb4719a3855d55c45f1766bf9ff90450d288e
Pending CI: macOS and repository CI

## T9 · Measure the wave against the baseline
Status: delivered
Kind: proof
The wave is worth its seams only if the waiting is gone. This task runs the tests the 48 WAIT-CONST rows name, on the Windows host and in WSL, and compares them with the same tests in the `c32177ab` baseline JUnit.
Done when: the summed seconds of those tests are at most a quarter of their baseline sum on each platform, recorded in the proof commit with the commands and machines; no test waits `CONTROL_IDLE_SLICE`, `FOLLOW_KEEPALIVE`, a launch budget, `SUBMIT_START_TIMEOUT`, `DEFAULT_ASK_WAIT`, `TICK` or `EXIT_GRACE` at its production value.
Covers: C1, C2
Depends on: T2, T3, T4, T5, T6, T7, T8
Review: trust (the same tests' durations in the baseline JUnit)
Target: Final integrated result.
Task branch: test/T9-wave-proof
Commit: 196374b6eefcc8e4457bcab3a846190d54615c2c
Tree: 881767dc992f567dad82a074819a344c74c4bc99

## T10 · Keep a pane's title and its owner from the same moment
Status: integrated
Kind: change
T9's run caught `pane_facts::a_title_set_fifty_milliseconds_after_a_program_starts_belongs_to_that_program` naming the shell (`cmd`) as the owner of a title `claude` set. Two host threads write `facts.title_owner`: the viewport scan copies the runtime's owner (`viewport_scan.rs`, `record.facts = facts`), and the runtime's Title notice writes the title with its owner (`host.rs`). A scan that copied the owner before a late title, and commits after it, puts the old owner back beside the new title until the next scan. The bug ships on every OS; T2's 50 ms facts refresh only makes it frequent. Arthur's decision: every title carries an increasing per-runtime sequence, both writers carry it, and the newest write wins.
Done when: a deterministic test, reading `title_owner` where the host publishes it, commits a Title notice and then a scan copied before it, fails before the fix and passes after; title and owner come from the same sequence after any interleaving of the two writers; a restart keeps today's visible behavior (title kept, owner cleared); `OwnerReader`'s reuse is untouched; the `pane_facts` test above reads its title and owner from one snapshot entry and passes 10 runs in a row on Windows under T2's 50 ms refresh.
Covers: C1, C2
Depends on: none
Review: read
Task branch: test/T10-title-owner-race
Commit: f9d26238364a69645067e4f3c67edce10e741197
Tree: 1109ae9cf1ba91f0fad21614fec361a8e36bc80c
Landed: f9d26238364a69645067e4f3c67edce10e741197
Pending CI: macOS and repository CI

## T11 · Keep the events conformance test steady under load
Status: integrated
Kind: change
`paneflow-serve::events_conformance the_worker_event_log_passes_every_listed_conformance_case` fails now and then under load, in `case_since_replays_exactly_the_missed_events`: before the `surface.renamed` it publishes, it receives an `agent.projection` of the pwsh session bound to surface 4 (the machine's default shell with its profile), whose facts carry a title owner change, while it tolerates only `workspace_view_changed` and `usage.changed`. Windows, whole `paneflow-serve` package with `--retries 0`: 0 failures in 25 runs before T10 (`cf93ece5`, `63e5a698`), 3 in about 25 from T10 on (`94ec9535`, `1fdb9a9c`, the T4 to T7 chain). Under CI's nextest profile a pass on retry still fails the job (R7.3).
Done when: the cause is named from a captured failing run: either T10 makes the host publish a facts change it did not publish before (a flip, a duplicate), which is then fixed in the host with a test that fails before the fix, or the projection is a legitimate change of the session bound meanwhile, which the test then tolerates for that session only, without accepting any other event; the package then passes 20 runs in a row with `--retries 0` on Windows and 10 in WSL.
Covers: C1, C2
Depends on: T5, T10
Review: read
Task branch: test/T11-events-conformance
Commit: 5b8ef5083888ed0cfd1e852ae5c3b8bae08e47fc
Tree: 2b4bcb67106f856a26bfb362081e17fb7c7733b9
Landed: 5b8ef5083888ed0cfd1e852ae5c3b8bae08e47fc
Pending CI: macOS and repository CI

## Later

- C3 | Gate leaks, creation latency and close order on host sessions, then point `libghostty-linux.yml` and `qualify-libghostty-windows.ps1` at them (PRD US-038 to US-040).
- C3 | Prove on the host and on the attached path the behaviors only the in-process runtime tests today (US-041, US-042).
- C1, C3 | Remove the in-process PTY runtime, its stress gates and the `portable-pty` dev-dependency (US-043), then measure the full local run against the brief's first Done-when line.
- C1, C5 | Measure the test build per binary, merge each crate's integration tests into one binary, and decide the two profile settings by their numbers (US-044 to US-050).
- C4 | Spike per-test coverage through nextest on Linux and Windows (US-051); if it holds, build the nightly map, the selector, the ten seeded-break replay and the AGENTS.md guidance (US-052 to US-055).
