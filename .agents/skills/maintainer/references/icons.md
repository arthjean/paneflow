# Icon master files

Source PNGs for `scripts/build-icons.sh`. Drop your masters here, run the script,
commit the regenerated outputs under `assets/icons/`, `assets/PaneFlow.icns`,
`assets/PaneFlow.ico`, and `src-app/assets/icons/paneflow.png`. The MSI reads
`assets/PaneFlow.ico` directly.

| File | Required | Used for |
|---|---|---|
| `paneflow-icon-1024.png` | yes | Portable artwork for the GPUI runtime icon, emitted at the 83.33% inset, plus the Windows ICO when no Windows master is present and Linux hicolor when no Linux master is present. |
| `paneflow-icon-linux-1024.png` | no | Full-bleed Linux artwork, Linux hicolor only. Carries no margin of its own; the script applies the 87.5% keyline. Never reaches the ICO, the ICNS, or the embedded runtime icon. |
| `paneflow-icon-windows-1024.png` | no | Windows artwork, Windows ICO only. The script emits it with no inset. Never reaches the ICNS, Linux hicolor, or the embedded runtime icon. |
| `paneflow-icon-windows-1024-simplified.png` | no | Full-bleed Windows artwork for ICO sizes <= 128. When absent, the Windows master is downscaled directly. |
| `paneflow-icon-linux-1024-simplified.png` | no | Full-bleed Linux artwork for hicolor sizes <= 128. When absent, the Linux master is downscaled directly. |
| `paneflow-icon-macos-1024.png` | yes | Plated macOS artwork. The ICNS applies the Apple-style inset and rounded mask only to this source. |
| `paneflow-icon-macos-1024-simplified.png` | no | macOS artwork for ICNS sizes <= 128. When absent, the macOS master is downscaled directly. |
| `paneflow-icon-1024-simplified.png` | no | Portable artwork for sizes <= 128, used wherever the portable master is: the runtime icon is its 128 px render. |
| `paneflow-icon-template-1024.png` | no | macOS menubar Template image. Pure black silhouette on alpha, no chrome, no fill. AppKit applies the system tint at runtime. |

## The Paneflow mark

The mark is a cloud holding a white `>_` prompt, painted with a mesh gradient
that runs from lilac and pale blue at the top through violet and sky blue to
deep indigo at the bottom. The Windows master is a 1024 px export of the
drawing, committed as it was delivered. The portable and Linux masters are the
same image cropped to the mark and scaled so it spans 1020 px. The tray icon and
the onboarding header use the single-color drawing of the mark.

| Master | Content |
|---|---|
| `paneflow-icon-1024.png` | The mark full-bleed (1020 px of 1024). Insets to 83.33% for the runtime icon (`paneflow.png`: the README header and Windows notifications), and feeds the in-app glyphs. |
| `paneflow-icon-windows-1024.png` | The mark spanning 92% of a transparent canvas, emitted with no inset. A Windows app icon carries no plate. |
| `paneflow-icon-linux-1024.png` | The mark full-bleed. The script applies the 87.5% keyline. |
| `paneflow-icon-macos-1024.png` | The mark at 74% on an opaque white tile. The ICNS cuts the tile with its rounded mask. |

No master has a simplified twin: the mark has no fine detail.

The About dialog, the system information dialog and the onboarding draw
`src-app/assets/icons/paneflow-app-icon-large.svg`, a 512 px render of the
portable master inset to 80%, and the title bar draws
`src-app/assets/icons/paneflow-app-icon.svg`, a 96 px render with no inset.
Both wrap the render as a base64 `<image>` that resvg decodes. Draw them
through `src-app/src/device_svg.rs`, never `img`: resvg and the GPU sample a
bitmap without averaging, so a large reduction leaves jagged edges, and only
`device_svg` averages it down to the device size.

## App icon variants

Settings > General > App icon offers four icons. **Nebula**,
stored as `default` and called Default below, is the installed icon of the
platform. **Aurora**, **Eclipse** and **Nova** set the mark on a tile, and never reach the ICO, the ICNS, or Linux hicolor:
`src-app/src/app_icon.rs` applies them to the running app from the PNGs under
`src-app/assets/icons/app/`. A retired name in `app_icon` resolves to Default,
except `dawn`, `dusk` and `gleam`, the former names of these three tiles.

On Windows the app also encodes those PNGs into
`icons/paneflow-<name>-<hash>.ico` in the Paneflow home and points the user's
own shortcuts to this Paneflow at that file, because a pinned taskbar button
shows the icon of its shortcut, not of the window. Windows caches the image of
that button and reads the shortcut again only when it reloads the taskbar, at
sign-in or when Explorer restarts: no shell notification refreshed it on
Windows 11 build 26300. A machine-wide Start menu shortcut cannot be rewritten,
so Paneflow copies it to the same relative path in the user's Start menu
folder, which the shell prefers, lists the copy in
`icons/start-menu-shortcuts`, and deletes it again when Default comes back. The
hash in the name changes with the artwork, so the shell never serves a stale
cached icon.

The masters are `skins/<name>-1024.png`: an 824 px tile inside a 100 px margin,
the macOS icon grid, with a drop shadow.

| Render | Used for |
|---|---|
| `<name>-<size>.png`, sizes 16, 24, 32, 40, 48, 64, 96, 128 | Every Windows bitmap and icon file entry, the X11 window icon, the title bar and the Settings preview. The tile is cropped to its edges and its shadow removed, so it reads as large as its neighbors in the taskbar. |
| `<name>-macos-512.png` | The Dock image: the whole master, margin and shadow included. |
| `<name>-linux-<size>.png`, sizes 16, 32, 48, 128, 256, 512 | The Linux desktop icon, one per size the packages install: the cropped tile at the 87.5% keyline of the installed hicolor icon. |
| `default-<size>.png`, sizes 40, 64, 96, 128 | The Settings preview of Default, from the Windows master. |

Regenerate these files, `assets/PaneFlow.ico`, the runtime icon and the two
SVG glyphs with `python scripts/build-app-icon-variants.py`, which needs
Pillow. A test in `src-app/src/app_icon.rs` checks that every PNG is embedded
at its named size.

### Linux desktop icons

A Wayland compositor draws the icon of the desktop entry that matches the
window's app id, and GNOME offers no protocol for a window icon at all.

On GNOME the entry keeps `Icon=paneflow`, and `src-app/src/app_icon/theme_icon.rs`
places the chosen icon at `icons/hicolor/<size>/apps/paneflow.png` in the user's
data folder, which wins over the package's. Each is a symlink to
`icons/paneflow-<name>-<size>-<hash>.png` in the Paneflow home, so Paneflow
recognizes its own files and leaves an icon the user placed alone. All six
sizes are needed: the shell prefers the exact size over the user's folder.
Default removes the links, or puts the installer's files back for a `.tar.gz`
install, which keeps its icons in that same folder.

Editing the entry instead does not work on GNOME Shell 51. It rereads entries
5 seconds after a change, then treats the edited one as a new app: the open
window keeps the old icon and loses its pinned one. The shell redraws every
themed icon in place when the `icon-theme` setting changes, so after a change
Paneflow respells that setting (`./Adwaita`, the same folder) for 250 ms, then
puts it back. Without the `gsettings` command the icon follows at the next
theme reload.

On other desktops Paneflow points the `paneflow.desktop` entry at the 256 px
file. An entry installed by a package is copied to
`$XDG_DATA_HOME/applications`, which the desktop prefers, with an
`X-Paneflow-Mirror-Of` key naming its source and a `TryExec` on this Paneflow;
the copy is refreshed from the source at each launch and deleted when Default
comes back or the source goes. The entry a `.tar.gz` install writes there gets
its `Icon` line rewritten instead. `src-app/src/app_icon/desktop_entry.rs` holds
those rules.

A debug build changes neither: it would repaint the installed app.

### macOS Dock tile plug-in

`NSApplication.applicationIconImage` changes the Dock only while Paneflow
runs. To keep the chosen icon once it quits, the bundle carries
`Contents/PlugIns/PaneflowDockTile.docktileplugin`, named by the
`NSDockTilePlugIn` key of `assets/Info.plist`. The Dock loads it into its
helper process at login and when the tile is pinned, whether Paneflow runs or
not, the mechanism Ghostty ships for its own icon setting.

The plug-in is the `paneflow-dock-tile` crate: a Rust static library that
`scripts/build-dock-tile-plugin.sh` links into a Mach-O bundle with
`clang -bundle`, because a dylib is not a loadable bundle. The `bundle`
feature registers its `PaneflowDockTilePlugIn` class when the bundle loads,
since `objc2` otherwise registers a class at its first use. Its resources
are every `<name>-macos-512.png`, renamed `<name>.png`. The app writes the
chosen name under `PaneflowAppIcon` in its own preferences and posts
`<bundle id>.app-icon-changed`; the plug-in reads the preferences of the app
that contains it and draws that image, or clears its view for Default. The
helper process runs sandboxed, so the plug-in never reads the Paneflow home.
`scripts/check-dock-tile-plugin.sh` loads the plug-in the way the Dock does
and checks both directions in the macOS CI job.

`src-app/src/assets.rs` leaves every `*-macos-*.png` out of the Windows and
Linux binaries, and every `*-linux-*.png` out of the Windows and macOS ones,
which never read them.

## Windows plating geometry

The script emits the Windows master as it is, `WINDOWS_BODY_PCT = 10000`:
the master already holds its own margin, the mark spanning about 90% of the
canvas. An extra inset would make it read smaller than its neighbours.

The embedded runtime icon `src-app/assets/icons/paneflow.png`, shown in
Windows notifications, stays on the transparent portable mark.

## Regenerating

The complete cross-platform pipeline requires ImageMagick 6 or 7. It validates
the binary before writing any output, so Windows' unrelated `convert.exe`
cannot be selected accidentally.

```bash
bash scripts/build-icons.sh
git add assets/ src-app/assets/icons/paneflow.png
git commit -m "chore(brand): regenerate icons from master"
```

If no master is present the script no-ops with a warning and keeps the existing
committed icons. This is the safe state for the release pipeline.

## Linux plating geometry

`paneflow-icon-linux-1024.png` is **full-bleed**: the rounded tile fills the
whole 1024 canvas with no margin of its own beyond a 2 px inset.
`scripts/build-icons.sh` applies the keyline itself, at
`LINUX_BODY_PCT = 8750`.

87.5% is GNOME's own 112/128 square keyline for app icons, and it is what the
neighbours on this machine actually render at:

| Icon | Tile in a 64 px canvas | Body |
|---|---|---|
| Obsidian (`MacTahoe-dark/obsidian.svg`) | `56x56+4+4` | 87.5% |
| Glass, the previous master | `56x56+4+4` | 87.5% |
| ChatGPT (`/usr/share/pixmaps/chatgpt.png`) | `~52x52+6+6` | 80.5% |

Keep this master full-bleed. A pre-plated one would compound its own margin
with the keyline and shrink the tile to roughly 70% of the canvas.

The shipped files stay PNG, like the references: ChatGPT installs a 1024 px PNG
in `/usr/share/pixmaps`, and the Obsidian Flatpak a 512 px one. The crisp
Obsidian icon on a themed desktop comes from the icon theme, not from Obsidian.

Three earlier revisions were rejected. One copied ChatGPT's inset (an 824/1024
tile inside a 100 px margin, plus a drop shadow) and was emitted 1:1: it
measured correct but read visibly smaller than its neighbours. Another ran the
background gradient up to a pale lilac, and the contrast of the light glyph
against the light end of the tile collapsed to 2.1:1. Scaling the inner glyph
up to ChatGPT's 79% was tried and rejected as well: it reads as crowded. The
glyph spans about 65% of the tile.

The 87.5% keyline is Linux-only. `assets/PaneFlow.ico` takes the Windows master
with no inset, `assets/PaneFlow.icns` takes the macOS master at 80.47% under
the rounded mask, and the rust-embed runtime icon
`src-app/assets/icons/paneflow.png` stays on the portable master.

The repository `README.md` header points at that runtime icon. Do not repoint
it at `assets/icons/paneflow-128.png`: those files are the Linux hicolor set
and carry the keyline margin.

## CI

The release workflow (`.github/workflows/release.yml`) runs the script on every
leg before the packaging steps. If you forget to commit a regenerated icon, CI
will still produce a release using fresh outputs from the committed masters --
no stale-icon shipping. The local-commit step exists so local `cargo build`
also picks up the new icons without needing ImageMagick.
