[PRD]
# PRD: Per-pane information, as Rex shows it

## Changelog

| Version | Date | Author | Summary |
|---------|------|--------|---------|
| 1.0 | 2026-12-12 | Arthur Jean | Initial PRD. Sources: static reverse engineering of Rex's client `rexapp.exe` (Odin, sha1 d8813310) and server `bin\rex.exe` (Go 1.27.4, sha1 c07d5191), build of 2026-12-11, four studies on 2026-12-12 with every load-bearing claim re-checked by disassembly or decompilation (evidence: `tasks/rex-re/pane-summary.md`, local); two read-only audits of the Paneflow working tree on 2026-12-12. Decisions by Arthur on 2026-12-12: everything as Rex (no generated title, a user tab name wins, the status layer ported whole). 6 epics, 24 stories. |
| 1.1 | 2026-12-12 | Arthur Jean | Rubric review fixes: F3 restated (child exit removes only working and blocked, re-checked at `childExited` block.go:766; the evidence note said otherwise and was corrected); TD-03 reads the title owner on arrival as Rex does, closing A1; TD-05b adds Rex's `terminal.prefer_generated_titles`; TD-05c fixes where the prettifier applies; TD-13 keeps the hover-revealed close button (Rex's close-on-hover mode); TD-14 makes `surface.list` the entry point for pane text and state; criteria split to one fact each; dependencies completed (US-006 on US-007, US-015 on US-016, US-021 and US-022 on US-009, US-024 on every leaf); `TabTitleSource` removal moved into the migration story. |
| 1.2 | 2026-12-12 | Arthur Jean | US-001 settled from the decompiled client: a title owned by an exited non-shell process is kept until a program replaces it (`process_changed` never writes the cached title, shell flag or owner pid; `block_label` checks no owner liveness on that path). US-006's last criterion states it; A3 is closed. |
| 1.3 | 2026-12-12 | Arthur Jean | EP-001 implemented (US-002 to US-005), departures found by the work: (a) TD-01: the single `declared_status` stays published beside the new `facts` (title owner, foreground process, record list) until EP-004 moves its consumers, so nothing that reads it breaks in between; (b) TD-03: on Windows, where a pane has no foreground process group, the 100 ms reuse is keyed on the pane job's process counts (started, running; `PaneJob::process_counts`, `crates/paneflow-peer/src/windows.rs`) and a changed count reads a fresh process listing, because cmd retitles the console as it starts a command and a reused read named the shell instead of the program (US-002 second criterion failed before this); the 100 ms reuse stands while the counts hold, except that a read naming the session leader (the shell itself) is reused for 20 ms only and is otherwise redone on a fresh listing, because a shell started through an App Execution Alias (`pwsh` from WindowsApps) runs outside the pane job, so its children never move the counts: the live pass on a tagged debug instance first reported `pwsh.exe` as the owner of a title `claude.exe` set as it started, and after this rule `claude.exe`; the 20 ms floor bounds the listings a shell that floods titles itself can cost (`runtime::tests::ten_thousand_distinct_status_ids_keep_the_host_bounded`); (c) TD-04: the scan only ran on new output, so a `cd` or a program that prints nothing was never seen; the facts are now re-read at least every second (`FACTS_REFRESH`, `crates/paneflow-host/src/viewport_scan.rs`) and published on change only; (d) a record's owner is the foreground process when the host receives it, as Rex's owner stamps; on Windows the foreground is the newest descendant at each level of the session leader's tree; (e) the host persists the title and its owner in the session manifest, so a restarted desktop reads them again; a new generation clears the foreground and the records but keeps the title and its owner, as US-001 keeps a title until a program replaces it; (f) `surface.list` reports them as `program_title`, `title_owner`, `foreground` and `program_records`; its `title` stays the desktop's own mirror title until EP-002 composes the pane text; (g) US-003's criteria are proven with cmd (Windows) and sh (Linux) as the shell and a program named `node`, because pwsh never changes its process cwd on `cd` (EP-002 prefers OSC 7, as Rex does); (h) US-004's restart criterion is proven by restarting the session (a new engine store) inside one host, since an in-process host cannot outlive its sessions; (i) US-005's third criterion is proven on Windows by the owner starting a child that becomes the foreground, and on Linux by a background job's record, owned by the shell, expiring when `sleep 30` takes the foreground; (j) on Windows, a record sent by a short-lived child (a one-shot `powershell -Command` write) now expires when that child exits and the shell is the foreground again, as US-005's fourth criterion requires; the Windows emitters of the older tests that expected such a `working` or `blocked` record to stay (`crates/paneflow-host/src/host/tests.rs`, `crates/paneflow-serve/tests/{controller_conformance,events_conformance,worker_usage}.rs`, `src-app/tests/{cli_controller,cli_delivery}.rs`) start the writer in the background with `start /b` and keep it alive, so the writer stays the foreground; (k) `prd-rex-protocol-alignment.md` TD-08 (c) and its US-004 third criterion (a typed key drops done) are retired by TD-09; `server.rs` `no_input_of_any_origin_removes_a_declared_done` now asserts the opposite. |
| 1.4 | 2026-12-12 | Arthur Jean | EP-001 review, three defects fixed: (a) replaces 1.3 (d) for Windows: the foreground is the job leader, found by descending from the session leader to its newest child only through shells (the `is_shell` list of TD-06) and Paneflow's launchers (`paneflow-resume`, `paneflow-shim`), so a program's own children (an agent's tools and hooks) neither take the foreground, which released the agent's `working` and `blocked` records whenever it ran a tool, nor own the titles it sets, as on Unix where they share its process group (`pane_facts::job_leader`; proof `crates/paneflow-host/tests/pane_facts.rs` `a_program_running_a_child_keeps_the_foreground_its_title_and_its_working_record`, red before the fix with the child named as the title owner); (b) replaces 1.3 (i) for Windows: US-005's third criterion is proven by an owner started in the background (`start /b ... <nul`) whose record expires when `node` takes the foreground, the same shape as the Linux proof; (c) TD-03: the fresh listing that rereads a shell-owned read now runs only when a title or a record arrives; a viewport scan reads the shared 100 ms listing (`OwnerCause::Scan`), so each idle Windows shell pane no longer costs one full process listing per second; (d) the desktop holds the program title for `surface.list` but no longer redraws for a title alone (`HostAgentRow::shows_the_same`, `PaneHostFacts::shows_the_same`), since nothing shows it before EP-002 and a spinner title would have woken the app ten times a second (the `desktop.tui_30_workspaces.sidebar_renders` budget); EP-002 restores the redraw when the pane text reads the title; (e) TD-09 broke `paneflow send --submit` for a turn that starts and ends between two scans after a held `done` (the typed command used to drop that `done`, the only state change the CLI saw; `src-app/tests/cli_delivery.rs` `a_submit_reports_the_start_of_a_turn_that_ended_before_any_sample` failed on every run): the worker now advances `state_seq` by two for such a missed turn, still inventing no busy state (`state::tests::a_turn_that_ended_between_two_scans_notifies_once_and_invents_no_busy_state`); (f) the facts now announce worker events of their own, so `crates/paneflow-serve/tests/worker_lifecycle.rs` reads a hook's frame by session and kind instead of the next frame of any session, and its Windows writers stay alive as 1.3 (j) describes; `worker_fx_status.rs` (Unix) no longer expects a typed key to drop `done`. Outside this epic and failing on `HEAD` too: `worker_fx_status` `an_fx_row_survives_a_retitle_and_the_end_of_its_records` stops at its first step, which expects the title `fx v0.0.19 | repo` alone to confirm fx, against `viewport_scan::tests::an_fx_process_titled_like_the_agent_is_no_agent_until_it_reports_app_fx`. |
| 1.5 | 2026-12-12 | Arthur Jean | EP-002 implemented (US-006 to US-008) in `src-app/src/pane_text.rs`, departures found by the work: (a) TD-05: the recognized program is the catalog entry of the newest record whose `app` matches a `status_app` and whose owner is the published foreground pid (or has no owner), else the pane's host-observed agent (`detected_agent`, fed by `foreground_runtime_id` and the agent hooks), not `foreground_runtime_id` alone; (b) the directory is the pane's OSC 7 cwd, else the foreground process's cwd, as Rex's `pwd ?? shell_directory`; (c) US-007: Rex's formatter infers the WSL home from the path itself (`/home/<user>`, `/root`) when the Windows home does not apply, so "WSL home `/home/a`" holds without reading the distribution; (d) a title owner is judged a shell with Windows name rules (case ignored, `.exe` dropped) on every OS, the 19 names of TD-06 now being `SHELLS` in `crates/paneflow-program-resume/src/rules/program.rs`; (e) `Pane::terminal_surface_title` returns the pane text everywhere it is read (pane header, drag preview, OS notifications, agent rows), and the old heuristics (`cwd_label`, `shell_path_title`, `agent_title_from_terminal_title`, "System Monitor") are removed; (f) 1.4 (d) is restored for the pane only: a pane redraws when its text changes (`refresh_declared_status` compares the text before and after the facts land), while the app and the sidebar still ignore a title alone until EP-003 reads it in the row; (g) `surface.list` `name` (the CLI target name) is still derived from the raw terminal title, only `title` becomes the pane text; (h) the invalid-value warning for `terminal.prefer_generated_titles` comes from a key check in `loader::terminal_toggle_errors`, since the lenient boolean reader does not name its key; (i) Rex's `pwd` is the cwd an OSC 7 report gave (`TerminalState::reported_cwd`), not `current_cwd`, which also holds the spawn directory and a poll of the shell's process cwd, so a `node` started from a pwsh prompt in `~\web` read `~\dev` in the live pass; (j) a title that is only an executable's absolute path (the ConPTY console's default, `C:\...\pwsh.exe`) names no pane, as the desktop mirror already drops it (`is_executable_path_title`); (k) the live pass (tagged debug home, Windows 11) put Rex's three strings in `surface.list` and in the three pane headers ("Exploration", "pwsh ~\dev", "node ~\web"); the titled pane ran `node` writing OSC 0 "Exploration" in place of Claude Code, the rule being the same for any non-shell owner. It also found an EP-001 defect left open: on Windows a title pwsh sets from a starship prompt is stamped with `starship.exe` (the prompt helper, pwsh's newest child when the title lands) as its owner, so a later shell title would name the pane; (j) hides today's case only because that title is the console's executable path. |
| 1.6 | 2026-12-12 | Arthur Jean | EP-002 review: US-006 to US-008 certified with no blocking finding; each criterion now names its proof. The two header color criteria and the tooltip criterion, which no test renders, were observed on a tagged debug home (Windows 11): the header of a pwsh pane at `C:\dev\paneflow\crates\paneflow-host` read "pwsh C:\dev\paneflow…", "pwsh" drawn brighter than the dimmed directory, and its tooltip held the full text. The same pass showed the EP-001 owner defect of 1.5 (k) live: the console's executable-path title carried `starship.exe` as its owner, hidden only by 1.5 (j). Outside this epic: `pane::tests::every_agent_and_the_shell_wear_an_embedded_round_badge` fails in the working tree on Mistral Vibe, which has no round badge; nothing in EP-002 touches the badges. |
| 1.7 | 2026-12-12 | Arthur Jean | EP-003 implemented (US-009 to US-011), departures found by the work: (a) TD-07: a saved tab writes `name` and keeps writing `title` (the name, or empty) so an older Paneflow still reads it, and never writes `title_source`; (b) the legacy inference of TD-07 runs in both readers of `session.json`, the desktop (`PaneFlowApp::load_session_at`) and the worker (`layout_authority::read_session_file`), through one function, `paneflow_config::schema::settle_tab_names`; the app-written labels are "New pane", "New tab", "Terminal", every catalog runtime label (`paneflow_agent_config::is_runtime_label`) and the workspace's own custom button names; (c) US-011: the `paneflow up` spec has no tab name field, so the `worktree` a layout file names becomes the name of the tab it groups, as the old code titled it; a worktree tab a flow opens (`surface.split` with a worktree, the New branch flow) is unnamed; (d) an empty tab, which has no pane, reads "New tab" in its row and in the window title; (e) TD-05c: the prettifier (`src-app/src/tab_text.rs` `pretty`) follows F8 and the criteria; 0x140242190 was not disassembled again, so its handling of other executables is not asserted; (f) `Op::UnlockTabTitle` is folded into `Op::RenameTab { name: None }`, and a blank name clears the name; (g) `automation` leaves the config schema and `PaneFlowConfig`; an old file holding it still loads, the key is ignored; (h) the inline rename field opens with the tab's name, empty for an unnamed tab, so pressing Enter without typing never freezes the pane text into a name; (i) the app now redraws when a pane text that a row shows changes (`TerminalEvent::TitleChanged`, an OSC 7 cwd, or host facts in `refresh_declared_status`), only when that pane is the one its unnamed tab shows (`PaneFlowApp::pane_names_a_row`), which restores 1.4 (d) for the row; (j) `surface.list` `tab_title` is the row text, prettified as the row is; (k) the window title criterion is read from GPUI's test platform window after a real render, and the detached window, ellipsis and tooltip criteria are implemented but left unchecked for a live pass in review; (l) agent rows and the send picker show the agent surface's pane text, or the tool name when that text is the bare "Shell" fallback; (m) outside this epic and failing on the working tree: `pane::tests::every_agent_and_the_shell_wear_an_embedded_round_badge` (see 1.6) and `ui_primitives::view_cache::tests::production_code_caches_views_only_through_view_cache` (flags `src-app/src/redraw_guard.rs:111`, a file EP-003 does not touch). |
| 1.8 | 2026-12-12 | Arthur Jean | EP-003 review: US-009 to US-011 certified with no blocking finding. One defect fixed: the main window synced its title before the frame recorded a focus change (`sync_window_title` ran ahead of `note_layout_focus` in `src-app/src/app/render.rs`), so the OS title read the previously focused pane until the next frame; it now syncs after. The four criteria no test renders were observed on a tagged debug home (Windows 11): the OS title of the main window and of a detached pane read through Win32 `GetWindowText`, the row ellipsis and the raw-text tooltip in one capture. A pane name stops at 64 characters (`sanitize_pane_name`), so the long row text of that pass is cut before prettifying, as before this epic. Outside this epic and still failing on the working tree: `pane::tests::every_agent_and_the_shell_wear_an_embedded_round_badge` and `ui_primitives::view_cache::tests::production_code_caches_views_only_through_view_cache` (1.7 (m)). |
| 1.9 | 2026-12-12 | Arthur Jean | EP-004 implemented (US-012 to US-017), departures found by the work: (a) TD-08: the receipts persist in `seen.json` under `PANEFLOW_HOME` (`paneflow_home::seen_records_path`), not in `session.json`, which the worker's layout authority writes; the desktop writes the file atomically after each change, keeping only receipts whose record a live pane still reports; (b) removing the worker's `unread` also removes the `agent.acknowledge` method, the `agent.unread` capability and the CLI `paneflow sessions ack` subcommand, which now exits 2; `protocol/api-v1.json`, `protocol/paneflow.d.lua` and the decision table were regenerated; (c) seen is marked on every frame of `PaneFlowApp::render` for the active tab of the shown workspace of an active main window and for detached panes whose window is active; Mark as Unread holds a tab's records unseen while they are viewed and releases the hold once they are not; the palette names the command "Mark tab as unread"; (d) workspace (folder) rows keep their aggregated lane, which Rex, having no folders, does not define; US-016 applies to tab rows; (e) the dot curve, decoded from Rex: p = ((t - 0.2 i) mod 1.2) / 1.2, v = easeInOutQuad(4p) for p < 0.25, 1 - easeInOutQuad(4(p - 0.25)) for p < 0.5, else 0, opacity 0.30 + 0.55 v, multiplied by 1 - reveal of the hover; (f) the notification criteria read the `seen` decision at a test seam in `fire_desktop_notification_for_session` before the delivery gate, because the pin rig's gate never shows an OS toast; (g) three US-016 criteria (dot color, hover cross-fade, no shimmer or words) are left for the review's live pass. |
| 1.10 | 2026-12-12 | Arthur Jean | EP-004 review: US-012 to US-017 certified with no blocking finding. The three US-016 criteria left open by 1.9 (g) and the Definition of Done were observed on a tagged debug home (Windows 11) with three tabs each running `paneflow-session-fixture declare`: `surface.list` reported `tab_state` working, done and blocked; the Working row showed three gray dots in its title's color, the Done row a blue badge, the Blocked row an orange one, and no lane, shimmer or status word; under the pointer the Working row showed the close button instead of the dots; selecting the Done tab turned its pane `idle` and wrote its receipt to `seen.json`; a new `done` seen and left, then an app restart with another tab selected, kept that pane `idle` and its row without a badge. Departures and findings left open: (a) 1.3 (a) moved only the seen consumers: `declared_status`, the single published record, still feeds the attention queue (`attention.rs` `declared_attention`) and the declared notifications, so the Space switcher's failed count can miss an `error` pane whose newest record is a `done`, while the row shows Error; (b) the row badge is drawn by the pane icon, so with `sidebar.show.agent_icons` or `status_cards` off a Done, Error or Blocked tab shows no mark, where Rex draws a dot without icon (F12); (c) a detached pane's records turn seen only when the main window next renders, because activating a detached window does not notify the app; (d) by F4 and TD-01, only programs that send OSC 7501 (Claude Code, Antigravity, fx, goose, OpenCode, Mistral Vibe) give a tab row a state: an agent known only through hooks (Codex, Gemini, Pi) no longer shows working or blocked on its tab row, only in the Agents section and in notifications. |
| 1.11 | 2026-12-12 | Arthur Jean | EP-005 implemented (US-018 to US-020), departures found by the work: (a) the palette command reads "View activity", the palette's sentence case; (b) TD-12: `sidebar_group_by` left `PaneFlowConfig` and `schemas/paneflow.schema.json`; a file that still holds it loads and ignores it (unknown keys are ignored at runtime); with it went the status grouping, its `New tab` header button and the workspace suffix of tab rows, and the palette toggle "Group the sidebar by status" became "Show activity in the sidebar"; (c) the view's open state is not persisted: it opens closed, and closing it forgets the kept rows; "Clear" forgets every kept row, which drops exactly the seen ones because an unseen or a working and blocked record qualifies without being kept; (d) a row is one terminal surface of a pane, as Rex's block, and the view lists every workspace of every space; (e) the age redraws once a second while the view lists a row; (f) as in the status grouping it replaces, the Agents section is hidden while the view is open, and the activity rows are not on the sidebar keyboard cursor: the palette page is the keyboard route; (g) DESIGN.md still describes the status grouping, left to US-021 of EP-006. |
| 1.12 | 2026-12-12 | Arthur Jean | EP-005 review: US-018 to US-020 certified, every criterion proven by its pin through the sidebar or the palette. One finding fixed: while the view stayed open, every report of a listed record added a receipt to the kept set and none ever left it, so a Working agent that reports often grew the set without bound until the view closed; the set now keeps only receipts of records a pane still reports (`listed_activity_rows`), proven red then green by `src-app/src/app/layout_pins/activity.rs` `pin_the_open_view_keeps_only_the_receipts_of_records_still_reported` (20 receipts before, 1 after). Outside the epic: `pin_dock_tabs_wear_their_surface_badge` and `pin_rounded_panes_rise_into_the_title_row_beside_the_window_controls_card` fail when run alone and on the CI of `fb284239`, and pass in the full pin run on Windows; left to US-024. |
| 1.13 | 2026-12-13 | Arthur Jean | EP-006 implemented as far as this machine allows: US-021 done, US-022 to US-024 blocked. Departures and findings: (a) US-021: "Need you" stays in DESIGN.md where the code still shows it, the workspace row lane (1.9 (d)) and the Agents section, both marked Contextual; the criterion now reads "none describes a tab row"; (b) US-021: the epics land on `main` without a pull request, so the removed keys for the site documentation (paneflow-web, six locales) are listed here: `automation.tab_auto_naming` and `sidebar_group_by` (its `status` value and the key itself), and the CLI `paneflow sessions ack` with the `agent.acknowledge` method (1.9 (b)); (c) DESIGN.md now records two leftovers of EP-004 as Migration: `sidebar_show.shimmer` stays in the Customize menu though no row reads it, and with `Agent icons` off a Done, Error or Blocked tab shows no mark (1.10 (b)); (e) four CI failures this PRD caused, fixed: the `surface_list` case of `protocol/app-conformance-v1.json` lacked `state` and `tab_state` (TD-14; red then green on Windows); `host::tests::a_manual_reset_retires_the_published_declared_status_without_new_output` and `app::host_agents::tests::a_support_query_then_working_reaches_the_agent_session_as_capable_and_thinking` emitted their record from the shell, then started `sleep`, so US-005's rule released the record as the foreground moved; both now emit it from an `sh -c` that stays in the foreground (green in WSL Ubuntu; red on CI run 49038784692); `host::resume_tests::two_metadata_changes_that_are_not_records_become_one_write` counted a pane facts write (TD-01) inside its window and now waits for the shell's facts on disk first; `paneflow-peer` `windows::tests::a_pane_job_counts_the_processes_it_ever_held_and_those_still_running` read the job's counts before Windows released the killed process and now waits for the outcome (both 10 of 10 green on Windows); (d) failures that predate this PRD (all present on `2d943413`, run 48986760560) and keep US-024 red: the Mistral Vibe round tab badge asset is missing (`pane::tests::every_agent_and_the_shell_wear_an_embedded_round_badge`), two layout pins find no window controls card on Linux and macOS (`pin_dock_tabs_wear_their_surface_badge`, `pin_rounded_panes_rise_into_the_title_row_beside_the_window_controls_card`), two contrast goldens drifted, `worker_fx_status` and the goose resume test fail on Linux, the Windows program resume and Grok family fails on the Windows leg, and the `paths_tab_strip_12_badges` allocation baseline; (f) US-022 needs Arthur's Fedora machine (Wayland and X11 sessions); US-024 needs a push and the failures of (d). |

## Problem Statement

Arthur runs several coding agents side by side in Paneflow and reads the sidebar to know what each tab is doing. Each tab row shows one stored string, `Tab.title` (`src-app/src/app/sidebar/tab_row.rs:51`), written by six ranked sources (`TabTitleSource`, `crates/paneflow-config/src/schema/session.rs:111`): the first prompt, a transcript read, the program's OSC title, an LLM summary (`src-app/src/app/auto_naming.rs`), a worktree label and the user. The text is unstable for mechanical reasons, each found in code:

- Every automatic writer runs only while the tab holds one terminal (`src-app/src/app/workspace_ops/tab.rs:405`, `auto_naming.rs:44`), so a split freezes the title and a close resumes it.
- A process title replaces itself (`crates/paneflow-config/src/schema/session.rs:133-142`), so a shell prompt or an agent's spinner that rewrites the OSC title renames the tab.
- Rank jumps: once a Process title lands, Prompt and Generated titles are refused, and a Summarized title then blocks every Process title.
- Asynchronous results (`auto_naming.rs:86-113`, `ipc_handler/agent_frames.rs:284-296`) land late and check only the rank, not whether the title changed meanwhile.
- The row never follows the pane the user is looking at: focus only highlights one icon of the pane fan (`tab_row.rs:93-99`).

Status has the same problem. The desktop receives one published OSC 7501 record per terminal (`crates/paneflow-terminal-ghostty/src/program_status.rs:216-232`), ranks Done above Working (`src-app/src/app/sidebar/meta.rs:56-61`), keeps "unread" as one flag per tab (`schema/session.rs:197`), and a typed key erases a finished or failed result (`program_status.rs:190-197`, `crates/paneflow-host/src/runtime.rs:1584-1588`).

Rex, Arthur's reference, has none of these problems because it never writes display text: it relays facts with their provenance and composes each pane's text on every frame, and the row shows the focused pane.

**Why now:** the sidebar, the pane header and the theme were just ported from Rex (`c40fa160`, `eec639aa`), OSC 7501 was aligned with Rex's protocol (`tasks/prd-rex-protocol-alignment.md`, EP-001 done), and the Rex binaries were read on 2026-12-12, so the model can be ported exactly instead of approximated.

## Overview

Rex's philosophy, read from both binaries: **the program says, the server relays with provenance, the client composes.** Paneflow adopts it whole.

1. **The host publishes facts, never text (EP-001).** Per pane: the full OSC 7501 record list with a wall-clock `updated_at` and the owner process; the OSC 0/2 title stamped with the foreground process that set it; the foreground process (pid, name, argv0, cwd). Records expire as in Rex: an OSC 133 prompt, a child exit and a foreground change drop only `working` and `blocked` records (Rex `removeInProgressLocked.func1` 0x140f48ee0, callers `childExited`, `primaryPromptStarted` 0x140f3fc40, `foregroundChanged` 0x140f3fdc0). Nothing else drops a record: Rex's server has no input rule (callers of `removeLocked` 0x140f3ee60), so Paneflow's typed-key acknowledgement goes.
2. **Each pane has one text, computed every frame (EP-002).** Rex `block_label` 0x14023cb00: the user's pane name; else the OSC title unless a shell owns it; else the recognized program's display name, or the process name, followed by the cwd shortened with `~`; else `Shell`. The pane header shows it with the directory dimmed.
3. **The tab row shows the focused pane (EP-003).** Rex `tab_title` 0x140235d00: a name the user gave the tab wins; otherwise the focused pane's text. The OS window title is that text followed by ` - Paneflow`. Every generated title goes: no LLM summary, no prompt or transcript title, no ranking.
4. **Status is computed from records, per pane, then per tab (EP-004).** Rex's priority Idle < Done < Working < Error < Blocked; a tab takes the most urgent state of all its panes (Rex 0x1401d4ea0). Done and Error show until seen; seen is recorded as receipts keyed by record and `updated_at`; "Mark as Unread" brings one back. Working shows the animated `···` in the row's trailing slot; Done, Error and Blocked show as a badge on the row icon.
5. **An activity view lists panes by state (EP-005)**, Blocked, Failed, Working, Done, each with the program's `msg` and its age (Rex `app_activity_rows` 0x1401e7830).

## Non-Goals

- **Rex's 175-entry app table** (0x141f28c00, brand icons and colors for lazygit, top and the like). Only programs in Paneflow's runtime catalog get a display name and an icon; any other program shows its process name and the terminal icon. Porting the table is a separate art and licensing job.
- **Rex's session label and agent-set session naming** (`rex session rename`, opt-in `--session-naming`). Paneflow workspaces keep their names.
- **OS notifications.** Their wording and the 10 s limiter stay as `tasks/prd-rex-protocol-alignment.md` US-003 and US-007 set them; only the seen state they read changes.
- **OSC 7501 parsing and limits**, already conformant (`prd-rex-protocol-alignment.md` US-001).
- **Rex's horizontal tab bar and its per-pane icon cards** (`app_tab_icon_cards` 0x14010e690). Paneflow has no horizontal tab bar.
- **The Agents section of the sidebar** in folder mode. It lists agents, not panes, and keeps working; it reads the new pane state (US-014).
- **A setting to keep generated tab names.** Decision of 2026-12-12: none. `terminal.prefer_generated_titles` (TD-05b) is a different, Rex-defined switch about a shell's own pane title.

## Research Findings

| ID | Finding | Source |
|---|---|---|
| F1 | The server stores the OSC title as `ownerStamp{value, owner}`, owner = foreground `ProcessRef{pid, name}` at report time, and sends `title_changed{title, owner}`. No exit, prompt or foreground change clears it; it is not persisted. | `terminal.newBlock.func1` 0x140f486e0 (block.go:458, owner.go:68); `titleAPI.func1` 0x140f47040 |
| F2 | Foreground identity `{pid, name, cwd, inExec}`, so a `cd` in the foreground process fires `process_changed` and `foregroundChanged`, whose owner filter (F3) keeps that process's records; `process_changed` is checked on output, key, mouse, paste, focus, with a 100 ms debounce and a 1 s cap. Doc: "To label a process, use the first of script, argv0, and name that is present." | `scheduleForegroundCheck` 0x140f36340, `foregroundDue` 0x140f36780; RTTI `ProcessInfo` |
| F3 | Records: id (`a/b` hierarchy), state, kind, progress, app, effective_app, title, msg, updated_at, owner. A report replaces its record; `clear` removes the subtree; reset removes all. An OSC 133 prompt and a child exit remove every `working` and `blocked` record (the predicate compares those two strings; `childExited` passes it at block.go:766). A foreground change removes the `working` and `blocked` records whose owner pid is no longer the foreground process or no longer exists (`foregroundChanged.func1` 0x140f4a100). Nothing else removes a record: the only callers of `removeLocked` are `childExited`, `clearLocked`, `primaryPromptStarted` and `foregroundChanged`. | `program_status.go`; `removeInProgressLocked.func1` 0x140f48ee0; `removeLocked` 0x140f3ee60 |
| F4 | No Rex hook sets a title or a status; Rex generates no summary. | `internal/rexskill` (`promptSubmitHook.Run` 0x1410a9ce0); absence in function and type names |
| F5 | Focus moving inside a window emits only `session_view_changed`; the client reads `WindowView.focused_block_id`. | `reconcileFocusAndEmitViewChange` (focus.go:304) |
| F6 | Pane text: meaningful label, else the title when its owner is not a shell, or when `prefer_generated_titles` is off and no program is recognized and the owner pid matches; else the recognized app's display name, or the process name, then `"%s %s"` with the cwd; else `Shell`. `prefer_generated_titles` defaults to `true`. | `block_label` 0x14023cb00, `is_meaningful` 0x140235940, `is_shell` 0x14022c490, formatter 0x140232020, `default_config.ini` line 73 |
| F7 | The formatter takes the basename, drops `.exe`, replaces the home prefix with `~` ignoring case, rewrites `\\wsl.localhost\<distro>\` and `\\wsl$\<distro>\` paths to `/` form, and returns the split index `len(name)+1`. | 0x140232020 |
| F8 | Display prettifier: a raw Windows console title `X.exe - Y` becomes `Y`; `pwsh`/`powershell` become "PowerShell", `cmd` "Command Prompt", `wsl` "WSL", `bash` "Bash"; a leading `Administrator: ` moves to the end. | 0x140242190 |
| F9 | Tab text: the tab's name when meaningful, else `block_label` of its focused pane. Window title `"%s - %s"` with "Rex". A live two-pane tab (Claude Code and pwsh, pwsh focused) showed one terminal icon and "pwsh C:\dev\paneflow". | `tab_title` 0x140235d00 → 0x1402330d0 → 0x14023cb00; `app_draw` 0x140133bfa; capture of 2026-12-12 |
| F10 | Pane state: priority Idle 0 < Done 1 < Working 2 < Error 3 < Blocked 4; OSC 9;4 progress counts as Working; seen top records collapse Done and Error to Idle. Tab state is the maximum over all panes. | `remote__block_mark_seen` 0x1402a9530; 0x1401d4ea0 reads `Remote_Block+0x730` |
| F11 | Seen: a pane is viewed when it belongs to the selected tab of the OS foreground Rex window; its records turn seen; receipts `{block_id, record_id, updated_at}` persist; a new `updated_at` is unseen again. "Mark as Unread" sets its Done, Error and Blocked records unseen and holds them while viewed. | 0x1401f3490, 0x1402a89f0, `remote_block_mark_unread` 0x1402a8e00 |
| F12 | Row visuals: Working clears the status color and draws three dots in the close slot (3.5 px, 5.5 px pitch, each on a 1.2 s cycle offset 0.2 s, opacity 0.30 to 0.85 over 0.5 s) at opacity `1 - t` of the hover animation, while the close button takes `t`. Without Working, `show_tab_close_on_hover = true` (Rex's mode for other sessions' rows, forced at 0x14020cbfc) reveals the close button on hover only; `false` (Rex's default) shows it at rest. Done (0.25, 0.56, 1.0), Blocked (0.95, 0.48, 0.16), Error `danger_color`: a badge on the icon, or a "Dot" box without icon. Muted, not working, not hovered: `Volume_X` in the slot. | `Tab` 0x1400d07f0 lines 772, 986-1170; dots 0x1402ec8a0; badge 0x14008b110 |
| F13 | Activity rows: one per pane, headline record = most urgent, ties to the latest `updated_at`, skipping Idle and seen Done/Error unless kept; sorted state then time, descending; rows listed while the view is open join `activity_kept`; row = label, `msg` detail, age. | `app_activity_rows` 0x1401e7830, 0x140302370, sort 0x1402d9b50 |
| F14 | Paneflow already keeps per pane: `title`, `current_cwd`, `custom_name`, `detected_agent`, `declared_status`, `child_pid` (`src-app/src/terminal/pty_session.rs:152-174`); `Tab.focused` in the layout model (`crates/paneflow-layout/src/model.rs:128`), with the sidebar woken on focus change (`src-app/src/app/render.rs:372-376`). The host's foreground walk knows the leader's process group, start time and name (`ForegroundLeader`, `crates/paneflow-host/src/runtime_observer.rs:133-137`) but the desktop receives only the matched catalog id (`foreground_runtime_id`, `src-app/src/app/host_agents.rs:186`). The host keeps at most 256 records per terminal (`MAX_PROGRAM_STATUS_RECORDS`, `crates/paneflow-terminal-ghostty/src/program_status.rs:3`), the protocol's 256 where Rex's server keeps 64. | code audit 2026-12-12 |
| F16 | "Under the user's eye" already exists on every platform: the main window is active (`agents::notifications::window_active`), the workspace is shown and the pane is in the active tab (`src-app/src/app/agent_status.rs:25-60`). The sidebar close button is revealed on hover (`sidebar_hover_revealed_glyph_button`, `src-app/src/app/sidebar/tab_row.rs:404`) and sidebar motion is 150 ms ease-out cubic (`SIDEBAR_MOTION`, `src-app/src/app/sidebar/style.rs:15`, Rex `ui_animate` default 0.15 s, easing 6). | code audit 2026-12-12; `tasks/rex-re` animation study |
| F15 | The `desktop.thinking.root_renders_per_s` perf gate is a band of 10 to 12, because the spinner steps on a 90 ms grid. | `crates/paneflow-host/tests/persistent_baseline/gates.rs:252-259` |

## Technical Decisions

- **TD-01: the host publishes facts, the desktop composes (F1-F5).** Options: compose the text on the host, or ship facts. Chosen: facts, as Rex; the host keeps no display string. The record list travels in the host's agent row stream that already carries `declared_status` (`src-app/src/app/host_agents.rs:69`), replacing the single published record. Implementation note (1.3 a): `declared_status` stays published beside `facts` until EP-004.
- **TD-02: `updated_at` is wall-clock milliseconds.** The engine's `updated` is a per-store counter (`program_status.rs:153`) that restarts with the host, so a receipt keyed on it would match a different report after a restart. Chosen: the host stamps each accepted report with Unix milliseconds; the counter stays for eviction order.
- **TD-03: title owner (F1).** Rex re-reads the foreground process when a title arrives, caching the result for 100 µs and while no PTY output arrived (`ownerStamps.current` 0x140f32a40). Options: stamp with the last 500 ms walk (stale after a program starts), or read the foreground leader on arrival. Chosen: read it on arrival, reusing the previous read when it is less than 100 ms old, so a spinner title at 10 per second costs at most 10 reads per second per pane; the leader is the process group leader on Unix and the walk's leader on Windows. A title whose owner cannot be read carries none and counts as not shell-owned, as Rex's empty `titleOwner` does. Implementation note (1.3 b): on Windows the reuse is keyed on the pane job's process counts, and a read naming the shell itself is reused for 20 ms only.
- **TD-04: foreground publication cadence.** Rex checks within 100 ms of activity; Paneflow's foreground walk runs on the 500 ms viewport scan. Chosen: reuse the scan, publish on change only. Assumption A2. Implementation note (1.3 c): the facts are re-read at least every second without output, still published on change only.
- **TD-05: recognized program (F6).** Rex walks the ancestors, then the foreground process, through its app table. Paneflow's host already matches the foreground walk against the runtime catalog (`foreground_runtime_id`). Chosen: the record's live owner `app` matched by `status_app` in the catalog, else `foreground_runtime_id`; its catalog `display_name` and icon are used. Otherwise the process label is the first of argv0 (leading `-` removed) and name, per F2; Paneflow does not read `script`. "The pane's process pid" in the title rule is the published foreground pid (Rex `process_pid`, set from `process_changed`).
- **TD-05b: `terminal.prefer_generated_titles` (F6).** Rex's own key, default `true`, added to `paneflow.json` and its schema with the same meaning. It is not a way to keep generated tab names: it only decides whether a shell's own title may name its pane.
- **TD-05c: prettifier scope (F8).** As in Rex: the sidebar row text and the window titles are prettified; the pane header shows `block_label` unprettified; the row tooltip shows the text before prettifying.
- **TD-06: shells.** One list for both uses: `SHELLS` / `is_shell` in `crates/paneflow-program-resume/src/rules/program.rs:96-124`, extended to Rex's 19 names (F6, `is_shell` 0x14022c490): sh, bash, zsh, fish, dash, ash, ksh, mksh, csh, tcsh, nu, nushell, xonsh, elvish, yash, pwsh, powershell, cmd, wsl.
- **TD-07: tab names.** `TabTitleSource` and its ranking go. A tab carries `name: Option<String>`, set only by an explicit name: an inline rename, the CLI or IPC naming a tab, or a layout file naming it. Restoring a session keeps a title whose source was `user` and drops every other one. Legacy sessions without a source keep the inference of `restored_tab_title_source` (`src-app/src/app/session.rs:1243-1254`), mapping its `User` to a name and its `Preset` to none. A custom button no longer names the tab it opens: Rex's shells from its config set no label (Rex `[shells]` creates a block without `label`; `defaultBlockLabel` label.go:38). This last point rests on the thinnest evidence (see Open Questions).
- **TD-08: seen receipts live on the desktop.** Rex keeps seen on the client (F11). Chosen: the desktop owns seen; receipts `{session_id, record_id, updated_at_ms}` persist in `seen.json` under `PANEFLOW_HOME` (R1.5; `session.json` in 1.0 to 1.8, see Changelog 1.9 (a)), capped at 1024 with the oldest dropped (assumption A4). The per-tab `unread` flag, the workspace `AgentCompletionNotification.unread` set and the worker's per-session `unread` with its acknowledge round trip (`crates/paneflow-serve/src/state.rs:245,1068,1084`) are removed.
- **TD-09: no input acknowledgement.** Departure from `tasks/prd-rex-protocol-alignment.md` TD-08 (c) and its US-004 third criterion ("a typed key drops done"): Rex's server has no such rule (F3), and "the terminal decides when to stop showing them" (R1 of that PRD) is Rex's seen layer. `acknowledge_input` and its call go; a prompt keeps `idle` records too, as Rex's predicate removes only `working` and `blocked`.
- **TD-10: the `···` steps on Paneflow's animation grid.** Rex redraws at about 30 fps; the thinking-state perf gate allows 10 to 12 root renders per second (F15). Chosen: Rex's dot curve, sampled on the 90 ms `ui_primitives::animation_clock` grid. Departure from Rex's frame rate, not from its shape.
- **TD-11: colors.** Rex's Done and Blocked RGBA are fixed hues (F12); Error uses `danger_color`. DESIGN.md already treats status hues as functional and fixed (DESIGN.md "Status hues are functional and MUST NOT be recolored"). Chosen: Rex's two values become named constants beside `danger_color`.
- **TD-12: activity view replaces "grouped by status".** Both answer "what needs me"; Rex has only the activity view. `sidebar_group_by = status` and its headers (`status_groups.rs`) go; a sidebar header button toggles the activity view.
- **TD-13: close button.** Paneflow's rows already reveal the close button on hover (F16), which is Rex's `show_tab_close_on_hover = true` mode. Kept: a non-working row shows nothing in the trailing slot at rest; a Working row shows the dots at rest, crossfading to the close button on hover over `SIDEBAR_MOTION`.
- **TD-14: what the user sees is checked through `surface.list`.** Pane text and state are per-frame values; the stable entry point a test can read is the IPC `surface.list` (`src-app/src/app/ipc_handler/surface_methods.rs:185-192`), which already returns `title` and `tab_title`. Its `title` becomes the pane text, `tab_title` the row text, and it gains `state` (pane) and `tab_state`.

## Assumptions & Constraints

| ID | Assumption | Risk | Covered by |
|---|---|---|---|
| A1 | A foreground read on title arrival, reused for 100 ms (TD-03), names the program that set the title. | Low once TD-03 holds | US-002 first and second criteria |
| A2 | The row may follow a program change up to 500 ms late (the scan period, `crates/paneflow-host/src/viewport_scan.rs:17`) without a user noticing; Rex's bound is 100 ms to 1 s (F2). | Low | US-003 |
| A3 | Rex keeps showing a title after its owner process exits (F1, F6). | Closed by US-001: decompilation confirms it (`tasks/rex-re/pane-summary.md`, local). | US-001 |
| A4 | 1024 receipts cover every record a user keeps unseen. | Low | US-013 eviction criterion |
| A5 | The window-active test of F16 works on every shipping target, Wayland included, because it already drives notifications there. | Low | US-013 second and third criteria, US-022 |

Constraints: RULES.md R1.5 (state under `PANEFLOW_HOME`), R2.1 (no synchronous I/O on the main thread: receipts are saved with the session's existing deferred save), R2.3 and R7.2 (no wall-clock assertion in unit tests), R3.2 (every shipping target), R4.1 (record `msg` and titles are program data, shown as plain text with format characters stripped, as US-006 of the alignment PRD does), R6.1 (no comments), R7.1, R8.5.

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior | Covered by |
|---|---|---|---|
| Focused pane closed | The focused pane of a tab exits | The row shows the newly focused pane's text on the next frame | US-009 |
| Tab with no focused pane | `Tab.focused` is `None` (restore race) | The row shows the first pane's text | US-009 |
| Empty or whitespace user name | User renames a tab or pane to "  " | Treated as no name | US-006, US-009 |
| Title of only format characters | Program sets a title of U+200D | Stripped to empty, so the rule falls through to the program and cwd | US-002 |
| Host restart | Records restart empty | Receipts of records no longer reported are not saved; no pane shows a state | US-013 |
| Inactive window | A pane's tab is selected in a window that is not active | Not seen: its Done stays until the window is active | US-013, US-022 |
| WSL pane | cwd `\\wsl.localhost\Ubuntu\home\a\x` | Shown as `~/x` | US-007 |
| Invalid config value | `terminal.prefer_generated_titles` is not a boolean | Warning naming the key, default applies | US-006 |

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, the CI Style gate
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints on the host target
- `cargo nextest run --workspace --locked --profile ci` - the CI test runner
- `bash scripts/check-source-hygiene.sh` - no comments, nothing after a test module (R6.1, R6.3)
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in tests (R2.3)

Validation follows the project's split: code epics are proven on Windows 11 and in WSL (Ubuntu); Linux on Fedora and CI on every leg are EP-006. Visual criteria are checked by the implementing agent on an isolated debug home (`scripts/dev.ps1 -Tag <name>`) with `agent-desktop`, never on the installed app.

## Epics & User Stories

### EP-001: The host publishes per-pane facts

The desktop receives, for every pane, everything Rex's client composes from, and records expire exactly as in Rex.

**Definition of Done:** US-001 to US-005 pass on Windows and in WSL; for a pane running `paneflow-session-fixture`, the desktop holds its full record list with Unix-millisecond `updated_at`, its last title with an owner, and its foreground process; a typed key leaves every record unchanged.

#### US-001: Settle whether a title outlives its owner in Rex (validation)
**Description:** As the implementer, I want Rex's behavior for a title whose owner exited read from the binary so that the pane rule (US-006) matches it.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the decompiled `remote__update_cached_tab` (0x1401cf000) and the live-pane title read inside `block_label` (0x14023cb00), when the handling of `process_changed` and of a vanished owner pid is traced, then `tasks/rex-re/pane-summary.md` records with addresses whether a title owned by an exited non-shell process is still returned
- [x] Given that finding, when it is recorded, then US-006's last criterion states the chosen behavior and the Changelog names it
- [x] (Not applicable: the decompilation settled it, see Changelog 1.2.) Given decompilation that cannot settle it, when the study ends, then US-006's last criterion states "the title is kept until a program replaces it" and Open Questions keeps A3 as an accepted risk

#### US-002: Titles carry their owner
**Description:** As the desktop, I want each OSC 0/2 title with the process that set it so that a shell's title can be told from an agent's.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a pane whose foreground process is `claude`, when the program sets an OSC 2 title, then `surface.list` reports that title with owner name `claude` and its pid (proof: host: `crates/paneflow-host/tests/pane_facts.rs` `a_title_is_reported_with_the_program_that_set_it_and_survives_a_desktop_reattach`; worker: `state::tests::pane_facts_are_relayed_whole_and_each_change_is_announced`; desktop: `surface_methods::tests::surface_list_reports_the_title_owner_foreground_and_records_the_host_published`; while the program runs a child: `a_program_running_a_child_keeps_the_foreground_its_title_and_its_working_record` (Changelog 1.4 (a)); live pass 2026-12-12 on a tagged debug instance (`paneflow ls --json`): `program_title` "Exploration du résumé", `title_owner` `claude.exe` with its pid)
- [x] Given a shell prompt followed by `claude` started 50 ms before its first OSC 2 title, when that title arrives, then its owner is `claude`, not the shell (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_title_set_fifty_milliseconds_after_a_program_starts_belongs_to_that_program` (cmd and sh); live pass 2026-12-12 on a tagged debug instance (`paneflow ls --json`) with `pwsh` and a title set as `claude.exe` starts, see Changelog 1.3 (b))
- [x] Given a pane whose foreground process cannot be read, when a title arrives, then the title is reported with no owner (proof: `runtime::tests::a_title_whose_foreground_process_cannot_be_read_carries_no_owner`)
- [x] Given a title made only of Unicode format characters, when it arrives, then the reported title is empty (proof: `runtime::tests::a_title_of_only_format_characters_is_reported_empty`)
- [x] Given a desktop restarted while the host keeps the session, when the desktop attaches, then the last title and its owner are reported again (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_title_is_reported_with_the_program_that_set_it_and_survives_a_desktop_reattach`; live pass 2026-12-12 on a tagged debug instance (`paneflow ls --json`): desktop stopped by PID and relaunched, same title and owner)

#### US-003: The foreground process reaches the desktop
**Description:** As the desktop, I want each pane's foreground process so that a pane without a usable title is named after its program.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a pane whose foreground process changes from `pwsh` to `node`, when the next viewport scan runs, then the desktop holds pid, name `node`, argv0 and cwd for that pane (proof: `crates/paneflow-host/tests/pane_facts.rs` `the_foreground_process_follows_a_new_program_and_its_working_directory` (cmd or sh to `node`, Changelog 1.3 (h)); live pass 2026-12-12 on a tagged debug instance (`paneflow ls --json`): `pwsh.exe` to `claude.exe` with pid, argv0 and cwd)
- [x] Given a `cd` inside the foreground shell, when the next scan runs, then the published cwd is the new directory (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_cd_in_the_foreground_shell_publishes_the_new_directory`)
- [x] Given no change between two scans, when the second scan runs, then nothing is published for that pane (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_pane_whose_facts_do_not_change_is_not_published_again`; worker: `pane_facts_are_relayed_whole_and_each_change_is_announced`)
- [x] Given a foreground process whose argv cannot be read, when it is published, then argv0 is absent and name is present (proof: `viewport_scan::tests::a_process_whose_argv_cannot_be_read_is_published_with_its_name_alone` (a spawned then reaped harness pid))

#### US-004: The full record list reaches the desktop
**Description:** As the desktop, I want every OSC 7501 record of a pane with a wall-clock `updated_at` and its owner so that state, seen receipts and the activity view can be computed as in Rex.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given reports for ids `""`, `build` and `build/test`, when the scan publishes, then the desktop holds three records with id, state, kind, progress, app, title, msg, `updated_at_ms` and owner pid (proof: `crates/paneflow-host/tests/pane_facts.rs` `every_record_reaches_the_snapshot_with_its_fields_its_wall_clock_time_and_its_owner`; desktop: `surface_list_reports_the_title_owner_foreground_and_records_the_host_published`; live pass 2026-12-12 on a tagged debug instance (`paneflow ls --json`): `build` and `lint` with msg, `updated_at_ms` and `owner_pid`)
- [x] Given a record reported twice, when the second report is accepted, then its `updated_at_ms` is greater than or equal to the first (proof: `crates/paneflow-host/tests/pane_facts.rs` `every_record_reaches_the_snapshot_with_its_fields_its_wall_clock_time_and_its_owner`)
- [x] Given a host restarted after records were reported, when a record is reported again, then its `updated_at_ms` is within 60 s of the current Unix time in milliseconds (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_record_reported_after_a_restart_is_stamped_with_the_current_unix_time` (a session restart, Changelog 1.3 (i)))
- [x] Given a `state=clear` report for `build`, when it is published, then `build` and `build/test` are absent from the desktop's list (proof: `crates/paneflow-host/tests/pane_facts.rs` `every_record_reaches_the_snapshot_with_its_fields_its_wall_clock_time_and_its_owner`)
- [x] Given 257 distinct ids, when they are reported, then the desktop holds 256 records (F14) and the least recently updated one is absent (proof: `crates/paneflow-host/tests/pane_facts.rs` `the_snapshot_keeps_the_256_most_recent_records`)

#### US-005: Records expire as in Rex
**Description:** As a user, I want a finished result to stay until I have seen it, and an in-progress state to vanish when the program stops, so that the sidebar never lies.

**Priority:** P0
**Dependencies:** Blocked by US-004

**Acceptance Criteria:**
- [x] Given records in `idle`, `working`, `done`, `blocked` and `error`, when an OSC 133 A prompt arrives, then `idle`, `done` and `error` remain and `working` and `blocked` are absent (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_prompt_releases_working_and_blocked_and_keeps_idle_done_and_error`; `runtime::tests::a_prompt_start_releases_working_and_blocked_but_keeps_idle_done_and_error`)
- [x] Given the same records, when the child process exits, then `idle`, `done` and `error` remain and `working` and `blocked` are absent (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_program_exit_releases_working_and_blocked_and_keeps_idle_done_and_error` (manifest on disk too); live pass 2026-12-12 on a tagged debug instance (`paneflow ls --json`): `build` working gone and `lint` done kept after the program exited)
- [x] Given a `working` record owned by pid P, when the foreground process changes away from P, then the record is absent after the next scan (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_working_record_goes_when_the_foreground_moves_away_from_its_live_owner` (Windows: a background owner, Changelog 1.4 (b)); a child of the owner is not a foreground change: `a_program_running_a_child_keeps_the_foreground_its_title_and_its_working_record`)
- [x] Given a `blocked` record owned by pid P, when P exits while another process becomes the foreground, then the record is absent after the next scan (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_blocked_record_goes_when_its_owner_exits_and_the_shell_takes_the_foreground`)
- [x] Given a `working` record owned by the foreground process, when that process changes its cwd, then the record remains (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_working_record_stays_while_its_owner_changes_directory`)
- [x] Given a `done` record, when the user types into the pane, then the record remains `done` (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_typed_key_leaves_a_done_record_done_and_a_full_reset_removes_every_record`; `server::tests::no_input_of_any_origin_removes_a_declared_done`; live pass 2026-12-12 on a tagged debug instance (`paneflow ls --json`): typed text left `lint` done)
- [x] Given any records, when RIS arrives, then no record remains (proof: `crates/paneflow-host/tests/pane_facts.rs` `a_typed_key_leaves_a_done_record_done_and_a_full_reset_removes_every_record`; live pass 2026-12-12 on a tagged debug instance (`paneflow ls --json`): `ESC c` emptied `program_records`)

---

### EP-002: Each pane has its own text

Every pane is named by Rex's rule, computed from facts on every frame, and its header shows it.

**Definition of Done:** US-006 to US-008 pass (live three-pane check: 1.5 (k)); with Claude Code titled "Exploration", `pwsh` at `~\dev` and `node` at `~\web` in three panes of one tab (home `C:\Users\a`), `surface.list` reports the titles "Exploration", "pwsh ~\dev" and "node ~\web", and the three headers show the same strings.

#### US-006: The pane text rule
**Description:** As a user, I want each pane named by what runs in it so that I recognize panes at a glance.

**Priority:** P0
**Dependencies:** Blocked by US-001, US-002, US-003, US-004, US-007

**Acceptance Criteria:**
- [x] Given a pane the user renamed "api", when `surface.list` runs, then its `title` is "api" (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_names_a_pane_by_its_user_name_and_ignores_a_blank_one`; `src-app/src/pane_text.rs` `a_user_name_wins_and_a_blank_one_does_not`)
- [x] Given a pane renamed to whitespace only, when `surface.list` runs, then its `title` is not the whitespace (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_names_a_pane_by_its_user_name_and_ignores_a_blank_one`)
- [x] Given a title "Exploration du résumé" owned by `claude`, when `surface.list` runs, then the pane `title` is "Exploration du résumé" (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_shows_a_program_title_even_after_its_owner_exits`; `src-app/src/pane_text.rs` `a_program_title_names_the_pane_and_a_shell_title_does_not`)
- [x] Given a title owned by `pwsh` and `terminal.prefer_generated_titles` unset, when `surface.list` runs, then the pane `title` is not that title (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_hides_a_shell_title_unless_generated_titles_are_not_preferred`)
- [x] Given the same title with `terminal.prefer_generated_titles: false`, no recognized program and the owner pid equal to the published foreground pid, when `surface.list` runs, then the pane `title` is that title (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_hides_a_shell_title_unless_generated_titles_are_not_preferred`; `src-app/src/pane_text.rs` `a_program_title_names_the_pane_and_a_shell_title_does_not`)
- [x] Given no usable title, foreground `pwsh.exe` and cwd `C:\Users\a\dev\x` with home `C:\Users\a`, when `surface.list` runs, then the pane `title` is "pwsh ~\dev\x" (proof: `src-app/src/pane_text.rs` `a_program_title_names_the_pane_and_a_shell_title_does_not` (literal home `C:\Users\a`); `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_hides_a_shell_title_unless_generated_titles_are_not_preferred` (real home))
- [x] Given no usable title and a foreground process matched to the catalog entry "Claude Code", when `surface.list` runs, then the pane `title` starts with "Claude Code " (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_names_a_recognized_program_by_its_catalog_name`)
- [x] Given no title, no foreground process and no name, when `surface.list` runs, then the pane `title` is "Shell" (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_falls_back_to_the_program_alone_then_to_shell`)
- [x] Given a foreground process with no known cwd, when `surface.list` runs, then the pane `title` is the program name alone (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_falls_back_to_the_program_alone_then_to_shell`)
- [x] Given a `paneflow.json` with `terminal.prefer_generated_titles: "yes"`, when it loads, then a warning names the key and the default `true` applies (proof: `crates/paneflow-config/src/loader_tests/settings.rs` `prefer_generated_titles_defaults_on_and_a_bad_value_is_named_and_ignored`; `loader::try_parse_and_validate` logs `terminal_toggle_errors`)
- [x] Given a title owned by a process that has exited, when `surface.list` runs, then the pane `title` is that title: Rex keeps it until a program replaces it (US-001, `remote__update_cached_tab` 0x1401cf000 clears a title only on `title_changed`, `block_label` 0x14023cb00 checks no owner liveness) (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_shows_a_program_title_even_after_its_owner_exits`)

#### US-007: Rex's path formatter
**Description:** As a user, I want directories written as Rex writes them so that the text stays short.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given a shell pane with no title at cwd `c:\users\A` and home `C:\Users\a`, when `surface.list` runs, then its `title` ends with " ~" (today's `cwd_label` path, which this story replaces) (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_writes_directories_as_rex_does`; `src-app/src/pane_text.rs` `directories_are_written_as_rex_writes_them`)
- [x] Given a shell pane at `C:\Users\a\dev\x`, when `surface.list` runs, then its `title` ends with "~\dev\x", not "x" (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_writes_directories_as_rex_does`)
- [x] Given a WSL pane at `\\wsl.localhost\Ubuntu\home\a\x` with WSL home `/home/a`, when `surface.list` runs, then its `title` ends with "~/x" (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_writes_directories_as_rex_does` (Windows); `src-app/src/pane_text.rs` `directories_are_written_as_rex_writes_them`)
- [x] Given a WSL pane at `\\wsl$\Ubuntu\etc`, when `surface.list` runs, then its `title` ends with "/etc" (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_writes_directories_as_rex_does` (Windows))
- [x] Given a pane at `D:\work`, outside home, when `surface.list` runs, then its `title` ends with "D:\work" (proof: `src-app/src/app/ipc_handler/surface_methods.rs` `surface_list_writes_directories_as_rex_does` (Windows))

#### US-008: The pane header shows the pane text
**Description:** As a user, I want each pane header to show that pane's text with its directory dimmed so that the header and the sidebar agree.

**Priority:** P0
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given a pane whose text is "pwsh ~\dev\x", when the header renders, then "pwsh" is drawn in `text_color` (proof: `src-app/src/pane.rs` `the_header_dims_only_the_directory_of_the_pane_text`; review live pass 2026-12-12 on a tagged debug home: "pwsh" drawn at (255, 255, 255))
- [x] Given the same pane, when the header renders, then "~\dev\x" is drawn in `text_muted_color` (proof: `src-app/src/pane.rs` `the_header_dims_only_the_directory_of_the_pane_text`; review live pass 2026-12-12: the directory drawn dimmer than the program, brightest pixel (209, 209, 219) against (255, 255, 255))
- [x] Given a pane whose text is an agent's title, when the header renders, then the whole text is in `text_color` (proof: `src-app/src/pane.rs` `the_header_dims_only_the_directory_of_the_pane_text`)
- [x] Given `htop` in the foreground, when the header renders, then it reads "htop" and the cwd, and no "System Monitor" (proof: `src-app/src/pane.rs` `the_header_dims_only_the_directory_of_the_pane_text`)
- [x] Given a text wider than the header, when it renders, then it ends in an ellipsis (proof: `src-app/src/pane.rs` `a_truncated_header_keeps_its_dimmed_directory_inside_the_label`; review live pass 2026-12-12: "pwsh C:\dev\paneflow…")
- [x] Given that truncated header under the pointer, when the tooltip shows, then it holds the full text (proof: review live pass 2026-12-12: the tooltip read "pwsh C:\dev\paneflow\crates\paneflow-host")

---

### EP-003: The tab row follows the focused pane

The sidebar row and the OS window title show the tab's name when the user gave one, otherwise the focused pane's text, and no title is generated anywhere.

**Definition of Done:** US-009 to US-011 pass; in an unnamed tab with Claude Code titled "Exploration" and `pwsh` at `~\dev`, moving focus switches `surface.list`'s `tab_title` and the OS window title between "Exploration" and "pwsh ~\dev" (with " - Paneflow"); no code path writes a tab name except an explicit name.

#### US-009: Row and window title from the focused pane
**Description:** As a user, I want the tab row to show the pane I am working in so that the sidebar always matches what I see.

**Priority:** P0
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given an unnamed tab with panes A ("Exploration du résumé") and B ("pwsh ~\dev"), B focused, when the sidebar renders, then the row reads "pwsh ~\dev" (proof: `src-app/src/app/layout_pins/create_close.rs` `pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given`, the row text `PaneFlowApp::tab_text` the row render reads, and `surface.list` `tab_title`; B carries a console title so the same pin also proves the prettifier)
- [x] Given the same tab, when focus moves to A, then the row reads "Exploration du résumé" on the next frame (proof: `src-app/src/app/layout_pins/create_close.rs` `pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given`; the text is computed from the model's focused pane on every frame, `src-app/src/tab_text.rs` `of`)
- [x] Given a tab the user named "review", when focus moves between its panes, then the row reads "review" (proof: `src-app/src/app/layout_pins/create_close.rs` `pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given`, inline rename through `commit_rename`)
- [x] Given the active tab's text "pwsh ~\dev", when the main window title is read through the OS, then it is "pwsh ~\dev - Paneflow" (proof: `src-app/src/app/layout_pins/sidebar.rs` `pin_the_tab_rename_field_spans_its_row_and_takes_the_typed_title` reads "my tab - Paneflow" from the platform window after a real render of the app, and `src-app/src/app/layout_pins/create_close.rs` `pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given` reads each focus change through `sync_window_title`; read through GPUI's test platform window; review live pass 2026-12-12 on a tagged debug home (Windows 11), the title read through Win32 `GetWindowText`: "Exploration - Paneflow" and "pwsh ~ - Paneflow" as `paneflow focus` moved between the two panes)
- [x] Given a detached pane window, when its title is read through the OS, then it is that pane's text followed by " - Paneflow" (`src-app/src/app/detached_panes/window.rs` writes `tab_text::window_title(tab_text::pretty(pane text))`; proof: review live pass 2026-12-12, the pane detached with `toggle_detached_pane` (Ctrl+Alt+Shift+D) read "Exploration - Paneflow" through Win32 `GetWindowText`, and "build Administrator - Paneflow" once renamed `Administrator: cmd.exe - build`)
- [x] Given a tab whose focused pane is `None`, when the row renders, then it shows its first pane's text (proof: `create_close.rs` `pin_the_tab_text_falls_back_to_the_first_pane_and_an_empty_tab_reads_new_tab`)
- [x] Given the focused pane of a tab exits, when the next frame renders, then the row shows the newly focused pane's text (proof: `create_close.rs` `pin_the_tab_text_falls_back_to_the_first_pane_and_an_empty_tab_reads_new_tab`, closing the focused pane)
- [x] Given an unnamed tab whose focused pane is renamed `C:\Program Files\PowerShell\7\pwsh.exe`, when the row renders, then it reads "PowerShell" (proof: `src-app/src/app/layout_pins/create_close.rs` `pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given` through `surface.rename`; `tab_text::tests::rex_prettifies_console_titles_and_shell_names`)
- [x] Given a focused pane renamed `Administrator: cmd.exe - build`, when the row renders, then it reads "build Administrator" (proof: same pin)
- [x] Given a focused pane renamed `notes - draft`, when the row renders, then it reads "notes - draft" (proof: same pin)
- [x] Given a row text wider than the row, when it renders, then it ends in an ellipsis (the row keeps its `text_ellipsis`, `src-app/src/app/sidebar/tab_row.rs`; proof: review live pass 2026-12-12, the hovered row read "a very long descriptive pane name far Administ…")
- [x] Given a prettified row under the pointer, when its tooltip shows, then it holds the text before prettifying (the row passes `TabText::raw` to its tooltip when it differs from `shown`, and `src-app/src/app/layout_pins/create_close.rs` `pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given` asserts that raw text; proof: review live pass 2026-12-12, the tooltip of that row read "Administrator: pwsh.exe - a very long descriptive pane name far")

#### US-010: Generated titles removed
**Description:** As a maintainer, I want every writer of a generated tab title gone so that only an explicit name can name a tab.

**Priority:** P0
**Dependencies:** Blocked by US-009

**Acceptance Criteria:**
- [x] Given an agent's first prompt in a one-pane tab, when the hook frame arrives, then `surface.list`'s `tab_title` is the pane text, not the prompt (proof: `create_close.rs` `pin_no_prompt_hook_stop_or_osc_title_names_a_tab`)
- [x] Given an agent's `stop` hook, when it completes, then no summarizer process is spawned (proof: `create_close.rs` `pin_no_prompt_hook_stop_or_osc_title_names_a_tab`, `paneflow_process::spawn_count` unchanged across the stop; `auto_naming` is deleted)
- [x] Given a program setting an OSC title in a one-pane unnamed tab, when the title arrives, then the tab stays unnamed (proof: `create_close.rs` `pin_no_prompt_hook_stop_or_osc_title_names_a_tab`)
- [x] Given a worktree tab created by a flow without a name, when it opens, then it is unnamed (proof: `src-app/src/app/layout_pins/worktree_flows.rs` `pin_a_new_branch_leaves_its_tab_unnamed_and_keeps_a_user_name`; `crates/paneflow-serve/tests/worker_worktrees.rs` `a_split_with_a_worktree_records_it_in_the_workspace_that_owns_the_tab`, whose tab now carries `"name": null`)
- [x] Given a `paneflow.json` holding `automation.tab_auto_naming: true`, when it loads, then it loads without error (proof: `crates/paneflow-config/src/loader_tests/session.rs` `test_a_config_with_the_retired_tab_auto_naming_key_still_loads`)
- [x] Given the same file, when an agent stops, then no summarizer process is spawned (the key is no longer read by anything, `AutomationConfig` is deleted, and the stop path of `create_close.rs` `pin_no_prompt_hook_stop_or_osc_title_names_a_tab` spawns nothing)
- [x] Given `schemas/paneflow.schema.json`, when it is read, then it has no `tab_auto_naming` key (proof: `crates/paneflow-config/src/schema.rs` `the_public_schema_no_longer_offers_tab_auto_naming`)
- [x] Given the source tree, when `auto_naming` and `retitle_tab_through_model` are searched, then neither remains (proof: `git grep` over `crates/` `src-app/` `schemas/` finds no `retitle_tab_through_model` and `auto_naming` only inside the retired key `tab_auto_naming` in the two tests that prove an old file holding it still loads and the schema no longer offers it)

#### US-011: Explicit names and their migration
**Description:** As a user, I want the names I gave my tabs kept and every app-written title dropped so that an upgrade does not freeze old generated titles.

**Priority:** P0
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [x] Given an inline rename to "review", when the session is saved and restored, then the tab is named "review" (proof: `src-app/src/app/layout_pins/create_close.rs` `pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given` reads `name: "review"` from the saved state; `loader_tests/session.rs` `test_a_tab_name_survives_a_roundtrip_and_no_provenance_is_written`; `src-app/src/app/session.rs` `a_restored_session_keeps_only_the_names_a_human_gave` loads `{"name": "api"}` back as a name)
- [x] Given a saved tab with `title_source: "summarized"`, when the session restores, then the tab is unnamed (proof: `src-app/src/app/session.rs` `a_restored_session_keeps_only_the_names_a_human_gave` through `PaneFlowApp::load_session_at`; `crates/paneflow-serve/tests/layout_authority.rs` `the_worker_keeps_only_the_tab_names_a_human_gave_when_it_reads_an_older_session`)
- [x] Given saved tabs with `title_source` `prompt`, `generated` and `process`, when the session restores, then none is named (proof: same two tests)
- [x] Given a saved tab with an unknown `title_source`, when the session restores, then it loads without error and the tab is named by its title (proof: `a_restored_session_keeps_only_the_names_a_human_gave`, "sprint 4")
- [x] Given a legacy tab without `title_source` titled "sprint 3", when it restores, then it is named "sprint 3" (proof: `src-app/src/app/session.rs` `a_legacy_title_is_a_name_unless_paneflow_wrote_it`; the worker test above)
- [x] Given a legacy tab without `title_source` titled "Claude Code", when it restores, then it is unnamed (proof: same tests)
- [x] Given "Reset name" on a named tab, when it is chosen, then the tab is unnamed and shows its focused pane's text (proof: `src-app/src/app/layout_pins/create_close.rs` `pin_the_tab_text_follows_the_focused_pane_until_a_name_is_given` and `create_close.rs` `pin_focus_select_and_rename_move_no_session`; the menu offers it when `Tab::name` is set, `src-app/src/app/sidebar/context_menu.rs`)
- [x] Given a layout file that names a tab "api", when `paneflow up` opens it, then the tab is named "api" (changed in 1.7: the `paneflow up` spec has no tab name field, so the `worktree` a layout file names is the name of the tab it groups, `crates/paneflow-serve/src/structural.rs` `workspace_up`; proof: `crates/paneflow-serve/tests/worker_worktrees.rs` `workspace_up_creates_the_worktree_starts_the_pane_in_it_and_records_it`, tab named "feat/login")
- [x] Given a custom button that opens a tab, when the tab opens, then it is unnamed (proof: `create_close.rs` `pin_a_custom_button_opens_an_unnamed_tab`, through the pane palette)
- [x] Given the source tree, when `TabTitleSource` is searched, then it remains only in the session loader that reads old files (proof: `git grep TabTitleSource` finds only `crates/paneflow-config/src/schema/session.rs`, the reader and `TabSession::settle_name`, and its tests in `loader_tests/session.rs`)

---

### EP-004: Status as Rex computes and shows it

Each pane's state comes from its records, a tab takes its most urgent pane, results stay until seen, and the row shows Rex's marks.

**Definition of Done:** US-012 to US-017 pass; with one pane `working`, one `done` unseen and one `blocked` in three tabs, `surface.list` reports `tab_state` Working, Done and Blocked, the rows show the dots, a Done badge and a Blocked badge, and the Done badge is gone after its tab is selected in the active window and stays gone after an app restart.

#### US-012: Pane and tab state
**Description:** As a user, I want a tab to show the most urgent state of its panes so that a blocked agent in a background pane is never hidden.

**Priority:** P0
**Dependencies:** Blocked by US-004

**Acceptance Criteria:**
- [x] Given a pane with records `done` (unseen) and `working`, when `surface.list` runs, then its `state` is `working` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_pane_reports_its_most_urgent_record_and_progress_counts_as_working`, entry `surface.list` after `apply_host_agent_event`)
- [x] Given a pane with records `working` and `blocked`, when `surface.list` runs, then its `state` is `blocked` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_pane_reports_its_most_urgent_record_and_progress_counts_as_working`, entry `surface.list` after `apply_host_agent_event`)
- [x] Given a pane whose only record is `done` and seen, when `surface.list` runs, then its `state` is `idle` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_done_record_turns_seen_only_in_the_selected_tab_of_the_active_window`, entry `surface.list` after `apply_host_agent_event`)
- [x] Given a pane with `error` seen and `done` unseen, when `surface.list` runs, then its `state` is `done` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_pane_reports_its_most_urgent_record_and_progress_counts_as_working`, entry `surface.list` after `apply_host_agent_event`)
- [x] Given a pane with no record and OSC 9;4 progress set, when `surface.list` runs, then its `state` is `working` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_pane_reports_its_most_urgent_record_and_progress_counts_as_working`, entry `surface.list` after `apply_host_agent_event`) (the progress report is set on the terminal state the OSC 9;4 parser writes)
- [x] Given a pane with no record and no progress, when `surface.list` runs, then its `state` is `idle` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_pane_reports_its_most_urgent_record_and_progress_counts_as_working`, entry `surface.list` after `apply_host_agent_event`)
- [x] Given a tab with panes `idle`, `done` and `error`, when `surface.list` runs, then its `tab_state` is `error` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_tab_takes_the_most_urgent_state_of_its_panes`, entry `surface.list` after `apply_host_agent_event`)
- [x] Given a tab with a `done` pane and a `working` pane, when `surface.list` runs, then its `tab_state` is `working` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_tab_takes_the_most_urgent_state_of_its_panes`, entry `surface.list` after `apply_host_agent_event`)

#### US-013: Seen receipts
**Description:** As a user, I want a result I have looked at to stop calling for attention, across restarts, so that the sidebar only shows what I have not seen.

**Priority:** P0
**Dependencies:** Blocked by US-012

**Acceptance Criteria:**
- [x] Given a `done` record in a pane of the selected tab of the active main window, when a frame renders, then `surface.list` reports the pane `idle` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_done_record_turns_seen_only_in_the_selected_tab_of_the_active_window`, entry `PaneFlowApp::mark_viewed_records_seen` as `render` calls it each frame, read through `surface.list`)
- [x] Given the same pane in a tab that is not selected, when frames render, then the pane stays `done` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_done_record_turns_seen_only_in_the_selected_tab_of_the_active_window`, entry `PaneFlowApp::mark_viewed_records_seen` as `render` calls it each frame, read through `surface.list`)
- [x] Given the selected tab in a main window that is not active, when frames render, then the pane stays `done` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_done_record_turns_seen_only_in_the_selected_tab_of_the_active_window`, entry `PaneFlowApp::mark_viewed_records_seen` as `render` calls it each frame, read through `surface.list`) (window made inactive with GPUI's `deactivate_window`)
- [x] Given a seen `done` record reported again with a new `updated_at_ms`, when it arrives, then the pane is `done` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_done_record_turns_seen_only_in_the_selected_tab_of_the_active_window`, entry `PaneFlowApp::mark_viewed_records_seen` as `render` calls it each frame, read through `surface.list`)
- [x] Given a seen record, when the app restarts and the host replays the same record, then the pane is `idle` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_seen_record_stays_seen_across_a_restart_and_a_retired_one_is_not_saved`: a second desktop mounts on the saved session and the receipts file, `SeenRecords::load` in `PaneFlowApp::start`. Receipts live in `seen.json`, not `session.json`: see Changelog 1.9 (a))
- [x] Given 1024 stored receipts, when a new receipt is stored, then 1024 remain and the oldest is gone (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_the_receipt_store_keeps_the_newest_1024`, read through the bytes the save writes)
- [x] Given a receipt whose record the host no longer reports, when the session is saved, then the receipt is not written (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_seen_record_stays_seen_across_a_restart_and_a_retired_one_is_not_saved`, read through `seen_records_file`, the bytes `save_seen_records` writes)
- [x] Given a `session.json` holding a tab `unread: true`, when it loads, then it loads without error and the tab's panes are not forced unseen (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_legacy_unread_tab_loads_without_forcing_its_panes_unseen`; `crates/paneflow-config/src/loader_tests/session.rs`)

#### US-014: One seen model everywhere
**Description:** As a maintainer, I want the old unread paths removed so that the row, the Agents section and notifications read one state.

**Priority:** P1
**Dependencies:** Blocked by US-013

**Acceptance Criteria:**
- [x] Given the source tree, when `AgentCompletionNotification`, `acknowledge_visible_completions` and the worker's per-session `unread` and `acknowledge` are searched, then none remains (proof: `git grep` on `src-app`, `crates`, `protocol`, `scripts` finds them only in assertions of their absence; `agent.acknowledge` left `protocol/api-v1.json`, `protocol/paneflow.d.lua` and the decision table, regenerated)
- [x] Given an agent in the Agents section whose pane is `done` and unseen, when it renders, then it ranks as Done (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_the_agents_section_ranks_an_unseen_done_pane_done_and_a_seen_one_idle`, an agent row from `apply_host_agent_event`, ranked by `agent_candidates`, the function the section renders from)
- [x] Given that agent once its pane is seen, when it renders, then it ranks as Idle (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_the_agents_section_ranks_an_unseen_done_pane_done_and_a_seen_one_idle`)
- [x] Given a `done` record while no Paneflow window is active, when the notification limiter allows it, then the Finished notification fires (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_finished_turn_notifies_unless_its_pane_is_under_the_user_eye`: a worker `notify` frame reaches `fire_desktop_notification_for_session` with `seen` false; the rig's delivery gate is Never, so the test reads the decision at a test seam before the gate, not an OS toast)
- [x] Given a `done` record in the pane under the user's eye, when it arrives, then no Finished notification fires (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_finished_turn_notifies_unless_its_pane_is_under_the_user_eye`, `seen` true for the pane of the selected tab of the active window)
- [x] Given a `session.json` written by this version, when it is read, then no tab carries `unread` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_legacy_unread_tab_loads_without_forcing_its_panes_unseen`; `TabSession` and `TabExtras` no longer have the field)

#### US-015: Mark as Unread
**Description:** As a user, I want to mark a tab unread so that I can come back to a result later.

**Priority:** P1
**Dependencies:** Blocked by US-013, US-016

**Acceptance Criteria:**
- [x] Given a tab whose pane has a seen `done` record, when "Mark as Unread" is chosen from its context menu, then `surface.list` reports the pane `done` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_mark_as_unread_holds_a_seen_result_until_the_user_leaves_and_comes_back`, the row of `tab_menu` run through `run_tab_menu_action`)
- [x] Given the same action, when the row renders, then it shows the Done badge (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_badges_done_blocked_and_error_and_a_muted_idle_row_shows_volume_x`, the badge painted after the menu action)
- [x] Given that tab selected in the active window, when frames render, then the pane stays `done` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_mark_as_unread_holds_a_seen_result_until_the_user_leaves_and_comes_back`)
- [x] Given the user selects another tab and comes back, when the frame renders, then the pane is `idle` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_mark_as_unread_holds_a_seen_result_until_the_user_leaves_and_comes_back`)
- [x] Given a tab with only `idle` and `working` records, when its context menu opens, then "Mark as Unread" is disabled (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_mark_as_unread_holds_a_seen_result_until_the_user_leaves_and_comes_back`)
- [x] Given the command palette with the active tab holding a seen `error`, when "Mark as Unread" is chosen, then that pane reports `error` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_the_palette_marks_the_active_tab_unread`, the palette opened, filtered and chosen; its label is "Mark tab as unread")

#### US-016: Row status marks
**Description:** As a user, I want Rex's status marks on each row so that I read every tab's state in one glance.

**Priority:** P0
**Dependencies:** Blocked by US-012, US-017

**Acceptance Criteria:**
- [x] Given a Working tab not under the pointer, when the row renders, then its trailing slot shows three dots (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_working_row_shows_three_rex_dots_and_an_idle_row_an_empty_slot`, painted bounds)
- [x] Given that row, when it renders, then each dot is 3.5 px wide (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_working_row_shows_three_rex_dots_and_an_idle_row_an_empty_slot`, painted bounds)
- [x] Given that row, when it renders, then the dots sit on a 5.5 px pitch (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_working_row_shows_three_rex_dots_and_an_idle_row_an_empty_slot`, painted bounds)
- [x] Given that row, when it renders, then the dots use the row's text color (proof: `tab_row.rs` passes the row's `text_color` to `lane::render_working_dots`; painted bounds carry no color, so the hue was observed live: three neutral gray dots in the color of the row's title, no status hue. Observed in the review's live pass on a tagged debug home (Windows 11): see Changelog 1.10)
- [x] Given that row, when frames advance, then each dot's opacity follows Rex's 1.2 s cycle, offset 0.2 s per dot, between 0.30 and 0.85, sampled on the 90 ms animation clock (proof: `src-app/src/app/sidebar/lane.rs` `the_working_dots_follow_rex_curve_on_the_animation_grid` on `working_dot_opacity`, the function each painted dot reads; curve decoded in Changelog 1.9 (e))
- [x] Given that row, when it renders, then its icon carries no badge (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_working_row_shows_three_rex_dots_and_an_idle_row_an_empty_slot`, painted bounds)
- [x] Given that row under the pointer, when the hover animation runs, then the dots fade out and the close button fades in over 150 ms ease-out cubic (proof: the dots take `1 - reveal` and the close button `reveal` of the row's existing `SIDEBAR_MOTION` hover, the 150 ms ease-out cubic of every sidebar row; the end state was observed live: under the pointer the Working row showed the close button and no dot. Observed in the review's live pass on a tagged debug home (Windows 11): see Changelog 1.10)
- [x] Given a non-working row not under the pointer, when it renders, then its trailing slot is empty (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_working_row_shows_three_rex_dots_and_an_idle_row_an_empty_slot`, painted bounds)
- [x] Given a Done unseen tab, when the row renders, then its icon carries a badge in RGBA (0.25, 0.56, 1.0, 1.0) (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_badges_done_blocked_and_error_and_a_muted_idle_row_shows_volume_x`, the badge painted; its color is the constant `STATUS_DONE_RGBA` / `STATUS_BLOCKED_RGBA` or `danger_color`, `lane.rs` `the_done_and_blocked_badges_are_rex_fixed_hues`)
- [x] Given a Blocked tab, when the row renders, then its icon carries a badge in RGBA (0.95, 0.48, 0.16, 1.0) (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_badges_done_blocked_and_error_and_a_muted_idle_row_shows_volume_x`, the badge painted; its color is the constant `STATUS_DONE_RGBA` / `STATUS_BLOCKED_RGBA` or `danger_color`, `lane.rs` `the_done_and_blocked_badges_are_rex_fixed_hues`)
- [x] Given an Error unseen tab, when the row renders, then its icon carries a badge in `danger_color` (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_badges_done_blocked_and_error_and_a_muted_idle_row_shows_volume_x`, the badge painted; its color is the constant `STATUS_DONE_RGBA` / `STATUS_BLOCKED_RGBA` or `danger_color`, `lane.rs` `the_done_and_blocked_badges_are_rex_fixed_hues`)
- [x] Given a muted, not working, not hovered tab, when the row renders, then its trailing slot shows the `Volume_X` glyph (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_badges_done_blocked_and_error_and_a_muted_idle_row_shows_volume_x`)
- [x] Given any row, when it renders, then no status lane, title shimmer, comet spinner or "Need you", "Error" or "Done" word appears (proof: `src-app/src/app/layout_pins/pane_status.rs` asserts no `sidebar-lane-slot` on a tab row; the shimmer and the lane left `tab_row.rs`; live, the Working, Done and Blocked tab rows showed only the dots and the two badges. Workspace rows keep their lane: see Changelog 1.9 (d). Observed in the review's live pass on a tagged debug home (Windows 11): see Changelog 1.10)
- [x] Given a theme switch to a light theme, when a Done row renders, then its badge keeps RGBA (0.25, 0.56, 1.0, 1.0) (proof: `lane.rs` `the_done_and_blocked_badges_are_rex_fixed_hues`: the badge reads a constant, never the theme)

#### US-017: The row icon is the focused pane's program
**Description:** As a user, I want one icon per row, the focused pane's program, so that the row matches its text.

**Priority:** P1
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given a focused pane with a live record whose `app` matches a catalog entry's `status_app`, when the row renders, then it shows that entry's icon (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_shows_one_icon_the_program_of_its_focused_pane`, read through `pane_text::program_of_terminal`, the function `tab_row.rs` picks the icon with)
- [x] Given a focused pane with no record and a `foreground_runtime_id`, when the row renders, then it shows that runtime's icon (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_shows_one_icon_the_program_of_its_focused_pane`)
- [x] Given a focused pane running a program outside the catalog, when the row renders, then it shows the terminal icon (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_shows_one_icon_the_program_of_its_focused_pane`, `None` draws the terminal icon)
- [x] Given a record whose owner process is gone, when the row renders, then its `app` does not choose the icon (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_shows_one_icon_the_program_of_its_focused_pane`)
- [x] Given a tab with three panes, when the row renders, then it shows one icon and no pane fan (proof: `src-app/src/app/layout_pins/pane_status.rs` `pin_a_row_shows_one_icon_the_program_of_its_focused_pane`, the painted icon is one glyph wide)

---

### EP-005: The activity view

A sidebar view lists every pane that needs attention, most urgent first, with what the program said.

**Definition of Done:** US-018 to US-020 pass; with panes Blocked, Error, Working and Done across two workspaces, the view lists four rows in that order, each with its `msg` and age, and clicking one focuses its pane.

#### US-018: Activity rows
**Description:** As a user, I want one row per pane that needs attention so that I can triage every agent at once.

**Priority:** P1
**Dependencies:** Blocked by US-013

**Acceptance Criteria:**
- [x] Given panes in Blocked, Error (unseen), Working and Done (unseen), when the activity view opens, then its rows are ordered Blocked, Error, Working, Done (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_activity_view_lists_blocked_failed_working_done_across_two_workspaces`, records from `apply_host_agent_event`, the view opened by clicking `sidebar-activity`, read through `activity_rows` and the painted headings)
- [x] Given two Working panes, when the view opens, then the one with the later `updated_at_ms` comes first (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_later_of_two_working_panes_comes_first_with_its_msg`)
- [x] Given a pane whose most urgent record is a seen `done`, when the view opens, then it has no row (proof: `src-app/src/app/layout_pins/activity.rs` `pin_a_seen_result_has_no_row_until_kept_and_clear_drops_kept_seen_rows`, seen through `mark_viewed_records_seen` in the active window)
- [x] Given a row listed while the view is open, when its record becomes seen, then the row stays (proof: `src-app/src/app/layout_pins/activity.rs` `pin_a_seen_result_has_no_row_until_kept_and_clear_drops_kept_seen_rows`; red when the render stops keeping listed rows)
- [x] Given kept rows, when "Clear" is chosen, then rows whose records are seen leave the view (proof: `src-app/src/app/layout_pins/activity.rs` `pin_a_seen_result_has_no_row_until_kept_and_clear_drops_kept_seen_rows`, the painted `activity-clear-button` clicked)
- [x] Given a pane whose records are all `idle` and not kept, when the view opens, then it has no row (proof: `src-app/src/app/layout_pins/activity.rs` `pin_a_pane_with_only_idle_records_has_no_activity_row`)
- [x] Given a headline record with an empty `msg`, when its row renders, then the detail is the per-state wording ("Done", "Needs input", "Failed" or "Working") (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_activity_view_lists_blocked_failed_working_done_across_two_workspaces`; `src-app/src/app/activity.rs` `an_empty_message_reads_as_the_state_wording`)

#### US-019: The sidebar activity view
**Description:** As a user, I want to switch the sidebar to the activity view and act on a row so that I reach a waiting agent in one click.

**Priority:** P1
**Dependencies:** Blocked by US-018, US-016

**Acceptance Criteria:**
- [x] Given the sidebar header, when its activity button is clicked, then the sidebar lists the rows under the headings Blocked, Failed, Working and Done (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_activity_view_lists_blocked_failed_working_done_across_two_workspaces`, the four painted headings top to bottom; `src-app/src/app/sidebar/activity_view.rs` `the_groups_read_blocked_failed_working_done_and_skip_empty_ones`)
- [x] Given a row, when it renders, then it shows the pane text on the first line (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_activity_view_lists_blocked_failed_working_done_across_two_workspaces`, `activity-label-<surface>` painted above the second line, its text `pane_text::of_terminal`)
- [x] Given a row, when it renders, then it shows the `msg` and the age since `updated_at_ms` on the second line (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_activity_view_lists_blocked_failed_working_done_across_two_workspaces`, `activity-detail-<surface>` and `activity-age-<surface>` painted on one line below the label; age wording `activity.rs` `an_age_counts_seconds_then_minutes_hours_and_days`)
- [x] Given a row, when it is clicked, then its workspace, tab and pane become active and its pane is focused (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_activity_view_lists_blocked_failed_working_done_across_two_workspaces`, the painted row clicked from another workspace; red when the click does nothing)
- [x] Given no row, when the view is open, then it shows one muted line "Nothing needs you" (proof: `src-app/src/app/layout_pins/activity.rs` `pin_an_empty_activity_view_says_nothing_needs_you_and_the_button_returns_the_tree`)
- [x] Given the view open, when the activity button is clicked again, then the workspace tree returns (proof: `src-app/src/app/layout_pins/activity.rs` `pin_an_empty_activity_view_says_nothing_needs_you_and_the_button_returns_the_tree`, the tab row painted again)
- [x] Given a `paneflow.json` holding `sidebar_group_by: "status"`, when it loads, then it loads without error and the sidebar shows the workspace tree (proof: `src-app/src/app/layout_pins/activity.rs` `pin_a_retired_group_by_status_config_loads_and_shows_the_workspace_tree`, the file written in the isolated home before the app starts; `crates/paneflow-config/src/schema/config.rs` `a_retired_sidebar_group_by_key_still_loads_the_rest_of_the_config`)

#### US-020: Activity in the command palette
**Description:** As a user, I want the same rows in the command palette so that I can jump to an agent from the keyboard.

**Priority:** P2
**Dependencies:** Blocked by US-018

**Acceptance Criteria:**
- [x] Given the command palette, when "View Activity" is chosen, then it lists the activity rows with their state word (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_palette_lists_activity_with_state_words_and_marks_the_current_pane`, the palette opened, filtered and chosen; the command is labelled "View activity", see Changelog 1.11 (a))
- [x] Given a row for the pane already focused, when the list renders, then it carries "Current" (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_palette_lists_activity_with_state_words_and_marks_the_current_pane`)
- [x] Given no row, when the page opens, then it shows "Nothing needs you" (proof: `src-app/src/app/layout_pins/activity.rs` `pin_the_palette_activity_page_says_nothing_needs_you_when_empty`, the notice `build_command_palette` draws)

---

### EP-006: Documentation, Linux check and CI

The change is documented, seen on Fedora, measured by the perf gates, and green on every CI leg.

**Definition of Done:** US-021 to US-024 pass and every required job of `run_tests.yml` is green on the branch head.

#### US-021: Repository documentation
**Description:** As a contributor, I want DESIGN.md and the alignment PRD to describe the new model so that no document contradicts the code.

**Priority:** P1
**Dependencies:** Blocked by US-009, US-016, US-019

**Acceptance Criteria:**
- [x] Given DESIGN.md's sidebar section, when it is read, then it describes the focused-pane text, the one icon, the dots, the three badges and the activity view (proof: DESIGN.md 5.2, the tab row title paragraph, the tab row status paragraph and the activity view paragraph; the two Rex hues joined the fixed status colors of 4.3)
- [x] Given DESIGN.md, when "Need you", "pane fan" and "grouped by status" are searched, then none describes a tab row (reworded, Changelog 1.13 (a): "Need you" remains where the code still shows it, the workspace row lane and the Agents section, both marked Contextual; "pane fan" and "grouped by status" no longer appear)
- [x] Given `tasks/prd-rex-protocol-alignment.md`, when it is read, then its US-004 third criterion and TD-08 (c) carry a note naming this PRD's TD-09
- [x] Given the pull request body, when it is read, then it lists `automation.tab_auto_naming` and `sidebar_group_by: "status"` as removed keys for the site documentation (departure, Changelog 1.13 (b): the epics land on `main` without a pull request, so the two keys are listed for the site documentation in Changelog 1.13 and in the commit message of this epic)

#### US-022: Live check on Fedora
**Description:** As Arthur, I want the model seen on Linux so that Wayland and X11 behave like Windows.

**Priority:** P1
**Dependencies:** Blocked by US-009, US-013, US-019

**Acceptance Criteria:**
- [ ] Given Claude Code and a `bash` prompt in two panes of one tab on Fedora Wayland, when focus moves, then the row switches between the agent's title and "bash ~/..."
- [ ] Given the same on X11, when focus moves, then the row switches the same way
- [ ] Given a `bash` prompt whose PROMPT_COMMAND sets the title, when the row renders, then it shows "bash" and the cwd, not that title
- [ ] Given a `done` pane in a tab selected while another application holds the focus on Wayland, when frames render, then the Done badge stays

#### US-023: Performance gates
**Description:** As a maintainer, I want the perf gates run on the change so that the per-frame text, the title owner reads and the dots add no measured work.

**Priority:** P1
**Dependencies:** Blocked by US-002, US-016

**Acceptance Criteria:**
- [x] Given `benchmarks/gates.sh` on the branch, when it runs, then `desktop.thinking.root_renders_per_s` is within 10 to 12 (proof: the `Performance gates (Linux x86_64)` job of run_tests run 49038784692 on `968ac47a`, the head with EP-001 to EP-005: 11.100 renders per second)
- [ ] Given the same run, when it ends, then every other budget passes (BLOCKED, Changelog 1.13 (d): 159 of the other 160 budgets pass; `terminal.paths_tab_strip_12_badges` `alloc_bytes_per_iter` (+4.05 %) and `allocs_per_iter` (+1.11 %) fail with the same values on `2d943413` (run 48986760560), before this PRD's first commit, so the change does not cause them, and refreshing `benchmarks/terminal-alloc.linux-x86_64.json` is outside this PRD's Files NOT to Modify)
- [x] Given a budget that fails because of the change, when it is fixed, then the pull request quotes the value before and after the fix (no budget fails because of the change: see the criterion above)

#### US-024: Every CI leg green
**Description:** As a maintainer, I want CI green on Linux, macOS and Windows so that the change can merge.

**Priority:** P0
**Dependencies:** Blocked by US-008, US-011, US-014, US-015, US-020, US-021, US-022, US-023

**Acceptance Criteria:**
- [ ] Given the branch head, when `run_tests.yml` runs, then every required job is green
- [ ] Given a failing leg, when it is fixed, then the fix is its own commit and the leg is rerun to green

## Open Questions

- **Custom buttons (TD-07).** A tab opened by a custom button loses its button name and shows its pane text, as Rex's configured shells do. If Arthur wants button tabs named, US-011's custom button criterion flips.
- **Stale agent titles (A3).** Settled by US-001 on 2026-12-12: Rex keeps the title until a program replaces it, and so does Paneflow.

## Files NOT to Modify

- `RULES.md`: R0.1.
- `vendor/**` and `native/**`: vendored GPUI, cosmic-text and libghostty.
- `crates/paneflow-shim/**`, `crates/paneflow-ai-hook/**`, `crates/paneflow-resume/**`: size-capped helpers (R5.1); this feature needs nothing from them.
- `crates/paneflow-terminal-ghostty/tests/program_status_conformance.rs`: OSC 7501 parsing is out of scope; only the store's expiry and stamping change.
- `benchmarks/*.json` baselines: no story here re-records a baseline.
[/PRD]
