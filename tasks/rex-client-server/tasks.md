# Tasks: One Paneflow server, every client on one public protocol

Brief: [brief.md](brief.md) · Branch: feat/rex-client-server · Status: todo → running → to review → accepted → delivered, or blocked

Wave 1 moves keys, input and surface ownership to the server (EP-006 of the frozen PRD, TD-10 and TD-11). Earlier work (EP-001 to EP-005) is done and recorded in that PRD.

## T1 · Prove the server encodes keys exactly as the app does today
Status: todo
Moving key encoding from the app's replica to the server is safe only if no program sees different bytes. This task fixes how a GPUI keystroke maps to `client.key` fields (Rex's format, R1) and compares the server's encoding with today's replica encoding over a corpus: letters, digits, function keys, arrows with each modifier, Alt and Ctrl combinations, dead keys, IME text, `alt+v`, `ctrl+v`.
Done when: the corpus yields identical bytes both ways under default modes, application cursor and keypad modes, and each Kitty keyboard flag; a keystroke the fields cannot express fails the test by name.
Depends on: none
Review: trust (differential test against the replica's current encoding)

## T2 · Add `client.key` to the server
Status: todo
The server takes raw keys for a surface and writes their encoding under its own terminal's modes, so the modes the program actually set decide the bytes. Keys follow the ordered-method rule, so a key sent right after the `layout.apply` that creates its surface reaches it.
Done when: an API client's `client.key` on a live surface writes the encoded bytes and answers `{handled: true}`; a key naming a closed surface fails `not_found` and writes nothing.
Depends on: T1
Review: read

## T3 · Build the keymap on the server
Status: todo
One keymap, built by the server from the built-in defaults, then `init.lua`, then `paneflow.json` shortcuts (today's priority), so every client sees the same bindings. `client.key` consults it before encoding, `client.keymap` lists it, and a configuration reload announces a new revision.
Done when: `client.keymap` lists every chord with its action, source and revision, `paneflow.json` wins over `init.lua` over the defaults, and `"none"` unbinds; an invalid chord raises a `config_error` naming the entry while every other binding applies; a reload sends `keymap_changed`.
Depends on: T2
Review: read

## T4 · Run Lua key bindings on the server with Rex's 5 s limit
Status: todo
A chord bound to a Lua function in `init.lua` runs that function on the server. A function that loops or fails must fail alone, so it can never freeze the user's keys.
Done when: a bound function runs and the key answers `{handled: true}`; a looping function stops after 5 s and an erroring one fails with its message, the key never reaching the terminal, and `config_error` names the file and line.
Depends on: T3
Review: read

## T5 · Let a surface follow its owner's size
Status: todo
With two windows on one surface, the program must see one size, not flip between them. A client takes or requests ownership with `surface.own`, only the owner's resize applies, and ownership passes on when the owner leaves. The app claims ownership the way Rex's client does (R1).
Done when: two windows on one surface show the owner's size; a non-owner's `terminal.resize` fails `refused`; when the owner leaves the latest requester takes over, an owner resuming within the 60 s grace gets it back, and every change emits `surface_owner_changed`.
Depends on: none
Review: read

## T6 · Encode pointer, paste and focus events on the server
Status: todo
`surface.event` carries mouse, wheel, paste and focus input (Rex's `block.event`, payloads per TD-10), and the server encodes each under the program's active modes, converting pixels to cells with the owner's cell size.
Done when: from an API client, a mouse press and a wheel scroll write the active mouse mode's encoding (the pixel position under SGR pixel mode 1016); a paste is wrapped in paste markers with bracketed paste on and has its newlines written as carriage returns with it off; a focus event writes the focus sequence when reporting is on; a closed surface fails `not_found`, an unknown `type` or a mouse payload without `x_px` fails `bad_request`.
Depends on: none
Review: read

## T7 · Send the app's terminal keys through the server
Status: todo
While a terminal pane is focused, the app sends every key as `client.key` and stops encoding keys itself. Echo reaches the replica only through its data stream; IME preedit stays drawn by the app and the committed text travels as `text`.
Done when: typing, function keys, modifiers and IME composition in a terminal pane behave as before, with every key going through `client.key`; the app holds no key-encoding path for terminal panes.
Depends on: T2
Review: read

## T8 · Send the app's pointer, paste and focus input through the server
Status: todo
With mouse tracking on, the app sends clicks, motion and wheel as `surface.event`; paste and focus always travel the same way. With tracking off, dragging still selects text locally and nothing is sent.
Done when: mouse reporting, scrolling, paste and focus reporting work in a terminal program from the app, through `surface.event`; with tracking off a drag selects text and sends nothing.
Depends on: T6
Review: read

## T9 · Take the app's shortcuts and menus from the server's keymap
Status: todo
The app keeps no keymap of its own: its GPUI keymap binds only text-editing keys, and menus show the chords `client.keymap` lists, refreshed on `keymap_changed`.
Done when: a shortcut rebound in `paneflow.json` shows its new chord in the menus without restarting the app; with `client.keymap` failing, menus show no chord and keys still reach the server.
Depends on: T3, T7
Review: read

## T10 · Route client actions both ways
Status: todo
Some bindings act on the window (settings, font size). When the server matches one, it sends `client_action {action, args}` to the client that pressed it. When a text field or the editor has focus, the app matches the chord against its cached keymap and sends `client.action` for a bound action, leaving every other key to GPUI.
Done when: the settings and font-size shortcuts work from a terminal pane and from a text field; an unbound key in a text field is handled by GPUI and sends nothing; an unknown action fails `not_found`.
Depends on: T9
Review: read

## Later

- The server outlives app updates: versioned copy under `PANEFLOW_HOME`, readiness pipe, out-of-date server and confirmed restart, the first upgrade from the legacy host, `server.status` and `paneflow server` (PRD EP-007, TD-12).
- Other machines over SSH through the user's `ssh`, with the host list and remote workspaces in the sidebar (PRD EP-008, TD-14, TD-17, TD-18).
- The tailnet listener, after measuring the embedded backend against the system `tailscaled` (PRD TD-15).
- Paired devices over TLS with the six-digit confirmation, and its fixed test vectors (PRD TD-16).
- Remove the line-JSON endpoints, the window endpoint and owner routing; perf gates, benches and `AGENTS.md` describe one server (PRD EP-009).
- Live validation on Fedora under Wayland and X11, with the Linux-only identity and perf gates (PRD EP-010).
- macOS validation on the Scaleway Mac (PRD EP-011).
- Every required CI job green on the final commit (PRD EP-012).
