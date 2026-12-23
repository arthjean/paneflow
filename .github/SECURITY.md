# Security Policy

## Supported versions

Security fixes land on the latest release. Always run the most recent version
from the [releases page](https://github.com/arthjean/paneflow/releases/latest)
or your package manager.

## Reporting a vulnerability

**Please do not open a public issue for security reports.**

[Report it privately](https://github.com/arthjean/paneflow/security/advisories/new)
through GitHub, or choose **Report a security vulnerability** when you open a new
issue. Include:

- a description of the issue and its impact,
- steps to reproduce (or a proof of concept),
- the block from **Help > System Info** (or `paneflow --version`, the OS and the
  display server when Paneflow does not start).

If you cannot use GitHub, email **arthur.jean@strivex.fr** instead.

You can expect an initial acknowledgement within 72 hours. Once a fix is ready,
a patched release is published and the report is credited unless you prefer to
stay anonymous.

## Scope

Areas most relevant to Paneflow's threat model:

- the **JSON-RPC IPC server** (Unix socket / named pipe) and any method it
  exposes,
- the **agent-facing surface** of that server: how `surface.read` and
  `surface.search` fence pane output as untrusted data server-side, how the
  server identifies each caller, and how it admits another machine only through
  a paired device or a listener the user opened. Any local program may act on
  any pane by design, including from a sandboxed pane,
- the **in-app updater** (download, signature verification, atomic install),
- PTY handling and any path where untrusted agent or terminal output reaches a
  privileged surface (for example OS notifications).

Verifying release artifact signatures is documented per platform in
[the signing references](../.claude/skills/release/references/).
