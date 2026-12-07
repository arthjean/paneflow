# Rust toolchain pin

The repo pins the Rust toolchain at the root via `rust-toolchain.toml`. CI and
local dev share the exact same `rustc` / `rustfmt` / `clippy` versions, so a
new Rust point release cannot silently shift formatting or lint output
mid-release (the failure mode that broke CI on v0.2.11).

## Where the pin lives

- `rust-toolchain.toml` (repo root) - `channel`, `components`, `profile`
- `.github/workflows/*.yml` - every `dtolnay/rust-toolchain` step, pinned to
  a commit SHA like every other action, passes the same
  `toolchain: "1.100.0"` input. Both must move together.

Two steps are deliberately exempt:

- The `llvm-tools` install in `libghostty-recipe.yml`. It is not a workspace
  toolchain, it is the LLVM that normalized the committed macOS archive,
  recorded as `macos_llvm_version` in `native/libghostty/manifest.toml`. It
  moves only with a fresh `archive_sha256`, never with a workspace bump. See
  [macos-libghostty.md](macos-libghostty.md).
- The `fuzz` job in `libghostty-linux.yml`, which installs
  `nightly-2026-11-20` because `cargo-fuzz` needs a nightly compiler. It
  moves with `cargo-fuzz`, not with the workspace pin.

## Quarterly bump procedure

Run this once per quarter (or on demand if a CVE / required toolchain feature
forces a sooner bump).

1. Read the [Rust release notes](https://blog.rust-lang.org/) for every stable
   version between the current pin and the candidate target. Pay attention to
   `rustfmt` formatting changes and any new `clippy` lints promoted to default.
2. Locally:

   ```bash
   rustup toolchain install <new-version>
   # From the repo root, with `rust-toolchain.toml` temporarily pointing at the new version:
   cargo fmt --all
   cargo clippy --workspace --all-targets --locked -- -D warnings
   cargo nextest run --workspace --locked --profile ci
   HOST=crates/paneflow-browser-host/Cargo.toml
   cargo fmt --manifest-path "$HOST"
   cargo clippy --manifest-path "$HOST" --all-targets --locked -- -D warnings
   ```

   The browser host is not a member of the workspace, so `--workspace` skips
   it, and CI checks its formatting and lints against its own manifest.
   `cargo fmt --all` also formats the path dependencies outside the
   workspace, which the `Windows x86_64 libghostty check` job checks with
   `cargo fmt --all --check`.
3. If `cargo fmt` produced any diff, commit it as a single
   `style: apply rustfmt for stable <new-version> / rustfmt <fmt-version>`
   commit before the toolchain bump, so the bump itself is mechanical. Push
   both commits together, in the same PR: CI checks the style commit with the
   old pin's `rustfmt` until the bump lands, so pushed alone it can fail
   `cargo fmt --check`.
4. Update the pin and workflow inputs in the same commit:
   - `rust-toolchain.toml` -> `channel = "<new-version>"`
   - `Cargo.toml` and `crates/paneflow-browser-host/Cargo.toml` ->
     `rust-version = "<new-version>"`
   - `.github/workflows/*.yml` -> every `toolchain: "<new-version>"`, except
     the two exempt steps above
   - `README.md`, `CONTRIBUTING.md`, `AGENTS.md` and this file's prose
     references
   - a `CHANGELOG.md` entry under `[Unreleased]`

   Records keep the version that produced them: released `CHANGELOG.md`
   entries, `docs/release/qualification/` reports, `bench/` results and
   baselines, and `tasks/` PRDs still name the previous toolchain after a
   bump.
5. Open the PR titled `chore(rust): bump pinned toolchain to <new-version>`
   and let CI run. Both fmt and clippy must be green; if not, fix in the
   same PR.

## Why pin to a specific release (not `stable`)

`dtolnay/rust-toolchain@stable` resolves at job runtime. When a new Rust
release ships (every 6 weeks) the next CI run silently picks it up; if
`rustfmt` changes formatting, the very next push fails `cargo fmt --check`
even though no application code changed. That happened on v0.2.11. Pinning
to a specific release moves the bump from "automatic and surprising" to
"explicit and reviewed".

## When to override locally

Don't. The whole point is reproducibility. If you want to test against a
newer toolchain temporarily, pass it explicitly:

```bash
cargo +nightly clippy --workspace
```

Don't run `rustup default nightly` and assume it sticks - the
`rust-toolchain.toml` override always wins inside this repo (verified via
AC6 of US-001: `rustc --version` from the repo dir reports the pinned
version regardless of the user's `rustup default`).
