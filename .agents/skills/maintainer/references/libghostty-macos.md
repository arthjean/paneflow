# macOS libghostty engine

Status: the `aarch64-apple-darwin` archive is produced, reproducible,
published as an asset of the `libghostty-vt-<sha>` pre-release that
`archive_release_tag` names, and declared in `native/libghostty/manifest.toml`
as a `platform = "macos"` target. Its bindings, header, and `build-info.txt`
are committed under `native/libghostty/prebuilt/aarch64-apple-darwin/`, and
`scripts/fetch-libghostty.sh` places the archive next to them. Ghostty is
the only terminal engine, so an `aarch64-apple-darwin` build links it
unconditionally. `x86_64-apple-darwin` has no declared archive and is therefore
not a shipping target. This document records the cross-build spike so the
decision is auditable without re-running it, and documents the build recipe.

## Cross-build spike

Run on 2026-08-26 from a Linux host, Fedora, `x86_64-unknown-linux-gnu`, against
Ghostty `ae52f97dcac558735cfa916ea3965f247e5c6e9e` with Zig `0.15.2`.

The spike question was whether the pinned `lib-vt` emit mode cross-builds for
`aarch64-macos` from a Linux host at all. Ghostty's `CombineArchivesStep` takes
the Apple `libtool` path only when the build host is Darwin, so a Linux host
falls through to the same `zig ar -M` combine the Linux targets already use.
The unconditional `libghostty_vt_shared` link step was the other risk: a Mach-O
dynamic library link from a Linux host could have failed and aborted the whole
build graph.

### Verdict

| Question | Result |
|---|---|
| `zig build -Demit-lib-vt=true -Dtarget=aarch64-macos -Doptimize=ReleaseFast` from Linux | PASS, exit 0 |
| Does the `libghostty_vt_shared` link step succeed from Linux | Yes. `lib/libghostty-vt.0.1.0.dylib` plus its two version symlinks are produced |
| Does `lib/libghostty-vt.a` exist | Yes, 11 members, 7,842,128 bytes before normalization |
| Does `file` report Mach-O arm64 | Yes on every extracted member: `Mach-O 64-bit arm64 object, flags:<\|SUBSECTIONS_VIA_SYMBOLS>`. `file` on the archive container reports only `current ar archive`, so the check has to run on members |
| Does `llvm-nm -g --defined-only` list the build-info symbol | Yes, as `_ghostty_build_info` at `0000000000057b54 T`. Mach-O prefixes C symbols with an underscore |
| Do members carry `LC_UUID` or `N_OSO` | No. Zero of either in all 11 members. Both are link-product artifacts, not archive-member artifacts. Each member instead carries 5 or 6 `__debug*` sections |
| Does `llvm-strip -S` remove them | It removes every `__debug*` section, which is the actual reproducibility and size hazard here. `_ghostty_build_info` survives |
| Two clean builds byte-identical | See below |

Archive members: `base64.o`, `codepoint_width.o`, `index_of.o`, `vt.o`,
`libghostty-vt-static_zcu.o`, `compiler_rt.o`, `simdutf.o`, `abort.o`,
`per_target.o`, `targets.o`, `libhighway_zcu.o`. No duplicate basenames.

### Reproducibility

Two independent defects had to be fixed before two clean builds matched byte for
byte.

**Defect 1: unpinned Zig build order.** Two clean builds with Zig's default seed
and default job count are not reproducible, before or after normalization:

```
norm run 1  564221b79d2597941b178d07c240d7085b87b9bc84038531af6668ec9c8fa141
norm run 2  e6bbed2ba8c66ae4d6a73546ddd94685a8d22a7b5cd7de50162f1ea86bfe019e
first differing byte offset  251601
```

Exactly one member diverged: `libghostty-vt-static_zcu.o`, same 1,368,120-byte
size, 180,316 differing bytes. The defined-symbol set was identical, but
`__text` differed in size by 8 bytes (`000b376c` against `000b3764`) and the
`__thread_bss` and `__bss` addresses shifted by the same 8. That is
nondeterministic codegen ordering inside Zig, not a UUID, a timestamp, or an
archive-header artifact, so neither a normalization pass nor a macos-14 runner
would have fixed it. `--seed 0 -j1` pins it, mirroring the `zig-build-seed0-j1`
token already in the Windows recipe. Two further clean builds under that pin,
each from an emptied Zig cache, normalized to the same bytes.

**Defect 2: path length leaking through the strip.** The seed pin alone is not
enough. Two `--seed 0 -j1` builds whose Zig cache directories sit at paths of
different lengths still diverge, in `abort.o`, `targets.o`, and
`libghostty-vt-static_zcu.o`. Every section size is identical and no string
differs; only an address moves:

```
build A   __bss  00000010  0000000000000cd8
build B   __bss  00000010  0000000000000cc8
```

The unstripped object explains it. `abort.o` before normalization carries nine
`__debug*` and `__apple_*` sections, the last of which is
`__debug_line` at VMA `0xbb8` with size `0x10f`, ending at `0xcc7`, immediately
before `__bss` at `0xcc8`. Those debug sections embed absolute paths:

```
/home/arthur/dev/paneflow/target/libghostty-spike
/home/arthur/dev/paneflow/target/libghostty-spike/ghostty-source
/home/arthur/dev/paneflow/target/libghostty-spike/ghostty-source/pkg/highway/src/cpp/abort.cc
```

`llvm-strip -S` removes those sections but does not renumber the addresses that
followed them, so the surviving `__bss` VMA still encodes their pre-strip size,
and therefore the length of every absolute path the debug sections carried.

The first half of the fix is the one the Windows recipe already carries as
`fixed-source-cache-prefix`: export the pinned tree with `git archive` into one
canonical absolute path, build there with the Zig cache and the install prefix
nested under it, then remove it. `macos_canonical_source_path` pins that path,
and `.paneflow-zig-cache` and `.paneflow-zig-output` sit inside it.

**Defect 3: the Zig installation path is an input too.** Pinning the source,
cache, and prefix is not sufficient. `compiler_rt.o`,
`libghostty-vt-static_zcu.o`, and `targets.o` are compiled from Zig's own
`lib/` tree, so their debug sections carry the toolchain's absolute paths, and
the same post-strip address hole shifts with the length of wherever Zig happens
to be installed. Three builds of the same pinned source, differing only in the
Zig root, produce three archives:

```
26  chars  /tmp/pf-zigprobe-aaaa...                     f619814e6b1900ab...
52  chars  /tmp/pf-zigprobe-bbbb...                     63f8ccf7df036afd...
124 chars  <a long scratch path>                        b6d020ae0c4258e6...
```

Each of the three is internally reproducible: `--verify-reproducible` passes on
every one of them, because both of its passes run on the same host. Only a
second host reveals the drift, which is exactly the failure mode a committed
`archive_sha256` must not have.

The fix extends the canonical-prefix idea to the toolchain. `zig env` resolves
`.zig_exe` and `.lib_dir`, the script stages both at
`macos_canonical_zig_path`, and the build runs
`<canonical-zig>/zig build` with `ZIG_LIB_DIR=<canonical-zig>/lib`, mirroring
the source library the Windows recipe already points `ZIG_LIB_DIR` at. Zig
0.17.0 removed the `--zig-lib-dir` option that earlier pins passed instead. The staged copy is removed
on success and on failure alike. The recipe token becomes
`fixed-zig-source-cache-prefix`, and no host layout can shift a single address.

**Manifest hash gate.** The Windows script compares the produced archive hash
against the manifest before publishing (`scripts/build-libghostty-windows.ps1`,
right after its first `Invoke-NativeBuild`).
The macOS script now does the same: a hash that differs from
`archive_sha256` aborts the build. `--allow-hash-drift` downgrades that to a
warning and exists only to mint a new reviewed archive when the recipe changes
deliberately. Without this gate a divergent artifact is emitted silently, which
is how Defect 3 survived its own reproducibility check.

The raw, un-normalized archives still differ because `zig ar` stamps member
timestamps, so normalization stays mandatory on top of the canonical paths.

With both fixes in place, `scripts/build-libghostty-macos.sh
--verify-reproducible` passes: two clean builds, each from a freshly created
canonical root, produce the same archive, header, `bindings.rs`, and
`build-info.txt`.

**Defect 4: the compiler thread pool.** `-j1` is not enough to pin Zig's
codegen. `zig build -j1` limits how many steps the build runner drives at
once, but the `zig build-lib` child sizes its own thread pool from the CPU
count, and with two or more threads the code it emits for
`terminal.formatter.PageFormatter.formatWithState` in the ZCU object differs
by a few bytes between otherwise identical builds. Two builds on the same
host usually agree, which is why `--verify-reproducible` passed while the
nightly Linux-host rebuild failed the manifest gate now and then, always with
one of a few recurring hashes; the same drift hit both Linux targets.
Measured on one x86_64 host with everything else fixed: one CPU gave one hash
across four builds, four CPUs gave three hashes across three builds, sixteen
CPUs gave two across two. The recipe therefore runs `zig build` under
`taskset` on one CPU, recorded as `zig-build-seed0-j1-cpu1`. Single-threaded
analysis numbers Zig's anonymous local symbols (`__anon_N`) differently from
the threaded build while emitting the same machine code, so the switch
re-pins `archive_sha256` once and republishes the release asset. The current
digest is the `archive_sha256` of the `[targets."aarch64-apple-darwin"]` entry
in `native/libghostty/manifest.toml`, and the committed `build-info.txt`
repeats it; this document does not copy it, because every re-pin moves it.

On the spike's Ghostty pin (2026-08-26), normalization dropped the archive
from 7,842,128 to 1,803,544 bytes; later Ghostty pins produce larger archives.
`ar tv` on the normalized archive reports `0/0` uid and gid and `Jan 1 1970`
timestamps for every member.

### macos-14 runner fallback

Not taken. The fallback existed for the case where the Linux-host cross-build
failed or produced a non-normalizable archive; it would have used
`archive_normalization = "apple-libtool-combine+llvm-strip-debug+llvm-ar-D"`.
The Linux-host build passes, and both reproducibility defects were
host-independent: Zig codegen ordering and debug-path length, neither of which a
Darwin runner would have fixed. Building on Linux also keeps the macOS
archive on the same runner class and the same `zig ar -M` combine as the Linux
targets.

### Zig objcopy is not a substitute for llvm-strip

`zig objcopy` refuses Mach-O input: `error: invalid elf file: InvalidElfMagic`.
A real `llvm-strip` is mandatory. `zig ar` could repack, but the strip step
cannot be served by Zig's bundled tooling.

## Toolchain pin

`macos_llvm_version` is pinned to `22.1.2-rust-1.96.1-stable`, the LLVM shipped
by the `llvm-tools` component of Rust 1.96.1. That was the repository pin when
the archive was normalized; `rust-toolchain.toml` has since moved on, so on a
workstation the component has to come from that exact toolchain:

```bash
rustup toolchain install 1.96.1 --component llvm-tools
```

The tools then live under
`$(rustc --print sysroot)/lib/rustlib/<host>/bin`, which
`scripts/build-libghostty-macos.sh` resolves automatically: run it with
`RUSTUP_TOOLCHAIN=1.96.1`, or point `PANEFLOW_LLVM_BIN` straight at the
`bin` directory, since the root `rust-toolchain.toml` otherwise selects the
workspace toolchain and the preflight rejects its LLVM.

The rationale is that this LLVM is exactly pinned by an existing project pin
and costs a roughly 30 MB rustup component in CI, against a 1.65 GB standalone
LLVM tarball. The tradeoff is that moving `macos_llvm_version` forces one
archive re-normalization plus a new `archive_sha256`, the same way a Zig bump
does.

Because of that cost the two pins are decoupled: bumping
`rust-toolchain.toml` does **not** move `macos_llvm_version`. The `llvm-tools`
step in `.github/workflows/libghostty-recipe.yml` installs the toolchain that
`scripts/libghostty-manifest.sh macos_rust_toolchain` derives from
`macos_llvm_version` (the `1.96.1` in `22.1.2-rust-1.96.1-stable`), so the
manifest key is the only pin, and it sets `RUSTUP_TOOLCHAIN` so the root
`rust-toolchain.toml` cannot outrank it in `rustc --print sysroot`.
Re-normalize on purpose, as its own change: move `macos_llvm_version`, then
re-pin the archives with `recipe_repin` (see
[Re-pinning the archive](#re-pinning-the-archive)). A pull request never
rebuilds the macOS archive.

## Pinned inputs and required tools

Every value below lives in `native/libghostty/manifest.toml` and is restated
here so a rebuild needs no reading of `scripts/build-libghostty-macos.sh`. The
manifest stays authoritative: if the two disagree, the manifest wins and this
table is stale.

| Input | Manifest key | Value |
|---|---|---|
| Ghostty source revision | `source_sha` | `108cacb17ed8990840cd14abfce43d8ed8503ca1` (`vt-1.0.1`) |
| Library version | `lib_version` | `1.0.1`, passed as `-Dlib-version-string` |
| Zig | `zig_version` | `0.17.0` |
| LLVM binutils | `macos_llvm_version` | `22.1.2-rust-1.96.1-stable` |
| Rust target | `[targets."aarch64-apple-darwin"]` | `aarch64-apple-darwin` |
| Zig target | `zig_target` | `aarch64-macos` |
| Optimize mode | build flag | `ReleaseFast` |
| Build seed | `macos_build_seed` | `0` |
| Build jobs | `macos_build_jobs` | `1` |
| Compiler CPUs | build flag (`taskset -c <first allowed CPU>`) | `1` |
| Canonical source path | `macos_canonical_source_path` | `/tmp/paneflow-libghostty-108cacb1` |
| Canonical Zig path | `macos_canonical_zig_path` | `/tmp/paneflow-libghostty-zig-0.17.0` |
| Archive path in the bundle | `archive_path` | `lib/libghostty-vt.a` |
| Archive digest | `archive_sha256` | read it from the manifest |
| Header digest | `header_sha256` | read it from the manifest |
| Bindings digest | `bindings_sha256` | read it from the manifest |
| Link name | `link_name` | `ghostty-vt` |
| System libraries | `system_libraries` | none |
| Build-info symbol | `build_info_symbol` | `ghostty_build_info` |

Required on the build host, all checked by preflight:

| Tool | Required version | Source |
|---|---|---|
| `zig` | exactly `0.17.0` | ziglang.org release tarball, or any pinned install on `PATH` |
| `llvm-strip`, `llvm-ar`, `llvm-nm`, `llvm-objdump` | exactly `22.1.2-rust-1.96.1-stable` | `rustup toolchain install 1.96.1 --component llvm-tools`, or `PANEFLOW_LLVM_BIN` |
| `taskset` | any | util-linux; pins the Zig compiler to one CPU |
| `git` | any | the Ghostty checkout must be a clean tree at `source_sha` |
| `sha256sum`, `file`, `tar` | any | coreutils, file, tar |

No Xcode, no Apple `libtool`, and no macOS host are required: the archive
cross-builds from Linux, which is the whole point of the spike above. The
build host must be Linux, because `taskset` is a util-linux tool.

## Building the archive

```bash
rustup toolchain install 1.96.1 --component llvm-tools
export PANEFLOW_GHOSTTY_SOURCE_DIR=/path/to/ghostty   # clean checkout at source_sha
RUSTUP_TOOLCHAIN=1.96.1 scripts/build-libghostty-macos.sh --verify-reproducible
```

`RUSTUP_TOOLCHAIN` is required: inside the repository, `rust-toolchain.toml`
otherwise selects the workspace toolchain, whose LLVM the preflight rejects.

Every pinned input is read from `native/libghostty/manifest.toml`. The script
hardcodes no SHA, version, or target. Preflight exits non-zero, naming the tool
and the expected version, when `taskset` is missing, when Zig is not exactly
`zig_version`, when `llvm-strip`, `llvm-ar`, `llvm-nm`, or `llvm-objdump` is
absent or not `macos_llvm_version`, when `sha256sum`, `file`, or `tar` is
missing, when the
Ghostty checkout is not a clean tree at `source_sha`, or when the header or
bindings checksums do not match.

The build never runs in place. `PANEFLOW_GHOSTTY_SOURCE_DIR` is only read and
verified; the tree that actually compiles is a `git archive` export at
`macos_canonical_source_path`, removed again on both success and failure. The
Zig toolchain is staged the same way at `macos_canonical_zig_path`, so the
installed location on the build host never reaches the artifact.

The produced archive hash is compared against the target's `archive_sha256`
before the bundle is written. A mismatch aborts; `--allow-hash-drift` turns it
into a warning and is reserved for deliberately re-pinning the recipe.

The recipe is:

```
archive_normalization = "fixed-zig-source-cache-prefix+zig-build-seed0-j1-cpu1+llvm-strip-debug+llvm-ar-D-darwin"
```

read in application order:

1. `fixed-zig-source-cache-prefix`: the pinned tree is exported with
   `git archive` to `macos_canonical_source_path`, the resolved Zig executable
   and `lib/` tree are staged at `macos_canonical_zig_path`, and the build runs
   there with `ZIG_GLOBAL_CACHE_DIR` and `ZIG_LOCAL_CACHE_DIR` under
   `<canonical>/.paneflow-zig-cache`, `--prefix
   <canonical>/.paneflow-zig-output`, and `ZIG_LIB_DIR` at
   `<canonical-zig>/lib`. Every path that reaches debug info is therefore a
   constant, including the toolchain's own.
2. `zig build -Demit-lib-vt=true -Dtarget=aarch64-macos -Doptimize=ReleaseFast -Dlib-version-string=<lib_version> --seed=0 -j1`,
   from `lib_version`, `macos_build_seed` and `macos_build_jobs`, with the whole `zig build`
   pinned to one CPU by `taskset` so the `zig build-lib` child compiles
   single-threaded (`cpu1`).
3. `llvm-strip -S` on each member, `-S` being `--strip-debug`. Each member is
   first confirmed to be a `Mach-O 64-bit arm64 object` with `file`, so a
   wrong-target build cannot reach the repack.
4. `llvm-ar crsD --format=darwin` to repack, in `LC_ALL=C` basename order.
   `D` is deterministic mode: zeroed timestamps, uid, and gid. `--format` is
   explicit because `llvm-ar` otherwise infers the archive flavor and can fall
   back to the host default when cross-hosting.

Duplicate member basenames are rejected rather than silently collapsed, since
the repack is basename-addressed.

No `SOURCE_DATE_EPOCH` equivalent is needed. `llvm-ar` deterministic mode zeroes
every timestamp the archive carries, and the members themselves embed none.
There is therefore no `macos_source_date_epoch` manifest key, unlike Windows,
where the COFF object header carries its own timestamp.

`--verify-reproducible` copies the first result aside, runs a second build from
a freshly created canonical root and therefore a freshly emptied Zig cache, and
compares the normalized archive, the installed header, `bindings.rs`, and
`build-info.txt`. The second pass reuses the same output directory on purpose:
the build itself must always run from the canonical prefix. On a mismatch it
exits non-zero, prints the first differing byte offset, and dumps
`llvm-objdump --macho --all-headers` for both copies of every member that
differs.

## Re-pinning the archive

A Ghostty bump, a Zig bump, or a change to `macos_llvm_version` or to the
build recipe invalidates `archive_sha256`. A `rust-toolchain.toml` bump does
not: the macOS LLVM follows `macos_llvm_version` alone. Every case goes
through the `libghostty bump` workflow
(`.github/workflows/libghostty-bump.yml`), which re-pins all four targets
together, because the Linux, macOS, and Windows trees share `source_sha`,
`header_sha256`, and `bindings_sha256`.

1. **Choose the dispatch.**
   - A Ghostty bump: dispatch it on `main` with `source_sha` set to the full
     Ghostty commit, or empty for upstream `main`. The `resolve` job refuses
     a commit whose `build.zig.zon` needs another Zig version.
   - A Zig bump: re-pin Zig on a branch first, as `.agents/skills/maintainer/references/libghostty.md`
     describes under "Bumping Zig", then dispatch the bump from that branch.
   - A recipe change at the same Ghostty commit (a build script, the
     normalization, or `macos_llvm_version`): commit it on a branch and
     dispatch from that branch with `recipe_repin` set. The release tag then
     carries that Paneflow commit
     (`libghostty-vt-<sha>-recipe-<commit>`).
   - `dry_run` builds and verifies everything without publishing or opening a
     pull request.
2. **Stage the manifest.** For a Ghostty bump, `resolve` writes `source_sha`,
   `ghostty_app_version`, `header_sha256`, `windows_source_date_epoch`, both
   canonical source paths, `archive_release_tag`, `api_version`, `lib_version`,
   and the `libghostty-vt` license version through
   `scripts/repin-libghostty-manifest.sh`. The `bindings` job regenerates
   `bindings.rs` with `scripts/generate-libghostty-bindings.sh --write` and
   writes `bindings_sha256`. This order matters: the build scripts refuse a
   header or bindings file that does not match the manifest, so the hashes
   must be staged before any build.
3. **Rebuild.** The `recipe` job calls `libghostty-recipe.yml` with
   `allow_hash_drift`, which builds each Linux target and the macOS target
   twice from clean caches and requires the two builds to match. The
   `windows` job builds the Windows archive once.
4. **Assemble.** The `assemble` job copies the reviewed files into each
   `native/libghostty/prebuilt/<target>/`, writes each target's
   `archive_sha256` (and, for Windows, its normalization and metadata
   hashes), and builds `paneflow-libghostty-sys` against the result. The
   `fuzz` job then runs the `parser` and `snapshot` targets for ten minutes
   each against the new Linux x86_64 archive.
5. **Publish.** The `publish` job attests the four archives, publishes them as
   the `libghostty-vt-<sha>` pre-release, and opens a pull request against
   `main` with the re-pinned tree. That pull request goes through
   `run_tests.yml` like any other.

The workflow does not touch `native/libghostty/THIRD_PARTY_NOTICES.md`, which
lists every target's archive fingerprint, or `notice_sha256`. Update both in
the bump pull request by hand.

To reproduce the macOS archive locally before or after a bump, stage
`header_sha256` and the regenerated bindings first, then build with
`--allow-hash-drift`, which turns the expected-hash check into a warning:

```bash
RUSTUP_TOOLCHAIN=1.96.1 scripts/build-libghostty-macos.sh --allow-hash-drift --verify-reproducible
```

Once the manifest carries the new `archive_sha256`, the same build without
`--allow-hash-drift` must pass. `cargo nextest run --locked -p paneflow-libghostty-sys` then
validates the tree against the manifest.

## Observing the engine on macOS

There is nothing to select: every Apple Silicon build links the pinned archive
and uses it. `RUST_LOG=info` prints one `Terminal backend selected:` line per
pane naming the failure phase, the target triple, and the pinned Ghostty build
identity, so a bug report can state exactly which archive produced the
behavior. A startup failure is reported in the pane with its phase and OS
error; no second engine takes over.

## Emitted build-info.txt

Ten keys, the same set the Linux script emits (the Windows `build-info.txt`
carries a longer set of its own and no `build_info_symbol`):

```
source_sha, zig_version, header_sha256, bindings_sha256, rust_target,
zig_target, optimize, archive_normalization, archive_sha256, build_info_symbol
```

with `rust_target = aarch64-apple-darwin` and `zig_target = aarch64-macos`.
`build_info_symbol` stays the C name `ghostty_build_info`; the script's symbol
check accepts the Mach-O `_` prefix.

## The prebuilt tree

`native/libghostty/prebuilt/aarch64-apple-darwin/` carries the four files the
macOS bundle needs, the same set the Linux trees carry (`lib/libghostty-vt.a`
is a release asset placed by `scripts/fetch-libghostty.sh`, the other three are
committed):

```
bindings.rs
build-info.txt
include/ghostty/vt.h
lib/libghostty-vt.a
```

The script's output directory is the full Zig install prefix, so it also holds
the `libghostty-vt` dylibs, `share/`, and the rest of the installed headers.
Only those four paths belong in the tree, and the `assemble` job of
`libghostty-bump.yml` copies exactly them; the extra install output is not
reviewed. `bindings.rs` and
`include/ghostty/vt.h` are byte-identical to the Linux trees' copies, which is
why the manifest keeps `header_sha256` and `bindings_sha256` as global keys
rather than per-target ones.

`validates_the_reviewed_macos_bundle_as_one_unit` in
`crates/paneflow-libghostty-sys/src/build_support/artifact.rs` validates the
committed tree against the manifest on every host, not only on Darwin, because
`ArtifactBundle::validate` is pure path and checksum work. A corrupted archive
or a manifest digest that drifts from the committed bytes fails
`cargo nextest run --locked -p paneflow-libghostty-sys` on Linux.

`THIRD_PARTY_NOTICES.md` carries the macOS archive fingerprint and names
macOS arm64 alongside Linux and Windows, so `notice_sha256` moves whenever a
fingerprint does.
`sbom.cdx.json` is unchanged: it is scoped to the Windows integration
(`bom-ref: paneflow-libghostty-windows`), and the macOS archive is built from
the same pinned Ghostty source, the same Zig version, and the same bundled
third-party components, so it introduces no component the SBOM does not already
list. A macOS SBOM is a separate artifact if one is ever required.
