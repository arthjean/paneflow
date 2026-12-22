# Linux libghostty engine

Ghostty is the only terminal engine, and Linux builds link it unconditionally:
bare `cargo run`, normal development builds, tests, and the official x86_64 and
ARM64 packages. Windows x64 MSVC and macOS Apple Silicon consume their own
separately qualified archives; see
[windows-libghostty.md](libghostty-windows.md) and
[macos-libghostty.md](libghostty-macos.md).

## Development build

From the repository root on Linux:

```bash
cargo run
```

No Zig installation or local Ghostty checkout is required. Paneflow versions
the verified headers, bindings, and build metadata for both supported Linux
targets under `native/libghostty/prebuilt/<target>`; the archives are assets
of the GitHub pre-release the manifest names, and
`scripts/fetch-libghostty.sh` places them there after verifying their hashes.

The native sys crate resolves its input in this order:

1. `PANEFLOW_LIBGHOSTTY_DIR` when a maintainer or workflow selects an archive.
2. `native/libghostty/prebuilt/<target>` for every standard build.

`build.rs` verifies and links the prepared archive. It never downloads
anything and never invokes Zig or an external checksum or symbol-inspection
command; a missing archive fails with a pointer to the fetch script. The
manifest pins the reviewed archive hash for each target.

## CI and release

- `run_tests.yml` links the published archive that
  `.github/actions/fetch-libghostty` places and runs the whole suite, native
  engine tests included, on x86_64 and ARM64.
- `release-linux.yml` builds the four package formats and checks static linkage
  and the shipped notices with `scripts/verify-libghostty-package.sh`.
  `release.yml` then installs the packages on each distribution. Nothing builds
  the packages between two releases, so dispatch a release dry run before a tag.
- `libghostty-bump.yml` regenerates the bindings, rebuilds the archives through
  `libghostty-recipe.yml`, and fuzzes the result.

The notice check compares the packaged third-party notice with the manifest's
reviewed SHA-256 and requires every statically bundled component marker.

The PTY resilience stress test is ignored by default. Run it by hand after a
change to terminal spawn or teardown:

```bash
cargo test --release --locked -p paneflow-app \
  ghostty_spawn_resize_close_stress_has_no_residual_growth -- --ignored --nocapture
```

### Reproducibility

`scripts/build-libghostty-linux.sh --verify-reproducible` builds the archive
twice from clean caches and compares the two. A manual dispatch of
`libghostty-recipe.yml` also requires the result to match `archive_sha256` and
the published release asset byte for byte. The
release pipeline does not rebuild the archive: it links the published asset,
which `scripts/fetch-libghostty.sh` checks against the same `archive_sha256`.
That gate is only as deterministic as the build,
and until 2026-09-03 the build was not. `zig build -j1` limits how many steps
the build runner drives at once, but the `zig build-lib` child sizes its own
thread pool from the CPU count, and with two or more threads the code it
emits for `terminal.formatter.PageFormatter.formatWithState` in
`libghostty-vt-static_zcu.o` differs by a few bytes between otherwise
identical builds. The other eleven archive members never changed. On the
four-vCPU GitHub runners the race usually resolved the same way, so the gate
failed intermittently rather than always, on both Linux targets and on the
macOS cross-build, and every failure reported one of a few recurring hashes.

Measured on one x86_64 host with the same source, Zig, and paths, hashing the
ZCU object: one CPU gave one hash across four builds, four CPUs gave three
hashes across three builds, sixteen CPUs gave two across two. The recipe
therefore runs `zig build` under `taskset` on a single CPU, recorded as
`zig-build-seed0-j1-cpu1` in `archive_normalization`. Single-threaded
analysis numbers Zig's anonymous local symbols (`__anon_N`) differently from
the threaded build while emitting the same machine code, so the switch
re-pins `archive_sha256` for every Zig-built target once and republishes
the release assets.

No release leg rebuilds the archive. The Linux x86_64 and ARM64 legs of
`release-linux.yml`, like the macOS and Windows legs, fetch the published
archive for their target through `.github/actions/fetch-libghostty`, which
checks it against `archive_sha256`, then build Paneflow, verify static
linkage, and package it. None of them needs a Ghostty checkout.

## Updating the pinned native input

Move the pin by dispatching the `libghostty bump` workflow
(`.github/workflows/libghostty-bump.yml`), not by editing the manifest by hand.
The Ghostty commit is not stored in one place: `source_sha` is repeated in
`archive_release_tag`, `ghostty_app_version`, both canonical source paths and
the `libghostty-vt` license version, and every prebuilt `build-info.txt`
records it next to `header_sha256` and `bindings_sha256`.
`paneflow-libghostty-sys` checks that each tree matches the manifest, so all
four trees (both Linux targets, macOS, and Windows) move in the same commit.
The bump workflow stages every one of those keys, regenerates the bindings,
rebuilds the four archives, re-pins their hashes, publishes them as a
`libghostty-vt-<sha>` pre-release, and opens a pull request;
[macos-libghostty.md](libghostty-macos.md#re-pinning-the-archive) describes
its steps. Review the ABI and behavioral differences in that pull request.

Workflows read the pins through `.github/actions/libghostty-manifest`
(`scripts/libghostty-manifest.sh <key>`); the Windows toolchain action reads
its own through `scripts/libghostty-manifest.ps1`. `scripts/check-workflows.sh`
rejects a literal `GHOSTTY_SHA:` in a workflow.

The prebuilt directory for each Linux target contains (the `lib/` entry is
fetched, the rest is committed):

- `bindings.rs`
- `build-info.txt`
- `include/ghostty/vt.h`
- `lib/libghostty-vt.a`

## Optional display runbook

When a change touches rendering, input, IME, clipboard, or PTY behavior, run a
release build under native Wayland and under X11 or XWayland. Exercise one shell
pane, one agent pane, and one alt-screen TUI. Confirm diagnostics report
`backend=ghostty failure_phase=none`.

Check Unicode rendering, keyboard and IME input, bracketed paste, mouse
reporting, clipboard copy, search, OSC 8 links, OSC 133 prompt marks, resize,
final output, exit overlays, session restore, and child teardown. Do not record
terminal bytes, commands, cwd, clipboard text, agent identifiers, or session
text.

## When the engine fails to start

There is no rollback: Ghostty is the only engine. A failure to start the pane's
mirror is reported in the pane with `failure_phase=initialization`, its
`reason_code`, and OS error. The PTY and the shell belong to `paneflow-host`,
so a PTY or spawn failure is reported by the host launch, and a failed launch
never starts a second child. Report the diagnostic line rather than switching
backends.
