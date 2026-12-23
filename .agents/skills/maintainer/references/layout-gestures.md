# Layout gesture checklist

Since the layout became plain data with stable ids, every layout change goes
through `paneflow_layout::Model::apply`. The tests in `src-app/src/app/layout_pins/`
and `crates/paneflow-layout/tests/` drive these changes through their real
entry points with display-only terminals and a fake session host. They do not
cover every pointer drag or real paint. This checklist covers
that part: run it by hand on a debug build in its own home
(`scripts/dev.sh --tag layout`), on Linux, macOS and Windows.

Each line gives the gesture and the result it must give. A difference from
0.20.0 is a regression, unless the line says the behavior changed on purpose.

A ticked line was observed by hand on Windows 11 on 2026-12-15, during the
review of EP-005 (changelog 1.13), on a
debug build in its own home. Linux and macOS have not been run by hand yet.

## Split

- [x] `split_vertically` on a focused pane: a new pane opens to its right, takes
  half of its width and gets focus.
- [x] `split_horizontally` on a focused pane: a new pane opens below it, takes
  half of its height and gets focus.
- [x] Split in a tab that already holds the pane limit: nothing opens and a
  toast names the limit.
- [x] Split while a pane is zoomed: refused, the zoom stays.
- [x] `paneflow split vertical --target <surface>` (IPC `surface.split`) aimed
  at a pane: the new pane opens next to it and focus stays where it was.
- [x] IPC split aimed at a surface that is not the shown tab of its pane: the
  pane splits. Changed on purpose: 0.20.0 answered `Surface not found`.
- [x] Drop an agent session from the sessions sidebar on a pane edge: a pane
  opens on that edge and resumes the session.

## Close

- [x] `close_pane`: the pane closes, the panes left in its split share the
  freed space equally, focus goes to the previous sibling (the next one when
  the first pane closes), the shown session is held for undo, and the other
  surfaces of the pane stop.
- [x] Close the last pane of a tab: the tab closes and the tab to its right is
  shown (the new last tab when it was the last). Closing the last tab of a
  workspace removes the workspace and shows the next one; removing the last
  workspace closes the window, as its close button does.
- [x] A program that ends in a pane closes its surface, with no undo record,
  and the same cascade follows. A program that fails within 250 ms keeps its
  pane, with its exit shown, and so does one stopped by a signal or a forced
  host stop.
- [x] Close a zoomed pane: zoom ends and the first pane takes focus.
- [x] The close button of a pane header: the session stops, no undo record.
- [x] The close button of a surface tab in a pane: that surface stops, its
  neighbor is shown.
- [x] `close_tab`: the tab closes with no prompt, the shown surface of each
  pane is held for undo, the other surfaces stop, and the next tab is shown
  (the previous one when the closed tab was the last).
- [x] `close_workspace`: its sessions stop, the panes closed in it leave the
  undo history with their sessions stopped, and the next workspace is shown.
- [x] `paneflow api call workspace.close index=0` on the last workspace:
  refused.

## Undo

- [x] `undo_close_pane` within the hold: the pane comes back next to the first
  pane with its live session, and a zoom in that tab ends.
- [x] Undo when the closed pane's tab is gone, or now has another worktree: the
  pane comes back in a new tab of its workspace, on its own worktree. Only the
  tab-gone half was observed by hand; the worktree half is proven by
  `a_pane_whose_tab_changed_worktree_comes_back_in_a_new_tab_on_its_own_worktree`
  (`crates/paneflow-layout/tests/undo.rs`).
- [x] `undo_close_pane` after the hold expired: nothing comes back and a toast
  says "No closed pane to restore". Nothing is ever replaced by a fresh shell.
- [x] Close two panes, then end the program of the second (`exit`) within the
  hold: undo skips it and brings the first one back; a second undo says "No
  closed pane to restore".
- [x] The hold lasts 60 seconds. Close 33 panes, then undo 33 times: only 32
  come back, the oldest record was evicted and its session stopped.
- [x] Undo the close of the last pane of a workspace: the workspace comes back
  at its place with its tab.
- [x] Undo a closed tab: the tab comes back with its layout; a pane whose
  program ended during the hold does not come back and its neighbors share its
  space.
- [x] A session held for undo is shown nowhere else: a split or a surface that
  names it is refused (`not_found`).
- [x] Close a tab with "stop its sessions": nothing to undo.

## Drag

- [x] Drag a pane header onto another pane's center: the two swap.
- [x] Drag a pane header onto each of the four edges of another pane: it moves
  to that edge.
- [x] Drag a surface tab onto another pane's center: it joins that pane and is
  shown.
- [x] Drag a surface tab onto an edge: a new pane opens on that edge with it.
- [x] Drag a surface tab onto a full pane: refused with the tab limit toast.
- [x] Drag a divider and release it: the panes keep the new sizes, and only the
  release is saved (one `session.json` write).
- [x] Drag two nested dividers one after the other: each keeps its own sizes.
- [ ] Start a divider drag, then float a pane with its shortcut before
  releasing: the drag is cancelled and the sizes go back.
- [x] Drag a tab in the tab strip: the tabs reorder.
- [x] Drag a tab onto another workspace in the sidebar: it moves there.

## Zoom

- [x] `toggle_zoom`: the focused pane fills the tab, and again restores the
  layout with its sizes.
- [x] Switch to another tab and back: the zoom is per tab and comes back.
- [x] `paneflow focus <surface>` on a pane hidden by the zoom: zoom ends and
  that pane takes focus.
- [x] Focus the zoomed pane itself through IPC: the zoom stays.

## Presets

- [x] `layout_even_horizontal`, `layout_even_vertical`, `layout_main_vertical`
  and `layout_tiled` on a tab of four panes: each gives its arrangement and keeps
  every session.
- [x] A preset on a zoomed tab: zoom ends first.
- [x] `split_equalize`: every split of the tab gets equal sizes.

## Floating windows

- [ ] Float a pane from its header: it opens over the tiles, which close the gap.
- [ ] Float a zoomed pane: zoom ends first.
- [ ] Drag its header, then an edge and a corner: it moves and resizes inside the
  tab and snaps to the edges.
- [ ] Ctrl+click a link in a floating terminal: the link opens and the window
  stays in place. Ctrl+drag moves the window.
- [ ] Maximize and restore it: it fills the tab, then returns to its bounds.
- [ ] Minimize it, then click its capsule: it returns to its bounds with focus.
- [ ] Drag a capsule to another corner: every capsule follows, and the setting
  keeps the corner.
- [ ] Dock it: it lands beside the tiled pane it covered most.
- [ ] Close a window of two panes, then undo: both panes return with their
  sessions.

## Rename and reorder

- [x] Rename a tab from its context menu: the title holds, and an agent title
  no longer overrides it.
- [x] `paneflow api call surface.rename surface_id=<id> name=<title>`: the
  surface title changes and is saved.
- [x] Reorder workspaces in the sidebar: the order holds after a restart.
- [x] Switch workspaces and spaces with the sidebar and the shortcuts: the
  first pane of the shown tab takes focus.

## Restart

- [x] Quit and restart: every workspace, tab, layout, size, title and floating
  window comes back.
- [x] `paneflow api call surface.list` before and after the restart: every surviving
  terminal keeps its `surface_id`, and `echo $PANEFLOW_SURFACE_ID` in it prints
  the same value.
- [ ] After the first restart that follows the update from 0.20.0: a terminal
  the host still runs keeps the `PANEFLOW_SURFACE_ID` it was spawned with.
  Deferred to EP-007, which builds the update path (US-050 to US-056).
