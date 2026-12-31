# Paneflow Design System

## 1. Contract

### 1.1 Purpose

`DESIGN.md` is the design contract for the native Paneflow application: the
GPUI shell, its sidebars, the pane grid, the diff dock, Settings, menus,
dialogs, and toasts. It records the visual thesis, the tokens, the geometry,
the motion rules, and the component contracts that the code implements, so
that a UX or UI contributor can change a surface without re-deriving the
system from 30,000 lines of Rust.

It does not cover paneflow.dev. The web site has its own `DESIGN.md` in the
site repository, with a different register (brand and marketing). The two
share a lineage, not a stylesheet.

### 1.2 Authority

| Source | Owns |
| --- | --- |
| `DESIGN.md` | Visual thesis, tokens, geometry, motion, component contracts, states, validation gate |
| `AGENTS.md` | Engineering gates, cross-platform rules, commit conventions, no-comment policy |
| `src-app/src/theme/` | Concrete palette values for the 32 bundled themes |
| `src-app/src/ui_primitives.rs`, `src-app/src/settings/components.rs`, `src-app/src/app/constants.rs` | The shared primitives and constants every surface must consume |
| [paneflow.dev/docs](https://paneflow.dev/docs) | User-facing vocabulary (Agents, Workspaces, Settings pages) |

When sources disagree: product intent wins, then a **Canonical** rule here,
then the shared primitives, then any local render code. A visual change that
contradicts this document updates the document in the same pull request.

### 1.3 Status vocabulary

- **Canonical**: approved and ready to reuse.
- **Contextual**: correct only for the named surface.
- **Migration**: shipped, but not a precedent for new work.
- **Proposed**: an approved target that is not implemented.

`MUST` is required. `SHOULD` is the default and needs a documented reason to
diverge. `MAY` is optional.

### 1.4 Reference captures

`assets/images/demo-0.12.png` is the reference capture: Claude Code and fx
in parallel panes, the dock open on a Rust file beside the file tree, and the
Workspaces rail listing one tab per session. A pull request
that changes a surface ships a capture of that surface in the same theme
family, as `AGENTS.md` already requires.

## 2. The Thesis

### 2.1 What Paneflow is on screen

Paneflow is a cockpit for coding agents, not an IDE and not a terminal
emulator with tabs. The dominant idea of the screen is the grid of live pane
cards, each one a real terminal running a real agent. Everything else is
instrumentation around that grid: a rail of workspaces and tabs on the left,
a title bar that is mostly empty, docks that appear only when changes or files
are needed, and a footer row that opens **Settings**.

The code calls this shell the cockpit (`cockpit_chrome_background`,
`cockpit_backdrop_background` in `src-app/src/app/constants.rs`). Keep that
scene in mind when adding a surface: instruments in front, switches on the
rail, a thin canopy frame around it. Nothing on the rail competes with the
instruments.

### 2.2 Lineage

The chrome descends from two products and one platform layer, and the commit
history names them:

| Influence | What Paneflow took from it | Evidence |
| --- | --- | --- |
| Codex app (OpenAI) | The material language of the shell: one slightly brighter translucent highlight for hover and selection, no drop shadows, inline Settings that replace the main panel, the select, toggle, and card primitives, the sectioned sidebar rail | `refactor(ui): unify chrome on the Codex material language`, `feat(settings): shared Codex-style select, toggle, and card primitives`, `feat(settings): embed Codex-style inline settings`, `feat(theme): restore PaneFlow Light with a Codex-style light shell`, changelog 0.5.4 |
| Cursor | The diff dock chrome: file tabs as chips, the toolbar rail skin, the changes sidebar hierarchy, the compact graphite sidebar and pale blue accent of the Cursor preset | `feat(diff-dock): Cursor-style chrome and retire the Agents environment card`, `refactor(diff-dock): give the toolbar chips the sidebar rail skin` |
| T3 Code | The Changes surface of the diff dock: the 540 px dock, the list surface picker, the toolbar, and the geometry, tints and status icons of its diff view, which renders with `@pierre/diffs` | `src-app/src/diff/element.rs`, `src-app/src/app/diff_dock/surface_picker.rs`, `THIRD_PARTY_NOTICES.md` |
| Native window systems | One theme veil over the system blur: the Acrylic system backdrop on Windows 11, GPUI's untinted blur on macOS, the Wayland blur protocols on Linux; client-side decorations with platform caption glyphs | `feat(chrome): native compositor blur backdrop on Linux and macOS`, `feat(window-chrome): native Win11 caption glyphs in light and dark`, `feat(macos): add sidebar material setting` |

Paneflow borrows the reasoning of these products, not their pixels, with one
exception: the Changes surface ports the measurements of T3 Code's diff view
and keeps Paneflow's theme colors for its hues. The
bundled themes share a single palette structure.

### 2.3 Three words

**Quiet.** The shell recedes. Neutrals carry no hue (`feat(theme): make the
shell neutrals hue-free`). The accent appears on links, selected metadata,
focus, one primary action, and nothing larger. Hover and selection are
translucent washes of the text color, not colored fills.

**Continuous.** Rows, cards, and menus use the same continuous corner
approximation (`src-app/src/ui_primitives/squircle.rs`), so a hovered row and
the card around it read as one material. Separators are gone between chips
and tabs. The curve follows the Unpeel reference described in 5.2.
Hover, dim, and sidebar slide are interpolated,
never stepped.

**Native.** The window is client-decorated on every platform with the
platform's own caption glyphs. The sidebar reveals the OS material where one
exists. Fonts for the terminal come from the user's system, with a bundled
Nerd Font as the default.

### 2.4 Operating principles

1. The pane grid is the content. Chrome is a frame and MUST NOT gain weight,
   color, or motion that competes with a running terminal.
2. Depth comes from the surface ramp (`background`, `surface_color`, `chrome_color`, `surface_hover_color`)
   and from inset cards with masked corners. Drop shadows were removed in
   0.5.4 and MUST NOT return on chrome outside the contextual Zed Editor
   Controls menu in 5.4; the other shadows are the client-side window, the
   drag ghost, and the dialog card (`modal_card`) over its scrim. The menus
   and select popups of 4.9 carry a soft shadow, as do the floating
   surfaces of the Classic interface style.
3. One highlight material. Hovered, active, and selected states are alpha
   tints of one color per theme lightness, never a per-component fill.
4. Every rounded surface takes its radius from section 4.4. New radii are not
   introduced.
5. Motion explains state: hover, focus dim, sidebar slide, toast lifecycle.
   Nothing animates for decoration except the startup splash shimmer, the
   update banner shimmer, the star field of the sidebar banner and the update
   pill, and status spinners.
   Any new animation MUST read
   `reduce_motion`; section 4.8 lists which existing ones do.
6. Color carries meaning first: added, modified, deleted, conflict, and
   error keep their hues across themes.
7. Density over decoration. Body text is 12 px, labels are 11 px, micro
   chips are 9 to 10 px. Whitespace is spent on the grid, not on padding.
8. Every surface holds with the native material on and off, in light and
   dark, and at the 800 by 500 minimum window.

## 3. Anatomy

### 3.1 The shell

The Classic interface style lays the window out edge to edge:
three full-height columns separated by 1 px lines, with the headers of the top
panes and the dock tabs in the title band.

```text
┌──────────────┬─────────────────────┬─────────────────────┬───────────────────────────┐
│ ▤ Files Help │ pane tabs  +  tools │ pane tabs  +  tools │ dock tabs  +  ▥ [ _ ☐ × ] │
│ primary      │ terminal            │ terminal            │ diff dock                 │
│ sidebar      │                     │                     │ 540px default             │
│ 240 to 480px ├─────────────────────┤                     │ 360px min                 │
│              │ pane tabs  +  tools │                     │                           │
│ Settings     │ terminal            │                     │                           │
└──────────────┴─────────────────────┴─────────────────────┴───────────────────────────┘
```

In Rounded, the pane grid and diff dock start 6 px below the window's top
edge (`ROUNDED_PANE_TOP`, the 4 px panel inset plus 2 px). The grid fills
the main panel below that line. The 28 px header
sits in a 40 px title row, aligned with the window controls. The controls
sit in a card in the top right corner, with the diff dock toggle on its left
(see 5.1). The header at the window's
right edge, the top-right pane's or the open dock's tab strip, reserves room
for that card, and a pane header in the top row reserves room for the
main menu when the sidebar is hidden. The region table below gives the card geometry.
Section 4.9 lists what Classic changes.

```text
┌ title bar: max(1.75rem, 32px), full width, drag region, caption glyphs ─────────────┐
│ ▤  ≡                        · workspace name                      ▥  [ _  ☐  × ]    │
├──────────────┬───────────────────────────────────────────────────┬───────────────────┤
│ primary      │ main panel: inset card, 4px inset, 10px radius,   │ diff dock         │
│ sidebar      │ corner masks painted in the shell color           │                   │
│ 240 to 480px │ ┌ pane card, 10px radius ───┐ ┌ pane card ─────┐  │                   │
│              │ │ header 40px: title, tools │ │                │  │                   │
│ Workspaces   │ │ terminal, inset 10 / 6    │ │                │  │ 540px default     │
│ folder rows  │ └───────────────────────────┘ └────────────────┘  │ 360px min         │
│ tab rows     │             6px gap, 80px minimum pane            │                   │
│ update banner│                                                   │                   │
│ Settings     │                                                   │                   │
└──────────────┴───────────────────────────────────────────────────┴───────────────────┘
```

| Region | Role | Geometry | Source |
| --- | --- | --- | --- |
| Window | Client-side decorations on every platform | Default 1200 by 800, minimum 800 by 500, corner radius 10, border 1, resize border 10, shadow black 0.4 blurred 5 when floating | `src-app/src/window_state.rs`, `src-app/src/app/constants.rs`, `src-app/src/window_chrome/csd.rs` |
| Title bar | Drag region, the app icon (`icons/paneflow-app-icon.svg`, the Paneflow mark on every platform: an indigo cloud holding a white `>_` prompt, lilac and pale blue at the top deepening through violet and sky blue to indigo at the bottom, a 96 px raster of the portable master, a 16 px glyph centered in a 20 px control) before the main menu while the sidebar shows, the main menu, the sidebar's actions (over a compact sidebar, the main menu alone, centered over the tiles, or after the traffic lights on macOS), workspace name, diff dock toggle, caption controls | Height max(1.75 rem, 32 px); control size 20; edge inset 8; control spacing 12; macOS brand padding 80 for the traffic lights | `src-app/src/window_chrome/title_bar.rs` |
| Primary sidebar | Workspaces rail in Agents, navigation in Settings | The Workspaces rail sits on the left, or on the right when `tab_placement` is `right`, is 240 wide by default and resizes by the edge facing the panes from 44 up to what leaves the main panel 200 px, collapsing below 22, with a detent on the default; the Settings navigation is a fixed 300; slides in 150 ms | `src-app/src/app/sidebar/mod.rs`, `src-app/src/app/sidebar/resize.rs`, `src-app/src/app/render.rs` |
| Tab bar | The tabs of the shown workspace when `tab_placement` is `above` (the default) or `below`: the title bar's leading controls, Show Activity, Command Palette, the workspace button, the tabs, then New tab | Full width, 38 high with 6 px kept on the window side, so tabs are 32 high; tabs are 240 wide and shrink to 80 before the bar scrolls, 4 px apart. The bar looks the same in Rounded and Classic, except its tabs, which follow **Sidebar tabs**. New tab is a 26 by 24 px header button with the hover of the others. Above, it takes the place of the title row: the panes start 4 px under it, and the window controls are 42 high so they end on the panes' top edge (a 1 px divider there in Classic). Below, the panes rise to the window top. The sidebar then opens over the panes on demand | `src-app/src/app/sidebar/tab_strip.rs` |
| Main panel | The inset card that holds the pane grid or a Settings page | Inset 4 on right and bottom, and on the left only when the sidebar is hidden; radius 10; four corner masks painted in the shell color, transparent while a chrome material is active, so no surface inside the panel paints its own square background | `src-app/src/app/render.rs`, `src-app/src/window_chrome/mod.rs` |
| Pane grid | Split tree of panes, one per workspace tab | Each pane is at least 80 px wide and tall. See 5.3 for spacing. | `src-app/src/layout/tree.rs`, `src-app/src/layout/render.rs` |
| File tree | The full width of the dock's Files tab; inside a file tab, below its shared toolbar, to the right of the editor | Beside a file: width 256 by default, resized from 160 to 560 by its left edge (7 px hit area, 1 px visible rule, arrow keys step 16, Home and End jump to the bounds), never leaving less than 256 for the editor and staying at 160 when the dock cannot hold both; remembered in `window-state.json` as `files_tree_width` | `src-app/src/app/files_sidebar/mod.rs`, `src-app/src/app/files_sidebar/integration.rs` |
| Diff dock | Side dock attached to a tab, holding the branch diff and editable file tabs | Width 540 default, 360 minimum, 1400 maximum, clamped to the room the panel has once the pane grid keeps a minimum pane (80), so it drops below 360 only when the panel cannot hold both with the sidebar at its minimum; no cap on file tabs | `src-app/src/app/diff_dock/model.rs` |
| Footer | Filter, usage, and New session, with banners above | Persistent primary navigation | `src-app/src/app/sidebar_actions_menu.rs` |

### 3.2 Modes

Paneflow has one mode and one takeover surface.

| Mode | Sidebar | Main panel | Entry |
| --- | --- | --- | --- |
| Agents | Workspaces: folder rows, tab rows with branch, diffstat, and agent icon stack | Pane grid | Default |
| Settings | Back to the app, search field, three nav groups | One page at a time, centered column, 26 px heading | Main menu |

Settings is not a window. It replaces the main panel and reuses the sidebar
width for its navigation, so the shell never changes shape. The title bar
hides the workspace name while Settings is open.

### 3.3 Overlays

| Overlay | Placement | Shell | Source |
| --- | --- | --- | --- |
| Pane palette | Fills an empty tab, titled `New pane` | A centered 260 px column on the terminal background within the pane frame: 13 px Semibold title, an optional branch row 28 tall, preset rows 34 tall with a 14 px agent mark, gap 2, list capped at 420 tall, inline error at 11 px | `src-app/src/app/pane_palette.rs` |
| Diff dock surface picker | Fills a fresh dock | A centered list 320 wide at most, padding 24: a 13 px Semibold title 12 above three 32 px rows, row gap 2, a 16 px muted icon, content gap 10, the keycap of the row's digit at the right | `src-app/src/app/diff_dock/surface_picker.rs` |
| Menus and selects | Deferred, anchored under the trigger | Radius 6, list padding 4, item height 26: the menu contract of 5.6, the same in every interface style | `src-app/src/ui_primitives/action_menu.rs`, `src-app/src/settings/components.rs` |
| Tooltip | After 500 ms of hover, 4 px under the trigger and centered on it, flipped above when the window has no room below, held 4 px inside the window | Radius 4 on `tooltip_background_color` with a 1 px `tooltip_border_color` edge, 6 px horizontal and 2 px vertical inset, Geist 12 px on a 16 px line in `tooltip_text_color`, wrapping past 480 px, a shadow of 4 px blur and 2 px spread in black at 0.05; no fade | `src-app/src/ui_primitives.rs` |
| Tab card | Beside a hovered tab, 4 px away and centered on it: right of a left sidebar row, left of a right sidebar row, under a tab of the bar above, over a tab of the bar below; held 4 px inside the window | At most 280 wide, 0.6 of the window, and what a sidebar tab leaves less 24; radius 11 on `tooltip_background_color` with a 1 px `tooltip_border_color` edge and the toast shadow. The title at 13 px Medium on three lines at most, its directory in `tooltip_alt_text_color`, then the branch and pull request of a tab with its own checkout at 11 px. Under it, up to 8 panes and `+N more`, shown when the tab holds several panes or one that reports a status: a 20 by 16 agent badge, the name at 12 px, the status at 11 px Medium after its 6 px dot (the sidebar loader while working), the message on two lines at most and the directory cut from its start. A status keeps its hue and moves in lightness until it reaches 4.5:1 on the card. A pane row is padded 7 by 5 with radius 5, filled with `tooltip_text_color` at 0.06 under the pointer and 0.12 when pressed; a click selects the tab and focuses that pane | `src-app/src/app/sidebar/tab_hover_card.rs` |
| Terminal find bar | Top right of the pane, 10 px from its top and 16 px from its sides | Squircle 8 on `surface_color` with a 1 px `divider_color`, 320 by 36, shadow 4 down and 12 blur in black at 0.5, padding 12 left and 6 right, gap 4: a 13 px search glyph, the field with its caret trail, the count at 12 px (`3/12`, newest first, `0/0` without a match), a 1 by 18 divider, then previous, next and close as 24 px icon buttons with a tooltip; the arrows drop to 0.45 without a match. One bar for the window: it moves to the terminal you focus and keeps its text once closed. While the field holds text, black at 0.25 covers the terminal except the matches, under the cursor. The current match is a `#f5d161` fill with `#141414` text, the others a 1 px `#f5d161` outline of radius 2 | `src-app/src/terminal/find_bar.rs` |
| File finder | `secondary-p` outside a terminal or a text field, docked like the command palette | The compact panel of 5.7 at 560 wide, with the keys and completion of the command palette: the search field, then up to 200 files with a 13 px language icon, each path elided from its start so the file name stays visible, the list never running past the window's bottom edge, or one muted 28 px status row (`No matching files.`, `Indexing files…`, `Showing the first 100,000 files.`); an empty query lists the files of this workspace opened from the dock, by frecency | `src-app/src/app/file_finder.rs` |
| Path picker | Anchored to the terminal cursor: under it, or above it with the field last when the space below cannot hold ten rows | Its own 300 px panel of 5.7, ten rows before the list scrolls, with the field text at the cursor's column | `src-app/src/terminal/path_picker/` |
| Toast | Bottom right, 18 px from the right and 20 px above the bottom, clear of the clone bubble | Minimum width 220, wrapping message and optional trailing actions. Rounded uses the selected sidebar tab surface. Classic uses the menu surface. Both follow Glass. | `src-app/src/app/notifications.rs` |
| Key mode badge | Bottom center of the window, 18 px inset, while a key mode is active or a key sequence waits for its next key | A 28 px capsule on `surface_hover_color`, padding 12, gap 6, 12 px text: `Mode` in `text_muted_color` before the mode's name in Medium, `resize`. Several active modes read `jump / resize`, the last entered at the end. A sequence shows the keys pressed so far and an ellipsis, `Ctrl+B …`, after the mode and a colon when both apply. It takes no click, does not animate, and leaves with the mode or the sequence | `render_key_mode_badge` in `src-app/src/app/key_modes.rs` |
| Pane banner | Bottom right of its pane, 16 px inset, 340 wide at most | The Settings dialog surface (`kit::floating_card`): opaque `ink.dialog`, 1 px `dialog_edge`, shadow 6 down and 20 blur, radius 12, padding 16. A 13 px Medium headline on two lines at most, an optional 12 px secondary line truncated from its start (the directory of a resume offer), then 14 below, the actions aligned to the end with gap 8: 28 px pill buttons, the secondary action first and the primary last in `#339cff` under a white label (`kit::Tone::Accent`). Shared by program resume offers, conversation offers and write requests; a write request keeps Deny and Allow both secondary | `src-app/src/terminal/view/conversation.rs`, `src-app/src/terminal/view/program_resume_banner.rs` |
| Worktree removal dialog | Centered | The card of the unsaved files dialog: squircle at `PANE_CARD_RADIUS`, 460 wide, padding 20 over a 0.55 black scrim, the blocking workspaces, tabs and sessions on `surface_hover_color` at 0.5 on radius 8, one kind word per row at 10 px muted, then `Cancel` and a destructive `Remove` | `src-app/src/app/worktree_remove.rs` |
| Quit dialog | Centered | The card of the unsaved files dialog at `PANE_CARD_RADIUS`, 460 wide: the question with the session and agent counts (detached terminals are counted and named as such), one muted line of consequence, the `Remember my choice` toggle row on `surface_hover_color` at 0.5 on radius 8 (after a failed stop, a muted 11 px `Show details` trigger with a 12 px chevron instead, collapsed by default, that unfolds a `menu_panel` of the raw host errors, one per line in Geist Mono 11, scrolling past 160 px), then a footer whose alternative destructive action (`destructive_button`) sits alone on the leading edge, apart from `Cancel` and the default action on the trailing edge. The default action is the one Enter runs: a solid `switch_blue` button, or `Cancel` when every other choice ends sessions. When the setting is to stop everything and the window has not reached a server that is starting, the same card shows the server's step and says programs keep running, with only `Cancel` and `Quit anyway`. Tab, Shift-Tab, left and right move a 1 px `outline_color` ring at 0.35, drawn 3 px outside the control with a concentric radius, across the toggle row or the details trigger and the buttons; Enter or Space runs the ringed control and Escape cancels | `src-app/src/app/quit_dialog.rs` |
| Layout notice dialog | Centered | The card of the unsaved files dialog at `PANE_CARD_RADIUS`, 520 wide: what happened to the saved layout, then a `menu_panel` with the file and its whole folder in Geist Mono 12, wrapped and never cut, beside a 48 px muted label column. The programs left without a tab follow in the band of the confirmation dialogs, running ones first, twins on one row, scrolling past 200 px, then the muted line that says how cleanup resumes. `Copy path` and `Reveal in File Explorer` (or Finder, or File Manager) stay beside a solid `Close` in `switch_blue`. Escape and Enter close, a second notice waits for the first, and focus returns to where it was | `src-app/src/app/set_aside_dialog.rs` |
| System Info dialog | Centered | The card of the unsaved files dialog at squircle 20, 560 wide, padding 20: a 44 px app icon beside a 16 px Semibold title and the build line at 11 px muted, then one 11 px muted eyebrow and one `menu_panel` per report section (`System`, `Rendering`) whose rows set a 116 px muted label column beside the value in Geist Mono 12, then the privacy line at 11 px muted, `Close`, and a solid `Copy` button in the toggle blue `#339cff` with a white label (`solid_button`). Escape closes, Enter copies, and focus returns to where it was | `src-app/src/app/system_info_dialog.rs` |
| About dialog | Centered | Opened by the app icon at the top left of the title bar, the main menu, the command palette and the macOS app menu. A compact card at squircle 8 (`PANE_RADIUS`), 320 wide: an 80 px box holding the full-color app icon (`icons/paneflow-app-icon-large.svg`, the Paneflow mark about 64 px), `Paneflow` at 16 px Semibold, `Version <version>` and `Built on <Month D, YYYY>` at 13 px muted, `Copyright <year> Arthur Jean` 16 px below, and a centered update button that follows the update state the title bar pill shows (`about_update_button`): `Check for Updates` before any check or after a failed one, `Checking…`, `Up to Date` once the last check found nothing, `Try Again` after a failed manual check, `Update to <version>` in blue (`#1a6ff6`) when an update is available (it starts the same install as the pill), `Downloading…` and `Installing…`, `Restart to Update` in blue, `Retry Update`, and `Update via rpm-ostree` or `Update via Package Manager` for a system install. A state with nothing to do draws the button disabled: `surface_hover_color` at 0.5, muted ink at 0.7, no hover. A 24 px close button with a 12 px glyph sits 12 px from the top right corner. The build date comes from `build.rs` (`PANEFLOW_BUILD_DATE`, `SOURCE_DATE_EPOCH` when set, otherwise the day the build script last ran, so an incremental debug build can show an older day). Escape, Enter and a click outside the card close it, and focus returns to where it was. Like every dialog on `modal_backdrop`, the 0.55 black scrim occludes the window: nothing behind it takes a hover, a click or a selection, and the click that closes it reaches nothing else | `src-app/src/app/about_dialog.rs` |

## 4. Foundations

### 4.1 Color architecture

Color resolves in two layers.

1. **Palette**: one flat `ColorPalette` per theme variant, whose roles carry
   the palette keys (`surface_color`, `divider_color`,
   `overlay_tint_color`, `tooltip_background_color`, and the rest of 4.2),
   plus derived roles (diff colors, title bar, cards, the
   syntax palette of the diff and the editor). The terminal and the chrome read
   the same struct: there is no separate terminal theme and no derived UI
   palette. `src-app/src/theme/model.rs`, values in
   `src-app/src/theme/builtin.rs`.
2. **Local tints**: alpha washes computed at render time from a role, listed
   in 4.3. A fill tint (hover, pressed, selected row, well) starts from
   `overlay_tint_color`; an ink tint (secondary text, hairline) starts from
   `text_color`.

Components MUST read the palette through `crate::theme::active_palette()`. A
hex literal in render code is allowed only for the fixed values in 4.3 or
inside `theme/builtin.rs`.

### 4.2 Semantic roles

Tidepool is the built-in dark default. Default Light is the built-in light default.

| Role | Use | Tidepool | Default Light |
| --- | --- | --- | --- |
| `background` | Terminal and panel background, the work surface; the Settings page paints `settings_page_color` instead, which is `background` in dark and `card_color` blended 5% toward `text_color` in light; under Blended it takes the terminal card color of the table in section 7 | `#14181a` | `#fafafa` |
| `foreground` | Terminal default text | `#c8d3d3` | `#1f2328` |
| `cursor`, `cursor_text` | Terminal cursor and the glyph drawn under a block cursor | `#7fd8c4`, `#14181a` | `#1f2328`, `#fafafa` |
| `terminal_selection_background` | Terminal selection; its foreground is recomputed, never set | `#23393c` | `#b6d5fb` |
| `surface_color` | Cards inside a panel, menu surfaces, the title bar of Default | `#111516` | `#e6e6e9` |
| `surface_hover_color` | Pills, search fields, resting control fill | `#191d1f` | `#d7d7dc` |
| `divider_color` | Hairlines, card outlines, pane card border | `#42484a` | black at 0.2 |
| `text_color` | Primary text, icons on hover | `#c8d3d3` | `#111318` |
| `text_muted_color` | Secondary text, icons at rest, eyebrows | `#949d9e` | `#464a52` |
| `overlay_tint_color` | The color every hover, pressed and selected fill tints at an alpha | `#c8d3d3` | `#000000` |
| `scrollbar_bar_color`, `scrollbar_active_color` | Scrollbar thumb at rest, and while hovered or dragged; the track is the thumb at 0.10 | `#42484a`, `#4e5556` | `#a9abb0`, `#6a6d74` |
| `tooltip_background_color`, `tooltip_border_color`, `tooltip_text_color`, `tooltip_alt_text_color` | Tooltip fill, edge, label and secondary label | `#222628`, `#42484a`, `#c8d3d3`, `#949d9e` | `#ffffff`, `#a9abb0`, `#111318`, `#50545c` |
| `accent_color` | Links, selected metadata, the one primary action | `#7fd8c4` | `#0969da` |
| `danger_color` | Failed agent state, destructive text | `#ff6963` | `#db262e` |
| `outline_color` | Keyboard focus rings, drawn at 0.35 | `#2f6feb` | `#2f6feb` |
| `highlight_color` | Search matches of the editor | `#ffd60a` at 0.45 | `#ffd60a` at 0.45 |
| `selection_background`, `selection_foreground` | The clone bubble's primary action | `#1b3fa2`, `#ffffff` | `#1b3fa2`, `#ffffff` |
| `colors[0..16]` | The sixteen ANSI colors | `#1f2527`, `#de7b73`, `#7cbfa0`, `#d2b071`, `#729fc0`, `#a68fc0`, `#66c2b5`, `#a9b7b7`, `#8d9b9d`, `#ea948d`, `#97d5b7`, `#e3c78e`, `#8fb8d4`, `#bcaad4`, `#86d9cc`, `#e5eded` | `#24292f` `#cf222e` `#116329` `#9d5c00` `#0969da` `#8250df` `#1b7c83` `#6e7781`, bright `#57606a` `#a40e26` `#1a7f37` `#a86a00` `#1f6feb` `#9a5cf0` `#2b8a99` `#8c959f` |
| `title_bar_color`, `title_bar_inactive_color` | Window chrome; Default paints it with `surface_color` | `#111516` | `#e6e6e9` |
| `card_color` | Modal cards; a Settings card (`kit::group`) paints white at 0.031 in dark and 0.4 in light inside a `text_color` edge at 0.04 (0.09 in light) instead | `#222628` | `#ffffff` |
| `chrome_color` | Popups and floating chrome | `#222628` | `#ffffff` |
| `added_color`, `modified_color`, `deleted_color`, `conflict_color` | Diffstat, status letters, change bars, attention border | `#7cbfa0`, `#d2b071`, `#de7b73`, `#d99672` | `#1a7f37`, `#9d5c00`, `#cf222e`, `#bc4c00` |
| `added_background_color`, `deleted_background_color` | Row washes in the diff for a theme that sets `own_diff_washes`; every other theme washes rows with the change color at 0.07 over `background` | added, deleted at 0.12 | `#2da44e`, `#cf222e` at 0.16 |
| `added_word_color`, `deleted_word_color` | Word washes inside a changed diff row for a theme that sets `own_diff_washes` | added, deleted at 0.40 | `#2da44e`, `#cf222e` at 0.40 |

The other 30 themes in `src-app/src/theme/catalog.rs` include 8 light and
22 dark palettes, listed alphabetically. They share four UI colors with the default palettes
(`outline_color`, `highlight_color`, `selection_background`,
`selection_foreground`). Additional roles are derived from the
file: the title bar paints `surface_color` and cards and chrome paint
`tooltip_background_color`, as Default does; `link_color` is the accent;
`added_color`, `modified_color` and `deleted_color` are its ANSI green, yellow
and red, `conflict_color` their red and yellow mixed in OKLab; every theme sets
`own_diff_washes`, at 0.12 (0.16 in light) for rows and 0.40 for words; and the
syntax palette is drawn from the sixteen ANSI colors, with variables,
namespaces and punctuation on `text_color`.

The source palettes do not all meet the APCA floors the theme tests hold (Lc 60
for text, 45 for muted text, accents, status colors and ANSI colors on the
background): muted text on most dark themes reads at Lc 31 to 37. Each color
that falls short is moved in OKLab lightness only, at the same hue and chroma,
just far enough to clear its floor, so the theme keeps its look (94 values
across the 31 themes: `text_muted_color` in 23, 63 ANSI colors, mostly bright
black and, on light themes, white, 4 accents, one `text_color`, one
`tooltip_text_color` and one `danger_color`). A dark theme whose ANSI black
sits a hair above its background is pulled onto it instead, so it stays the
background endpoint the contrast table exempts. The two Pewter themes
also lower their word wash (0.35 and 0.30) so the changed word stays legible.
Pewter Light, a theme of greys, also darkens its green, blue and cyan
from `#8e8e8e` to `#858585`, so the 256-color cube built from them keeps
indexed text above Lc 45. On five light themes one cube red (index 124) still
reads at Lc 42 to 43 before the render-time contrast correction, the single
exception the corpus test allows.

A config that names a retired theme (`Vercel`, `Claude`, `Cursor`, `Tailwind`,
`Paneflow`, `One Dark`, alone or with `Dark` or `Light`) opens the Default of
the appearance its name gives, dark when it gives none.

Diff colors on a dark theme fall back to Paneflow's canonical green and red
with opaque row washes unless the theme sets `own_diff_washes`; every bundled
theme does. Status hues are functional and MUST NOT be recolored to match a
brand when doing so weakens the meaning.

The terminal selection foreground is never hand-tuned: it is recomputed at
theme load until it clears APCA Lc 45 against the selection background.

### 4.3 Tints and fixed values

| Tint | Dark | Light | Where |
| --- | --- | --- | --- |
| Pane tab active | `overlay_tint_color` at 0.16 | same | `sidebar_tab_active_background` |
| Sidebar row hover and active, Classic pane tab hover | `surface_hover_color` over an opaque backdrop, `overlay_tint_color` at 0.10 over a blended one. An active agent row keeps its fill on hover | same | `sidebar_row_hover_color`, through `sidebar_row_fills` in the sidebar; `sidebar_tab_hover_background` elsewhere |
| Sidebar focused tab | `tooltip_background_color`, opaque, each channel lifted halfway toward twice itself (or toward 1 above 0.5) when its luminance is under 0.21. One fill with no border or shadow | same | `sidebar_focused_tab` |
| Rounded pane tab hover | `text_color` at 0.08 on the tab's own capsule, faded in over 80 ms ease-out cubic, on every tab, active included; the tab's icon gives way to Lucide `move` at 13 px in `text_color` while the pointer rests on it | same | `rounded_tab_hover_fill`, `move_glyph_on_hover` |
| Tab icon card | title bar color blended with the active tint, then darkened 0.10 | darkened 0.05 | `sidebar_tab_icon_card_background` |
| Menu item selected | `overlay_tint_color` at 0.10 | same | `select_item` |
| Menu item hover | `overlay_tint_color` at 0.05 | same | `menu_row` |
| Menu surface | `surface_color` lifted by 0.035 lightness | `chrome_color` | `select_menu_surface` |
| Menu border | `text_color` at 0.12 | same | `menu_surface`, on the surface shape of 4.9 |
| Button hover | `overlay_tint_color` at 0.04, as on New session. On a colored button the tint sits over its resting fill. | same | `button_hover`, `button_hover_on_fill` |
| Settings row tints | hover `text_color` at 0.05, pressed 0.09, well 0.08; never `surface_hover_color`, which several themes paint at the card's own value | hover 0.04, pressed 0.07, well 0.05 | `kit::Ink` |
| Settings text inks | secondary `text_color` at 0.6, tertiary 0.42 | 0.64, 0.45 | `kit::Ink` |
| Hairline | `text_color` at 0.04 | `text_color` at 0.09 | `kit::rule` |
| Unfocused pane dim | Blend cell colors toward the terminal background | same | `unfocused_pane_opacity`, default 0.65 |
| Attention border | `conflict_color` at 0.7 | same | `pane_group.rs` |
| Icon button | A lit button keeps its fill while its menu, mode or toggle is on. The glyph sits on whole pixels. | same | `ui_primitives::icon_button_frame` |

Fixed values that deliberately do not follow the theme. They read as OS
controls or as system semantics rather than as brand, and are **Contextual**
to the surfaces named:

| Value | Where | Why |
| --- | --- | --- |
| `#00bc7d` | Settings switch track when on | Fixed on state of the glass switch |
| `#339cff` | Toggle track when on outside Settings, primary button fill under a white label | Platform toggle blue |
| `#ff453a` | Destructive button | System red, white label |
| `#007aff` | Pane and sidebar drop target, Paneflow terminal cursor | System blue for drag affordances |
| `#5aa6ff`, light `#0550ae` | Filter and settings search match text, `filter_match_color` | Match blue, identical in every theme of an appearance; each value keeps 14 px semibold text at 4.5:1 on the active row tint |
| `#fbbf24`, light `#92400e` | Workspace row and Agents section `Need you` badge | Amber request signal, identical in every theme of an appearance; the light value keeps the 10 px word at 4.5:1 |
| `#83c3ff`, light `#0369a1` | Workspace row and Agents section `Done` badge | Light blue completion signal, identical in every theme of an appearance; the light value keeps the 10 px word at 4.5:1 |
| `#408fff` (`STATUS_DONE_RGBA`, 0.25 0.56 1.0) and `#f27a29` (`STATUS_BLOCKED_RGBA`, 0.95 0.48 0.16) | Tab row icon badge of a Done and of a Blocked tab, and the activity view's `Done` and `Blocked` headings | Fixed status hues, identical in every theme and appearance; Error uses `danger_color` |
| `#1a6ff6` | About dialog update button when a release is known or staged for restart | White label in every theme, with the shared button hover |
| Logo gradient (`icons/brand-gradient.webp`) | Title bar update pill when a release is known or staged for restart | The colors of the app logo, blue to pink to orange, under white dots, glyph and label in every theme |
| `#3553e2` | Sidebar star banner | Solid blue in both themes. White dots fade near the white label to keep the letters clear. |
| `hsl(40 85% 55%)` | Callout warning, plan usage `Warn` level | Severity hue independent of theme |
| `#D97757` | Claude Code logo in the usage capsule, bubble, and Settings card | Brand mark color, identical in every theme |

Plan usage has three levels, set by the used fraction of a window in
`UsageLevel::for_fraction` (`crates/paneflow-agent-config/src/usage/model.rs`):
`Normal` below 0.80 takes `accent_color`, `Warn` from 0.80 takes the callout warning
hue above, and `Critical` from 0.95 takes `danger_color`. `level_color` in
`src-app/src/ui_primitives/ring.rs` maps them for the ring; the
meters of Settings › Agents, Settings › Usage and the usage bubble map them
through `kit::MeterTone::of` instead (`Normal` in the switch blue, `Warn` and
`Critical` in the kit warning and danger inks). A level color only ever comes from a
reported window: an account without a snapshot, billed through an API key, or
reporting no limits draws the bare track and never tints the capsule.

### 4.4 Geometry

| Element | Radius | Corner | Border |
| --- | --- | --- | --- |
| Window | 10 | round | 1 px `divider_color` on free edges |
| Main panel | 10 | round, masked | none |
| Tiled panes and the right diff dock | 10 in Rounded (`PANEL_CORNER_RADIUS`) | Circular corners in Rounded, shared straight edges in Classic | Attention outlines the whole pane. |
| Floating panes | 8 (`PANE_RADIUS`) | squircle | 1 px border |
| Empty state and onboarding | 8 (`PANE_RADIUS`) in Rounded, 0 in Classic | squircle | none |
| System Info dialog | 20 | squircle | 1 px `divider_color` at 0.6 |
| Toast | full in Rounded, 12 in Classic | circular | Glass rim when enabled. Otherwise only Classic has a 1 px edge. |
| Key mode badge | 14 | squircle, a capsule at 28 px | none |
| About dialog | 8 (`PANE_RADIUS`) | squircle | 1 px `divider_color` at 0.6 |
| Settings card | 12 | circular, the surface contract of 4.9 | none |
| Pane palette ground | Matches its pane | Matches its pane | Tiled palettes follow the pane outline. |
| Menu, select popup | 6 | circular, the menu contract of 5.6 in every style | 1 px `text_color` at 0.12 and the menu shadow |
| Menu row, select option | 4 | circular, inside 4 px of padding | none |
| Usage bubble | 14 | circular, the surface contract of 4.9 | 1 px `text_color` at 0.12 and the surface shadow |
| Primary sidebar workspace rows | 9 in Rounded, 8 in Classic | the fill and keyboard focus ring follow the Settings navigation corners | adjacent selections share a straight edge |
| Primary sidebar tabs | Classic uses the 14 px design radius of **Star on GitHub** | Rounded uses capsules in Projects and Agents and 16 px corners in Activity | Hover, selection, and Glass follow the same contour |
| Tab bar tabs | As the primary sidebar tabs | **Sidebar tabs** picks Classic, Rounded, or the interface style | The fill, hover, Glass, and 20 px close button are drawn by the sidebar's own builders (`sidebar_tab_surface`, `sidebar_tab_fill`, `sidebar_glyph_button`); the close button sits 6 px from the top, right, and bottom |
| Primary sidebar header controls | 7 | continuous corner approximation | no border |
| Button hover, except window controls | 8, capped at half the shorter side | continuous corners in Classic and Rounded | New session centers a 28 px fill inside a 36 px target. The inset shrinks from 4 px to zero as the shorter side shrinks from 36 to 28 px. Smaller buttons use the full target. |
| Workspace heading buttons (new tab, fold) | 4 | round | 22 px ghost, `overlay_tint_color` at 0.20 pressed, glyph 13.33 px at 0.7 opacity. The new tab button appears at the right edge on heading hover. When the workspace has tabs, the fold chevron appears to its left in either fold state. Their slots keep the title in place. |
| Primary sidebar filter | 8 | continuous corner approximation | 36 px target, 28 px fill, 16 px glyph |
| Primary sidebar usage capsule | 8 | continuous corner approximation | 36 px target, 28 px fill, wider when it shows a percentage |
| Usage ring | full | stroked circle, round caps | 14 px diameter, 2 px stroke, track in `text_color` at 0.13 |
| Primary sidebar inline hover actions | 8 | continuous corner approximation | no border |
| Sidebar row glyphs revealed on hover (tab close) | 8 | a 20 px target around the 11 px glyph, with the shared button hover, 6 px from the row's top, bottom and trailing edge; with no lane slot the glyph keeps 3.5 px (`SIDEBAR_GLYPH_EDGE_SPACE`) after it for that inset | no border |
| Tab icon cards, shared row skin, secondary button, title bar update pill, sidebar update banner | 14 | squircle | tab icon card, 1 px `divider_color` |
| Tooltip | 4 | round | 1 px `tooltip_border_color` |
| Tab card | 11: the 5 of its rows, 5 of padding and the 1 px edge | round | 1 px `tooltip_border_color` |
| Theme tile | 16 | squircle in both interface styles | 1 px `divider_color` of the active theme; when selected, a 3 px `accent_color` ring of the active theme around it, 2 px off, concentric at 21 |
| App icon card | 16 | squircle in both interface styles | the plate and selection ring of the theme tile, 88 by 64, filled `text_color` at 0.035 |
| Filter field, settings control, select trigger, title bar menu trigger | 8 | round | none |
| Drop overlay, drop placeholder | 8 | round | drop overlay 2 px blue |
| Sidebar update banner `Retry` | 24 tall, concentric with the host: 7 in the sidebar banner | squircle | none |
| Toolbar pill, sidebar branch chip, branch prompt field | 6 | round | none |
| Icon button frame at rest | 5, through the interface style’s corner scale | round | `icon_button_frame`, `icon_button_radius` |
| Scrollbar thumb, header chip, filter clear | 3 | round | none |

Squircle means `squircle_fill` and `squircle_border` from
`src-app/src/ui_primitives/squircle.rs`, applied through `squircle_skin`,
or `menu_surface`. Plain `rounded()` is for
small circular controls and the explicitly round surfaces in the table.

A squircle is built where it paints. Each fill, border and stroke is
traced at its final bounds inside its element's paint and handed to
`paint_path` on every frame; nothing keeps or moves a built shape, because
GPUI `703b5ac3` makes `Path` opaque and bins it into tiles on every paint
(`gpui/src/path_builder.rs`). Under an opaque border the fill stops half a
border width inside the outer edge, so no fill edge coincides with a border
edge; under a translucent border it reaches the outer edge, so the border
composites over the fill across its whole width (`fill_depth_under_border`).

This table is the Rounded interface style, and its radii are the design
radii every call site passes. The surface shape and the Classic style of 4.9
resolve the same design radii to their own scales inside the squircle
primitives, so a
call site never branches on the style to pick a radius.

### 4.5 Spacing and sizes

| Measure | Value |
| --- | --- |
| Panel inset | 4 |
| Pane divider | Classic uses a 1 px line. Rounded leaves a 6 px gap. The grab area spans at least 7 px. |
| Pane content inset | 10 horizontal, 6 vertical |
| Pane header | One surface tab and action row at the pane header or title band height; the new tab button and the actions are 26 by 24 px header buttons with 13 px glyphs, and the actions touch. The first tab sits `unified_tab_bar_inset` from the card's edge: 3 px in Rounded, as far as from the header's top and bottom, 6 px in Classic, where the 40 px header also leaves 6 px above and below its 28 px tabs. The last action ends the same distance from the opposite edge, and so does the dock's last button. When the title bar's trailing controls sit at the end of the top right header (under the window controls card in Rounded, inline in Classic), the actions (split right, split down, pop out, maximize, close) keep their 26 px rhythm (26 by 24 px header buttons that touch, with 13 px glyphs, one pixel under the sidebar header's so the row stays lighter than the tabs beside it) up to the dock toggle. The anchor is the left edge of the first trailing control (`trailing_controls_left`: the trailing origin, plus the card's 8 px gap when the card is shown), and the inset is measured from the bar's right edge (`actions_trailing_inset`, less the header's own end padding, `unified_tab_bar_inset`) |
| Pane tab bar | 26 chips plus 6 below, 32 total; gap 3; 8 tabs maximum. A labelled tab keeps at least 96; when the bar cannot hold that tab beside its controls, the pane actions (split and pop-out, with their divider) go first, then the new tab button, and below 96 the tab shows only its icon in a 44 wide chip with no label and no close slot; the pane menu and the shortcuts keep every action. When the strip changes width it scrolls the active tab back into view, in the pane and in the dock. |
| Diff dock tab bar | The pane header's height (`pane_header_height`: 28 in Rounded, 40 in Classic), so its tabs and its 28 px buttons share the pane tabs' line. When the window controls card covers its end, its actions keep their 31 px rhythm up to the title bar's dock toggle: the last one sits one 28 px action and one 3 px gap from the toggle's center (`actions_trailing_inset`, from the bar's measured right edge). The toolbar under it, the Changes toolbar or a file header, drops by the depth the card hangs below the bar (`toolbar_clearance`: the title row's height minus the bar's measured bottom, 6 px in Rounded), so it starts where the card ends. No divider runs under it, and its first tab sits `unified_tab_bar_inset` from the card's edge, like a pane's; the pane header chips (`unified_tab_chip`, `tab_close_button`, the terminal `tab_badge`); an open file leads with its file icon, a terminal with its badge, and Changes and Files with the `git-changes` and `files` tiles of the paneflow.dev icon library (`tile_tab_badge`: the 24x20 card in Classic, the 18 px round badge in Rounded); sized to the label between 64 and 208 instead of the pane's fixed 208; 32 tall, radius from the dock card frame; the strip scrolls with edge fades and the new tab button sits at the right beside the maximize action, with no close button since the title bar toggle closes the dock; a 1 px bottom divider, dropped while Changes is the active tab so its toolbar sits under the strip without a line; in Classic the strip sits in the title band at the title bar height with no divider (4.9) |
| Sidebar row | margin 8, padding 10 leading, 8 trailing, 6 vertical, minimum height 32, content gap 3, icon-to-title gap 6, title 13.33 px, line height 20, spacing 2 between tabs, workspace radius 9 in Rounded and 8 in Classic, tab shapes in 4.9 |
| Session heading | 24 tall for the first workspace, 30 for the others, padding 8 leading, no fill; title 12 px medium in `text_muted_color` (`text_color` when selected), branch and diffstat after it; buttons 22 px with a 2 px gap |
| Sidebar header actions | 9 px from the sidebar edge, as many 26 px slots as fit after the title bar's leading controls (at least 64 px), none in the compact layout. The main menu lists the ones that do not fit, or all of them while the sidebar is compact or hidden: Show Activity (which opens the sidebar in full), Command Palette, a Switch Space submenu and Customize Sidebar…, which opens its menu in place of the main one |
| Compact sidebar | below 120 px wide: margin 6 and 8 above the first tile, so the 44 px minimum holds square tiles; tabs are 32 px icon tiles with the tab icon (or a 16 px terminal glyph) centered and the title in the tab card, and a working tab pulses a `status_working_color` dot (1.4 s, 0.35 to 1); folding does not apply, so a folded workspace shows its tabs too, and an empty one a tile with its name; a 13 px divider stands between two workspaces only, a 1 px `divider_color` line inset 6 with the name in a tooltip, which a click or the arrow keys skip; once a remote host is saved, a divider stands above every workspace and its tooltip reads `host · workspace`; the title row keeps only the main menu; no header actions, no Agents or activity rows, no filter, no banner; the empty state, a failed worker, a wait for the server (a 16 px `clock` glyph in `text_muted_color` with the step in its tooltip, not a control) and remote workspaces are tiles as well; the footer stacks the usage capsule above New session |
| Host header | 32 px tall, 4 px side padding, gap 6, 4 px above the first header and 12 px above the others. Medium 40/3 px label and icon, the icon centered in 20 px, in `text_color` at 0.7 opacity, or 0.35 once the user disconnected the host. While Paneflow connects, the icon pulses like a working tab. After a failure, a 44/3 px `triangle-alert` in `host_warning_color` replaces it: its tooltip, 280 px wide at most, gives the reason, and a click retries. The compact sidebar shows only the icon, centered in a 28 px row, in `text_muted_color`. Seven icons, `globe` by default (`HOST_ICONS` in `app/remote_hosts.rs`). `This Computer` has a header too, only while at least one remote host is saved, with the `laptop` icon when the computer has a battery and `monitor` otherwise. Hovering a header shows two 22 px heading buttons: plus at 0.5 opacity, which opens a session there and is absent while the host is not connected, then the chevron at 0.7. A click on the header or the chevron folds the sessions in 150 ms, ease-out cubic; showing a session unfolds its host. `Install` stands before the buttons, always visible, only when Paneflow is missing on the host. A right-click opens the host menu, in the compact sidebar too. `Edit Host` is a 440 px dialog with Host URL, Name, and Icon |
| Remote workspace | The same heading, tab rows, tiles, tab card, rename field, and loader as a local workspace (`sidebar/remote_rows.rs`). Listening ports follow the title in `text_muted_color`. Each window keeps its own folds, in `window-state.json`. A click on the heading shows the workspace, then folds it. Tabs and headings are dragged with the same motion (`sidebar/drag_row.rs`), among the workspaces of their own host only. A dropped row stays in place until the server answers. A right-click opens the row menu, which also has `Move Tab Up` and `Move Tab Down`. `Close Other Workspaces` asks first, with the count and the computer in one line and no list. `Copy Workspace Link`, in the menu of local workspaces too, answers with a toast; a link that opens nothing within 10 seconds says why for 8 s (`app/workspace_links.rs`). While the host is not connected, the rows stay and an action answers with a toast. The workspace opens in the normal window (`layout_bridge/remote_grid.rs`): same pane grid, headers, floating windows, and tab bar, where the workspace button names the host. The files sidebar, the dock, and the commands that open a local folder answer `Available for workspaces on this machine.` |
| Port forwards | Two command palette pages (`app/port_forwards.rs`), with the `link-square-02` icon on every row. `Forward port…`, in a remote workspace only: what was typed comes first, as `Forward host:port`, or as the forward that already runs for it, then the host's forwards, newest first. A forward is titled `localhost:port`, or `Forwarding host:port…` while it starts, with `host:port`, or `target via host` for another machine, then `Starting…`, `Reconnecting…`, or its number of connections. Enter opens a running one in the browser. `Close port forward…` lists the forwards of every host, then `Close all port forwards` once there are two. Toasts tell when a forward starts, fails, or closes. A sign-in page asked for by a program of the host (`app/opened_pages.rs`) gets its own forward on the same port: `Forwarding localhost:port for sign-in`, then `The forward closes when the sign-in is over.`, for 8 s. When the port cannot be had, the page still opens and the toast says why. That forward ends 3 s after the program stops listening, and after 15 minutes at most |
| Remote file | Toasts only (`app/remote_files.rs`). `Downloading “name”` appears after 200 ms and stays until the file arrives. `Opened a copy of “name”` holds 2.5 s with `Show in folder`. A failure holds 8 s, with its reason on a second line. A file that could act on this computer reads `“name” was not opened`, with why on a second line and `Open anyway`. Nothing appears once the host is disconnected |
| Quick Look | Modal card of 780 by 560 px, or the window less 48 px (`app/quick_look/`). Header: a 28 px file icon, the name, then the facts joined by `  ·  ` (`2 of 5`, `RS text`, `120 lines`, `800 × 600`, `Remote`, the size). Body: an image never larger than its own size, or text in the code font with line numbers, up to 256 KB. Any other state is one centered line of muted text, with a 220 px bar while a remote file downloads. The two 32 px arrows show when the pointer moves and hide when a key is pressed. `Left` and `Right` turn around the list, `Enter` opens, `Escape` closes |
| Drag out of a Files pane | The system's own drag cursor from the moment the pointer leaves the window (`terminal/drag_out/`). Nothing shows while a remote file is copied after the drop. A failure is a toast, `Couldn't drag: reason`. A file brought back over a pane is copied there by the hosts, like a drag that never left |
| Sidebar server notice | margin 8 with 4 below, the row padding and radius, 11 px text, gap 4. A failure fills with `danger_color` at 0.08 and offers `Retry`. A wait for the server appears only after 3 seconds, on the tab hover fill, with `Waiting for the server` in `text_color` over the current step in `text_muted_color` and no action; while the sidebar is hidden or Settings is open, the same words stand in a toast that stays until the wait ends and gives way to any other toast (`render_worker_notice`, `server_wait.rs`) |
| Sidebar scrollbar | floating thumb 6 wide, radius 2, 4 px from the right edge and from both ends, at least 24 tall, `overlay_tint_color` at 0.25, shown only when the list overflows; the edge fades stay |
| Sidebar tab icon | Up to six overlapping pane cards centered on the row, with a 24 by 20 px front card |
| Sidebar action button | 22, gap 1; folder glyph 15 in a 20 px slot |
| Sidebar footer | Controls are 36 px tall, with 4 px side padding, 6 px below, and 6 px gaps. The filter and New session hover fills line up with the edges of the GitHub banner, 8 px from each side. The filter uses 13 px text, 18 px line height, and 10 px horizontal padding. New session centers a 13.3 px glyph in a 36 px square. |
| Settings row | padding 16 by 12, gap 16, a 32 px lead 12 before the text, control at most 240 wide (`kit::wide_row` uncaps it); section head 8 above its card, sections 32 apart, page text inset 17 |
| Select trigger | padding 10 by 6, width 190 to 260 |
| Menu | list padding 4, no item gap, item height 26, a 28 px search field above the rows of a menu with five items or more, a 9 px divider slot, width fitted to the widest row between 160 and 320 (selects 200 to 280), max height 560 (selects 400) |
| Toggle | track 36 by 22, knob 18 |
| Icon buttons | small 20 outer with 12 icon, medium 24 outer with 13 icon |
| Toolbar pill | height 24, padding 8, gap 5 |
| Filter field | padding 10 by 6, gap 6, 13 px search icon, 16 px clear button with a 10 px glyph |
| Toast, Rounded | Minimum width 220. Padding 18 by 12 without actions. With actions, 18 leading and 8 on the other sides, with 26 px tall capsule buttons. |
| Scrollbar | width 6, gutter 10, minimum thumb 24, inset 2. Terminal panes overlay it: shown on any viewport move, held 1 s, faded out over 200 ms; hovering the gutter or dragging pins it, grows the thumb to the full gutter and reveals the track over 120 ms; `reduce_motion` snaps both |
| Diff | body inset 8 on the sides and bottom, row 20, file header 32 and sticky at the same height, 8 after an expanded file, hunk separator 24 inset 8 with a 32 expand cell, a gap of 2 and radius 6, gutter of 2 characters, the line number (3 digits at least) and 1 character, then a 2 px gap in the background color and 1 character before the code, change bar 4, split divider 2, column header 30, minimum split column 360, revert chip 56 by 16 inset 10 |
| Changes toolbar and tree | toolbar row 28 with 8 below, controls 24, layout segments 20 tall, icons 14; tree 40 % of the dock between 160 and 256 wide, header 28, rows 24 inset 6, indentation 12, icons 14, chevrons 12 |
| Code editor | 12 px mono, caret 2, scrollbar 15, minimum thumb 25; git marker column 6 left of the numbers, bar 4 radius 2 inset 1, deleted dot 8, hover grows 3 to the left; the numbers end 2 px inside a gutter at least 32 wide, and the code starts 16 px past it, room for the comment button as in T3 Code; rows 18 whether a line wraps or not; find bar 440 wide inset 6 from the top right, rows 36, controls 28 |

### 4.6 Typography

| Role | Family | Size and weight | Where |
| --- | --- | --- | --- |
| Interface | Geist, bundled, set on the root element | 12 Normal for body, Medium for titles in rows | Everything that is not a terminal or code |
| Labels | Geist | 11 Normal muted for eyebrows and descriptions, Semibold for `section_eyebrow` | Settings, rails, pills |
| Micro | Geist | 9 to 10 | Header chips, hints |
| Emphasis | Geist | 13 Medium | Row titles that need to outrank body |
| Title | Geist | 14 Semibold | Pane header, empty-state titles, callout titles |
| Page heading | Geist | 26 | Settings page title |
| Dialog title | Geist | 16 | About, System Info |
| Splash | Geist | 34 | Startup wordmark |
| Terminal | User choice among fixed-pitch families; default the bundled JetBrainsMono Nerd Font, with the Mono-suffixed name kept as an alias | 13 pt default, weight, line height, and cell width configurable | Panes |
| Code | `resolve_font_family(None)`, the terminal default | 12 | Editor, theme preview |
| Diff | The code family for lines, line numbers and the header diffstat; Geist for the file path and the hunk separator label | 13 for lines, 12 in the file header, 11 in the hunk separator | Changes tab |

The named constants live in `src-app/src/ui_primitives.rs`: `LABEL_XS` 10,
`LABEL_SM` 11, `BODY` 12, `BODY_EMPHASIS` 13, `TITLE` 14. Use them instead of
`px()` literals for interface text.

Bundled families (`src-app/assets/fonts/`): Geist, Geist Mono, IBM Plex Mono,
IBM Plex Sans, JetBrainsMono Nerd Font, Lilex. The Nerd Font ships in its
non-Mono variant so icon glyphs keep their designed size; the renderer
constrains them to their cells.

Sentence case everywhere, except menu rows and menu headings, which follow
platform menus in Title Case (`Rename Tab…`, `Close Other Tabs`,
`Move to Space`): every major word capitalized, articles, conjunctions and
prepositions lowercase unless they open or close the label. Tooltips, toasts,
accessible descriptions and status sentences in a menu (`This folder is
empty.`) stay in sentence case. Titles truncate with a tooltip past 13 characters
and cap at 24 in the pane header; diff tab labels cap at 22 and file headers
at 64.

### 4.7 Iconography

Interface icons are Lucide (https://lucide.dev) single-color stroke SVGs in
`src-app/assets/icons/`, painted with `text_color` so they follow `text_muted_color` at rest and `text_color` on hover. Agents wear
only the icons of the Paneflow icon library (https://icons.paneflow.dev),
copied byte for byte into `src-app/assets/icons/tiles/`: the square tile in
the Classic pane tab, the sidebar's Agents section and the pane fan, and the
round badge everywhere else, each in a light and a dark variant that follows
the theme. A runtime names its library slug in `[display] icon`.

Lucide draws on a 24-unit grid with 2-unit strokes, so a 14 px icon has
1.17 px strokes. Icons are painted as drawn, through `svg()`, never fitted to
the pixel grid: a stroke rounded down to one sharp pixel reads thinner and
lighter than Lucide on the web, and curves such as the eye's pupil turn square.
The glyph box itself sits on whole device pixels (see the icon button fill).

| Size | Use |
| --- | --- |
| 10 | Filter clear glyph |
| 10.7 | Menu row glyph (Lucide at 8 pt) |
| 11 | Sidebar agent state glyphs (bell, error, pull request) and the Matrix loader |
| 12 | Small icon button, select chevron, drag ghost, menu check mark |
| 13 | Medium icon button, filter search, preset logo |
| 14 | Title bar sidebar and diff dock toggles, editor logos, sidebar footer banners and usage ring |
| 15 | Toast error icon, sidebar folder, sidebar header glyphs |
| 16 | Callout icon, diff dock tab icon, diff file header chevron, status icon and rename arrow, hunk separator icon, sidebar filter |
| 18 | Empty-state glyph |

File type icons come from `src-app/src/file_icons.rs`, which resolves a file
name to one of 79 tokens: the exact lowercase name, then Paneflow's and T3
Code's extensions from the longest compound one (`test.ts` before `ts`), then
the built-in names, then the built-in extensions, then `default`. Each token
has a 16 px SVG under `icons/files/light/` and `icons/files/dark/` with its
colors baked in, and a row takes the folder of its theme (a `background` lighter
than 0.5 takes `light`). The tree, the dock tabs, the Changes tree and the file
finder share that resolver. Folders keep their chevrons
and never get an icon. `scripts/generate-file-icons.ts` regenerates both
folders and the tables from a T3 Code checkout.

The usage ring (`ring` in
`src-app/src/ui_primitives/ring.rs`) is the one gauge glyph of the app: a track
plus a value arc with round caps, drawn from twelve o'clock clockwise with
`PathBuilder::stroke`. A value of 0 shows the track alone, 1.0 closes the
circle, and anything outside [0, 1] is clamped. It has no motion, so reduced motion
changes nothing. It sits in the sidebar capsule at 14 px.

### 4.8 Motion

| Motion | Duration | Easing | Notes |
| --- | --- | --- | --- |
| Button hover | 120 ms, scaled by the distance left to travel | ease-out quint | `animated_hover_element` fades the fill in and out, retargets mid-flight and suppresses hover while dragging. Press feedback and menu highlights stay instant. |
| Toggle switch | 180 ms, scaled by the distance left to travel | ease-out quint | `animated_toggle`: the knob slides and the track crossfades between off and `switch_blue`; retargets mid-flight, and a switch seen for the first time rests |
| Settings switch | Thumb: critically damped spring, stiffness 686; track: 180 ms | spring; ease-out quint | `kit::switch`: the thumb's position, size and glass share one spring that keeps its speed when retargeted; Reduce motion applies every state at once |
| Pane header buttons | 120 ms | ease-out quint | Tint of the action buttons and the close glyph; the close slot itself toggles with the header hover |
| Unfocused pane dim | 130 ms, scaled by distance | ease-out quint | Overlay of the terminal background |
| Primary sidebar slide | 150 ms | cubic ease-out | The panel inset follows the width. Double-clicking the resize handle glides the width back to the default on the same curve |
| Star field (sidebar banner, update pill) | 350 ms fade after 150 ms, 2.9, 2.2 and 1.7 s per direction | ease-in-out | Three layers of six dots drift vertically between -3 and 3 px. Reduce Motion shows a still field immediately. |
| Resize edge nudge | 220 ms | smoothstep out over the first 32 %, smoothstep home over the rest | `resize_edge`: a drag that reaches the floor or the ceiling of a resizable edge pushes it 5 px past the limit and brings it home, once per visit to the limit however long the pointer is held there; the stored size never leaves its range. Used by the Workspaces sidebar |
| Resize detent settle | 120 ms | cubic ease-out | `resize_edge`: when a drag catches or leaves a detent, the edge eases over the gap instead of jumping, trailing the pointer by the detent reach at most. Used by the Workspaces sidebar's default width |
| Workspaces rows | 150 ms | cubic ease-out | `SidebarRowMotion`: folding or unfolding a workspace folder, or filtering the rail, fades each tab row while its measured height grows or shrinks, the group gap below a folder follows the last row, and the folder glyph crossfades between `folder.svg` and `folder-open.svg`; a new toggle retargets from the current state, and a folder seen for the first time rests |
| Agents section visibility | 240 ms in, 180 ms out | cubic ease-out | The first agent reveals the section from the footer. When the last agent leaves, the section fades as the workspace tree reclaims its height. Reversals start from the current height and opacity. Reduce motion applies visibility immediately. |
| Workspaces selection | 150 ms | cubic ease-out | `SidebarSelectionMotion`: selecting or releasing a row fades its `accent_color` wash and turns a workspace title to `text_color`; where it touches a selected row, the wash between them fades in and the shared corners square off at the pace of the slower of the two; a new toggle retargets from the current state. Rows closed from a selection fade and fold over 180 ms, through `SidebarRowMotion` in the folder grouping, and are removed 200 ms after the close is confirmed. Reduced motion applies every state at once and removes the rows immediately |
| Menu reveal | 100 ms | cubic ease-out | `menu_reveal`: every menu, select popup, context menu, and submenu fades in from 0 while dropping 4 px into place; the pane palette's `New branch` form and the branch row it folds back to use the same reveal. No exit animation |
| Terminal cursor movement | 100 ms response | Critically damped spring | Optional in Settings > Terminal > Cursor. The focused cursor preserves its position and velocity when it changes cells. Reduce motion settles it immediately. |
| Cursor shader | 200 to 500 ms, depending on the effect | Effect-specific | Optional in Settings > Terminal > Cursor, independent of smooth cursor movement. Starts on jumps longer than 1.5 cursor heights, except Blaze No Trail, which also responds to short moves. Reduce Motion clears the effect immediately. |
| Terminal wheel notch | 60 ms time constant alone; within a spin, each notch reached 1.5 smoothed notch gaps after it arrives (8 to 160 ms) | exponential alone; constant speed with an exponential tail within a spin | `paneflow_scroll::NotchGlide` through `terminal::scroll_motion`: a notch glides on Linux and Windows and rests on a whole row; a half-row intent rounds away from its start (D15). macOS notches move their whole rows in one frame, as AppKit does |
| Terminal touchpad stroke | sampled 4 to 20 ms behind the input | linear between samples | `paneflow_scroll::PreciseTracker`: the scrollback follows the fingers per pixel and, once they stop, settles on the first row not short of what they sent. OS momentum on macOS and Windows is tracked as it arrives |
| Terminal fling | `v(t) = v0 * exp(-4 t)` | exponential decay | Linux only (Wayland, and X11 under the libinput driver), from a stroke ending at 40 px/s or faster; the decay target is adjusted so the fling rests on a whole row. A new stroke, a key that returns to the live bottom, a scrollbar drag, a search match, a prompt jump, a page key or hiding the pane stops it |
| Toast | 180 ms in, 1440 ms hold, 180 ms out | ease-in-out | 8 px lift on entry, 8 px drop on exit |
| Status spinner | 1 s loop | linear rotate | Empty states (`panel_empty_state`). Static under reduced motion |
| Comet spinner | 700 ms loop | linear rotate | `comet_spinner` on `icons/comet.svg`: a ring stroked at 0.12 of its size whose opacity ramps linearly from 0 to 1 clockwise from the top, with a round head at the top; every busy state of the title bar update pill. Static under reduced motion |
| Sidebar loader | 0.7 to 5.2 s cycle, by style | per style | `sidebar_loader` (Settings, Interface, **Loader**): `infinity`, `wave`, `elastic`, `helix`, `waltz` (default), `droplet`, `rain`, `pulse`, `cube`, `globe`, `saturn`, `tornado`, `parade`, `halo` and `crown`, drawn as vector paths in a 14 px box and sampled every 30 ms by the shared sidebar clock. Reduce motion holds one pose |
| Three dots and Matrix loaders | 1200 and 720 ms cycles | stepped every 90 ms | `dots`: three 3.5 px dots on a 5.5 px pitch, fading between 0.30 and 0.85, 0.2 s apart. `matrix`: 3 by 3 dots of 3 px, gap 1, trailing opacities 0.81, 0.49, 0.26 over a 0.06 base |
| Startup splash | 2600 ms shimmer, 900 ms minimum on screen | linear | Letters at 0.54 alpha, shimmer to 0.82 |
| Tab card | Opens after 500 ms, at once when another closed under 500 ms ago, and moves to another tab after 100 ms; closes 300 ms after the pointer leaves the tab and the card, and at once on a press, which keeps it away until the pointer leaves the tab. Fades in over 100 ms on an ease-out cubic while it moves 4 px away from the tab | none | `TabHoverCard`. Tooltips stay hidden while a card is open |
| Tooltip | 500 ms delay from the moment the pointer enters, unchanged by movement over the trigger | none | `delayed_tooltip`. `accessible_control` already calls it with the control's label, and GPUI panics in a debug build on a second tooltip for one element: a control built with `accessible_control` takes no other tooltip, and a test that builds the element catches the mistake (`every_app_icon_tile_builds_with_a_single_tooltip`) |

Both spinners turn through GPUI's `TimedTransformation::rotation`
(`ui_primitives::spin`): the glyph is painted once and the window turns it in
the retained scene on each frame, so a spinner never rebuilds its view
(`spinners_turn_for_sixty_frames_without_rendering_their_view_again`). The
phase is app-wide, not per element: every rotation is locked to the app's
shared animation clock, so two spinners of the same period always point the
same way, and one that appears mid-turn joins the others instead of starting
from the top. The sidebar loaders keep their own `SpinnerClock`,
which already shares one clock across the sidebar.

`reduce_motion` (Settings, Interface) sets both
`ui_primitives::reduce_motion()` and GPUI's `cx.reduce_motion()`
(`ui_primitives::set_reduce_motion`), and every animation that reads either
one rests: among them `animated_hover` settles instantly, the primary sidebar
toggles without the slide, stops at its resize limits without the nudge and
snaps onto its default-width detent without the settle,
the Workspaces rows fold and filter without
motion, `menu_reveal` mounts menus at rest, toasts and the empty-state and
comet spinners hold still, and the sidebar loader holds its first
frame. The terminal scrolls in whole rows with no animation: a wheel notch
moves its rows in one frame, a touchpad stroke moves whole rows with a painted
shift of 0, nothing glides, resamples or flings, and no frame is requested
once a move is shown. The painted shift only ever exists while Paneflow
scrolls its own scrollback: it is 0 whenever the program reads the mouse, the
alternate screen scrolls alternately, or `reduce_motion` is on. Turning
`reduce_motion` on, in Settings or by editing `paneflow.json`, lands a glide
or fling under way on its target row on the next frame and requests no further
animation frame; turning it off lets the next input glide without a restart,
and a rejected `paneflow.json` keeps the last applied value. The unfocused pane dim does not read the flag and
keeps fading. The config description promises a static frame for decorative
animations; that promise is **Proposed** until every remaining animation reads
the flag. Feedback is never removed, only its interpolation.

### 4.9 Interface styles

`interface_style` (Settings, Interface, **Interface style**) selects the
layout and shape language of the whole app. Rounded is the default; a config
that still says `paneflow`, the former name of Rounded, selects Rounded. `ui_primitives/interface_style.rs` holds the
active style, set at boot, on every config reload, and when the setting
changes, which also refreshes every window. Color roles, type, spacing outside
menus, and motion are shared by every style.

| Style | Corners | Floating surfaces |
| --- | --- | --- |
| Classic | Circular corners on a 6, 8, 12, 14 scale, in the edge-to-edge shell described below | A `text_color` edge at 0.07; toasts carry a deeper two-layer shadow (0 4 16 at 0.16, 0 1 4 at 0.12), and menus and select popups the panel shadow of the shadow inventory below |
| Rounded (default) | The continuous corners and radii of 4.4 on the chrome; circular corners on a 6, 8, 12, 14 scale on menus, select popups, the usage bubble and settings cards | A `text_color` edge at 0.12 on menus and select popups, which carry the panel shadow of the shadow inventory below; toasts carry a two-layer shadow (0 6 20 at 0.10, 0 1 3 at 0.10); a `divider_color` edge at 0.6 and no shadow elsewhere |

Settings, Interface groups **Glass** and **Background style** under
**Background** and **Reduce motion** under
**Preferences**. Settings, Themes holds the appearance mode, adaptive color
palette, and light and dark palettes.

The **Glass** switch uses `glass_panes` to light the edges of tiled pane
cards, selected sidebar tabs, and toasts in either interface style. Both interface styles support Themed and
Blended backgrounds with Glass enabled. Floating panes keep
their solid edges. Dark themes use a 10 px inner falloff along the rim.

The Rounded style draws three shapes. Selected sidebar tabs and toasts use
capsules. Tiled panes and the right dock share circular corners.
Its chrome (floating panes, Settings navigation rows, dialogs, the
command palette, buttons) keeps the
squircles of 4.4. Four surface families draw the surface shape instead: popup
and context menus, select popups, the sidebar usage bubble, and settings
cards. Workspace headings share `rail_row_radius()` with Settings navigation.
Their backgrounds, selection fills, and keyboard focus rings use continuous
9 px corners in Rounded and circular 8 px corners in Classic.
In Settings, Interface, **Sidebar loader** groups **Loader**, a select that
previews each animation, and **Tint loader** (`sidebar_loader_tint`), off by
default. Both apply to Projects, Agents and **Show activity**. Off, a loader
takes the neutral ink of its row. On, it takes the working agent's accent, and
stays neutral when the runtime declares none or when several runtimes work in
the row.

In Settings, Interface, **Sidebar tabs** controls the tabs in Projects and
Agents, and those of the tab bar above or below the panes. **Activity tabs** controls the rows in **Show activity**. Both default
to **Follow interface**. Choosing Classic or Rounded overrides the shape for
that view alone. Classic tabs use the continuous curve of **Star on GitHub**
with its 14 px design radius, limited by the row height. Rounded gives
Projects and Agents tabs fully rounded ends and Activity rows a 16 px radius.
No corner exceeds half the short side.
`interface_style::Shape` names the four shapes (`Rounded`, `Surface`,
`Capsule`, `Classic`), and `surface_shape` maps Rounded to Surface and leaves the
others unchanged. The builders of those surfaces in `settings/components.rs`
(`menu_surface_filled`, `floating_menu_panel`, `select_menu`, `select_option`,
`menu_row`, `menu_divider`, `card_tint`) and the
usage bubble run inside `with_surface_shape`, and a squircle primitive keeps
the shape it was built under until it paints. `pick(rounded, classic)` chooses
a value by style; `pick_surface(rounded, surface, classic)` is for a value
that changes on a surface, such as the menu label size. The generic
`select_item` row keeps its 12 px text outside a menu.

The command palette, the file finder, the Clone repository dialog and the
prompts of scripts and agents keep the
Rounded shape in every style: they build inside `with_rounded_shape`, as do
the lazily built rows of their lists, and they read the constants of
`ui_primitives/compact_pick.rs` directly.

`surface_corner` maps a design radius from 4.4 to the surface scale at paint
time, reached through `interface_style::corner`:

| Design radius (4.4) | Surface radius | Surfaces |
| --- | --- | --- |
| 20 and above | 12 | Settings card |
| 16 to 19 | 14 | Usage bubble |
| 8 to 15 | 6 under 30 px of height, 8 from 30 px | Focus rings |
| Under 8 | The design radius, capped at 6 | Small marks |

The surface contract:

| Surface | Contract | Source |
| --- | --- | --- |
| Menus, context menus, select popups | The menu contract of 5.6, identical in every interface style | `ui_primitives/action_menu.rs`, `settings/components.rs` |
| Usage bubble | Radius 14, padding 6, a `text_color` edge at 0.12 and the surface shadow | `settings/components.rs` |
| Settings card | Radius 12 with a 1 px edge in every interface style: `kit::group`, the Shortcuts sections included; a hoverable row that touches the card rounds the corners it touches (`kit::Place`), because GPUI clips to a rectangle | `settings/kit.rs` |

Classic takes its geometry from the Claude Code side of the Claude desktop
app, measured on 2026-11-13 at 100% scale from its accessibility tree and from
circle fits on screenshots: 32 px sidebar rows, 28 px toolbar buttons, 28 px
menu items, selects, inputs and 36 px picker rows at radius 8; 24 px inline
buttons at radius 6; code chips at radius 4; the dialog, the message bubble
and the composer at radius 12; a menu at radius 14 with 6 px of padding.
`classic_corner` maps a design radius to it:

| Design radius (4.4) | Classic radius | Surfaces |
| --- | --- | --- |
| 20 and above | 12 | Settings card, dialog, and a pane card outside the edge-to-edge shell |
| 16 to 19 | 14 | Menu, select popup |
| 8 to 15 | 6 under 26 px of height, 8 from 26 px | Buttons, sidebar controls, inputs, terminal find bar, tab icon cards |
| Under 8 | The design radius, capped at 6 | Header controls, inline actions, badges, chips |

A corner never exceeds half the short side of its surface. Fills and borders
paint as quads; the path API (`squircle_path` and its band and stroke
variants) traces the same circular corners. A radius
passed to a squircle primitive is always a design radius: resolving it twice
gives a wrong corner, so a surface that needs an exact value passes one that
its scale maps to itself (under 8, or 8 on a control at least 26 px tall in
Classic and 30 px tall on a surface), passes a design radius whose band gives
it, or paints its own `rounded()` quad.

Classic overrides, each behind `interface_style::pick`, `classic()` or
`circular()`, which is true on a surface and in Classic:

| Surface | Classic contract | Source |
| --- | --- | --- |
| Menus and context menus | Radius 14, padding 6, rows 28 tall at radius 8 with no gap: 6 plus 8 keeps a row concentric in the surface. Labels are 13 px Medium with a 10 px inset on both sides; shortcuts are 12 px Medium in `text_muted_color`; dividers are `text_color` at 0.12 with the same 10 px inset and 4 px above and below; the submenu chevron is 16 px and overhangs the inset by 4 px. In Geist, 13 px Medium reproduces the label width and stem weight measured on Claude Code desktop, which sets 14 px Medium in the system font. Every value comes from `menu_text_size`, `menu_text_weight`, `menu_row_inset`, `menu_shortcut`, `menu_divider` and `menu_chevron` | `settings/components.rs` |
| Toast | Radius 12 on the menu surface with the edge and shadow, padding 14 by 10, one row: the 16 px error glyph, the message in Medium, then the actions as raised buttons in the inverse fill on the trailing edge | `app/notifications.rs` |
| Window corners | The shell is edge to edge, so a flush pane card, the diff dock card or the Settings panel can sit in a corner of the window. GPUI clips content to rectangles only, so a surface that does rounds that corner itself to 9, the 10 of the client-side window inside its 1 px border, and only where the window draws that corner round (client decorations on that side, not tiled, maximized or fullscreen) and nothing stands between the surface and the window edge: no primary sidebar on the left, and no tab bar at the top. Every other flush corner stays square. The main window sets which corners qualify on each frame (`title_band::TitleBand::window_corners`), and `flush_corner_radii` reads it | `app/render.rs`, `layout/edges.rs`, `window_chrome/title_band.rs` |
| Pane tabs | Radius 8 instead of the capsule, in the pane and in the dock; the close slot is a radius 4 square | `pane_group.rs` |
| Pane drop veil | Radius 8 | `pane_group.rs` |
| Settings card | Radius 12 and no border, as on a surface | `settings/components.rs` |
| New pane branch select | The 28 px trigger takes radius 8, the radius of the launcher rows stacked under it at the same width: `menu_item_radius` | `app/pane_palette.rs` |
| Rail rows | Workspaces, tabs, agents, and Settings navigation use an 8 px radius in Classic | `app/constants.rs` |
| Settings search | Radius 8 with no edge and a `text_color` fill at 0.05 while the input shows | `ui_primitives.rs` |
| Dialogs | Every `modal_card` resolves to radius 12 | `settings/components.rs` |

The Classic toast was not observed in the reference app, so its layout is
Paneflow's own. Colors stay the theme's in every style: the reference greys
are not imported.

Classic also changes the shell, after T3 Code: `flush_shell` in
`app/cli_diff_dock.rs` lays the window out edge to edge.

| Region | Classic layout | Source |
| --- | --- | --- |
| Main panel | The shell has zero inset. Tiled panes meet at shared dividers. | `app/render.rs`, `PaneAppearance::new` in `pane_group/appearance.rs`, `flush_corner_radii` and `flush_border` in `layout/edges.rs` |
| Dividers | 1 px `divider_color` lines: one down the right edge of the primary sidebar and one at the left edge of the compact dock | `app/render.rs`, `app/cli_diff_dock.rs` |
| Title band | The title bar paints bare, its background and drag region only, under the panel. The shell overlays the brand (app icon while the sidebar shows, main menu) at the top left and the trailing controls (update pill, dock toggle, caption controls) at the top right | `render_brand`, `render_trailing` in `window_chrome/title_bar.rs` |
| Pane headers | Every pane header is as tall as the title bar instead of 44. The pane grid starts at the top of the window, so the headers of the top row sit in the title band. The top-left header starts its tabs 13 px past the menu button when the sidebar is hidden, and the top-right header keeps its actions 8 px clear of the trailing controls when no dock is open; both widths are measured by zero-size probes. The empty part of a top-row header drags the window and zooms it on a double-click, while tabs, the new tab button and the header actions keep the press | `window_chrome/title_band.rs`, `pane_group.rs` |
| Dock | The dock tab strip sits in the title band above the dock column, on the dock card background, followed by the trailing controls. The dock column has no header row and no card border, and the strip starts past the brand when the dock fills the panel with the sidebar hidden | `render_diff_dock_title_strip` in `app/diff_dock/mod.rs` |
| Settings, onboarding, empty state, empty workspace, remote workspace that is loading or closed | The page background fills the title band up to the window's top edge, with no bar and no line. The content starts one title bar height lower, and the trailing controls sit on the page background. Only the tab bar placed above keeps a 1 px `divider_color` line under it | `app/render.rs`, `render_terminal_card` in `app/welcome.rs` |

Toggles, status dots, avatars, segmented pills, and the usage ring keep their
full radius in every style. The window and the main panel keep radius 10.

#### Shadow inventory

Every shadow Paneflow paints, as offset x y, blur, spread, then black or a
named color at an alpha. GPUI draws each one with Raph Levien's closed-form
blurred rounded rectangle and bounds it to three times its blur past the
shape; upstream states the approximation differs from the previous renderer
by at most 5/255 per channel (#66812), and no value below compensates for it.

| Surface | Shadow | Source |
| --- | --- | --- |
| Client-side window, floating | 0 0, blur 5, black 0.40 | `window_chrome/csd.rs` |
| Menus and select popups, every style | 0 8, blur 24, black 0.50 in dark, 0.18 in light | `panel_shadow` in `ui_primitives/action_menu.rs` |
| Toast and tab card, Rounded | 0 6, blur 20, black 0.10, then 0 1, blur 3, black 0.10 | `floating_shadow` in `settings/components.rs`, called by `app/notifications.rs` |
| Toast and tab card, Classic | 0 4, blur 16, black 0.16, then 0 1, blur 4, black 0.12 | `floating_shadow` |
| Terminal find bar | 0 4, blur 12, black 0.50 | `terminal/find_bar.rs` |
| Dialog card (`modal_card`), drag ghosts, fleet search, custom buttons dialog | GPUI `shadow_lg`: 0 10, blur 15, spread -3, black 0.10, then 0 4, blur 6, spread -4, black 0.10 | `settings/components.rs`, `app/drag.rs`, `pane_drag.rs`, `app/fleet_search.rs`, `app/custom_buttons_modal.rs` |
| Clone progress bubble | 0 10, blur 28, black 0.28, scaled by the intro and leave motion | `app/clone_bubble.rs` |
| Raised button at rest | 0 1, blur 2, its own fill at 0.24, removed while pressed | `raised_skin` in `settings/components.rs` |
| Select trigger | 0 1, blur 2, black 0.05, plus a 0 1 black 0.04 edge in light or a 0 -1 white 0.06 edge in dark, removed while pressed | `select_trigger` in `settings/components.rs` |

On Linux, the wgpu renderer dithers gradients since GPUI `703b5ac3`
(`caead827d7`): an ordered 4 by 4 Bayer offset of at most 1/255 on color and
1.5/255 on alpha. The gradients are the tab badge fills (`tinted_badge_colors`
and the graphite tile in `pane_group.rs`) and the sidebar resize edge glow
(`app/sidebar/resize.rs`).

## 5. Component Contracts

### 5.1 Title bar

Full width on every platform, drag region, double-click zooms, right-click
shows the window menu where the platform has one. Left rail: the app icon,
which fades out and gives up its 24 px as the sidebar collapses, then the menu
trigger, lit while its menu is open, holding three square 12 by 2 px bars,
4 px apart, always in `text_muted_color`. The trigger is a header button
like the sidebar's (26 by 24 px, with the shared button hover), so
both ends of the title row share one button shape. No button hides or shows
the sidebar: `toggle_workspaces_sidebar`, the command palette and a drag from
the window's left edge do. Once the sidebar is hidden the trigger stands 16 px
from the window's edge (after the traffic lights on macOS), and over a pane
header a 1 by 16 px `divider_color` rule stands 7 px past it, with the first
tab 5 px after the rule, in both styles. The rule fades in as the sidebar
collapses and stays away on the empty state and in Settings. The trigger's
menu holds `New
Workspace` and `Settings`, then `Help`, a submenu with the documentation,
What's New, Automations, Troubleshooting and System Info, then `Check for
Updates…` and `About Paneflow`. While the sidebar shows, its actions share
this row at the rail's right edge (see 5.2). Center: a 3 px muted dot and the workspace name at 12
px Medium, hidden in Settings. Right: the diff dock toggle, then the caption
controls. The toggle is a header button too (26 by 24 px, radius 5), so the pane actions it ends touch it. It holds the 13 px
`icons/layout-sidebar-right.svg` glyph in `text_muted_color` and is the only control
that opens the dock from the chrome: pane headers carry none. It holds the
resting tint while the dock is open. Its tooltip reads `Show Changes dock`
or `Hide Changes dock`. It opens the dock on the active tab's checkout and
always closes an open dock; `toggle_diff_dock` (`Cmd/Ctrl+Alt+B`) and the
command palette run the same toggle. It is absent in Settings and when no
workspace is shown. In Rounded, while the panes rise into the title row
(see 4), the caption controls sit in the window controls card instead, with
the diff dock toggle outside it, 8 px to its left and centered on the pane
header line. The card sits in the window's top right corner, flush with the
top and right window edges, over the pane margin. It is 44 px tall and
centered on the pane header line, so its glyphs line up with the header's
icons, and it reaches 6 px below the header. It is filled like a terminal pane card, with a 1 px
`divider_color` edge on its left and bottom sides only, a radius 10 bottom-left
corner, a top-right corner that follows the window's own (9 px inside the
window border, square when the window is maximized or tiled), and no
padding. Its Windows caption buttons are 46 by 43 and fill the card up to
that border. Minimize and Maximize use the sidebar tab hover tint. Close turns
red with a white glyph and follows the card's top-right corner. The header under that row reserves
room for the toggle and the card together. The card is not drawn when it would hold
nothing, as on macOS with no workspace shown. On Windows, when the caption glyphs are visible, a
centered 1 px by 16 px `divider_color` divider follows it after an 8 px gap; with no
caption controls it keeps the 8 px edge inset. Between the center and the diff dock
toggle sits the update pill, the single control for every update state
(`resolve_update_pill` in `app/self_update_flow.rs`): height 24, padding 10,
gap 5, squircle 14 through `squircle_skin`, no border, 12 px Medium like
`solid_button`, except when a release is ready to install. Any known
release raises it, whether the startup check, the four-hourly recheck, or
`Help > Check for Updates…` (the `PaneFlow` menu on macOS) found it.
`v<x.y.z> available` and `Restart to update` share the look of the sidebar star
banner: height 28, padding 24, 13 px Semibold, and the drifting white dots, over
the logo gradient (`brand_gradient_fill`) instead of blue, with a white
download or refresh glyph and label; a click installs or restarts. Every
actionable state fires on click release, never on press, and exposes the
button role with its label as the accessible name. Once `Restart to update` is
clicked the button keeps its gradient with its label while the sessions stop and the
app restarts, the refresh glyph swapped for the white comet spinner, and further
clicks do nothing.
`Downloading update…` and `Installing update…` show the 12 px comet spinner in
`text_color` on `surface_hover_color` at 0.7 opacity; `Update via rpm-ostree` and `Update via package
manager` show the tool glyph on `surface_hover_color`; a failed install reads `Retry update`
with the 12 px alert glyph in `deleted_color` on its 0.12 wash and retries on
click. No state carries a dismiss control: the pill stays until the release is
installed. A manual check lays its transient states over the same slot: `Checking for
updates…` with the comet spinner on `surface_hover_color` at 0.7 opacity, then `Paneflow is up to
date` in `added_color` with no glyph, or `Retry update check` with the alert glyph
in `deleted_color`, each on its 0.12 wash and gone after 3 s. On Windows the caption glyphs are native Windows 11
shapes; on macOS the traffic lights get 80 px of brand padding. The title bar
draws no bottom hairline inside the cockpit shell; the panel inset separates
it from the content. In the Classic style the bar paints bare and the shell
places its brand and trailing controls over the pane headers and the dock
tabs of the title band (4.9).

### 5.2 Primary sidebar, Agents mode

The primary sidebar uses the bundled Geist at 14 px, Medium for workspace titles and Regular for tab titles, with more generous row sizing than the Unpeel reference. Branch labels use 14 px Geist text in the same family as workspace titles; diff statistics use 12 px Geist text. Simple rows have a 32 px minimum height and 9 px corners; A row fits on one line: the title, then its checkout's branch in muted text after a 6 px gap with the branch or pull request glyph, the branch truncating before the title, and the diff statistics on the trailing edge. A checkout is printed once: the workspace row carries the branch and the diff statistics of the workspace's checkout, folded or not, and a tab row carries them only when the tab is bound to a worktree of its own, so a tab row with a branch is a worktree. Folder glyphs are 15 px inside 20 px slots. A workspace title rests in `text_muted_color`, the color of its folder glyph, and turns `text_color` under the pointer, so the tab titles, in `text_color`, read first. The active tab takes the active row tint, every other row the hover tint under the pointer. A workspace title or branch longer than 13 characters shows its full value in a tooltip, a tab title in the tab card, and a session row's tooltip leads with its label. Other application surfaces retain Geist.

All squircle fills and borders use three cubic Bezier segments per
corner in `src-app/src/ui_primitives/squircle.rs`. This is an approximation of
Apple's continuous corner profile using normalized UIKit control points
documented by [Liam Rosenfeld](https://liamrosenfeld.com/posts/apple_icon_quest/).
Unpeel delegates its shape to SwiftUI's `RoundedRectangle` with `.continuous`:
radius 9 for rows, 7 for footer buttons, and 6 for session action buttons.
UIKit control points are not proof of exact SwiftUI rendering. Native macOS
path extraction and a rendered comparison remain required before claiming
visual parity. In both interface styles, the sidebar footer draws its hover
and active fills 4 px inside each target. All three fills are 28 px high
with continuous 8 px corners. The filter and the usage percentage can
extend the fill horizontally to fit the content.
The sidebar uses the same shared renderer as cards, menus, tooltips, Settings,
pane surfaces, and the diff dock. Each component retains its own radius.

The rail's right edge resizes it. The handle is a 16 px band centered on the
edge, from under the title bar to the bottom of the window, absent in Settings
and during a slide. The handle stays invisible on hover, press, and drag.
The column resize cursor identifies the handle.
The width follows the pointer from where it was pressed,
from 44 px to the window width minus the room the main
panel needs: 200 px, or while the diff dock is open the dock's 360 px minimum
plus a minimum pane. A pointer asking for less than 22 px, half
the floor, collapses the rail to nothing and remembers the width it had when
the drag started; pulling it back past 22 px reopens it at 44 px or wider.
While collapsed, the handle is a band from the window's content edge to 16 px
inside it. Reaching either limit plays the resize edge nudge
of 4.8. The default width, 240 px, is a detent with no mark of its own: while
the pointer asks for a width within 12 px of it the edge holds on 240 px, and
catching and leaving it play the resize detent settle of 4.8. A window too
narrow to show the default has no detent. The cursor stays the column resize
cursor over the whole window until the button is released. Double-clicking the
handle glides back to the default, and reopens a collapsed rail at it. A
narrower window caps the width shown without forgetting the chosen one.
`window-state.json` keeps the chosen width (`sidebar_width`, absent at the
default) and whether the rail is collapsed (`sidebar_collapsed`, absent when
open), written once a gesture or a toggle ends; a missing or unusable value
falls back to the default. `secondary-/` toggles the rail, as does the title
bar button. The handle is a vertical splitter named `Resize the Workspaces
sidebar` and has no keyboard path yet.

The sidebar has no header row of its own: its actions sit in the title bar
row, right-aligned 8 px inside the sidebar's edge
(`SIDEBAR_TITLE_ACTIONS_INSET`), and fade and slide with the sidebar. From
left to right: the activity button behind the Lucide `eye` glyph, the
command palette button behind the Lucide `command`
glyph (tooltip `Command palette` with its shortcut; it and the tab bar's
workspace button stay at rest, without hover, while the palette is open), the hidden-space attention button when another space
needs you, the space picker once a space is declared, the Customize sidebar menu
behind a filter glyph, Open folder, and the New tab plus button. Every header
button is 26 by 24 px at radius 5, the buttons touch, and each centers its
13.33 px glyph (`SIDEBAR_HEADER_ICON_SIZE`, 20 device px at 150%). At rest a glyph is
`text_muted_color` at 0.66 (`SIDEBAR_HEADER_ICON_OPACITY`), except the plus, at full
`text_muted_color`; under the pointer or while lit it is `text_color`. The fill under
the pointer and while the button's menu or mode is on uses `overlay_tint_color` at 0.04
(`icon_button_background`). The space picker is one of them, holding
the Lucide `gallery-vertical-end` glyph; the active space's mark stays in the menu. The space's name
moves to its tooltip (`<name> · Switch space`) and its spoken label. It is lit while
its menu is open. The menu (`menu_panel`, 240 wide) lists Default, then the
declared spaces with their 16 px mark, a hidden space's attention mark and a
check on the current one, then `New Space…` and `Manage Spaces`, whose 13 px
glyphs sit centered in the same 16 px slot so every label starts on one edge. While a hidden
space has an agent waiting, failed, or finished unseen, a header button as wide as its content beside
the trigger shows the most urgent row glyph (bell, circle-x, or dot) and the
total above one; it goes to that agent, and its tooltip names the space. A
space color fills a swatch and never tints text. A workspace is a folder row; its tabs are child rows with
inline rename, hover actions, and reorder by drag. A workspace row shows its
title, the branch of its checkout with its glyph, and the
diffstat in `added_color` and `deleted_color`. The workspace diffstat uses the
action slots at the trailing edge while the heading rests. On hover it shifts
left as the buttons appear, over the same 150 ms cubic ease-out. Reduce motion
applies both states instantly. A tab row shows its title, and the same two
only for a worktree of its own. A tab row's title is the text of the
tab's focused pane, the first pane when none holds the focus, unless the user
named the tab: the program's title when the program that set it still runs it,
else the program's name and its directory (`pwsh ~\dev`). Paneflow
prettifies console titles (`Administrator: cmd.exe - build` reads `build
Administrator`), its tooltip giving the text before prettifying
(`src-app/src/tab_text.rs`, `src-app/src/pane_text.rs`). The same text, with
` - Paneflow`, is the window title. A title and the label that follows it
(branch, or workspace suffix) keep their full width while the line holds both.
Past that the title gives way first: the label takes all the room a short
title leaves and never less than half of the line, so neither ends in an
ellipsis while the other leaves it room (`sidebar_title_with_trailing`).
A tab row shows its status (`src-app/src/pane_state.rs`,
`src-app/src/app/sidebar/tab_row.rs`, `lane.rs`). A pane's state is its most
urgent record, Blocked, then Error, Done, Working, Idle, a Done or Error record
counting only while unseen, and an OSC 9;4 progress report counting as Working;
a tab takes the most urgent state of its panes. The row stacks up to
six cards, one per pane. Each shows the active terminal's program or the
terminal glyph. The focused pane leads unless a pane needs attention.
Blocked panes come first, then Error, then Done. Compact rows show only
the front card. The front card measures 24 by 20 px. Each card behind it
is 90% of the previous size. The first step to the right is 6 px and each
following step is 85% of the previous one.
With icons visible, the title and branch sit 1 px above the line center
so the text looks centered against the cards.
When a tab shows the program and its directory, the directory uses 60% of
the title's current opacity. Filter matches keep their highlight. Custom
titles and titles rewritten for display keep a single text color.
Each alert marks its own card. Done uses `STATUS_DONE_RGBA` (0.25, 0.56, 1.0), Blocked in `STATUS_BLOCKED_RGBA`
(0.95, 0.48, 0.16), both fixed in every theme, Error in `danger_color`. A
Working tab shows the chosen loader of 4.8 in the trailing slot, in the row's
text color unless **Tint loader** is on; under the pointer it fades out as the
close button fades in, over the row's 150 ms hover. Any other tab leaves the slot empty at rest, or shows the
`volume-x` glyph when it is muted. A tab row has no status word, no lane, no
title shimmer. A record turns seen while its pane sits in the
selected tab of an active window; the receipt (`seen.json`, 1024 at most) keeps
it seen across restarts until the program reports it again, and the tab's
`Mark as Unread` menu item holds it unseen until the user leaves and comes
back. A workspace row aggregates status at the trailing edge. An agent that needs you,
failed, or finished shows a status badge and no glyph: `Need you` in amber,
`Error` in `danger_color`, and `Done` in light blue with the unseen count, each
in 12 px Medium on its own color at 0.16 (0.08 on a light theme), 18 px tall
with 6 px of padding, in a radius 6 squircle sitting on the whole pixel below
the line center. While it thinks, the loader stands alone in `text_muted_color`,
or in the agent's accent when **Tint loader** is on and every working agent of
the row shares one runtime that declares one. A tab's pull request never takes the slot: it
replaces the branch glyph in front of the branch, in GitHub's state color, with
the merge glyph once merged and the pull request glyph otherwise, and the state
lives in the branch tooltip. A folded workspace with no agent to report shows
its best pull request in the slot as that 11 px glyph alone, with no word;
while branches are shown, its own checkout's request already sits on its
branch label, and the slot takes the best one among its worktree tabs. Amber and light blue are the fixed colors from 4.3. The slot is shared with the hover action: under the
pointer the status turns invisible, its width kept, and the button paints
over it. A `Customize sidebar` menu on the rail header holds every sidebar setting in
two parts, each under a menu heading. `Workspaces` holds `Show` (branch,
diffstat, pull request, agent icons, shimmer and indent guide, one toggle per
value, then below a rule a `Status` heading over two toggles, `Badge` and
`Agents`, which
switch independently so a row can show both) and, below a menu rule, `Expand all` or `Collapse all`.
Below another rule, `Agents` holds `Rows` (the agent row details, described
with the Agents section below), `Agent list`, which shows the Agents section
(`sidebar_show.agents`, on by default), and `Usage`, the usage capsule;
while the activity view is open, the Agents section is hidden.
`Badge` sits behind the `activity-01` glyph (`sidebar_show.status`, on by
default); turned off, workspace rows lose their lane, its badge, loader and
status tooltip, and a folded workspace's pull request takes the trailing slot
by the same rule as a row with no agent. Off means the status shows once, not
never: while the Agents section is folded or hidden (`sidebar_show.agents:
false`), the workspace rows show their lane again, so the sidebar never loses
it. Tab rows, the Agents section, the hidden-space attention button, the pane
header marker, notifications and `Cmd/Ctrl+Shift+J` do not read it.
`Agent icons` sits behind the `chat-bot` glyph (`sidebar_show.agent_icons`, on
by default) and shows a tab row's icon; the Agents section's logos follow
`Agents › Rows › Agent logo` alone. `Agents` sits behind the `copy-01` glyph
(`sidebar_show.status_cards`, on by default) and puts the Done, Error or
Blocked badge on that icon. Turned off, the icon wears no badge. With
`Agent icons` off there is no icon to flag, so `Agents` turns disabled, keeps
its value, and says to turn on `Agent icons`; a Done, Error or Blocked tab then
shows no mark. `Shimmer`
(`sidebar_show.shimmer`) stays in the menu but no row reads it since tab rows
lost their title shimmer (Migration).

The activity button on the rail header opens the activity view
(`src-app/src/app/activity.rs`, `src-app/src/app/sidebar/activity_view.rs`).
Its label names what a click shows: `Show
activity` while the rail shows the folder tree, `Show projects` while the view
is open, when it is also lit and its glyph takes `text`. The view replaces the
tree with one row per terminal surface that needs attention, across every
workspace of every space, under the headings `Blocked` (in
`STATUS_BLOCKED_RGBA`), `Failed` (`danger_color`), `Working`
(`text_muted_color`) and `Done` (`STATUS_DONE_RGBA`), each at 14 px Medium
followed 6 px after by its count, 24 px tall, inset 15, with 8 px above every
heading but the first; a state with no row has no heading. Within a group the
row with the later report comes first. A row is a sidebar row shell on two
lines: the pane text at 14 px Medium in `text_color`, then the program's
message (`msg`) at 12 px `text_muted_color`, or the state word (`Needs input`,
`Failed`, `Working`, `Done`) when the message is empty, and the age of the
report in tabular figures at the trailing edge, redrawn once a second while a
row is listed. A pane whose results are all seen, or whose records are all
idle, has no row; a row listed while the view is open stays when its record
turns seen, until `Clear`, a 12 px `text_muted_color` button above the rows,
drops the kept rows, or the view closes. A click activates the row's
workspace, tab and pane and focuses it. With no row, one 32 px line reads
`Nothing needs you` in `text_muted_color`. The open state is not persisted. The
Agents section is hidden while the view is open, and the activity rows are not
on the sidebar keyboard cursor: the command palette's `View activity` page
lists the same rows with their state word and marks the focused pane
`Current`. A `paneflow.json` that still holds `sidebar_group_by` loads and
ignores it.

The Agents section sits between the workspace tree and the footer while the
current scope has agent sessions, including idle sessions. It collapses out of
the layout when the last session leaves, using the motion from 4.8. Where the
tree or the Agents list scrolls, content hidden past its
top or bottom edge fades out over 48 px instead (`scroll_edge_fade`): a
gradient to the surface color under Themed, and a per-row opacity ramp under
Blended, whose translucent surface a color gradient cannot erase.
Nothing fades while the list fits. The 30 px Agents header uses the workspace
heading layout, with `Agents` on the left and the same fold chevron on the
right. The chevron appears on heading hover in either fold state and shares
the workspace button's hover and pressed styles.
The header holds nothing else. `Customize sidebar › Agents › Rows` toggles
the runtime logo, the workspace suffix and the
working title's shimmer (`sidebar_show.agent_logo`, `agent_workspace`,
`agent_shimmer`, all on by default). A row
always shows its status: hiding it would hide what the section is grouped by,
and `sidebar_show.agents` already hides the whole section. Either toggle
leaves a row 32 px tall. When the config declares at least one space, a
divider and an `All spaces` line follow, behind the Lucide layers
glyph (`layers-01.svg`) (`sidebar_show.agent_all_spaces`, off by default): turned on, the
section lists every space's agents, the active space's first within each
status group, and a row from another space ends its workspace suffix with
` · ` and that space's name, `Default` for the default space. The suffix
toggle hides both, and the row's spoken label names the space either way.
Clicking the header or chevron folds or unfolds the list. Its height and
opacity follow a 150 ms cubic ease-out and retarget from their current values
if toggled again. Reduce motion applies the change instantly. The chosen fold
state persists when the list is temporarily empty.

The agents are grouped by the status a row shows, in a fixed order: `Need
you`, `Error`, `Done`, `Working`, `Idle`, `No status`. A status no agent has
gets no group. Each group opens with a 24 px header: its label at 12 px Medium,
then, 6 px after it, the number of agents in `text_muted_color` with tabular figures, the
text starting 15 px from the sidebar edge, on the leading edge of the row
content (margin 8, padding 7). The label takes the status color for the three
groups that wait on you, amber for `Need you`, `danger_color` for `Error` and
light blue for `Done`, the fixed colors from 4.3, and `text_muted_color` for `Working`,
`Idle` and `No status`. Every header but the first has 8 px above it; rows
within a group are 2 px apart. Within a group the rows keep the urgency order
of `order_agents`, the most recent first, the order `Cmd/Ctrl+Shift+J` also
follows. A recognized agent without OSC 7501 capability sits in `Idle` during
its 3 s grace, then in `No status`.

Each row is one recognized agent session of the active space, or of any
space under `All spaces`, on one 32 px
line of the tab row shell (margin 8, padding 7 by 6, radius 9): the runtime
logo at 15 px in the 20 px folder slot, in the runtime's accent (`#D97757` for
Claude Code) or `text_color`, the tab title at 14 px Medium (the runtime's display
name when the title is empty) followed by ` · ` and the workspace name at
14 px `text_muted_color`, then the status at the trailing edge. Neither a meta line nor a
gap between ranks exists any more. A title and workspace wider than the row
end in an ellipsis on one line, shared by the tree's title and label rule, and the
tooltip of a long name gives `title · workspace` in full. The status is the tree's
`Need you`, `Error` or `Done` badge; for `Working`, the loader in
`text_muted_color`, or in the runtime's tint with **Tint loader** on, with the title shimmering as a tab's does, `text_muted_color` under a
white band, both holding still under `reduce_motion` and the title keeping
`text_color` when `sidebar_show.agent_shimmer` is off; for `Idle`, nothing. A finished row moves from `Done` to
`Idle` once its tab has been seen. No field an OSC 7501 report declares
(`title`, `message`, `app`) reaches a header or a row. A recognized agent that
has declared nothing for 3 s shows a `No status` status badge in `text_muted_color`; its
tooltip reads `No OSC 7501 status received. Claude Code reports it from version
2.1.295.` when the catalog knows the version, else `No OSC 7501 status received
from {agent}.` Before 3 s the row shows no status. The row of the active tab of
the shown workspace takes the active tint, every other row the hover tint under
the pointer; a click activates the workspace, the tab and the pane, and writes
nothing to the PTY.

The section's height is its header, its group headers and rows with their
gaps, and a 4 px bottom margin, capped at 330 px with the list scrolling past
it, headers scrolling with their rows; six agents in two groups fit under the
cap. A 9 px handle straddles its top
edge, absent when the section is collapsed or empty: under the pointer, or
while dragging, it shows the vertical resize cursor and a 1 px rule in `text_color`
at 0.16, invisible at rest, `text_color` at 0.35 while it holds keyboard focus.
Dragging sets the height between the section header, one group header and one
row (90 px) and the smallest of 620 px,
the content, and the available height minus 120 px kept for the tree, which
also applies to the automatic height; the header always stays visible.
Double-clicking the handle returns to the content height. From the focused
tree, Tab focuses the handle; up and down step 16 px, Home and End go to the
bounds, Enter returns to the content height, and Escape or Shift-Tab gives
focus back to the tree. The chosen height and the collapsed state persist in
`window-state.json` (`agents_section_height`, `agents_section_collapsed`),
written once a gesture ends; a missing or unreadable value falls back to the
content height, expanded.

The section is a list named `Agents` and each row a list item named by
runtime, title, workspace and state (`Claude Code, Attention sidebar,
paneflow, waiting for input`), selected when it holds the active tab, and a
`No status` row carries its tooltip as its description; each group header is a
level 2 heading named by its label and count (`Need you, 2 agents`), and a row
gives its position within its group. The header button exposes `Agents` and its
expanded state, the handle a horizontal splitter with its value and bounds.
The tree's keyboard cursor runs on past the last tree row into the section,
skips it while it is collapsed or hidden, steps from agent to agent without
ever stopping on a group header, follows an agent that changes group, wears
the same cursor ring (`text_color` at 0.35), and Enter on a row focuses its pane as
a click does.

Workspace and tab rows can be selected together and closed in one go
(`src-app/src/app/sidebar/selection.rs`). `Cmd/Ctrl`+click toggles a row in
the selection without activating it or folding its workspace. `Shift`+click
replaces the selection with the range from the last toggled row, else from the
active tab, to the clicked row, and from the focused tree `Shift`+Up and
`Shift`+Down extend it from the cursor. A selected workspace covers its tabs,
which show selected with it; toggling one of them trades the workspace for its
other tabs. A range takes a workspace whole only when its row is an end of the
range or every tab row it shows is inside, so crossing a folder row never
selects tabs below the range. A plain click or `Escape` clears the selection,
and a row that leaves the rail leaves it.

A selected row takes an `accent_color` wash at 0.16 over its own tint and a
workspace title turns `text_color`; the wash is the only mark, the row keeps its
hover action, and its accessible name ends with `, selected`. Selected rows
that touch read as one block: the wash also fills the 2 px between them and
the corners on the shared edge square off, for the row's own tint, hover wash
and cursor ring too. Rows touch inside a workspace and between folded
workspaces, never across the 10 px that separates a workspace from the next,
and with the indent guide on a folder row does not join its narrower tab
rows. The cursor ring stays hidden after the pointer selects a row and
returns with the first key pressed in the tree. The selection adds no surface
of its own: no bar, no counter. A selection click focuses the tree, so
`Delete` or `Backspace` closes the selection, as does the context menu of a
selected row, which holds `Close 2 workspaces and 3 tabs` and `Clear
selection` in place of the row's own menu. A single row closes at once, as its hover action does,
unless its workspace holds detached terminals.
Two or more ask first, in the card of the worktree removal dialog: the title
`Close 2 workspaces and 3 tabs?`, the number of sessions that will stop, up to
eight rows with their kind word, then `Cancel` and a destructive `Close
selection`; Enter confirms and Escape cancels. Unsaved files are then asked
about once for the whole selection, the rows leave with the motion of 4.8, and
one toast names what was closed.

A detached terminal runs in a workspace outside every tab
(`src-app/src/app/sidebar/detached.rs`). It has a row after the workspace's tab rows, and
nothing is drawn when there is none. The row is a tab row in `text_muted_color` with its
badge at 0.6 opacity and an 11 px mark at the end, `Detached` or, once its program ends,
`Ended`; hover trades the mark for the close button. A click shows the terminal in a new
tab with the focus, and the row's menu holds `Show in New Tab` and `Close Terminal`. The
workspace menu gains a `Detached Terminals` submenu with the same two items under a heading
for each terminal, cut with an ellipsis. The compact rail keeps the faded badge alone, and
the filter matches the name. Closing a workspace that holds some, by any gesture, asks
first in the selection's dialog: the title `Close “orbit”?`, every detached terminal by
name before the other rows, in a list that scrolls past 280 px, and `Close workspace`.
A workspace of another server has the same rows under its title and the same question,
`Close “orbit” on studio?`. A server too old to send its detached terminals shows no row
and closes at once.

A tab follows the pointer as soon as the drag begins. Reordering starts
after 12 px of movement for both tabs and workspaces. A workspace moves
with its visible tabs. When the leading edge crosses the next group's
midpoint, that group slides into the open space over 150 ms with cubic
ease-out. Release commits the order and settles the lifted group.
Tabs exchange places the same way within a workspace. Over another workspace,
the pointer picks the insertion point between tab centers. The list opens
a gap as tall as the dragged tab. On release the tab glides from its last
visible position into the slot. The sidebar keeps the preview in place
until the server confirms the order. Escape cancels either drag.

Folder drop placeholder while dragging: margin 6, radius 8, blue at 0.10 with a 0.22
border and a 2 px line.

The footer stacks, top to bottom: the manual-check failed
banner when the last manual check could not reach the feed (margin 6, height
30, padding 8 leading and 3 trailing, squircle 14 on the active row tint, a
14 px `deleted_color` alert glyph, `Update check failed` at 12 px Medium, a 24 px
`Retry` button at 12 px Medium on `text_color` at 0.08 to 0.12, and a
`dismiss_button`, both squircle 7 so they sit concentric in the banner; the
banner itself is not clickable), the star banner in its place when it does not
show, from the first launch until it is used or dismissed (36 px tall, inset
8 px on each side, squircle 14). The banner centers `Star on GitHub` in
13 px Semibold over a field of white dots on solid blue. Below 180 px the
label shortens to `Star`. The background darkens on hover and returns to
its original blue on exit. The tooltip names the repository. The link opens it in the
browser. The 24 px dismiss button fades in when the pointer enters the
banner and fades out on exit. Its space stays reserved so the label stays
centered. Both the link and the dismiss button use the default arrow cursor.
Either action retires the invitation through `~/.paneflow/star-prompt.json`.
Below the banners, a 36 px footer has a flexible
filter on the left and a 36 px icon-only New session button on the right. The
filter shows an outlined circle with three descending horizontal lines at rest
and on hover. Only while the input is focused, it shows a solid circle with
three horizontal cutouts, white in dark themes and black in light themes.
It reveals `Filter` and
the hover tint on hover, and keeps the input visible while focused or nonempty.
Focus and a nonempty query take the active row tint; a trailing clear button
resets the query. Filtering matches workspace names, paths, branches, and tab
titles without changing their order or saved expansion state. Matching tabs
highlight matching text in the match blue of 4.3 (`#5aa6ff`, light `#0550ae`) with semibold weight, as do
workspace names and visible checkout labels. Matching ignores letter case.
Matching tabs
are revealed while filtering. New session opens a shell in the home folder
and stays at the bottom of the compact sidebar.

When at least one Claude Code or Codex account exists and
`usage.plan_limits` and `sidebar_show.usage` are both on, a usage capsule sits
between the filter and the New session button (`src-app/src/app/usage/render.rs`).
It shares the New session hover fill and uses the active row tint while open.
It holds the 14 px ring of 4.7 and the most constraining percentage of the
active space's accounts (the default accounts when the space declares none) in
13 px Medium with tabular numerals, 7 px apart. `usage.sidebar_agents` narrows
those accounts, and the bubble's, to the listed agents; with none left the
capsule is not drawn. The value stays at most about five minutes old without
any interaction. Its tooltip, after 800 ms,
reads `Plan usage: {account}, {window} {percent}`, or `Plan usage: no data
yet` over a bare track. Its accessible name starts with the visible text
(`54% plan usage, Claude Code week`) and exposes the expanded state. Tab
reaches it from the filter, and Enter or Space opens the bubble of 5.6. The
filter keeps at least 120 px: below that, the capsule drops its number and
keeps the ring and its accessible name. With no account, or with either
setting off, the capsule is absent and the filter takes its place.

Filter changes animate row opacity and occupied height over 180 ms with a
cubic ease-out. Exiting rows remain until the transition completes, and
surviving rows move as the released space collapses. A new query retargets
from the current visibility. Measured row heights preserve checkout metadata
geometry. Reduced motion applies the filtered list immediately; workspace or
tab structure changes reset the transition to avoid stale rows.

### 5.3 Pane card

In Rounded, the gap before the right dock matches the gap between tiles.
It closes as the dock expands to fill the panel. The grid rounds the
scaled gap to whole device pixels, then rounds half that gap for each
interior edge. At 150% scale, each pane leaves 5 device pixels on its side.
In Classic, adjacent panes share a divider and follow the window corners
where the grid meets them. The top row sits in the title band
(4.9) and the pane header takes the title bar height. The
header shares the surface tab row. It shows a 6 px status dot, 9 px
chips for progress and worktree, and on the right 22 px action buttons that
appear only on the focused pane (split vertical, split horizontal),
and a `Z` chip on `accent_color` when the pane is zoomed.
There is no separate pane close button; closing the last surface closes the pane. The identity
pill was removed in 0.9; the sidebar carries identity, the pane carries
title and state.

The 44 px tab bar uses 32 px
capsules with a 6 px left inset, matching the top inset,
terminal tiles, full titles with ellipsis, and a 16 px circular
close slot with a 12 px glyph shown on hover. Only the active tab has a
resting capsule fill; other tabs gain a background on hover.

In Rounded the tab bar is the 32 px pane header and its tabs are 24 px
capsules sized to their title, from 96 to 208 px (the diff dock keeps 64 to
208). A terminal tab leads with an 18 px round badge
(`icons/tiles/round/`, the tile's gradient, gloss and logo in a circle) inset
2 px inside the 1 px edge, 8 px before the title, and ends with the 16 px
circular close slot inset 3 px: both nest concentrically in the capsule's
rounded ends (12 = 9 + 2 + 1 = 8 + 3 + 1). The shell and every agent have a
round badge. The badges are exported byte for byte from the icon catalog of
paneflow.dev (`renderRoundIcon` in the site's `src/icons/tile.ts`, served as
`/icons/<slug>-round.svg`), so a change goes through the site and is exported
again, never edited here. An agent added without one keeps its 20 by 16 px
tile.

In Classic the tabs are 28 px tall and sized to their title the same way,
centered in the header. A terminal tab keeps its 24 by 20 px card badge,
inset 3 px inside the 1 px edge above and below and 4 px on the left, because
the tile art spills 1 px past the badge's sides, so the visible gap is 3 px
on all three sides; the badge sits 8 px before the title, and ends with the 16 px close slot (radius 4) inset 5 px: the tab's
10 px radius is concentric with both (10 = 6 + 3 + 1 = 4 + 5 + 1).

In both styles the selected tab shows its close slot at rest;
the others show it on hover, and their muted title turns `text_color` on hover. The
pane and the dock tabs share these rules. Pane actions
sit to the right of New tab, separated by a
1 px by 16 px divider. The diff dock is a window-level panel, so its toggle
lives in the title bar (5.1), not in the pane header. Diff attribution lives in the surface tab tooltip.
Dragging a surface tab within the layout uses the gray pane drop preview.
Over another tab, a 2 px `accent_color` line marks where the tab lands instead:
a tab of the same pane takes that place, and one from another pane joins at the
end. Dropped on the sidebar it opens in a tab of its own, as a pane does.
A center drop moves the tab into the target pane; an edge drop splits the
target with the same surface entity. Moving the last tab removes the source
pane. Zoomed layouts do not accept these tab transfers.
New tab uses the same 22 px button and 14 px icon dimensions
as the actions. New tab, the divider, and the actions hide on unfocused panes
while retaining their layout space so tabs do not shift when focus changes.
The status cluster before them (attention dot, declared status or progress
chip, search hits) stays visible on every pane: it is what an unfocused pane
must still say.
The chips sit in a strip that scrolls horizontally with the wheel,
without a scrollbar; the active chip scrolls into view when it changes.
Where chips are hidden past an edge, a 28 px fade to the card background
signals them. A 26 by 26 `+` chip is pinned at the visible end of the bar,
outside the strip; it opens the new-tab menu and
disappears at the 8 tab cap. That menu carries the same presets as the New
pane palette, Terminal then the visible agents then the workspace custom
buttons, and launches the chosen one in the active tab's directory. It is
216 wide on the shared menu geometry from 5.6, and its right edge aligns with
the chip. The `New tab` action keeps
opening a terminal directly. Closing the last tab closes the pane. Diff
panes have no tab bar.

State layers, painted in this order: card fill, content, dim layer, drag
overlay, border. Unfocused panes in a multi-pane workspace fade
under a 0.3 overlay by default. The drop overlay is blue at 0.10 with a 2 px
blue border, radius 8, margin 8, and a swap variant with its own tint.

#### Floating panes

The pane header ends with split right, split down, float, maximize, minimize
(floating panes only), and close. Right-clicking the group opens **Pane
Buttons**, which shows or hides each one. Float and maximize are dimmed when
the tab holds a single pane. Double-clicking the header maximizes or restores the
pane, except in the top row, where the header is the title bar of the window.

A floated pane sits over the tiles at its own center, at most 55 % of the tab
wide and 60 % tall, shifted 28 px while another window has the same origin. A
window has the pane radius, an opaque `background` fill, and one shadow (0 4 px
16 px, black at 0.35). The header moves it, as does an Alt or Ctrl drag anywhere
on it. The outer 6 px resize it, 14 px along each corner, down to 240 by 150 px.
Moves and resizes stay inside the tab and snap to its edges within 10 px. A
press raises the window. Docking places the pane after the tiled pane it covers
most, along that pane's longer side.

Minimized windows line up as 36 px capsules, 88 to 200 px wide, 8 px apart and
12 px from the corner set by `floating_taskbar_corner`. A capsule shows the
icon and title of the first pane, a count from two surfaces up, and a close
button on hover. Dragging one carries the others behind it to the nearest corner.

Motion uses the ease-out cubic of the panes: a window arrives from 87 % scale in
180 ms, minimizes as an outline that travels to its capsule in 200 ms, and
returns from 96 % scale in 200 ms. Reduced motion removes all of it.

### 5.4 Diff dock

The dock attaches to a tab, 540 px wide by default, and opens on a surface
picker: the title `Open a surface` over a list of Changes, Terminal and File,
each row carrying its icon and the keycap of the digit that opens it. The
picker takes the focus when the dock opens empty, so `1`, `2`, `3`, the arrow
keys with Enter, and Escape work at once, and the focus returns to where it
was when the picker goes away. The dock starts with no content tabs: Changes
is created only when selected in the picker or the `+` menu, which also offers
File and Terminal and, below a separator, `Reopen Closed Tab`. File opens the
single `Files` tab, titled with the 16 px folder-tree icon, whose body is the
file tree at the full width of the dock; opening a file from it replaces the
Files tab with the file's tab. Every content tab is closable, including Changes and the
first tab. File tabs have no cap. A middle click closes a file tab, through the
same two-click arming as its `×` when it is modified. A right click on a tab
opens the tab menu of 5.6: `Copy Path`, `Copy Relative Path` and `Send to
Agent` on a file tab, then `Close`, `Close Others`, `Close to the Right`, `Close All`, and below a
separator `Reopen Closed Tab`, disabled while the dock has closed nothing; a
right click on the empty strip offers `Close All` and `Reopen Closed Tab`.
Batch closes never touch Changes or Terminal and keep modified file tabs,
reported by a `N modified tabs kept` toast. Each dock remembers its 20 most
recent closed files, newest first, and reopens one at its scroll position.
Every dock's Changes, Files and file tabs come back after a restart in the
same order with the same active tab and the tree shown or hidden as it was;
only the active file is read at launch,
the others on their first activation, and a file gone since is dropped
silently. Closing the last tab returns to the picker; switching sessions
preserves the chosen tabs. Tabs are chips with the sidebar rail skin: no
separators, active chip on the active tint, inactive chips wash in on hover.

The Changes tab follows T3 Code. Its toolbar is one 28 px row with no border
above or below: `Uncommitted` and the branch chip on the left; on the right
the total diffstat (hidden under 460 px of width), refresh, collapse or expand
all, the Unified and Split segments, the file tree toggle and the `…` options
menu. The `Whitespace` submenu offers `Default`, `Trim` and `Ignore`.
The tree lists the changed files at the right
of the diff, single-child folders flattened, with the language icon and a
status letter per file; a click reveals the file in the diff.

A file header is a 32 px row on the code background with no separator band,
and it stays pinned at that height while its file scrolls. From the left: a
16 px chevron in `text_muted_color` at 0.8, the 16 px status icon (added in `added_color`,
deleted in `deleted_color`, modified and renamed in `modified_color` at 0.65), then
the full path in Geist 12 in one color, cut from the start with an ellipsis
when it does not fit. A renamed file shows its previous path at 0.7 and an
arrow before the new one. The diffstat is right-aligned in two columns of 4
characters, additions then deletions. The pointer draws a 3 px edge of `text_color`
at 0.24 on the left of the header, never a full band. An expanded file is
followed by 8 px of background.

Lines are 20 px tall in the code font at 13. The gutter holds the change bar
and one right-aligned line number, `text_color` at 0.65 on a context line and the
change hue on a changed line; a 2 px gap in the background color separates it
from the code. A changed line washes both its gutter and its code cell with
the change hue at 0.07 over `background`, the effective tint of the reference, and
a theme that sets its own washes keeps them. The change bar is 4 px, solid
for an addition and striped in 1 px dashes for a deletion. Hidden context is a
24 px hunk separator inset 8 px from both edges: a 32 px expand cell and the
`N unmodified lines` label in Geist 11, `text_color` at 0.5 on `text_color` at 0.03, with
6 px outer corners; the icon points up before the first hunk of a file, down
after the last, and both ways between two hunks. In Split, the two sides are
2 px apart and a side with no line is hatched in `text_color` at 0.10.

The words that differ inside a modified block sit on the change hue at 0.20
in dark and 0.15 in light, painted between the line wash and the text at the
x positions of the shaped line, so tabs and CJK glyphs align with the
rectangle. A run that scrolls past the cell edge is clipped to the cell. A
block whose two sides differ only by whitespace is muted: the line wash drops
to 0.035, no word rectangle is painted, and the 4 px change bar sits at 0.5
alpha. Highlight `None` keeps the change bar and the colored line number and
drops every wash. `Highlight` and `Whitespace` live in the Changes options
menu and are session-scoped like Split and Unified. Highlight is
applied at paint time to cached word-level rows: switching Words, Lines, or
None requires no Git work or row rebuild and preserves the scroll position.
Whitespace changes the comparison and rebuilds rows off the render thread;
the previous rows stay on screen until the swap, and a failed dock rebuild
keeps them under an error banner.

A file tab in the dock carries git markers in a 6 px column left of the line
numbers, computed against `HEAD` off the render thread and kept current by a
block tracker that shifts blocks on every keystroke and re-diffs only the
touched blocks after a 150 ms pause. Added and modified blocks paint a 4 px bar
with radius 2 and a 1 px inset in `added_color` or `modified_color`; a deleted block
is an 8 px dot in `deleted_color` centered on the boundary, pulled down to the
first row when the deletion sits at the top. Hovering a marker widens it 3 px
to the left and shows the pointer; clicking opens a `menu_surface` popup
anchored to the block's row, 280 to 520 px wide within the editor, flipping
above the row when there is no room below. The popup names the block
(`Modified lines 12-15`, `Deleted 3 lines after 20`, `Added 4 lines`), shows
the base text of a modified or deleted block in the code font with syntax runs
on the `deleted_background_color` wash (12 rows visible, scrollable, 200 lines
shown with an `and N more lines` foot), and offers `Copy` and `Revert`; an
added block offers `Revert` alone. Escape, a click outside, or an agent write
closes it. In the Changes tab, hovering a block of a modified file shows a
`Revert` chip on the block's first row, 56 by 16 on the sidebar hover tint,
inset 10 from the right edge; the click writes the base lines back through the
atomic save path and refreshes the dock, and refuses with the error banner when
the file has unsaved changes in a dock tab or changed on disk since the build.

The file surface shares one frame, retaining the 40 px tab bar and its
26 px tabs, original spacing, typography and corner radius. A 40 px
breadcrumb toolbar spans both the editor and the tree. The breadcrumbs are the
project then each folder down to the file, 12 px, 22 px tall segments with a
4 px inset and the sidebar hover tint, separated by 18 px chevron buttons; the
row scrolls horizontally and shows its last segment when a file opens. A
folder segment reveals that folder in the tree: expanded, selected and
centered. A chevron opens a menu of 5.6 listing the folder on its left,
folders first, the open file checked; a folder entry shows its content in
place under a `Back to <name>` entry, a file entry opens the file. The listing
is read off the render thread and states `Loading folder…`,
`This folder is empty.` or `This folder is no longer available.`, capped at
300 entries. The tree starts below that toolbar beside a 1 px left rule that is
also its resize handle, at the width of 3.1. A root that cannot be read shows
`Unable to load folder.` and a `Retry` button. The tree's own toolbar is
40 px tall with a 6 px inset and 4 px gaps, and holds, in this order,
`Refresh files`, the `Search files` field and `Expand all` or `Collapse all`;
the two buttons are 28 px icon buttons with 14 px muted icons
(`menu/refresh`, `menu/expand-all`, `menu/collapse-all`), reachable from the
keyboard and labelled by their tooltip. While a refresh rereads every loaded
folder its icon turns once per 900 ms; `Expand all` opens every folder git
does not ignore, at most 2,000, and then toasts
`Expanded the first 2,000 folders`. The search field fills the rest of the
row at 28 px height, 8 px corners and a 1 px border. It searches the names of
every file of the project, read off the render thread with `.gitignore`
applied, 120 ms after the last keystroke, up to 256 characters and 200
results: the tree then shows only the matches under their expanded parent
folders, matched characters in `accent_color` semibold, with
`More matches available. Refine your search.` in 12 px muted under the
toolbar when more exist and `No matching files.` when none do. Escape empties
the field and brings back the folds of before the search. A folder being read
shows the 14 px loader in place of its chevron, still under reduce motion; a
folder whose read failed shows `Unable to load folder.` at the right of its
row in 11 px muted, and a click on the row reads it again. Tree rows are 28 px tall with 13 px labels, 14 px icons, 18 px indentation and
6 px selection corners. These dimensions follow the Codex App reference
provided for this surface and are contextual exceptions to the rail skin.

Tree rows carry Zed's version control decoration, summed from
`git status` over the tree root. The label takes `conflict_color`, then
`deleted_color`, then `modified_color`, then `added_color` for an addition or an
untracked path, and falls back to `text_color`. A file also shows a status letter at
the right of the row, 11 px bold in a 14 px slot: `!` for a conflict, `U` for
untracked, then `D` and `M` for the worktree side before the same two for the
index, and `A` for a staged addition. A directory shows a 6 px dot at 0.5
opacity in that slot instead, rolling up every descendant. Entries git
ignores, and on Windows those with the hidden attribute, show at
`DIMMED_OPACITY` 0.55 and still open; a dot file shows at full opacity, and
only `.git` stays out of the tree. An ignored folder is read and watched only
while it is expanded. The tree selects, expands the parents of and centers
the file of the active tab without taking focus, unless that file lies outside
the root or is ignored.

A right click on a row opens a menu of 5.6: `Open with Default App`, the
platform's reveal entry (`Reveal in Finder`, `Reveal in File Explorer`,
`Reveal in File Manager`), `Open With` and the editors found on the machine
(disabled when none is), then `Copy Path` and `Copy Relative Path`, then
below a separator `Send to Agent`. On Linux
the reveal asks `org.freedesktop.FileManager1` to select the file and opens
the parent folder when the service does not answer. A launch that fails
toasts the application and its error.

`Send to Agent` inserts the path in the terminal of an agent of the shown
workspace and focuses it, never submitting: `@path` for Claude Code, Codex and
Gemini, the bare path for the other runtimes, relative to the workspace root
and quoted by the runtime's rule when it holds a space. With one agent the
entry acts at once; with several it opens a submenu in the Agents order, each
row carrying the runtime logo at 14 px, the tab title and the runtime name;
with none the entry is disabled and reads `No agent in this workspace`.

A tree row drags as an `chrome_color` chip holding its 16 px file icon and its
name, and the drag opens nothing. A terminal that accepts input shows a 2 px
`accent_color` border at 0.7 and an `accent_color` wash at 0.08 while the chip is over it;
an ended or disconnected terminal shows no zone and ignores the drop. A drop on
an agent's terminal inserts the `Send to Agent` text, a drop on a shell inserts
the path with that shell's quoting, as a file dropped from the system does.

The tree button sits immediately after Editor Controls in the file toolbar.
It and `secondary-alt-f` toggle the embedded tree; on the Files tab the
shortcut closes that tab.
Opening it selects an existing file tab or creates the Files tab. Closing
the last file or Files tab closes the tree; Changes and Terminal remain
available. Selecting those surfaces temporarily hides the tree and gives them
the full dock width.
Tree visibility remains local to the active agent session.

The file header places Zed's 14 px `filter.svg` icon after `Ln` and `Col`.
Its Editor Controls menu offers Minimap, Scrollbar and Word Wrap toggles,
scoped to the open file tab. The minimap starts hidden; scrollbars start
visible; Word Wrap starts from `editor.word_wrap` (off by default) and a toggle
never writes the setting back. It is an action menu of 5.6 whose rows are
toggles. Escape, an outside click, or a second click on the trigger dismisses
it.

Word Wrap folds each line at the last space or tab that fits the text width,
or mid-word when a word is wider than the row. A wrapped tab has no horizontal
scrollbar. Continuation rows are 18 px like any other row, carry no line
number, and keep the git marker bar spanning every row of its lines. Up and
Down walk visual rows and keep the caret's column inside the row. A width
change keeps the line at the top of the viewport in place.

`secondary-f` opens the find bar in the top right corner of the file tab: a
squircle on `surface_hover_color` with a 1 px border that turns `danger_color` on an invalid
regular expression, whose message sits on its own row below. Its first row
holds the replace chevron, the query field, Match Case and Regular Expression
toggles (Aa, .*), the `N of M` count, then Previous, Next and Close. The query
is case-insensitive by default; `:120` jumps to line 120 instead. Every match
gets a translucent warm band and the current one a stronger band, both under
the selection. Enter and Shift+Enter step through matches, Escape closes the
bar and returns focus to the text. The replace row (Replace and Replace All)
is absent on a read-only file; Replace All is one undo step.

The banners above the text (read-only, changed or deleted on disk, language
server, save error, too complex to color) are 12 px rows with a 1 px bottom
`divider_color`. Their message takes the remaining width and wraps inside the dock at
any width, never clipped, and their buttons stay on the trailing edge.

Opening a file at a line or a range of lines, `:N` in the find bar for
instance, centers it and washes it with the same warm hue at 0.14. The
wash leaves on the next keystroke, click or scroll.

Resting the pointer on the editor gutter for 200 ms shows the comment button
of T3 Code's diff view: a square as tall as the row (18 px), radius 4, filled
`#009eff`, with a 16 px plus (`icons/comment-plus.svg`, 1.5 px rounded strokes)
in the code background color (`#171717` in dark themes, `white` in light
ones). It sits right after the hovered line's number, from 2 px before the
gutter edge to where the code text starts, so it covers neither the number nor
the code; the pointer keeps it shown across its whole width. The tooltip reads
"Comment on this line (drag for a range)"; the button follows the pointer from
line to line and leaves with it. A click comments that line and a
drag down or up the gutter comments the range in the comment palette below.
A right click on the text opens
a menu of 5.6: `Comment Selection`, disabled without a selection, then `Copy`,
`Paste` and `Select All`. From the keyboard, `secondary-shift-m` comments the
selected lines, or the caret's line without a selection.

The comment reproduces T3 Code's diff comment annotation, measured from its
dark capture, so it uses its own palette rather than the theme accent. Dark
themes: commented lines `#253345` with their gutter `#294665` and their numbers
in `#67a3e6`; the block `#2f3e51` with its gutter `#2e4a6a`; the field
`#364557`; T3 Code's primary blue `#376bf0`; `#a3a3a3` for the placeholder and
`Cancel`, and the hint at 0.7 of it. Light themes: primary `#1b4ed8`, lines at
0.10 of it, gutters at 0.18, the block at 0.06, a white field with a `black` at
0.12 border, `#71717a` for the muted text. In both, the gutter tint stops 2 px
short of the gutter edge, so a seam of code background separates it from the
text and the block.

The block sits under the last line of its range and spans the gutter and the
code area up to the scrollbar or minimap; the lines below move down by its
height and scrolling stays continuous. Its content is padded 12 by 14 (T3 Code
pads 12 by 12; the 2 extra pixels keep the block a whole number of 18 px code
rows, the field's rows plus 4) and holds a field and a footer 6 px apart, in
the interface font. The field is a 1 px box, radius 8, padded 9 on the sides,
3 on top and 9 below, whose text is 14 px on 18 px rows with the placeholder
"Add a comment…"; at rest its border is `white` at 0.11. It
soft-wraps and grows with its text from 3 to 12 rows (68 px at 3, as in T3
Code), then scrolls. While it has focus its border turns primary and a 3 px
inset ring of primary at 0.24 lines it. The 24 px footer carries the send
shortcut hint "⌘/Ctrl Enter to send", worded as T3 Code words it on every
platform, its ⌘ drawn with `icons/command-key.svg` at 9 px because the interface
font has no such glyph, in `LABEL_XS`
on the leading edge, then 24 px buttons 4 apart on the trailing edge, radius 6,
`BODY` medium, padded 8: `Cancel`, with `white` at 0.08 and `text_color` on hover,
and `Comment`, primary with a white label. While the field is blank the
send button is drawn as T3 Code's group opacity of 0.64 renders it: primary at
0.64 under a label of white at 0.64 over the block. The field takes focus and
is named after the range ("Comment on L12-L15"), a click anywhere in its box
focuses it, Enter adds a line, `secondary-enter` sends, Escape and `Cancel`
close the block and return focus to the text. One comment exists per tab: opening another replaces an empty one
and asks before discarding typed text. The block follows its lines through
edits and closes when all of them are deleted. `Comment` picks the agent
as the tree entry does, with the last agent chosen for the workspace first in
the list, and pastes into its terminal, in one bracketed paste that is never
submitted: the relative path with `:12` or `:12-15`, a blank line, the comment,
a blank line, then the quoted lines in a code fence tagged with the file
extension. The comment is cut at 16,000 characters and the quoted lines at
32,000, each ending with "… truncated …". The block closes once the terminal
took the text; a refusal keeps it open and toasts the reason. The large-file
viewer and the non-text previews have no gutter button.

A file tab picks its viewer by extension, then by its first 8 KB: images,
CSV and TSV tables, Markdown, archives, then text. A file nothing can show
lands on the No preview screen, centered: the 32 px file-type icon, "No preview
for this file" in `TITLE` semibold, a `text_muted_color` line with the size and the
reason, then three 26 px bordered buttons on one wrapping row, "Open with
Default App" on `surface_color`, the reveal label, and "Open With", which opens the
installed editors as an action menu of 5.6 and is disabled when there are none.
A file that vanished shows "File no longer exists." with a Retry button.

Text between 10 MB and 256 MB opens in a read-only viewer under the `chrome_color`
banner "Large file: read-only, no syntax colors", whose right end reads
"Indexing…" and then "N lines · size". Its 18 px rows reuse the editor's mono
font and gutter; a click selects a line, Shift extends the range, and the copy
refuses more than 16 MB with a toast.

The image viewer has a 32 px toolbar with a 1 px bottom border: the `W × H`
size (or "Loading image…"), then 24 px icon buttons Zoom out, the zoom
percentage in `text_color`, Zoom in, Fit and Actual size. It opens on Fit, which never
passes 100% and keeps 16 px around the image; the zoom steps by 1.25 between 5%
and 800%, and a larger image pans by wheel or drag.

Markdown and delimited files carry a 28 px eye or code toggle before Editor
Controls, labeled "Show rendered markdown" and "Show markdown source", or
"Show table" and "Show source". The table has a fixed `chrome_color` header row,
24 px rows separated by 1 px `divider_color` hairlines, a `text_muted_color` line-number column,
and columns sized from the first 100 rows between 60 and 400 px. An archive
lists Name, Size and Modified in 26 px rows, folders first, under a breadcrumb
of the archive's own folders and a Back row; Name keeps at least 120 px, so
Size and Modified shrink first in a narrow dock. Truncation and hidden columns
use the same `chrome_color` banner as the large-text viewer, whose own label
ellipsizes before its status does.

Editor scrollbars follow Zed's 15 px tracks, square thumbs with a 25 px
minimum, and a 1 px left border on the vertical track and thumb. Both axes
support centered track clicks and dragging. Git change markers occupy the
vertical track. Changes diffs keep the same vertical track permanently
enabled, with centered clicks and dragging, without editor controls or a minimap.
The track occupies its own gutter so it never covers diff content.
The minimap uses the bundled `.ZedMono` alias at 2 px, Black,
with a 1.618 line height. Its width is capped at 15% of the text area and 80
miniature columns, and it hides below 20 columns. Its viewport thumb has an
open left border; clicking centers the editor and dragging follows document
progress. Only the miniature rows in view are shaped, with syntax filling
inside the editor's existing frame budget.

### 5.5 Settings

Navigation uses the same Geist font and row scale as the workspace sidebar:
14 px text with 20 px line height, 17 px icons, 32 px minimum row height,
2 px row spacing, 8 px outer margins, and continuous corners at radius 9.
Settings search uses a 36 px capsule (`filter_field`)
with a 17 px search glyph, 15 px text, the active row tint
while focused or nonempty, the hover tint otherwise, and the same 18 px
trailing clear button. Its input stays visible at rest. The back button
follows the navigation row sizing.

Search covers page content, not only the navigation. Every setting row
carries a `SettingCopy` (title and description) declared in
`src-app/src/settings/search.rs`, which is the single source for the row copy
and for the search index. A query matches a section when it is a
case-insensitive substring of its label, its keywords, a block header, or a
setting title or description. Typing a query that no longer matches the open
section moves the panel to the first matching section in navigation order
without taking focus from the field. On the open page, section headers,
and row titles highlight the match in the match blue of 4.3 semibold, the
same treatment as the workspace filter. Rows whose copy does not match
collapse, along with the hairline between them, and a block (header plus
card) collapses when none of its rows or its header match. Dynamic content
such as agent lists, profiles, worktrees and templates follows its block. The
collapse animates opacity and measured height over 180 ms with a cubic
ease-out, retargets from the current state when the query changes, and
settles instantly under reduced motion. A page reached through a section
change shows its final state directly. When only a navigation keyword matches
the section, the page stays whole.

Navigation reuses the sidebar width: `Back to the app`, a search field, and
three groups labeled Personal, Terminal, Integrations. A navigation row keeps
the geometry of a Workspaces rail row: a 20 px color tile fills the 20 px slot of
the rail, then the 8 px title gap (`settings_nav_tile`). Each page has its own
tile under `icons/settings/nav/`: a squircle with a vertical gradient, a light
inner edge and a white Lucide glyph at 12 px, the same in light and dark. The
back row keeps a 15 px monochrome glyph centered in the slot, its top on
`sidebar_glyph_top` (`settings_nav_icon`). Pages are a centered
column built from one kit, `src-app/src/settings/kit.rs`, which every page
uses. The 26 px heading is inset 17 px to align with row labels. Sections sit
32 px apart, with a 12 px Medium heading 8 px above each card of radius 12. A row (`kit::row`) holds an optional 32 px lead
(`disc`, `avatar`, `mark_tile`), a title at 13 Medium over lines at 12 in the
secondary ink, and its control at the trailing edge; rows are split by
`kit::rule`. Switches (`kit::switch`, in
`kit/glass_switch.rs`) are 40 by 20 with a 24 by 16 white thumb inset 2, on
`#00bc7d` when on and `#e5e5e5` (light) or `#fafafa` at 0.15 (dark) when off.
Pressed, the thumb swells into a 36 by 24 glass capsule that overflows the
track by 2 px and follows the pointer; past 3 px of travel the release commits
the side the thumb is on, otherwise it flips the switch. Buttons are `kit::button_with` in the Primary, Secondary, Ghost
and Danger tones, and icon-only actions are `kit::icon_button`. Selects open a
`select_menu` under the trigger. Destructive actions use the fixed red
button. The Theme section starts with an `Appearance` row for System, Light or Dark, then
one card per appearance, `Light Mode` and `Dark Mode`, each titled at 14 px
Semibold on a 20 px line with an `Active` badge on the appearance the window
shows. The badge uses `kit::badge`. Under the title, 20 px
down, every theme of that appearance sits in one horizontal row of tiles
12 apart: a 120 by 72 tile filled with the theme's background, holding `Aa` at
20 px in its foreground, a 26 by 24 `~/` chip at radius 5 in its terminal
selection colors, a 13 by 24 cursor at radius 4 with a 7 by 2 underscore in its
`cursor_text`, and the first eight ANSI colors as 15 px dots on a 13 px pitch,
each cut by a 2 px halo of the background around the dot before it, so all but
the first read as crescents. The name sits centered 8 px below at
12 px, Semibold in the primary ink when selected, the secondary ink otherwise.
A tile keeps the default arrow cursor.
A vertical or horizontal wheel notch moves the row's target sideways
by 40 px. The row glides there with
`1 - exp(-5 dt / 0.2 s)` of the remaining distance per frame (a 40 ms time
constant), landing once within 0.05 px; every position the row takes, a glide frame,
a trackpad swipe or a thumb drag, is rounded to a whole device pixel so the
tile edges stay sharp; notches in flight add to the target,
a sideways trackpad swipe moves the row directly, a vertical one scrolls the
page, and reduced motion jumps. 15 px under the names a 6 px thumb in
`scrollbar_bar_color` (`scrollbar_active_color` on hover) shows the position and
drags. A card pads 16, 12 at the bottom. Picking a tile sets the theme of that
appearance (`light_theme` or `dark_theme`) without changing the mode, so the
window repaints only when the tile's appearance is the one it shows.
In General, the App icon row shows its four icons (Nebula, Aurora, Eclipse, Nova) at once, under
its title: a 40 px icon centered in an 88 by 64 card, 16 px
apart, wrapping when the page is narrow. The cards share the plate, the
selection ring and the centered name of the theme tiles, and picking one applies
it at once.

The Shortcuts page follows the Settings grammar of every other page:
sections of cards of rows, each row a name with its control at its end. While
a shortcut records, a status line under the title reads
`Press the new shortcut. Escape cancels, Backspace removes it.` (`Delete` on
macOS), and when the pressed chord belongs to another action it reads
`{keys} is already assigned to {action}. Press it again to reassign.` in
`conflict_color`, a second press of the same chord taking it. `Restore defaults`
(a `ghost_icon_button` with the undo glyph) sits at the heading's trailing
edge, shown only while a binding differs from its default, and resets every
binding at once. Under the heading, 16 px below the heading and 20 px above the first section, the
page's search field is the shared `filter_field`
(`FilterFieldStyle::palette`: a 34 px well of `text_color` at 0.07, radius 9, 14 px
text) reading `Search by name or keys`, with the clear button and, at its
trailing edge, a 24 px `Find by keys` toggle inset 5 px on its three sides at
radius 4, concentric with the well (9 = 4 + 5), holding the 14 px keyboard of
`keyboard-keys.svg` in `text_muted_color`, `accent_color` over `accent_color` at 0.15 while armed.
That glyph is the settings keyboard without its cable, redrawn so its ink is
centered in its box like the search glyph's, since the cable pushes the
keyboard body 2.5 units low. The query is
parsed rather than matched as text: each token that reads as a chord
(`ctrl+shift+d`, `Shift+Ctrl+D`, `cmd-k`, `⌘⇧D`, or modifiers alone such as
`ctrl+alt`) is compared with every binding as a keystroke, whatever the order
or spelling of its modifiers, `cmd` reading as the platform key on macOS and as
Ctrl or Super elsewhere; the other words go through the command palette's
matcher over the action, then its keys, then a subsequence of the action, then
its section and action id, and `unassigned` finds the unbound actions. With a
query, sections and their rows are ordered by how well they match (exact chord
before a chord within a larger one, then the palette's ranks), the matched
characters of each action and section name and the matched chord in its
recorder take the semibold `filter_match_color`, the first row carries the
keyboard cursor, and the note reads `Showing {n} of {total} shortcuts. Press
Enter to change the selected one.` As the query changes, the rows and
sections that leave fold to nothing in place and fade while the ones that
arrive unfold from nothing, over 180 ms with a cubic ease-out, the motion of
the sidebar filter and of the Settings search (`TRANSITION_SECONDS`); the
hairline between two rows follows the smaller of them, the gap above a section
follows it, and a new query reverses every row from where it stands. With
Reduce motion the list changes at once. Armed, the toggle empties the field, its
placeholder reads `Press the keys to look up…` and the note
`Press the keys to see what they do. Escape cancels.`; the next chord fills
the field and disarms it. A printable key pressed anywhere on the page starts
a search, `Ctrl+F` (`⌘F` on macOS) selects the field, Escape clears the query
and then leaves the field, and the Settings search in the sidebar, which also
finds each shortcut and opens this page, hands its query to the field; a query
that names the page itself (`keyboard`, `shortcuts`, `hotkey`) hands none.
Each section is its group's name at 11 px in
`text_muted_color` on a 16 px line, then, for a context-bound group, the context as a
sentence on a second line at 0.7 of that ink (`While a pane has focus.`), then
8 px, then one `kit::group` card whose 44 px rows are separated by
`kit::rule` from edge to edge; sections are 24 px apart and they never fold.
A row is the action at 12 px Medium in `text_color`, truncated with its full text in
a tooltip and never narrower than 96 px, and its control 16 px after it: a
24 px recorder button filled with `text_color` at 0.06, the
fill of `soft_skin` so it reads on any card surface,
showing the chord as one run of 12 px Medium text, alternate chords separated
by a regular `or` in `text_muted_color`, or a muted `None` when unassigned. A key
sequence shows its keys apart (`Ctrl+B C`), and a key of a mode follows the
mode's name (`resize: Left`). A
binding that differs from its default puts a `Reset` ghost button at 12 px
Medium in `text_muted_color` 8 px before the recorder. Clicking the recorder records:
it reads `Press a shortcut…` over the system blue `#007aff` at 0.12 inside a
1 px ring of that blue, a held conflicting chord shows in `conflict_color` at
0.14 with its edge at 0.5, and clicking it again or anywhere else cancels.
Up and Down move a keyboard cursor through the visible rows, from the field
as from the page, drawn as the
focus ring of the Usage page around the recorder and scrolled into view with
its section header for the first row; Enter records the row under it, or the
first result of a query. A query
that matches nothing centers a 20 px keyboard glyph over one 12 px muted line
that quotes it, 48 px below the field, with no card; a lone complete chord
that nothing uses reads `Nothing uses {keys}` over `It is free to assign.` at
0.7 of that ink. The list shows no scrollbar, like
every Settings page, and the last section keeps 32 px below it. A wheel
notch glides
instead of jumping: it moves the list's destination by GPUI's 60 px (three
20 px lines), and the list closes on it exponentially with a 60 ms time
constant, so successive notches pile up on the destination and the list
settles on a whole device pixel about 250 ms after the last one. A
touchpad or a touchscreen follows the fingers, one position per frame, and on
Linux a lifted stroke coasts to a stop; on macOS a notch lands at once, as
the system does. The keyboard cursor glides its row into view the same way.
Every other Settings page scrolls the same way, without a scrollbar or its
gutter, and so do the markdown viewer, the diff body, the code editor and the
file tree, all on the terminal's model (`crates/paneflow-scroll`); each of
those four keeps its own notch distance, three lines of its own text. With
Reduce motion every one of them lands at once
(`src-app/src/widgets/smooth_scroll.rs`).

The Agents page (`src-app/src/settings/tabs/agents/`) follows the same list
and drill-in grammar for the agents found on PATH. The heading is followed by
one 12 px muted intro line and one card of inset rows (squircle 14 in 6 px of
padding): the 24 px logo, the name at 13 Medium over `{binary} {version}`,
its profile count, and `Hidden from the picker` at 11 muted, then
`{version} available` after the 12 px up arrow when an update exists (a
spinner while it runs), the picker toggle, and a chevron. A hidden agent dims
its logo to 0.45 and its name to `text_muted_color`. Agents that are not installed sit
under the `Not installed` eyebrow with their count, as one card of 16 px logos
at 0.55 beside their 12 px muted names, wrapped with 14 px gaps, each naming
the binary it looks for in a tooltip; no row, no folding. With no agent on
PATH, a welcome card says `No coding agent on your PATH` at 14 Semibold over
one 12 px muted sentence and the same strip, centered. Profiles whose agent is
not installed, or that cannot be read, are listed under `Other launch presets`, and
their editor keeps the base agent select. `Permissions` closes the page.
An account named by its email shows the address hidden
(`settings/private_text.rs`): a stand-in of the same length, its letters
drawn from a hash of the address and its `@ . - _ +` kept in place, blurred
by 32 copies on a 4 px Vogel disk at 0.08 each, so the real address is never
painted while hidden. A click, Enter or Space shows that one address and
another hides it, unpersisted; the change blurs or sharpens the real text over
180 ms with a cubic ease-out (at once under reduced motion) before the
stand-in takes its place. The usage bubble of 5.6 never shows an address.

Clicking an agent opens its page under an `Agents › {name}` breadcrumb, and
Escape closes the profile editor or the update method select, then returns to
the list. The page stacks, 24 px apart: an identity card (16 px padding) with
the 28 px logo on a 48 px plate (`text_color` at 0.06, radius 12), `Version {n}` at
14 Semibold over the update status at 12 (`deleted_color` on failure) and, while
an update is pending, the open sessions it will not reach, then `Update to
{n}` (inverse fill, up arrow) or a spinner at its trailing edge. Under
`Installation`, one card holds `Update with` (a 220 px select, only when
several methods apply, with its errors and second copy warning), `Update
command`, and `Location`, the last two in the terminal font with a copy
button. Under `Integration`, `Hooks` carries its toggle. Under
`Profiles`, with a soft `New profile` once one exists, inset rows show each
profile's name over its variables and arguments as chips, and a pencil
appears on hover; with none, one row offers `New profile`. Clicking a row
swaps it for the editor, a squircle 14 of `text_color` at 0.04 with 12 px padding:
`Name`, `Variables`, `Arguments`, the `Launches {command}` preview or the
error, then `Delete` (a ghost in `deleted_color` that asks again as the red
`Delete profile`), `Cancel`, and the blue `Save`.

The Spaces page is a list that drills into one page per space. With no space
yet, the heading stands alone over a welcome card: the `Default` plate and the
blue, green, and magenta plates at 36 px, each in a 3 px ring of the card
surface and overlapping by 12 px, then `Keep your contexts apart` at 14
Semibold, one 12 px muted sentence capped at 380 px and centered, and preset
chips (`Work` blue, `Personal` green, `Client` magenta, then `Custom` with the
add glyph). A chip is a squircle 14 of `text_color` at 0.06, holding a
14 px mark and a 12 Medium label, its mark side 2 px tighter than its text side.
A preset creates that space with its color and opens it; `Custom` creates the
next `Space {n}` and focuses its name. Once a space exists, the heading carries
a `New space` button at its trailing edge, preceded by the limit reason once 9
spaces exist, and one 12 px muted intro line follows. One card lists `Default`,
then every space, as inset rows: squircle 14 inside the 6 px card padding, so
they sit concentric in the 20 radius card, with a 24 px mark, the name at 13
Medium over one muted line (the workspace count, the email or folder of each
account the space sets, then the count of its other variables), and a
chevron. A row
shows `Hooks not added` in `deleted_color` when Paneflow could not add its hooks
to one of the space's accounts, or the count of environment warnings after the
amber triangle. `Default` has no chevron and does not open.

Clicking a space opens its page, and the heading becomes a breadcrumb at 26
Semibold: `Spaces` in `text_muted_color` (`text_color` on hover, back to the list on click), an
18 px chevron, and the space name truncated. Escape steps back: it closes an
account menu, the environment editor or the delete question first, then
returns to the list. The
page stacks, 24 px apart: an identity card (16 px padding) with the 56 px mark
and, beside it, the name field (32 px tall, 14 Medium, 320 px at most) over the
color marks at 16 px in 24 px circular targets, the first one aligned with the
field edge: an outline for no color, then one plate per color, fixed across
themes. `Remove image` sits at the trailing end of the color row while an
image is set. The mark wears a 22 px badge at its bottom right (card surface
ring of 2 px, `text_color` at 0.14 inside, an 11 px add or pencil glyph), and hovering
it lays a black scrim at 0.5 with a white 18 px pencil over it. Clicking it
opens the system file picker; the chosen image is decoded off the render
thread, oriented, cropped to its centered square, scaled to 96 px, and stored as
a PNG in the home's `avatars/` directory, which the mark then draws in a circle
with the color as its loading and fallback state. Under the `Accounts`
eyebrow, one card holds a row per account agent that is installed or that the
space already sets (Claude Code, Codex): the 18 px logo, the name at 12 Medium
over a state line, then card buttons and a 220 px select at the trailing edge.
The state line names the default account (`Your default account, {email}`),
the chosen account's plan and meters, `Checking {folder}…`, or, in
`deleted_color`, `No account is signed in to {folder}` beside `Sign in`. While a
sign-in runs it reads `Finish signing in in your browser` beside `Open the
page` and `Cancel`, and Claude's code field opens under the row at the text
column. A missing or failed hooks install adds a second line with `Add hooks`
or `Retry`. The select lists `Default` with the default account's email, each
signed-in account (its email, then its plan or state in `text_muted_color`), the space's
folder when no account matches it, and `Add account…` behind an add glyph;
the agent's default folder is never offered. Under the `Environment`
eyebrow, with a soft `Edit` at its trailing edge, a card lists the variables
other than the account keys in the terminal font at 11 px, name in `text_color` on a
180 px column and value in `text_muted_color`, with a secret value masked and an empty one
reading `Turned off` for a credential, `Empty` otherwise; with none, one row
says so and offers `Add variable`. Editing swaps the list for one plain intro
line, `Name` and `Value` column labels at 11 Medium `text_muted_color`, and the fields,
with `AWS_PROFILE` and `work` as example placeholders, `Add variable`,
`Cancel`, and the blue `Save`; the first field takes focus. Warnings follow the
card. A credential that Paneflow's environment sets warns only when the space
sets that tool's account, and carries `Turn off {KEY} here`, which adds the key
with an empty value. The last card holds `Delete
space` over the fate of its workspaces and a `Delete` ghost in `deleted_color`;
the confirmation asks `Delete {name}?` beside `Cancel` and the red `Delete
space`. Buttons inside a card are squircle 14 of `text_color` at 0.06,
because `surface_hover_color` vanishes on the dark card. Errors read in `deleted_color` and
warnings in `text_color` after an amber glyph, because the fixed red and
`modified_color` fall under 4.5:1 as text on the light card.

The Workspaces page follows the same list and drill-in grammar for workspace
templates (`src-app/src/settings/tabs/workspaces/`). With no template, a
welcome card shows the artifact itself: a 184 by 112 plate (`text_color` at 0.04,
radius 13, 5 px inset) holding a main tile with the first visible agent's logo
at 24 px beside a command tile and a shell tile (`text_color` at 0.07, radius 8,
16 px glyphs), then `Open your whole setup in one click` at 14 Semibold, one
12 px muted sentence capped at 380 px, and three preset chips in the Spaces
chip skin: `Agent, server, shell` (Main left: the agent, `bun dev`, a shell),
`Two agents` (side by side, the first two visible agents), and `Blank` (one
shell, add glyph). Each chip's mark is a 16 by 12 miniature of its layout.
Once templates exist, the heading carries `New template` (inverse fill), which
creates a blank template, opens it, and selects its name, then one 12 px muted
intro line and one card of inset rows (squircle 14 in 6 px of padding): a 40 by
28 layout miniature (`text_color` at 0.06, radius 7, cells at 0.24), the name at 13
Medium over `{folder with ~} · {n} panes` at 11 muted, the 14 px logos of its
agents (three at most), and a chevron.

A template page has the 26 px breadcrumb of the Spaces page with `Launch`
(inverse fill, play glyph, disabled without panes) at its trailing edge.
`Launch` opens the project folder as a workspace when it is not open yet (the
folder is probed off the render thread), runs the template there, and closes
Settings on it. The page stacks, 24 px apart: an identity card (16 px padding)
with the 32 px name field over a ghost folder button showing the path with
`~`; the `Layout` eyebrow, whose trailing edge holds four full-radius 28 px
pills, each an 18 by 12 miniature of a preset with its name as the tooltip,
and a soft `Add pane`; a card whose 6 px inset holds the layout canvas, 196 px
tall (264 from five panes, and never less than 52 px per stacked row), drawn
from the template's own layout tree. Each pane is a tile (squircle 14,
concentric with the card, `text_color` at 0.045, 0.075 on hover, gaps of 6). A tile
84 px tall or more stands upright: its agent logo or command or shell glyph at
20 px over its name at 12 Medium and what runs in it at 11 muted, centered. A
shorter tile, such as a row of a stacked layout, lies flat: an 18 px glyph,
then the name over what runs in it, left-aligned, 14 px from the edge. The
second line is dropped when it repeats the name. Clicking a tile selects it:
`text_color` at 0.08 inside a 1.5 px ring of `text_color` at 0.4. Under the
`Pane · {name}` eyebrow, with a `Remove pane` ghost in `deleted_color`, one card edits the selected pane: `Runs` as an `Agent` |
`Command` | `Shell` pill group, then the agent select (logo, name) and
`Prompt`, or `Command`, then `Name` and `Folder`. The last card holds
`Duplicate template` and `Delete template`, whose confirmation reads
`Delete {name}?` beside `Cancel` and the red `Delete template`. Nothing on the
page has a Save button: a text field commits on Enter or when the pointer goes
down anywhere else while it has focus, and every pill, tile, and select writes
at once. An invalid value keeps the previous one on disk and explains itself
in `deleted_color` under its card. Escape closes the agent select, then the
delete question, then returns to the list.

A space plate (`space_avatar`) follows the abstract plates of paneflow.dev:
a duotone of one dark mineral ground and one luminous ink, mixed in OKLab,
lit by a long-exposure streak. A main band 0.17 wide runs along the plate's
angle with a thin echo below it and a wide halo around it; value noise
stretched along the band smears it and breaks it, and a grain of 0.022 in
lightness settles over the whole. The pairs are Default bone `#ddd5c8` on
`#1d1a22`, Red oxide `#e07a52` on `#22101c`, Green moss `#a8c98f` on
`#142e25`, Yellow ochre `#e6a85a` on `#2a180b`, Blue slate `#8fa6f0` on
`#121c40`, Magenta plum `#d9a0e8` on `#221030`, and Cyan ice `#9fd6e0` on
`#0f2633`. Each plate is drawn at twice the size it shows, at least 16 and at
most 256 px, with 2 by 2 subsamples per pixel and only the noise octaves that
size resolves, then cached per color and size, because GPUI scales an image
without mipmaps and a large plate shrunk to 16 px aliases into hard stripes.
While a plate loads, the mark shows its ink mixed 45 percent into its ground.

The Usage page (`src-app/src/app/usage/page.rs`), under Integrations after
Agents with the 15 px `chart-bar-line` glyph, has the kit heading
with `Updated {relative time}` at 12 px in the tertiary ink and a `Refresh`
icon button at its trailing edge, which reprobes the accounts, over the page
description. Under the `Plan limits` eyebrow,
one kit card as wide as the column stacks a `kit::row` per account, split by
`kit::rule`: the 32 px agent logo, the bubble's heading at 13 px Medium, then
one line per window, 4 px apart: a `kit::fluid_meter` and the reset time
(`Sun 11:00`) at 11 px tertiary, right-aligned in an 88 px slot. The full reset
sentence is the line's tooltip. Emails and pace warnings stay out: the meter
ink carries the level. An account without data shows the state text of the
bubble instead of its meters. When accounts of both agents exist, or the only
agent with an account is hidden from the sidebar, a `Sidebar` eyebrow follows
with one kit card: a row per agent
(the agent's 32 px mark tile, `{Agent} in the sidebar`, one line, the kit switch)
that writes `usage.sidebar_agents`. The card always shows
every account, whatever the switches say. Tab reaches the switches after
`Refresh`, Enter or Space flips the focused one, and focus draws a 1.5 px
`text_color` capsule ring at 0.35, 3 px outside the switch. With no account,
a single card says so over a link row to Settings › Agents.

The General page holds `Defaults` (the editor and on-quit selects as kit rows)
and `Notifications` (the native notifications switch).

The Devices page (`settings/tabs/devices.rs`), under Personal, has three
sections. `Relay` is one `kit::stacked_row`: the title, a state line, the reason
of a failure in `ink.danger`, then the 32 px mono address field over the row's
width, `Save` (`Check again` once the field shows the saved address) and
`Remove` in the Danger tone. When the relay does not list this server, a second
row gives the `paneflow-relay allow` command in mono with `Copy command`.
`Pairing` holds the link and its QR code, or the device that waits, with its
code as a mono `kit::headline`, and the row that pastes a link from another
server. Without a relay or a direct address, `Create link` is off and the row
says to set a relay first. `Paired devices` lists who can reach this server.

The Shells page (`settings/tabs/shells.rs`), under Terminal, opens on the page
description. `Startup Command` holds the `New tabs open` select: Default, the
shells, then `Custom Command…`, which adds a `Command` row with a mono input
and `Save`. `Shells` is one kit card with a row per shell: the 18 px mark, the
name, then the program in mono tertiary (` *` for an administrator shell),
`Edit` and a remove icon button. `Add Shell…` (primary) and `Reset…` sit 12 px
under the card. The editor, `Remove` and `Reset` are kit dialogs. The new tab
menu lists the shells after a separator.

### 5.6 Menus, selects, tooltips

Every menu in the app, context menus, title bar menus, sidebar and dock
menus and their submenus, is an action menu (`ui_primitives/action_menu.rs`),
and select popups share its skin through `select_menu`, `select_option`,
`menu_panel`, `floating_menu_panel`, `menu_row` and `menu_divider` in
`settings/components.rs`. The geometry is the same in every
interface style: radius 6 with circular corners on the menu surface fill
(`select_menu_surface`, or a host fill such as the Agents rows menu), a 1 px
`text_color` edge at 0.12, one shadow (0 8 24 black at 0.50 in dark, 0.18 in light),
4 px of padding, and 26 px rows at radius 4 with no gap. A unit test in
`settings/components.rs` checks the geometry. The panel fill stays opaque.
Menus are monochrome. A row reads a 24 px leading inset, or an 8 px one before a glyph,
the label, then its trailing marks. The selection mark sits in the trailing
column the submenu chevron uses, 12 px inside the row's end: a vector
check, about 7.5 by 5.5 px with a 1.5 px stroke (`icons/menu/check-mark.svg`,
12 px), in `text_color` on a toggled item, a 6 px `text_color` dot on the
selected item of a radio group. Action menus, settings selects, and the
branch picker reserve the leading inset for glyphs. A menu whose rows
carry glyphs drops the gutter for an 8 px inset. The glyph takes a
16 px column and draws Lucide at 8 pt (10.7 px), in
`text_muted_color` at 0.8 (a Lucide stroke glyph from `icons/menu/`, or an
editor or agent logo drawn as a mask in the same tint, never its brand
colors; a space keeps its own mark), and the column ends 4 px before the
label. The label is 13 px Regular in Geist. Trailing marks
start 32 px after the label at the least, 8 px apart, and end 12 px inside the
row: a muted value (`detail`), a global shortcut at 12 px in `text_muted_color`, and the
14 px submenu chevron. Mnemonic letters are not drawn. Hover and the keyboard
highlight share one `text_color` wash at 0.09, and a pointer move clears the
keyboard highlight so only one row is lit. Dividers are `text_color` at 0.12, inset
8 px, with 4 px above and below; group headings are 12 px Medium in `text_muted_color` on
a 26 px row aligned with the labels. Disabled rows stay in place at 0.4
opacity. Destructive rows (closing a
workspace, a tab or a pane, removing a worktree) keep the regular colors and
carry no mnemonic, so a stray key cannot run them. An action menu fits its
width to the widest row, measured in Geist, between 160 and 320; select popups
run from 200 to 280; an action menu list scrolls past 560 px, a select past
400.
A root menu of five items or more opens with a search field above its rows,
28 px tall at radius 4, a 1 px `text_color` edge at 0.12 over a `text_color` wash at 0.03,
8 px of padding and a `Search` placeholder in `text_muted_color`. Typing filters the rows
as in the command palette (`command_palette::matcher`), sets the matched
characters in Semibold, hides dividers and headings, highlights the first
match, and shows `No matches` when nothing is left; Backspace edits the query
and Escape clears it before it closes the menu. A smaller menu shows no field.
An open action menu takes keyboard focus and gives it back when it closes:
Alt and a row's mnemonic letter runs it, and so does the bare letter in a
menu without a search field; Up, Down, Home and End move the highlight across
the enabled rows shown and wrap, Enter or Space (with an empty query) runs
the highlighted row, Right or Enter opens a submenu and Left or Escape closes
it, and Escape or a press outside closes the menu. Toggles keep the menu
open. A submenu opens on hover or click 4 px beside its parent, on the side
that fits in the window, with its first row level with the row that opened
it.
Panels that are not menus, the pane palette list and the theme picker, keep the 28 px
`select_item` row. Tooltips are squircle 14 on the title
bar color, padding 8 by 6, small text, shown after 800 ms through
`delayed_tooltip`.

The usage bubble opens from the sidebar capsule of 5.2: a 284 px
`menu_surface` whose bottom edge sits 52 px above the sidebar's, revealed with
`menu_reveal`.
Escape, an outside click, or a second click closes it and returns focus to
the capsule. Inside the surface it speaks the Settings › Agents type and inks
of the kit (`settings/kit.rs`) at menu density, without a card: every line
starts on one 10 px content inset. Its header pairs the `Plan usage` title
(13 Medium) with `Updated {relative time}` in a 12 px tertiary `kit::line`,
taken from the oldest snapshot shown. One row per account follows, padded 8 px
vertically, the active space's accounts first, split by `kit::rule`: the 16 px
agent logo, 8 px before the agent name in 13 Medium (`{agent} · {account}` with
the profile or space name only when the agent has several accounts, the account
folder when that name is an email), then 4 px
lower the account's windows, 4 px apart, each a `kit::fluid_meter` (52 px
label, a bar that fills the row, 34 px percentage) with the reset time in its
tooltip. Emails and plan names stay out of the bubble: Settings › Agents
shows them, and the meter ink alone carries the level here. An account without limits shows one tertiary
sentence that says why and names the fix (no snapshot yet, API key billing,
no limits reported). A `kit::rule` with 4 px above
and below separates the accounts from the last row, a 28 px menu row
`Open usage settings` at 13 px with a 12 px tertiary chevron and the kit hover
tint, that opens Settings › Usage. The list scrolls past 420 px with the header
and the last row fixed. Up and Down move a 1.5 px `text_color` ring at 0.35 across
the accounts and that row; the account under it shows its reset times, and
Enter or Space on the last row opens Settings › Usage. The hover and
the ring are concentric with the bubble: their radius is the bubble's resolved
radius minus its padding (14 - 4 = 10), never the menu row radius.

### 5.7 Palettes

The pane palette fills an empty tab named
`New pane` with a centered 260 px column: a 13 px Semibold title, an
optional branch row, one 34 px row per preset with its 14 px agent mark and
a `not installed` marker at 10 px where the binary is missing, and an inline
error in `deleted_color` at 11 px. The branch row's menu opens with a
`New branch…` item above a hairline; picking it retitles the column `New
branch` with a 20 px back chevron at its left edge and replaces the row with
an unlabeled form: a 28 px framed input (6.3) with an 11 px branch
mark and the `Branch name (optional)` input, under it a 28 px quiet row
`from <branch>` with a chevron (filled at `text_color` 0.05 on hover or while its
select of the repository's branches is open, defaulting to the project's
checkout), a `Worktree` row of the same shape with a 26 by 16 toggle and a
10 px muted caption (`separate folder`, or `switch this checkout` when off,
persisted as `worktrees.for_new_branches`), under it the 10 px muted
destination path of the worktree to be created while the toggle is on
(elided from the left of the row when it overflows), a hairline, and the eyebrow
`Open with` over the presets. Escape or the chevron folds the form back; a preset
creates the branch and its worktree, then opens there. An empty name starts
a detached checkout at the base. The `Create branch
here…` prompt that names it is a 420 wide card on the overlay surface, radius
10: a title, one line of context, the name field as a framed input, a `Create branch` button
filled with `accent_color` at 0.15, and the hint `Enter creates · Esc cancels`. The
command palette docks 96 from the top of the window, with no scrim, on the
compact panel it shares with the file finder, the `Clone repository` dialog,
the prompts of scripts and agents, and the path picker (`ui_primitives/compact_pick.rs`): the menu surface at radius 10, a 1 px
`divider_color` edge and a shadow 6 px down with an 18 px blur at 0.3. It is
560 wide and never resizes while navigating. The field is a filled well, the
0.07 `text_color` tint at radius 6, 30 px tall in a 4 px margin, with a 13 px
muted `tool_search.svg`, 13 px text and a clear button; a scope shows as a
22 px chip inset 4 on every side. Rows are 28 px tall and touch, in a
`uniform_list` of fourteen whole rows at most, fewer in a short window. A row
holds an optional 13 px muted glyph under the field's own, the label at 13 px,
the current value or binding muted, and a chevron when it opens a scope or a
category. The selected row takes `overlay_tint_color` at 0.12 at radius 6.
Matched characters take `text_color` and a medium weight, the others
`text_muted_color`. The rest of the selected label is written after the typed
text when it continues it; Tab writes the label in the field, or opens the row
when it has a chevron. Page Up and Page Down move ten rows, a moving pointer
selects the row under it without previewing its value, the pointer is the
arrow, and nothing animates when the panel opens.
With an empty query the palette opens on its categories (Panes, Tabs,
Workspaces, Sidebar, Terminal, Markdown, Agents, Appearance, Paneflow), each a
row with its 14 px glyph and a chevron, hidden when none of its commands
applies. Above them sit the contextual commands that apply right now (a
pending agent write, a conversation notice, an open search). A category opens
like a scope, with its title as the chip, and its query filters only that
category; typing at the top level searches every command. Escape or Backspace
on an empty query steps back one level. Typing filters
on whole words, arrows move, Enter dispatches, and the palette never lists
itself. The path picker is the same compact panel at the
terminal cursor, 300 px wide. It opens 4 px under the cursor, or
above it when the space below cannot hold ten rows and there is more above;
the field is then last and the rows run upward from it. The field, the
rows and the match colors are the palette's; the field text sits 35 px in, so
it starts at the cursor's column, and rows have no icon. Nothing animates when the panel opens or its list
changes. It lists one folder in alphabetical order, folders and files mixed,
dotfiles only for a name that starts with a dot. The word before the cursor
fills the field when it names something in its folder. The panel waits up to
150 ms for the folder before it shows, and the previous rows stay up to 150 ms
while another folder loads, so a fast disk never flashes `Loading…`. The rest
of the selected path is written after the typed text. Tab puts that path in the
field, and Enter or a click inserts it: only its missing end when it continues
the word, otherwise the word is erased first. The arrows stop at the ends, Page
Up and Page Down move ten rows, a moving pointer selects the row under it, and
Escape, a click outside or the shortcut again closes the panel. Its pointer is
the arrow. A prompt puts its question in
Semibold, its optional body and the muted line that names who asks above the
field, at the field text's size, and keeps the palette's keys; Tab completes a
choice and never answers. The clone dialog is the palette's compact panel: a field reading `Provide repository URL or pick
a repository source.`, then its rows with a 13 px glyph, the label, and a muted
group name on the trailing edge. Enter and a click run the selected row, Tab
opens GitHub or completes a repository name, and the other keys are the
palette's. With nothing typed the single row is `Clone from GitHub` in the `remote
sources` group; a typed URL becomes a `Clone <url>` row and Enter clones it.
Picking GitHub swaps the field for `Repository name (type to search)` and
lists the repositories `gh repo list` returns, one row per `owner/name`,
filtered on whole words; Escape steps back to the sources, then closes.
An error replaces the rows with one 13 px red line. A running clone replaces
them with a progress block: `Cloning <name>` at 12 px with the percentage at
11 px muted on the trailing edge, a 4 px full-radius track in the 0.10 `text_color`
tint filled in `#3fa266` from the left, and an 11 px muted line naming git's
phase and throughput. Before git reports anything a 30% `#3fa266` segment
sweeps the track on a 1.4 s ease-in-out loop. The percentage weights git's
phases: enumerating and counting 0 to 5, compressing 5 to 10, receiving
objects 10 to 80, resolving deltas 80 to 95, updating files 95 to 100. Enter
asks for a destination folder and clones into it; Escape is ignored while a
clone runs. A target on GitHub, whether a `github.com` URL, an `owner/name`
shorthand, or a row of the list, clones through `gh repo clone`, which
carries gh's credentials for private repositories and adds an `upstream`
remote on a fork; when gh is missing or signed out the clone falls back to
`git clone`, expanding the shorthand to `https://github.com/owner/name.git`.
Every other target clones with git.

### 5.8 Feedback

Toasts appear one at a time at the bottom right. The 12.5 px message wraps
beside the actions. In Rounded, the fill and Glass edge follow the same
capsule as a selected sidebar tab, even when the message spans several lines.
The toast grows on both sides to keep the first and last lines clear of the
curved ends. Rounded action labels use 12 px Medium on `text_color` at 0.08
with the shared button hover.
A success toast carries no icon; error messages are detected
and get the 15 px error icon. The release toast is an ordinary toast: the line
`Updated to Paneflow x.y.z` and a `View release notes` action that opens
`paneflow.dev/docs/changelog/<tag>` and dismisses it. It lands 1500 ms after
boot, once the window is painted, and holds four times the default.

Terminal connection notices stay centered 10 px above the bottom of their
pane, up to 420 px wide. They share the toast surface, padding, and Glass
setting. In Rounded, their actions use the same capsule buttons as toasts.
Notices about saved state or revoked access wrap within the pane. Other
messages truncate to leave room for actions such as `Retry` and `Restart server`.

Empty states
(`panel_empty_state`) center an 18 px muted glyph, an optional 14 Semibold title, and a 12 px muted message; the
glyph spins while scanning. A pane whose type has no interface this window knows holds one
(`surface_ui.rs`): the `package` glyph, `Cannot show this pane`, and a line that names the type
and the interfaces it needs.

When the server sets part of the saved layout aside, the window says so once in the layout
notice dialog of 3.3.

### 5.9 Onboarding and empty states

With no workspace open, the panel shows the empty state. Paneflow never
fabricates a workspace from the directory it was launched in.

The empty state fills the panel with the terminal background and centers one
column with a 6 px gap: a 32 px muted terminal glyph, `No open session` at
18.7 Semibold, one 13.3 px muted line, and one secondary `New session` button
whose tooltip is its binding. It offers a single action: folders, clones, and
commands stay in the sidebar and the command palette. `secondary-1` to
`secondary-5` still open the recent workspaces, from `~/.paneflow/recents.json`.

The onboarding takes the place of the empty state on a first run: the server
answered, it holds no workspace, and the machine has no recent workspace.
`~/.paneflow/onboarding.json` keeps the outcome (`pending` with its step,
`done`, or `not_needed`), so a walkthrough left halfway resumes on its step.
`Open onboarding…` in the command palette opens it again over the current
workspace, and choosing a workspace puts it away.

| Step | Content |
| --- | --- |
| Welcome | App icon at 192, title at 34 Bold, a large primary `Continue`, a `Skip for now` link |
| Styling | A preview of the app, then color scheme, interface style, background, the Glass switch, and the theme strip of the shown appearance. A choice applies at once |
| Integrations | A demo of an agent at work in Paneflow, then a bar that installs the skill for every supported agent on the machine |
| Migrate | The path from the old terminal to Paneflow through the chosen agent, the installed agents, `Copy Prompt`, and `Skip`. Left out when no other terminal has a config file |
| Devices | One session at work on a monitor and a laptop at once, then a bar with `Set Up Now…`, which opens Settings, Devices |
| Finish | The app icon among agent tiles on the sky, up to three bindings as keycaps, `Start Using Paneflow` |

- The page carries the header of a pane: the monochrome Paneflow mark at 16,
  `Get Started with Paneflow`, and a close button that puts the onboarding
  away. The title stays the same on every step.
- With the tabs above or below, the workspace button reads `Onboarding` and the
  bar shows one selected tab, `Welcome, <user>`, with the Paneflow tile of
  icons.paneflow.dev. Its close button also puts the onboarding away. New tab
  is off while the page is up.
- The column is the panel width less 40, between 260 and 560, centered both
  ways, in a page that scrolls when it is taller than the panel.
- Heroes are 72 px settings tiles. Titles are 26 Bold and subtitles 15 muted.
- Content sits in a card with radius 10 on `text_color` at 0.025.
- Buttons are pills: 32 high, 40 when large.
- The Styling card has radius 20, padding 20, and `text_color` at 0.04. Its
  preview is 520 by 236 with radius 14 and a 1 px black or white edge at 0.1.
  It shrinks to 164 high before the page scrolls.
- Integrations has no hero: its card starts with the demo. The card has radius
  24, padding 10, and `text_color` at 0.04. The demo is 540 by 300 with radius
  14, on the sky of the current appearance, and shrinks to 200 high before the
  page scrolls. Its window follows the interface style.
- The demo shows one pane until the skill is installed. The install then opens
  Codex on the right (420 ms) and a terminal below it (after 340 ms), and the
  first agent reports each step. It plays only after an install on this page.
  With reduced motion, or a skill already installed, it shows the final state.
- Migrate has no hero and uses the same card. Its scene is 540 by 250 on the same
  sky and shrinks to 176 high before the page scrolls. On the left, a 202 by 146
  card shows the first terminal found, its real file name, and three example
  bindings in its syntax, with `+N` when there are more terminals. On the right,
  the same bindings in `init.lua`. The chosen agent sits between them in a 64 px
  circle.
- A new agent replaces the old one in the circle in 300 ms: both change scale
  from or to 0.25 and fade. White dots run from the terminal to Paneflow for
  2.7 s after a choice, then for as long as the agent works. They move 20 times
  per second, never on every frame.
- Devices has no hero and uses the same card. Its scene is 540 by 300 on the
  same sky and shrinks to 200 high before the page scrolls. The hardware is
  aluminum, silver in light and gray in dark, with a thin bezel, a faint glare,
  and a shadow on the ground. The panes on both screens are live UI in the
  current theme and interface style.
- The session plays when the step opens: five parts fade in over 300 ms each, at
  the same moment on both screens, and the last one lands after 3.6 s. `Play
  again` replays it. The window redraws only during a fade. With reduced motion,
  the session is complete and `Play again` is gone.
- Finish starts with the same card, above the title. Its scene is 540 by 244 on
  the same sky and shrinks to 160 high before the page scrolls. The app icon sits
  in three pale rings, between six tilted agent tiles. Under the scene, the
  bindings share one row, or stack when the column is under 480.
- When the step opens, the icon lands from 1.12 in 500 ms, the tiles fly out from
  the center in 600 ms, 40 ms apart, and the rings spread in 1 s. With reduced
  motion, everything is in place.
- A keycap is 24 high with radius 7, a 1 px black or white edge at 0.1, and a 2 px
  lip of the same color.
- With two agents or more, a segmented control 38 high picks one. Below a 480
  column it shows the tiles without their names. The primary button names the
  agent (`Migrate with Codex`), and `Skip` (`S`) moves on. With no agent, an
  arrow takes the circle, and `Continue` moves on.
- During the migration the bar under the scene shows its state and
  `Cancel Migration`. A check joins the circle once the config is migrated.
- `Continue` is secondary while the skill can be installed, so `Install` is the
  only primary button.
- A first run starts in the light theme. A theme already set in the
  configuration stays.
- The preview draws a small Paneflow window in the chosen light and dark
  themes, over the clouds of the paneflow.dev hero by day and by night
  (`icons/onboarding/sky-*.webp`). Light shows the day, Dark the night,
  and System both, cut by a slanted white line. A scheme change wipes that line
  across in 450 ms. The Blended tint is lighter than in the app, so the
  difference reads at this size.
- A segmented control is 330 wide on a `text_color` track at 0.07, with fully
  rounded ends and padding 3. Its segments are 34 high with a 16 px icon and a
  13 Medium label. Below a 480 column the label sits above the control.
- The knob of a segmented control slides to the chosen segment. Its leading
  edge lands in 260 ms and its trailing edge in 420 ms, both on
  `cubic-bezier(0.2, 0, 0, 1)`, and the labels change color where it covers
  them. A new choice starts from where the knob is.
- A step change lasts 250 ms. The old page fades out over the new one while the
  hero, the title, the subtitle, and the footer buttons slide from their old
  place to the new one. Reduce motion turns both off, with the preview wipe,
  the knob slide, the agent change, the dots, and the finish pop.
- Enter, Space, and Right continue. Shift+Space, Left, and Escape go back, and
  Escape on Welcome skips. Right does nothing on Finish. Tab and Shift+Tab move
  between the agents of Migrate, and S skips it.

During a migration the panel splits: the onboarding keeps 55 % on the left and
the agent runs in a session on the right. Paneflow copies `init.lua` first, and
`Cancel Migration` closes that session and puts the file back. The step reports
success only after a configuration reload without a problem.

The Workspaces rail states the same choice in 192 px: an 11 px muted caption,
an `Open folder` row with its binding, an `or` at 10 px between two
hairlines, and a `Clone repository` row.

A workspace with no pane shows the pane palette of 5.7 in place of its grid,
attached to the tab the workspace already owns, so a new or emptied workspace
is never an inert panel. That palette cannot be dismissed while it is the
workspace's only surface.

## 6. Interaction

### 6.1 Keyboard first

`secondary` maps to Cmd on macOS and Ctrl elsewhere. Every overlay has a
binding, every binding is remappable in Settings, Shortcuts, and
every modal answers Enter and Escape.

| Surface | Default |
| --- | --- |
| Split horizontal, vertical | `secondary-shift-d`, `secondary-shift-e` |
| Focus across the grid | `alt-arrow` |
| New tab, next, previous | `secondary-shift-t`, `secondary-]`, `secondary-[` |
| Workspaces 1 to 9 | `secondary-1` to `secondary-9` |
| Focus the Workspaces sidebar | `secondary-alt-s`; then up, down, home, end move, on into the Agents section rows; enter opens, or focuses an agent's pane; space, left, right fold; F2 renames a tab; shift-f10, or the menu key where the keyboard has one, opens the context menu of the row under the cursor, anchored below that row; delete closes it; alt-up and alt-down reorder; tab focuses the Agents resize handle; escape returns to the pane. While the activity view is open, its rows are not on the cursor: the command palette's `View activity` page is the keyboard route |
| File tree in the dock | `secondary-alt-f` |
| Jump to next waiting agent | `secondary-shift-j`: agents waiting for input, then errored, then finished and not yet seen, in the Agents section order, active space first |
| Layout presets | `secondary-alt-1` to `secondary-alt-4` |
| Command palette | `secondary-shift-p` |
| Open a project file | `secondary-p`, outside a terminal and a text field |
| Insert a path at the terminal cursor | `secondary-shift-i` |
| Settings | `secondary-,` |

### 6.2 Pointer

Buttons, rows, links, and terminal pointer requests use the default
arrow. Text fields show the text cursor. Dividers show column or row
resize. Hover reveals destructive or secondary controls (the pane close
button, sidebar row actions) rather than showing them at rest; the primary
pane actions stay visible. Drag and drop is available for panes into
panes, panes and their tabs into the sidebar, tabs between workspaces, and workspaces to
reorder the rail (`PaneDrag`, `TabDrag`,
`WorkspaceDrag`, `SurfaceDrag`); every target draws the blue placeholder
from 4.3, and the drag
ghost is a 6 px chip with 13 px Medium text, a 12 px icon, and the one
allowed large shadow.

A control that acts on a click registers it with `on_activate`
(`AccessibleControlExt` in `ui_primitives`), and one that acts on mouse down
with `on_pointer_press`: each also answers an accessibility press directly,
where a bare `on_click` gets GPUI's synthetic click at the control's center,
which misses a control scrolled out of view. Only pure pointer gestures (a
double click that zooms the window, a hit test against the pointer, a menu
anchored at the pointer) keep a bare `on_click`, each listed with its reason
in `CLICK_ONLY_HANDLERS`, which
`production_code_answers_an_accessibility_press_without_hit_testing` enforces
and which may only shrink.

### 6.3 Focus and attention

Shared text inputs use a `text_color` colored insertion caret, 1 px wide and
vertically centered. Its height is the font size plus 2 px, capped at the
line height, so it does not span the full input row.

A field that opts in with `TextInput::with_caret_trail` (the path picker) leaves
a trail when its caret moves. The caret jumps to its new place at once; a
gradient of `text_color` from 0.025 at the tail to 0.25 at the caret, with a
radius of 0.2 times the font size, joins it to its old place, and the tail
catches up in 150 ms on an ease-out cubic. Reduce motion turns the trail off.
`TextInput::set_completion` draws the rest of a suggested value in
`text_muted_color` right after the typed text, only while the caret is at the
end and the value starts with that text, ignoring case.

Form fields use the framed input of `settings::components::input_frame`: a
squircle of radius 8 filled with `text_color` at 0.03 and outlined at 1 px in
`text_color` at 0.14. Focus fades in an `accent_color` outline with a 3 px outer ring of
`accent_color` at 0.24, the ring growing from 0 over 160 ms with a cubic ease-out
(instant under reduced motion); a rejected value swaps both for
`danger_color` at 0.64 and 0.2. Search and filter bars, palettes, and inline
renames keep their quieter fields. A clickable field that is not editable,
such as a folder picker, takes the same surface without the ring.

In Settings, Tab and Shift+Tab walk every control in reading order: the
shared buttons, switches and selects (`KeyboardStopExt` in
`settings::components`), the text fields, and each page's own controls such
as the Spaces rows, color marks and breadcrumb. The Usage page keeps its own
cursor, and a shortcut being recorded keeps the keys. Keyboard focus draws a
2 px inset `accent_color` ring at the control's radius; a control with an opaque
fill (raised and solid buttons, the space image) wears the field ring instead,
1 px of `accent_color` with 4 px of `accent_color` at 0.24 outside. The ring is inset by
default because GPUI paints an outer shadow under the whole element, which
floods a transparent control. Pointer focus draws nothing. Enter and Space
press the focused control.

When a pane gains focus, the other visible terminals blend their text and
cell fills 35% toward the terminal background. The focused pane and a lone
pane keep full contrast. Set `unfocused_pane_opacity` to 1.0 to disable dimming.
An agent that needs the user gets the
`conflict_color` border at 0.7 and a sidebar dot; clicking anywhere in the panel
acknowledges visible completions. `secondary-shift-j` jumps through those
panes. Native OS notifications fire only
while the window is unfocused.

## 7. Platform Materials

One key, `background_style`, picks the window backdrop on every platform:
`themed` (the default) or `blended`. Blended has one definition everywhere:
the system blurs what is behind the window, and Paneflow paints one theme
veil over it. Every fill that depends on the backdrop comes from
`src-app/src/window_chrome/veil.rs`, from three inputs:

- the style, `config.resolved_background_style()`;
- whether the window surface has alpha (`effective_style`): when it has
  none, Blended renders as Themed;
- `BlurSupport`, `Full` when the system blurs behind the window and `None`
  when it cannot, where the veil thickens so the desktop reads as color and
  not as shapes. `PANEFLOW_DEV_BLUR_SUPPORT` (`full` or `none`) forces it in
  a debug build.

| Surface | Themed | Blended, `Full` | Blended, `None` |
| --- | --- | --- | --- |
| Shell (sidebar, title bar, gutters) | Opaque theme color | Theme color at 0.72 (dark) or 0.80 (light) | Theme color at 0.93 (dark) or 0.95 (light) |
| Terminal card | Opaque theme background | Black (dark) or white (light) at 0.35 over the shell veil | Opaque theme background |

| Platform | System blur under Blended | Surface without alpha (Blended renders Themed) | `BlurSupport` | Chrome |
| --- | --- | --- | --- | --- |
| Windows 11 build 22621 and later | The Acrylic system backdrop (`DWMSBT_TRANSIENTWINDOW`), not GPUI's `Blurred` accent, which lags on drag. Windows turns it solid by itself while the window is inactive or Transparency effects is off. Under Themed the window keeps the Mica system backdrop under opaque fills | Never | `Full` | Native caption glyphs in light and dark |
| Windows 10 and older 11 | None: the window is opaque | Always | Not consulted | Same glyphs |
| macOS | GPUI's untinted `Blurred` view behind the whole window | In fullscreen and while the system setting Reduce transparency is on | `Full` | Traffic lights with 80 px brand padding |
| Linux | The compositor blur Paneflow requests whenever Blended is on, through ext-background-effect-v1 or KDE blur (Mutter 51, KWin) | Never | `Full` when the Wayland registry offers either blur protocol; `None` on X11, on a compositor without one, and until the off-thread probe answers | Client-side decorations with GPUI's generic glyphs, or server-side when `window_decorations: server` |

Menus, popovers and the usage bubble stay opaque under Blended: the system
blur reaches only the desktop behind the window, never Paneflow's own rows.

`window_backdrop`, `windows_terminal_material`, `windows_chrome_material`,
`windows_material_veil`, `macos_chrome_material`, `linux_terminal_material`
and `linux_chrome_material` are legacy keys, read only to resolve a config
that has no `background_style` (`PaneFlowConfig::resolved_background_style`)
and removed when Settings saves a style. A guard test in `paneflow-config`
fails if the app sources name one of them.

The right dock follows the terminal card: under Blended, its card takes the
terminal card color (`pane_card_background`), and the
diff rows, the editor, and the file tree paint no `background` fill
(`RowPalette::on_material`), so the material shows through. File headers,
sticky headers, change washes, and hunk bars keep their colors.

Rules that follow:

1. A surface MUST hold with the material off. Never rely on transparency for
   contrast or separation; the corner masks and the surface ramp carry the
   card reading on their own.
2. Anything drawn over the material MUST be `transparent_black` where the
   material should show and the opaque shell color where it should not. The
   veil module and the helpers in `constants.rs` decide from the backdrop; do
   not branch on `target_os` in render code for color.
3. Windows-gated code is linted only by the Windows job. Read `AGENTS.md`
   before adding a `#[cfg(windows)]` item to a file that has a `mod tests`.

## 8. What Not To Do

These are the Paneflow-specific bans, in addition to the generic ones a
design review would raise anywhere.

- Drop shadows on chrome, cards, rows, menus, or toasts outside the contextual
  menus and select popups of 5.6, the usage bubble of 4.9, and the
  floating surfaces of the Classic style in 4.9. The window, the drag ghost, and the dialog card (`modal_card`) retain
  their shadows.
- Separators between tabs, chips, or toolbar buttons. The floating chip
  language replaced full-height bordered tabs in 0.5.5.
- Identity pills, badges, or logos in the pane header. The sidebar owns
  identity.
- Accent fills on anything larger than a button, or at more than 0.15. A
  button tinted with `accent_color` at 0.15, like the branch prompt's `Create
  branch`, is the ceiling.
- Hue in a neutral. If a gray reads warm or cool, it is a bug.
- A new radius, a new text size, or a new hover color. Pick from sections
  4.4, 4.6, and 4.3.
- A style branch at a call site to pick a radius. Pass the design radius of
  4.4 and let the primitives of 4.9 resolve it.
- A per-component light or dark branch when a `ColorPalette` role models the
  state. Lightness checks belong in `constants.rs` and `components.rs`.
- Motion that does not explain a state change, and any animation that keeps
  running under `reduce_motion`.
- A tooltip without the 800 ms delay, or a control without a tooltip when
  its glyph is not self-evident.
- Blocking the render thread for a visual. Snapshots, git, and file walks go
  through `smol::unblock`.

## 9. Delivery Gate

Before a UI change is ready for review, confirm on a real build:

1. Tidepool and Default Light, plus one other light and one other dark
   theme of the catalog.
2. The native material on and off on the platform you are on, and a stated
   inspection of the other two platforms if you cannot run them.
3. `reduce_motion` on: nothing still moves except live status.
4. The 800 by 500 minimum window, a hidden primary sidebar, and the diff dock
   open at the same time.
5. Long titles, long paths, and missing optional data: truncation follows
   4.6 and rows never wrap.
6. Hover, active, selected, disabled, loading, empty, error, and attention
   states of every control you touched.
7. A capture of the surface in the pull request, and a line listing which
   of the themes and which platforms you actually ran.

Shared primitives to reach for first, in `src-app/src/ui_primitives.rs`:
`AnimatedHoverExt`, `squircle_skin`, `icon_button_frame`, `button_hover`,
`toolbar_pill`, `filter_pill`, `filter_field`, `highlight_matches`,
`section_eyebrow`, `panel_empty_state`, `text_tooltip`, `delayed_tooltip`.
In `src-app/src/settings/search.rs`: `SettingCopy`, `SearchCard`, `Block`. In `src-app/src/settings/kit.rs`, for every Settings page:
`Ink`, `section`, `group`, `row`, `link_row` with `Place`, `rule`, `switch`,
`button_with`, `icon_button`, `search_group`. In
`src-app/src/settings/components.rs`: `select_trigger`, `select_menu`,
`select_item`, `menu_surface`. Add a primitive only when two surfaces
already need the same behavior.

## 10. Known Gaps

- Custom user themes are not loaded: New Theme, New From Image, Edit,
  Duplicate, Delete and Ghostty import are not built. New palettes ship in
  `theme/catalog.rs` with their appearance and a derived syntax palette.
- `window_decorations` is read once at startup.
- The Wayland blur probe runs once per process: a compositor that gains or
  loses its blur protocol while Paneflow runs is not followed.
- `reduce_motion` stops hover interpolation, the toggle slide, the sidebar slide, the resize edge
  nudge, the resize detent settle, the Workspaces row motion, menu reveals, the empty-state and comet spinners, and the sidebar loader only; the other animations
  listed in 4.8 ignore it.
