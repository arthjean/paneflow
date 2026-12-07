# Contributing to Paneflow

Paneflow is open source and developed in public. Its maintainer makes most
changes, and pull requests from anyone are welcome and go through the same CI
checks. Only maintainers can push branches to this repository, add labels, or
approve a first CI run, so outside contributors work from a fork and a
maintainer handles those steps for them.

Code conventions live in [AGENTS.md](../AGENTS.md): the gates each change must
pass, the boundaries the code does not reveal, and the rules coding agents
follow. Read it before you change code, whether you write the change yourself
or with an agent. [ARCHITECTURE.md](../ARCHITECTURE.md) covers the module
layout and thread model, and [DESIGN.md](../DESIGN.md) the visual rules.

All activity in this repository, its Discussions, and the Discord server
follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## Report a problem

Open an issue with the
[bug report form](https://github.com/arthjean/paneflow/issues/new?template=bug_report.yml).
It asks for the block that **Help > System Info** copies, the steps to
reproduce, and the application log. Report a security vulnerability
[privately](https://github.com/arthjean/paneflow/security/advisories/new), never
in a public issue. Ask questions on [Discord](https://discord.gg/UqGM29Gvat).

## Set up a checkout

Rust is pinned to 1.100.0 by `rust-toolchain.toml`, and rustup installs it on
the first build. Linux needs Vulkan and the Wayland and X11 development
libraries. Outside contributors clone their fork.

```bash
git clone https://github.com/arthjean/paneflow.git
cd paneflow
scripts/fetch-libghostty.sh
scripts/dev.sh
```

`scripts/fetch-libghostty.sh` places the terminal engine archives that the
build links, after checking them against `native/libghostty/manifest.toml`.
Without them the build fails. On Windows, run `scripts/fetch-libghostty.ps1`
and `scripts/dev.ps1` in PowerShell 7; `dev.ps1` also fetches the pinned
ConPTY runtime. The browser host needs a separate CEF archive from
`scripts/fetch-cef.sh` only when you work on it.

`scripts/dev.sh` builds the app and its session host and runs the window. A
debug build keeps its state in `~/.paneflow-dev`, apart from the installed
app's `~/.paneflow`, so your live sessions stay untouched even when you
develop from inside a Paneflow pane. To run a second instance with its own
state, pass a tag:

```bash
scripts/dev.sh --tag review
PANEFLOW_HOME=~/.paneflow-dev-review target/debug/paneflow serve stop
PANEFLOW_HOME=~/.paneflow-dev-review target/debug/paneflow host stop
```

Stop a dev instance through its home's `stop` commands or by the PID you
started. **Never stop Paneflow processes by name** (`pkill paneflow-host`,
`killall paneflow`): the installed app's processes carry the same names, and
killing them ends every live pane on your machine.

## Make a change

Start from the latest `main` and keep each pull request to one change. Put
unrelated formatting, renames, and cleanup in their own pull requests, so each
one can be reviewed and reverted on its own.

For a larger feature, propose the design first in an issue or in the
[Ideas discussions](https://github.com/arthjean/paneflow/discussions/categories/ideas):
what the user does, which part of Paneflow owns it, and how it behaves on each
platform. Agreeing on the shape early saves you a rewrite.

These rules apply to every change, and AGENTS.md explains each one:

- libghostty is the only terminal engine. A second engine or parser does not
  come back.
- Every git operation goes through the user's `git` CLI. Paneflow has no
  in-process git implementation such as libgit2 or gitoxide.
- A change works on Linux, macOS, and Windows, or ships a graceful fallback
  on the platforms it does not support.
- The UI thread never blocks: file I/O, git subprocesses, and directory walks
  run in the background.
- `paneflow-shim` and `paneflow-ai-hook` have hard size caps checked in CI.
  Talk to the maintainer before you add a dependency to either.
- Source code carries no comments. Intent goes into names, types, tests, and
  the repository documents.
- A unit test asserts an outcome under a generous timeout. Latency budgets
  live in the perf gates.

### Work with agents

We are in the age of agents, and Paneflow is built for it: contributing with
AI is encouraged, from the first investigation to the pull request. Let your
agents read the code, write the change, run the gates, and draft the issue or
the pull request description.

You stay responsible for every choice made under your name: each issue you
publish, each line of code you propose, each reply you post. Drive your agent
the way you would review a colleague's work:

- **Point it at [AGENTS.md](../AGENTS.md)** before it changes anything.
  `CLAUDE.md` imports it, and Codex and other agents read it directly. Check
  that the result follows it: the gates, the boundaries, the cross-platform
  rule.
- **Have it write prose with the `technical-writer` skill** in
  [`.agents/skills/technical-writer/`](../.agents/skills/technical-writer/SKILL.md).
  Issues, pull request titles and descriptions, commit messages, review
  replies, and documentation all follow it. Codex loads it from that folder;
  point other agents at the file.
- **Verify what it claims.** Run the changed behavior yourself, and check
  that the pull request description matches the diff and that every command
  listed under Validation actually ran.

An issue or a pull request that shows nobody checked it, with rules ignored,
claims that do not hold, or a description that does not match the diff, is
closed, whoever wrote it.

## Test your change

Run the gates CI runs before you push:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo nextest run --workspace --locked --profile ci
```

`cargo test --workspace --locked` runs the same suite if you do not have
`cargo-nextest`. Some changes need more: a dependency change needs
`cargo deny check`, a workflow change needs `scripts/check-workflows.sh`, and
the browser host and the sandbox have their own suites. The
[gates section of AGENTS.md](../AGENTS.md#gates-you-must-not-skip) lists each one
and when it applies.

Then run your build through the changed behavior. CI's visual smoke jobs do
not cover every screen, so a UI change needs a manual pass and a screenshot or
a short recording in the pull request.

Code behind `#[cfg(windows)]` is compiled out on Linux and macOS, so only the
Windows CI job lints it. If you cannot build on Windows, read the item order
of any file you touch: nothing may be declared after a `mod tests` block.

## Open a pull request

1. Push your branch, named `feat/<description>` or `fix/<description>`, and
   open the pull request against `main`. Open it as a draft until your gates
   pass.
2. Write the title as a Conventional Commit, such as
   `fix(sidebar): keep the agent status after a rename`. Leave out bracketed
   prefixes like `[bug]`: the type goes in a label.
3. Fill in the pull request template: what changes for users, why, the
   validation you actually ran, and the platforms you checked. Link the issue
   with `Refs #123`; the maintainer closes it.
4. Keep commits atomic, one coherent intent each, with the same
   `type(scope): description` format.

Every pull request carries exactly one `type:` label. Only maintainers can add
labels, so leave it off and a maintainer adds it during review.

## CI checks

CI runs on every push to a pull request. A result counts only for the exact
commit it ran on. These checks must pass before a pull request merges:

| Check | What it covers |
|---|---|
| `tests_pass` | Style (fmt and clippy), the Linux x86_64 tests, the perf gates, the cargo-deny and zizmor audits, the macOS and Windows builds and render smokes, the Linux aarch64 build, and the browser jobs |
| `libghostty validation` | The Linux terminal engine when its inputs change: reproducible rebuild, bindings and ABI, fuzzing, and package smoke tests |
| `libghostty macOS validation` | The same for macOS |
| `libghostty Windows validation` | The same for Windows |

If CI does not start on your first pull request, a maintainer needs to
approve the workflow run. If a check fails, push the smallest fix to the same
pull request and wait for a passing run on the new commit.

Mark the pull request ready for review when, for its current commit, every
required check passed, you ran the changed behavior yourself, the diff holds
only the files this change needs, and the documentation is up to date.

## Labels

Every label belongs to one namespace. An issue or pull request carries one
`type:` label; the other namespaces are added during triage.

| Namespace | Meaning |
|---|---|
| `type:` | What the change is: `bug`, `feature`, `improvement`, `maintenance`, `docs`, `release`, `security` |
| `state:` | Where triage stands: `needs triage`, `needs info`, `needs repro`, `reproducible` |
| `area:` | The part of Paneflow involved, such as `terminal`, `agents`, `sessions` or `git` |
| `platform:` | Set only when the bug happens on one platform, such as `windows` or `linux/wayland` |
| `severity:` | For bugs, from `S0` (users cannot work) to `S3` (papercut) |
| `meta:` | `regression` (it used to work) or `upstream` (the defect is in GPUI, libghostty, CEF or an agent CLI) |

The bug report form adds `type: bug` and `state: needs triage`. Triage is
complete once the issue has an `area:` label and, for a bug, a `severity:`
label; `state: needs triage` is then removed. A duplicate or a declined issue
is closed with GitHub's "duplicate" or "not planned" reason, not with a label.

## Update the docs

Update the documentation in the same pull request as the behavior it
describes. `AGENTS.md`, `ARCHITECTURE.md`, and `DESIGN.md` live in this
repository; the CLI's help text lives in its `#[command]` and `#[arg]`
attributes.

The user manual at [paneflow.dev/docs](https://paneflow.dev/docs) is built from
a private repository. `docs/user/` is a generated mirror of it: do not edit it.
When your change makes a manual page wrong or incomplete, add a `## Docs`
section to the pull request description with the exact change each page
needs, and a maintainer makes it:

```md
## Docs

- https://paneflow.dev/docs/troubleshooting, "Collect diagnostics": replace "<current text>" with "<new text>".
- https://paneflow.dev/docs/keybindings: add "<new paragraph>" after the first table.
```

## Releases

The maintainer cuts every release by bumping the version and pushing a tag,
as [the release runbook](../docs/release/runbook.md) describes. Do not edit
`CHANGELOG.md` or the version in `Cargo.toml`.

## License

Paneflow is licensed under [GPL-3.0-or-later](../LICENSE). A contribution you
submit for inclusion in Paneflow is licensed under the same terms.
