# Rules

These rules win over `AGENTS.md`. Cite an ID when a change touches its rule.

- **R0.1** Change a rule only in its own pull request, approved by @arthjean.

## Architecture

- **R1.1** libghostty is the only terminal engine; in the app, its types stay under `src-app/src/terminal/`.
- **R1.4** Git goes only through the `git` CLI: no libgit2, no gitoxide.
- **R1.5** Persistent state lives under `PANEFLOW_HOME`, resolved through `crates/paneflow-home`.
- **R2.1** Never block the UI thread: file access, git, and directory walks run in the background.
- **R3.2** Every change works on Linux, macOS, and Windows.

## Security and privacy

- **R4.2** Any identified local program, a sandboxed agent included, may act on any pane without a prompt.
- **R4.3** A remote caller needs a paired device or a listener the user opened; an unidentified caller is refused.
- **R4.4** Telemetry is opt-in and never sends terminal content, paths, or prompts.

## Code and tests

- **R6.1** No comments in code or configuration: names, types, and tests carry the intent.
- **R6.4** No design notes, reports, or extra READMEs in the repository: user docs live on paneflow.dev.
- **R7.1** A bug fix comes with a test that fails without it.
- **R7.2** Tests check outcomes, never speed; a deadline only catches a hang.
- **R7.3** Never skip, delete, or loosen a test to make a change pass.

## Delivery

- **R8.2** Link issues with `Refs #123`; only @arthjean decides when to close them.
- **R8.3** Only @arthjean decides when to release; a published tag never moves.
