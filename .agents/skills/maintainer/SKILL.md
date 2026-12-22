---
name: maintainer
description: Maintain Paneflow's pinned inputs, fixtures, and packaging. Use for Rust, libghostty, ConPTY, GPUI, agent runtimes, icons, text diffs, layout checks, debug probes, Xvfb tests, benchmarks, and performance gates.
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
| Update Zed or work on GPUI controls | [gpui.md](references/gpui.md) |
| Enable debug probes or simulate updates | [debugging.md](references/debugging.md) |
| Test a desktop under Xvfb | [desktop-testing.md](references/desktop-testing.md) |
| Run a suite or record a baseline | [benchmarks.md](references/benchmarks.md) |
| Check budgets or compare commits | [performance-gates.md](references/performance-gates.md) |

## Packaging

Review the attributions in `THIRD_PARTY_NOTICES.md` when adding or replacing
bundled code, fonts, or artwork.

Keep the GPL-3.0-or-later metadata in sync with `LICENSE` and `Cargo.toml`.
When shipping a new binary, add it to the roots in
`scripts/generate-crate-licenses.sh`. A new package format must install the
target's `CRATE_LICENSES.md` and check it with `scripts/require-crate-licenses.sh`
(R8.4). Check helper limits in `scripts/check-helper-sizes.sh` and
`src-app/build.rs`. The build enforces a separate cap on `paneflow-resume`
in addition to the combined limit in R5.1.

Record measurements, verdicts, and decisions in the commit message or pull
request (R6.4).
