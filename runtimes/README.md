# Runtime packages

Each built-in coding agent is described by one `runtimes/<slug>/runtime.toml` file. `paneflow-agent-config/build.rs` discovers every descriptor, validates the complete set, and generates the constant Rust registry consumed by the app and helper binaries. No runtime TOML parser is linked into shipping binaries.

Adding a detection-only runtime requires one new directory and no Rust edits. Give it at least one command alias, select the `none` hook adapter, and add one suggested preset. Its turn status needs no declaration: Paneflow shows it whenever the agent reports it through OSC 7501 (see [Turn status](#turn-status)). The new runtime then appears in the agent launcher at its `display.order`, gets its row in the Settings visibility table under its `display.visibility_config_key`, and receives a PATH shim unless it declares `detection.title_prefix`. The Rust handles such as `TerminalAgent::ClaudeCode` are generated from the slugs by `runtime_identity_constants!`, so the app never repeats a runtime id.

The Windows installer (`packaging/wix/main.wxs`) and the script the release workflow stages the helpers with (`scripts/stage-windows-helpers.ps1`) each list one shim per shimmed runtime, named after its first command alias. A runtime with `detection.title_prefix` gets no shim: the shim announces a session as soon as its alias runs, before any title can confirm the program is the agent. `cargo test -p paneflow-agent-config` fails, naming the alias, when either list misses a runtime or keeps one the catalog no longer has.

## Descriptor

The schema is strict. Unknown fields, unsupported enum values, a directory and `slug` mismatch, malformed reverse-DNS ids, and duplicate ids or aliases fail the build with the descriptor path. The retired `[lifecycle]` section is an unknown field too.

Required top-level fields:

- `schema_version = 1`
- `id`: stable reverse-DNS identity
- `slug`: identical to the package directory name
- `label`: user-facing name
- `platforms`: any of `linux`, `macos`, and `windows`

`[display]` defines the unique `order`, `tint` as optional `#RRGGBB`, `icon_asset_path`, `icon_multicolor`, `visibility_config_key`, and an optional `status_since`. `order` sorts the launcher, the visibility table and the session sidebar. `visibility_config_key` is the unique `paneflow.json` key that shows or hides the launcher button: a lowercase snake_case name ending in `_button_visible`, read from the configuration whatever the runtime, so it needs no matching Rust field. When the key is absent or `null`, the button follows install detection of the canonical command alias. `status_since` is the first release of the agent that reports its turn status through OSC 7501, written as a plain `X.Y.Z` version: the sidebar's "No status" tooltip names it so the user knows what to update. Declare it only for a release whose reports a live probe has observed, or that the agent's changelog confirms; the build rejects any other format, naming the descriptor, and a runtime without it gets no version in the tooltip. Claude Code declares `2.1.295`, and Antigravity `1.5.25`, the release probed in a Paneflow ConPTY (its changelog names 1.4.0, but 1.5.10 changed how it reports background work).

`[detection]` defines `command_aliases`, `process_aliases`, normalized `script_path_signatures`, and an optional `title_prefix`. The first command alias is the canonical executable. Generic interpreters such as `node`, `sh`, and `python` must not be aliases. Script signatures identify their wrapped runtime from an argv path instead. `title_prefix` makes the host accept a foreground process as this runtime only while the pane's last OSC 0/2 title starts with it; otherwise the process is not an agent and no agent row appears. An alias that another common program also uses is contested: today `fx`, also the name of the fx JSON viewer. The build refuses a contested alias without `title_prefix`. fx 0.0.12 titles its window `fx v<version> | <folder>`, so its descriptor declares `title_prefix = "fx v"`.

`[environment]` defines `strip_inherited`, the provider environment variables that must not leak into a nested launch.

`[integration]` defines a user-facing `summary`, optional `post_install_step`, and `hook_adapter`, one of `none`, `claude`, or `codex`. Only `claude` and `codex` have an installer; their hooks name the agent and carry the session metadata that makes a conversation resumable, never its turn status. The build rejects any other adapter, naming the descriptor, the field, and the accepted adapters. A summary describes the integration the runtime really has. A new detection-only runtime uses `hook_adapter = "none"`; adding a new provider-specific hook adapter is an explicit core change that ships its installer.

The same section drives `paneflow integrations install`. Optional `skills_dir` names a verified skills directory where the engine installs the versioned `paneflow-conductor` skill: `claude` (`skills/` under the Claude config directory, honoring `CLAUDE_CONFIG_DIR`) or `agents` (`~/.agents/skills`, `%USERPROFILE%\.agents\skills` on Windows, which Codex and Gemini CLI read). Leave it out for a runtime whose skills location is not verified. Each directory is an explicit core change, and the build lists the accepted values for an unknown one.

The worker also uses the catalog to tell an agent from the user. When a pane process calls the worker, as `paneflow do` and `paneflow ask` do, the worker reads its process chain up to the pane's leader: a process that matches a runtime's `detection` aliases or script signatures is that agent, and a chain it cannot read counts as an agent too. An agent the catalog does not know, whose chain the worker reads in full, is treated as the user: `paneflow do` runs actions that do not declare `agents = true` for it, and its `paneflow ask` questions are attributed to a script rather than to an agent. A descriptor for that runtime fixes it, because the worker then recognizes the agent from its `[detection]` section.

Optional `[resume]` declares how Paneflow reopens a conversation. `session_argv` and `fork_argv` are argv arrays that contain the `{session_id}` placeholder exactly once as a whole argument, and `continue_argv` reopens the most recent conversation without it. The program of every template must be one of the runtime's `detection.command_aliases`, never the placeholder, and the other arguments use only ASCII letters, digits, `-`, `_`, `.` or `=`. `session_id_pattern` is a regex every stored id must match, on top of Paneflow's own refusal of ids that start with `-` (CWE-88); the build rejects an invalid pattern. `failure_markers` lists texts the CLI prints when it cannot find a conversation, captured from the real CLI into `fixtures/resume-failure.txt`. Declare `fork_argv` only for a fork flag verified on the installed CLI. A runtime with `continue_argv` and the `none` hook adapter never reports its session id, so the desktop records it from the host's foreground observation with an empty id. After a host loss such a pane reopens in its folder and types `continue_argv`; when several panes of that runtime share the folder, none resumes on its own and each shows a banner whose button types the command in the pane the user picks.

Optional `[sessions]` names the `reader` that lists past conversations for the session sidebar: one of `claude`, `codex`, `opencode`, `pi`, `gemini`, or `grok`. A reader is the Rust code that understands one provider's session store, so the build rejects any other value and lists the accepted readers; a new provider store is an explicit core change. Runtimes with the `claude`, `codex`, `opencode`, or `pi` reader can also title tabs automatically, tried in `display.order` when the tab's own agent cannot.

Optional `[update]` tells Settings › Agents how to update the CLI. `npm_package` names the npm package the CLI ships as: Paneflow reads its latest version from the npm registry and, when the installed CLI lives in a global package directory it can attribute to npm, bun, pnpm, Yarn or Volta, updates it with that tool, pinned to that version. `self_update` is the argv of the CLI's own updater, used when no package manager or Homebrew owns the install; its program must be one of the runtime's `detection.command_aliases` and its other arguments use only ASCII letters, digits, `-`, `_`, `.` or `=`. `curl_script` and `powershell_script` are the https URLs of the vendor's official installer, offered as an explicit update method that runs `curl -fsSL <url> | bash` on Linux and macOS and `irm <url> | iex` in Windows PowerShell; the build rejects any other scheme and any space, quote or shell metacharacter. Without a package or a script the user can still pick npm, bun, pnpm or Yarn only when `npm_package` is declared. Declare only a package name and an updater verified against the real CLI. A runtime without the section still shows its version, and Settings tells the user to update it with the installer they used.

Each `[[suggested_presets]]` entry defines `id` and `command`. The first preset is the built-in launch command and its id remains the persisted Paneflow agent tag, so it takes no other field. Each later preset is an extra launcher entry and may add a launcher `name`, a `platforms` subset of the runtime's platforms, an `env` table for the launched process, and `tmux_compat = true`. A `tmux_compat` preset runs its command with `TMUX` and `TMUX_PANE` set and with `bin/tmux-compat/` of the Paneflow home first on PATH, where `tmux` is the `paneflow` binary itself. Each pane it opens through that shim joins the same team, and the team is authorized by a token issued when the preset is launched. Such a preset cannot declare Windows. Claude Code agent teams use it to open each teammate in a Paneflow pane. A descriptor remains available for labels, colors, icons, and detection on every target, while launch presets are offered only on declared platforms.

## Turn status

Paneflow takes a runtime's turn status only from the OSC 7501 program status the agent reports (https://www.superlogical.com/rex/docs/build/program-status). A descriptor declares nothing for it: a recognized runtime that reports `working`, `blocked`, `idle`, `done` or `error` gets its sidebar state and its notifications, and one that reports nothing shows no turn status. Paneflow reads no screen text, no keystroke and no terminal bell to guess a state.

The captures under `runtimes/claude-code/fixtures/screens/` and `runtimes/codex/fixtures/screens/` stay as the normal screens that keep each `[resume] failure_markers` entry free of false positives.

## Validation

Run:

```powershell
cargo test -p paneflow-agent-config --locked
cargo check -p paneflow-shim -p paneflow-ai-hook -p paneflow-app --locked
```

The catalog suite also rejects the `node`, `sh`, and `python` false positives, refuses a contested alias without `title_prefix`, and checks every resume failure marker against its captured failure and the normal screens.
