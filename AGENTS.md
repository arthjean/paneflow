# Paneflow agent guidance

Read [RULES.md](RULES.md) before any change. It takes precedence over this file.
Cite the relevant IDs in plans, reviews, and pull requests. Only @arthjean can
request a change to the rules (R0.1).

## Gates you must not skip

Keep the local loop short. Check only the crates you touched, from the
repository root, with the toolchain in [rust-toolchain.toml](rust-toolchain.toml):

```bash
cargo fmt --check
cargo clippy --locked -p <crate> --all-targets -- -D warnings
cargo nextest run --locked -p <crate> <test name or module>
```

- Run tests with nextest, not `cargo test`, unless a documented command says
  otherwise. Some tests fail without its process isolation.
- Run the tests that cover your change. One pass is enough: rerun a test only
  after changing the code it covers, or when the change is about a flaky test.
- Name the test binary to link only one: `--bin paneflow` for the app's own
  tests, `--test integration <module>` for a crate's `tests/` directory. Add a
  new integration file as a module of that crate's `tests/main.rs`.
- CI runs clippy and the full suite on the whole workspace. Run them locally
  only for a release or when the user asks. Do not wait for CI unless the user
  asks.
- The default nextest profile skips a few slow stress tests. Add
  `--ignore-default-filter` to run one when you change the code it covers.
- Do not add a benchmark, a duration limit, or a size limit, and do not measure
  performance unless the user asks.

Install nextest with `cargo install cargo-nextest --locked` if needed. If
`cargo fmt` changes files, re-stage them.

| When | Additional check |
|---|---|
| Before every commit | `bash scripts/check-source-hygiene.sh` (R6.1, R6.4) |
| Dependencies change | `cargo deny check advisories licenses sources` |
| `vendor/` changes | `cargo fmt --all --check` and `bash scripts/check-vendored-advisories.sh`, which audits the copies that `deny.toml` cannot see, with its exceptions in `deny-vendored.toml` |
| CI scripts change | `bash scripts/test-ci-scripts.sh` on Linux or macOS. On Windows it takes minutes: leave it to CI |
| Build inputs or CI path filters change | `bash scripts/check-ci-filter-coverage.sh` |
| `.github/` changes | `bash scripts/check-workflows.sh` and `uvx zizmor@1.32.0 --config .github/zizmor.yml --min-severity high .github` (set `GH_TOKEN` for online audits) |
| `crates/paneflow-peer/` or `crates/paneflow-host/src/peer.rs` changes | `bash scripts/identity-matrix.sh` |

The identity run needs Linux, `/dev/kvm`, and Podman.
Commit any required `Cargo.lock` update. CI commands that resolve the lockfile
use `--locked` or `--frozen`.

## Platforms and tests

Use [the libghostty manifest](native/libghostty/manifest.toml) for shipping
targets (R3.2). Clippy sees only active target branches, even with
`--all-targets`. Say in one line which platforms you ran. Check Wayland manually and Windows behavior on real hardware.

On the Windows machine, do not build or test in WSL to cover Linux: it is slow
and wears the SSD. Validate on Windows, list the Linux checks that remain, and
leave them for the Fedora machine or the final CI pass. Testing Paneflow's own
WSL panes from the Windows app is the exception.

- Keep self-contained tests beside the module and broader UI checks in
  `src-app/tests/`. Place every item before the inline test module, even
  behind another target's `cfg` (`scripts/check-source-hygiene.sh`).
- For a fix, prove the regression before and after at the point where the
  user sees the result, with one run of each (R7.1). Check UI changes manually as well.
- Test outcomes under generous deadlines, never a duration (R7.2). Treat flaky
  results as failures (R7.3).

## Development and live sessions

Fetch the pinned archives with `scripts/fetch-libghostty.sh` or
`scripts/fetch-libghostty.ps1` after cloning or changing the pin (R1.1).
For UI or agent tests, start a debug instance with a unique lowercase tag.

| Platform | Command |
|---|---|
| Linux (Vulkan) or macOS | `scripts/dev.sh --tag my-test` |
| Windows (PowerShell 7) | `./scripts/dev.ps1 -Tag my-test` |

These scripts build both the desktop and its session server. The Windows
script also fetches ConPTY. A plain `cargo run` builds only the app by default.
Each tag gets its own `PANEFLOW_HOME` under `~/.paneflow-dev-<tag>` (R1.5).

The server can outlive the window. For cleanup, set `PANEFLOW_HOME` to that
tag's directory in the cleanup shell and clear any inherited
`PANEFLOW_SERVER` that points elsewhere. Use the debug binary from the same
build to run `paneflow server status` and check that its PID is the test
server's. Run `paneflow ls` with the same environment: if the profile has
live sessions, stop cleanup. Otherwise run `paneflow server stop --yes`.

Never test in the installed app or stop Paneflow by process name. This can
terminate the user's sessions, including your own shell. If another instance
prevents a measurement, defer the measurement.

Nothing stops you from typing into or closing another pane (R4.2), so act on a
pane you did not open only when the task asks for it. Use `paneflow ls`,
`paneflow read <target>`, and `paneflow search <target> <pattern>` for inspection.

## Server and clients

`paneflow-server` runs the session host and the worker in one process per
state home (R1.5). The desktop and CLI use the server's public HTTP API.
Discover methods through `GET /api/help` (JSON) and `GET /llms.txt` (plain
text), or use `paneflow api list --json` and `paneflow api describe <method>`.
The server routes window-only actions through `client.perform` to a connected
client discoverable by an authorized caller via `client.list`.

The server commits each layout change to `state.db`, its SQLite database under
`PANEFLOW_HOME`, before it answers. Only the server opens that file. A
`session.json` from an older version is imported once and kept as it is.
Windows apply the confirmed workspace view and keep their local window state
in `window-state.json`. A tab holds one tiled tree and an ordered list of
floating windows, each with its own tree, its bounds as shares of the tab, and
a minimized flag. All of it is shared: a floated, moved, or minimized pane
looks the same in every window. A server restart ends running processes.

## Project conventions

- Keep code and configuration free of comments (R6.1). Read a vendored
  crate's manifest header before editing or updating it.
- Reuse the profiles in `Cargo.toml`. A profile per run duplicates the build
  tree. Build the main checkout in the default target directory.
- Work directly on local `main` in the main checkout unless Arthur explicitly
  requests a separate branch.
- For a requested branch on Windows, take one of the permanent worktrees `C:\dev\pf-1`
  to `pf-5` instead of creating one: they are already compiled, and
  each has its own target directory configured. `git worktree list --porcelain`
  shows which are locked, so in use.
  - Claim: `git worktree lock --reason "<task>" C:/dev/pf-1`. If it is already
    locked, take another. Then run `git switch -c <branch> origin/main` there.
  - Release, once the work is committed: `git switch --detach origin/main`,
    then `git worktree unlock C:/dev/pf-1`. Never remove these worktrees or
    their target directories.
- Any other worktree needs its own target directory, because two checkouts
  sharing one reuse each other's crates: set `CARGO_TARGET_DIR` to
  `$HOME/.cargo-worktrees/<worktree>` for every command there, and delete it
  with the worktree. A new directory per command recompiles every dependency.
- Git ignores `tasks/`. Keep briefs, plans, and evidence there. When using a
  worktree, update task status in the main checkout (`C:\dev\paneflow` on
  Windows or `~/dev/paneflow` on Linux) before reporting completion.
  Keep a commit message to about 15 lines.
- When porting behavior from a supplied codebase, trace the rendering path and
  its pinned dependencies before implementing the behavior. Preserve the
  behavior demonstrated by the source. For visual changes, compare the painted
  layers in the requested state, including local style overrides, with the reference.
  When changing pane spacing, check the gap between tiles and the gap to the
  right dock in both interface styles.
  Check sidebar hover and selection separately in each view and interface
  style. Rounded uses 16 px corners for Activity cards and fully rounded
  ends for Projects and Agents tabs.
- For scope and design, trust the code and the owner's latest message. Briefs,
  PRDs, and plans record past intent: do not cite their scope cuts as limits.
- Use branches like `feat/description` and atomic commits like
  `feat(agents): US-004 - adapt the Codex hook`.
  Include a screenshot or short recording for UI changes in a PR.

## Where the rest of the knowledge lives

Read the reference that matches the task.

| Task | Reference |
|---|---|
| Issues, commits, PRs, review replies, or repository prose | [Technical writer](.agents/skills/technical-writer/SKILL.md) |
| UI design, controls, or GPUI upgrades | [Design](DESIGN.md) and [GPUI pitfalls](.agents/skills/maintainer/references/gpui.md) |
| Terminal probes, updates, or debug overrides | [Debugging](.agents/skills/maintainer/references/debugging.md) |
| Isolated Linux UI checks | [Desktop tests under Xvfb](.agents/skills/maintainer/references/desktop-testing.md) |
| Rust, libghostty, ConPTY, agent runtimes, fixtures, or packaging | [Maintainer](.agents/skills/maintainer/SKILL.md) |
| Release, signing, or recovery (R8.3) | [Release](.claude/skills/release/SKILL.md) |
| Persistent session qualification | [Qualification protocol](.claude/skills/release/references/persistent-qualification.md) |
| Pane scripting or public user help | [Scripting](https://paneflow.dev/docs/scripting) and [user docs](https://paneflow.dev/docs) in the private site repository |
