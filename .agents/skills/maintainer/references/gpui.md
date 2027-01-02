# GPUI upgrades and controls

## Updating GPUI

Pin every `zed-industries/gpui` dependency in `src-app/Cargo.toml`, including
dev-dependencies, and in the manifests of the vendored GPUI crates to the same
revision. Read `release_notes/` in the GPUI repository for the changes between
the two revisions. Other repositories such as `tree-sitter-cpp` have
independent pins. Keep `font-kit` enabled on `gpui_platform` for macOS or
glyph bitmaps render empty.

Re-vendor `vendor/gpui_renderer_wgpu` and `vendor/gpui_platform_linux` from
that revision.
Update their manifests and reapply the changes listed in their headers.
When the required cosmic-text version changes, refresh `vendor/cosmic-text`
too. Cargo reports the old patch as unused.

## Rendering and focus

- **One tooltip per element, or GPUI panics.** `accessible_control`
  (`src-app/src/ui_primitives.rs`) already sets a `delayed_tooltip` from the
  accessible label, and every shared settings control calls it
  (`kit::switch`, `kit::button_with`, `kit::icon_button`, `toggle_switch`,
  `raised_button`, ...). Never chain another
  `delayed_tooltip` or `tooltip` on one of them: the page panics with
  "calling tooltip more than once on the same element" the first time it
  draws. Pass the wording you want as the label instead.
- **An `svg()` glyph paints transparent unless it sets its own
  `text_color`.** GPUI's `Svg` reads only its own style, never the parent's
  color, so a glyph that relies on its button's `text_color` disappears.
  `scripts/check-source-hygiene.sh` fails on one. To
  follow a parent's hover, give the parent a `group` and the glyph a
  `group_hover`.
- **A view that swaps a child out must not ask that child whether to.**
  State a child entity records in its own `render`, such as
  `TextInput::focused_since`, stays stale while the child is not drawn. A
  parent that hides the child on that state never draws it again, and GPUI
  drops the focus of an undrawn handle. Read `focus_handle.is_focused(window)`
  instead.
- **A rounded card does not clip its rows to its corners.** GPUI's
  `overflow_hidden` clips to a rectangle, so the hover fill of a row that
  touches a card's edge bleeds past the rounded corners. Build hoverable
  settings rows with `kit::link_row` and pass `kit::Place::at(index, count)`
  (`src-app/src/settings/kit.rs`) so the row rounds the corners it touches.
