# libghostty-vt native input

`manifest.toml` is the single source of truth for Paneflow's native
libghostty-vt inputs. Cargo never fetches Ghostty, runs bindgen, invokes Zig,
or mutates an artifact. Reviewed headers, bindings, and build metadata live
under `prebuilt/<rust-target>/`; the archives themselves are not tracked by
git. They are assets of the GitHub pre-release the manifest names
(`archive_release_repository` and `archive_release_tag`, one
`<target>-<archive>` asset per target), and one script places them:

```sh
scripts/fetch-libghostty.sh            # every target; --target <triple> for one
.\scripts\fetch-libghostty.ps1          # Windows twin
```

It verifies each download against the manifest's `archive_sha256` before the
archive reaches `prebuilt/<rust-target>/lib/`, and leaves an archive that is
already in place with the right hash alone. `paneflow-libghostty-sys/build.rs`
fails with a pointer to that script when an archive is missing; it performs no
downloads itself. Every CI job that runs cargo takes the same step through
`.github/actions/fetch-libghostty`.

Provenance of a published archive is a SLSA build-provenance attestation
signed by the bump workflow that built it:

```sh
gh attestation verify prebuilt/<rust-target>/lib/<archive> --repo arthjean/paneflow
```

The pinned source is Ghostty
`108cacb17ed8990840cd14abfce43d8ed8503ca1` (the `vt-1.0.1` libghostty-vt release tag) built with Zig 0.17.0 in
`ReleaseFast`. `bindings.rs` is pregenerated from the pinned C header. Its
normalized UTF-8 checksum is verified both in the workspace and in every
prepared artifact. Regenerate bindings only from that exact header, then
update `bindings_sha256` and every reviewed target.

## Terminal search

The local terminal find bar uses the upstream `ghostty_search_*` API for
plain-text queries. The runtime owns the persistent search handle, drives
bounded feed/tick steps, and publishes owned match coordinates alongside the
terminal snapshot. Ghostty tracks the selected match across output, resize,
reflow, screen switches, and history pruning. Closing the find bar releases the
handle. Wrapped matches can span multiple rendered rows.

Native matching ignores ASCII case and otherwise compares UTF-8 bytes exactly.
Regex queries retain Paneflow's regex scanner and its scan limits. Fleet and
MCP searches retain their existing independent scan path.

## Linux archives

Prepare both reviewed Linux targets from a clean pinned checkout:

```sh
PANEFLOW_GHOSTTY_SOURCE_DIR=/path/to/ghostty scripts/build-libghostty-linux.sh
```

Outputs are written below `target/libghostty/<rust-target>/`. Cargo uses one
only when `PANEFLOW_LIBGHOSTTY_DIR` explicitly selects it; otherwise it uses
the repository artifact. `--verify-reproducible` builds from two clean Zig
caches and compares the normalized archive, header, bindings, and build info.
Zig cache paths are removed from ELF debug data with `eu-strip`, then members
are repacked with deterministic `ar` mode.

The `zig build` step runs under `taskset` on one CPU. `zig build -j1` only
limits how many build steps the build runner drives at once; the
`zig build-lib` child sizes its own thread pool from the CPU count, and with
two or more threads the machine code it emits for
`terminal.formatter.PageFormatter.formatWithState` in
`libghostty-vt-static_zcu.o` differs by a few bytes between otherwise
identical builds. Every other archive member is stable. On one CPU the whole
archive is byte-identical from build to build, which is what the
`zig-build-seed0-j1-cpu1` recipe token records; see
[.agents/skills/maintainer/references/libghostty-linux.md](libghostty-linux.md).

## macOS arm64 archive

The reviewed Apple Silicon input is `prebuilt/aarch64-apple-darwin/`. It is
cross-built from a Linux host, because Ghostty only takes the Apple `libtool`
combine path when the build host is Darwin; a Linux host keeps the same
`zig ar -M` combine the Linux targets already normalize.

```sh
rustup component add llvm-tools
PANEFLOW_GHOSTTY_SOURCE_DIR=/path/to/ghostty \
  scripts/build-libghostty-macos.sh --verify-reproducible
```

Normalization tools come from the `llvm-tools` component of the repository's
own pinned Rust toolchain, so `macos_llvm_version` moves only when that
toolchain moves. `PANEFLOW_LLVM_BIN` overrides that search.

Debug sections embed absolute paths, and `llvm-strip -S` drops them without
renumbering the addresses that followed, so path *length* leaks into the
stripped object. The recipe therefore pins every path that reaches debug info:
the pinned tree is exported to `macos_canonical_source_path`, the Zig
executable and `lib/` tree are staged at `macos_canonical_zig_path` and invoked
with `ZIG_LIB_DIR` pointing at the staged `lib/`, and the Zig cache and install prefix are nested under
the canonical source root. Both staged roots are removed on success and on
failure. `--seed=0 -j1` pins Zig's build order, `taskset` pins the compiler to
one CPU (see the Linux section), `llvm-strip -S` strips each member, and
`llvm-ar crsD --format=darwin` repacks them in `LC_ALL=C` basename order.

The produced archive hash is compared against the manifest's `archive_sha256`
before the bundle is written; a mismatch aborts the build.
`--allow-hash-drift` downgrades it to a warning and exists only to mint a new
reviewed archive after a deliberate recipe change. Full rationale and the
reproducibility findings are in
[.agents/skills/maintainer/references/libghostty-macos.md](libghostty-macos.md).

## Windows x64 MSVC archive

The production Windows input is the SIMD-enabled static archive
`prebuilt/x86_64-pc-windows-msvc/lib/ghostty-vt-static.lib`. Rebuild it from a
clean pinned checkout in an x64 Visual Studio environment:

```powershell
.\scripts\build-libghostty-windows.ps1 `
  -SourceDir C:\path\to\ghostty `
  -Zig C:\path\to\zig-0.17.0\zig.exe `
  -ZigSourceArchive C:\path\to\zig-0.17.0.tar.xz
```

The reviewed recipe requires:

| Input | Pinned value |
|---|---|
| Rust target | `x86_64-pc-windows-msvc` |
| Zig target | `x86_64-windows-msvc` |
| Zig | `0.17.0` |
| Zig distribution | official x64 Windows ZIP, SHA-256 `b5663f69581dcf391293fbf16c06cb80d81d806545ce618b4d0bab7f0eb8c428` |
| Zig executable SHA-256 | `f54b14f02a4d7d8ac62a94a0663486eb166bba3745d85b466238c1b93e723d46` |
| Zig source library | official source archive, SHA-256 `b6c7f1728f043700d6529bac980800792f824256a9d2f1839b3d62beed0b8abd` |
| Zig codegen image base | `0x0000000140000000` |
| Zig PE DLL characteristics | `0x8160` |
| MSVC toolset | `14.38.33130` |
| Windows SDK | `10.0.26100.0` |
| Visual Studio LLVM tools | `19.1.5` |
| Optimization | `ReleaseFast` |
| SIMD | `true` |
| Build seed and jobs | `--seed=0 -j1` |

The upstream preparation command is:

```powershell
$env:ZIG_LIB_DIR = '<official-source-lib>'
zig.exe build --verbose --seed=0 -j1 -Demit-lib-vt=true -Dtarget=x86_64-windows-msvc -Doptimize=ReleaseFast -Dsimd=true --prefix <fixed-prefix>
```

Zig 0.17.0 removed the `--zig-lib-dir` option from `zig build` and accepts
`--seed` only in its `--seed=N` form, so the recipe sets `ZIG_LIB_DIR` for the
single `zig build` call and restores its previous value afterwards, including
when the build fails. The variable reaches both the build configurator and
the build maker that `zig build` now spawns.

The CI downloads the manifest-pinned official Zig ZIP and source archive, then
verifies both archives, the executable, and its PE metadata. The source archive
provides the complete Zig library that `ZIG_LIB_DIR` points at, because the
Windows ZIP is not a complete library tree: Zig 0.16.0 failed on library test
files the ZIP omits, and the 0.17.0 ZIP still omits 119 files of the source
archive's `lib/`, among them the test data of the new build maker under
`lib/compiler/Maker/Fetch/git/testdata/`.

Clean upstream builds are not bit-for-bit reproducible on Windows with
`--seed=0 -j1`: the drift sits in the generated `ghostty-vt-static_zcu.obj`
code for `PageFormatter.formatWithState`. That drift is not Windows-specific:
it comes from the Zig compiler's thread pool, which `zig build -j1` does not
limit, and the Linux and macOS recipes remove it by pinning the compiler to
one CPU (see the Linux section). Paneflow used to force determinism on
Windows with a source patch that split that formatter into out-of-line
helpers, and retired it because the patch had to be rebased against every
upstream change to `src/terminal/formatter.zig`. The Windows recipe cannot
take the same pin: on Windows, the Zig `getCpuCount()` implementation reads
`NumberOfProcessors` from the PEB and ignores the process affinity mask, so
`start /affinity` would leave the compiler thread pool untouched. The Windows
archive is therefore still built once, by `libghostty-bump.yml`, and its
provenance is the build-provenance attestation that run publishes with the
release asset rather than a second matching build.
The recipe still fixes every input it can (seed, jobs, paths, toolchain
versions, normalization) and keeps `build-info.txt` an exact record of how it
was produced.

The export is built at fixed source, cache, and prefix paths. Ghostty asks Zig
to link ntdll and kernel32 into the static library, and a static Zig link
resolves a system library by archiving the SDK's whole import library, so
normalization drops those two members first: they are import libraries rather
than COFF objects, and both the Rust consumer and the MSVC smoke already link
them from `system_libraries`. LLVM then strips debug data from every remaining
member of Ghostty's emitted fat archive, zeros each COFF timestamp, and repacks
ordinally sorted members with deterministic `llvm-ar rcD` mode. It deliberately
does not replay the emitted `build-lib` command.
Header and symbol inventories use the same ordinal, case-sensitive ordering,
so hashes do not depend on the Windows locale. The build starts from empty
caches at the fixed `C:\Users\Public\paneflow-libghostty-108cacb1` source
path, which `build-info.txt` records; the build aborts if that path is
unavailable or already occupied.

The fat archive contains Ghostty's Zig objects, Zig `compiler_rt`, simdutf,
Highway, and wuffs. Under Zig 0.15.2 its C and C++ members carried a `.drectve`
recording `RuntimeLibrary=MT_StaticRelease` and `/DEFAULTLIB:libcpmt.lib`;
under 0.16.0 no member declares a linker directive at all, so the static CRT
model is proved on the smoke executable instead: linking the archive with
`cl /MT` must yield an import table with no `vcruntime`, `ucrtbase`, `msvcp`,
or `api-ms-win-crt-` entry. Consumers link `ntdll.lib` and `kernel32.lib`.
There is no `ghostty-vt.dll`; C consumers of the static header must define
`GHOSTTY_STATIC`.

`windows-smoke.c` is the minimal MSVC reproducer. The build script compiles it
with `/MT /W4 /WX`, initializes a terminal, parses a deterministic VT fixture,
and releases the terminal through Ghostty. It also verifies x64 COFF headers,
the required C symbol inventory, and the executable's DLL dependencies used to
prove the static CRT model. A missing SIMD object, unresolved system symbol, wrong
architecture, hash drift, or dynamic Ghostty dependency aborts the build and
preserves the temporary evidence directory.

The prepared Windows directory includes the archive, installed headers,
normalized bindings, `headers.sha256`, `symbols.txt`, and `build-info.txt`.
Each top-level input is pinned by `manifest.toml`; the header index covers all
installed headers after deterministic line-ending, trailing-space, and comment
punctuation normalization. Publication replaces the complete previous target
tree by an atomic same-volume rename, so stale DLLs or metadata cannot survive
a rebuild. `paneflow-libghostty-sys/build.rs` selects this directory only for
`x86_64-pc-windows-msvc`, requires its exact file inventory, rejects incomplete
or incoherent metadata with an actionable rebuild command, and emits only
static plus reviewed system link directives.

## Bumping the pinned source

`.github/workflows/libghostty-bump.yml` performs the re-pin. It runs on demand
only, since `ae27f5ed` removed its weekly schedule (`workflow_dispatch`
accepts an explicit `source_sha`; `dry_run`
builds everything without publishing; `recipe_repin` rebuilds and republishes
the archives at the current pin after a build recipe change, under a
`libghostty-vt-<sha>-recipe-<paneflow sha>` tag that cannot collide with the
bump release). It stages the manifest onto the
target commit, regenerates the bindings, rebuilds all four reviewed targets
with `--allow-hash-drift` (Linux and macOS additionally with
`--verify-reproducible`), writes the hashes those builds produced, attests the
four archives with `actions/attest-build-provenance`, publishes them as the
`libghostty-vt-<sha>` pre-release, and opens a pull request carrying the
manifest, bindings, headers, and metadata. Nothing merges on its own. A bump
that is closed unmerged leaves its pre-release behind; delete it by hand.

Upstream derives the library version from git since `vt-1.0.0`: a build of a
commit that carries its `vt-X.Y.Z` tag reports `X.Y.Z`, any other build reports
the `lib_version` constant of `build.zig` plus the short commit id. The recipes
build from shallow checkouts and `git archive` exports that see no tag, so the
bump resolves the version once, writes it to `lib_version` (and its
`MAJOR.MINOR.PATCH` to `api_version`), and every recipe passes it to Zig as
`-Dlib-version-string`. `paneflow-terminal-ghostty` refuses to start a terminal
unless the linked library reports exactly these two values.

The Linux and macOS rebuilds exist once, in
`.github/workflows/libghostty-recipe.yml`, a reusable workflow with three
callers. `libghostty-linux.yml` calls it for the two Linux targets when the
recipe changes, every night and on demand; `libghostty-macos.yml` calls it
for `aarch64-apple-darwin` every night and on demand; the bump calls it for
all three with its staged manifest and `allow_hash_drift`. Each target is
built twice from clean trees. Without `allow_hash_drift` the job fails,
naming the target and both hashes, when the archive differs from
`archive_sha256` in the manifest or from the published release asset
(`scripts/compare-libghostty-archive.sh`). The Linux targets build in the
`ubuntu:22.04` image, because the recipe normalizes the archive with the
system `ar` and `eu-strip`, and the published archives were normalized by
the Ubuntu 22.04 ones.

The ruleset `main: required CI` requires four contexts: `tests_pass`,
`libghostty validation`, `libghostty macOS validation` and
`libghostty Windows validation`. They are the aggregator jobs of the calling
workflows, which kept their names when the rebuilds moved into the recipe
workflow, and no job of `libghostty-recipe.yml` is a required context: the
ruleset needs no change. To check it:

```bash
gh api repos/arthjean/paneflow/rulesets/21711572 \
  --jq '.rules[] | select(.type == "required_status_checks") | .parameters.required_status_checks[].context'
```

Provenance is established in the bump run itself, not on the resulting pull
request: a pull request lane only checks a published archive against its
manifest hash, and a bump commit writes that hash, so the pull request alone
would be circular evidence.

### Bumping Zig

One pin the workflow deliberately refuses to move, checked in seconds before
any build starts: **Zig.** A target commit whose `build.zig.zon`
`minimum_zig_version` differs from the manifest's `zig_version` fails the
`resolve` job. A Zig bump also moves the Windows distribution URL, its
checksums, `windows_zig_image_base`, and `windows_zig_dll_characteristics`,
which have to be measured on the official archives rather than trusted. The
procedure is:

1. On a feature branch, re-pin with `scripts/repin-libghostty-manifest.sh`:
   `zig_version`, every `windows_zig_*` value (`sha256sum` on the downloaded
   ZIP, source archive and `zig.exe`; `objdump -p` on `zig.exe` for the image
   base and DLL characteristics), `macos_canonical_zig_path`, and the Zig
   compiler runtime and libc++ header license versions.
2. Set the expected version in the `paneflow-terminal-ghostty` toolchain
   identity test. No workflow carries a Zig literal: every
   `scripts/install-zig.sh` step, which checks the ziglang.org minisign
   signature, reads `zig_version` from the manifest, through
   `.github/actions/libghostty-manifest` or the bump's `resolve` job.
3. Adapt the three build recipes to any `zig build` CLI change, and prove the
   Linux recipe locally with `--verify-reproducible --allow-hash-drift` in a
   throwaway worktree.
4. Push the branch and dispatch the bump from it, first as a dry run, then
   for real:
   `gh workflow run libghostty-bump.yml --ref <branch> -f source_sha=<sha> -f dry_run=true`.
   The bot branch then sits on top of the feature branch, so the feature
   branch fast-forwards onto it.

`scripts/repin-libghostty-manifest.sh` performs the manifest edits and is the
supported way to re-pin a field by hand. Every edit requires the key to already
exist, so a renamed field fails the bump instead of adding a dead entry.

## ABI and licensing

`paneflow-libghostty-sys` is the only raw ABI surface. The safe wrapper owns
every native handle, copies borrowed callback data before returning, releases
Ghostty allocations through their matching Ghostty destructor, catches Rust
panics inside callbacks, and validates API version, discriminants, callback
signatures, sizes, alignments, and field offsets before constructing a
terminal.

The manifest records the archive-member license inventory and pins
`THIRD_PARTY_NOTICES.md`. Packaging must reject an artifact whose reviewed
notice is absent, truncated, or stale.
