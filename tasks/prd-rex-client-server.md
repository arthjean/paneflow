[PRD]
# PRD: One Paneflow server, every client on one public protocol, as Rex does it

> **Frozen on 2026-12-16.** EP-001 to EP-005 are done and recorded here. The remaining work moved to [`rex-client-server/brief.md`](rex-client-server/brief.md) and [`rex-client-server/tasks.md`](rex-client-server/tasks.md); this file stays as the reference for the design (TD-01 to TD-18) and the Rex evidence (R1 to R12).

## Changelog

| Version | Date | Author | Summary |
|---------|------|--------|---------|
| 1.0 | 2026-12-14 | Arthur Jean | Initial PRD. Sources: the Rex server's own API guide, rendered on 2026-12-14 by an isolated Rex server of the build installed on the Windows machine (`bin\rex.exe`, sha1 c07d5191, API revision 41), and a read of both Rex binaries (Go pclntab of the server, Ghidra on the `rexapp.exe` client), recorded in `tasks/rex-re/client-server.md` and `tasks/rex-re/api/` (local evidence, not tracked); a read-only map of the Paneflow code at `9a4cf156`; library documentation for tungstenite 0.29, interprocess 2.4.3 and mlua 0.12.2 (Context7 and the crate sources); web research on embedded Tailscale, SSH bootstrapping and local server security. Arthur's decisions of 2026-12-14 (D1 to D3). A fresh read-only review against the write-prd rubric failed ten checks on the first draft and eight on the second; this version fixes them, with Rex's pairing relays and data close codes read again from the guide and the server binary. 12 epics, 78 stories. |
| 1.1 | 2026-12-14 | Arthur Jean | EP-001 implemented (US-001 to US-008, in review). New crate `crates/paneflow-wire` (frames, HTTP front door, control lane, one-shot lane) and `crates/paneflow-api/src/history/` (revision 1, negotiation, `up` and `down` rewrites); descriptors gain `ordered`, set on the mutations of TD-10 and TD-09 and published in `protocol/api-v1.json`. The host endpoint sniffs the first byte of each connection and serves HTTP beside line-JSON (TD-04) through `crates/paneflow-host/src/server/api_lane.rs`, with the line protocol's authorization path. `paneflow-host` release size on Windows x86_64: 11,760,128 B at `9a4cf156`, 12,092,928 B with tungstenite 0.29 and the wire crate (+332,800 B). Departures: the welcome puts `resumed` inside `client` (US-003); a call without `api_revision` runs at the newest revision (US-008); every connection the server closes on its own (keepalive, backlog, protocol error) stays resumable within the grace, and only a client close frame ends it (US-006). Scope left to later epics: the host's API lanes answer `not_supported` for the streaming and handshake methods of the line protocol (`session.attach`, `session.output`, the follow methods, `host.hello`, `host.shutdown`, `host.grants.set`, `session.resume_attempt`, `agent.event`) until EP-002 and EP-003 move them; the host publishes no control event before EP-005, so event delivery, `event_dropped` and the backlog are proven through a test service over the real pipe and socket. |
| 1.2 | 2026-12-14 | Arthur Jean | EP-001 reviewed and certified DONE. Two defects fixed. A client that stopped reading but kept sending requests had its responses queued without bound, because only an event checked the 8 MiB backlog: every queued item (response, pong, event) now counts, and passing the limit closes with 1008 `event backlog exceeded` (`a_client_that_stops_reading_its_responses_is_closed_once_they_pass_eight_mib`, red before the fix). `client::Opened::Welcome` now boxes its `Control`, which Linux clippy refused as a large enum variant. Helper sizes unchanged byte for byte against `9a4cf156` (WSL, `release-min`). Left open: a connection's in-flight requests are not bounded (the unordered pool queue and the pending set grow with what a client sends before reading), to settle before a remote listener exists (EP-008). |
| 1.3 | 2026-12-14 | Arthur Jean | EP-002 implemented (US-009 to US-018, in review). New crate `crates/paneflow-server` builds the `paneflow-host` and `paneflow-session-fixture` binaries and the integration tests that drive them; the worker runs inside it (`Core::InServer`), reaches the host part by function calls and shares its grants in memory, and the host's `/api/control` serves the host's methods, the worker's through `WorkerLane`, and the window's reads and writes the server can answer alone. Scripts and docs that built `-p paneflow-host` now build `-p paneflow-server`, and the crate license roots name it; the workflows still build `-p paneflow-host` and break until EP-012 (`.github/**` is out of scope here). `paneflow-host` gains `uuid` (already in the lockfile). Departures: the app's `tmux_compat` parser and team model moved to `paneflow-host` (import paths in the app change, beyond US-010); the host now encodes keystrokes (ahead of EP-006); `ApiError` carries `data`, so a refusal keeps its `reason` on the new transport; `peer.classify` refuses an unverified caller with `unverified_caller`; `host.hello` is authorized on `/api/control`; a stream method is refused `not_supported` only after authorization, and the worker validates parameters after authorization, as the host does; a closed scripting gate answers `gate_closed` with the window's code; a window-owned method the server does not serve yet is refused `gate_closed` when the descriptor's gate is closed and otherwise fails `not_supported` naming the window, where the host answered `method_not_found`; `client.perform` runs only three actions, each authorized as the method it stands for; `session.create` stays stricter than the decision table for a pane or external caller with every gate closed (Arthur to decide); a server refuses `worker.shutdown`, since the worker part stops with the server; the agent integration refresh and usage import the worker ran at start now run only in a server started with `--maintain-integrations`, which the bootstrap passes, so tests that start a bare server touch no agent configuration; the host's `surface_id` on `/api/control` is still a per-connection alias, not the layout's surface id (EP-004 to settle); the `worker_round_trip` benchmark still measures a standalone worker. Deferred: the two app criteria of US-018 to US-027. Failures found during validation that predate EP-002 and are not fixed here: on Windows, `view_cache::tests::production_code_caches_views_only_through_view_cache` reads a CRLF checkout of `redraw_guard.rs` and counts its test module as production; in WSL (Ubuntu 26.04), the pane token tests of `resume_tests` and `program_resume` lose a race with the `/bin/sh` prompt whenever `paneflow-app` is built in the same run, and fail identically on `fae30dea`. |
| 1.4 | 2026-12-14 | Arthur Jean | EP-002 reviewed and certified DONE. No blocking defect. Two stale build hints fixed: `BootstrapError::HostExecutableMissing` told a developer to run `cargo build -p paneflow-host`, which since US-009 builds only the library, and the `claude_hook_real` ignore notes named the package the test left; both now name `paneflow-server`. US-018's two app criteria (the app answering `client.perform` for `counters`, `scroll_replay` and `list_actions`) moved to US-027: the app opens no `/api/control` connection before EP-004, and this epic's Definition of Done forbids app changes beyond US-010. Validated on the final tree: Windows clippy on the touched crates and the app, `cargo nextest` on `paneflow-api`, `-wire`, `-host`, `-serve`, `-server` and `-ipc-client` (1075 passed) and the app's targeted tests (12 passed); WSL workspace clippy, the same crates (1161 passed) and the app's targeted tests (14 passed), helper sizes under their caps (`paneflow-ai-hook` 372,672 B of 384,000 B); fmt, source hygiene, wall-clock and `cargo deny` green. Open for Arthur: `session.create` from a pane or an external caller with every gate closed stays stricter than the decision table; the release and test workflows still build `-p paneflow-host`, which no longer produces the `paneflow-host` binary, so `main` is not releasable from a commit of this epic until EP-012 (or a workflow fix) lands; after an app update, a running pre-EP-002 host is incompatible, so the worker part fails to start (banner with retry) until the pane path stops that host, which EP-007's US-055 replaces. |
| 1.5 | 2026-12-14 | Arthur Jean | EP-003 implemented (US-019 to US-024, in review). `crates/paneflow-wire/src/data.rs` holds the data protocol (ticket, HELLO, RESUME, WELCOME, REJECT, the in-band `ESC _ paneflow1;<nonce>;<json> ESC \` codec and its scanner, and `/api/data` with any well-formed subprotocol); the host serves it from `crates/paneflow-host/src/server/api_lane/data.rs` (`data.connect`, the ticket and token book, one stream source per connection) and `crates/paneflow-host/src/data_stream.rs` (messages and the client side the app uses). The session runtime queues a resize, appearance, clear or reset until `DisplayTerminal::feed_to_ground` (libghostty `vt_write_until`) reaches ground, keeps only the latest pending resize, and appends `child_exited` when the program ends. The app opens every restored or new pane through `open_host_stream`; its follower resumes a dropped stream by byte count, takes a fresh ticket and snapshot after 1013 or a refused RESUME, waits 0.25 s doubling to 5 s, and never retries after 4000. `host.status` counts `session_attach_requests` and `session_output_requests`. Departures: the nonce is drawn once per session runtime, so every stream of a generation and every resume carries the same one; the server knows one user, `local`, so a ticket is bound to it until remote users exist; the in-band messages go into the session's output log, so a legacy `session.output` follower sees them until EP-004 removes that method; a stalled stream is closed with 1013 on its next read after its bytes were evicted; once a stream has delivered its snapshot the server drops that copy, so a RESUME counting fewer bytes than the snapshot is refused with `0x03`; a stopping server closes its streams with 1001 `provider canceled`, which the app resumes; `deterministic_streams()` moved to `paneflow-terminal-ghostty::corpus` so the server tests replay it, and `src-app/src/terminal/bench_corpus.rs` re-exports it; the US-023 query proof uses an OSC 10 color query. |
| 1.6 | 2026-12-14 | Arthur Jean | EP-003 reviewed and certified DONE. One defect fixed: a reset requested while the program sat in an unterminated string (an OSC or DCS that never ends, as after printing a binary file) waited for a ground boundary that never came, so the terminal could no longer be reset, where it was reset at once before EP-003. A reset now first applies the changes waiting for ground, then applies at once at the current byte, and the stream carries both there; every replica applies them at the same byte, since the scanner reads in-band messages whatever the parser state, and the engine reset returns both parsers to ground (`runtime::tests::a_reset_inside_an_unterminated_string_applies_at_once_and_the_replica_follows`, red before the fix). A probe also confirmed that a snapshot taken inside an escape restores the parser's continuation, so a replica that starts there matches the server. Validated on the final tree: Windows clippy on the touched crates and the app, `cargo nextest` on `paneflow-wire`, `-terminal-ghostty`, `-api`, `-host` and `-server` (992 passed) and the app's host link and follower tests (35 passed); WSL workspace clippy, the same crates (1033 passed) and the app's tests, the Unix resume tests included (42 passed); fmt, source hygiene and wall-clock green; `Cargo.lock` unchanged. Left open, not blocking: a dropped stream's record (its output tail and any undelivered snapshot) is swept only by the next data handshake; `data.connect` issues tickets without a count limit (REJECT `0x04`), to bound before a remote listener exists (EP-008); a stalled client holds its server thread on the 60 s write deadline before the 1013 close of Changelog 1.5; a snapshot past the checkpoint cap now ends the stream with 1011 and the pane shows a stream error where it showed the attach refusal; `paneflow_wire::data::UNREAD_LIMIT_BYTES` is unused, the 8 MiB bound being the output tail's. |
| 1.7 | 2026-12-14 | Arthur Jean | After the push of EP-003, a security review found that any program could forge the in-band messages of its own pane. The nonce was drawn once per session runtime and shared by every stream of that session, and the program could learn it two ways: by opening its own stream with `data.connect` (a pane may, in its own workspace) and reading the WELCOME, or by reading its own output through `session.output`, whose log carried the messages. It could then print a resize up to the engine's 12-million-cell cap, a `child_exited` that ends the pane's link, or a reset or clear that splits the window's screen from the server's. Fixed: each stream now draws its own nonce when its HELLO is welcomed and keeps it across its resumes. The output log holds the messages with a zero nonce and records where each one starts. A stream writes its own nonce over those recorded bytes when it reads them, and leaves program bytes as written, even ones that imitate a marker. Every nonce has 20 decimal digits, so a marker has one length and byte counts are the same on every stream. `session.output` reads the log as stored, so it never sees a stream's nonce. A runtime identity that is never sent replaces the shared nonce in the check that a snapshot comes from the stream's runtime (`data_streams::a_program_that_learns_its_own_stream_nonce_cannot_forge_a_message_into_another_stream`, red before the fix: the window's replica applied a forged 300x100 resize and a forged `child_exited`; `stream::tests::a_sealed_read_writes_its_nonce_over_recorded_messages_only_across_splits_and_eviction`). This replaces Changelog 1.5's departure "the nonce is drawn once per session runtime". The same review found that a RESUME never checks access again: a ticket is authorized once, at `data.connect`, and each resume issues a fresh token, so a stream can outlive the access that opened it. This gives nothing beyond today's local policy, where a pane can already read any session through `session.attach` and `session.output`. It becomes a hole once paired devices can be removed, so US-067 gains two criteria. |
| 1.9 | 2026-12-14 | Arthur Jean | EP-004 reviewed and certified DONE. Four defects fixed, each with a test that failed before its fix. `client.perform` let a pane with scripting but without orchestration act on another workspace: the server authorized the performed method as the pane but left `"scope":"all"` in its arguments, and the window, which runs a performed action with its own open gates, honored it; the server now refuses `scope: "all"` to a bound pane before it forwards the action (`server::api_lane::tests::client_perform_refuses_scope_all_to_a_pane_without_orchestration`). In the app, the last subscriber of a stream leaving while another joined could send `client.unfollow` after the newcomer's `client.follow`, so the server dropped a stream the app still read (the grant mirror and `config.reloaded` among them); follows and unfollows of one stream are now serialized (`control_link::tests::a_follower_leaving_while_another_joins_during_a_reconnect_keeps_the_stream_followed`). `paneflow events` re-followed with no filter after a server restart, dropping `--types` and `--workspace` (`paneflow_events_prints_restarted_when_the_server_restarts_and_keeps_following`). A debug build honored a `PANEFLOW_SERVER` naming the installed app's server, which every pane exports, so a development CLI run from a pane talked to the user's live server; it now ignores that endpoint as it ignores the same socket in `PANEFLOW_SOCKET_PATH` (`cli::server::tests::paneflow_server_naming_the_installed_app_is_ignored_even_when_overrides_are_allowed`), and the CLI tests that did not shed `PANEFLOW_SERVER` now do. The Linux pass found three Unix-only test suites the implementation never ran, which Windows compiles out: `cli_read_scope` still passed the removed `--on host` to `paneflow api call`; `cli_relay` opened a standalone worker beside its in-process server, while `action.invoke` and `action.wait` now reach the worker only through the server's own lane, so its harness now opens the worker in the server as `paneflow-host` does; and `terminal::host_link::resume_tests` waited for its in-process host to be released while the app's shared control link still held a connection to it, so the bench now drops that link (`control_link::forget`) when it loses the host, as `shutdown_host` does. Not fixed, outside the epic: under the load of the whole targeted suite in WSL, two `program_resume` tests can read `$ tok<...>` because their harness types the command before bash prints its first prompt; the binary passed three runs out of three at 16 threads, and neither the test nor the input path changed in this epic. Departure recorded in the Definition of Done: `paneflow host` and `paneflow serve` still use the old endpoints until US-056. |
| 1.8 | 2026-12-14 | Arthur Jean | EP-004 implemented (US-025 to US-031, in review). `GET /api/help` and `GET /llms.txt` render from `crates/paneflow-api/src/help.rs`; departure: they list every method `/api/control` serves plus the followable streams, with no owner process, since the one server owns them all. The CLI holds one `paneflow_wire::link::Link` per process (`src-app/src/cli/server.rs`: `PANEFLOW_SERVER`, then the home's endpoint, then a start through `ensure_host_running`), so `--on` and the window and worker routing are gone, and the tests of the removed routing were deleted with them, the wallclock allowlist entry of one included. Departures: `paneflow events` follows through `client.follow`; `wait --idle` polls; `watch` prints the worker's lifecycle events; `do` keeps sending `client.dispatch_action` to the window, its only window method; `sessions` checks resume support through `worker.hello`; errors carry their reason in `data.reason`; `ask` reaches the window through `prompt.follow` on its control link, not `client.perform`, and with no window the server answers `no_client` and the CLI exits 1 naming the missing window, since `pending <id>` and exit 4 only mean something when a window shows the question; there is no `run` verb, `paneflow flow run` is that command; `do` starts the server only when the script calls a method; after a server restart an exited session row stays exited. Control aliases of `surface_id` are per connection, so the CLI maps a layout id to its session except for the methods the layout owns (`CONTROLLER_ONLY_METHODS`). The app reaches the server through one shared control link per server (`src-app/src/control_link.rs`): terminal requests, usage, prompts, grants, agent activity, config and Lua actions go over it, it answers `client.perform`, a guard test refuses any line-protocol connection outside the CLI and the layout bridge, and `HostClient` over that link maps the string codes back to the legacy ones. Departures from US-027: data streams stay on `/api/data`, and the layout bridge stays on the worker endpoint until EP-005. A confirmed `host.shutdown` now closes the app's link and drops its subscribers (`control_link::forget`), so their threads follow the next server instead of a dead one. `paneflow-ai-hook` and `paneflow-resume` send `agent.event`, `agent_prompt.resolve` and `session.resume_attempt` to `POST /api/call`; the 350 ms is each helper's request deadline, and the tests keep the 800 ms exit bound the hook suite already held (R2.3). Every terminal gets `PANEFLOW_SERVER`, a sandboxed pane naming its own pane host endpoint, and the variable joins `PANE_CONTEXT_ENV`. Four defects found and fixed: the server's `surface.read` reported `output_generation: 0`, so `wait --pattern` never matched; `paneflow focus` failed with `missing 'surface_id'`; a read of an unknown target did not name `not_found`; `resume records` still used the line protocol. A fifth: the in-server worker's core follower kept the host alive after the worker stopped, because it noticed its reader had left only when a frame arrived; dropping the `CoreLink` now revokes its agent subscription (`core_link::tests::dropping_an_in_server_link_ends_its_follower_and_releases_the_host`, red then green). `ui_primitives::view_cache::tests::production_code_caches_views_only_through_view_cache` still fails on Windows, as recorded in 1.3. |
| 1.10 | 2026-12-15 | Arthur Jean | EP-005 implemented (US-032 to US-041, in review). The server serves per-workspace views (`crates/paneflow-serve/src/workspace_views.rs`) with `workspace.view`, `workspace.list`, `workspace.attach`, `workspace.attach_all`, `client.bootstrap` and `layout.apply {ops}` on `/api/control` (`crates/paneflow-host/src/server/api_lane/attach.rs`), and the window draws only what the server holds: a linked window submits every gesture and renders the view it reads back (`src-app/src/app/layout_bridge/sync.rs`); a window with no server keeps its local model. Departures: the view also carries the layout, session and detached fields the window needs to draw a pane; a revision starts at the server's start time in ms times 1,000, so it rises across restarts without a stored counter; `surface_event` and `agent_changed` carry `seq`, `ts`, `workspace_id`, `session` and the `terminal.*` type next to `surface_id` and `payload`, and `terminal.foreground_changed`, `terminal.program_status_changed` and `terminal.resume_record_changed` are new terminal events; `workspace.list` rows carry `workspace_id`; the gate that let a window of an earlier build own the layout (`window_owns_layout`) is removed; a new `UpdateWorkspace` op carries workspace and tab extras the window changes; the window's sweep of orphaned sessions and its worker launch route are removed. New elements are named with placeholder ids of 2^52 or more and the answer's `ids` maps them to the server's; the window builds a terminal for a new surface, defers its launch until the server names the surface, names the session inside the op, and the server skips launching a session it was brought. The window also relays `agent.projection` and `usage.changed`, which replace its `agent.follow` and its usage polling of the worker. At startup the window restores its local layout before `client.bootstrap` answers, so a restored pane attaches twice, once from the local restore and once from the view. The keyboard focus moves at once and the model's focused pane follows the view; the window sends one `FocusPane` per change instead of one per frame. A new workspace or tab is selected by the server (`select` on `CreateWorkspace`, `place_tab` on `OpenTab`); the window no longer selects it a second time, which had sent a `SelectTab` of the old tab after every new tab. `layout.status` counts `layout.lease_ids` and `layout.adopt` at the worker (`lease_calls`, `adopt_calls`), and `/api/control` refuses both. The window no longer records `spawned_by` for a split it launches itself. The worktrees of a closed workspace are torn down once the view drops the workspace, not when the window asks for the close. The layout pins (`src-app/src/app/layout_pins/worker.rs`, 18 pins) run against an in-process one-server and simulate a server restart with `control_link::forget`, since `ServerHandle::stop` leaves live API connections open; the window's event relay restarts when its subscription ends. The pins that held the old worker contract (gestures kept while the worker is away, the reconnect toast, used-up leases, quit file revisions, `spawned_by` on a pane-principal split) were removed with it. Proofs that stay partial: the layout motion is proven on `PaneMotion` and its wiring, since no pin draws frames; the `workspace.view` `not_found` path races the close event of the same change in its pin; the pointer gestures of `docs/layout-gesture-checklist.md` stay a manual pass. `protocol/paneflow.d.lua` is regenerated. Two tests now expect the new events: a declared status change also sends `terminal.program_status_changed` before `agent.state_changed` (`state::tests::an_agent_whose_projected_state_moves_appends_its_tool_and_both_states`), and a resumed event follow may see `usage.changed` before the live event (`events_conformance`). |
| 1.11 | 2026-12-15 | Arthur Jean | EP-005 reviewed: the ten stories are DONE, the epic stays IN_REVIEW until the rest of `docs/layout-gesture-checklist.md` is observed on Windows. Four defects fixed, each with a test that failed before its fix. (1) Nothing forgot the record of an ended or lost session any more: 1.10 removed the window's call to `layout.sweep`, and the server answered it only to a connection attached with `layout.attach`, which no client sends, so records left by a server restart piled up in the host manifest and in `session.list`. `layout.sweep` now also answers the Paneflow window principal on `/api/control`, and the window sweeps after each session listing, once with `live: true` after the bootstrap and on each reconnection (the server still runs a live sweep once and never on an unreadable layout); a pane or a script is still refused (`the_app_forgets_a_lost_record_no_surface_holds_and_a_script_may_not`, `crates/paneflow-server/tests/workspace_view.rs`, real server; `pin_an_ended_session_no_surface_holds_is_forgotten_once_the_window_attaches`, `src-app/src/app/layout_pins/worker.rs`). (2) `undo_close_pane` did nothing in a linked window: it read the window's own undo history, which a rendered view never fills, and showed "No closed pane to restore"; a linked window now sends `UndoClose` and the server, which holds the history, decides, its refusal reaching the existing `undo_close` toast (`pin_undo_close_pane_asks_the_server_whose_history_the_window_does_not_hold`; found by the live pass). (3) Two Unix-only tests still built `AttachRequest` with the removed `route` field, so the Linux test build failed (`src-app/src/terminal/host_link_resume_tests.rs`, `src-app/src/terminal/pty_session/spawn_env.rs`). (4) Three real-server tests passed `;` unquoted in a fixture command, which `sh` splits, so they failed on Linux; the arguments are now quoted. The first-pane pin also asserts that a view renders into the shown pane entity, the input of the layout motion. The `one_server` harness opened `/api/control` as soon as the worker answered, but the server binds the host endpoint only after it opens the worker (`crates/paneflow-server/src/main.rs:213-224`), so two of its tests failed under load with `NotFound`; `control_within` now waits for the endpoint. Outside this epic: `data_streams::a_stalled_client_costs_the_program_nothing_and_is_closed_with_1013` fails about two runs in three on Windows, because the `flood` fixture prints before the reading stream opens and those bytes reach it in the snapshot rather than as program bytes; the fixture should wait for a line before it floods, as `query` does. Live pass on Windows 11, debug build on its own home: split both ways, split refused while zoomed, zoom and unzoom, close pane, undo close pane (after fix 2), new tab, tab activation by click, close tab and its undo, a divider drag (one `session.json` write, the released ratio held), a pane header onto another pane's center (swap) and onto an edge, and a window restart that restored the layout from the server; `lease_calls` and `adopt_calls` read 0 throughout, and frames captured during a split show the new pane fading and growing in while the old one shrinks. Open: in a linked window, the undo of a pane whose session is already shown in another view opens a fresh shell without the toast that says so, because the toast reads the window's undo history; the smallest fix carries that fact in the `layout.apply` answer. Undoing a closed tab with the shortcut in a linked window skips the sidebar expansion and the worktree recheck the window ran for a reopened tab. Wording corrected: "a window with no server keeps its local model" in 1.10 holds only when no home or endpoint resolves; once linked, a window whose server stops answering queues its gestures and drops them on reconnection. |
| 1.12 | 2026-12-15 | Arthur Jean | Undo follows Rex, decided by Arthur after the open item of 1.11: nothing is ever replaced by a fresh shell. Measured on a throwaway Rex server (`tasks/rex-re/pane-close.md`, local evidence): a held block is out of the session and cannot be shown, written to, moved or claimed; undo brings back the newest close that can still come back and skips one whose program ended or whose hold expired; a window comes back with its surviving blocks only; an empty history answers `not_found` "nothing to undo". Ported in `crates/paneflow-layout`: `undo_close` skips a record with nothing left and fails `not_found` when none is left; a pane keeps only its held live sessions and its Markdown surfaces; a record whose sessions all ended or expired leaves the history; a closed tab comes back without its ended panes, their neighbors sharing the space; a pane whose tab is gone or changed worktree comes back in a new tab of its workspace on its own worktree (0.20.0 put it in the active tab and replaced its session with a fresh shell); a pane of a workspace closed since cannot come back (0.20.0 put it in the shown workspace); undo ends a zoom (Rex: "a zoom on another block there ends") instead of refusing; `split`, `add_surface`, `open_tab` and `bind_session` refuse a session held for undo (`not_found`); `close_tab` without its sessions records nothing (0.20.0 reopened it with fresh shells); `close_workspace` drops the closes made in it and stops their held sessions. The server asks the host which held programs still run before an undo (`LayoutAuthority::forget_ended_holds`). This removes the open item of 1.11: the shown-elsewhere case no longer exists, so no toast and no protocol change are needed; a refused undo already reaches the "No closed pane to restore" toast, and the `pane.focused` event of the answer names where the undo landed. Proof: `undo_skips_a_close_whose_program_ended_and_a_held_session_shows_nowhere_else` (`crates/paneflow-server/tests/workspace_view.rs`, real server and host; it fails without `forget_ended_holds`, the undo then bringing back the ended program), the model tests of `crates/paneflow-layout/tests/undo.rs` and `model.rs`, and `pin_undo_after_the_hold_brings_nothing_back_and_says_so`. Kept departure: a pane comes back next to the first pane of its tab, where Rex puts it back at its recorded sibling, or in a new window when that sibling is gone. `docs/layout-gesture-checklist.md` follows: the expiry, workspace and shown-elsewhere lines are rewritten, and lines for an ended program, a held session refused elsewhere, a tab closed with its sessions stopped and a pane whose tab is gone are added. |
| 1.13 | 2026-12-15 | Arthur Jean | EP-005 reviewed again after the live pass of `docs/layout-gesture-checklist.md` on Windows, and certified DONE. Two defects found live, each fixed with a test that failed before its fix. (1) `layout.apply` accepted a surface with nothing behind it: a `markdown` surface without a `path` was built, the window could not draw it and fell back to a fresh shell, so one API call spawned a `pwsh` no surface named. `build_surface` (`crates/paneflow-layout/src/ops.rs`) now refuses, with `invalid`, a surface that is neither a terminal nor a Markdown document with a path (`layout_apply_refuses_a_surface_that_is_neither_a_terminal_nor_a_document_with_a_path`, `crates/paneflow-server/tests/workspace_view.rs`, real server). (2) A tab moved to another workspace lost its panes when the window read the source view before the destination view. Events and view reads travel on two connections and the server gives each workspace its own revision, so the window rendered the source view at once and, for one frame, the tab existed nowhere: `prune` dropped its pane entities, a detached window closed as orphaned, the panes came back as new terminals titled "Shell", and the saved placement left `window-state.json` while the server still marked the pane detached. This is how pane 1173 lost its placement in the first live pass. The window now holds the render while a view loses a surface no other held view shows, or shows a surface another held view still holds, and first re-reads every other workspace and the list (`LayoutSync::absorb_view`, `src-app/src/app/layout_bridge/sync.rs`). Proof: `pin_a_tab_moved_to_another_workspace_keeps_its_detached_pane_when_the_source_view_lands_first` (`src-app/src/app/layout_pins/worker.rs`, real in-process server; before the fix the window showed a new pane entity and the saved placement was empty) and two unit tests of `LayoutSync`; live, the detached window now stays open through the same drag. Checklist: every line observed on Windows, except the restart after the update from 0.20.0, deferred to EP-007, which builds the update path; the worktree half of the gone-tab undo line is proven by a model test only. Linux and macOS have not been run by hand. Open point, not blocking, recorded as Q5: the window never reads the `detached` flag of a server view. |
| 1.14 | 2026-12-16 | Arthur Jean | Frozen. EP-006 to EP-012 (US-042 to US-078) are superseded by `tasks/rex-client-server/brief.md` and its `tasks.md`, which plan the work in waves of reviewable tasks; wave 1 covers EP-006. The status file is removed. |

## Problem Statement

Paneflow runs three processes that each own part of the state and talk through three private protocols. Users pay for it in four ways:

1. **Every app update ends every running program.** The host accepts only a client of the exact same protocol, engine and source SHA (`crates/paneflow-host/src/protocol.rs:141-175`). After an update, each pane's link ends as incompatible and the only way forward is "Stopping the incompatible local host" (`src-app/src/terminal/view/host_attach.rs:420-445`), which shuts the host down with `force: true` (`crates/paneflow-host/src/bootstrap.rs:360-371`) and ends every agent and shell.
2. **Scripts and agents get different answers depending on whether a window is open.** Each method carries an owner (window, worker or host) and the CLI routes by it (`crates/paneflow-api/src/descriptor.rs:8-12`, `src-app/src/cli/router.rs:56-73`). Twenty methods are owned by the window, `surface.read` and `surface.list` among them: with no window open they fail or fall back to the host's narrower answer (`HOST_FALLBACK`, `crates/paneflow-api/src/methods/mod.rs`).
3. **Two layout models must be kept in agreement.** The window applies every op to its own model first, then syncs with the worker through `LayoutSync` phases, pending counts, divergence detection and resync (`src-app/src/app/layout_bridge/mod.rs:127-135`, `sync.rs:13-38`, D7 in `AGENTS.md`), and the worker leases IDs (`layout.lease_ids`) only so the window can invent them for its predictions: 4,267 lines in `layout_bridge/` exist to reconcile them.
4. **No other machine can reach Paneflow.** Every endpoint is a local socket or a named pipe.

Behind them sit the costs of the split itself: the worker writes `session.json` while attached and the window writes it otherwise; the window encodes keys with its replica's copy of the terminal modes (`src-app/src/terminal/ghostty_session/attached_runtime.rs:723`) while the Lua runtime that declares bindings runs in the worker (`crates/paneflow-serve/src/config_runtime.rs:67-146`); terminal bytes travel base64 inside JSON lines (`crates/paneflow-host/src/protocol.rs:21,186`), and nothing places a resize at the byte where the server's terminal applied it.

Rex, the reference Arthur chose, answers each point with one design (R1, R2): one server owns everything that outlives a window; every client (app, CLI, scripts, agents, other machines) uses the same public, self-describing API over HTTP and WebSocket; the app is a view that never predicts; the server encodes keys; negotiated API revisions decouple versions; the same protocol runs over a local socket, a tailnet, SSH or a paired device.

Who: every user who updates Paneflow (point 1), every agent and script driving Paneflow through the CLI (point 2), and every user who works across machines (point 4).

**Why now:** on 2026-12-14 Arthur asked to rebuild Paneflow's client/server system on Rex's model and settled the three choices that were his (D1 to D3). The terminal protocols already follow Rex to the letter (`tasks/prd-rex-protocol-alignment.md`, `tasks/prd-rex-pane-info.md`), so the process model is the remaining divergence, and each release until it changes ends every user's running programs.

## Overview

**One server (D1, TD-01, EP-002).** The host and the worker become one process, the server, still shipped as the `paneflow-host` binary. It owns workspaces, tabs, layout trees, terminals, focus, undo, agent state, usage, prompts, grants, Program Resume, the keymap and Lua actions, and persistence. While the clients move over, it keeps answering the old line-JSON endpoints, so the app works at the end of every epic (TD-04).

**One public protocol (TD-02, TD-03, EP-001).** The server's endpoint speaks HTTP/1.1. `GET /api/control` upgrades to a JSON WebSocket with Rex's envelope: `hello` and `welcome`, gap-free event `seq`, the response-carries-seq merge rule, ordered methods, reconnect tokens with a 60 s grace, and negotiated API revisions that the server translates (TD-07). `GET /api/data` upgrades to one binary WebSocket per terminal. `GET /api/help` and `GET /llms.txt` describe every method from the same descriptors that authorize them. `POST /api/call` is a one-shot lane for the size-capped helper binaries (TD-06).

**Terminal streams as Rex (TD-08, EP-003).** A data stream opens with a one-time ticket, starts with a libghostty snapshot of the server's terminal, then carries the program's bytes. Resize, theme, clear, reset and exit travel in-band as `ESC _ paneflow1;<nonce>;<json> ESC \`, inserted where the server's parser is at ground, so every replica applies them at the byte where the server did. A dropped stream resumes by byte count for 60 s.

**Every client is equal (EP-004).** The app, the CLI, scripts, Lua `paneflow do` and agents call the server the same way. The existing `paneflow api list|describe|call` reads the server's own description instead of routing by owner, and the server exports `PANEFLOW_SERVER` into every terminal.

**The app is a view (TD-09, EP-005).** It reads `workspace.view` whenever the server announces a higher revision, and sends layout requests without applying them first. D7 is abandoned. Only a tab close removes the tab at once, as Rex does. Motion keeps animating from the displayed rects.

**Keys and ownership on the server (D2, TD-10, TD-11, EP-006).** The app sends `client.key` with the raw key. The server gives Lua bindings the first chance, then encodes the key with its own terminal's modes. The keymap (defaults, `init.lua`, `paneflow.json` shortcuts) lives on the server. A surface follows the size of the client that owns it.

**Updates never end programs (D1, TD-12, EP-007).** The server runs from a versioned copy under `PANEFLOW_HOME`, so an app update leaves it running, and a newer app talks to an older server through revision translation. Restarting the server is an explicit choice, confirmed by the user, that ends programs; the restarted server restores the workspaces and Program Resume (OSC 7577) brings programs back. There is no PTY handoff.

**Other machines (D3, TD-14 to TD-16, EP-008).** A host list lives on the server. `-S ssh://host` reaches another machine's server through the user's own `ssh`. A tailnet listener admits the server owner's devices. Paired devices connect over TLS with keys the owner confirms by a six-digit code. The app shows workspaces of several servers.

**Validation.** Code epics are proven on Windows 11 and in WSL (Linux clippy and tests). EP-010 validates live on Arthur's Fedora machine, EP-011 on the rented Scaleway Mac, EP-012 brings every CI leg to green.

**Documents this PRD departs from.** `AGENTS.md`: D7 ("every op is applied to the window's own model first"), the worker suite and its assumption A3, the three-process descriptions in the perf gate and work counter sections. `crates/paneflow-host/src/protocol.rs` exact version equality. US-071 updates `AGENTS.md`.

## Decisions by Arthur (2026-12-14)

| # | Decision |
|---|----------|
| D1 | One server: host and worker merged. Updating the app never restarts it; the server translates older API shapes. Restarting the server is an explicit choice that ends programs, which come back through Program Resume. No PTY handoff. |
| D2 | Key bindings and actions are resolved on the server, in Lua (`client.key`, `client.keymap`, `init.lua`). |
| D3 | Remote servers are in scope: TCP, Tailscale, SSH tunnel, paired devices. |

## Non-Goals

- **Wire compatibility with Rex.** Paneflow uses Rex's shapes under its own names (TD-03); a Rex client cannot attach to a Paneflow server, nor the reverse.
- **Keeping the line-JSON protocol for third-party tools.** It was never documented; tools that open the host or worker socket directly stop working at EP-009. The `paneflow` CLI and Lua stay the supported surfaces.
- **PTY handoff across a server restart** (D1).
- **SQLite or any new persistence format.** The host manifest and `session.json` keep their formats, with one writer (TD-13).
- **Installing Paneflow on another machine over SSH** (Rex's `server install`) and installing the server as a boot service. The remote machine must already have Paneflow (TD-14, Q4).
- **A Windows machine as the SSH remote end.** `dial-stdio` is proven against Linux and macOS remotes; Windows `sshd` setups are not validated.
- **A relay service for paired devices.** Pairing reaches the server at addresses it listens on (TD-16, Q1).
- **The dock, files sidebar, diff view, code editor and git panel for a remote server's workspaces.** They stay local-only and say so (TD-17).
- **Browser and mobile clients.** The protocol allows them; none is built.
- **permessage-deflate** on any connection (TD-02, Q2).
- **Rex's other block kinds and their streams**: file system and tunnel blocks, port forwarding, file transfer (`rex.data.bytes.v1`), audio, external block plugins.
- **Per-client Lua scripts** (Rex's client scripts). Bindings come from the server's configuration only.
- **Suspending idle terminals to disk** (Rex's `mux/suspend.go`).
- **Renaming public methods or changing ID formats.** API revision 1 keeps today's method names and IDs.
- **Changes to libghostty.** The server uses the bound `ghostty_terminal_vt_write_until` with the ground boundary (`crates/paneflow-terminal-ghostty/src/engine.rs:353-357`).
- **User documentation on paneflow.dev**, written in the site repository after this PRD.

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - mandatory before every commit and push
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - on the Windows host and on Linux in WSL, because each leg lints only its own `cfg` code
- `cargo nextest run --workspace --locked --profile ci` - on the crates a story touches, in full in EP-010 and EP-012
- `bash scripts/check-source-hygiene.sh` - no comment in Rust, shell or PowerShell, nothing after a test module (R6.1, R6.3)
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in a test (R2.3, R7.2)
- `cargo deny check advisories licenses sources` - for every story that changes `Cargo.lock` (R5.2)
- `bash scripts/check-helper-sizes.sh` - after nextest on Linux x86_64 in WSL, for every story that changes `paneflow-ai-hook`, `paneflow-shim`, `paneflow-resume` or `paneflow-ipc-client` (R5.1)
- `bash scripts/sandbox-matrix.sh --suite identity` - for every story that changes `crates/paneflow-peer/**` or `crates/paneflow-host/src/peer.rs`, run in EP-010 on the Fedora machine, which has KVM
- `bash benchmarks/gates.sh` - for every story that changes a perf gate scenario or a work counter, run in EP-010
- `bash scripts/check-workflows.sh` and `uvx zizmor@1.32.0 --config .github/zizmor.yml --min-severity high .github` - in EP-012, when a workflow changes

## Research Findings

| # | Finding | Source | Shapes |
|---|---------|--------|--------|
| R1 | Rex's server guide. Control: `/api/control` with `rex.control.v1`; `hello` under 512 B (the guide asks clients to stay under it and names no close for a larger one), uncompressed, within 5 s, otherwise the server drops the connection without a close frame; `welcome` with limits, client ID, reconnect token, `resumed`; gap-free `seq`; a response carries the seq of the last event queued; ordered methods (`client.key`, `client.action`, `block.event`, focus and layout changes); error codes `bad_request`, `not_found`, `method_not_found`, `session_not_found`, `conflict`, `not_supported`, `refused`, `client_unavailable`, `too_large`, `revision_too_low`, `timeout`, `internal`; close codes 1001, 1002 (bad subprotocol, first message not a hello, malformed message), 1003 (binary message), 1007 (invalid UTF-8), 1008 (no common revision, backlog), 1009 (size); message 1 MiB, never below 64 KiB; ping every 120 s, 60 s timeout, 3 misses; reconnect grace 60 s; event backlog 8 MiB; `event_dropped`. Data: ticket of 16 B as 22 base64url characters, single use within 60 s, same user; `/api/data`, never compressed; HELLO `0x01`+ticket (17 B), RESUME `0x02`+token+u64 count (25 B), WELCOME `0x81`+token+3 zero bytes+u32 resume window ms+u64 nonce never zero (32 B), REJECT `0x82`+reason, integers unsigned little-endian, bytes after the fixed part ignored; REJECT reasons `0x01` unknown, expired, used or foreign ticket or token, `0x02` already connected, `0x03` stream unavailable or RESUME counted fewer bytes than sent, `0x04` limit, `0x05` malformed, late or RESUME counted more bytes than sent, `0x06` server failure, `0x07` wrong subprotocol; client messages after WELCOME ignored; messages of 1 to 65,536 B whose boundaries mean nothing; in-band `ESC _ rex1;<nonce>;<json> ESC \` with the nonce in decimal, types `resize {cols, rows, cell_width_px, cell_height_px, owner}` (one right after the snapshot), `theme {foreground, background, cursor, palette, scheme}` (colors `RRGGBB` or `#RRGGBB`, palette entries `index=RRGGBB`), `child_exited {exit_code}`, unknown types skipped; resume within 60 s counting every stream byte the client used, not the WELCOME; close codes 1000 (stream ended), 1001 (keepalive timeout, provider canceled), 1008 (no provider), 1011 (provider failed), 1013 `data reconnect required` (also when more output piled up while the client was away than the server could keep), 4000 `block closed` (do not reconnect); a REJECT is followed by a close with 1002, 1008, 1011 or 1013, and after a refused RESUME the client starts over with a new ticket. Input: `block.event {event {type, payload}}`, ordered with `client.key` and never seen by Lua bindings; a client may send only `key`, `paste {text}`, `mouse`, `wheel` and `focus {action: in or out}`, the guide giving no payload for `mouse` and `wheel`; without bracketed paste each newline becomes a carriage return; a wrong payload or an unknown type fails `bad_request`. Views: `session.view` with a revision, `session_view_changed {revision}` without the view. Keys: `client.key {key {key (W3C KeyboardEvent code in snake_case), mods ("+"-joined shift, ctrl, alt, super, caps_lock, num_lock, *_side), consumed_mods, text, unshifted_codepoint, composing, action press, release or repeat}, prefix}`; bindings from the client's scripts then the configuration file get the key first; "A Lua function bound to a key may run for 5 seconds. If it raises an error or runs longer, the call fails and the key doesn't reach the block." `client.perform` waits `timeout_ms`, default 10000, capped at 30000. Ownership `session.own_block {take, request}`. Built-in Tailscale serves an HTTPS listener | `tasks/rex-re/api/llms.txt` (lines 580-720 for the control close codes and data connections, 1300-1325 for `block.event`, 1600-1660 for `client.key`), rendered on 2026-12-14 by an isolated server of `rex.exe` sha1 c07d5191 (local evidence) | TD-02 to TD-11, EP-001, EP-003, EP-005, EP-006 |
| R2 | Rex binaries: the client applies the view without predicting (`remote_apply_view` 0x140295900), sends layout requests as plain calls (`remote_new_split` 0x1402bc010), removes a closed tab at once (`remote_close_window` 0x1402c0390), sends keys raw (`remote_send_key` 0x1402c94d0), takes ownership then resizes (`remote_send_resize` 0x1402c2bc0), parses `_rex1;` before feeding its replica (`remote_block_reader` 0x1402c9bd0), and retries a stream with a backoff from 0.25 s doubling to 5 s (`remote__restart_block` 0x1402a4f10). The server schedules resize, theme, clear and reset as ground mutations (`mux/ground.go`), answers terminal queries itself (`answerQueryLocked`), translates older revisions (`sdk/apihistory/rNNNN_*.go`), creates its Unix socket with mode 0600, signals readiness to the process that started it through an inherited pipe (`REX_SERVER_READY_FD`), and persists over SQLite (`mattn/go-sqlite3`) plus a generation snapshot store. Update strings: "The running Rex server is out of date.", "Restart Rex Server?", "Updating restarts the server and ends everything running in your sessions." | `tasks/rex-re/client-server.md` (local evidence) | TD-08 to TD-13 |
| R3 | Rex over SSH runs the user's own `ssh` (keys, agent, `ssh_config`, `known_hosts`), asks the remote `rex` where its server listens and starts the login user's server if none runs; ssh cannot prompt, so a missing key fails with an `ssh:`-prefixed detail; the bridge is `rex __internal dial-stdio`; remote install is Linux-only. When `REX_SERVER` does not answer, Rex uses the local machine's server without an error | `tasks/rex-re/api/agent-skill.md`, strings of `rex.exe` (local evidence) | TD-14, US-031, EP-008 |
| R4 | Rex pairing: `server.pairing.open`, `confirm`, `reject`, `close` and `remove`; device IDs `nodekey:<64 hex>`; a six-digit code both sides show, which the owner checks before confirming; a link `rex://pair?a=…&n=<name>&t=…` (the guide does not define `a`) valid five minutes, voided with any waiting device by the next `open`, and closed by the first confirmation, so it pairs one device; one request waits at a time; methods accepted only over the local socket or pipe (403 elsewhere); `open` may take up to 30 s while pairing comes online. The server reaches paired devices through relays Superlogical runs: package `pairing/relaylist` fetches `relays.superlogical.com/v1/relays.json`, `pairing/tunnel.(*Dialer).WaitRelays` waits for them, and Tailscale's DERP relay client (`derp/derphttp`) is linked in. `hosts.put`: labels unique ignoring case, at most 64 characters, no outer spaces; Unix socket and named pipe endpoints refused | `tasks/rex-re/api/llms.txt` lines 2470-2625; strings of `rex.exe` sha1 c07d5191, read 2026-12-14 (local evidence) | TD-16, Q1, US-057, US-064, US-065 |
| R5 | Paneflow today: host and worker serve each connection on its own OS thread with no async runtime and no HTTP or WebSocket code in the workspace (`crates/paneflow-host/src/server.rs:102-104,339-364`, `crates/paneflow-serve/src/server.rs:626-629,686-725`); pane endpoints fix a `Pane` principal by listener (`crates/paneflow-host/src/pane_endpoint.rs:25,41-58`), the main endpoint classifies the peer (`peer.rs:266-359`) and a non-pane caller claims `Window` by its hello name (`peer.rs:131-139`); the host reads grants through a file the worker publishes (`crates/paneflow-host/src/pane_grants.rs:23-60`); the helpers send one line-JSON call with a 350 ms deadline through `paneflow-ipc-client` (`crates/paneflow-ai-hook/src/transport.rs:5-50`, `crates/paneflow-resume/src/attempt.rs:11-14,64-70`); the host resolves `paneflow-ai-hook` beside its own executable (`crates/paneflow-host/src/helpers.rs:5,51`); Lua runs in the worker; descriptors derive JSON Schema with `schemars` (`crates/paneflow-api/src/descriptor.rs`); the CLI already has `paneflow api list`, `describe` and `call`, which route each method to the process that owns it (`src-app/src/cli/api_cmd.rs`); the engine binding writes up to the ground boundary (`engine.rs:353-357`); `session.json` is schema 3 (`crates/paneflow-config/src/schema/session.rs:5`); `paneflow-serve` depends on `paneflow-host` | Read-only map of `9a4cf156`, 2026-12-14 | TD-01, TD-02, TD-05, TD-06, TD-08, TD-10, TD-13 |
| R6 | A no-op worker round trip on one connection: median 17.1 us, p95 19.2 us (Fedora, `gates` profile); one 60 Hz frame is 16,667 us | `AGENTS.md`, "Measurement of 2026-11-21 (US-050)" | TD-09, A6 |
| R7 | tungstenite 0.29: handshake on any `Read + Write` stream with a callback that reads the request and sets `Sec-WebSocket-Protocol`; public frame types; pongs queued automatically, keepalive pings left to the caller; no permessage-deflate. interprocess 2.4.3: async only through tokio; Windows `security_descriptor`, Unix `mode`, `PeerCreds`, `client_process_id`. mlua 0.12.2 with lua54: `set_hook` with `every_nth_instruction` stops a script and `pcall` cannot catch it; a deadline checked in that hook gives a wall-clock limit; `set_interrupt` and `sandbox()` exist only for Luau | Context7 `/snapview/tungstenite-rs`, `/mlua-rs/mlua`; crate sources in the local cargo registry | TD-02, TD-10 |
| R8 | Embedding Tailscale outside Go: `libtailscale` (BSD-3, cgo archive needing Go at build time, no WhoIs call, a POSIX-only `socketpair` in `fd_other.go` suggests no Windows build, unconfirmed); `tailscale-rs` in Tailscale's organization supports Windows x86_64, Linux and macOS arm64 but is work in progress, pre-1.0, gated by `TS_RS_EXPERIMENT`, without WhoIs; the system `tailscaled` answers `/localapi/v0/whois` over an owner-only socket or pipe | github.com/tailscale/libtailscale, github.com/tailscale/tailscale-rs, pkg.go.dev `tailscale.com/ipn/localapi`, read 2026-12-14 | TD-15, US-062 |
| R9 | Zed's remote development runs the system `ssh`, requires an exact server version match, and can upload the server binary over SSH | zed.dev/docs/remote-development, read 2026-12-14 | TD-14 |
| R10 | Local server security: check `Origin` on every WebSocket handshake against an exact list and never accept `null`; on loopback TCP also check `Host` against DNS rebinding; a named pipe created without a security descriptor grants read to Everyone, so pass an explicit DACL; `FILE_FLAG_FIRST_PIPE_INSTANCE` detects a squatted name; `PIPE_REJECT_REMOTE_CLIENTS` refuses SMB clients | OWASP WebSocket cheat sheet, CWE-1385, GitHub Security blog on localhost and DNS rebinding, Microsoft `CreateNamedPipe` docs, read 2026-12-14 | TD-05, US-002, US-067 |
| R11 | The caller identity suite runs on Ubuntu 22.04 (kernel 5.15, the `SO_PEERCRED` fallback) and 24.04 (kernel 6.8, `SO_PEERPIDFD`), plain and with `/proc` `hidepid=2`; the persistent suite's W03 measures one 32 MiB flood through a follower and runs ten `stream` fixtures at 1 MiB/s each; the terminal bench corpus is `deterministic_streams()` in `src-app/src/terminal/bench_corpus.rs`; `docs/layout-gesture-checklist.md` gives each layout gesture with the result it must give | `AGENTS.md`, `docs/layout-gesture-checklist.md` | US-020, EP-005, US-072 |
| R12 | A short code compared by a person authenticates a key exchange only if neither side can choose its contribution after seeing the other's: ZRTP sends a hash commitment to its Diffie-Hellman value before the exchange, and Bluetooth LE Secure Connections numeric comparison commits to a nonce before revealing it; with the commitment, a six-digit code leaves an attacker one chance in a million per attempt | RFC 6189 (ZRTP): section 5.1.6 on the SAS rendering read verbatim, section 4.4.1.1 on the hash commitment read through a fetched summary, 2026-12-14; Bluetooth Core Specification, LE Secure Connections numeric comparison, from model knowledge | TD-16, A12, US-065 |

Before implementing a story that rests on R1 to R4, re-read the cited part of `tasks/rex-re/api/llms.txt`; if a newer Rex build is installed, render its guide again with the throwaway-server recipe in `tasks/rex-re/client-server.md` (never against Arthur's live Rex server). Not verified: whether `libtailscale` builds on Windows (US-062), whether compressing the data streams would leak anything (Q2), whether Win32-OpenSSH runs `dial-stdio` cleanly (A7); R12's commitment rule (RFC 6189 section 4.4.1.1) was read through a summary, not verbatim, and its Bluetooth source comes from model knowledge: re-read both before US-065 starts.

## Technical Decisions

**TD-01: one server process, shipped as `paneflow-host`.** Options: (a) keep host and worker; (b) one binary for server, CLI and app, as Rex's `rex` holds server and CLI; (c) the worker's crate linked into the host's process. Chosen: (c), per D1. (b) would load GPUI into the server for no gain. A new crate `crates/paneflow-server` holds the binary, because `paneflow-serve` depends on `paneflow-host` (R5) and a binary in either would make a cycle. The binary keeps the name `paneflow-host` so no package format, signing step or `CRATE_LICENSES.md` root changes (R8.4); Q3 asks whether to rename it.

**TD-02: HTTP/1.1 and WebSocket over the existing local endpoints, one thread per connection.** Options: (a) async-tungstenite on smol; (b) soketto, the only runtime-agnostic library with deflate; (c) tungstenite's frame types over the two halves of a split `interprocess` stream, with `httparse` (already in `Cargo.lock`) to route the request head. Chosen: (c). interprocess has no async API outside tokio and Windows pipes complete rather than signal readiness (R7), so (a) and (b) need blocking adapters, that is threads anyway, and the server already runs one thread per connection (R5). A reader thread and a writer thread per WebSocket let events flow while requests are read (A1). Unordered requests run on one server-wide pool of `std::thread::available_parallelism()` threads (A11). No permessage-deflate: tungstenite lacks it (R7) and Rex never compresses data connections (R1); Q2 stays open for remote links.

**TD-03: Rex's shapes, Paneflow's names.** Subprotocols `paneflow.control.v1` and `paneflow.data.terminal.v1`, the in-band prefix `paneflow1`, Paneflow's vocabulary (workspace, tab, pane, surface for Rex's session, window, pane, block) and today's method names as API revision 1. Superlogical's names belong to Superlogical, and keeping the public method names keeps every documented CLI command and script working. Field formats follow R1 wherever Rex defines one. Where R1 is silent Paneflow chooses, and says so: a `hello` over 512 B closes with 1009, Rex's size code; a surface that closes ends its streams with 4000 `surface closed`, Rex's `block closed`.

**TD-04: the server serves the old endpoints until EP-009.** Options: a big-bang switch on a branch, or a strangler. Chosen: strangler. Each epic moves one client path; the merged server answers both protocols from the same state, so the app and the CLI work at every epic's end and `main` stays releasable. EP-009 removes the old endpoints.

**TD-05: caller identity survives one endpoint.** Pane endpoints keep fixing a `Pane` principal by listener and now speak the same HTTP protocol; the main endpoint keeps classifying peers (`PeerClassifier`), now in-process; a non-pane caller whose `hello` declares `client.kind: "app"` is the `Window` principal, as the name prefix claims it today (R5). Every refusal in `crates/paneflow-api/tests/decision_table.txt` stays; the worker principal and the grant mirror's `GrantsUnsynced` refusal disappear with the worker. Named pipes get an explicit owner-only DACL, `FILE_FLAG_FIRST_PIPE_INSTANCE` and `PIPE_REJECT_REMOTE_CLIENTS` (R10); Unix sockets get mode 0600, as Rex's (R2). Remote principals follow the same rule: a paired device or the tailnet owner is `Window` only when it declares `app`, otherwise `External`, so R4.2 and R4.3 hold for remote callers.

**TD-06: a one-shot lane for helpers.** `POST /api/call` takes `{api_revision, method, payload}` and answers one JSON response, with the same authorization. In `paneflow-ipc-client`, the line-JSON `host_control` transport that `paneflow-ai-hook` and `paneflow-resume` use is replaced by a minimal HTTP/1.1 POST written over the same local socket, with no new dependency, so the size caps hold (R5.1, A8) and the 350 ms deadline stays (R5). Rex has no such lane; it is a departure for R5.1.

**TD-07: negotiated API revisions.** `hello` sends `api_revision` and `api_min_revision`; `welcome` picks the newest common revision; a call needing a newer revision fails `revision_too_low`, and no common revision closes with 1008 (R1). The server translates older shapes with one module per shape-changing revision under `crates/paneflow-api/src/history/`, each with an `up` and a `down` JSON rewrite (R2). Revision 1 is the first public revision. Unknown fields, message types and events are ignored on both sides.

**TD-08: terminal data streams as Rex.** Tickets, the binary handshake, snapshot then bytes, in-band messages, resume and close codes follow R1 field for field. Paneflow adds two message types for the ground mutations Rex applies without a message (R2): `clear {}` and `reset {}`, which a replica applies with the same engine call the server used. The server answers terminal queries; replicas never send anything back. A stream retains at most 8 MiB of unread output per client (A10).

**TD-09: the app is a view.** Options: (a) keep D7's local-first apply; (b) Rex's re-read on revision. Chosen: (b). A local round trip costs 17 us against a 16,667 us frame (R6), the app already animates layout from displayed rects (`src-app/src/app/pane_motion.rs`), and prediction is what forces leases, divergence detection and resync. The view is per workspace, `workspace.view {workspace_id}` with its own revision, plus `workspace.list` for the sidebar, so a change re-reads one workspace, as Rex's per-session view does. The view carries structure only: terminal titles, program status and agent state arrive as events and never bump a revision. `layout.apply` stays as the app's ordered mutation entry, the server assigns every new ID, and `layout.lease_ids` and `layout.adopt` go away. A tab close removes the tab at once (R2).

**TD-10: keys and the keymap on the server (D2).** While a terminal pane is focused, the app sends every key as `client.key` with R1's fields (ordered). The server matches its keymap, built from the built-in defaults, then `init.lua`, then `paneflow.json` shortcuts (today's priority, `src-app/src/keybindings/apply.rs:221-294`); runs a bound server action or Lua function; sends a bound client action back to that client as a `client_action` event; or encodes the key with its terminal's modes through `crates/paneflow-terminal-ghostty/src/encode.rs`. While a non-terminal element (a text field, the code editor) is focused, the app matches the chord against its cached `client.keymap` and sends `client.action` for a bound action; any other key stays with GPUI. A Lua function bound to a key may run 5 s, as in Rex (R1), enforced by an instruction hook that checks the deadline (R7); an error or overrun fails the call, the key does not reach the terminal, and `config_error` reports it. Pointer, paste and focus input travel as `surface.event {workspace_id, surface_id, event {type, payload}}`, Rex's `block.event` (R1): `paste {text}` and `focus {action}` as in Rex, and, where Rex's guide gives no payload, `mouse {action: press, release or motion, button: left, middle, right or none, x_px, y_px, mods}` and `wheel {delta_x, delta_y, unit: lines or pixels, x_px, y_px, mods}`, positions in pixels from the surface's top-left corner and `mods` in `client.key`'s format; the server converts pixels to cells with the owner's cell size.

**TD-11: a surface follows its owner (R1, R2).** `surface.own {mode: take|request}`; only the owner's `terminal.resize` applies; when the owner leaves, the most recent claimant takes over; a reconnecting owner gets it back within the 60 s grace; `surface_owner_changed` reports every change.

**TD-12: the server outlives app updates (D1).** The app and the CLI start the server from a copy under `PANEFLOW_HOME/server/<version>-<build-id>/`, owned by `crates/paneflow-home` (R1.5), holding `paneflow-host` and the helpers it resolves beside itself (`paneflow-ai-hook`, `paneflow-shim`, `paneflow-resume`), so an installer never replaces a running binary. The server signals readiness through an inherited pipe, as Rex does (R2, A13). A newer app talks to an older server when their revisions overlap. When they do not, or when the app needs a newer revision, it says "The running Paneflow server is out of date." and offers "Restart server", confirmed by "Restarting the server ends everything running in your workspaces. Programs that report Program Resume come back." Copies no server runs from are deleted at the next start. The first release of this PRD meets a legacy host that speaks only line-JSON; the same confirmation comes before it is stopped.

**TD-13: persistence keeps its formats, with one writer.** The host manifest (schema 1) and `session.json` (schema 3) stay; the server is their only writer, and the app writes only `window-state.json`. Rex's SQLite store (R2) would replace formats that have no measured problem and need a migration.

**TD-14: SSH through the user's `ssh`.** `-S ssh://[user@]host[:port]` runs the system `ssh` (OpenSSH, Win32-OpenSSH on Windows) with `BatchMode=yes`, executing `paneflow __internal dial-stdio` on the remote; that command starts the login user's server if none runs and bridges stdio to its endpoint (R3). One `ssh` process per connection and no ControlMaster, which this design does not need and whose Win32-OpenSSH support is unverified (A14). No `russh`: the user's keys, agent, `ProxyJump` and `known_hosts` apply (R3, R9). The remote end needs Paneflow installed; the client checks the revision overlap, not an exact version.

**TD-15: the tailnet behind a validation story.** Options: (a) embed `tailscale-rs`; (b) embed `libtailscale`; (c) listen on the address of the system `tailscaled` and identify callers with its LocalAPI WhoIs. (b) is ruled out: Go at build time and no WhoIs (R8). US-062 measures (a) on the four shipping targets. Rule: adopt (a) only if it builds on all four, joins a tailnet, accepts, identifies the caller's owner, and runs without `TS_RS_EXPERIMENT`; otherwise ship (c). (a) serves HTTPS on port 443 of its node, as Rex's built-in Tailscale does (R1); (c) serves plain HTTP on the port `server.tailnet.port` names, which the user must set, since WireGuard already encrypts the tailnet. Either way the caller's Tailscale user must own the server's node (Rex's `tailscale_owner`); anyone else gets 403.

**TD-16: pairing without a relay.** Rex reaches paired devices through relays Superlogical runs (R4); Paneflow runs no service, so a device connects to the addresses the server listens on, and Q1 asks whether to add relays. The server and each device hold an Ed25519 key. A device ID is `ed25519:` followed by the 64 hex digits of its public key, and the server key fingerprint is the SHA-256 of the server's 32-byte public key. `server.pairing.listen` (TD-18) lists the addresses the pairing listener binds; with none set, `server.pairing.open` fails `not_supported`. The link is `paneflow://pair?a=<comma-separated host:port>&k=<fingerprint>&n=<name>&t=<token>`, the fingerprint and a 16-byte one-time token in base64url without padding. The device connects over TLS 1.3 (rustls, already in `Cargo.lock`) and accepts only a self-signed certificate over the key whose fingerprint the link carries; the server generates it with `rcgen`. Pairing then commits before it reveals, so that no one can try keys offline toward a known code (R12):

1. The device sends the token, its public key and `C = SHA-256("paneflow-pair-commit" ‖ device key ‖ Nd)` for a fresh 32-byte nonce `Nd`.
2. The server answers with a fresh 32-byte nonce `Ns`.
3. The device sends `Nd`; the server refuses the request unless it matches `C`.

Both sides then show the first 8 bytes of `SHA-256("paneflow-pair-code" ‖ fingerprint ‖ device key ‖ Nd ‖ Ns ‖ token)`, read as a little-endian u64, modulo 1,000,000, as six digits with leading zeros (A12). One request waits at a time, as in Rex (R4): while one waits, a device presenting the link is refused with `conflict`. The owner confirms on the server's local endpoint (R4). A paired device then authenticates with a client certificate over its key. The test vectors of US-065 are fixed inputs whose expected codes come from Python's `hashlib`, independent of the Rust code.

**TD-17: dock features stay local.** The dock, files sidebar, diff, editor and git panel read the local file system through the local `git` (R1.4). For a workspace of a remote server they are disabled and say "Available for workspaces on this machine." Remote file access is a later PRD.

**TD-18: listeners and server addresses.** The server reads these keys of `paneflow.json` at start:

| Key | Type | Effect |
|-----|------|--------|
| `server.listen` | array of `tcp://<loopback address>:<port>` | Plain HTTP and WebSocket listeners on loopback. A non-loopback address is refused at start and logged: loopback TCP carries no peer identity, and only a paired key or tailnet admission authenticates a remote caller |
| `server.allow_anonymous` | boolean, default false | Required by `server.listen`: every local user can reach a loopback port, and its callers are `External` (TD-05) |
| `server.allowed_origins` | array of exact origins | Origins a loopback handshake may carry. A handshake without `Origin`, from a non-browser client, is accepted; `null` and any other origin get 403 (R10) |
| `server.tailnet.enabled` | boolean, default false | Starts the tailnet listener of TD-15 |
| `server.tailnet.port` | integer | Port of the system-`tailscaled` backend, which requires it; the embedded backend serves 443 |
| `server.pairing.listen` | array of `<host>:<port>` | TLS listeners for paired devices (TD-16), on any address |

`-S` and `PANEFLOW_SERVER` take one of: `unix://<path>` or `npipe://<name>` for a local endpoint; `ws://<host>:<port>` for a loopback listener or the system-backend tailnet listener (its MagicDNS name and `server.tailnet.port`); `wss://<host>` for the embedded-backend tailnet listener; `ssh://[user@]host[:port]` (TD-14); or a label from the host list, which resolves to the first of that host's endpoints that answers. A paired server is reached through the host-list entry a `paneflow://pair` link creates.

## Assumptions & Constraints

| # | Assumption | Risk | Validation |
|---|------------|------|------------|
| A1 | tungstenite's frame types run over the two halves of a split `interprocess` stream, reading and writing at once, on a named pipe and a Unix socket | High | US-001 |
| A2 | Writing up to the ground boundary with `ghostty_terminal_vt_write_until` gives a byte offset where an in-band message leaves the server terminal and a replica in the same state | High | US-021 |
| A3 | The server's encoding of a `client.key` equals the bytes the replica encodes today for the same terminal modes | High | US-042 |
| A4 | A server started from a copy under `PANEFLOW_HOME` keeps running through an MSI update on Windows, a package update on Linux and an app replacement on macOS, and the macOS copy keeps a valid signature | High | US-053, US-075 |
| A5 | An embedded tailnet node is buildable on all four targets | High | US-062 |
| A6 | A layout request over the local endpoint, from the app's request to the applied view, completes within one 60 Hz frame (16,667 us, R6) | Medium | US-073 records it (a measurement, not a test budget, R2.3) |
| A7 | Win32-OpenSSH runs `ssh` non-interactively with `BatchMode=yes` and carries binary stdio intact | High | US-058 |
| A8 | A hand-written HTTP POST keeps `paneflow-ai-hook` and `paneflow-resume` under their caps | Medium | US-030 |
| A9 | A request head of at most 8 KiB, complete within 5 s (Rex's hello and data handshake deadline, R1), fits every legitimate client | Low | US-002 |
| A10 | 8 MiB of unread output per data client, the size of Rex's control backlog because its guide gives no stream size, is enough that no stream closes with 1013 during the live pass of US-074 | Medium | US-022 proves the mechanism; US-074 counts the 1013 closes |
| A11 | With unordered requests on a server-wide pool of `available_parallelism()` threads and ordered requests on each connection's own thread, no ordered request waits for unordered work | Low | US-005 |
| A12 | With the commit-reveal exchange of TD-16, an attacker who saw a link matches the code the owner checks with probability one in a million per link, and a link pairs at most one device | High | US-065 |
| A13 | A readiness pipe passes to the detached server on Windows through the explicit inherited-handle list Paneflow's detached spawn already uses | Medium | US-051 |
| A14 | Win32-OpenSSH may not offer ControlMaster; spawning one `ssh` per connection needs no multiplexing | Low | US-058, run from a Windows client |

Constraints: the binary stays `paneflow-host` (TD-01); the old endpoints stay until EP-009 (TD-04); no comment in source (R6.1); every number in this PRD comes from R1 to R11, a rule in `RULES.md`, or the table above.

## Edge Cases & Error States

| Case | Behavior | Story |
|------|----------|-------|
| A control connection drops without a close frame | The server keeps the client 60 s; a `hello` with the token resumes it (`resumed: true`, new token); events in the gap are lost, `seq` restarts at 1, the client re-reads its state | US-006 |
| The token comes after 60 s | A new client; ownership and attachments are gone | US-006 |
| A client stops reading control events | Past 8 MiB of backlog the server closes with 1008 `event backlog exceeded` | US-004 |
| A request is in flight when a connection drops | It may have run; the client re-reads rather than retrying blindly | US-006 |
| A data client lags | It never blocks the PTY or another client; past 8 MiB unread it is closed with 1013 and restarts from a snapshot | US-023 |
| A program prints `ESC _ paneflow1;...` | Without the stream's nonce, the replica treats it as program bytes | US-021 |
| A surface closes while streamed | The stream ends with 4000 `surface closed`; the client does not reconnect | US-022 |
| The app is newer than the server | Revisions overlap: the server translates. No overlap: the out-of-date notice; nothing ends without consent | US-052, US-053 |
| The first start meets a legacy host | The one-time restart confirmation; declining quits the app and leaves the host running | US-055 |
| A Lua binding loops or errors | It stops at 5 s or at the error, the key does not reach the terminal, `config_error` names the file and line | US-046 |
| Two windows show one surface | Only the owner's size applies | US-049 |
| The owner window closes | Ownership passes to the most recent claimant | US-049 |
| A remote server becomes unreachable | Its workspaces show "Reconnecting", keep their last view read-only, and recover with the connection | US-061 |
| ssh needs a password, a passphrase or a host key decision | It fails at once with the `ssh:` detail and a hint to run `ssh <host>` once | US-058 |
| A pairing link is used twice, or after five minutes | Refused | US-064 |
| A second device presents a pairing link while a request waits | Refused with `conflict` | US-064 |
| A pairing method arrives over TCP or the tailnet | HTTP 403 | US-065 |
| A loopback TCP handshake has a foreign `Origin` or `Host` | HTTP 403 | US-067 |
| Another program holds the pipe name | The server refuses to start and names the pipe | US-002 |
| Two clients send conflicting layout requests | The server runs them in arrival order; each client converges on its next read | US-034 |
| A layout request names a surface that just closed | `not_found`; the app re-reads the view | US-034 |
| `PANEFLOW_SERVER` does not answer | The CLI uses the local machine's server, as Rex does (R3) | US-031 |

## Risks & Mitigations

| Risk | Likelihood | Impact | Mitigation |
|------|-----------|--------|------------|
| The rewrite breaks daily use mid-way | High | High | Strangler (TD-04): the old endpoints answer until EP-009; each epic ends with the app working |
| Key encoding regresses (IME, dead keys, Kitty keyboard flags, Windows paste keys) | Medium | High | US-042 equivalence corpus before US-043 switches the path |
| Pane identity or grants weaken on the shared endpoint | Medium | High | TD-05; the decision table runs over the new transport (US-014); pane endpoints keep their listener identity (US-015) |
| A remote listener exposes terminals | Medium | High | No anonymous listener off loopback; TLS with pinned keys or tailnet owner admission; Origin and Host checks; pairing methods local-only (US-063 to US-067) |
| Tailscale embedding is not viable | High | Medium | TD-15's rule falls back to the system `tailscaled` |
| Perf gates pin the old process split | High | Medium | US-070 rewrites the scenarios; US-073 records new baselines on the Fedora machine |
| A running server cannot survive an installer | Medium | High | TD-12 versioned copy; US-053 proves it on Windows, US-075 on macOS |
| The first upgrade ends users' programs | Certain, once | Medium | US-055 asks first; Program Resume brings back programs that report |

## Epics & User Stories

### EP-001: The wire protocol

The server's endpoint speaks HTTP/1.1 and Rex's control protocol, under Paneflow's names, beside the old line-JSON.

**Definition of Done:** US-001 to US-008 pass on Windows and in WSL; a test client completes `hello` and `welcome`, calls a method, receives events with gap-free `seq`, resumes after a dropped connection and negotiates a revision, over a named pipe and over a Unix socket; `POST /api/call` answers the same method.

#### US-001: WebSocket frames over split local sockets (validation)
**Description:** As a maintainer, I want proof that tungstenite's frame types run over the halves of an `interprocess` stream so that TD-02 rests on evidence (A1).

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a named pipe on Windows, when a reader thread reads frames while a writer thread writes 64 KiB frames on the same connection, then every frame arrives intact in both directions
- [x] Given a Unix socket in WSL, when the same exchange runs, then every frame arrives intact in both directions
- [x] Given a writer blocked on a full pipe, when frames arrive from the peer, then the reader still reads them
- [x] Given a peer that closes mid-frame, when the reader parses the partial frame, then it returns an error without a panic
- [x] Given a reader that returned an error, when the writer next writes, then the writer returns an error instead of hanging
- [x] Given a release build before and after adding tungstenite 0.29, when the `paneflow-host` binary size is measured, then the PRD changelog records both sizes (measured: 11,760,128 B before, 12,092,928 B after, Windows x86_64 release; see the 1.1 changelog row)

#### US-002: The HTTP front door
**Description:** As a client author, I want one endpoint that routes by path so that the control, data, help and one-shot lanes share it.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given a handler registered for a method and path, when a matching request arrives, then that handler receives it
- [x] Given a path with no handler, when it arrives, then the server answers 404 with the body `{"error": {"code": "not_found", "message": ...}}`
- [x] Given a request head over 8 KiB, when the limit is passed, then the server answers 431
- [x] Given a request head not complete within 5 s, when the deadline passes, then the server closes the connection
- [x] Given a WebSocket upgrade with a subprotocol no handler declares, when it arrives, then the server answers 400
- [x] Given another process already holding the server's pipe name, when the server starts, then it refuses to start with an error naming the pipe (proven by a second bind on the endpoint a running host serves, in the same test process: the refusal is the kernel's `FILE_FLAG_FIRST_PIPE_INSTANCE` check, which does not depend on which process holds the name)
- [x] Given the server's named pipe, when its security descriptor is read, then only the owning user has access
- [x] Given a client on another machine over SMB, when it opens the pipe, then it is refused (proven over SMB loopback: `\\localhost\pipe\<name>` goes through the SMB redirector, a control pipe created with remote clients accepted opens that way, and the host pipe refuses it)
- [x] Given the server's Unix socket, when its mode is read, then it is 0600

#### US-003: The control handshake and messages
**Description:** As a client author, I want Rex's control envelope so that every client merges responses and events the same way.

**Priority:** P0
**Dependencies:** Blocked by US-002

**Acceptance Criteria:**
- [x] Given a WebSocket on `/api/control` with `paneflow.control.v1`, when the client sends `hello {api_revision, api_min_revision, client {kind, name, version, label}}` under 512 bytes within 5 s, then the server answers `welcome {protocol, api_revision, limits {max_message_bytes}, client {id, reconnect_token}, resumed: false}` (departure: `resumed` sits inside `client`, beside the ID and token it describes, as in Rex's own welcome; the welcome also carries `api_server_revision` and `api_min_revision`)
- [x] Given no `hello` within 5 s, when the deadline passes, then the server drops the connection without a close frame
- [x] Given a `hello` over 512 bytes, when it arrives, then the server closes with 1009
- [x] Given a first message that is not a `hello`, when it arrives, then the server closes with 1002
- [x] Given a binary message, when it arrives, then the server closes with 1003
- [x] Given text that is not valid UTF-8, when it arrives, then the server closes with 1007
- [x] Given a `request {id, method, payload}`, when it succeeds, then the server answers `response {id, seq, payload}`
- [x] Given a request that fails, when it answers, then the response carries `error {code, message, status}` with a code from R1's list
- [x] Given events queued on a connection, when they are sent as `event {seq, payload {type, payload}}`, then their `seq` counts from 1 with no gap
- [x] Given a request, when its response is sent, then its `seq` is that of the last event queued when the request started
- [x] Given an unknown field in any message, when the server reads it, then it is ignored

#### US-004: Control limits and keepalive
**Description:** As a user, I want a stuck or oversized client cut off so that it never holds the server's memory.

**Priority:** P0
**Dependencies:** Blocked by US-003

**Acceptance Criteria:**
- [x] Given a message over 1 MiB from the client, when it arrives, then the server closes with 1009
- [x] Given an event larger than the message limit, when it is queued, then the client receives `event_dropped` with that event's `seq`
- [x] Given a client that stops reading, when its backlog passes 8 MiB, then the server closes with 1008 `event backlog exceeded` (the backlog counts responses and pongs as well as events, since the 1.2 review)
- [x] Given an idle connection, when 120 s pass, then the server sends a ping (proven with the interval shortened through `ControlLimits`; the 120 s, 60 s and three-miss defaults are asserted by `the_control_limits_default_to_rex_values`)
- [x] Given three pings each unanswered within 60 s, when the third times out, then the server closes with 1001

#### US-005: Ordered and concurrent requests
**Description:** As a client author, I want mutations run in the order I sent them so that a key never overtakes the change before it.

**Priority:** P0
**Dependencies:** Blocked by US-003

**Acceptance Criteria:**
- [x] Given methods whose descriptor is marked ordered, when several arrive on one connection, then they run one at a time in arrival order
- [x] Given a slow unordered request followed by a fast one, when both arrive, then the fast one answers first
- [x] Given unordered requests from several connections, when they run, then at most `available_parallelism()` run at once
- [x] Given the unordered pool busy with slow requests, when an ordered request arrives on another connection, then it answers before the slow requests finish
- [x] Given an ordered request that fails, when the next ordered request runs, then it runs normally

#### US-006: Reconnect within the grace
**Description:** As a user, I want a dropped connection to resume so that a short hiccup keeps my client's state.

**Priority:** P0
**Dependencies:** Blocked by US-003

**Acceptance Criteria:**
- [x] Given a connection dropped without a close frame, when a `hello` with its `reconnect_token` arrives within 60 s, then the welcome says `resumed: true` with the same client ID (proven with the grace shortened through `ControlLimits`; the 60 s default is asserted with the other defaults)
- [x] Given a resumed connection, when its welcome is sent, then it carries a new reconnect token
- [x] Given a resumed connection, when events flow again, then `seq` restarts at 1
- [x] Given a token presented after 60 s, when it arrives, then the welcome says `resumed: false` with a new client ID
- [x] Given a token already used once, when it arrives again, then the welcome says `resumed: false`
- [x] Given a connection closed with a close frame, when its token is presented, then the welcome says `resumed: false`

#### US-007: API revisions
**Description:** As a user who updates the app, I want the app and the server to agree on a revision so that an update never needs a server restart (D1).

**Priority:** P0
**Dependencies:** Blocked by US-003

**Acceptance Criteria:**
- [x] Given a server speaking revisions 1 to N and a client asking for `api_min_revision` to `api_revision`, when they overlap, then the welcome names the newest common revision
- [x] Given no overlap, when the `hello` arrives, then the server closes with 1008 and a reason naming both ranges
- [x] Given a method added in a revision above the connection's, when it is called, then it fails `revision_too_low`
- [x] Given a test-only revision that renames a field, when a client of the older revision calls the method, then the server's `up` rewrite translates the arguments
- [x] Given the same test-only revision, when the server sends that client the result and an event, then the `down` rewrite translates both

#### US-008: The one-shot lane
**Description:** As a helper binary, I want one HTTP request per call so that I reach the server without a WebSocket (TD-06).

**Priority:** P0
**Dependencies:** Blocked by US-007

**Acceptance Criteria:**
- [x] Given `POST /api/call` with `{api_revision, method, payload}`, when the method succeeds, then the server answers 200 with `{payload}` (a call without `api_revision` runs at the server's newest revision)
- [x] Given a failing call, when it answers, then the HTTP status equals the error's `status`
- [x] Given a failing call, when it answers, then the body carries `{error {code, message, status}}`
- [x] Given a body over 1 MiB, when it arrives, then the server answers 413
- [x] Given a caller the method refuses on the control lane, when it calls on this lane, then it is refused the same way

### EP-002: One server process

The host and the worker run as one process that serves every method on the new protocol and still answers the old endpoints.

**Definition of Done:** US-009 to US-018 pass on Windows and in WSL; one `paneflow-host` process serves the host endpoint, the worker endpoint and `/api/control`; every descriptor answers on `/api/control`; the decision table passes over the new transport; the existing app and host test suites pass with no change to the app's code beyond US-010.

#### US-009: The server binary
**Description:** As a maintainer, I want the worker's logic in the server process so that the state has one owner (D1, TD-01).

**Priority:** P0
**Dependencies:** Blocked by US-008

**Acceptance Criteria:**
- [x] Given the new crate `crates/paneflow-server`, when the workspace builds, then it produces the `paneflow-host` binary linking `paneflow-host` and `paneflow-serve` (The integration tests that drive the binary moved with it: `crates/paneflow-server/Cargo.toml` declares them from `../paneflow-host/tests/`, so build and test commands name `-p paneflow-server`.)
- [x] Given the server started, when its endpoints are probed, then the host endpoint, the worker endpoint and `/api/control` all answer
- [x] Given the server started, when the process list is read, then one process serves all three
- [x] Given the existing app and host tests, when they run against the server, then they pass
- [x] Given a server already running on a home, when a second `paneflow-host` starts on it, then the second exits non-zero naming the running server's pid

#### US-010: The app adopts the server's worker endpoint
**Description:** As a user, I want the app to stop starting a separate worker so that one process holds my state.

**Priority:** P0
**Dependencies:** Blocked by US-009

**Acceptance Criteria:**
- [x] Given a running server, when the app calls `ensure_worker_running`, then it starts no process and connects to the server's worker endpoint (A standalone worker found on the endpoint is drained and replaced by the server; the replacement of a worker by a newer build is gone, since the worker part now updates with the server.)
- [x] Given `paneflow serve run` started while a server serves the worker endpoint, when it starts, then it exits non-zero with a message naming the server's pid
- [x] Given no server running, when the app starts, then it starts one server and no worker process

#### US-011: The host link runs in process
**Description:** As a maintainer, I want the worker's calls to the host to be function calls so that nothing crosses a socket inside one process.

**Priority:** P0
**Dependencies:** Blocked by US-009

**Acceptance Criteria:**
- [x] Given the server running, when its open connections are listed, then none connects the server to its own endpoints (Proven by a counter, `own_process_connections` in `host.status`, of connections the server's own classifier attributes to its own pid; it stays 0 through a layout launch.)
- [x] Given a layout launch that creates a terminal, when it runs, then the terminal exists in the host part with no `session.create` call on any endpoint
- [x] Given a host part that refuses a creation, when the worker part asks, then the error reaches the caller as before

#### US-012: Grants and caller classification in process
**Description:** As a maintainer, I want grants and caller classification read from memory so that no file or call can be out of date (R4.3).

**Priority:** P0
**Dependencies:** Blocked by US-011

**Acceptance Criteria:**
- [x] Given a grant revoked, when the next pane method is authorized, then the revocation applies
- [x] Given the server running, when `PANEFLOW_HOME` is listed, then no grant mirror file is written
- [x] Given a caller on the main endpoint, when it is classified, then the server calls `PeerClassifier` in process, with no `peer.classify` request
- [x] Given the decision table, when it runs, then no row names the `worker` principal or the `GrantsUnsynced` refusal (`Principal::Worker` stays in the code for a standalone `paneflow serve run`, which tests still start; the table no longer lists it.)
- [x] Given every other row of the decision table, when it runs, then its decision is unchanged

#### US-013: Host-owned methods on the control connection
**Description:** As a client author, I want the host's methods on `/api/control` so that one connection reaches the terminals.

**Priority:** P0
**Dependencies:** Blocked by US-012

**Acceptance Criteria:**
- [x] Given each request-response descriptor owned by the host, when it is called on `/api/control`, then it answers as on the host endpoint
- [x] Given the same descriptors, when called on `POST /api/call`, then each answers the same
- [x] Given `session.attach` or `session.output` on `/api/control`, when called, then it fails `not_supported` and the message names `data.connect`

#### US-014: Worker-owned methods and the decision table over the new transport
**Description:** As a client author, I want the worker's methods on `/api/control` with the same authorization so that grants hold on the new path (R4.2, R4.3).

**Priority:** P0
**Dependencies:** Blocked by US-013

**Acceptance Criteria:**
- [x] Given each request-response descriptor owned by the worker, when it is called on `/api/control`, then it answers as on the worker endpoint
- [x] Given `agent.follow` or `events.follow` on `/api/control`, when called, then it fails `not_supported` and the message names `workspace.attach`
- [x] Given every case of `crates/paneflow-api/tests/decision_table.txt`, when it runs through `/api/control`, then its decision matches (Each case runs through the `/api/control` service with its principal injected, host and window rows through `HostApi`, worker rows through the server's `ControlLane`; how a socket caller becomes that principal is proven separately on real sockets. Two rows are stricter than the table, as on the host endpoint today: `session.create` from a pane or an external caller is refused `gate_closed` with every gate closed, because the host's creation gate wants scripting. Decision left to Arthur.)
- [x] Given a caller in a pane on the main endpoint, when it calls, then it is the `Pane` principal
- [x] Given a non-pane caller whose `hello` declares `client.kind: "app"`, when it calls, then it is the `Window` principal (Only a genuine Paneflow executable, as `GenuineCallers` attests: any other process declaring `app` stays `External`.)
- [x] Given a non-pane caller with another kind, when it calls, then it is the `External` principal

#### US-015: Pane endpoints speak the same protocol
**Description:** As an agent in a pane, I want my pane's endpoint to speak the new protocol so that my identity still comes from where I connect (R4.2, R4.3).

**Priority:** P0
**Dependencies:** Blocked by US-014

**Acceptance Criteria:**
- [x] Given a pane endpoint, when a client opens `/api/control` on it and declares `client.kind: "app"`, then its principal is still that pane's `Pane` principal (The host's pane endpoints only; the worker's pane endpoints keep the line protocol until EP-009.)
- [x] Given a pane caller without the scripting grant, when it calls `surface.send_text` into another pane, then it is refused
- [x] Given a pane caller, when it calls `pane.write`, then the human approval prompt appears
- [x] Given a pane caller and the fence on, when it calls `surface.read`, then the text is inside `<untrusted_terminal_output>` (R4.1)

#### US-016: Window-owned reads served by the server
**Description:** As a CLI user, I want `paneflow ls`, `read` and `search` answered with no window open so that the server alone answers them.

**Priority:** P0
**Dependencies:** Blocked by US-014

**Acceptance Criteria:**
- [x] Given no window open, when `surface.list` is called, then the server lists every surface from its own state
- [x] Given no window open, when `surface.read` is called, then the server reads its own terminal
- [x] Given no window open, when `surface.search` is called, then the server searches its own terminal
- [x] Given no window open, when `surface.status` is called, then the server answers from its own state
- [x] Given no window open, when `fleet.list` is called, then the server lists the agents it tracks
- [x] Given no window open, when `workspace.list` is called, then the server lists its workspaces (Index, title, cwd, pane count, space and `active`.)
- [x] Given no window open, when `workspace.current` is called from a pane, then the server names that pane's workspace (Without the window's `layout` field, which `workspace.view` replaces in EP-005.)
- [x] Given a surface the server does not know, when a read names it, then it fails `not_found` (On `/api/control` and `/api/call`; the line endpoint keeps `session_not_found` for its existing clients.)

#### US-017: Window-owned writes served by the server
**Description:** As a script author, I want `send` and tmux compatibility to work with no window open.

**Priority:** P0
**Dependencies:** Blocked by US-016

**Acceptance Criteria:**
- [x] Given the scripting grant on, when `surface.send_text` is called, then the server writes the text to the PTY
- [x] Given the scripting grant on, when `surface.send_keystroke` is called, then the server encodes the keystroke with its terminal's modes and writes it (The host now parses a chord into a libghostty `KeyInput` and encodes it on the session thread with the live terminal's modes, ahead of EP-006, which still owns key equivalence with the app.)
- [x] Given the scripting grant off, when either is called from outside a window, then it is refused as today (Refused `gate_closed` with the window's code; the host used to answer an invalid-params error for `send_text`.)
- [x] Given `tmux.compat` with a supported tmux command, when called, then the server performs the mapped method (The host serves it: a team is proven by the caller session's launch environment (`PANEFLOW_TMUX_TEAM`), so no window needs to issue the token; split, rename and close go to the layout through `WorkerLane`, the split with the gates the window used and the leader's sandbox, and `send-keys` goes through `surface.send_text` and `surface.send_keystroke` as the caller. The parser and the team model moved from the app to `paneflow-host::tmux_compat`, which the app re-exports. On Windows a team cannot spawn a pane, on the server as in the window, because the shim is Unix-only and the command wrapper refuses a home path with backslashes: the Windows proof covers rename, display, list and the refusal, WSL the whole flow.)
- [x] Given an unsupported tmux command, when called, then it fails `not_supported` (The window's own handler still answers exit 1 on its endpoint until EP-004 retires it.)

#### US-018: Client-only data through the server
**Description:** As a script author, I want to reach a client's own data through the server so that no client needs an endpoint of its own.

**Priority:** P0
**Dependencies:** Blocked by US-016

**Acceptance Criteria:**
- [x] Given `client.perform {client_id, action, args, timeout_ms}`, when the client answers with `client.reply`, then the server returns its answer (New host-owned descriptors `client.perform` and `client.reply` in `protocol/api-v1.json`; the server publishes a `client.perform` event to the named client with a `request_id`, and the client answers `client.reply {request_id, result}` or `{request_id, error}`, which fails the call `conflict`. The server runs only the actions `counters`, `scroll_replay` and `list_actions`, and authorizes each as the method it stands for (`system.counters`, `debug.scroll_replay`, `client.list_actions`), so a pane without the scripting grant cannot replay scrolling through it; any other action fails `not_supported`.)
- [x] Given no `timeout_ms`, when the client never answers, then the call fails `timeout` after 10 s
- [x] Given `timeout_ms` above 30000, when the call waits, then it waits 30 s at most
- [x] Given a client ID that names no connected client, when `client.perform` names it, then it fails `not_found`
- Moved to US-027 (review of 2026-12-14): the app's answers to `client.perform` for `counters`, `scroll_replay` and `list_actions`. The app opens no `/api/control` connection before EP-004, and this epic's Definition of Done forbids app changes beyond US-010.
- [x] Given no window open, when `system.ping` is called on `/api/control`, then the server answers it
- [x] Given no window open, when `system.identify` is called, then the server names itself (`Paneflow server`, its version and `paneflow.control.v1`.)
- [x] Given no window open, when `system.capabilities` is called, then the server lists its capabilities (The methods it serves on `/api/control`, with its scripting and orchestration gates.)
- [x] Given no window open, when `system.describe` is called, then the server describes its methods (`callable` is true for the methods it serves.)
- [x] Given no window open, when `system.whoami` is called, then the server names the caller's principal

### EP-003: Terminal data streams

Terminal bytes flow as Rex's binary streams, and the app's replicas read them.

**Definition of Done:** US-019 to US-024 pass on Windows and in WSL; the app's panes render from `/api/data` streams; a replica fed by a stream matches the server terminal cell for cell across resizes, themes, clears and resets placed inside escapes; a stream dropped for under 60 s resumes without a new snapshot.

#### US-019: Tickets and the binary handshake
**Description:** As a client, I want a one-time ticket per stream so that only a caller allowed to read a surface opens its bytes.

**Priority:** P0
**Dependencies:** Blocked by US-018

**Acceptance Criteria:**
- [x] Given `data.connect {surface_id, subprotocol: "paneflow.data.terminal.v1"}` from a caller who may read the surface, when it answers, then it returns a 16-byte ticket as 22 base64url characters
- [x] Given a caller who may not read the surface, when it calls `data.connect`, then it fails `refused`
- [x] Given `/api/data` and HELLO `0x01` with a valid ticket, when it arrives, then the server answers the 32-byte WELCOME of R1 in little-endian, with a nonce that is never zero
- [x] Given a ticket already used, expired after 60 s, or issued to another user, when a HELLO presents it, then the server answers REJECT `0x01` and closes. *(Changelog 1.5: the server has one user, `local`, until remote users exist; a foreign user is proven on the ticket book.)*
- [x] Given a ticket issued for another subprotocol, when a HELLO presents it, then the server answers REJECT `0x07`
- [x] Given a handshake shorter than its fixed part or later than 5 s, when it fails, then the server answers REJECT `0x05`
- [x] Given a HELLO with bytes after its 17-byte fixed part, when it arrives, then the server ignores them

#### US-020: Snapshot then bytes
**Description:** As a client, I want a stream that starts from the server's screen so that my replica shows what the server shows.

**Priority:** P0
**Dependencies:** Blocked by US-019

**Acceptance Criteria:**
- [x] Given a welcomed stream, when it starts, then its first bytes are the libghostty snapshot of the server terminal. *(Changelog 1.5: once the snapshot is delivered the server drops its copy, so a RESUME whose count falls inside it is answered REJECT `0x03`.)*
- [x] Given the snapshot sent, when it ends, then a `resize` message follows it
- [x] Given output, when it is sent, then each binary message holds 1 to 65,536 bytes
- [x] Given a replica fed the stream while the server terminal replays `deterministic_streams()` (R11), when both are compared, then every cell, style and the cursor match
- [x] Given two clients on one surface, when output flows, then both receive every byte
- [x] Given a surface that closes during its snapshot, when the stream ends, then it closes with 4000 `surface closed`

#### US-021: In-band messages at the ground boundary
**Description:** As a client, I want size, theme, clear, reset and exit at the byte where the server applied them so that my replica never diverges (A2).

**Priority:** P0
**Dependencies:** Blocked by US-020

**Acceptance Criteria:**
- [x] Given a resize while the program is inside an escape sequence, when the server applies it, then it first writes up to the ground boundary with `vt_write_until`
- [x] Given that ground offset, when the server applies the resize, then the stream carries `ESC _ paneflow1;<nonce in decimal>;{"type":"resize","cols":...,"rows":...,"cell_width_px":...,"cell_height_px":...,"owner":...} ESC \` at that offset
- [x] Given a theme change, when it applies, then the stream carries a `theme` message with R1's fields and color formats
- [x] Given a clear or a reset, when it applies, then the stream carries `{"type":"clear"}` or `{"type":"reset"}`. *(Changelog 1.6: a reset does not wait for ground: it applies at once, after the changes still waiting, so a terminal stuck in an unterminated string can still be reset.)*
- [x] Given the program exits, when the server sees it, then the stream carries `child_exited {exit_code}` and stays open. *(Changelog 1.5: the in-band messages are written into the session's output log, so a legacy `session.output` follower also receives them until EP-004 removes that method. Changelog 1.7: it receives them with a zero nonce, never a stream's.)*
- [x] Given several resizes before one ground boundary, when they are encoded, then only the latest is sent
- [x] Given a replica fed a stream with resizes, themes, clears and resets inserted inside escapes, when compared with the server terminal, then every cell matches
- [x] Given program output containing `ESC _ paneflow1;` with a wrong nonce, when the replica reads it, then it feeds it to the engine as program bytes and applies no message. *(Changelog 1.7: each stream has its own nonce, so a program that opens a stream of its own pane learns only that stream's nonce and cannot forge a message into another stream.)*
- [x] Given a message with an unknown `type`, when the replica reads it, then it skips it

#### US-022: Resume and closing
**Description:** As a user on a flaky link, I want a stream to resume where it stopped so that a short drop costs no snapshot.

**Priority:** P0
**Dependencies:** Blocked by US-020

**Acceptance Criteria:**
- [x] Given a dropped stream, when RESUME `0x02` with its latest token and the exact count of stream bytes the client used arrives within 60 s, then the stream continues from the next byte
- [x] Given that resume, when its WELCOME is sent, then it carries a new token and the same nonce
- [x] Given a RESUME whose count falls before the oldest stream byte the server still holds, when it arrives, then the server answers REJECT `0x03` and closes with 1013
- [x] Given a RESUME counting more bytes than the server sent, when it arrives, then the server answers REJECT `0x05`
- [x] Given a stream dropped while its program printed more than 8 MiB, when the client resumes with the exact count, then the server answers REJECT `0x03` and closes with 1013
- [x] Given a surface closed, when its stream ends, then it closes with 4000 `surface closed`
- [x] Given a token presented after 60 s, when RESUME arrives, then the server answers REJECT `0x01`

#### US-023: Backpressure and queries
**Description:** As a user, I want a stalled client to cost nothing to my terminal or to other clients.

**Priority:** P0
**Dependencies:** Blocked by US-020

**Acceptance Criteria:**
- [x] Given one client that stops reading and another that reads, when the program prints the 32 MiB flood of W03 (R11), then the program finishes writing
- [x] Given the same run, when it ends, then the reading client received all 32 MiB
- [x] Given the stalled client's unread output passing 8 MiB, when the limit is reached, then the server closes its stream with 1013. *(Changelog 1.5: the close is sent on the stalled stream's next read, the moment the server would have sent it the evicted bytes.)*
- [x] Given a program that sends a terminal query (DA, DSR, OSC color query), when the server terminal parses it, then the server writes the answer to the PTY once. *(Changelog 1.5: proven with an OSC 10 color query.)*
- [x] Given the same query reaching a replica, when the replica parses it, then the replica sends nothing to the server

#### US-024: The app reads data streams
**Description:** As a user, I want my panes fed by data streams so that base64 chunks leave the app's path.

**Priority:** P0
**Dependencies:** Blocked by US-021, US-022, US-023

**Acceptance Criteria:**
- [x] Given a restored or new pane, when it attaches, then the app opens a `/api/data` stream
- [x] Given the app restoring four panes and opening a fifth, when each pane's program prints `deterministic_streams()` (R11), then the server counts no `session.attach` or `session.output` request
- [x] Given a dropped stream, when the app retries, then the pane shows a "Reconnecting" row
- [x] Given repeated failures, when the app retries, then it waits 0.25 s, then doubles the wait up to 5 s
- [x] Given a stream closed with 4000 because its surface closed, when it ends, then the app does not retry

### EP-004: Every client on the public API

The app, the CLI, scripts and helpers are plain clients of the server, and the API describes itself.

**Definition of Done:** US-025 to US-031 pass on Windows and in WSL; `paneflow api list` lists every method with its schema; every CLI command and every app request outside data streams, layout and keys uses `/api/control` (departure: the lifecycle commands `paneflow host` and `paneflow serve` still probe and stop the old endpoints until US-056 replaces them with `paneflow server`); the helpers use `/api/call` within their size caps; `PANEFLOW_SERVER` is set in every terminal.

#### US-025: The API describes itself
**Description:** As an agent, I want the server to document its API so that I learn it from the server I talk to.

**Priority:** P0
**Dependencies:** Blocked by US-018

**Acceptance Criteria:**
- [x] Given `GET /api/help`, when it answers, then it lists every method of the newest revision with the JSON Schema of its arguments (departure: it lists every method `/api/control` serves plus the followable streams, with no owner process; `public_api::api_help_lists_every_served_method_with_the_schemas_of_its_arguments_and_result`)
- [x] Given `GET /api/help`, when it answers, then each method also carries the JSON Schema of its result (`help::tests::a_method_entry_carries_both_schemas_and_names_no_owner`)
- [x] Given `GET /llms.txt`, when it answers, then it renders a guide with the protocol, the limits, every method and every event (`public_api::llms_txt_renders_the_protocol_the_limits_every_method_and_every_event`)
- [x] Given a descriptor without a description, when the tests run, then a test fails naming it (`help::tests::every_descriptor_carries_a_description`, `every_event_carries_a_description`)

#### US-026: `paneflow api` reads the server
**Description:** As a script author, I want the existing `paneflow api list|describe|call` (R5) to read the server's own description so that it shows what the server I talk to serves.

**Priority:** P0
**Dependencies:** Blocked by US-025

**Acceptance Criteria:**
- [x] Given `paneflow api list`, when it runs, then it prints every method `GET /api/help` returns, with its one-line description (`cli_api::api_list_prints_every_method_the_server_describes_with_its_description_and_no_owner`)
- [x] Given `paneflow api list`, when it prints, then no line names an owner process
- [x] Given `paneflow api describe <method>`, when it runs, then it prints the argument and result schemas `/api/help` gives for it (`cli_api::api_describe_prints_the_argument_and_result_schemas_of_api_help`)
- [x] Given `paneflow api call <method> key=value ...`, when the call succeeds, then the request went over `/api/control` (the CLI holds one `paneflow_wire::link::Link` per process, `src-app/src/cli/server.rs`, and no other transport; `--on` and the owner routing are removed)
- [x] Given a successful `paneflow api call`, when it returns, then it prints the result as JSON and exits 0 (`cli_api::api_call_prints_the_result_and_reports_refusals_with_their_code`)
- [x] Given `--args` with JSON and `key=value` pairs, when the call runs, then the pairs override the matching keys
- [x] Given a failing call, when it returns, then it prints the error code and message to stderr and exits non-zero
- [x] Given an unknown method, when called, then it exits non-zero with `method_not_found`

#### US-027: The app's requests on one control connection
**Description:** As a maintainer, I want the app's own requests on `/api/control` so that it stops holding links to two endpoints.

**Priority:** P0
**Dependencies:** Blocked by US-024, US-025

**Acceptance Criteria:**
- [x] Given the app running, when it creates, stops, restarts, clears or resizes a terminal, then each request goes over its control connection (`control_link::tests::the_app_runs_terminal_requests_and_reads_over_one_control_link`, through `host_link::connect`)
- [x] Given the app running, when it reads usage, prompts, grants or agent activity, then each request goes over its control connection (same test; config reloads and Lua action invokes use the same link; the review fixed a race where one stream's last follower left while another joined and the server dropped the newcomer's follow: `control_link::tests::a_follower_leaving_while_another_joins_during_a_reconnect_keeps_the_stream_followed`, red then green)
- [x] Given the app running, when its open connections are listed, then it holds no connection to the host endpoint (read as no line-protocol connection: the app holds one control link per server, `opened_links`, and `control_link::tests::the_desktop_opens_no_line_protocol_connection_to_the_server` fails on any `HostClient::connect`, `HostControl::connect`, `Controller::connect` or `EventStream::open` outside the CLI and the layout bridge; data streams stay on `/api/data`, and the layout bridge on the worker endpoint until EP-005)
- [x] Given its control connection dropped, when it reconnects within 60 s, then it resumes with the same client ID (`control_link::tests::a_dropped_control_link_resumes_with_the_same_client_id`)
- [x] Given the app, when it receives `client.perform` for `counters`, then it answers what `system.counters` answered on the window endpoint (Moved from US-018 by the EP-002 review.) (`control_link::tests::client_perform_counters_answers_what_system_counters_answers`, through the server's `client.perform`)
- [x] Given the app, when it receives `client.perform` for `scroll_replay` or `list_actions`, then it answers what `debug.scroll_replay` or `client.list_actions` answered (Moved from US-018 by the EP-002 review.) (`control_link::tests::client_perform_runs_scroll_replay_and_list_actions_through_the_window_dispatcher`: both run through the window's own IPC dispatcher as `Principal::Window`; since the window runs them with its own open gates, the server now refuses `scope: "all"` to a pane without orchestration before it forwards the action: `server::api_lane::tests::client_perform_refuses_scope_all_to_a_pane_without_orchestration`, red then green)

#### US-028: Read commands answer from the server
**Description:** As a CLI user, I want every read command answered by the server so that results never depend on a window being open.

**Priority:** P0
**Dependencies:** Blocked by US-017, US-018, US-026

**Acceptance Criteria:**
- [x] Given no window open, when `paneflow ls` runs, then it lists the server's surfaces (`cli_headless::every_read_and_write_verb_is_served_by_the_server_with_no_window`, which proves every verb of this story and US-029 below unless named otherwise)
- [x] Given no window open, when `paneflow read <target>` runs, then it prints the surface's text
- [x] Given no window open, when `paneflow search <target> <pattern>` runs, then it prints the matching lines
- [x] Given no window open, when `paneflow ps` runs, then it lists the programs the server tracks
- [x] Given no window open, when `paneflow status` runs, then it prints the server's status
- [x] Given no window open, when `paneflow sessions` runs, then it lists the agent sessions the server knows (also `cli_controller::the_cli_renders_the_same_session_projection_as_the_app_and_survives_a_server_restart`)
- [x] Given no window open, when `paneflow events` runs, then it prints control events (`cli_events::paneflow_events_prints_filtered_events_from_the_server`; events arrive through `client.follow`; the review fixed the re-follow after a server restart, which dropped `--types` and `--workspace`: `paneflow_events_prints_restarted_when_the_server_restarts_and_keeps_following`, red then green)
- [x] Given no window open, when `paneflow wait` waits for a condition, then it returns once the server emits the matching event (the server's `surface.read` reported `output_generation: 0` for every read, so `wait --pattern` never saw new output; it now reports the session's output offset, red then green in the same test; `wait --idle` polls, `cli_delivery::wait_idle_returns_on_the_declared_turn_end_and_not_on_a_silent_tool`)
- [x] Given each command above, when it runs with a window open, then its output equals the output with no window open (`cli_headless::a_read_verb_prints_the_same_output_with_a_window_attached`: `ls`, `ps`, `grants ls` and `actions` print the same bytes before and after a window client attaches; the CLI never contacts a window)
- [x] Given `paneflow read` from a pane with the fence on, when it prints, then the text is inside `<untrusted_terminal_output>` (R4.1) (`cli_read_scope::a_pane_search_prints_one_fence_and_raw_prints_plain_lines` and the fenced `read` of the headless test)
- [x] Given no server running, when a read command runs, then the CLI starts the server through the app's start path (`cli_headless::a_read_verb_starts_the_server_through_the_app_start_path`, `cli_api::with_no_server_running_a_command_starts_the_server_through_the_app_start_path`)
- [x] Given a target that names no surface, when `paneflow read` runs, then it exits non-zero with `not_found` (exit 3, stderr names `not_found`)

#### US-029: Write commands act through the server
**Description:** As a script author, I want every command that changes something to act through the server so that scripts work with no window open.

**Priority:** P0
**Dependencies:** Blocked by US-028

**Acceptance Criteria:**
- [x] Given no window open, when `paneflow new` runs, then the server creates the workspace
- [x] Given no window open, when `paneflow split` runs, then the server splits the target pane
- [x] Given no window open, when `paneflow focus` runs, then the server focuses the target (the CLI rewrote every `surface_id` into a session, so `surface.focus` failed with `missing 'surface_id'`; methods the layout owns now keep the layout id)
- [x] Given no window open and the scripting grant on, when `paneflow send` runs, then the server writes the text to the target's PTY
- [x] Given no window open, when `paneflow key` runs, then the server encodes the keystroke with its terminal's modes and writes it (`ctrl-c`; a key that would submit stays refused, as before)
- [x] Given no window open, when `paneflow up` runs with a workspace spec, then the server creates the layout the spec describes (also `cli_headless::up_with_a_worktree_has_the_server_create_it_with_no_window`)
- [x] Given no window open, when `paneflow do` runs a Lua action, then the server runs it (`cli_do::an_action_name_runs_the_server_action_and_prints_its_result`)
- [x] Given `paneflow write` from a pane, when it targets another agent's pane, then the server asks for human approval first (R4.2) (`cli_relay::write_relays_through_the_pair_approval_and_reports_every_refusal`, Unix only, run in WSL)
- [x] Given no window open, when `paneflow select <index>` runs, then the server makes that workspace active
- [x] Given a window open, when `paneflow ask` runs, then the question shows in that window through `client.perform` and the CLI prints the answer (departure: the question reaches the window through `prompt.follow` on its control link, not `client.perform`; `cli_headless::a_read_verb_prints_the_same_output_with_a_window_attached`)
- [x] Given no window open, when `paneflow ask` runs past its timeout, then it prints `pending <id>` and exits 4 (departure: with no window the server answers `no_client` at once and the CLI exits 1 naming the missing window, since nobody could answer; `pending <id>` and exit 4 come when a window shows the question and nobody answers in time, both proven in the headless tests)
- [x] Given no window open, when `paneflow run <flow.toml>` runs, then the server spawns the panes the file declares (departure: there is no `run` verb; `paneflow flow run <flow.toml>` is that command, proven by the next line)
- [x] Given no window open, when `paneflow flow` runs a flow file, then the server runs its steps
- [x] Given no window open, when `paneflow watch` runs, then it prints the server's lifecycle events as JSONL
- [x] Given no window open, when `paneflow actions` runs, then it lists the actions the server's `init.lua` declares (`cli_do::an_action_name_runs_the_server_action_and_prints_its_result` through `wait_loaded`)
- [x] Given no window open, when `paneflow config` reloads `init.lua`, then the server reloads it
- [x] Given no window open, when `paneflow grants` lists grants, then it prints the grants the server holds (also `cli_grants::grants_ls_lists_and_grants_revoke_revokes_a_grant_with_its_delegations`)
- [x] Given no window open, when `paneflow resume` runs, then it prints the server's resume report (`resume records` now calls `session.resume_records` over the control link)
- [x] Given a command the server refuses, when it fails, then the CLI exits non-zero with the error code (`api call no.such_method` prints `method_not_found`)

#### US-030: Helpers on the one-shot lane
**Description:** As a maintainer, I want the hook and resume helpers on `/api/call` so that they stop needing the line-JSON endpoint (A8).

**Priority:** P0
**Dependencies:** Blocked by US-008, US-014

**Acceptance Criteria:**
- [x] Given an agent hook event, when `paneflow-ai-hook` runs, then it sends `POST /api/call` for `agent.event` (`public_api::the_helpers_call_lane_reaches_agent_event_and_resume_attempt_on_the_real_server`, and the hook's integration tests on a mock call lane)
- [x] Given `paneflow-resume`, when it reports an attempt, then it sends `POST /api/call` for `session.resume_attempt` (same server test, and `launcher::a_started_program_is_reported_with_the_launcher_pid_before_it_runs`)
- [x] Given no server answering, when a helper calls, then it exits 0 within 350 ms (the 350 ms is each helper's request deadline, `HOOK_REQUEST_DEADLINE` and the resume `REQUEST_DEADLINE`; tests assert the exit within the 800 ms bound the hook suite already held, R2.3: `integration::unreachable_host_is_bounded_and_writes_the_generation_seed`, `a_hook_event_exits_zero_when_the_server_accepts_but_never_answers`)
- [x] Given the helpers' dependency trees, when `cargo tree` lists them, then neither includes tungstenite, rustls or httparse (`cargo tree -p paneflow-ai-hook -e normal` and `-p paneflow-resume`: none of the three)

#### US-031: `PANEFLOW_SERVER` in every terminal
**Description:** As a program in a pane, I want the server's address in my environment so that the CLI finds the right server.

**Priority:** P0
**Dependencies:** Blocked by US-029

**Acceptance Criteria:**
- [x] Given a new terminal, when it starts, then its environment has `PANEFLOW_SERVER` set to the server endpoint's URL (`unix://...` or `npipe://...`) (`spawn_env::tests::every_terminal_names_the_server_it_was_started_by_and_a_user_value_cannot_replace_it`; a sandboxed pane names its pane host endpoint)
- [x] Given `PANEFLOW_SERVER` set, when the CLI runs, then it connects there (`cli_headless::paneflow_server_names_the_server_the_cli_and_do_talk_to`, and `caller_identity::whoami_answers_pane_from_a_pane_and_external_outside_on_the_server` from inside a pane; departure: a debug build ignores a `PANEFLOW_SERVER` that names the installed app's server, even with `PANEFLOW_ALLOW_SOCKET_OVERRIDE=1`, as it already ignores that socket in `PANEFLOW_SOCKET_PATH`, `cli::server::tests::paneflow_server_naming_the_installed_app_is_ignored_even_when_overrides_are_allowed`)
- [x] Given `PANEFLOW_SERVER` set, when `paneflow do` runs, then it connects there (`cli_headless::paneflow_server_names_the_server_the_cli_and_do_talk_to`)
- [x] Given `PANEFLOW_SERVER` naming an endpoint that does not answer, when the CLI runs, then it uses the local machine's server (R3) (`cli_events::paneflow_events_with_paneflow_server_naming_a_silent_endpoint_uses_the_local_server`)
- [x] Given a desktop launched from a pane, when it starts, then its environment no longer has `PANEFLOW_SERVER` (`PANE_CONTEXT_ENV` lists `PANEFLOW_SERVER`, asserted by the spawn_env test, and the desktop sheds that list at start)

### EP-005: The app is a view of the server

The server owns the layout; the app re-reads it by revision and never predicts.

**Definition of Done:** US-032 to US-041 pass on Windows and in WSL; each gesture of `docs/layout-gesture-checklist.md` gives the result its line states; `layout.lease_ids` is never called; an agent animating its title raises no view revision; only the server writes `session.json`.

**Review (2026-12-15):** DONE. US-032 to US-041 pass on Windows and in WSL after the last change (changelog 1.13): Windows clippy, 1,113 crate tests and 299 app tests (the 160 layout pins included); WSL fmt, clippy, 1,197 crate tests and 305 app tests; `scripts/check-source-hygiene.sh` and `scripts/check-test-wallclock.sh` pass. `layout.lease_ids` is never called (live and pins); no title or agent change raises a revision; only the server writes `session.json`. Every gesture of `docs/layout-gesture-checklist.md` was observed on Windows 11 on a debug build in its own home, the restart lines included (same workspaces, tabs, ratios, titles and `surface_id`s after a quit that keeps the sessions, `PANEFLOW_SURFACE_ID` unchanged in a surviving terminal, the detached window back at its bounds), except the restart after the update from 0.20.0, deferred to EP-007, which builds that update path. The live pass found the two defects of changelog 1.13, both fixed. Linux and macOS have not been run by hand. Open, not blocking: Q5.

#### US-032: The workspace view
**Description:** As a client, I want a per-workspace view with a revision so that I re-read only what changed (TD-09).

**Priority:** P0
**Dependencies:** Blocked by US-018

**Acceptance Criteria:**
- [x] Given `workspace.view {workspace_id}`, when it answers, then it returns `{revision, workspace_id, title, active_tab_id, tabs[{tab_id, name, focused_pane_id, zoomed_pane_id, root, panes[{pane_id, active_surface_id, surfaces[{surface_id, kind, name, owner}]}]}]}`, `root` being the split tree with `split_id`, `direction` and child `ratio`s (`workspace_view_returns_the_structure_with_a_revision_that_rises_with_each_layout_change`, `crates/paneflow-server/tests/workspace_view.rs:231`, real server; departure: the view also carries `layout` (the model's own workspace, so a client can rebuild its state), each surface its `session` and each pane `detached`)
- [x] Given a layout change in a workspace, when it applies, then that workspace's revision rises (`workspace_view_returns_the_structure_with_a_revision_that_rises_with_each_layout_change`, `crates/paneflow-server/tests/workspace_view.rs:231`, real server)
- [x] Given that revision rise, when it is announced, then `workspace_view_changed {workspace_id, revision}` carries no view (`workspace_view_returns_the_structure_with_a_revision_that_rises_with_each_layout_change`, `crates/paneflow-server/tests/workspace_view.rs:231`, real server)
- [x] Given a terminal title change, when it happens, then no revision rises (`a_terminal_title_or_agent_state_change_raises_no_revision`, `crates/paneflow-server/tests/workspace_view.rs:320`, real server)
- [x] Given a program status or agent state change, when it happens, then no revision rises (`a_terminal_title_or_agent_state_change_raises_no_revision`, `crates/paneflow-server/tests/workspace_view.rs:320`, real server; a resume record is stripped from the fingerprint (`a_runtime_record_change_raises_no_revision_and_a_rename_raises_one`, `crates/paneflow-serve/src/workspace_views.rs:360`))
- [x] Given `workspace.list`, when it answers, then it lists every workspace with its id, title and revision (`workspace_view_returns_the_structure_with_a_revision_that_rises_with_each_layout_change`, `crates/paneflow-server/tests/workspace_view.rs:231`, real server)
- [x] Given a workspace added, removed or renamed, when it happens, then `workspaces_changed` is sent (`workspaces_changed_announces_an_added_renamed_or_removed_workspace`, `crates/paneflow-server/tests/workspace_view.rs:365`, real server)
- [x] Given a server restart, when a client reads a view, then its revision is above every revision served before the restart (`a_restarted_server_serves_revisions_above_every_revision_served_before`, `crates/paneflow-server/tests/workspace_view.rs:397`, real server; revisions start at the start time in ms times 1,000)
- [x] Given an unknown workspace, when `workspace.view` names it, then it fails `not_found` (`workspace_view_returns_the_structure_with_a_revision_that_rises_with_each_layout_change`, `crates/paneflow-server/tests/workspace_view.rs:231`, real server)

#### US-033: Attachment and bootstrap
**Description:** As the app, I want one round trip at startup so that the first frame needs no chain of calls.

**Priority:** P0
**Dependencies:** Blocked by US-032

**Acceptance Criteria:**
- [x] Given `workspace.attach {workspace_id}`, when it answers, then the client receives that workspace's events (`workspace_attach_delivers_one_workspace_and_attach_all_with_scope_all_adds_terminal_events`, `crates/paneflow-server/tests/workspace_view.rs:422`, real server)
- [x] Given `workspace.attach_all {event_scope: "workspace"}`, when it answers, then the client receives every workspace's structural events (`workspace_attach_delivers_one_workspace_and_attach_all_with_scope_all_adds_terminal_events`, `crates/paneflow-server/tests/workspace_view.rs:422`, real server)
- [x] Given `workspace.attach_all {event_scope: "all"}`, when it answers, then the client also receives every surface's events (`workspace_attach_delivers_one_workspace_and_attach_all_with_scope_all_adds_terminal_events`, `crates/paneflow-server/tests/workspace_view.rs:422`, real server)
- [x] Given `client.bootstrap {preferred_workspace_id}`, when it answers, then it returns server status, the workspace list, the preferred view and data tickets for that view's visible terminals (`client_bootstrap_returns_status_list_view_and_tickets_and_falls_back_to_the_active_workspace`, `crates/paneflow-server/tests/workspace_view.rs:567`, real server)
- [x] Given a `preferred_workspace_id` that names no workspace, when `client.bootstrap` answers, then it returns the active workspace's view (`client_bootstrap_returns_status_list_view_and_tickets_and_falls_back_to_the_active_workspace`, `crates/paneflow-server/tests/workspace_view.rs:567`, real server)
- [x] Given a tab created, closed, renamed or made active, when it happens, then its event arrives before the matching `workspace_view_changed` (`a_tab_event_arrives_before_the_view_change_and_attachments_survive_a_resumed_connection`, `crates/paneflow-server/tests/workspace_view.rs:492`, real server)
- [x] Given a connection resumed within 60 s, when events flow again, then its attachments still hold (`a_tab_event_arrives_before_the_view_change_and_attachments_survive_a_resumed_connection`, `crates/paneflow-server/tests/workspace_view.rs:492`, real server)

#### US-034: Layout requests run on the server
**Description:** As a client, I want layout changes applied by the server alone so that there is one layout model.

**Priority:** P0
**Dependencies:** Blocked by US-032

**Acceptance Criteria:**
- [x] Given `layout.apply {ops}` on the control connection, when it runs, then the server applies the ops in order (`layout_apply_runs_ops_in_order_assigns_every_new_id_and_is_all_or_nothing`, `crates/paneflow-server/tests/workspace_view.rs:614`, real server)
- [x] Given `layout.apply`, when it answers, then it returns the new revision of each workspace it touched (`layout_apply_runs_ops_in_order_assigns_every_new_id_and_is_all_or_nothing`, `crates/paneflow-server/tests/workspace_view.rs:614`, real server)
- [x] Given an op that creates a pane, tab or surface, when it applies, then the server assigns the ID and returns it (`layout_apply_runs_ops_in_order_assigns_every_new_id_and_is_all_or_nothing`, `crates/paneflow-server/tests/workspace_view.rs:614`, real server; departure: the client names each new element with a placeholder id of 2^52 or more, which later ops of the same request may name, and the answer maps each placeholder to its id; a client-chosen id below 2^52 is refused)
- [x] Given an op naming an ID that no longer exists, when it applies, then it fails `not_found` (`layout_apply_runs_ops_in_order_assigns_every_new_id_and_is_all_or_nothing`, `crates/paneflow-server/tests/workspace_view.rs:614`, real server)
- [x] Given a request whose second op fails, when it answers, then its first op is not applied either (`layout_apply_runs_ops_in_order_assigns_every_new_id_and_is_all_or_nothing`, `crates/paneflow-server/tests/workspace_view.rs:614`, real server)
- [x] Given two clients sending conflicting ops, when they arrive, then the server runs them in arrival order (`back_to_back_requests_on_one_connection_apply_in_order_and_two_clients_converge`, `crates/paneflow-server/tests/workspace_view.rs:693`, real server)
- [x] Given a `layout.apply` that creates a pane, then a focus request and a close request naming it, sent back to back on one connection, when they run, then each applies after the one before it (`back_to_back_requests_on_one_connection_apply_in_order_and_two_clients_converge`, `crates/paneflow-server/tests/workspace_view.rs:693`, real server)
- [x] Given `layout.lease_ids` or `layout.adopt` on `/api/control`, when called, then it fails `method_not_found` (`layout_apply_runs_ops_in_order_assigns_every_new_id_and_is_all_or_nothing`, `crates/paneflow-server/tests/workspace_view.rs:614`, real server)

#### US-035: The app renders the server's view
**Description:** As a user, I want the window to show the server's layout so that what I see is what the server holds (TD-09).

**Priority:** P0
**Dependencies:** Blocked by US-033, US-034

**Acceptance Criteria:**
- [x] Given `workspace_view_changed` with a revision above the held one, when it arrives, then the app reads that view and renders it (`pin_an_op_from_another_client_is_drawn_by_the_window`, `src-app/src/app/layout_pins/worker.rs:765`, layout pin in an isolated home against an in-process one-server; `only_a_revision_above_the_held_one_asks_for_the_view`, `src-app/src/app/layout_bridge/sync.rs:676`)
- [x] Given `workspace_view_changed` with a revision at or below the held one, when it arrives, then the app reads nothing (`only_a_revision_above_the_held_one_asks_for_the_view`, `src-app/src/app/layout_bridge/sync.rs:676`, and `a_view_older_than_the_held_one_is_ignored`, `src-app/src/app/layout_bridge/sync.rs:690`, on the sync state the app's event loop drives)
- [x] Given the app starting, when `client.bootstrap` answers, then the first frame renders the view it returned (`pin_the_first_frame_draws_the_bootstrap_view_and_pane_gestures_wait_for_the_server`, `src-app/src/app/layout_pins/worker.rs:287`, layout pin in an isolated home against an in-process one-server)
- [x] Given a view read, when the app renders it, then the pane tree, tab order, focus and zoom equal the view's (every pin of `src-app/src/app/layout_pins/worker.rs` ends each step with `assert_converged`, which compares the window's layout model with `layout.view` of the server; zoom in the pin at line 287)
- [x] Given `workspace.view` failing `not_found`, when the error arrives, then the app removes that workspace from the window and reads `workspace.list` (`Incoming::ViewGone`, `src-app/src/app/layout_bridge/sync.rs:477`; `pin_a_workspace_the_server_no_longer_holds_leaves_the_window`, `src-app/src/app/layout_pins/worker.rs:664`, layout pin in an isolated home against an in-process one-server; the close event of the same change races the refused read there, and either removes the workspace)

#### US-036: Pane gestures go to the server
**Description:** As a user, I want splits, zooms and pane closes applied by the server so that the window never shows a layout the server refused.

**Priority:** P0
**Dependencies:** Blocked by US-035

**Acceptance Criteria:**
- [x] Given a split triggered in the app, when the user triggers it, then the app sends `layout.apply` and the pane tree stays unchanged until the view revision rises (`pin_the_first_frame_draws_the_bootstrap_view_and_pane_gestures_wait_for_the_server`, `src-app/src/app/layout_pins/worker.rs:287`, layout pin in an isolated home against an in-process one-server)
- [x] Given a pane zoom, when the user triggers it, then the zoom shows only once the view revision rises (same pin, `src-app/src/app/layout_pins/worker.rs:287`)
- [x] Given a pane close, when the user triggers it, then the pane stays until the view revision rises (same pin, `src-app/src/app/layout_pins/worker.rs:287`)
- [x] Given a split in a tab that holds the pane limit, when the server refuses it, then the window never showed a new pane (`pin_a_split_at_the_pane_limit_never_shows_a_pane_and_names_the_limit`, `src-app/src/app/layout_pins/worker.rs:360`, layout pin in an isolated home against an in-process one-server)
- [x] Given that refused split, when the error arrives, then a toast names the limit (same pin, `src-app/src/app/layout_pins/worker.rs:360`; `a_refused_split_at_the_pane_limit_names_the_limit`, `src-app/src/app/layout_bridge/sync.rs:781`)

#### US-037: Navigation goes to the server
**Description:** As a user, I want focus, tabs and workspaces changed by the server so that the app needs no leased IDs.

**Priority:** P0
**Dependencies:** Blocked by US-036

**Acceptance Criteria:**
- [x] Given a pane focus change, when the user moves focus, then the focus moves once the view revision rises (`pin_navigation_waits_for_the_server_and_asks_for_no_ids`, `src-app/src/app/layout_pins/worker.rs:407`, layout pin in an isolated home against an in-process one-server; the keyboard focus moves at once, the model's focused pane follows the view)
- [x] Given a tab activation, when the user picks a tab, then it shows once the view revision rises (same pin, `src-app/src/app/layout_pins/worker.rs:407`)
- [x] Given a new tab, when the user opens it, then it appears once the view revision rises (same pin, `src-app/src/app/layout_pins/worker.rs:407`)
- [x] Given a new workspace, when the user creates it, then it appears in the sidebar once `workspaces_changed` arrives (same pin, `src-app/src/app/layout_pins/worker.rs:407`)
- [x] Given each gesture of `docs/layout-gesture-checklist.md` performed, when it ends, then the server counts no `layout.lease_ids` or `layout.adopt` call (`layout.status` now reports `lease_calls` and `adopt_calls`, `crates/paneflow-serve/src/layout_authority.rs`; the pins at `src-app/src/app/layout_pins/worker.rs:287` and `src-app/src/app/layout_pins/worker.rs:407` read both at 0 after split, zoom, close, focus, tab and workspace gestures, and `/api/control` refuses both methods before the worker; live pass on Windows 2026-12-15: both counters read 0 after keyboard gestures, a divider drag and two pane drags)
- [x] Given a navigation request that fails `not_found`, when the error arrives, then the app re-reads the workspace view and renders that revision (`Incoming::Refused`, `src-app/src/app/layout_bridge/sync.rs:450`, re-reads the request's workspace and the list; `pin_a_workspace_the_server_no_longer_holds_leaves_the_window`, `src-app/src/app/layout_pins/worker.rs:664`, selects a workspace the server just closed)

#### US-038: Tab close, motion and failures
**Description:** As a user, I want closing a tab to feel immediate and panes to move as before.

**Priority:** P0
**Dependencies:** Blocked by US-037

**Acceptance Criteria:**
- [x] Given a tab close, when the user closes it, then the tab disappears before the request answers (`pin_a_closed_tab_hides_at_once_and_comes_back_when_the_close_never_lands`, `src-app/src/app/layout_pins/worker.rs:485`, layout pin in an isolated home against an in-process one-server; `a_closing_tab_is_hidden_from_the_rendered_view_until_its_request_settles`, `src-app/src/app/layout_bridge/sync.rs:746`)
- [x] Given a tab close the server refuses, when the error arrives, then the app re-reads the view and the tab reappears (same pin, `src-app/src/app/layout_pins/worker.rs:485`: the close never lands because the server is gone, and the tab comes back from the restarted server's view)
- [x] Given a view change that moves panes, when it renders, then the layout motion animates from the displayed rects (a view renders into the window's pane tree in place, keeping each pane entity, and `animated_pane_grid`, `src-app/src/app/render.rs:416`, starts from the shown frames of the previous motion: `a_split_moves_the_old_pane_and_grows_the_new_one_from_87_percent`, `src-app/src/app/pane_motion.rs:329`; the pin at `src-app/src/app/layout_pins/worker.rs:287` asserts the view renders into the shown pane entity; observed on Windows 2026-12-15: frames captured during a split show the new pane fading and growing in while the old one shrinks)
- [x] Given a request that fails `not_found`, when the error arrives, then the app re-reads the workspace view and renders that revision (see US-037, `src-app/src/app/layout_bridge/sync.rs:450` and `src-app/src/app/layout_pins/worker.rs:664`)

#### US-039: Gestures without prediction
**Description:** As a user, I want dividers and drags to follow my pointer even though the server owns the layout.

**Priority:** P0
**Dependencies:** Blocked by US-036

**Acceptance Criteria:**
- [x] Given a divider drag, when the pointer moves, then the divider follows the pointer from gesture state (`pin_a_divider_drag_sends_one_request_and_the_released_ratio_reaches_the_server`, `src-app/src/app/layout_pins/worker.rs:528`, layout pin in an isolated home against an in-process one-server)
- [x] Given a divider drag, when ratios are sent, then at most one request is in flight and the newest ratio replaces any unsent one (`a_divider_keeps_one_request_in_flight_and_only_the_newest_ratio_waits`, `src-app/src/app/layout_bridge/sync.rs:699`; the pin at `src-app/src/app/layout_pins/worker.rs:528` sends one request on release)
- [x] Given the drag released, when the last request answers, then the view's ratio is the released ratio (pin at `src-app/src/app/layout_pins/worker.rs:528`)
- [x] Given a pane or tab drag, when it drops, then one request carries the move (`pin_a_surface_drop_sends_one_request_and_a_refused_one_keeps_the_server_view`, `src-app/src/app/layout_pins/worker.rs:582`, layout pin in an isolated home against an in-process one-server)
- [x] Given a drag whose request fails, when the error arrives, then the layout returns to the server's view (same pin, `src-app/src/app/layout_pins/worker.rs:582`: a drop into a full pane is refused, a toast names it and the window keeps the server's view)

#### US-040: Status, titles and agents as events
**Description:** As a user, I want sidebar rows and tab badges fed by server events so that the app needs no agent snapshots or worker follows.

**Priority:** P0
**Dependencies:** Blocked by US-033

**Acceptance Criteria:**
- [x] Given a terminal's title, working directory, foreground process, program status, resume record or bell change, when it happens, then attached clients receive `surface_event {surface_id, type, payload}` with the newest value (`attached_clients_receive_surface_events_with_the_newest_value_and_agent_changes`, `crates/paneflow-server/tests/workspace_view.rs:763`, real server; `terminal.foreground_changed`, `terminal.program_status_changed` and `terminal.resume_record_changed` join the worker's terminal events, and the payload also carries `session` and the `terminal.*` type)
- [x] Given several changes of one kind within one event flush, when they are sent, then only the newest is sent (`one_flush_sends_only_the_newest_title_of_a_session_but_every_bell`, `crates/paneflow-serve/src/state.rs:1468`, and the real-server test above; a bell and an exit are never coalesced)
- [x] Given an agent state change, when it happens, then attached clients receive `agent_changed` with the agent's state (`crates/paneflow-server/tests/workspace_view.rs:763`, real server)
- [x] Given the app running, when it shows agents, then it never calls `agent.follow` and never follows the host's agent snapshots (`the_window_never_follows_the_agent_stream`, `src-app/src/app/host_agents.rs:1806`, reads every source under `src-app/src/app`; the window reads `agent.snapshot` once and then takes `agent_changed`, `agent.projection` and `surface_event` from its attachment)
- [x] Given a resumed connection, when the app resumes, then it reads every surface's state once (`pin_a_restarted_server_is_drawn_again_and_every_surface_state_is_read_once`, `src-app/src/app/layout_pins/worker.rs:1050`, layout pin in an isolated home against an in-process one-server)

#### US-041: One writer for persistence
**Description:** As a user, I want one process to save my workspaces so that a crash never mixes two saved layouts (TD-13).

**Priority:** P0
**Dependencies:** Blocked by US-037

**Acceptance Criteria:**
- [x] Given any layout change, when it is saved, then the server writes `session.json` (`pin_only_the_server_writes_the_session_file_even_from_another_home`, `src-app/src/app/layout_pins/worker.rs:1103`, layout pin in an isolated home against an in-process one-server; `an_accepted_op_reaches_the_file_after_the_debounce_and_a_clean_stop_flushes_the_last_one`, `crates/paneflow-serve/tests/layout_authority.rs:275`)
- [x] Given the app connected to a server whose home is another directory, when the user splits a pane, then the app's own home holds no `session.json` (same pin, `src-app/src/app/layout_pins/worker.rs:1103`)
- [x] Given the app, when it saves window geometry, then it writes `window-state.json` (`record_window_layout`, `src-app/src/app/session.rs:216`, called by every save, spawns `window_state::save`; `the_window_state_is_written_through_a_symlink`, `src-app/src/window_state.rs:498`, writes the file; unchanged by this epic)
- [x] Given the server killed right after a change, when it restarts, then `session.json` parses and holds the layout from before or after the change (`a_server_killed_right_after_a_change_restarts_from_the_layout_before_or_after_it`, `crates/paneflow-server/tests/workspace_view.rs:863`, real `paneflow-host serve` killed 0, 20, 200 and 600 ms after a `workspace.create`)

### EP-006: Keys, input and ownership on the server

The server resolves bindings in Lua and encodes every key and pointer event; surfaces follow their owner.

**Definition of Done:** US-042 to US-049 pass on Windows and in WSL; typing, IME, paste and mouse reporting in a terminal go through `client.key` and `surface.event`; the app's shortcuts come from `client.keymap`; a binding in `init.lua` runs on the server; two windows on one surface show the owner's size.

#### US-042: Key encoding equivalence (validation)
**Description:** As a maintainer, I want proof that the server encodes keys as the replica does so that moving encoding breaks no program (A3).

**Priority:** P0
**Dependencies:** Blocked by US-024

**Acceptance Criteria:**
- [ ] Given a corpus of GPUI keystrokes (letters, digits, function keys, arrows with each modifier, Alt and Ctrl combinations, dead keys, IME text, `alt+v` and `ctrl+v`), when each is mapped to `client.key` fields and encoded by the server's path, then the bytes equal today's replica encoding under default modes
- [ ] Given the same corpus under application cursor and keypad modes, when encoded both ways, then the bytes are equal
- [ ] Given the same corpus under each Kitty keyboard flag, when encoded both ways, then the bytes are equal
- [ ] Given a keystroke the `client.key` fields cannot express, when the corpus runs, then the test fails naming it

#### US-043: `client.key`
**Description:** As a user, I want my keys encoded by the server so that the terminal's real modes decide the bytes (D2).

**Priority:** P0
**Dependencies:** Blocked by US-042

**Acceptance Criteria:**
- [ ] Given a focused terminal, when the user presses a key, then the app sends `client.key {workspace_id, surface_id, key {key, mods, consumed_mods, text, unshifted_codepoint, composing, action}}` with R1's value formats
- [ ] Given a focused terminal, when the user presses a key, then the key's echo reaches the replica only through its data stream
- [ ] Given a key no binding matches, when the server receives it, then it writes the key's encoding under its terminal's modes and answers `{handled: true}`
- [ ] Given IME composition, when the user composes, then the app draws the preedit
- [ ] Given IME composition committed, when it is sent, then the committed text arrives as `text`
- [ ] Given a `client.key` sent right after a `layout.apply` that creates the surface it names, when both run, then the key reaches the new surface
- [ ] Given a surface that closed, when a key names it, then it fails `not_found` and nothing is written

#### US-044: The keymap on the server
**Description:** As a user, I want my shortcuts defined once, on the server, so that every client sees the same bindings (D2).

**Priority:** P0
**Dependencies:** Blocked by US-043

**Acceptance Criteria:**
- [ ] Given the same chord bound by the defaults, `init.lua` and `paneflow.json`, when the server builds its keymap, then the `paneflow.json` binding applies
- [ ] Given a chord bound by the defaults and `init.lua` only, when the keymap is built, then the `init.lua` binding applies
- [ ] Given `"none"` for a chord in `paneflow.json`, when the keymap is built, then the chord is unbound
- [ ] Given `client.keymap`, when it answers, then it lists every chord with its action, its source and the keymap's revision
- [ ] Given a configuration change, when the server reloads, then `keymap_changed {revision}` is sent
- [ ] Given an invalid chord in `paneflow.json`, when the server loads it, then `config_error` names the entry
- [ ] Given that invalid chord, when the keymap is built, then every other binding applies

#### US-045: The app's shortcuts come from the server
**Description:** As a user, I want menus and shortcuts in the app to show the server's keymap so that the app keeps no keymap of its own.

**Priority:** P0
**Dependencies:** Blocked by US-044

**Acceptance Criteria:**
- [ ] Given the app's GPUI keymap, when it is built, then it binds only text-editing keys
- [ ] Given a menu entry with a binding, when the menu opens, then it shows the chord from `client.keymap`
- [ ] Given `keymap_changed`, when it arrives, then the app reads `client.keymap` again and updates its menus
- [ ] Given `client.keymap` failing, when the app starts, then menus show no chord and keys still go to the server

#### US-046: Lua bindings with Rex's time limit
**Description:** As a user, I want a broken binding to fail alone so that one bad function never freezes my keys.

**Priority:** P0
**Dependencies:** Blocked by US-044

**Acceptance Criteria:**
- [ ] Given a chord bound to a Lua function in `init.lua`, when the key arrives, then the server runs the function and answers `{handled: true}`
- [ ] Given a bound function that loops, when it runs, then it stops after 5 s and the call fails
- [ ] Given a bound function that raises an error, when it runs, then the call fails with its message
- [ ] Given a failed bound function, when the call fails, then the key does not reach the terminal
- [ ] Given a failed bound function, when the call fails, then `config_error` names the file and line

#### US-047: Client actions
**Description:** As a user, I want shortcuts that act on the window, such as settings or font size, to work from the server's keymap.

**Priority:** P0
**Dependencies:** Blocked by US-045

**Acceptance Criteria:**
- [ ] Given a chord bound to a client action, when its key arrives, then the server sends `client_action {action, args}` to the client that sent it
- [ ] Given the same key, when the server answers, then the answer is `{handled: true}`
- [ ] Given focus in a text field, when the user presses a chord bound in `client.keymap`, then the app sends `client.action {action}`
- [ ] Given focus in a text field, when the user presses a bound chord, then GPUI does not handle the key
- [ ] Given focus in a text field, when the user presses an unbound key, then GPUI handles it and nothing is sent
- [ ] Given an unknown action name, when `client.action` names it, then it fails `not_found`

#### US-048: Pointer, paste and focus events
**Description:** As a user, I want mouse reporting, wheel, paste and focus encoded by the server so that a program's modes decide them (TD-10).

**Priority:** P0
**Dependencies:** Blocked by US-043

**Acceptance Criteria:**
- [ ] Given a program with mouse tracking on, when the user clicks in its pane, then the app sends `surface.event` with `{type: "mouse", payload: {action: "press", button: "left", x_px, y_px, mods}}`
- [ ] Given that mouse event, when the server receives it, then it writes the active mouse mode's encoding for the cell under `x_px`, `y_px`
- [ ] Given SGR pixel mouse mode (1016) on, when the user clicks, then the server writes the pixel position
- [ ] Given a program with mouse tracking on, when the user scrolls, then the app sends `{type: "wheel", payload: {delta_x, delta_y, unit, x_px, y_px, mods}}`
- [ ] Given that wheel event, when the server receives it, then it writes the wheel encoding of the active mouse mode
- [ ] Given a paste, when the user pastes, then the app sends `{type: "paste", payload: {text}}`
- [ ] Given bracketed paste on, when the server receives a paste, then it wraps the text in the paste markers
- [ ] Given bracketed paste off, when the server receives text with newlines, then it writes each newline as a carriage return
- [ ] Given focus reporting on, when the pane gains focus, then the app sends `{type: "focus", payload: {action: "in"}}`
- [ ] Given focus reporting on, when the server receives a focus event, then it writes the focus sequence
- [ ] Given mouse tracking off, when the user drags, then the replica selects text and nothing is sent
- [ ] Given `surface.event` naming a closed surface, when it arrives, then it fails `not_found`
- [ ] Given an unknown `type`, when it arrives, then it fails `bad_request`
- [ ] Given a `mouse` payload without `x_px`, when it arrives, then it fails `bad_request`

#### US-049: Ownership
**Description:** As a user with two windows on one surface, I want the surface to follow one window's size so that the program never flips between sizes (TD-11).

**Priority:** P0
**Dependencies:** Blocked by US-043

**Acceptance Criteria:**
- [ ] Given a client that sends `surface.own {mode: "take"}`, when it answers, then `surface_owner_changed` names that client
- [ ] Given the owner, when it sends `terminal.resize`, then the surface takes that size
- [ ] Given a client that is not the owner, when it sends `terminal.resize`, then it fails `refused`
- [ ] Given a client that sent `surface.own {mode: "request"}`, when the owner leaves, then that client becomes the owner
- [ ] Given an owner whose connection drops, when it resumes within 60 s, then it is the owner again

### EP-007: The server outlives app updates

Updating the app never ends a program; restarting the server is an explicit choice.

**Definition of Done:** US-050 to US-056 pass on Windows and in WSL; an MSI update of the app on Windows leaves the server and its programs running and the new app attaches to them; an out-of-date server restarts only after the user confirms; after a restart every workspace comes back and programs that report OSC 7577 resume.

#### US-050: The server runs from a versioned copy
**Description:** As a user, I want the server to run from its own copy so that installing an update never touches it (TD-12).

**Priority:** P0
**Dependencies:** Blocked by US-049

**Acceptance Criteria:**
- [ ] Given no server running, when the app starts one, then it copies `paneflow-host`, `paneflow-ai-hook`, `paneflow-shim` and `paneflow-resume` to `PANEFLOW_HOME/server/<version>-<build-id>/`
- [ ] Given that copy, when the server starts, then it runs from the copy
- [ ] Given a copy with the same build ID already present, when a server starts, then it is reused
- [ ] Given copies no running server uses, when a server starts, then they are deleted
- [ ] Given `PANEFLOW_HOME` set to a scratch directory, when the server starts, then its copy lands under that directory
- [ ] Given a copy that fails (disk full, permissions), when the start fails, then the error names the path

#### US-051: Start and readiness
**Description:** As a client, I want to know when a server I started is ready so that my first call never races its start (A13).

**Priority:** P0
**Dependencies:** Blocked by US-050

**Acceptance Criteria:**
- [ ] Given a client that starts the server, when the server binds its endpoint, then it signals readiness on the pipe the client passed it
- [ ] Given that signal on Windows, when the server was started detached, then the client receives it
- [ ] Given two clients that start the server at once, when both race, then one server runs and both connect to it
- [ ] Given a server that fails before readiness, when its pipe closes, then the client reports the tail of its log

#### US-052: The out-of-date server
**Description:** As a user, I want to be told when my server is too old and decide when to restart it (D1).

**Priority:** P0
**Dependencies:** Blocked by US-051

**Acceptance Criteria:**
- [ ] Given no common revision, when the app connects, then it shows "The running Paneflow server is out of date." with "Restart server" and "Not now"
- [ ] Given a feature that needs a newer revision, when the user invokes it, then the app shows the same notice
- [ ] Given "Restart server", when the user picks it, then the app asks "Restarting the server ends everything running in your workspaces. Programs that report Program Resume come back."
- [ ] Given that question, when the user confirms, then the app stops the server and starts the current build's server through the start path of US-051
- [ ] Given that question, when the user cancels, then nothing ends
- [ ] Given "Not now" with a common revision, when the user picks it, then the app keeps working at that revision
- [ ] Given "Not now" with no common revision, when the user picks it, then the app keeps the notice and ends nothing

#### US-053: An app update keeps the server (validation)
**Description:** As a user, I want to update Paneflow without losing my running agents (D1, A4).

**Priority:** P0
**Dependencies:** Blocked by US-052, US-027, US-041, US-047, US-048

**Acceptance Criteria:**
- [ ] Given a server running agents on Windows, when an MSI of a newer build installs over the app, then the installer finishes without a files-in-use prompt
- [ ] Given the same update, when it finishes, then the server's pid is unchanged
- [ ] Given the new app, when it starts, then it attaches to the older server through a common revision
- [ ] Given the new app attached, when the panes render, then each shows its program still running
- [ ] Given a Linux package update in WSL with a server running, when it installs, then the server's pid is unchanged
- [ ] Given a new app whose revisions do not overlap the server's, when it starts, then it shows the out-of-date notice and no program ends before the user answers it

#### US-054: Restart restores and resumes
**Description:** As a user who restarts the server, I want my workspaces back and my agents resumed.

**Priority:** P0
**Dependencies:** Blocked by US-053

**Acceptance Criteria:**
- [ ] Given a confirmed restart, when the server stops, then it has saved every workspace first
- [ ] Given a confirmed restart, when the server stops, then it has saved every Program Resume record first
- [ ] Given the new server, when it starts, then it restores every workspace
- [ ] Given each restored terminal, when it starts, then it runs a shell in its saved directory
- [ ] Given each trusted Program Resume record, when the server restores its pane, then it relaunches it as `tasks/prd-rex-protocol-alignment.md` defines
- [ ] Given connected clients, when the new server is up, then they reconnect and re-read every view
- [ ] Given a new server that fails to start, when it fails, then the app shows the error and the saved state is unchanged

#### US-055: The first upgrade from the legacy host
**Description:** As a user upgrading to this release, I want to be asked once before my programs end.

**Priority:** P0
**Dependencies:** Blocked by US-054

**Acceptance Criteria:**
- [ ] Given a legacy host that speaks only line-JSON, when the new app starts, then it shows the restart confirmation saying this happens once
- [ ] Given consent, when the user confirms, then the legacy host is stopped through `host.shutdown`
- [ ] Given the legacy host stopped, when the new server starts, then it restores the workspaces and relaunches trusted Program Resume records
- [ ] Given refusal, when the user declines, then the app quits and the legacy host keeps running

#### US-056: `server.status` and `paneflow server`
**Description:** As a CLI user, I want to see and control the server from the command line.

**Priority:** P0
**Dependencies:** Blocked by US-054

**Acceptance Criteria:**
- [ ] Given `server.status`, when it answers, then it returns the pid, version, build ID, API revisions, endpoint and uptime
- [ ] Given `paneflow server status`, when it runs, then it prints `server.status`
- [ ] Given `paneflow server restart` in a terminal, when it runs, then it asks the confirmation of US-052 before restarting
- [ ] Given `paneflow server restart` without a terminal and without `--yes`, when it runs, then it exits non-zero and restarts nothing
- [ ] Given `paneflow server stop`, when it runs, then it asks the same confirmation before stopping
- [ ] Given `paneflow host stop` or `paneflow serve stop`, when either runs, then it exits non-zero and names `paneflow server stop`

### EP-008: Other machines

The app and the CLI reach servers on other machines over SSH, a tailnet and paired devices.

**Definition of Done:** US-057 to US-067 pass; from Windows, the CLI and the app reach a server in WSL over SSH; a tailnet caller of the same owner connects and a caller of another user is refused; a device paired with a confirmed code connects and an unpaired one is refused; the app shows local and remote workspaces side by side.

#### US-057: The host list
**Description:** As a user, I want the machines I use saved on my server so that every client offers them.

**Priority:** P0
**Dependencies:** Blocked by US-056

**Acceptance Criteria:**
- [ ] Given `hosts.put {host {id?, label, endpoints}}` with a valid host, when it runs, then the server stores it
- [ ] Given a stored host, when it changes, then `hosts_changed` is sent
- [ ] Given a label that is empty, has outer spaces or is over 64 characters, when it is put, then it fails `bad_request` naming the field
- [ ] Given a label equal to another host's ignoring case, when it is put, then it fails `conflict` naming the other host
- [ ] Given a Unix socket or named pipe endpoint, when it is put, then it fails `bad_request`
- [ ] Given `paneflow hosts ls`, when it runs, then it prints what `hosts.list` returns
- [ ] Given `paneflow hosts add <label> <address>`, when it runs, then it calls `hosts.put`
- [ ] Given `paneflow hosts rm <label>`, when it runs, then it calls `hosts.remove`
- [ ] Given `paneflow hosts check`, when it runs, then it reports each host up or down with the failure detail

#### US-058: SSH
**Description:** As a user, I want `-S ssh://devbox` to reach the server there with my own ssh setup (TD-14, A7).

**Priority:** P0
**Dependencies:** Blocked by US-057

**Acceptance Criteria:**
- [ ] Given `paneflow -S ssh://[user@]host[:port] <command>`, when it runs, then it spawns the system `ssh` with `BatchMode=yes` running `paneflow __internal dial-stdio` on the remote
- [ ] Given that ssh process, when the command runs, then it speaks the control protocol over the process's stdio
- [ ] Given a Windows client and a Linux remote, when a remote terminal prints the 32 MiB flood of W03 (R11), then every byte arrives intact
- [ ] Given no server on the remote, when `dial-stdio` runs, then it starts the login user's server and bridges to it
- [ ] Given ssh that needs a password, a passphrase or a host key decision, when it fails, then the CLI exits non-zero with the `ssh:` detail
- [ ] Given that failure, when the message prints, then it says to run `ssh <host>` once in a terminal
- [ ] Given a remote without Paneflow, when it fails, then the detail says Paneflow is not installed on the host
- [ ] Given a remote server with no common revision, when the client connects, then it fails naming both ranges

#### US-059: Remote hosts in the sidebar
**Description:** As a user, I want my remote servers' workspaces listed beside my local ones.

**Priority:** P0
**Dependencies:** Blocked by US-058

**Acceptance Criteria:**
- [ ] Given a host in the list, when the user connects it from the sidebar, then its workspaces appear grouped under its label
- [ ] Given two connected servers, when the app runs, then it holds one control connection to each
- [ ] Given a host that cannot be reached, when the user connects it, then the sidebar shows the failure detail
- [ ] Given a connected host, when the user disconnects it, then its workspaces leave the sidebar

#### US-060: Remote workspaces route to their server
**Description:** As a user, I want a remote workspace to behave as a local one so that its layout, keys and output go to its own server.

**Priority:** P0
**Dependencies:** Blocked by US-059

**Acceptance Criteria:**
- [ ] Given a remote workspace, when the user changes its layout, then the request goes over that server's control connection
- [ ] Given a remote workspace, when the user types in it, then `client.key` goes over that server's control connection
- [ ] Given a remote terminal, when it renders, then its data stream comes from that server
- [ ] Given a remote request that fails `not_found`, when the error arrives, then the app re-reads that workspace's view from its server

#### US-061: Remote connection loss and local-only features
**Description:** As a user, I want a lost remote to stay readable and the local-only tools to say why they are off.

**Priority:** P0
**Dependencies:** Blocked by US-060

**Acceptance Criteria:**
- [ ] Given a remote connection lost, when it drops, then its workspaces show "Reconnecting"
- [ ] Given a lost remote, when the user looks at its workspaces, then they keep their last view and accept no input
- [ ] Given the connection back, when it returns, then the workspaces re-read their views and accept input
- [ ] Given a remote workspace, when the user opens the dock, files, diff, editor or git panel, then it shows "Available for workspaces on this machine."

#### US-062: Tailnet backend (validation)
**Description:** As a maintainer, I want the embedded and system Tailscale options measured so that TD-15's rule decides (A5).

**Priority:** P0
**Dependencies:** Blocked by US-008

**Acceptance Criteria:**
- [ ] Given `tailscale-rs` on each of Windows x86_64, Linux x86_64, Linux aarch64 and macOS aarch64, when a spike builds it, then the PRD changelog records whether it builds
- [ ] Given each target where it builds, when the spike runs with an auth key, then the changelog records whether it joins, accepts a connection, and names the caller's owner
- [ ] Given each target where it builds, when release sizes are compared, then the changelog records the size delta
- [ ] Given the system `tailscaled` on Windows and Linux, when a spike listens on its tailnet address, then the changelog records whether `/localapi/v0/whois` names the caller's owner
- [ ] Given both results, when TD-15's rule is applied, then the changelog records the backend chosen and why
- [ ] Given a target where a spike fails, when it is recorded, then the failure text is kept

#### US-063: The tailnet listener
**Description:** As a user on my tailnet, I want my other devices to reach my server and no one else's.

**Priority:** P0
**Dependencies:** Blocked by US-062

**Acceptance Criteria:**
- [ ] Given `server.tailnet` enabled in `paneflow.json`, when the server starts, then it listens on the tailnet with the backend US-062 chose and the port TD-15 gives it
- [ ] Given the system backend without `server.tailnet.port`, when the server starts, then it logs that the tailnet listener needs a port and starts without it
- [ ] Given a caller whose Tailscale user owns the server's node, when it connects, then it is admitted
- [ ] Given that admitted caller, when its principal is decided, then TD-05's rule applies
- [ ] Given a caller of another user, a tagged device or an unidentifiable caller, when it connects, then it gets 403
- [ ] Given another tailnet device of the same owner, when `paneflow -S` runs with the address form TD-18 gives the chosen backend, then it reaches the server

#### US-064: Pairing link and request
**Description:** As a user, I want to open a pairing window and see the device that asks so that only devices I approve can connect (TD-16).

**Priority:** P0
**Dependencies:** Blocked by US-056

**Acceptance Criteria:**
- [ ] Given `server.pairing.listen` set and `server.pairing.open {name}` on the local endpoint, when it answers, then it returns a `paneflow://pair?...` link with TD-16's fields
- [ ] Given that link, when five minutes pass, then a device presenting it is refused
- [ ] Given a second `server.pairing.open`, when it answers, then the first link is refused
- [ ] Given a request waiting, when a second device presents the link, then it is refused with `conflict`
- [ ] Given `server.pairing.listen` unset, when `server.pairing.open` is called, then it fails `not_supported` naming the key
- [ ] Given a device that connects over TLS, when it checks the server certificate, then it accepts only the key fingerprint in the link
- [ ] Given a device that presents the token and completes the commit-reveal exchange of TD-16, when it asks, then `server.status` shows the request with the device ID, its name and the six-digit code
- [ ] Given the device and the server, when both show the code, then the codes are equal

#### US-065: Pairing confirmation and paired access
**Description:** As a user, I want a device paired only after I check its code so that a stranger who saw the link cannot pair (A12).

**Priority:** P0
**Dependencies:** Blocked by US-064

**Acceptance Criteria:**
- [ ] Given `server.pairing.confirm {device_id}` on the local endpoint, when it runs, then the device is paired and the pairing window closes
- [ ] Given a paired device, when it connects with its key, then it is admitted
- [ ] Given a device that is not paired, when it connects to the pairing listener without a valid token, then it gets 403
- [ ] Given the test vectors of TD-16, when the server and the device compute the code, then each equals the vector's expected code
- [ ] Given one input changed alone (fingerprint, device key, `Nd`, `Ns` or token), when the code is computed, then it differs from the vector's code
- [ ] Given a device whose revealed `Nd` does not match its commitment, when the reveal arrives, then the server refuses the request
- [ ] Given a device that reveals `Nd` before the server sent `Ns`, when the reveal arrives, then the server refuses the request
- [ ] Given a confirmed link, when another device presents it, then it is refused
- [ ] Given `server.pairing.reject {device_id}`, when it runs, then the request is dropped
- [ ] Given `server.pairing.remove {device_id}`, when it runs, then the device's connections close
- [ ] Given a removed device, when it connects again, then it gets 403
- [ ] Given any `server.pairing.*` method over TCP or the tailnet, when it arrives, then it gets 403

#### US-066: Pairing in the app
**Description:** As a user, I want to pair from the app with a QR code or a link.

**Priority:** P1
**Dependencies:** Blocked by US-065

**Acceptance Criteria:**
- [ ] Given Settings > Devices, when the user starts pairing, then the app shows the link and its QR code
- [ ] Given a device that asks, when its request arrives, then the app shows its name, its code, Confirm and Reject
- [ ] Given another Paneflow app, when the user pastes a link in "Pair with a server", then it shows the same code and waits for confirmation
- [ ] Given an expired or used link pasted, when it fails, then the app says "This pairing link is no longer valid."
- [ ] Given the paired devices list, when the user removes a device, then it disappears from the list

#### US-067: Remote listener safety
**Description:** As a user, I want no listener to expose my terminals to anyone I did not admit (R10).

**Priority:** P0
**Dependencies:** Blocked by US-063, US-065

**Acceptance Criteria:**
- [ ] Given a non-loopback address in `server.listen`, when the server starts, then it refuses that listener and logs why
- [ ] Given `tcp://127.0.0.1:<port>` in `server.listen` without `server.allow_anonymous: true`, when the server starts, then it refuses that listener and logs why
- [ ] Given a loopback TCP listener, when a handshake's `Host` is not the listener's address, then it gets 403
- [ ] Given a loopback TCP listener, when a handshake's `Origin` is `null`, then it gets 403
- [ ] Given a loopback TCP listener, when a handshake's `Origin` is not in `server.allowed_origins`, then it gets 403
- [ ] Given a loopback TCP listener, when a handshake carries no `Origin`, then its caller is `External`
- [ ] Given a remote `Window` principal, when it calls `pane.write`, then R4.2's consent rules apply as for a local window
- [ ] Given a remote `External` caller, when it calls any method, then it gets the decision the decision table gives a local external caller
- [ ] Given a data stream whose opener has lost access (a removed device, a withdrawn grant), when its RESUME arrives, then it gets REJECT `0x01`, and a stream that opener is still reading is closed. *(Changelog 1.7: the server records who opened a stream and checks that principal again on every RESUME.)*
- [ ] Given a data stream that keeps resuming, when it reaches the absolute lifetime of its record, then the server ends it and a new stream needs a new ticket. *(Changelog 1.7.)*

### EP-009: The old paths leave

Only the new protocol remains; the docs and gates describe one server.

**Definition of Done:** US-068 to US-071 pass on Windows and in WSL; the server listens only on its endpoint, the pane endpoints and its configured listeners; the app holds no endpoint of its own; perf gate scenarios and benches name the server; `AGENTS.md` describes the new model.

#### US-068: Remove the line-JSON endpoints
**Description:** As a maintainer, I want one protocol so that nothing is kept twice (TD-04).

**Priority:** P0
**Dependencies:** Blocked by US-067

**Acceptance Criteria:**
- [ ] Given the server, when it starts, then it listens only on its endpoint, the pane endpoints and the listeners its configuration enables
- [ ] Given an old client speaking line-JSON, when it connects, then it gets an HTTP 400 naming the new protocol
- [ ] Given `paneflow serve run`, when it runs, then it exits non-zero naming `paneflow server`
- [ ] Given the workspace, when it builds, then no crate encodes base64 terminal chunks

#### US-069: Remove the window endpoint and owner routing
**Description:** As a maintainer, I want the app to hold no endpoint so that every client is equal.

**Priority:** P0
**Dependencies:** Blocked by US-068

**Acceptance Criteria:**
- [ ] Given the app running, when the runtime directory is listed, then it holds no endpoint of the app's
- [ ] Given `paneflow api describe` for every method, when it prints, then no output names an owner
- [ ] Given a guard test, when code adds a listener outside the server's transport module, then the test fails
- [ ] Given `PANEFLOW_SOCKET_PATH` set by an old script, when the CLI runs, then it says the variable is replaced by `PANEFLOW_SERVER`

#### US-070: Perf gates and benches name the server
**Description:** As a maintainer, I want the gates to measure the one server so that no budget refers to a process that is gone (R2.2).

**Priority:** P0
**Dependencies:** Blocked by US-069

**Acceptance Criteria:**
- [ ] Given `benchmarks/gates.sh`, when it reports, then its table lists `server.idle.*` budgets and no `host.idle.*` or `worker.idle.*` budget
- [ ] Given each `host.idle.*` and `worker.idle.*` budget on origin/main, when the gates report, then a `server.idle.*` budget carries its value, or the sum of both values for a counter both processes had (`cpu_ms`)
- [ ] Given `server.status`, when it answers, then it reports the host and worker work counters together
- [ ] Given `benchmarks/worker.sh`, when it runs, then it measures the round trip of a no-op request on `/api/control`
- [ ] Given the same script, when it runs, then it measures a `client.key` to echo round trip and a `layout.apply` to applied view round trip (A6)
- [ ] Given the same script, when it ends, then it writes `benchmarks/results/server-<stamp>-<sha>.json`
- [ ] Given a gate scenario whose server did not start, when the gate runs, then the budget is reported missing with its reason

#### US-071: The repository documents one server
**Description:** As an agent working on Paneflow, I want `AGENTS.md` to describe the new model so that I do not rebuild the old one.

**Priority:** P0
**Dependencies:** Blocked by US-070

**Acceptance Criteria:**
- [ ] Given the repository tests, when they run, then a test fails if `AGENTS.md` names `layout.lease_ids`, `paneflow serve run` or `PANEFLOW_SOCKET_PATH`
- [ ] Given the same test, when it runs, then it fails if `AGENTS.md` says an op is applied to the window's own model first (D7)
- [ ] Given the same test, when it runs, then it fails unless `AGENTS.md` names `/api/help` and `/llms.txt`
- [ ] Given the same test, when it runs, then it fails if `AGENTS.md` names a `tasks/rex-re` path
- [ ] Given the same test, when it runs, then it fails unless the unreleased section of `CHANGELOG.md` names the one-time server restart

### EP-010: Linux validation on Fedora

The new server is proven on Arthur's Fedora machine, where the Linux-only checks run.

**Definition of Done:** US-072 to US-074 pass on Fedora; caller identity holds on both kernels of R11; every perf gate budget passes; the live pass under Wayland and X11 records each check of US-074 as done.

#### US-072: Caller identity on real kernels
**Description:** As a maintainer, I want pane identity proven on the kernels Paneflow supports so that TD-05 holds where `SO_PEERPIDFD` is missing.

**Priority:** P0
**Dependencies:** Blocked by US-071

**Acceptance Criteria:**
- [ ] Given a pane process on kernel 5.15, when it calls the server's main endpoint, then it is the `Pane` principal
- [ ] Given a pane process on kernel 6.8, when it calls the server's main endpoint, then it is the `Pane` principal
- [ ] Given `/proc` mounted with `hidepid=2` on each kernel, when a pane process calls, then it is the `Pane` principal
- [ ] Given a process outside every pane, when it calls, then it is the `External` principal
- [ ] Given a process of another user on kernel 5.15, when it opens the server's socket, then the connection is refused

#### US-073: Perf gates and baselines
**Description:** As a maintainer, I want the gates and baselines recorded on the new server so that later changes compare against it (R2.2).

**Priority:** P0
**Dependencies:** Blocked by US-072

**Acceptance Criteria:**
- [ ] Given the server idle scenario, when the gates measure it, then every `server.idle.*` budget holds
- [ ] Given the desktop scenarios, when the gates measure them, then every budget holds
- [ ] Given an allocation column that this PRD's code moved, when the gates run, then its baseline is refreshed in the same change with the cause named, as `AGENTS.md` requires
- [ ] Given `gates.rs` on the final commit, when its budgets are compared with origin/main, then none is higher (R0.2)
- [ ] Given `benchmarks/worker.sh` on Fedora, when it runs, then the PRD changelog records the control, key echo and layout round trips

#### US-074: Live pass on Fedora
**Description:** As Arthur, I want the server used for real on Linux so that it is proven where I work.

**Priority:** P0
**Dependencies:** Blocked by US-073

**Acceptance Criteria:**
- [ ] Given a tagged debug instance under Wayland, when the implementing agent splits a pane, then the new pane opens with a shell
- [ ] Given that instance, when the agent types `echo ok` in a pane, then `ok` shows in it
- [ ] Given that instance, when the agent runs Claude Code in a pane, then the sidebar shows its working state during a turn
- [ ] Given that instance, when the agent runs Codex in a pane, then the sidebar shows its working state during a turn
- [ ] Given that instance with Claude Code in a pane, when the agent restarts the server and confirms, then every workspace comes back and Claude Code resumes its conversation
- [ ] Given the same build under X11, when the agent splits a pane, then the new pane opens with a shell
- [ ] Given the X11 instance, when the agent types `echo ok`, then `ok` shows in the pane
- [ ] Given the X11 instance, when the agent restarts the server and confirms, then every workspace comes back
- [ ] Given a Paneflow server in a throwaway KVM machine on the Fedora host, reached over SSH, when the agent types `echo ok` in its workspace, then `ok` shows
- [ ] Given that remote workspace, when the agent splits a pane, then the new pane opens with a shell on the remote
- [ ] Given the tailnet listener on Fedora, when a KVM machine joined to the tailnet as the owner's device connects, then it is admitted
- [ ] Given the tailnet listener on Fedora, when a KVM machine joined with a tagged auth key connects, then it gets 403
- [ ] Given the live session, when it ends, then the changelog records how many data streams closed with 1013 (A10)

### EP-011: macOS validation

The macOS-specific parts are proven on the rented Scaleway Mac.

**Definition of Done:** US-075 passes on the Scaleway Mac.

#### US-075: The server copy and the endpoint on macOS (validation)
**Description:** As a maintainer, I want the versioned server copy proven on macOS so that A4 holds there.

**Priority:** P0
**Dependencies:** Blocked by US-074

**Acceptance Criteria:**
- [ ] Given the signed app, when it copies the server to `PANEFLOW_HOME/server/`, then `codesign --verify` accepts the copy
- [ ] Given that copy, when it starts, then no Gatekeeper prompt appears
- [ ] Given a copy whose signature fails verification, when the app tries to start it, then it reports the failure and starts nothing
- [ ] Given a replaced app bundle, when the new app starts, then the old server's pid is unchanged and the new app attaches
- [ ] Given the Unix socket, when the server creates it, then its mode is 0600
- [ ] Given a headless session, when the CLI creates a workspace, splits it and sends `echo ok` to the new pane, then `paneflow read` of that pane shows `ok`
- [ ] Given checks that need a display, when they cannot run, then the changelog lists them as not run

### EP-012: Every CI leg green

The final commit passes every required job, so the change can be released when Arthur asks (R8.3).

**Definition of Done:** US-076 to US-078 pass: every required job of `run_tests.yml` is green on the final commit.

#### US-076: Linux and style legs green
**Description:** As a maintainer, I want the Linux and style jobs green on the final commit.

**Priority:** P0
**Dependencies:** Blocked by US-075

**Acceptance Criteria:**
- [ ] Given the final commit, when `Style (fmt + clippy)` runs, then it passes
- [ ] Given the final commit, when the Linux x86_64 and aarch64 jobs run, then they pass
- [ ] Given the final commit, when `perf_gates` runs, then it passes
- [ ] Given the final commit's Linux runs, when their JUnit reports are listed, then no test is reported FLAKY
- [ ] Given `.config/nextest.toml` on the final commit, when its quarantine is listed, then it holds at most four tests, each naming its issue (R7.3)

#### US-077: Windows leg green
**Description:** As a maintainer, I want the Windows job green on the final commit.

**Priority:** P0
**Dependencies:** Blocked by US-076

**Acceptance Criteria:**
- [ ] Given the final commit, when `Windows x86_64 libghostty check` runs, then it passes
- [ ] Given the final commit's Windows run, when its JUnit report is listed, then no test is reported FLAKY

#### US-078: macOS leg green
**Description:** As a maintainer, I want the macOS job green on the final commit.

**Priority:** P0
**Dependencies:** Blocked by US-077

**Acceptance Criteria:**
- [ ] Given the final commit, when `macOS aarch64 smoke build` runs, then it passes
- [ ] Given the final commit's macOS job, when it ends, then it passed on its first attempt that ran to completion

## Open Questions

- **Q1:** Should Paneflow run relays so paired devices reach a server behind NAT, as Rex does through relays Superlogical runs (R4)? It is a service to operate, with a cost and a privacy surface.
- **Q2:** Should remote data streams be compressed? Rex never compresses data connections (R1) and tungstenite has no permessage-deflate (R7); the question matters only for slow remote links.
- **Q3:** Should the binary be renamed `paneflow-server` (TD-01)? It touches every package format and the license roots (R8.4).
- **Q4:** Should a later PRD install Paneflow on a remote machine over SSH, as Rex does on Linux (R3)?
- **Q5:** Should the window follow the `detached` flag of a server view? Today the placement lives only in the window (`window-state.json`), so a pane another client detaches through `layout.apply`, or one detached with no saved placement, stays drawn in its tab while the server marks it detached; detaching it again from the window works.

## Files NOT to Modify

- `RULES.md`: the owner's invariants (R0.1).
- `native/**`, `vendor/**` and `crates/paneflow-libghostty-sys/**`: the terminal engine and upstream copies; the server uses bound functions only.
- `crates/paneflow-host/src/sandbox/**`: the agent sandbox does not change.
- `src-app/src/terminal/types.rs` mirrors and the `alacritty_is_absent_from_the_app_crate` guard: engine types stay behind `TerminalSessionBackend` (R1.1).
- `.github/workflows/**`: only EP-012 changes a workflow, to fix a red job.
- The fence test `the_conductor_skill_states_the_fence_rule_and_the_cli_surface_and_names_no_mcp_tool`: it must keep passing as is (R4.1).
- Released sections of `CHANGELOG.md`: new entries go under the unreleased heading.
[/PRD]
