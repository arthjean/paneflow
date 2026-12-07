<!-- Agents: write this description with the technical-writer skill in .agents/skills/technical-writer/SKILL.md. -->

## Summary

<!-- What changed and why? Link the issue with "Refs #123". -->

## User-visible behavior

<!-- Describe the behavior users will notice, or write "None". -->

## Validation

<!-- Check every command you ran, and describe how you ran the changed behavior yourself. -->

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `cargo nextest run --workspace --locked --profile ci` (or `cargo test --workspace --locked`)
- [ ] The extra gates AGENTS.md lists for the files this change touches
- [ ] Ran the changed behavior in a debug build

## Platforms

Paneflow ships on Linux, macOS, and Windows. Check each platform you ran the
change on, and say how the others are covered (a fallback, a stub, or CI only):

- [ ] Linux (Wayland, X11)
- [ ] macOS (Apple Silicon)
- [ ] Windows 10/11

## Screenshots / recordings

<!-- Required for UI changes: screenshots or a short recording. -->

## Docs

<!-- If a page on paneflow.dev/docs becomes wrong or incomplete, list the page, the section, and the exact change. Otherwise write "None". -->
