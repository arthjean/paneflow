---
name: maintainer
description: Maintain Paneflow's pinned inputs and test corpora. Use to bump or rebuild libghostty or ConPTY, bump the Rust toolchain, add an agent runtime, regenerate icons or golden fixtures, change the text diff, or check layout gestures by hand.
---

# Maintainer

Read only the reference that matches the task.

| Task | Reference |
|---|---|
| Bump the libghostty source or Zig, or read the manifest and ABI rules | [libghostty.md](references/libghostty.md) |
| Build or qualify the libghostty archive on Linux | [libghostty-linux.md](references/libghostty-linux.md) |
| Build or qualify the libghostty archive on macOS | [libghostty-macos.md](references/libghostty-macos.md) |
| Build or qualify the libghostty archive on Windows | [libghostty-windows.md](references/libghostty-windows.md) |
| Update the embedded ConPTY pair | [conpty.md](references/conpty.md) |
| Bump the pinned Rust toolchain | [rust-toolchain.md](references/rust-toolchain.md) |
| Add or change an agent runtime under `runtimes/` | [runtimes.md](references/runtimes.md) |
| Change or regenerate the app icons | [icons.md](references/icons.md) |
| Regenerate the rendering golden frames | [golden-frames.md](references/golden-frames.md) |
| Change the contrast corpus fixtures | [contrast-fixtures.md](references/contrast-fixtures.md) |
| Change syntax capture priorities | [syntax-priority.md](references/syntax-priority.md) |
| Change `paneflow-textdiff` | [textdiff.md](references/textdiff.md) |
| Check layout gestures by hand | [layout-gestures.md](references/layout-gestures.md) |

A measurement, verdict, or decision you produce goes into the PRD Changelog, or into the pull request when no PRD covers the work (RULES.md R6.4), never into a new file.
