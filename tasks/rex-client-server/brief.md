# Brief: One Paneflow server, every client on one public protocol

**Why:** Paneflow ran three processes with three private protocols. Every app update ended every running program, scripts got different answers depending on whether a window was open, two layout models had to be kept in agreement, and no other machine could reach Paneflow. Rex answers each point with one design, and Arthur chose it as the reference on 2026-12-14.

**Built so far** (EP-001 to EP-005 of the frozen PRD, certified 2026-12-15): the public protocol (`/api/control`, `/api/data`, negotiated API revisions), one server process, terminal data streams as Rex, every client on the public API, and the app as a view of the server.

**Outcome:** a user updates Paneflow and every program keeps running. Keys, bindings and input are resolved by the server, the same for every client. The app and the CLI reach Paneflow servers on other machines. Only the new protocol remains.

**Done when:**
- After an app update on Windows (MSI), every program still runs and the new app attaches to it; an out-of-date server restarts only after the user confirms, and programs that report OSC 7577 come back.
- A binding in `init.lua` runs on the server, and typing, IME, paste and mouse reporting behave as before the move.
- From Windows, the CLI and the app reach a server in WSL over `ssh://`; a device paired with a confirmed six-digit code connects and an unpaired one is refused; a tailnet caller of the server's owner connects and anyone else gets 403; the app shows local and remote workspaces side by side.
- No line-JSON endpoint answers anymore, and `AGENTS.md`, the perf gates and the benches describe one server.
- Every check passes on Windows, on Fedora under Wayland and X11, on the Scaleway Mac, and every required CI job is green on the final commit.

**Not now:** wire compatibility with Rex; PTY handoff across a server restart; a new persistence format; installing Paneflow on a remote machine; a Windows machine as the SSH remote end; a relay for paired devices; the dock, diff, editor and git panel on remote workspaces; browser and mobile clients; compression; per-client Lua scripts; changes to libghostty; user documentation on paneflow.dev.

## Decisions

| Decision | Choice | Evidence |
|---|---|---|
| D1 Updates | One server that an app update never restarts; it translates older API shapes. A restart is an explicit, confirmed choice that ends programs, which come back through Program Resume. No PTY handoff. | Arthur, 2026-12-14 |
| D2 Keys | Bindings and actions resolve on the server, in Lua: the app sends raw keys (`client.key`), the server encodes them with its own terminal's modes. | Arthur, 2026-12-14; PRD TD-10 |
| D3 Remote | Remote servers are in scope: SSH through the user's own `ssh`, a tailnet listener, paired devices over TLS. | Arthur, 2026-12-14; PRD TD-14 to TD-16 |
| Tailnet backend | Embed `tailscale-rs` only if it builds on the four shipping targets, joins, identifies the caller's owner and runs without `TS_RS_EXPERIMENT`; otherwise use the system `tailscaled`. | PRD TD-15, to be measured |
| Persistence | Existing formats, with the server as their only writer; the app writes only `window-state.json`. | PRD TD-13 |

**References:** the frozen PRD `tasks/prd-rex-client-server.md` holds the full design (TD-10 to TD-18 for what remains, the Rex evidence R1 to R12, edge cases and risks); `tasks/rex-re/` is local evidence from a throwaway Rex server; `RULES.md` binds every change.

**Unknowns:**
- Q1: relays for paired devices behind NAT, as Rex runs them. Arthur decides; out of scope until then.
- Q2: compressing remote data streams. Settled by a measurement on a slow link, if one ever shows the need.
- Q3: renaming the binary `paneflow-server`. Arthur decides before EP-009's cleanup; it touches every package format.
- Q4: installing Paneflow on a remote machine over SSH. A later brief.
- Q5: whether the window follows a server view's `detached` flag. Arthur decides; it affects how panes detached by another client appear.
