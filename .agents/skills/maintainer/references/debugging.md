# Debugging a tagged desktop

Set these variables in the shell that launches the debug build with
`scripts/dev.sh --tag probe` or `./scripts/dev.ps1 -Tag probe`. Choose a
unique tag for each concurrent instance. Use the same tag for repeated runs
that need the same state.

| Setting | Effect |
|---|---|
| `RUST_LOG=info` | Show structured logs. |
| `PANEFLOW_LATENCY_PROBE=1` | Measure keystroke-to-pixel latency. |
| `PANEFLOW_PIXEL_PROBE=1` with `RUST_LOG=debug` | Log cell, glyph, and quad positions. |
| `PANEFLOW_PIXEL_PROBE_OVERLAY=1` | Draw the pixel probe over the terminal grid. |
| `PANEFLOW_DEV_INSTALL_METHOD=apt` | Simulate a package install. Other values include `dnf`, `zypper`, and `rpm-ostree`. |
| `PANEFLOW_DEV_FORCE_UPDATE=9.9.9` | Exercise the available update UI. |
| `PANEFLOW_DEV_BLUR_SUPPORT=none` | Simulate missing blur support under Blended. Use `full` for support. |

A desktop launched from a pane drops the pane markers in
`paneflow_host::env::PANE_CONTEXT_ENV` before it starts its server. Each
tagged home owns its server endpoint. Clear any inherited `PANEFLOW_SERVER`
that points elsewhere before you drive a tagged instance.
