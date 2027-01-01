# Changelog

Notable changes to Paneflow are summarized here. Release artifacts and full
notes are available on the [GitHub Releases](https://github.com/arthjean/paneflow/releases) page.

## [Unreleased]

### Upgrade notes

- **Any program on this machine can act on any pane.** A script or an agent in a pane can type into, clear, rename, stop, restart, and close any pane of any workspace through `paneflow send`, `paneflow api call`, or Lua, with no prompt and no setting. `PANEFLOW_IPC_SCRIPTING`, `PANEFLOW_IPC_ORCHESTRATION`, and `ai_unrestricted` no longer do anything: an older `paneflow.json` still loads, and Settings loses **AI free access**. A process in a pane still cannot stop the session host or attach to the layout, and another machine still needs a paired device or a listener you opened.
- **The server keeps pane, tab, and workspace IDs.** Saved IDs keep naming the same items after a restart. The server applies and saves changes to the shared layout. Windows update from the confirmed view.
- **The saved layout moves from `session.json` to `state.db`.** The server imports `session.json` the first time it starts and leaves that file as it was, so an older version still opens the layout you had before the update; changes made since then stay in `state.db`. If `state.db` is damaged or comes from a newer version, Paneflow sets it aside under a new name and the window says why and where it is. `paneflow server status` shows the same message. Until you move that file away, Paneflow cleans up no terminal, because the layout you lost may still name it. The server confirms a change once it is on the disk; when it cannot save one, on a full disk for example, it refuses the change, and the window and the command that asked say why.
- **A one-time restart moves a running legacy session host to the Paneflow server.** If the previous host is still running when you open this update, Paneflow asks before replacing it. **Quit** leaves that host and its programs running. **Restart server** ends the old processes and restores the saved workspaces on `paneflow-server`. Programs that report Program Resume can reopen under your resume settings. Later launches can reuse the new server without this migration prompt.
- **`paneflow ls` lists the workspace of the pane it runs in.** Pass `--scope all` to list every workspace. `paneflow read`, `search`, `send`, `key`, and `flow run` look for their target in the calling pane's workspace first, then in every other one; `--scope workspace` stops at the calling pane's workspace.
- **`paneflow read` and `surface.read` give the pane's text as it is.** The `<untrusted_terminal_output>` block around it is gone, with the **Injection fence** setting. `paneflow read --raw`, a `fenced` parameter and an `ai_injection_fence` key in `paneflow.json` are still accepted and change nothing.
- **Docks and main window geometry live in `window-state.json`.** Paneflow still reads the main window and dock state from older files. Panes that had their own window return to their tab.
- **One `background_style` key replaces Mica and the per-platform material switches.** Settings › Themes › Background style now offers **Themed** and **Blended** on every platform, and saving it writes `"background_style": "themed"` or `"blended"` and removes `window_backdrop`, `windows_terminal_material`, `windows_chrome_material`, `windows_material_veil`, `macos_chrome_material`, `linux_terminal_material` and `linux_chrome_material`. A config without the new key keeps its look: a material switch that was on gives Blended, `window_backdrop` set to `opaque` or `off` gives Themed. The **Mica** style is gone: a Windows config on Mica opens Blended, the Acrylic backdrop under a theme veil; pick **Themed** for solid theme colors. `"background_style": "mica"` typed by hand opens Themed. `PANEFLOW_WINDOW_BACKDROP` is removed and no longer read: use `background_style`, and in a debug build `PANEFLOW_DEV_BLUR_SUPPORT=none` to see the look of a desktop that cannot blur.

- **The window now receives requests through the server.** Paneflow commands, Lua scripts, and the tmux shim use the server API. Set `PANEFLOW_SERVER` to select a server. Read its method catalog at `/api/help` and its text guide at `/llms.txt`, or run `paneflow api list` and `paneflow api describe <method>`. A pane no longer exports `PANEFLOW_SOCKET_PATH`. Commands run with the retired variable and no `PANEFLOW_SERVER` print a notice naming the replacement. The retired `PANEFLOW_ALLOW_SOCKET_OVERRIDE` variable has no effect. Authorized callers find connected windows through `client.list` and request window actions through `client.perform`. Opening a second window on the same home still requires `PANEFLOW_ALLOW_MULTIPLE=1`. Lua actions started by a window can queue work for that window. Calling `paneflow.client.queue` from `paneflow do` reports that no Paneflow window is attached. Calling `client.dispatch_action` through the CLI no longer reaches a window. Scroll replays accept traces up to 20 seconds, down from 60. If `client.perform` cannot wait long enough for the replay, it refuses the request and names `timeout_ms`.
- **An action run from outside the window keeps the caller's own rights.** An `action.invoke` that sends `ctx.origin` `key` or `palette` no longer runs with the window's rights: only a run the window itself starts over its own connection does. `ctx.client_id` may name only the caller's own client; any other id is refused. Work an action schedules for later, such as a `paneflow.after` timer or an output callback, keeps the rights of the run that started it while that run lasts and loses them once it ends. Timers and handlers in `init.lua` with no originating run call server methods such as `surface.send_text` with the rights of a caller outside Paneflow.

### Added

- **Reach Paneflow from the notification area.** An icon shows whether the server is running, and stays after you close the window for as long as the server runs. Its menu opens the window or the settings, checks for updates, copies the version details, and quits. **Quit Paneflow** quits for good: it also stops the server and its programs, without asking unless your setting stops everything and an agent works or waits for you. A server that starts with the machine keeps running. The icon follows the light or dark taskbar. Turn it off, or hide it once the window closes, in Settings › General.
- **Manage your remote hosts from the window.** Paneflow now connects to your saved hosts by itself and keeps trying, waiting up to 30 seconds between two attempts, until you disconnect one. A host you disconnect stays disconnected after a restart. Right-click a host in the sidebar to open a session on it, move it up or down, connect, disconnect, edit, or remove it. **Edit Host** changes its URL, name, and icon, for a paired host too. **Add Remote Host…** is in the main menu and the command palette. Once you have a remote host, this computer has its own header and moves among the others. Click a header to collapse or expand its sessions. Its icon pulses while Paneflow connects and becomes a warning when it can't: hover it to read why, and click it to retry. If a remote session was on screen when you quit, Paneflow shows it again at the next start, as soon as its host answers within 90 seconds. The order is kept on this computer.
- **See and manage the tabs of your remote workspaces in the sidebar.** Under each host, every workspace now lists its tabs with their agent, status, and result, like the workspaces of this computer. Click a tab to open it, hover it to see what runs in it, or open a new one with the plus button. Drag a tab to reorder it or to move it to another workspace of the same host, and drag a workspace to reorder it. Right-click to rename, mute, move, or close a tab or a workspace. Each window remembers the workspaces you collapse, and the sidebar filter finds remote tabs too. The narrow sidebar shows one tile per tab, with a line above each workspace.
- **Remote workspaces open in the normal window.** Their panes now split, zoom, float, resize, swap, and hold several terminals like the ones of this computer, with the same headers and shortcuts, and their tabs show in the tab bar when you keep it above or below the panes. Files, Diff, Editor, and Git stay with the workspaces of this machine. Paneflow says so when you ask for them in a remote workspace.
- **Forward a port of a remote host from the window.** In a remote workspace, run **Forward port…** from the command palette and type a port, `host:port`, or a URL. Paneflow then listens on this computer only, on the same port when it is free. Choose a running forward to open it in the browser, or close it with **Close port forward…**. A click on a `localhost` link or address in a remote pane opens it through a forward too. A forward resumes after a cut connection and ends when you disconnect the host or quit.
- **Open a file of a remote host by clicking its path.** In a remote pane, hold the link key and click a file link, or a path such as `out/plot.png` or `src/main.rs:12`. Paneflow copies the file to `Downloads/Paneflow/<host>` and opens the copy with its usual app; **Show in folder** finds it. Click again to get the same copy, brought up to date when the file changed on the host. A copy you edited is never replaced. A file that could run code or change a setting on this computer waits for **Open anyway**.
- **Close every other workspace at once.** Right-click a workspace, on this computer or on a remote host, and choose **Close Other Workspaces**. Paneflow says how many it will close on that computer, and asks first. On this computer, only the workspaces of the same space close.
- **Copy a link to a workspace.** Right-click a workspace, on this computer or on a remote host, and choose **Copy Workspace Link**. Opening the `paneflow://` link, from another app or from a terminal of Paneflow, brings the window forward and shows that workspace. When the workspace is on a remote host, this computer has to be connected to the same host.
- **Programs of a remote host open their pages where you are.** `paneflow open` takes addresses as well as files, and Paneflow sets `BROWSER` to `paneflow-open` in its terminals when you chose no browser. The page opens in the browser of the window that shows the pane. When a sign-in page comes back to a port of the host, Paneflow listens on the same port on your computer and closes it when the sign-in is over. Set `PANEFLOW_BROWSER=off` to leave `BROWSER` alone.
- **Preview the files a pane links to.** Run **Quick Look** from the command palette. It shows every file linked on screen in the focused pane, on this computer or on a remote host, one at a time: images, or up to 256 KB of text with line numbers. Use the left and right arrows to change files, `Enter` to open the file, and `Escape` to close. Set a shortcut for the `quick_look` action in Settings › Shortcuts.
- **Drag files out of a Files pane.** Drop a file or a folder on the desktop, in a folder or in another app. On Windows this also works for a pane of a remote host: the copy starts when you let go, and Paneflow says why if it fails. On macOS and Wayland you can drag out the files of this computer. X11 has no support yet.
- **Set up Paneflow in six steps on the first run.** Choose the look, install the agent integrations, bring in your configuration, and see how to reach Paneflow from your other computers. Leave halfway and Paneflow resumes on the same step. Open it again with **Open onboarding…** in the command palette.
- **Hover a tab to see what runs in it.** A card beside the tab lists its panes with their agent, status, last message, and folder, for tabs on the left, on the right, above, and below, and for the rows of Show activity. Click a pane in the card to open its tab and focus it. The card replaces the tooltip of long tab titles.
- **Choose the sidebar loader.** Settings › Interface › Sidebar loader offers Waltz (the new default), Infinity, Wave, Elastic, Helix, Droplet, Rain, Pulse, Cube, Globe, Saturn, Tornado, Parade, Halo, Crown, Three dots, and Matrix, with a live preview. Projects, Agents, and Show activity share the choice. The loader now uses the neutral text color; turn on **Tint loader** to draw it in the agent's color. Keys: `sidebar_loader` and `sidebar_loader_tint`.
- **Name a workspace, a tab, a pane or a client the same way everywhere.** A target is an id, then a name in any case, then the start of a name. `position:2` is the second one, counted from 1, and `workspace:3`, `tab:4` or `surface:5` only ever mean that id. A session or a client also answers to the last 4 to 32 hexadecimal digits of its id. A number is only an id or a whole name, so the number of a closed pane never reaches another one, and a session outside the layout is named by `session:<id>`. `cmdline:` and `cwd:` still find a pane by its program or its folder. `paneflow resolve <target>` prints the id a name stands for, `paneflow select` takes a name, and the same names work on another server with `-S`. A name that fits several things is refused and lists them, and a name that fits nothing exits with 3. Scripts and completions use `target.resolve` and `target.complete`.
- **Choose the SSH agent that holds your keys.** For `ssh://` hosts, **Settings > Devices > SSH** uses the system agent or the socket of another one, such as 1Password. In `paneflow.json`, the keys are `ssh.agent` and `ssh.agent_socket`.
- **Install a server on another Linux machine with one command.** `paneflow server install ssh://dev@studio` installs the server there, sets it up as a service that starts with the machine, and saves it in your list of servers. It asks before each step, or takes them all with `--yes`. Run it again after a cut connection to finish, or later to update. `--package` installs the `.deb` or `.rpm` with `sudo` for every account. A machine that cannot run it (macOS, Windows, no systemd, no Internet access) is refused before anything changes. When a saved machine has no Paneflow, its row in the sidebar offers **Install**.
- **Install the server alone on a Linux machine without a screen.** `paneflow-server-install.sh`, on the release page, installs the server and the `paneflow` command for your account or, as root, as a `.deb` or `.rpm` package. It needs no graphics library, checks the signature of every download before it changes anything, and updates the server when you run it again. The packages exist for x86_64 and arm64 and are also in Paneflow's apt and dnf repositories. The `paneflow` and `paneflow-server` packages cannot be installed together, because the full one already holds the server. When the application is installed next to a server of your account, `paneflow` opens the application.
- **The relay has its own packages.** `paneflow-relay` comes as a `.deb`, an `.rpm` and an archive for x86_64 and arm64, with its systemd service, to run a relay on a machine of your own.
- **Copy files to and from the server's machine.** The server has a new `files` surface type, for scripts and clients: `upload_begin` and `download_begin` copy files and whole folders over a stream, with their links, dates, and Unix permissions, and `list`, `rename`, `create`, and `trash` manage them. A file that fails is reported and the others are still copied. A copy that is cut leaves nothing behind, and a file that is already there is kept unless you ask to replace it. `trash` moves files to the trash, and fails instead of deleting them for good when it cannot. Start the server with `--no-files` to turn it off.
- **Start the server when you sign in to Windows.** Run `paneflow server install` from your account. To start it before sign-in, run `paneflow server install --boot` as an administrator. Your account needs permission to log on as a service. Windows manages the password. Run `paneflow server uninstall` to remove automatic startup and keep your workspaces and settings.
- **Keep the server running on Linux with `paneflow server install`.** It sets the server up as a systemd service of your account, without administrator rights. The server starts with the machine, even when nobody is logged in, and starts again when it fails, up to 5 times in 5 minutes. The app and every `paneflow` command use that server instead of starting another one, and an updated Paneflow runs from the service's next start. Starting with the machine needs lingering, a systemd setting of your account: when your system lets only an administrator turn it on, the command says so and prints the line to run. `--user` starts the server when you log in instead, options after `--` go to the server, and `paneflow server status` shows the state of the service. `paneflow server uninstall` removes the service and keeps your workspaces and settings. On a machine without the app, the server now also prepares the agent hooks and the `tmux` link that Claude Code teams use.
- **Choose and customize your shells in Settings › Shells.** **New tabs open** picks the shell of new terminals, or a command of your own with its arguments. The list below holds Command Prompt, PowerShell, WSL and Git Bash on Windows, and the installed ones of zsh, bash, sh and fish elsewhere. Edit, remove or add shells, and put the built-in ones back with **Reset**. Every shell is in the new tab menu and in the **New tab with shell** command, and a terminal keeps its shell when it starts again. On Windows, an administrator shell opens in its own window, outside Paneflow. The setting moved here from Settings › General.
- **Grok on Windows, and back after a host loss.** Paneflow now recognizes Grok on Windows, under `grok`, `gork` and a source build's `xai-grok-pager`: its pane gets an agent row, the launcher shows its button and Settings › Agents shows its card. When the session host is lost, a Grok pane runs `grok --continue` in its folder; two Grok panes in one folder each show a banner instead. Opening a Grok session from the sessions sidebar runs `grok --resume <id>`, and an id that is not a UUID is never typed, since Grok would read it as a session title.
- **A complete Grok card in Settings › Agents.** The card offers Grok's own updater when `grok update --check --json` reports a newer release, and installs the `paneflow-conductor` skill in `~/.agents/skills`, which Grok reads. Paneflow also removes the `~/.grok/hooks/paneflow.json` file and its lease folder that Paneflow 0.16 and earlier left behind, which still ran PowerShell and the hook helper on every Grok tool call, but only when their content proves Paneflow wrote them; anything else is kept and named in the log.
- **Grok sessions read from Grok's own files.** The sessions sidebar now lists a workspace's Grok sessions from the `summary.json` files under `~/.grok/sessions` (or `GROK_HOME`), with their exact time, their real folder and the title Grok shows, and no longer runs `grok sessions list`, so opening the sidebar starts no Grok process and makes no network call. Hidden and subagent sessions, and the empty sessions Grok leaves when it opens without a message, are no longer listed.
- **OpenCode on Windows.** Paneflow now recognizes OpenCode on Windows: its pane gets an agent row with its turn status, the launcher shows its button and Settings › Agents shows its card. When OpenCode sends no status, the row's tooltip says OpenCode reports it from version 2.1.0.
- **OpenCode comes back after a host loss.** When the session host is lost, an OpenCode pane now reopens OpenCode: it runs the session OpenCode reported through OSC 7577 without asking (`opencode --session <id>`, with `--standalone` when given, or `opencode` from its Home screen), and otherwise types `opencode --continue` in the folder OpenCode ran in. OpenCode 2.5 sends no OSC 7577 report yet, so it uses `--continue`; the exact session follows once an OpenCode release reports it. Two OpenCode panes restored in one folder show the shared-folder banner instead of guessing.
- **`paneflow api` lists, describes, and calls the server's methods.** `paneflow api list` prints each method and its summary. `paneflow api describe <method>` shows its parameters, result fields, and an example. `paneflow api call <method> key=value ...` (or `--args` with JSON) sends a request to the server and prints the result. `system.describe` gives clients the same method description over the control connection. `paneflow api docs` prints a Markdown reference and `paneflow api stubs` prints a definition file for the Lua language server.
- **Script Paneflow in Lua with `paneflow do`.** `paneflow do script.lua`, `paneflow do -e '<chunk>'` or `paneflow do -` runs Lua 5.4 against the running instance: every method is a function of the `paneflow` table, such as `paneflow.surface.list{}` or `paneflow.surface.split{ direction = "vertical" }`. A script can listen to events with `paneflow.on("pane.*", fn)` and `paneflow.wait`, schedule with `paneflow.after` and `paneflow.every`, run programs without a shell with `paneflow.exec{ "git", "status" }` (a timeout ends the whole process tree, and output is decoded as text with CRLF turned into LF unless `text = false`), and ask the user with `paneflow.ui.input` and `paneflow.ui.pick`. A script that listens keeps running until `paneflow.stop`, `--for 10m` or Ctrl-C, which also stops a busy loop. A script runs with your rights, like a shell script; `--memory-limit` and `--deadline` cap it.
- **Follow changes with `paneflow events`.** The server keeps a numbered log of layout, terminal, and agent events, such as `pane.created`, `surface.renamed`, and `terminal.exited`. `paneflow events` prints one line per event. Use `--json` for JSON, `--types terminal.*` to filter, and `--since <seq>` to replay events by sequence. The CLI reports when the sequence restarts. The server retires `events.subscribe`. Use `events.follow` on its control connection.
- **`init.lua`: your own actions, key bindings, handlers and timers.** Paneflow loads `~/.paneflow/init.lua` (`%USERPROFILE%\.paneflow\init.lua` on Windows) in the server. `paneflow.action{ name, title, args, run }` declares an action that appears in the command palette and runs with `paneflow do <name>`, `paneflow.bind("ctrl-alt-d", "name")` binds a key to it (a shortcut set in Settings wins), and `paneflow.on`, `paneflow.after` and `paneflow.every` keep running while no window is open. A saved edit reloads in about 300 ms; a syntax error shows a toast with the file and line and keeps the previous configuration. `paneflow actions` lists the actions, `paneflow config reload` reloads now, and `paneflow config check [file]` loads a file in the CLI process, leaving the running configuration alone, and prints its problems with their line.
- **Prompts any script or action can raise.** `paneflow.ui.input` asks for a line of text and `paneflow.ui.pick` for one or several items, shown in the window under the name of the action or script that asks. The first answer wins, Escape cancels, and a script with no window to show it gets `no_client`.
- **Layouts with no window.** With the Paneflow server running, `paneflow up`, `paneflow split` and `paneflow ls` build and read a layout while no window is open, and an `init.lua` action can split panes the same way. The terminals run on the server, and a window opened later shows them in the shared layout. `paneflow host start` starts or joins the server, which can outlive the window.
- **Agents can ask you a question in the window.** `paneflow ask "Deploy now?" --option yes --option no` (or without `--option` for a typed line, `--multiple` to pick several) asks from an agent's shell tool, and the window shows the question under a line Paneflow draws itself, such as "Asked by Claude Code in api", so a question can never pass for Paneflow. It prints the answer and exits 0. It waits 20 seconds by default, or `--timeout`, then prints `pending <id>` and exits 4; `paneflow ask --resume <id>` keeps waiting. An agent asking more than 3 questions in a burst, or more than one per second after it, gets `rate_limited`, a question ends when its agent's session ends, and with no window open it exits 1 with `no Paneflow window can show the question`.
- **Agents can run the workflows you prepared, and only those.** `paneflow actions` lists the `init.lua` actions and `paneflow do <name>` runs one; an agent calling from its pane reaches only the actions declared with `agents = true`, and any other is refused as if it did not exist. `paneflow do <name> --wait 20s` returns before a long action ends: it prints `running <run_id>` and exits 4 once the wait passes, and `paneflow do --resume <run_id>` keeps waiting. A prompt the action raises names the action and the agent.
- **The conductor skill describes the whole CLI and installs for Codex too.** `paneflow integrations install claude-code` and `codex` install the `paneflow-conductor` skill with the hooks: the Claude Code skills directory for Claude Code, and now `~/.agents/skills` (`%USERPROFILE%\.agents\skills` on Windows) for Codex, a directory Gemini CLI reads too. It documents `paneflow ls`, `read`, `search`, `send`, `ask`, `do`, `actions` and `api describe`.
- **Answer Claude Code's questions and permission requests from Paneflow.** Set `"agent_prompts": "paneflow"` in `paneflow.json` and a question Claude Code asks with its `AskUserQuestion` tool, or a permission request from Claude Code or Codex, appears as a Paneflow prompt in whichever pane you are in, with **Answer in the terminal** or **Decide in the terminal** to hand it back to the agent's own prompt. Paneflow rewrites its managed hook entries when the key changes, with a 600 second timeout for the two hooks that wait for you. A permission prompt shows the tool's whole input, every field by name with its line breaks, and an input too long to show in full can only be denied or decided in the terminal. A permission is only ever allowed once: no rule is written. Only the window, or a client outside every pane, can answer an agent's prompt: an agent, or an agent in another pane, cannot approve its own request with `paneflow api call prompt.reply`. Paneflow recognizes an agent by the process that calls, so an agent whose hooks are not installed still reaches only the actions marked for agents. Codex questions are not intercepted, because Codex has no hook that answers a question. The default, `native`, leaves every agent as it was.
- **Files open already colored, and 152 languages are colored in the Files dock editor.** A file is colored in its first frame instead of turning from plain text to colors once it is parsed, and the line you type in stays colored on every keystroke. Languages without a tree-sitter grammar, such as Kotlin, Lua, Swift and SQL, are now colored in the editor and in the diff view, files past the 2 MB tree-sitter limit (1 MB for Markdown) and up to the 10 MB editing limit are colored a moment after they open, and code inside Markdown fences and HTML `<script>` and `<style>` blocks keeps its own colors.
- **Programs in a pane come back after the server ends.** A program that supports the Program Resume Protocol (OSC 7577), such as Pi in the releases after 1.6.1, tells Paneflow the command that brings it back, and Paneflow keeps it with the pane. After a crash, reboot, forced stop, or **Restart server**, the restored pane offers to resume it in a banner that shows the exact command: **Resume** runs it in the pane's shell, **Dismiss** forgets it. Set `"terminal": {"program_resume": {"mode": "auto"}}` in `paneflow.json` to resume without asking, list programs to resume without asking in `trusted_programs`, or set `"mode": "off"` to turn the feature off. A Pi conversation resumes on its own under `agents.restore_conversations`. A program that failed to start, or a resume interrupted by another crash, is never run again without you, and a program missing from your `PATH` or a folder that no longer exists is named in the banner. Closing a pane forgets its programs; "Stop everything and quit" keeps them for the next start. Conversations of the other agents now resume through the same launcher instead of typing their command into the shell, wherever Paneflow sets up the shell's integration.
- **Zig files are syntax highlighted.** `.zig` and `.zon` files, `build.zig.zon` included, are colored in the Files dock editor and in the diff view, with the highlighting rules of Zed's Zig extension: types, functions, builtins such as `@import`, constants, fields, and `///` and `//!` doc comments in the doc comment color.
- **fx sessions in the sessions sidebar.** The sessions sidebar now lists the fx sessions of the pane's workspace, newest first, from `fx sessions --json` (100 at most), and opening one runs `fx --resume <id>` in the pane. A session fx left untitled shows the start of its first prompt. Without fx on your `PATH`, or when fx reports an error, the list stays empty and the error goes to the log.
- **Collapse the workspaces sidebar, or drag it to the width you want.** Drag the sidebar edge between 44 px and the width that leaves the main panel 200 px: it starts at 240 px, collapses when you drag it below 22 px, and remembers the collapsed state with its width across restarts. Ctrl+/ (Cmd+/ on macOS) and the **Toggle Workspaces sidebar** command show or hide it, and dragging from the window's left edge brings it back. The title bar no longer has a sidebar button. While the sidebar is hidden, a thin line separates the menu button from the first tab.
- **`paneflow server start` starts the local server.** It leaves a server that already runs as it is, and works where `PANEFLOW_AUTOSTART` is off. It prints the address and the process of the server, with the link of each network that waits for a sign-in, or the whole status with `--json`. `paneflow host start` still works and prints the same JSON as before.

### Changed

- **One update covers the app and its server.** When you open an updated Paneflow while the previous server is idle, with no program running and no other window or client connected, Paneflow replaces that server and tells you its new version. A server in use keeps running: Settings › General says it is out of date, and **Update server…** restarts it after you confirm.
- **Rejecting a device keeps the pairing link open.** Only the rejected device is refused, so the right one can still use the same link. A device that goes away without an answer is forgotten after 15 seconds.
- **Rounded and tabs above the panes are the new defaults.** They apply if you never chose an interface style or a tab placement. Pick **Classic** or **Left** in Settings › Interface to go back. The first run starts in light mode.
- **A window with no open session shows one button, New session.** It replaces the welcome screen. `Ctrl+1` to `Ctrl+5` (`Cmd` on macOS) still open your recent workspaces.
- **Classic has no bar above Settings and the other full pages.** The page background reaches the top of the window, and the buttons sit on it.
- **Closing Paneflow keeps your agents and terminals running, without asking.** The quit dialog's question is gone. The server stays on, even with no terminal open, and your panes are back when you reopen the window. To end everything instead, turn off **Keep agents and terminals running after closing the window** in Settings › General; Paneflow then asks before it quits only while an agent works or waits for you. An `on_quit` of `stop` still applies, and `ask` now means `keep`.
- **The command palette, the file finder, the clone dialog and the prompts match the new path list.** They have the same compact panel, field and neutral selection. The rest of the selected entry shows in gray as you type, `Tab` completes it or opens a category, `Page Up` and `Page Down` move ten rows, and the row under a moving pointer is selected. In the clone dialog, `Enter` now runs the selected row: typing `github` and pressing `Enter` lists your GitHub repositories instead of cloning `github`.
- **Find in terminal is rebuilt.** `Ctrl+Shift+F` opens a smaller bar that keeps your last text, selects it, and follows you to the terminal you focus. `Enter` and `F3` go to the previous match, toward older output, and `Shift+Enter` and `Shift+F3` to the next one. The count starts at the newest match, the terminal scrolls only when the match is out of view, and closing the bar leaves the terminal where it is. With the bar open, clicking in the terminal gives it the keyboard back. The current match is filled, the others are outlined, and the rest of the terminal dims while you search. `Escape` closes the bar from the field or from the terminal. Searching with a regular expression in a terminal is gone, with `Alt+R`, the `toggle_search_regex` action and the regular expression mode of the search across panes.
- **The main menu takes the sidebar buttons that no longer fit.** While the sidebar is narrow, compact or hidden, the menu button at the top left also offers **Show Activity**, **Command Palette**, **Switch Space** and **Customize Sidebar…**. **Show Activity** opens the sidebar in full.
- **Insert path completes the word you are typing.** `Ctrl+Shift+I` (`Cmd+Shift+I` on macOS) now opens a compact list at the terminal cursor, already filled with the path before it. The rest of the selected path shows in gray as you type, `Tab` enters a folder, and `Enter` adds only what is missing or replaces the word when the path needs quotes. The list shows one folder at a time: it no longer searches your home folder, and it no longer keeps recent paths. Paneflow no longer reads `~/.paneflow/path-history.json` or `~/.paneflow/cache/path-index.bin`, which you can delete. Press the shortcut again to close the list.
- **Settings › Appearance is now Settings › Themes, and each settings page has its own color tile.** The sidebar of the settings shows a small rounded tile per page in place of the gray glyphs. Searching for `appearance` still finds the page.
- **The sidebar usage panel shows only your usage.** Each agent takes its logo, its name and its usage bars. The email, the plan name and the weekly pace warning are gone from the panel; Settings › Agents still shows the email and the plan. With several accounts of one agent, the profile or space name follows the agent name, or the account folder when the profile is named after its email.
- **Settings › Usage shows plan limits only.** The **Activity by agent** section, its 53-week calendars of turns, tokens and active time, and the **Import past activity** button are gone from the page. The two-column tiles and their rings give way to one full-width card with a line per agent: its name, its usage bars and when each limit resets. The email and the weekly pace sentence no longer show there.
- **Closing the last pane closes its tab.** The last pane of a tab closes the tab and shows the one to its right. Closing the last tab removes the workspace. Removing the last workspace closes the window. A program that ends closes its pane the same way, unless it failed within 250 ms, was stopped by a signal, or ended with a forced server stop. In those cases the pane shows how it ended. A pane closed because its program ended cannot be undone.
- **Floating panes replace detached panes.** The float button in a pane header lifts the pane over the others, and the same button docks it again. Drag its header, or Alt or Ctrl anywhere on it, to move it, and its edges to resize it. Minimize it to a small capsule in a corner of the tab, and drag the capsule to pick another corner. Right-click the header buttons to choose which ones show. `Ctrl+Alt+Enter` (`Cmd+Alt+Enter` on macOS) floats or docks the pane, `Ctrl+Alt+Shift+M` minimizes or shows a floating window, and `Ctrl+Alt+Shift+Enter` does so for all of them. Floating windows look the same in every Paneflow window on the workspace, also while you drag one, and come back after a restart where you last dropped them. In `paneflow.json`, `toggle_detached_pane` is now `toggle_floating_pane`. The API method `workspace.detached` is gone.
- **Undo close keeps a closed pane for 60 seconds.** `Cmd/Ctrl+Shift+T` now brings back a pane or tab closed up to 60 seconds earlier with its running session, up from 5, and remembers the last 32 closes instead of 5. Undoing the close of a workspace's last pane brings the workspace back at its place. The `Tab closed` toast still stays 5 seconds.
- **The sidebar header switches between projects and activity in one click.** Two buttons now lead the sidebar header: an eye button that groups the rail by status (`Show activity`) and back to the project tree (`Show projects`), replacing `Group by` in the `Customize sidebar` menu, and a button that opens the command palette. The space picker shows a gallery glyph instead of the space's avatar, which stays in its menu. The header buttons share one 26 by 24 px shape with a lighter hover fill, which every other icon button of the interface now uses too (title bar, pane header, docks, toolbars, terminal search, settings, dialogs) at radius 5 with its glyph on whole pixels.
- **Maximize and close a pane from its header.** Each pane header now ends with a maximize button, which zooms that pane and restores the layout on a second press (its glyph turns to restore while the pane is zoomed, replacing the `Z` badge), and a close button, after the split and float actions. The actions are 26 by 24 px buttons with 13 px glyphs that touch, like the title bar's dock toggle they line up with.
- **Interface icons are now Lucide.** Every interface glyph (menus, command palette, Settings, the right dock, window buttons, the sidebar and title bar) moves from the Hugeicons and Tabler sets to Lucide, one family with 2 px strokes and round ends. Agent and editor logos, file type icons, the Changes status icons and the workspace folder styles keep their own drawings. They are drawn at their designed stroke weight, as on lucide.dev.
- **Pick themes separately for light and dark.** Paneflow now ships 33 palettes, 9 light and 24 dark, and Settings › Themes › Theme offers an Appearance setting (System, Light or Dark), then a Light Mode card and a Dark Mode card, each a row of theme tiles that show the theme's background, text, selection, cursor and colors. The rows scroll sideways under the wheel or a trackpad and glide to rest on whole pixels, so the tiles stay sharp. Each tile is a rounded card with overlapping color dots, and the chosen one wears an accent ring. The card of the appearance on screen is marked Active. Picking a tile sets the theme of its appearance, saved as `light_theme` or `dark_theme` in `paneflow.json`, so System mode switches between your two picks with the OS. Where a palette falls short of Paneflow's contrast floors, the color is lightened or darkened at the same hue just enough to read, mostly the muted text of dark themes and their bright black. The Vercel, Claude, Cursor and Tailwind themes are removed: a config that names one opens Default Dark or Default Light, after the variant it named. In the command palette, `Light theme` and `Dark theme` each list the themes of one appearance, so scrolling through them never flips the window between light and dark; picking one switches the window to its appearance when it shows the other.
- **The Paneflow theme is now Default.** Default Light and Default Dark replace Paneflow Light and Paneflow Dark, and Default Dark is the theme a new install opens with. Default Dark is the dark counterpart of Default Light: neutral grays, panes a step lighter than the window frame, a blue accent, and matching terminal and syntax colors. A config that names `Paneflow Dark`, `One Dark` or `Paneflow Light` opens the matching Default variant. Every theme now shares one palette vocabulary: tooltips, focus rings, search highlights, hover fills, the selected quick pick row and the scrollbars each read their own palette role; list scrollbars take the theme's scrollbar color and the terminal scrollbar brightens while hovered or dragged.
- **Settings › Agents updates OpenCode 2 and leaves OpenCode 1 alone.** The OpenCode card reads the latest release of `@opencode/cli` instead of the frozen `opencode-ai`, and its installer method runs `https://opencode.ai/v2/install`. A Bun update runs `bun add -g --trust` and a pnpm update `pnpm add -g --allow-build=@opencode/cli`, so OpenCode's install script can link its binary. An OpenCode 1 install gets no update offer: its card reads "OpenCode 1.19.5 is installed. Paneflow updates OpenCode 2.0.0 and later.", because moving to OpenCode 2 is your call. OpenCode's tab badge uses OpenCode's own light and dark tiles.
- **In Rounded, panes rise to the top of the window.** The pane cards start 6 px below the window's top edge, with 6 px margins on every side instead of 8. The window controls sit in a card in the window's top right corner, over the header at the right edge (the top pane's or the open Changes dock's), and the Changes dock toggle sits just left of it. The pane headers are 32 px tall instead of 44, and the window controls line up with their icons. A workspace shows 46 px more of each top pane and of the dock. Pane cards, the Changes dock and the welcome screen round their corners at 8 px instead of 24. Tabs fit their title (96 to 208 px) instead of a fixed 208 px, with a round badge for the shell and every agent nested in the tab's rounded end, and the selected tab always shows its close button.
- **The title bar shows the new Paneflow icon, and it opens About Paneflow.** The icon sits at the top left, before the menu button, and disappears while the sidebar is hidden. About Paneflow is now a compact card with the new icon, the version, the build date, the copyright and an update button: it reads Up to Date when Paneflow is current, and when an update is available it installs it, then offers Restart to Update. The Website, Source code and Release notes links left it: Help in the main menu still opens the documentation and What's New.
- **The Changes and Files tabs of the right dock wear the new Git Changes and Files badges.** They follow the interface style like the terminal badges: a card in Classic, a round badge in Rounded. In Rounded, the dock's tab bar now has the pane header's height, so its tabs and buttons line up with the pane tabs, with even space around the first tab and no line under the bar. Its actions now sit as close to the dock toggle as to each other. The Changes toolbar and the file headers no longer slide under the window controls card. In Rounded, pane tabs also start 4 px from the pane's edge, and the split and pop-out actions of the top right pane sit as close to the dock toggle as to each other, in Rounded and in Classic.
- **Classic tabs are more compact.** Pane and Changes dock tabs are 28 px tall instead of 32, and pane tabs fit their title (96 to 208 px) instead of a fixed 208 px. The agent card badge sits nested in the tab's corner, and the selected tab always shows its close button.
- **The title bar gathers Files and Help into one menu, and the sidebar gives its header row back to the list.** A menu button beside the app icon holds New Workspace, Settings, a Help submenu, Check for Updates and About Paneflow. The space picker, Customize sidebar and New workspace now sit at the right of the same row, above the sidebar, and the space picker shows only the space's avatar, its name in the tooltip. The workspace list starts 36 px higher. The row's icons are softer until you point at them, the menu button draws three crisp bars, and New workspace is a plus.
- **Choose how the sidebar shows agent status: badges, flagged cards, or both.** **Customize sidebar › Show** ends with a **Status** section of two switches. **Badge** is the former **Show › Status** (`sidebar_show.status`). **Agents** (`sidebar_show.status_cards`, on by default) flags a tab's agent icons: a yellow, red or blue dot and a bounce when an agent needs input, errored or finished unseen. Turned off, the icons stay still and unmarked. The **Flag agents in the sidebar** command toggles it too.
- **Show or hide the agent icons of the workspace tree on their own.** **Customize sidebar › Show › Agent icons** (`sidebar_show.agent_icons`, on by default, or the **Show agent icons in the sidebar** command) shows or hides the pane cards of each tab row. **Agents › Rows › Agent logo** (`sidebar_show.agent_logo`) now hides only the logos of the Agents section; it used to hide the tab rows' icons too.
- **Menus show switches instead of check marks.** A setting you can turn on or off in a menu shows a small switch at the end of its row, the current choice of a list shows a dot, and submenu chevrons and switches now end at the row's edge. **Customize sidebar › Group by** no longer repeats the current grouping.
- **Every sidebar setting now sits in one menu.** **Customize sidebar** holds a **Workspaces** part (**Show**, **Group by**, **Expand all** or **Collapse all**) and an **Agents** part: **Rows** with the agent logo, workspace, shimmer and **All spaces** switches that **Customize agent rows** held, **Agent list** (formerly **Show › Agents**) and **Usage** (formerly **Show › Usage**). The button at the right of the `Agents` header is gone. The settings and their `sidebar_show` keys are unchanged.
- **Blended blurs the desktop on Wayland compositors that offer it.** On GNOME 51 and later and on KDE Plasma, Blended now asks the compositor for a blur behind the window by itself, with no extension and no other key. Where the compositor cannot blur (X11, sway, GNOME 50 and earlier), the veil thickens to 0.93 on dark themes and 0.95 on light ones and the terminal turns opaque, so the windows behind read as color and not as shapes.
- **macOS: Blended covers the whole window.** The blur now sits behind the sidebar, the title bar and the terminal, under the same theme veil as on Windows and Linux, in place of the system Sidebar material behind the sidebar alone. It turns off in fullscreen and while Reduce transparency is on.
- **A new app icon, and four to choose from.** Paneflow's icon is now its new mark on Windows, macOS and Linux: an indigo cloud holding a white `>_` prompt. Settings › General › App icon offers **Nebula**, the installed icon, and three tiles: **Aurora**, in white on an indigo gradient, **Eclipse**, in color on a dark tile, and **Nova**, in color on white. The previous icons are gone, and a configuration that names one of them shows Default.
- Building from source now needs Rust 1.100.0, pinned in `rust-toolchain.toml`. Shipped binaries are unaffected.
- **Settings › Keyboard Shortcuts now looks and works like the other Settings pages, with a search built for shortcuts.** Shortcuts sit in one card per section, each row showing its action and a button with its keys: click the button and press the new shortcut. The line under the title says what to do while a shortcut records (Escape cancels, Backspace removes it, `Delete` on macOS) and names the action that already uses a combination, which a second press reassigns. A changed shortcut shows `Reset` beside its button, and `Restore defaults` beside the title resets them all. The search field at the top finds a shortcut by its name, its section, its action id or its keys, in any order and spelling (`shift+ctrl+d`, `cmd-k`, `⌘⇧D`, or `ctrl+alt` for every chord that holds both), puts the best matches first and highlights what matched. Results fold away and unfold as you type, like the sidebar filter, and change at once with Reduce motion on. The list scrolls without a scrollbar, and a mouse wheel or an arrow key glides it instead of making it jump. Every Settings page now scrolls this way. Its keyboard button looks a combination up as you press it, and says so when nothing uses it yet. Start typing anywhere on the page to search, use `Ctrl+F` (`⌘F` on macOS) to jump to the field, Up and Down to pick a result, and Enter to change it. The Settings search in the sidebar finds shortcuts too and opens the page with its query.
- **Settings › Agents is a list with one page per agent.** The page lists the agents found on your PATH, each with its version, its profile count and its picker toggle, and flags an available update; the agents that are not installed fit in one quiet strip of logos instead of a dimmed list that folded. Clicking an agent opens its page, reached back through the `Agents` breadcrumb or Escape: its version with `Update to {version}`, how it updates and where it is installed, its hooks, and its own profiles. A profile now opens in place as a form with `Delete`, which asks again, `Cancel` and `Save`, and profiles whose agent is not installed are gathered under `Other profiles`.
- **Settings › Spaces is a list with one page per space.** Clicking a space now opens its own page, reached back through the `Spaces` breadcrumb or Escape, instead of unfolding a form inside the list. The page leads with the space's image, its name, editable in place, and its color, then lists its environment variables in the terminal font with secret values masked, its agent setup with each runtime's logo, and the delete action. With no space yet, the page offers `Work`, `Personal` and `Client` presets, each created with its color in one click, and `Custom`.
- **Space colors are now plates in the style of paneflow.dev.** Each color draws a long-exposure streak of one luminous ink on a dark mineral ground, with a fine grain: oxide for Red, moss for Green, ochre for Yellow, slate for Blue, plum for Magenta and ice for Cyan. Default turns neutral, a bone streak on anthracite, so it no longer looks like any color. Each mark is drawn at its own size, so it stays smooth from the 14 px chips to the 56 px image of a space.

### Removed

- **The integrated server retires separate host and worker management.** `paneflow host stop` and `paneflow serve stop` exit 1 and point to `paneflow server stop`, which stops the server and its running programs. `paneflow serve run` exits 1 and points to `paneflow server`. Line-delimited JSON-RPC requests return `400 Bad Request` without executing. Use the `paneflow.control.v1` WebSocket at `GET /api/control` or `POST /api/call` for requests, and a data connection for terminal output.
- **The MCP bridge and `paneflow mcp` are gone.** Agents drive Paneflow through the `paneflow` CLI from their shell tool, with the `paneflow-conductor` skill that `paneflow integrations install <agent>` installs beside the hooks: `paneflow ls`, `read` and `search` replace `list_panes`, `read_pane` and `search_pane`, and `paneflow send` replaces `write_pane`. The first start after upgrading removes the `paneflow` MCP entries Paneflow wrote into Claude Code, Codex, Gemini CLI, OpenCode and fx configs, in your default agent directories and in every account and space, along with the extracted `paneflow-mcp` binary; an entry named `paneflow` that points at another program is kept. If an agent still reports a failed `paneflow` MCP server after the upgrade, run `paneflow mcp uninstall`, which removes the entries and prints each one. Every other `paneflow mcp` command now prints what replaced it and exits 1. Settings loses its Plugins page, and the integration switch of Settings › Agents is now `Hooks`.

### Fixed

- **`server.apple.grant_file_access` reads files on other local partitions on Linux.** Files in `/tmp` or `/home` were reported as denied when the folder had its own partition. Network and on-demand mounts are still left unread.
- **`paneflow terminfo setup --system` and `remove --system` ask for administrator rights.** Without them, `remove` said it had worked when there was nothing to remove.
- **A file whose line endings alone changed is no longer shown as modified with Git 2.98.** Paneflow now compares its converted content, as `git status` does since that version, and uses the committed `.gitattributes` when the file is missing from the folder.
- **Git errors are explained in every system language.** When Git answered in French, for example, a folder owned by another account gave half a sentence instead of the command to run.
- **On GNOME, the app icon now changes as soon as you pick it.** The dock, the app grid and the window switcher show the new icon at once, and the open window stays with its pinned icon. Before, GNOME took at least 5 seconds and kept the old icon on the open window. To redraw its icons, Paneflow briefly rewrites GNOME's icon theme setting with the same theme, then puts it back.
- **The Paneflow logo no longer has jagged edges** in the title bar, the About and System info dialogs and the onboarding.
- **Reopening Paneflow no longer warns about lost panes and folders.** A terminal the server has lost starts again in its folder, or in your home folder if that one is gone, instead of ending on "Session ended" with a "could not be resumed" message. A terminal whose shell cannot start is tried again at once with the default shell, then closed. One that has still not started after three waits of 5 seconds is closed too. The server log says why. A project whose folder is gone no longer shows a message.
- **Quitting no longer shows "Session ended" in every pane.** When a quit also stops the server, the window closes first and the server stops after it. The next start brings back the same panes and what they can resume. If the server cannot stop, `server-stop.log` in the Paneflow home says why.
- **Deleting a folder never goes through a mount.** On Linux and macOS, removing a worktree, or undoing a copy or a canceled clone, erased what another folder or disk mounted inside it holds, then failed. Paneflow now stops at the mount and names it, and refuses to remove a worktree that holds one before it touches any file. On Windows it no longer detaches a volume mounted on a folder; ordinary junctions are still removed without their target. On a Linux kernel too old to tell mounts apart (before 3.15), it does not delete worktrees, copied folders or canceled clones, and says why.
- **A Lua surface survives an error in its own code.** An error in a click, key or drawing function ended the surface until the server restarted. The surface now shows the error, writes it to the log and goes on. A timer that never returns stops its surface after three tries, even beside a timer that works. A surface can hold 1024 timers at once, and one more is an error. `list:at` returns nil outside the rows.
- **A plugin that does not start says why.** Its status gave only "The plugin could not start." It now gives the reason, `paneflow server status --human` lists each plugin with it, and what the plugin writes to its error output goes to the server log. A plugin that starts and then crashes says so with its exit status, and one that crashes while it starts is started again after 1, 2, 4 seconds and so on, up to five times in 10 minutes, as one that crashes later already was. A plugin whose program is missing is tried again in the same way, where `init.lua` was refused before. One that stopped for good starts again when its program file changes or when you reload the configuration.
- **An unreachable relay is explained by its cause.** An unknown name, a relay that is stopped, an address without HTTPS and a certificate that is refused each have their own message. `paneflow pair relay` asks the relay again instead of repeating that it is ready after it withdrew its permission.
- **`paneflow config check` no longer ends with `ok` after a warning.** It prints what the file declares, then its problems. Warnings alone still exit with 0.
- **A terminal of another computer is listed in its folder there.** `paneflow ls` and the API gave a folder of this computer. A pane opened beside it starts in the same folder when this computer has it too, otherwise in your home folder. A network share or a device named by the other computer is never tried, and nothing else reads that folder as one of this computer: not a restart, a saved layout or a worktree.
- **An agent comes back after a change of default shell.** It stayed closed when the shell it was started from could not resume it, even though the new one can.
- **Removing a server reached over SSH closes its panes at once.** They stayed open and kept working until the next cut or restart. Nothing is closed on that server, and the panes stay while another server in your list has the same address. The panes of a server reached another way stay until its connection ends, and their workspace can still open new ones there until then. An `init.lua` that is empty for less than two seconds while it is saved removes nothing.
- **Panes follow a server to its new address.** They kept using the old address until the local server restarted. An SSH connection now moves as soon as you change the address, and any other one when it is next cut. While the new address does not answer or asks for a password, putting it right brings the panes back.
- **`paneflow server stop` works from a pane.** It was refused there unless `--if-idle` was given.
- **A terminal of another computer comes back by itself after a restart of the local server.** When the other computer could not be reached, Paneflow gave up after two tries and the terminal had to be restarted by hand. It now keeps trying, after 1, 2, 4 seconds and then up to every 30 seconds, as it does after a cut connection, until you close the terminal or remove that server from your list. Removing it while the connection is down now closes its panes here and leaves what they ran running there, even if you add the same server again later. A list of servers that cannot be read for a moment closes nothing.
- **A terminal that no longer exists on the other computer is created there again.** When it was closed there, its shell ended, or that computer was reinstalled while the connection was down, the pane ended or stayed on an error. Once the computer answers, the pane now opens the terminal again with everything it was created with: folder, variables, options, and its command, prompt or first input, which run again there, now even when the terminal takes more than ten seconds to start. A pane set to stay open after its program ends keeps its last screen, after a cut and after a restart of the local server, instead of running the command again. A plugin or a file browser of another computer is created again too, as soon as the connection is back. A pane closed there while you are connected closes here, and so does one the other computer refuses to create again. When the connection is back, anything in the workspace Paneflow made there that no pane here shows is closed: a terminal left by a connection that dropped while it was being created, or a tab opened there by hand. Other workspaces there are left alone. Closing a pane never ends what another of your computers opened there, even when both have the same name.
- **The last screen of an ended program keeps its colors.** A pane that stays open after its program ends came back as plain text once the server had restarted or the window was opened again. It now shows the same colors, styles and links, for a program of another computer too when that computer runs this version. Up to 2 MB are kept, closest to the end; when the colors do not all fit, the oldest lines are kept as plain text.
- **A terminal whose program cleared its title has none in the API.** `session.list` and the other methods that list terminals gave an empty title. They now give `null`, as before a program sets one; `terminal.title_changed` still says when it is cleared.
- **A terminal of another computer keeps up with its title.** A title set there while the connection was down could be missing here, or an old one stay, until the program set another. The pane now takes the title the terminal has there each time it opens its screen again.
- **Saving `init.lua` while another computer is unreachable no longer closes its panes.** Many editors replace the file, which is missing for a moment, and the servers it declares looked removed: their panes closed, and closings that waited for the connection were forgotten. A file that stays missing for 2 seconds, or during `paneflow config reload`, still removes them. A closing that waits for a computer whose name now leads to another one is tried again after longer and longer pauses, about 5 minutes at most, and goes out once the name leads to the right one again.
- **An SSH error advises a login by hand only when the login is the problem.** The advice to run `ssh` once in a terminal also followed errors it could not fix, such as a server that is stopped there.
- **A server you keep stopped with `PANEFLOW_AUTOSTART=false` says so to your other computers.** A connection from another computer named a missing file instead of the setting that keeps the server stopped. The variable now also takes `1`, `0` and the other usual spellings of true and false: `1` used to turn the automatic start off.
- **A slow disk no longer stops a terminal or the server from opening.** When a write took more than 5 seconds, Paneflow refused the terminal, and the server refused to open its home, although the write finished later. The terminal now shows that it is starting and runs once its record is on disk; closing it before that starts nothing. The server opens while its writes finish. A disk that is full, read-only or gone is still refused at once, with the reason.
- **Input sent to another server arrives once and whole, or you are told it was lost.** When the connection dropped, a long paste could arrive cut in two, the end of a command could run without its beginning, and a key could reach the shell that had just replaced the program on screen. A paste now goes as one piece, and a key or a plugin call meant for a program that has ended is refused. `paneflow send` and the API wait until the other server has the input; when they cannot know, they say so instead of sending it again, and refuse the rest of a command whose beginning was lost, up to its Enter and for five seconds at most. Another caller is not held up, except that a new `paneflow` command can be asked to try again within those five seconds. An older server at the other end keeps taking long pastes and plugin calls as before.
- **Typing comes back at once after a cut connection.** The connection was tried again after longer and longer pauses, so keys could wait 13 seconds or more on a network that already worked. While something you typed waits, Paneflow now tries every second.
- **A plugin surface that cannot be created again on its own server no longer promises another try.** After a restart, Paneflow announced "Next try" for ever. The pane now closes.
- **A terminal that is slow to start is no longer reported as failed.** On a busy computer, `session.create` and `session.restart` answered after 9 seconds with an error while the terminal went on starting, and a script that tried again got two terminals. They now answer with the session and `"pending_launch": true`: follow it with `session.inspect`, which also gives the reason if the program cannot start. `session.create` takes an `idempotency_key`: a client that sends the call again with the same key within 10 minutes, after reconnecting if its connection dropped, gets the first answer and no second terminal, unless the server restarted in between. Each `paneflow api call` is a new client, so a key does not carry over from one run to the next. A client of an earlier API revision still gets the error, which now names the session.
- **A wrong `PANEFLOW_HOME` no longer opens your usual home.** When the variable held a relative path, or a Git Bash path such as `/c/state` on Windows, Paneflow ignored it without a word and opened `~/.paneflow`. The app, the server, the `paneflow` command and the relay now refuse to start when the value is not a full path, names a file, or lies where no folder can be made. The message, which the app shows in a window, gives the value and the form expected. Leaving the variable unset or empty still means `~/.paneflow`. `PANEFLOW_HOME` in `terminal.env` is now ignored, as each terminal already gets the home of its own server.
- **A shell no longer stays behind when the server ends without warning.** On Windows, a shell still starting when the server was killed or crashed stayed, hidden, with its `OpenConsole.exe`. It now ends with the server.
- **A shortcut pressed right after opening or changing a workspace of another server runs.** The window dropped **Close pane**, **Close tab** and the like while it read that workspace again. They now wait for it, for up to two seconds.
- **The status of a plugin is right as soon as its panes are back.** After a crash, a script could see a pane run again while `server.status` still said the plugin was starting, without its new process or restart count.
- **A remote shell comes back when its server restarts.** If your server reconnected while the remote one was still starting the shell again, or was busy, it gave up and stopped the shell for good. It now keeps trying. Anything you typed for the program that ended never reaches the new shell, and the terminal tells you it was lost.
- **A terminal that ends while its launch is cancelled no longer blocks `paneflow server stop`.** The server kept saying it could not confirm that the session had stopped.
- **On Windows, text printed after an image lands below it.** Paneflow now ships ConPTY 1.25, the Windows console host, and running terminals move to it when the server restarts. A program that reads keys also gets the answer when it asks whether the terminal shows images.
- **Deleting a folder Paneflow has just stopped watching no longer hangs on Windows.** If a file changed there at the moment the watch ended, the deletion and the watch could wait for each other forever.
- **A file browser, viewer or plugin surface on another server says when it is starting again.** While it waited for its server, a call answered that its session was not running. It now says it is starting, or why it is unavailable and when the next try is, if there is one. Opening a data stream says the same.
- **A program started after its shell ended still belongs to its pane.** When a shell ended and left a launcher running, Paneflow lost the program that launcher started next: the pane counted as ended while the program ran, and another could take its place. On Windows the program now keeps the pane until it ends or you close the pane. On Linux and macOS this holds when the launcher stays open long enough for Paneflow to see the program. A program that detached itself through a launcher Paneflow never saw is left running, as before.
- **A pane that has scrolled gives each line once.** `paneflow read`, `paneflow search`, `session.text`, and the text kept after a program ends repeated the history above the screen. `total_lines`, `--offset`, and match line numbers now count each line once. A read too large for one reply keeps the latest output instead of the oldest, starts at a whole line, and reports the `lines` it holds, so paging by them skips nothing.
- **Removing a worktree no longer loses edits.** The snapshot missed changes to a file that Git both tracks and ignores, changes hidden by `assume-unchanged` or `skip-worktree`, staged content that differed from the disk, commits made on a detached checkout, even left behind after switching back to a branch, and, on Windows, files deeper than 260 characters. It now holds them, and restoring brings them back, with staged changes staged. Edits that `git rebase --autostash` or `git merge --autostash` had set aside come back as a stash. A sparse checkout with changes outside its folders can be removed too, and the files it had left out no longer come back as deleted. A snapshot cannot hold what lives in another repository, so Paneflow now keeps the worktree and says why when it contains a submodule with work of its own, a repository Git does not ignore, another worktree of the same repository, or a repository in an ignored folder with uncommitted changes, stashes or commits no remote holds. It names every such folder at once. A commit counts as held only when a remote-tracking branch has it, or the clone or a shallow fetch brought it, release tags included, so one that is only on a local tag, in the reflog, or in an unfinished rebase keeps the worktree too. A submodule or a clone nobody changed does not stop a removal, and neither does a clean submodule whose folder was deleted. Worktrees removed in the same second no longer overwrite each other's snapshot, and a link inside a removed worktree no longer stays on disk. Paneflow also stops when Git cannot read a folder, instead of taking it for an empty one. Messages no longer put a file or branch name inside a command to paste. The removal dialog and Settings › Worktrees now say that untracked files that Git ignores are deleted without a copy.
- **A pane reports only for its own agent.** A program running in a pane could change the agent shown on another pane, send its notification, and run your `init.lua` handlers in its name. The server now refuses an agent event that a pane sends for another session, and logs one warning for that pane. The pane's hooks and subprocesses keep reporting for it. This stops mistakes and simple forgeries, not every hostile program: one that detaches from its pane counts as a program outside Paneflow, which can still report for any pane. A question that a script in a pane asks can no longer be recorded as asked by another session either.
- **Codex no longer shows its weekly limit twice.** When Codex moved its week to another slot of its report, Paneflow kept the previous week beside the new one, and Settings › Usage, Settings › Agents and the sidebar panel listed a second `Week` at 0%. Only the current one stays, and a list saved with both is cleaned when Paneflow starts.
- **A script or another client no longer closes a tab holding unsaved files without asking.** Since the window became a client of the server, `workspace.close`, or a `layout.apply` from a script, the CLI or another window that closed or emptied a tab, closed it without asking the window; its unsaved files moved to the tab on screen with a "Kept N unsaved files from a closed tab" toast. The window now reports those tabs to the server, which refuses any other caller's request that would remove one with the `conflict` error, `data.reason` `unsaved`, and the tab ids and file names in `data`; nothing changes, and the window closes the tab itself after its user saves or discards. The report ends as soon as the window's connection closes, drops or resumes, so a crashed or relaunched window never blocks a close, and a window that reconnects reports again. `workspace.restore_layout` keeps the tab, so it is never refused, and a session file rewritten outside the server is read again only once it keeps every held tab. With no window connected, nothing is held and a close proceeds.
- **A Grok or OpenCode pane resumed with `--continue` comes back after a second host loss too.** The resumed command starts through Paneflow's shim, which runs the agent as its child, and the resume record stayed with the shim. After the next host loss the pane reopened as a plain shell. The record now passes to the agent the shim starts, so the pane runs `--continue` again.
- **OpenCode 2 names tabs again.** Paneflow ran `opencode run --pure --dir`, which OpenCode 2 rejects, so tabs named by OpenCode kept their title. It now runs `opencode run --archived` from a scratch folder, which keeps the naming session out of OpenCode's session lists, and keeps the former command for an OpenCode 1 install.
- **An fx pane keeps its agent row after fx renames the session, and a resumed fx session gets one.** Paneflow confirmed fx only while its title started with `fx v`, so the row vanished once fx titled the session and never appeared for `fx -c`. It now also confirms fx from the `app=fx` of its OSC 7501 reports (fx 0.0.14 and later) and keeps the confirmation until that fx process exits. The JSON viewer named `fx` is still not an agent.

- **fx comes back in its own session after Paneflow's background host is lost.** Since fx 0.0.19 reports its session through OSC 7577, Paneflow showed "Paneflow does not recognize these agent arguments" instead of resuming it, because no template could name fx's session folder. A runtime template can now hold `{session_dir}`, an absolute path that ends with declared folders and a session id, checked without reading the disk, and fx's `fx --resume <session folder>` and `fx --resume <id>` reports resume without a banner. fx ids that hold `-` or `_`, about a third of them, are no longer refused. fx before 0.0.19 still reopens with `fx --continue`.

- **A background subagent waiting for permission or an answer raises Attention.** When a program reports a `blocked` child record (such as an fx subagent) while its main record is not blocked, the pane now shows that record and notifies that it needs input. The main record comes back once the child clears, without a second Finished notification.

- **Removing a worktree on Windows no longer leaves its folder behind.** When another process held the checkout during the removal, such as one of Paneflow's own git probes or a shell whose current folder was the worktree, `git worktree remove` emptied the folder, dropped the worktree, then failed on the folder, and every retry failed with `is not a working tree`: the empty folder stayed under `~/.paneflow/worktrees` and the toast showed that last error. Paneflow now deletes the rest of the folder once git has dropped the worktree, and a removal that still fails shows git's first error.

- **`paneflow host status` answers on a host that keeps many finished sessions.** `host.status` listed every session record, so past about 520 finished sessions its reply outgrew the 64 KiB control frame and the call failed (`reply exceeds the 64 KiB control frame limit`). Sessions with a runtime or a process are all still listed; finished ones follow the five-per-workspace window `session.list` already uses, and `resources.sessions_omitted` counts the others.

- **Renaming a tab in the sidebar shows what you type.** The rename field opened a few pixels wide, so the text typed into it was hidden. It now spans the row.

- **An IPC call can target a surface behind another one.** `surface.split` and `surface.focus` used to answer `Surface not found` for a surface that was not the shown one of its pane. They now find it and act on its pane.
- **Customize agent rows and the usage bubble no longer show the sidebar through them under Blended.** Their fill was the active tab tint at 16% opacity, and the compositor blur only reaches the desktop behind the window, not the rows Paneflow paints beneath a menu, so a row's title and diffstat read through the menu. The fill is now that tint laid opaque over the title bar color.

- **The App icon setting now works on Linux under Wayland.** Picking an icon in Settings › Themes › App icon used to change nothing on Wayland, because the compositor shows the icon of the installed desktop entry. Paneflow now points that entry at the chosen icon, so the dock, the app grid and the window switcher show it, and it stays while Paneflow is closed. A `.rpm` or `.deb` entry is copied to `~/.local/share/applications/paneflow.desktop` with the new icon, refreshed from the package at each launch, and deleted when you pick Default again; once the package is uninstalled, its `TryExec` line hides the copy. The entry of a `.tar.gz` install gets its icon line rewritten. Each icon now ships a 256 px Linux version at the margin of the installed icon, so it is as large as the installed one next to other apps. An entry whose icon you set yourself, an entry that opens another program, and an AppImage without a desktop entry keep their icon.
- **Fixes from the GPUI update.** Paneflow now builds on GPUI `c016f436`, which brings three upstream fixes: on Windows, text copied from Paneflow reaches other applications with Windows line endings; on Windows, startup no longer waits for a refresh of the system font list; on Linux, Paneflow can draw on OpenGL ES drivers that lack shader storage buffers. These come from upstream and were not reproduced or checked in Paneflow.

## [0.20.0] - 2026-11-19

### Upgrade notes

- **Sessions that outlive the update end as `Incompatible`.** The session host embeds the terminal engine, and a host started by 0.19.1 cannot serve a desktop built on libghostty-vt 1.0.1. Updating from inside Paneflow stops the host before restarting, so this only happens after an update made outside the app (a system package, Homebrew, or an MSI installed by hand) or when you choose **Keep sessions running** before updating. Each such session ends with `Retry` and `Stop host and restart`; choose `Stop host and restart` to start the new host, or let the sessions finish first.
- **The Workspaces sidebar is wider by default.** It goes from 300 to 432 px, 90 % of the widest it can be dragged to, and a window too narrow for that shows it narrower. Drag the sidebar's right edge to set another width. The Settings navigation keeps its 300 px.
- **Paneflow opens in the Classic interface style.** The window is laid out edge to edge, with the tabs of the top panes and of the Changes dock in the title bar. To keep the floating pane cards, pick **Rounded** in Settings › Appearance › Interface style or set `"interface_style": "rounded"`.
- **Interface style is now Background style.** The setting that picks Themed, Mica or Blended keeps its values and its keys, under a new name in Settings › Appearance and in the command palette. **Interface style** now names the new setting below.
- **The Claude theme now follows Claude Code desktop.** Claude Dark and Claude Light take the neutral greys of the Claude Code side of the Claude desktop app in place of the warm paper and graphite: a `#191919` work area under a `#1f1f1f` sidebar in dark, white under `#fafafa` in light, a blue link accent instead of the orange one, and the syntax and diff colors of its Claude Dark and Claude Light code themes. The terminal cursor keeps the Claude orange.
- **WebStorm replaces Windsurf.** The workspace menu, the command palette and the **External editor** setting offer **Open in WebStorm** in place of Windsurf, and `Ctrl+Alt+W` now runs `open_workspace_in_webstorm`. A config that names `windsurf` as `external_editor` falls back to `auto`, and a custom binding to `open_workspace_in_windsurf` no longer resolves: rebind it to `open_workspace_in_webstorm`. A `$VISUAL` or `$EDITOR` set to `windsurf` now opens a file link without its line and column.
- **Terminal file links open in the dock.** `Cmd/Ctrl`+click on a path such as `src/main.rs:42` used to open the external editor; it now opens the file in the dock at that line. Hold `Shift` with the click, or set `"terminal": { "open_links_in": "external_editor" }`, to keep the external editor.
- **CSV and TSV files open as a table.** A `.csv` or `.tsv` file of up to 10 MB now opens in the dock as a read-only table instead of editable text. Click **Show source** once, which is remembered, or set `"editor": { "csv_table": false }` to edit it as text.
- **The Files tree shows git-ignored and dot files.** It used to hide every git-ignored entry and every dot file. Dot files such as `.env` and `.github/` now show at full opacity, and ignored entries such as `node_modules/` and `target/` show dimmed and still open. No setting hides them.

### Added

- **Send a file to an agent.** A right click on a file in the Files tree or on a file tab offers **Send to Agent**, which types the file's path in the terminal of an agent of the workspace and focuses it without pressing Enter: `@path` for Claude Code, Codex and Gemini, the bare path for the other agents, relative to the workspace root. With several agents the entry opens a list in the Agents order; with none it is disabled and reads **No agent in this workspace**. Dragging a file from the tree onto a terminal does the same on an agent's terminal and inserts the quoted path on a shell.
- **Comment on lines for an agent.** In a file tab, rest the pointer on the gutter and click the **+** to comment a line, drag it to comment a range, or right click a selection and pick **Comment Selection** (`Cmd/Ctrl`+`Shift`+`M`, which comments the caret's line when nothing is selected). Write the comment in the block that opens under the lines, then **Send to Agent** (`Cmd/Ctrl`+`Enter`) pastes the file path with its line range, your comment and the quoted lines into the agent's terminal, without submitting. The comment is cut at 16,000 characters and the quoted lines at 32,000.
- **Terminal file links open in the dock.** `Cmd/Ctrl`+click on a path such as `src/main.rs:42:7` opens the file in the dock at that line and column. `Shift` with the click, or `"terminal": { "open_links_in": "external_editor" }`, opens it in the external editor as before. Markdown files keep their viewer, and a file that no longer exists shows **File not found**.
- **Truncated paths in terminal output are links.** A relative path that does not exist under the terminal's folder is looked up from the workspace root, then as the end of a project file path: `terminal/view.rs:7` opens `src-app/src/terminal/view.rs`. When several files match, the click opens the file finder filled with the path.
- **Close several workspaces and tabs at once.** In the Workspaces sidebar, `Cmd/Ctrl`+click adds a workspace or a tab to a selection without opening it, and `Shift`+click selects everything from the last one to the row you click; `Shift`+Up and `Shift`+Down do the same from the keyboard. Selected rows take the accent color, and neighbors merge into one block. `Delete`, `Backspace`, or **Close** in the menu of a right click on a selected row closes them together; with more than one row selected, a dialog first lists what will close and how many sessions will stop. A selected workspace closes with all its tabs. `Escape` or a plain click clears the selection.
- **Open in WebStorm.** The workspace menu, the command palette, `Ctrl+Alt+W` and `external_editor: "webstorm"` open a workspace or a file link in WebStorm. Paneflow finds the launcher on `PATH`, in the JetBrains Toolbox scripts folder, and in standard and versioned installs (`WebStorm 2025.3`, `WebStorm.app`, `/opt/WebStorm-*`), trying the newest version of each install style first, and a file link opens at its line and column.
- **Interface style: Classic or Rounded.** Settings › Appearance › Interface style, the **Interface style** command, or `interface_style` chooses the layout and the shape language of the app. **Classic**, the default, lays the window out edge to edge: the sidebar, the panes and the Changes dock run to the window edges with thin lines between them, the tabs of the top panes and of the dock sit in the title bar beside the window controls, and the empty part of that row drags the window. It draws circular corners on a tight scale: 12 px dialogs and toasts, and 8 px rows, buttons and pane tabs. **Rounded** keeps the previous look: pane cards with continuous corners and generous radii, floating under a full-width title bar. **Comfortable density** applies to Rounded only. The command palette and the Clone repository dialog look the same in both styles. The change applies at once to every window.
- **The Workspaces sidebar resizes.** Drag its right edge to set a width between 240 and 480 px. The default width, now 432 px, is a notch in the drag: the edge holds on it, and a double-click on the edge returns to it. At either limit the edge gives a short nudge instead of stopping dead, which **Reduce motion** turns off. The width is remembered across restarts, and a narrow window caps it so the panes keep their room.
- **App icon: twenty-one icons to choose from.** Settings › Appearance › App icon, or `app_icon`, chooses the icon of the running app. **Glass**, the default, is the installed violet icon. **Black** and **White** draw the Paneflow mark in horizontal bars on a black or a white tile, and **Black solid** and **White solid** (`black-solid`, `white-solid`) draw its three panes as solid shapes. Sixteen illustrated icons show the same mark in another material: Aubergine, Paper, Midnight matte, Polar, Melon, Honeydew, Berry, Rainbow, Solarwave, Neon, Phosphor, Holo, Amethyst, Blueprint, Chip and Nostalgia. The row shows the current icon and its name; click it to unfold a gallery of every icon with its name, and pick one to apply it at once. Windows shows the choice at once in Alt+Tab and points the shortcut pinned to the taskbar and the Start menu entry at it, so the icon stays while Paneflow is closed; the taskbar button changes at the next sign-in or restart of Windows Explorer, because Windows caches its image. macOS shows it in the Dock while Paneflow runs, and Linux under X11 on windows opened after the change. Wayland takes the icon from the installed desktop entry, so the setting has no effect there.

- **Workspace icon: six folder styles.** Settings › Appearance › Workspace icon, the **Workspace icon** command, or `workspace_icon` chooses the glyph in front of each workspace in the sidebar. **Default** keeps Paneflow's outlined folder. **Standard** drops the folder for a disclosure chevron, right when the workspace is folded and down when it is open. **Metal** is a filled glass folder, **Windows** a yellow gradient folder, **Windows 95** the 16-color pixel folder, and **Pixel** an outlined pixel folder. Every style has a closed and an open glyph, and the two pixel styles are sharpest at a display scale of 100 % or 200 %.
- **Group the Workspaces sidebar by status.** **Customize sidebar › Group by**, the **Group the sidebar by status** command, or `sidebar_group_by` chooses how the sidebar lists your tabs. **Folder**, the default, keeps each workspace as a folder with its tabs under it. **Status** lists the tabs of every workspace of the active space under the headings of the Agents section, `Need you`, `Error`, `Done`, `Working` and `Idle`, with the number of tabs in each; a tab takes the status of its most urgent agent, `Idle` when it runs none, and names its workspace after its title. Grouped by status, the sidebar hides the Agents section, which would list the same agents twice, and shows a **New tab** button after **New workspace**: it asks which workspace the tab opens in, or opens it at once when the space has a single workspace. Reordering by drag and the workspace menu stay with the folder grouping.
- **Blurred backdrop on Linux.** With `"window_backdrop": "blurred"`, Paneflow now asks a Wayland compositor that offers `ext-background-effect` or KDE's blur to blur what lies behind a translucent window, and hands it the window's corner radii so the blur follows the rounded corners. Elsewhere, including X11 and GNOME, the window keeps the translucent appearance it had, and the log says once that the compositor offers no blur. The blur shows only where the window is translucent, that is with `linux_chrome_material` or `linux_terminal_material` on.
- **A Files tab in the dock.** The dock's file surface is now a **Files** tab that shows the project tree at the full width of the dock. Opening a file replaces the tab, and the tree moves to the right of the file, where its left edge or the arrow keys resize it between 160 and 560 px (256 px by default, remembered across restarts). File tabs are no longer capped at 8. A right click on a tab offers **Copy Path**, **Copy Relative Path**, **Close**, **Close Others**, **Close to the Right**, **Close All** and **Reopen Closed Tab**, which brings back one of the last 20 closed files at its scroll position. A middle click closes a file tab, and closing several tabs at once keeps the Changes and Terminal tabs and every modified file. The dock's tabs come back after a restart. The breadcrumb above a file lists each folder: click one to reveal it in the tree, or its chevron to browse what it holds.
- **Open any project file with `Cmd/Ctrl+P`.** The file finder lists the files you opened recently, most used first, and a query searches the whole project with fuzzy matching, respecting `.gitignore`. It shows up to 200 results and opens the one you pick in the dock.
- **The Files tree has a toolbar, a project search and more ways to open a file.** The toolbar holds **Refresh files**, **Search files**, and **Expand all** / **Collapse all**, which opens up to 2,000 folders. The search is fuzzy and case-insensitive, respects `.gitignore`, lists up to 200 matches under their expanded folders, and Escape restores the folds you had. The tree reveals and selects the file of the active tab. A right click on an entry offers **Open with Default App**, **Reveal in Finder** (**Reveal in File Explorer** on Windows, **Reveal in File Manager** on Linux) and **Open With** one of the editors Paneflow detects. Files carry 79 file type icons from Pierre Trees and T3 Code, also shown in the dock tabs, the Changes tree, the breadcrumb, the file finder and the path picker. A folder that cannot be read shows **Unable to load folder.** with a click to retry. Building the rows after expanding a 50,000-entry folder drops from 19.6 ms to 0.1 ms.
- **Find, replace and go to line in the code editor.** `Cmd+F` on macOS, `Ctrl+F` on Linux and Windows, opens a find bar over a file tab, filled with a one-line selection, with **Match Case**, **Regular Expression**, an `N of M` count up to 100,000, and Enter or Shift+Enter to step. Its chevron opens **Replace** and **Replace All**, which is a single undo step and expands `$1` in regex mode; read-only files have no replace. An invalid regular expression shows the parser's message. Typing `:120` and Enter jumps to line 120. Reopening one of the last 200 files closed in a window restores its scroll position and caret.
- **Word wrap in the code editor.** **Word Wrap**, at the top of the Editor Controls menu, folds long lines at the last space that fits in that tab, and `"editor": { "word_wrap": true }` turns it on for new tabs. Up, Down, Page Up and Page Down move by visual row.
- **The dock previews images, tables, Markdown, archives and large files.** Opening a file now picks a viewer by its type:
  - Images (PNG, JPEG, GIF, WebP, BMP, ICO, TIFF and SVG): zoom from 5 % to 800 %, **Fit**, **Actual size**, and pan by wheel or drag, for images up to 50 MB and 16,384 px per side.
  - CSV and TSV: a table with a fixed header and line numbers, switched with **Show source** and **Show table** and remembered in `editor.csv_table` (on by default).
  - Markdown: **Show rendered markdown** and **Show markdown source**, remembered in `editor.markdown_rendered` (off by default). The rendered view follows unsaved edits.
  - Zip, jar, tar, tar.gz and tgz archives: a listing with folders, sizes and dates. Nothing is extracted.
  - Text files from 10 MB to 256 MB: a read-only viewer with line numbers, selection and copy, in place of the error the editor showed past 10 MB.

  A binary file, a special file or a refused preview shows **No preview for this file** with its size and the reason, **Open with Default App**, the reveal action and **Open With**.

### Changed

- **The terminal engine moves to libghostty-vt 1.0.1, its first stable release.** The pinned archive moves from the Ghostty `v1.4.0` tag (`83fb9562`) to the `vt-1.0.1` tag (`108cacb1`), built with Zig 0.17.0, whose C API is frozen under semantic versioning. At launch Paneflow now checks that every value it passes to the engine has the type and size the engine publishes and that the archive includes every engine feature Paneflow uses, and it installs the PNG decoder for Kitty images before any terminal starts. `TERM_PROGRAM_VERSION` now reads `1.4.1-dev+108cacb17`, and the XTVERSION reply `ghostty 1.4.1-dev+108cacb17`.
- **Branch and diffstat show once per checkout.** With **Customize sidebar › Show › Branch** or **Diffstat** on, every tab of a workspace used to repeat the same branch and the same counts. The workspace row now carries them, folded or not, and a tab row shows a branch and counts only when the tab is bound to a worktree of its own, so a tab with a branch is a worktree. Grouped by status, where no workspace row stands above the tabs, each tab keeps its own. A folded workspace's trailing pull request glyph now reports its worktree tabs, since its own request is on its branch label.
- **The Changes tab has a new look.** The dock opens narrower, at 540 px, on a list of surfaces you can pick with `C`, `T`, `F` or the arrow keys. One toolbar row above the files holds the branch, the total diffstat, refresh, collapse all, the Unified and Split switch, the whitespace toggle and a new file tree of the changed files. Each file header shows a status icon for added, modified, deleted or renamed in place of the language logo, with the full path and the counts, and stays pinned while its file scrolls. Diff lines are larger, 13 px on 20 px rows, with quieter washes, brighter line numbers on unchanged lines and compact `N unmodified lines` separators. **Layout**, **Expand All**, **Collapse All** and **Refresh Changes** leave the `…` menu for the toolbar; the menu keeps **Highlight** and **Whitespace**.
- **The Changes dock toggle moved to the title bar.** The button that opens and closes the dock no longer repeats in every pane header. A single toggle sits at the right of the title bar, facing the sidebar toggle, and stays tinted while the dock is open. The dock's own close button is gone, since the toggle closes it. `Cmd/Ctrl+Alt+B` (`toggle_diff_dock`) and the **Toggle the Changes dock** command do the same.
- **Workspace rows are gray.** In the Workspaces sidebar, a workspace's name now rests in the muted gray of its folder icon and turns to the text color under the pointer, so the tabs under it read first.
- **Menus, selects and settings cards draw circular corners.** Select popups, the usage panel of the sidebar and the cards of the Settings pages no longer use the continuous corners, and settings cards are 12 px with no border. In the Rounded interface style, pane cards, tabs, sidebar rows, dialogs, toasts and the command palette keep the continuous corners.
- **Every menu shares one monochrome look.** Context menus, the title bar menus, the pane and dock **+** menus and the other popup menus are 8 px panels with 28 px rows: a gray glyph, a 14 px label, then a shortcut, a check or a chevron. Editor and agent logos take the same gray. Most rows carry a mnemonic, a letter, or a digit in lists of spaces, presets and workspaces, the arrow keys, Home and End move the highlight and wrap, Enter or Space runs the row, Right and Left open and close a submenu, and Escape gives the focus back to where it was. Rows that close something carry no mnemonic. **Close workspace** drops its "(stops its sessions)" suffix, and in the workspace menu **Open in File Explorer** (**Reveal in file manager** on macOS and Linux) now sits with the **Open in** editor rows. The workspace and tab menus no longer print global shortcuts beside their rows.
- **The Changes tab opens faster on large diffs.** Paneflow used to start one `git` process per changed file and to color every file in full before it showed the first line. It now reads all the committed versions through two `git` processes, shows the text at once and brings the syntax colors in right after, and a refresh colors only the files whose content changed. On a 134-file diff on Windows, the first lines appear in about 0.4 s, where the reads and the coloring alone took about 4.5 s.
- **A window without the keyboard focus redraws at most 30 times per second.** A Paneflow window you are not typing in, such as a detached pane on another display, now updates streaming output at up to 30 frames per second instead of the display's full rate. The window you work in keeps its full rate, and a scroll or other sustained input lifts the limit. Under the system's power-saving mode every window is limited to 30 frames per second, and to 60 under thermal pressure. On Windows, the time from a keystroke to the end of its paint in the focused window stays within 0.6 ms of the previous release.
- **Tabs line up the same on every platform in the code editor and the Changes tab.** A tab now advances to the next multiple of 4 columns, counted in display columns, so a wide character such as a CJK ideograph or an emoji counts 2. On Windows a tab used to take no width at all, and on Linux and macOS it took the width the system text engine chose. The file keeps its tabs: only the display changes, and the caret, selections, clicks, the minimap and word-level diff highlights follow the expanded columns.
- **Text wraps at Unicode line breaks.** Tooltips, settings descriptions, dialog bodies and markdown paragraphs now break paths, branch names and URLs after a `/` or a `-`, never start a line with `/` or `?`, keep closing punctuation such as `!` or `」` on the line of the word before it, and never split an emoji such as 👍🏽 or 🇯🇵. A hyphenated word can now break after its hyphen. A Windows path such as `C:\dev\paneflow\src-app` breaks only after `C:` or a `-`, as the Unicode rules require. Rows that never wrap still end in an ellipsis.
- **Spinners turn without redrawing their panel.** The comet spinner of the title bar and Settings and the empty-state spinner are now turned by the renderer on each frame, where they used to rebuild their whole view on every frame. Every spinner on screen shares one phase, so two spinners always point the same way, and they hold still under **Reduce motion** as before.
- **Submenus open on the side that has room.** A submenu now measures itself and opens to the right of its row when it fits, to the left near the right edge of the window, and moves up near the bottom edge, so it stays inside the window and leaves its parent row visible.
- **Translucent Linux windows keep continuous corners.** With `linux_chrome_material` or `linux_terminal_material` on, rows, cards and menus used to fall back to circular corners. The new renderer draws them in the main pass, so they keep the continuous corners of the other platforms; checked on GNOME and KDE Plasma, on Wayland and X11, with NVIDIA and Mesa AMD drivers.
- **Box-drawing frames and curly underlines draw faster.** Rounded corners, diagonals and Powerline separators drawn by the terminal, and the curly underline of a diagnostic, are now drawn once per cell size and reused, as Ghostty does. A full screen of box drawing paints in about a fifth of the time it took in 0.19.1, and a full screen of curly underlines in about half.
- **On Linux, the log names a GPU adapter the window cannot use.** When an adapter fails the renderer's surface test, the default log now shows its name and backend before Paneflow tries the next one.
- **The space switcher is a bare title.** At the top of the sidebar, the space name no longer sits in a filled pill: its mark grows to 18 px, and an up-and-down chevron fades in on hover and stays while the menu is open.
- **The sidebar lists fade at their scroll edges.** The workspace tree and the Agents list fade over 48 px at an edge that hides rows, instead of cutting them sharply.
- **An emoji takes two cells in the terminal.** Paneflow now turns on grapheme clustering (DEC mode 2027) by default, as Ghostty does, so ❤️, 👍🏽, 🇯🇵 or 👩‍💻 take two cells and no longer overlap the next character or leave blank cells after them. A program can turn it off with `CSI ? 2027 l`.
- **Terminal underlines run across spaces and take their own color.** An underline or a strikethrough now covers the spaces between the words it marks, and an underline takes the color set by SGR 58 (`58:2::r:g:b` or `58;5;n`), dimmed with faint text, until SGR 59 resets it.
- **Corner triangles fill their cell.** The terminal draws ◢ ◣ ◤ ◥ and ◸ ◹ ◺ ◿ to the cell edges, with no seam between neighbors.
- **Tooltips keep clear of the pointer.** A tooltip box now sits at least 8 px beside and 12 px below the pointer, so it no longer covers the control next to it, wraps past 400 px, and no longer appears over a menu its own click opened until the pointer moves.
- **The main window is titled Paneflow** for window managers, Alt+Tab and taskbars.

### Fixed

- **A launcher that looks an agent CLI up on `PATH` no longer starts an endless chain of processes.** With VS Code's `copilot-shim` launcher on `PATH` and no GitHub Copilot CLI ahead of it, `copilot` started the Paneflow shim, which started the launcher, which found the Paneflow shim again, and so on: about 150 processes in 1.5 seconds, and thousands when an application retried a `copilot --version` probe (#161). A shim that is sent back with the same arguments now skips the launcher and runs the next real binary on `PATH`, or exits 127 with a message that names the launcher. Eight nested shims is a hard limit whatever the arguments.
- **A failed agent launch is shown as an error, and its pane goes back to a shell.** When the shim cannot start an agent in a pane, the pane declares an error with the reason, so its tab carries the `Error` badge even when it is not on screen. The error leaves on the first key typed in the pane. A pane whose agent exited with an error code no longer keeps the agent's name and icon on its tab once no error is shown.
- **An agent that runs another agent CLI keeps its pane.** When Claude Code ran `copilot --version`, or any other wrapped agent command, the pane took the icon of that command until the next event. Only the agent you started in the pane is reported now.
- **A branch is no longer cut while its row has room.** In the Workspaces sidebar, a branch longer than the title in front of it, such as `main` after a three-letter workspace name, ended in an ellipsis although the row was mostly empty, because its width limit was taken from the title and branch together instead of the row. The title and the branch now keep their full width whenever the row holds both. When it does not, the title gives way first, and the branch takes all the room a short title leaves, never less than half of the line. The workspace name after a tab title, on an Agents row or grouped by status, follows the same rule.
- **A workspace whose folder is gone no longer turns into another project.** When a saved workspace's folder had been deleted or moved, Paneflow rebound the workspace to the folder it was launched from and saved that, so the workspace kept its name but showed the branch, the diffstat and the files of an unrelated folder, and its original path was lost. The workspace now keeps its folder: it shows no branch and no diffstat, its new terminals open in your home folder, and it works again as soon as the folder is back. A notice names it at each start until you close it or restore the folder.
- **Classic windows keep their rounded corners on Linux.** In the Classic interface style, a floating window drew its right corners square, because the pane, the Changes dock or the Settings page that reaches a window corner painted a square fill over it. Each of them now rounds that corner to follow the window's, and so does the strip of the Changes dock in the title bar. The title band, the dock and the sidebar's widest setting were also measured 22 px wider than the window's content, so the title band line ran past the window's right edge; they now fit inside it. A corner next to a sidebar, and every corner of a maximized, tiled or fullscreen window, stays square as before. Checked on GNOME on Wayland with `linux_chrome_material` on.
- **The horizontal scrollbar of a diff no longer covers its last line.** In the Changes tab, the scrollbar of a file wider than the view sat over the bottom of the file's last row, so its text was hidden behind the bar. The bar now sits in its own gap below the last row of each file.
- **The window reopens at its size after fullscreen or tiling on Linux.** With client-side decorations, such as on GNOME or KDE Plasma, leaving fullscreen made the next launch open the window 20 px smaller in each direction, and a window snapped to a screen edge at quit reopened floating at its tiled size. Paneflow now records the floating size only, with its frame.
- **An isolated `PANEFLOW_HOME` starts empty.** A home set through `PANEFLOW_HOME`, such as one made by `scripts/dev.sh --tag`, used to copy the settings, the window size, the session and the telemetry id of the legacy `~/.config/paneflow` and `~/.cache/paneflow` folders at its first launch. Only the default home `~/.paneflow` imports them now. If you run Paneflow on another home and never moved off the legacy folders, copy those files into it by hand.
- **Color emoji show on Linux systems whose emoji font is COLRv1.** Fedora installs Noto Color Emoji only in its COLRv1 form, which describes each emoji as layered vector shapes and gradients rather than bitmaps, and GPUI's Linux text renderer reads only the older formats, so every emoji in a terminal, an editor or a label drew as an empty cell. Paneflow now paints these glyphs itself, with their gradients and blend modes, at the text size and on the text baseline. Systems that ship the bitmap form of the font look the same as before.
- **The input method's candidate window follows the caret in terminals, the code editor and text fields.** With an input method such as IBus or Fcitx, the window of candidates opened where the caret of the previously focused pane or field had been, or where the last composition had started, because terminals, the code editor and the text fields told the system where their caret was only while a composition was under way. They now report the caret whenever it moves or the pane takes the focus, so the candidates open under the caret. Checked on sway with a Wayland input method and on X11 with IBus.
- **Spinners turn cleanly on Linux.** A turning spinner, such as the one of **Checking for updates…** or of an agent update in Settings, could leave single gray pixels just outside its ring in some frames, because the rotated icon read a few pixels of the icon or letter stored next to it in the GPU's glyph cache. It now reads only its own pixels, and icons and text that do not turn are drawn exactly as before.
- **Fixes from the GPUI update.** Paneflow now builds on GPUI `703b5ac3`, which brings three upstream fixes: on Windows, moving the window to another display or changing display settings no longer risks a crash in the display-change handler; on Wayland, concurrent activation requests no longer leave GNOME's launch indicator spinning until it times out; on base M-series Macs under macOS 26 and later, animations no longer stall at 30 frames per second. These come from upstream and were not reproduced or checked in Paneflow.
- **A plan at its weekly limit says so.** In Settings › Usage and the usage panel of the sidebar, an account that had used all of its week still read "At this pace you reach the weekly limit" with a time in the future. It now reads "Weekly limit reached. It resets" followed by the reset time, with the warning glyph in the critical color.
- **Usage tiles line up in Settings.** In Settings › Usage, a tile alone on the last row of the grid, such as a third account, was 16 px wider than the tiles above it, so its right edge stuck out. Every tile now takes exactly one column.
- **Removing an unused worktree no longer shows an empty list.** When nothing used the worktree, its removal dialog drew an empty band where the list goes and said that removing closes everything listed above. The band is gone and the dialog says that removing deletes the worktree folder, keeps a snapshot of uncommitted changes and keeps the branch.
- **The clone bubble stays inside the window.** When a clone started from the Clone repository dialog, the bubble flew toward a spot measured from the outer edge of the window instead of its content, so on Linux with client-side decorations its last frames crossed the window border before it jumped back into place. It now flies to where it rests, inside the window's content.
- **A detached pane window on Linux no longer has a black frame.** On Wayland compositors such as sway, a pane opened in its own window showed a 10 px black frame with square corners around its rounded edges, whatever the window backdrop. The window now shows its rounded corners and shadow like the main window.
- **Paneflow opens on Wayland when the compositor rejects a GPU's buffers.** With a GPU forced through a variable such as `VK_ICD_FILENAMES`, for instance RADV under GNOME composited on NVIDIA, the compositor closed the window's connection at launch. Paneflow now tests such a GPU on a throwaway connection first, skips it when the compositor rejects its buffers, and when no other GPU can draw, renders on it and presents the frames through shared memory. The expected rejection is logged at the info level, not as an error. A GPU whose swapchain the driver refuses is also skipped now, where the first frame used to crash.
- **The Linux no-GPU error names the real causes.** When no GPU can draw the window, the error now says each GPU was tried, points at `RUST_LOG=info paneflow` for the reasons, and names the two common causes: no Vulkan driver, or a variable such as `VK_ICD_FILENAMES`, `VK_DRIVER_FILES` or `DRI_PRIME` that forces another GPU. It used to list per-distribution install commands and suggest `RUST_LOG=error`, which hides those reasons.
- **Wayland keyboards and pointers come and go cleanly.** A seat whose keyboard sends no keymap, as on sway after a virtual keyboard exits, no longer crashes Paneflow as its window opens. A pointer the seat removes no longer leaves the control under it hovered, and a keyboard is no longer created again on unrelated seat changes, which dropped the input method's state.
- **Output above the prompt survives a resize.** Widening a pane, for instance by closing the dock or going fullscreen, could erase the last output lines above a multi-line zsh prompt. The shell integration now asks the engine to redraw the prompt itself, as Ghostty does, for zsh, bash and fish; PowerShell is unchanged. Shells opened before the update keep the old behavior until they restart.
- **Terminal search fits a narrow pane.** In a pane narrower than about 340 px, the search field ran past the pane's left edge. It now shrinks inside the pane, keeps at least 48 px for the query, and drops the regex toggle and the match count before the navigation buttons.
- **Devanagari vowel signs draw before their consonant on Linux.** A pre-base vowel sign such as `ि` in `कि` drew after its consonant when the syllable directly followed Latin, accented or Han letters in the same word.
- **Narrow windows keep room for their panes.** At the 800 × 500 minimum window size, opening the Changes dock no longer squeezes the panes to nothing: the sidebar narrows while the dock is open. A pane too narrow for its tab bar hides the split and pop-out buttons, then the new tab button, then shows icon-only tabs, and the active tab scrolls back into view after a resize. On X11 with client-side decorations, the minimum size holds 800 × 500 visible pixels at any display scale.
- **Dialogs dim the window's real shape on Linux.** With client-side decorations, the scrim behind About, Quit, System info, Unsaved changes, Remove worktree and the sidebar close dialog darkened square corners outside the window and left its 1 px border bright. It now covers the border and follows the rounded corners.
- **No blur behind an opaque Linux window.** With `"window_backdrop": "blurred"` and both Linux materials off, Paneflow still asked the compositor for a blur, which KWin drew as a square outside the bottom-right corner. It asks only while a material makes the window translucent.
- **Settings selects work from the keyboard and line up.** In an open select, the arrow keys (wrapping at the ends), Home, End, Enter, Space and Escape now work, and the focus returns to the trigger. A select opens 4 px under its trigger, or above it near the bottom of the window, and its chevron reads as two distinct chevrons at 12 px. In **Default editor**, the options without a logo line up with the ones that have one, and toggle rows use the same 12 × 10 px inset as the other settings rows.
- **Long messages wrap.** A long toast message now wraps instead of ending in an ellipsis, and in the lists of the unsaved changes, close and worktree removal dialogs a long folder wraps inside the card while the file name keeps up to 60 % of the row.
- **Counts of one read in the singular**: `1 hit` in a pane's search badge and `1 match in 1 pane` in the fleet search footer.
- **A row hovered when a dialog opens over it lets go.** The hover used to stay under the dialog's scrim until the pointer moved.
- **The caret stays in view when the minimap opens.** In the code editor, turning the minimap on or narrowing the dock could leave a visible caret at the end of a long line hidden under the minimap.
- **Long sidebar titles use the whole row.** A workspace or tab title was cut about 38 px before the end of its row even with nothing after it. It now reaches the row end at rest and gives way only to the button that appears on hover.
- **The Files tree follows disk changes under a symlinked folder.** When a workspace's folder was reached through a symlink, as with a project under `/var` on macOS, the tree never applied changes on disk.
- **Usage days stay right across a daylight saving fold.** Where midnight falls twice, the first hour of the new day was booked to the previous day, and a ledger day with an out-of-range year now gets dropped instead of setting the whole usage ledger aside. The usage dates move from chrono, which RUSTSEC-2026-0543 lists as unmaintained, to jiff 0.2.35.

### Known issues

- **Screen readers can lose the sidebar and terminal roles.** Under GPUI `703b5ac3`, a view drawn from its cache does not report its accessibility nodes again, so on frames that reuse the cached sidebar or terminal their roles leave the accessibility tree (upstream [zed-industries/zed#66690](https://github.com/zed-industries/zed/issues/66690)). No workaround ships in this release.

## [0.19.1] - 2026-11-13

### Upgrade notes

- **Closing no longer offers Keep running.** In 0.19.0, closing a pane, a tab or a workspace with a busy agent asked whether to stop it or keep it running. The dialog is gone: what you close is stopped and its record is removed from the session host. `Cmd/Ctrl+Shift+T` within 5 seconds still brings back a pane or tab you closed with the keyboard, with its session still running, and files edited in the diff dock still ask before they are discarded. If you relied on **Keep running** to leave an agent working in the background, keep its pane open in another tab or workspace instead.
- **Ended sessions are removed right away.** A session that ended and that no pane shows is removed from the session host as soon as Paneflow lists sessions, instead of staying for 24 hours (30 days for a lost one). When a session restore succeeds, a running session that no pane holds is stopped. There is no longer a list to resume ended sessions from; a pane restored onto an ended session still shows its final output and **Restart**.
- **`sidebar_ended_sessions` is ignored.** The setting only sized the ended session rows, which are gone. An existing value keeps loading without error; delete it from `paneflow.json` to silence the warning an editor shows against the schema.
- **Pull request words are gone from the sidebar rows.** Tab and workspace rows no longer print `Review`, `Draft`, `Merged` or `Closed`. A tab's pull request is now the glyph in front of its branch, in the GitHub state color, and the branch tooltip names the number and the state.
- **Scripts:** `workspace.close` and the panes `workspace.restore_layout` drops no longer answer `-32005` when an agent is busy; the close happens. `-32005` now only means the close would discard unsaved files. The session host no longer reports `screen_changed_at_ms` in a session's manifest, so it is gone from `paneflow-host session inspect` output.

### Added

- **The Agents section can list the agents of every space.** With at least one space declared, **Customize agent rows › All spaces** lists the agents of the other spaces after the active space's in each status group, each row naming its space after its workspace (`Default` for the default space). Clicking one switches to its space, and the keyboard cursor reaches those rows. Off by default; stored in `sidebar_show.agent_all_spaces`.
- **Choose what each Agents row shows.** A button at the right of the `Agents` header opens **Customize agent rows**, with switches for the agent logo and the workspace name, both on by default, stored in `sidebar_show.agent_logo` and `sidebar_show.agent_workspace`. A row always shows its status.
- **Hide agent status from the workspace tree.** **Customize sidebar › Show › Status**, the **Show agent status in the sidebar** command, or `sidebar_show.status` (on by default) removes the status badge, the working dot matrix, the title shimmer and the status tooltip from workspace and tab rows, so each agent's status appears once, in the Agents section. A tab's pull request takes the freed slot. While the Agents section is folded or hidden, the tree rows show their status again, so the sidebar never loses it. The Agents section, `Cmd/Ctrl+Shift+J`, the hidden-space attention button, the pane header and notifications are unaffected.
- **Turn the working title shimmer on or off.** **Customize sidebar › Show › Shimmer** covers tab rows and **Customize agent rows › Shimmer** covers the Agents section, both on by default, stored in `sidebar_show.shimmer` and `sidebar_show.agent_shimmer`. Turned off, a working agent's title stays still in its usual color and the dot matrix keeps showing that it works.
- **The sidebar usage gauge refreshes on its own.** While the gauge is shown or the Usage page is open, Paneflow checks every 60 seconds (first 10 seconds after launch) and asks an account for its limits again once its last reading is five minutes old, so the gauge stays current, including when you use your subscription outside Paneflow. This runs `claude -p` or `codex app-server` in the background, as the Usage page already did. Accounts billed through an API key are never asked, and nothing is asked while the gauge is hidden.
- **Choose which agents the usage gauge counts.** With both Claude Code and Codex accounts, **Settings › Usage › Sidebar** has one switch per agent (**Claude Code in the sidebar**, **Codex in the sidebar**). An agent turned off leaves the gauge and its panel and stays on the Usage page. Stored in `usage.sidebar_agents`, a list of `claude-code` and `codex`; an empty list hides the gauge.
- **Every release asset carries a build provenance attestation.** Check a download with `gh attestation verify <file> --repo arthjean/paneflow --signer-workflow arthjean/paneflow/.github/workflows/release.yml`. The installation pages for Linux, macOS and Windows describe it.

### Changed

- **The Agents section groups agents by status.** Agents are listed under `Need you`, `Error`, `Done`, `Working`, `Idle` and `No status` headers, each with its agent count; the first three take the status color, and empty groups are not shown. Each agent fits on one 32 px line with its logo, the tab title, the workspace name and its status, so six agents in two groups fit without scrolling where four did before. Within a group, agents keep their order, most recent first, and `Cmd/Ctrl+Shift+J` follows the same order. The keyboard cursor skips the headers, and screen readers announce each one with its count. The section's resize floor is 96 px.
- **The `Agents` header toggle looks like a section header.** The chevron comes first, then `Agents` at 12 px Medium, both muted and brightening on hover, with no button fill.
- **The workspace tree and the Agents section always agree on an agent's status.** An agent that went back to work before you saw its previous result now shows as working in the tree too, where the tree showed `Done`. While an agent works, the tree's dot matrix takes its runtime's color, as in the Agents section, and stays neutral when agents of different runtimes work under the same row.
- **A tab row is one line.** The branch now follows the tab title on the same line, in muted text, and truncates before the title; the diff statistics sit at the trailing edge. A tab row with a branch is 32 px tall instead of 55 px.
- **A working agent's title shimmers in gray.** Its title in the sidebar now rests in the muted gray and a white band sweeps across it (black on a light theme), where the title used to stay at full brightness. The band no longer thickens the letters it crosses, in the sidebar and on a pane header's Working chip.
- **Customize sidebar › Show has new glyphs.** Diffstat, Status, Shimmer, Indent guide, Agents and Usage each take a Hugeicons glyph of their own, shared with the matching **Show agent status**, **Show the indent guide** and **Show the Agents section** commands; in **Customize agent rows**, Agent logo takes a chat bot and Shimmer sparkles.
- **The sidebar, Settings navigation, the usage capsule and the Markdown viewer use Geist.** They used the system UI font (Segoe UI on Windows, IBM Plex Sans on Linux); code in Markdown stays monospace.
- **A new app icon.** The three stacked panes and their stream are redrawn as layered glass on a violet plate. macOS now uses the same violet plate as Linux, and Windows shows the plated tile full-bleed in the taskbar, title bar and Explorer, with a wider stream at 16 to 64 px.
- **Removing a worktree stops every session of the tabs and workspaces it closes**, not only the ones whose directory lies inside the worktree.
- **Linux packages are built on Ubuntu 22.04.** Every binary is checked against a glibc 2.35 floor before release, which keeps the Ubuntu 22.04 and later promise.

### Fixed

- **Windows: agent edits no longer fail while the diff badge counts lines.** The diff badge used `git diff --shortstat`, which made Git for Windows map each changed file; a truncating write to a mapped file failed with error 1224, so Codex `apply_patch` and opencode edits could fail, and a Bun 1.4 writer could keep the old end of the file. Paneflow now counts the lines itself. A tracked change list past its size cap now shows its file count as a lower bound, with a trailing `+`. `git status` can still map a modified file of 32 KiB or more whose size did not change ([#124](https://github.com/arthjean/paneflow/issues/124)).
- **A resumed Claude Code pane no longer comes back fully selected.** After a host loss, the watch that detects a failed resume read the pane by selecting all of it, which left the whole pane highlighted, reset a selection you had started, and read a pane over 400,000 bytes as empty so the `ResumeFailed` banner never showed. It now reads the text without selecting it.
- **An ended session's final text is available right away.** The session host serves it from memory until its write to disk lands, where `session.text` reported it unavailable in between, and `host.shutdown` now answers only once every ended session has saved its final output.
- **Linux and macOS: a pane's terminal can no longer be held open by a concurrent spawn.** Both ends of each pane's terminal now open close-on-exec at once, and the detached host and worker no longer inherit descriptors their launcher left open, so a process started at the same moment cannot keep a pane's output from ending.
- **Windows: a named-pipe read that completes as it times out keeps its bytes**, so the app, the host, the worker and the helpers no longer drop a message under load.
- **The worker no longer risks hanging when it stops right after it starts**, and a worker that does not answer is reported as faulted instead of gone, so Paneflow no longer starts a second one beside it. Startup and drain waits stay within their announced budgets.
- **macOS: a connection racing a host or worker that closes its endpoint is drained** instead of being left without an answer.
- **The agent hook no longer recreates a session directory that was removed** when it records background work.

### Removed

- **Session rows are gone from the sidebar.** Ended sessions no longer appear under each workspace, the **Other sessions** group and the **N more ended sessions** row are removed, and so are the session context menu (**Open in layout**, **Stop session**, **Resume session**, **Remove from list**) and the **Ended sessions listed per workspace** setting in Settings and the command palette. The `stop_session` action still stops the session of the focused pane and keeps the pane.

## [0.19.0] - 2026-11-01

### Upgrade notes

- **Removed shortcuts and actions.** `Cmd/Ctrl+Shift+Space` (Composer), `Cmd/Ctrl+Shift+B` and `Cmd/Ctrl+Shift+M` (broadcast groups), `Cmd/Ctrl+Shift+U` (Attention queue), `Cmd/Ctrl+Shift+S` (swap pane) and `Ctrl+Shift+X` (copy mode) are no longer bound by Paneflow, so in a terminal those keys now reach the shell or the agent. A custom entry in `shortcuts` naming `open_composer`, `toggle_broadcast_member`, `open_broadcast_groups`, `open_attention_queue`, `swap_pane`, `hide_pane`, `resume_ended_sessions`, `remove_ended_sessions` or `toggle_copy_mode` is skipped with a warning in the log and the rest of the file loads normally; delete it to silence the warning. None of these features kept state, so nothing else needs migrating. What replaces them is listed under Removed below.
- **Sessions that outlive the update end as `Incompatible`.** The session host embeds the terminal engine, and a host started by 0.18.1 cannot serve a desktop built on Ghostty 1.4.0. Updating from inside Paneflow stops the host before restarting, so this only happens after an update made outside the app (a system package, Homebrew, or an MSI installed by hand) or when you choose **Keep sessions running** before updating. Each such session ends with `Retry` and `Stop host and restart`; choose `Stop host and restart` to start the new host, or let the sessions finish first.
- **Windows: the interface style you had is now called Mica.** Settings › Appearance › Interface style offers **Themed, Mica, Blended** on Windows. Mica is the former Blended, with the same look, and an existing configuration keeps it. The new Blended uses the Acrylic backdrop under a veil of theme color, as on Linux; pick it again to try it. It is stored in the new key `windows_material_veil`.
- **A finished clone no longer opens by itself.** The clone dialog closes as soon as the clone starts and the clone continues in a bubble at the bottom right; click **Open** in the bubble to add the workspace.
- **Listing `Noto Color Emoji` in `font_fallbacks` no longer brings emoji back on Linux.** Distributions such as Fedora 43 and later ship that font only in the COLRv1 format, which the Linux renderer cannot draw, so emoji cells stay blank. The setting used to help by accident: it removed the font from the font database, which let a monochrome emoji font such as Noto Emoji draw the emoji instead. The font now stays loaded, as with the default settings. With Noto Emoji installed, uninstalling the COLRv1 font or hiding it from fontconfig brings monochrome emoji back.
- **Scripts:** the session host now answers `-32025` (checkpoint too large) for an attach whose checkpoint would exceed 64 MiB, where it used to answer `-32000`, which now only means capacity that frees itself. `surface.send_keystroke` rejects a chord with modifiers and no key, such as `ctrl-`, with `-32602` and `invalid keystroke: <chord>`.

### Added

- **An Agents section at the bottom of the sidebar lists the agents of the active space by urgency.** Agents waiting for input come first, then failed ones, finished ones whose result you have not seen yet, working ones, idle ones, and last the agents that report no status. Each row shows the agent's logo, the tab title, its status and the workspace name; clicking a row, or pressing Enter on it from the sidebar's keyboard cursor, takes you to the agent's pane, and opening a finished agent's tab marks its result as seen. Collapse the section from its `Agents` header, and drag its top edge to resize it, or focus the edge with Tab and use the arrow keys (16 px steps), Home, End and Enter. The height stays between 95 px and 620 px, and Paneflow remembers it and the collapsed state across restarts. Screen readers get a name and a role for every row.
- **`No status` tells a silent agent apart from an idle one.** The state of an agent comes only from the OSC 7501 program status it declares. An agent that has not answered the protocol's support query nor declared a status after 3 seconds is labeled `No status`, with a tooltip naming the first version that reports it when Paneflow knows it, such as Claude Code 2.1.295.
- **`sidebar_show.agents` shows or hides the section** (on by default), from **Customize sidebar › Show › Agents**, the **Show the Agents section in the sidebar** command, or `paneflow.json`.
- **A plan usage capsule in the sidebar footer shows how much of your Claude Code or Codex subscription is left.** Between the filter and the Settings button, a ring and a percentage give the most constraining limit of the active space's accounts, in the accent color below 80 %, amber from 80 % and red from 95 %. Clicking it, or pressing Enter on it, opens a bubble with every account: the session, weekly and (for Codex plans that have one) monthly windows, when each resets, and whether your pace reaches the weekly limit before the reset. An account without data says why and what to do. Hide the capsule from **Customize sidebar › Show › Usage** or with `sidebar_show.usage`.
- **Settings › Usage gathers the limits and the activity of every account.** One tile per account shows its week and session rings, reset times and pace. Below, a 53-week register per account counts your turns, tokens or active time each day on one shared scale; move through the days with the arrow keys. Activity is counted by Paneflow on this computer and kept in `~/.paneflow/usage/` (`plans.json` and `ledger.json`); no prompt or response text is stored.
- **Import past activity fills the registers from your existing transcripts.** The first time the worker starts with an empty ledger, and whenever you choose **Import past activity** on the Usage page, Paneflow reads your Claude Code transcripts and Codex rollouts in the background, up to 10,000 files or 2 GB, and books the days it does not count yet. Importing again never counts a day twice. Claude Code keeps transcripts for 30 days by default, so older days stay empty. Scripts can run the same import through the worker's `usage.import` method.
- **Paneflow reads Claude Code limits through a managed status line.** Installing the Claude integration now sets your `statusLine` to `paneflow-ai-hook StatusLine` when you have none, which passes the limits Claude Code reports after each response to Paneflow and prints nothing. A status line of your own is never changed: Paneflow then reads the limits by asking the installed Claude Code binary (`claude -p`, with no prompt), and Codex limits come from `codex app-server` and the Codex session files. These probes run at most once every 30 seconds per account, two at a time, with a 10 second deadline. Paneflow never reads your credentials or tokens, and never calls a usage API itself.
- **`usage.plan_limits: false` hides the capsule and removes the managed status line** (on by default).
- **Settings › Agents updates each agent's CLI.** Click an installed agent to unfold its settings: an **Update** button, where the CLI lives with a copy of its update command, and the Paneflow hooks toggle for Claude Code and Codex. When a newer release exists on npm (Paneflow asks `registry.npmjs.org` when the page opens), the row shows the version it would install and its own **Update** button. Paneflow works out who installed the CLI from where it really lives and updates it with that tool: npm into its own prefix, bun, pnpm, Yarn, Volta, Homebrew, or the agent's own updater (`claude update`, `opencode upgrade`, `pi update --self`). It never touches an install it cannot prove, such as a WinGet, Chocolatey or mise install or a copy inside a project's `node_modules`, and says how to update it instead. **Update with** lets you pick the tool instead: the agent's built-in updater, npm, bun, pnpm, Yarn, or its official installer (PowerShell on Windows, curl elsewhere), saved in `agents.update_methods`; a tool other than the one that installed the CLI is flagged because it installs a second copy. The **Update** button only shows when an update is available, or when Paneflow cannot know the latest release. Open sessions keep the old version until they restart.
- **Restore relaunches the panes the host lost.** When Paneflow restores a session after a reboot, a host crash, a Windows shutdown or `paneflow host stop --force`, a terminal pane whose process the host lost, or whose shell ended with a non-zero code or a signal, starts a fresh shell once in its saved directory (or your home directory if that directory is gone) instead of showing **Restart**. A pane the host no longer knows is recreated. Nothing is replayed, a shell you ended with `exit` keeps its button, and agent panes keep resuming their conversation as before.
- **Windows: a Blended interface style with an Acrylic backdrop.** Blended now blurs what lies behind the window and paints a theme veil over it (0.72 on dark themes, 0.80 on light ones), with a 0.35 shade under the terminal, as on Linux. `windows_material_veil: true` selects it; Mica stays the default for existing configurations.
- **The clone dialog runs clones in the background.** It now looks like the command palette (560 px wide, no dimmed backdrop) and closes when the clone starts. A 224 × 44 px pill at the bottom right shows the progress; click it for a 320 × 152 px card with **Cancel** while it runs, **Close**, **Show in Folder** and **Open** once it is done, and **Retry** after a failure. **Cancel** stops the git or gh process tree and deletes the partial folder. Starting a second clone while one runs says `A clone is already in progress`.

### Changed

- **The command palette opens on categories.** With an empty query it lists the commands that apply right now (an open search, a conversation offer, a pending write request), then nine categories: Panes, Tabs, Workspaces, Sidebar, Terminal, Markdown, Agents, Appearance and Paneflow. Opening one scopes the search to it, and Escape or Backspace on an empty query steps back. Typing at the top level still searches every command. The palette is a fixed 560 px wide, and every command now has a Hugeicons glyph. Fourteen rows for commands you reach by shortcut or menu (such as Toggle zoom, Copy, Paste, scroll by page and jump between prompts) leave the palette; their actions and shortcuts are unchanged.
- **Settings is rebuilt on new controls.** Buttons come in raised, soft and ghost styles with animated hovers, selects open a bordered menu with a check on the chosen option, and switches slide over 180 ms. Destructive buttons such as **Delete space**, the worktree **Remove** and the snapshot **Delete** are red. The Settings sidebar and pages use Hugeicons glyphs, theme presets are drawn as tab-style badges in each theme's code colors, and the Zed logo in the editor select is a tinted SVG.
- **Settings follows the interface material.** On Windows and Linux, opening Settings no longer turns the terminal material off: the page takes the pane card color. Settings cards on every platform use the menu panel surface with a 1 px border at 0.6.
- **Light themes lift cards off the page.** The Settings page is tinted 5 % toward the text color so cards stand out, the active tab in a detached pane window sits on the card color, and on Linux the translucent light window veil goes from 0.62 to 0.80.
- **The right dock follows the interface material** on Windows and Linux (macOS stays opaque), reuses the pane tab chips (64 to 208 px wide, scrolling with fades, the **+** button on the right) and uses Hugeicons glyphs.
- **Switching density animates.** Moving between compact and comfortable panes blends the gutters, dividers and card corners over 280 ms, and instantly with `reduce_motion`. In a comfortable card the drag and drop veil now follows the card's corner at a 16 px radius instead of 8 px, and compact tab chips use 4 px corners.
- **The title bar is 40 px tall and the panes and sidebar sit closer to it.** The window buttons now have the same space above and below them, the pane grid starts right under the title bar, and the first sidebar row moves up by 4 px. On macOS the traffic lights move down 4 px to stay centered.
- **The window buttons sit on the right in round buttons.** Where Paneflow draws its own title bar (GNOME on Wayland, for instance), minimize, maximize and close now always appear on the right in that order, as 24 px tinted round buttons, whatever button layout the desktop sets. Detached pane windows match.
- **Windows: the window buttons use the system's own glyphs.** Minimize, maximize, restore and close are drawn with Segoe Fluent Icons (Segoe MDL2 Assets on Windows 10), the glyphs Windows draws on its own caption buttons, instead of Paneflow's icons.
- **The Install hooks button leaves the agent row.** The Paneflow hooks of Claude Code and Codex are now a toggle in the agent's unfolded settings, with the step Codex still asks for after installing.
- **Agent states in the sidebar are badges.** An agent waiting for you now reads `Need you` instead of `Input`, and `Need you`, `Error`, `Done` and `No status` sit in a tinted badge of their color, without the bell, cross or dot in front, in the workspace tree and in the Agents section. Pull request states and the working spinner are unchanged.
- **`Cmd/Ctrl+Shift+J` reaches every agent that needs you, in the Agents section order.** It used to cycle only agents waiting for input, in workspace order. It now goes through agents waiting for input, then failed agents, then finished agents whose result you have not seen, the most recent first, over every workspace with the active space first, whether the Agents section is shown, collapsed or hidden.
- **An agent's pane is released as soon as it exits.** When an agent such as Claude Code quits, its tab icon, title and Agents row return to the shell within milliseconds of the prompt coming back, instead of about half a second.
- **A busy host makes new panes wait instead of refusing them.** With 8 launches already pending, the session host queues a new or restarted pane for up to 5 seconds instead of failing with `launches are still unresolved`, so restoring many panes at once no longer leaves some of them ended. The desktop also retries a busy host and a pending launch on its own for up to 60 seconds, showing `Reconnecting to the local host` after the first second, and **Retry** replays what the pane was first asked to do.
- **The terminal engine moves to Ghostty 1.4.0.** The pinned `libghostty-vt` archive moves from Ghostty `b699ea79` to the `v1.4.0` tag (`83fb9562`), built with Zig 0.17.0.
- **A soft reset (DECSTR, `CSI ! p`) now resets the terminal state a program left behind**, where it used to be ignored: cursor and keyboard modes, origin and insert modes, line wrap, the scroll region and margins, text attributes, the cursor shape, and the 256-color palette, which returns to your theme's colors. The screen content and the cursor position stay.
- **`CSI 19 t` is answered** with the screen size in characters (`CSI 9 ; rows ; columns t`).
- **DECRQM answers `4` (permanently reset) for the twelve ANSI modes that xterm reports that way**, such as SRTM (mode 5) and GATM (mode 1), instead of `0` (not recognized).
- **The OSC 7501 support query lists what Paneflow accepts.** `OSC 7501 ; ?` is now answered with `?:states=idle,working,done,blocked,error:kinds=permission,question,auth`, as revision 0.4 of the program status protocol specifies, instead of a bare `?`.
- **Shortcuts on Windows follow the active keyboard layout.** Default and custom shortcuts are now resolved through the Windows keyboard mapper, so a chord on a shifted symbol is matched against the layout in use (AZERTY as well as US) instead of a fixed US mapping, and switching layouts with Win+Space takes effect without a restart.
- **An invalid custom shortcut no longer disables the default one.** A chord in `shortcuts` that cannot be parsed, such as `"ctrl-"`, is skipped with a warning and the action keeps its default shortcut; it used to remove it.
- **Animations run at up to 30 frames per second in power-saving mode.** When the operating system reports a power-saving state, GPUI caps frame-by-frame animations, such as hover and sidebar transitions, at 30 per second. The agent spinner and keystroke echo keep their usual rate; a keystroke typed while such an animation runs can wait one 33 ms frame instead of a 16.7 ms one.

### Fixed

- **Fallback fonts stay available on Linux.** A fallback font without an `m` glyph, such as a Nerd Font symbols font, is no longer removed from the font database for the rest of the session after it is first used.
- **No more Vulkan panic when a surface is destroyed on Linux** ("SwapchainAcquireSemaphore still in use").
- **No more crash on Windows when text contains U+2028 or U+2029**, the Unicode line and paragraph separators.
- **A memory leak in the text system is fixed**: line wrappers no longer keep a text system alive after it is dropped.

### Removed

- **The Composer and broadcast groups are gone.** `Cmd/Ctrl+Shift+Space` no longer opens a prompt input over the pane, `Cmd/Ctrl+Shift+B` and `Cmd/Ctrl+Shift+M` no longer manage broadcast groups, panes lose their colored group stripe, and the matching command palette entries are removed. Prompts are no longer queued for a busy agent, so the `1 queued` chip and the pane menu's **Cancel queued prompt** item are gone too. To send one prompt to several agents, use `paneflow send <selector> "..." --broadcast`.
- **The Attention queue is gone.** `Cmd/Ctrl+Shift+U` and the **Attention queue…** command palette entry no longer open the overlay that listed waiting agents, failed programs, and write requests. The Agents section and `Cmd/Ctrl+Shift+J` now cover waiting and failed agents, the button beside the space name still points to agents that need you in a hidden space, and write requests are still answered in the target pane or from the command palette.
- **Keyboard pane swap is gone.** `Cmd/Ctrl+Shift+S` and the **Swap pane** command no longer arm a swap; drag a pane onto another to swap them.
- **Hide pane from layout is gone**, from the pane menu and the command palette, with no replacement: a pane can no longer leave the layout while its session keeps running.
- **The bulk ended-session actions are gone.** **Resume ended sessions** in the workspace menu and the **Resume every ended session** and **Remove every ended session** commands are removed; resume or remove ended sessions one by one from their sidebar rows.
- **Copy mode is gone.** `Ctrl+Shift+X`, the **Toggle copy mode** command and the `COPY` badge are removed. Select with the mouse and copy with the Copy shortcut.

### Security

- The terminal engine fixes three memory safety defects that Ghostty published on 2026-10-27:
  - [GHSA-qjfx-r533-6vx3](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-qjfx-r533-6vx3): a use-after-free when the scrollback limit prunes the page that holds the cursor, which Paneflow's bounded scrollback could trigger on ordinary output.
  - [GHSA-w9q4-5jvv-mcv4](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-w9q4-5jvv-mcv4): an invalid cursor style and hyperlink after a scrollback clear prunes the cursor's page, reachable with `CSI 22 J` or `CSI 2 J` at a shell prompt.
  - [GHSA-jqr7-69mm-v35h](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-jqr7-69mm-v35h): a row count truncated to 16 bits when a very wide page is narrowed.

## [0.18.1] - 2026-10-28

Paneflow 0.18.1 cuts the work the desktop does while an agent animates in one pane and the rest sits still. With 30 workspaces open and a TUI agent animating in the shown one, the desktop's main thread drops from 22.35 % to 1.69 % of a core on Linux, and 5.17 % on Windows. At rest, the threads that woke on fixed timers now sleep until there is work: the IPC thread goes from 99.6 to 0.2 wakeups a second on Linux, and an idle terminal session from 10 to 0.5. Text fields gain word navigation, undo and redo, and a blinking caret, Settings frames its form inputs with a focus ring, and the Move to space submenu works again.

### Added

- **Text fields edit like a text editor.** Every single-line field (search and filter bars, the command palette, renames, Settings forms, the branch prompt, the clone dialog, custom buttons, in-view search, the path picker) gains:
  - Word motion and deletion: `Ctrl+Left`/`Ctrl+Right` to move by word, with `Shift` to select, `Ctrl+Backspace` and `Ctrl+Delete` to delete a word on Linux and Windows; `Option+Left`/`Option+Right`, `Shift+Option+Left`/`Right`, `Option+Backspace`, and `Option+Delete` on macOS, where `Cmd+Left`/`Cmd+Right` jump to the start or end of the field and `Cmd+Backspace` deletes to its start. Punctuation such as `/`, `-`, and `.` counts as a word stop, so a path is walked one segment at a time. `Shift+Home` and `Shift+End` select to either end on every platform.
  - Undo and redo: `Ctrl+Z`, then `Ctrl+Shift+Z` or `Ctrl+Y` on Linux and Windows, `Cmd+Z` and `Cmd+Shift+Z` on macOS. Typing undoes a word at a time (keystrokes less than 700 ms apart merge, a space starts a new step), a paste or a word deletion is its own step, undo restores the selection, and each field keeps up to 200 steps.
  - A caret that blinks at 500 ms on, 500 ms off, stays solid for half a second after any key or click, and disappears while the window is inactive.
  - Double-click selects a word, triple-click selects everything, and dragging after a double-click extends the selection by words. Clicking a field focuses it.
  - Text longer than the field scrolls to keep the caret in view instead of overflowing the field.
  - On macOS, `Option+Left` and `Option+Right` inside a focused text field now move by word rather than moving focus to the neighboring pane; outside text fields they still move focus.
- **A focus ring for Settings form inputs.** The fields of Settings (space names, environment rows, agent profiles, workspace templates), the **Create branch here…** prompt, the pane palette's branch name, and the custom buttons dialog sit in a framed input: a faint fill and a 1 px outline at rest, and on focus an accent outline with a 3 px accent ring that grows in over 160 ms. A rejected value draws the ring in the error color while the field has focus. `reduce_motion` shows the ring at once, without the animation. Search bars, palettes, and inline renames keep their quieter style. The caret of every text field is now 1 px wide in the text color, instead of 2 px in blue.

### Changed

- **The space name in Settings > Spaces is always an editable field.** Click it to place the caret where you clicked, `Enter` or a click outside saves, `Escape` restores the stored name. Long names scroll instead of being cut with an ellipsis.
- **The terminal paints its grid in two batched layers**, and the sidebar is redrawn from a cached view when only a terminal changed. On Linux, with 18 workspaces and an animated agent in a maximized window, this alone took the main thread from 12.95 % to 3.82 % of a core, from 5.27 ms to 1.56 ms a frame ([measurement](https://github.com/arthjean/paneflow/blob/v0.18.1/bench/results/hardware-summary-2026-10-25.md)). Strikethrough and underlines are now drawn over the glyphs rather than under them.
- **Hidden panes refresh at most once a second.** A pane that is not on screen (another tab, another workspace) publishes its output at most once a second and catches up immediately when it is shown again; detached panes always count as shown. Under the animated agent fixture, a hidden pane publishes 10 frames in 10 s where a shown one publishes 195. A dev server URL printed in a hidden pane still reaches the services list within 1.5 s.
- **Scrolling reuses rows that only moved.** When output scrolls the screen by a line, the rows that only shifted are kept instead of being rebuilt: on a 220x60 pane, laying out a scrolled frame goes from 552 µs to 95 µs and publishing it from 359 µs to 88 µs.
- **Background windows no longer blink the terminal cursor.** While no Paneflow window is active, the cursor stays visible and still, instead of redrawing 1.85 times a second; it resumes blinking when a window becomes active. A focused detached window keeps blinking while the main window is in the background.
- **Fewer wakeups at rest.** An idle terminal session now sleeps until it has something to do instead of waking every 100 ms. The IPC server waits for connections in `poll` on Linux and macOS instead of sleeping 10 ms at a time. The git watcher wakes on its events instead of a 200 ms timer, with the same 300 ms debounce. The background worker's stream follower and frame pump sleep until a frame or a deadline is due and are woken on shutdown: at rest, its threads go from 10.1, 2.0, 0.5, and 0 wakeups a second to 0.72, 0.5, 0.5, and 0 on Linux.
- **The desktop uses at most 2 malloc arenas on Linux** (glibc builds), as the session host already did, unless `MALLOC_ARENA_MAX` is set. A long-running desktop had grown to 126 arenas after 5.8 hours. With 30 workspaces open, the desktop's resident memory is 12 MiB lower than on 0.18.0.
- When the background worker stops while a script follows its agent stream (`agent.follow`), the final `end` frame now gives the reason `the worker is stopping` instead of `the stream was dropped`.

### Fixed

- **Move to space** in a workspace's context menu works again: clicking a space or **New space…** in its submenu closed the whole menu without moving the workspace.
- Session titles listed in the sessions sidebar from the session host no longer carry the spinners and decoration characters of agent CLIs.

## [0.18.0] - 2026-10-24

Paneflow 0.18.0 adds spaces: named contexts, such as work and personal projects, that each hold their own workspaces. The sidebar shows one space at a time, a button beside the space name leads to an agent waiting in another space, and scripts can create and list workspaces by space. A space can set environment variables for every terminal it opens, so it can run Claude Code, Codex, and the GitHub CLI under its own configuration directories, with Paneflow's hooks and status following them. With no space declared, Paneflow behaves as before. The release also adds a Comfortable density setting and cuts the git processes of background workspaces.

### Added

- Comfortable density, a new setting in Settings > Appearance and in the command palette. It is on by default and keeps panes as separate rounded cards with a gutter between them. Turned off, the panes of a workspace and the diff dock join edge to edge with a 1 px divider, and only the outer corners of the grid and of the diff dock stay rounded, at 10 px. The divider keeps a 7 px grab area for resizing. The setting is stored as `comfortable_density` in `paneflow.json`.
- Spaces group workspaces into named contexts, such as work and personal projects. `paneflow.json` takes a `spaces` list of up to 9 entries, each with an `id`, a `name` of at most 32 characters, and an optional `color` (`red`, `green`, `yellow`, `blue`, `magenta`, or `cyan`); hand edits apply without a restart, and an invalid entry is skipped with a warning while the others load. Every workspace belongs to one space, `Default` when it has none, and new workspaces join the active space. The sidebar, `Ctrl+1` to `Ctrl+9` (`Cmd+1` to `Cmd+9` on macOS), and Next workspace only cover the active space, and opening a workspace of another space, for example a folder that is already open there, switches to that space. Each workspace's space and the active space are kept in `session.json` as optional fields, so a previous version still reads the file; a space removed from `paneflow.json` sends its workspaces back to `Default`. With no `spaces` entry, nothing changes.
- Spaces in the interface. Once a space exists, the sidebar header shows the active space's circle and name in place of `Workspaces`; click it for a menu that lists `Default` first, then your spaces, with **New space…** and **Manage spaces**, or use `Cmd+Alt+Left` and `Cmd+Alt+Right` on macOS, `Ctrl+Alt+PageUp` and `Ctrl+Alt+PageDown` on Linux and Windows, both remappable as `previous_space` and `next_space`. The sidebar lists only the active space and swaps its rows without animation, dragging a workspace reorders it among its own space without moving the others, and an empty space says so with the usual Open folder button. **Move to space** in a workspace's context menu, or in the command palette, files the workspace in another space or in a new one, with a toast whose **Show** button switches to that space. The palette gains Switch space, Next space, Previous space, New space, and Move workspace to space, and its workspace picker lists the active space first, then the other workspaces prefixed with their space. **Settings > Spaces** creates, renames, colors, and deletes spaces, up to 9; deleting one moves its workspaces to `Default` after a confirmation. A space's color draws as a gradient that looks the same in every theme. Click a space's circle, or **Upload image**, to give it a picture from a PNG, JPEG, WebP, GIF, BMP, or TIFF file of at most 25 MB and 12,000 pixels a side: Paneflow crops it to a square, keeps a 96 px copy in the `avatars` folder of its home directory, records it as `avatar` on the space's entry, and shows it in place of the color in the sidebar and in Settings.
- Attention across spaces. When an agent in a hidden space needs you, a button beside the space name shows the sidebar status glyph of the most urgent one, an amber bell for input or a pending write approval, a red crossed circle for a program that reported a failure, a blue dot for a finish you have not seen, with the total once it exceeds 1; clicking it goes to the waiting or failed pane, or to the workspace of an unseen finish, its tooltip names the space and what is waiting, and the space menu marks each hidden space the same way; finished agents of a muted workspace are not counted. Once a space exists, each Attention queue entry and each desktop notification for an agent's finish, input request, or unexpected exit names its space, and choosing a queue entry in a hidden space switches to that space and focuses the agent's pane.
- Spaces for scripts. `workspace.list`, `workspace.current`, and each surface of `surface.list` (so `paneflow ls`) carry `space: {id, name}`, or `null` for the default space, and workspace indexes stay global across spaces. `workspace.create` and `workspace.up` take an optional `space`, a name in any case or an id, and otherwise use the active space; an unknown one is refused with `unknown space: <value>` before anything is created. `paneflow new --space <name>` and a top-level `space` key in `paneflow.workspace.toml` pass it through, `paneflow ls --human` gains a SPACE column, and `workspace.select` (`paneflow select`) switches to the space of a hidden workspace. A space organizes work without isolating it: every verb, the MCP bridge with `PANEFLOW_MCP_SCOPE=all`, and `write_pane` still reach the whole instance.
- An environment per space. A space's **Environment** in **Settings > Spaces**, or `env` on a `spaces` entry in `paneflow.json`, sets variables on every terminal opened in that space's workspaces, above `terminal.env` and below agent profiles and a surface's own env; `~` and `$NAME` expand as in agent profiles. Pointing `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, or `GH_CONFIG_DIR` at a separate absolute directory gives the space its own Claude Code, Codex, or GitHub CLI account: Paneflow creates a missing directory before the terminal starts, with a toast when it cannot. Settings refuses invalid, `PANEFLOW_`, protected, loader, and agent session variables, relative config directories, duplicates, and references to unset variables with the reason, flags values whose name contains `KEY`, `TOKEN`, `SECRET`, or `PASSWORD` as stored in plain text, and warns when Paneflow's environment exports a token such as `GITHUB_TOKEN` that would take precedence over the space's accounts. On Windows, variable names reach the terminal upper-cased, and a higher layer wins whatever the case. Open terminals keep the environment they started with, and moving a workspace to a space with another environment says so.
- Agent status in every space's accounts. When a space moves `CLAUDE_CONFIG_DIR` or `CODEX_HOME`, saving it installs Paneflow's hooks and MCP bridge there for each agent already installed, release builds refresh them at launch, once for spaces that share the same Claude Code and Codex directories, and Settings > Spaces shows their state with **Retry**. Paneflow's own processes follow the space too: the pull request badge's `gh`, git, cloning, and tab naming receive the space's git identity, SSH, `gh`, Claude Code, and Codex variables from a fixed allowlist, the sessions sidebar lists the Claude Code conversations of the space's config directory, and forking a conversation reuses the source pane's environment. A workspace of `Default` runs all of them exactly as before.

### Changed

- The sidebar's branch and diff statistics are refreshed every 30 seconds only for the workspace each window shows. Other workspaces refresh when you switch to them, when a commit or a branch switch touches their `.git`, and otherwise at most once every 5 minutes. While no Paneflow window is active, nothing is polled, and the shown workspace refreshes as soon as a window becomes active again. With 30 workspaces open, this brings git from 180 processes a minute down to 24 while a window is active, and to none while every window is in the background and no commit or branch switch happens. Pull request badges and the cleanup of worktrees past the limit also run only while a window is active.
- With two or more panes, the focused pane's border is brighter and the tab labels of the other panes are dimmed. An unfocused pane shows its New tab button and pane actions while you hover it, instead of keeping them hidden.
- The title of a thinking agent in the sidebar and a pane header's Working chip shimmer, stepping on the same 90 ms grid as the spinners. The chip only shimmers on the focused pane, and `reduce_motion` keeps both still.

### Fixed

- The footer of the sidebar actions menu has the same padding above and below.

### Security

- `rustls` moves to 0.23.46 for RUSTSEC-2026-0346, whose client session values printed TLS secrets in their debug output.
- `rustls-webpki` moves to 0.103.16 for RUSTSEC-2026-0382 and `webpki-roots` to 1.0.11 for RUSTSEC-2026-0381: both could accept certificate paths through distrusted emSign intermediates, whose private keys are now public. These crates secure Paneflow's update checks, downloads, and telemetry.

## [0.17.7] - 2026-10-11

Paneflow 0.17.7 makes OSC 7501 the only source of agent turn status and moves the terminal engine to Ghostty `b699ea79`. Any program, agent or not, can report `working`, `blocked`, `done`, or `error`: the pane header shows it, a blocked or failed program enters the Attention queue, and a declared `done` stays until you type in the pane. Paneflow no longer reads agent status off the screen, and six built-in agents are removed. Trackpad scrolling follows the gesture by the pixel, the mouse pointer takes the shape a program asks for, and each character is drawn on its own cell.

### Upgrade notes

- **Agent turn status now needs OSC 7501.** In 0.17.6, Claude Code, Codex, Gemini, OpenCode, Pi, Hermes Agent, and fx got a turn status from hooks or screen rules. From 0.17.7, an agent that does not report its state with OSC 7501 shows no turn status: no working or waiting state in the sidebar, no Attention queue entry, and no notification. Claude Code and Codex hooks stay installed and still resume conversations, name tabs, and report the last result. For such an agent, `paneflow send --submit` reports `no_signal` and `paneflow wait --idle` waits for the output to go quiet instead of returning at the end of the turn. Paneflow offers no replacement: the status comes back once the agent itself emits OSC 7501.
- **Script-visible fields changed.** `activity_source` is now `declared` or `none` (it was `hooks`, `screen`, or `none`) in `paneflow sessions`, Controller events, `paneflow status --json`, and `fleet.list`. `attention_reason` and `menu_prompt_active` are gone. `hooked` is true only after a hook event from a runtime that has a hook installer (Claude Code and Codex), where `fleet.list` rows always said `true`. An outcome is now `completed` or `failed`, optionally `failed:<reason>`; `expired` and `cancelled` are no longer produced. A script that waited for `activity_source` to be `hooks` or `screen` should test for `declared` instead, and one that read `attention_reason` or `menu_prompt_active` should read `status` instead.
- **Sessions that outlive the update end as `Incompatible`.** The session host embeds the terminal engine, and a host started by the previous version cannot serve a desktop built on the new engine. Updating from inside Paneflow stops the host before restarting, so this only happens after an update made outside the app (a system package, Homebrew, or an MSI installed by hand) or when you choose **Keep sessions running** before updating. Each such session ends with `Retry` and `Stop host and restart`; choose `Stop host and restart` to start the new host, or let the sessions finish first.

### Added

- The mouse pointer takes the shape a program requests with OSC 22, such as a hand over a link or a resize arrow over a splitter. The scrollbar and a Ctrl-hovered link keep their own pointer, and a shape Paneflow cannot draw shows the default arrow.
- Trackpad scrolling through the scrollback follows the gesture by the pixel instead of jumping a line at a time. Mouse wheels keep line-by-line scrolling, and so does `reduce_motion`, which also drops an offset already on screen at the next frame. A program that reads the mouse, or an alternate screen that scrolls alternately, always gets whole lines and an unshifted grid.
- Any program can report its own status with OSC 7501, agent or not, and the pane header shows it. For example, a script that runs `printf '\033]7501;state=blocked:kind=permission:app=deploy:msg=QXBwbHk/\033\\'` shows `blocked: permission · Apply?` in the pane header (`msg` is base64), and the Attention queue and the notification name it `deploy`. A program without an agent that reports `blocked` or `error` enters the Attention queue and sends a desktop notification that names the pane, such as `deploy needs input in build` or `cargo failed in build`, at most once every 10 seconds per pane, when `agent_panel.notify_when_agent_waiting` allows it. An `error` entry leaves the queue once you have looked at the pane, while the pane header keeps `error` until you type in it.
- A declared `done` or `error` stays until you type in the pane, while `working`, `blocked`, and `idle` clear when the shell prompt returns or the program exits, as the OSC 7501 spec requires. Text sent by `paneflow send` or `write_pane` does not count as typing.
- A manual `reset` clears the declared status, the progress bar, and the title, like `ESC c` (RIS) does.
- A burst of thousands of status reports in one write loses no transition; past a 256 KiB budget, Paneflow clears every declared status instead of keeping a partial one, and logs a warning.
- Conformance suites such as vttest and esctest can get DECRQCRA checksum replies by setting `terminal.xt_checksum_report` to `true`, with the calculation tuned by `terminal.xt_checksum_extension` (`0` to `31`). Checksums stay off by default, because a program could otherwise read back the whole screen one cell at a time. An `xt_checksum_extension` outside `0` to `31` falls back to `0` with a warning naming the key, and the rest of `paneflow.json` still applies.
- `host.status` reports how much memory each session's terminal holds, under `resources.sessions[].memory`: `resident_bytes`, `virtual_bytes`, `compressed_bytes`, `image_bytes`, and `compression_supported`. Every session is listed: one that has not started, has exited, or does not answer reports `memory: null` with `not_started`, `exited`, or `timeout` in `memory_unavailable`, never 0. All sessions are queried at once under one 500 ms deadline, so a reply with 64 stalled sessions still arrives in under 600 ms. See the work counters section of `AGENTS.md`.

### Changed

- Agent status now comes only from OSC 7501. An agent's sidebar state, Attention queue entry, and notifications follow what it declares: `working` shows as working, `blocked` as waiting, `idle` and `done` as idle, and `error` as errored. Entering `blocked` or `error` sends a needs-input notification, and `done` after a turn sends a finished notification; `idle` sends none. An agent that declares nothing shows no turn status. `paneflow send --submit` and `paneflow wait --idle` follow the declared state.
- A needs-input notification names the pane and its workspace, such as `Claude Code needs input in build (backend)`, or only the one that has a name.
- Reattaching to a session with a long scrollback stores the restored history compressed, so the desktop no longer holds a second uncompressed copy of the host's scrollback. In a 50,000-line test, the restored terminal's resident memory drops from about 35 MB to 1.3 MB. Scrolling into the history or searching it shows the same content as before, and after 2 seconds without activity the history is compressed again in small steps off the UI thread.
- The pinned `libghostty-vt` archive moves from Ghostty `0c2a290d` to `b699ea79`. Character widths follow Unicode 18.0.0 (uucode `9d555245`), up from Unicode 17.0.0.

### Fixed

- On Windows, enlarging a pane no longer pulls lines back out of the scrollback, so the next output from ConPTY lands on the row it was meant for instead of being shifted.
- Each character is drawn on its own cell. A narrow no-break space drawn from a fallback font, such as the thousands separator in a French `dir` listing, no longer pulls the following digits onto it, and text after an emoji or a CJK character no longer overlaps it.
- A full-screen program that redraws with synchronized output (DEC mode 2026) shows exactly the frame it finished, never a half-drawn one, even when it ends one redraw and starts the next in the same write. A program that never ends its redraw still releases the screen after 150 ms. Scrolling or selecting during a redraw shows live content without replacing the finished frame, which comes back until the redraw ends.
- Narrowing a pane whose last column holds the left half of an emoji or a CJK character no longer leaves that half behind, which could write past the row and crash the terminal.
- After a resize, the cursor and the cursor a program saved keep their position and their pending line wrap, so the next character lands where the program expects, even after several widenings in a row.
- Moving the cursor left with reverse wrap no longer jumps it to another row when the scroll region starts below the cursor.
- Double-clicking either half of a wide character selects the whole word, a word selection no longer runs past a hard line break, and a triple-click on blank cells between two prompt marks no longer pulls in the neighboring prompt.
- A character above U+00FF prints as itself in the DEC Special Graphics and British character sets, and a single shift (`SS2`, `SS3`) maps exactly one printed character.
- CAN and SUB cancel an OSC in progress, so `ESC ] 2 ; title` followed by CAN no longer changes the title, and OSC indexes such as `OSC 4 ; 1_0` are rejected instead of being read as `10`.
- `ESC c` (RIS) restores your theme's 256-color palette after a program changed it with OSC 4.
- The ANSI form of DECRQM (`CSI 4 $ p`) is answered, and a query for a mode above 32767 is answered for that mode instead of aliasing a lower one.
- Erasing a whole line clears the kitty graphics placeholder mark of that row.
- A follower of `paneflow sessions --follow` or the Controller API receives each session's title with its events, so reconnecting after a worker restart no longer replays a row whose only change was its title.
- On Windows, an agent started in a pane is recognized even when it prints nothing right after it starts; Paneflow looks at the pane again once its process list covers the launch.

### Removed

- Paneflow no longer reads agent status off the screen. The built-in `screen.toml` rules, local overrides in `~/.paneflow/runtimes/`, the signed screen rule catalog and its download from GitHub Releases, `paneflow agent capture`, and `paneflow agent explain` are removed. The `menu_attention_detection` and `agents.remote_screen_catalog` settings are ignored, and `~/.paneflow/cache/screen-catalog/` can be deleted.
- The terminal bell no longer puts an agent in the Attention queue, and `attention_reason` is gone from `status --json`. Pressing Escape in an agent pane no longer settles its turn on Paneflow's side.
- Six built-in agents are gone: Antigravity, CodeBuddy, Cursor Agent, DeepSeek Harness, Kiro, and Qoder. Their launcher buttons, their PATH shims (`agy`, `codebuddy`, `cursor-agent`, `dsh`, `kiro-cli`, `qodercli`), their rows in Settings, and the Kiro conversations in the session sidebar are removed. A leftover `*_button_visible` key for one of them is ignored, and an `agent_profiles` entry based on one of them is skipped with a warning.

## [0.17.6] - 2026-10-06

Paneflow 0.17.6 reworks how it works with coding agents. A conversation that was running when its session host went away, after a reboot or a forced stop, reopens in its pane on the next launch. Agent status comes from declared, testable screen rules and from the hooks each runtime really provides, so a pane no longer reads as idle while its agent waits on a menu. Agents can message each other through the MCP bridge once you allow the pair, and Claude Code agent teams open their teammates in Paneflow panes on Linux and macOS. The release also cuts idle and thinking costs: with an agent thinking, the desktop used 2.79% of a core instead of 25.04% in v0.17.5 on the same Linux machine.

### Upgrade notes

- **Conversations reopen after the host is lost.** With the new `agents.restore_conversations` key at its default `true`, a restored pane whose session did not survive types the agent's resume command into a fresh shell, for example `claude --resume <id>`. Set `"agents": {"restore_conversations": false}` to only reopen the shell. Conversations are recorded from now on, so a `session.json` written by 0.17.5 has none to reopen.
- **Paneflow now downloads signed screen rules.** The session host fetches a minisign-signed rule catalog from the Paneflow GitHub releases one minute after it starts, then daily, and within the hour when GitHub cannot be reached. A catalog applies only when its signature verifies against the key built into Paneflow and its version is newer than the cached one; it is cached in `~/.paneflow/cache/screen-catalog/`. Set `"agents": {"remote_screen_catalog": false}` to keep the built-in rules only.
- **Menu attention follows each agent's rules.** A menu on screen used to raise attention in any pane. It now does so only for agents with screen rules: Claude Code, Codex, Gemini, OpenCode, Pi, Hermes Agent, and fx. A plain shell running `npm init` no longer lights the pane, and neither do other agents' menus. A local `~/.paneflow/runtimes/<slug>/screen.toml` can add rules for another runtime.
- **`paneflow send` refuses to type into a waiting agent.** When the target agent waits for a decision, or no longer runs in the foreground, `send` writes nothing and exits 3 with a message naming the reason. `--force` writes anyway and is logged.
- **`paneflow send --submit` reports what happened.** A start is confirmed only by an agent state transition, within 5 s instead of 3 s. The reply carries `delivered`, `started` (`true`, `false`, or `null`), `reason` (`state_transition`, `no_state_transition`, or `no_signal`), and `state`. `reason` replaces `start_reason` and its values `hook_state_changed`, `output_generation_changed`, and `no_hook_state_or_output_confirmation`. An unconfirmed start prints the JSON report and exits 1, where it used to raise an error with no JSON.
- **Writes from a pane stay in its workspace.** `paneflow send`, `paneflow key`, and the `send` steps of `paneflow flow run` started inside a pane refuse a target in another workspace. Pass `--scope all`, which needs `PANEFLOW_IPC_ORCHESTRATION=1`, to cross workspaces. Scripts started outside any pane keep the whole instance.
- **The session host gates headless clients.** A client that is not the Paneflow window, such as the CLI with no window open, the MCP bridge, or a socket script, needs `PANEFLOW_IPC_SCRIPTING=1` for host `session.input`, and `PANEFLOW_IPC_ORCHESTRATION=1` for a `session.create` that carries a command, prompt, shell, arguments, or environment. `"ai_unrestricted": true` grants both.
- **`paneflow mcp install --force-dev` is now `--force`.** `--force-dev` fails with exit 2. A debug build no longer needs a flag for a fresh install. When an existing hook or MCP entry belongs to another Paneflow home that is still installed, `paneflow mcp install`, `paneflow integrations install <runtime>`, and the Settings install buttons refuse and name both homes; `--force` on the CLI takes the entry over. Entries of a removed home are taken over silently.
- **Agent status fields.** Host replies no longer contain `state: "unknown"`, `reason`, or `reduced_by`; `paneflow status` prints `no state` instead of `unknown`. `output_generation` is the real counter or absent, where it was always `0`, and `hooked` is true only for Claude Code and Codex in their current launch. A new `state_seq` counts state transitions.
- **Hook integrations match what each runtime provides.** CodeBuddy, Cursor Agent, Grok, Hermes Agent, Muse Code, OpenCode, Qoder, and Gemini no longer count as hook-driven; their status comes from their screen or their output. A hook that names no tool now takes the pane's detected agent instead of defaulting to Claude Code, and is refused when the pane has none.
- **Inactive windows.** A terminal in a Paneflow window that is not the active window now counts as unfocused: its cursor is hidden, programs using focus reporting receive focus-out, and OSC 52 clipboard writes from it are dropped until you return to the window.
- **The MCP bridge can write, with your approval.** Agents that already have the bridge registered see a fourth tool, `write_pane`, without reinstalling. Nothing is written until you allow that pair of agents in Paneflow.

### Added

- **Conversation restore.** A pane records the agent conversation it runs from the agent's `SessionStart` hook, and forgets it when the agent ends or the pane returns to its shell prompt. When the pane's session is missing, lost, replaced, or exited with an error on the next launch, Paneflow opens a shell in the recorded folder (your home folder when it is gone), waits for 300 ms of quiet output (5 s at most), clears the line, and types the resume command. Panes resume in order, at least 250 ms apart. Claude Code resumes with `claude --resume <id>`, Codex with `codex -c check_for_update_on_startup=false resume <id>`, and fx with `fx --continue`. A banner at the top of the pane reports what could not resume:
  - `Conversation already resumed in pane N of <workspace>` when the same conversation was restored in several panes; only the first resumes.
  - `Input was typed before the conversation could be resumed`, with `Resume conversation`.
  - `Folder not found: <path>`.
  - `Resume failed: <reason>` when the agent prints its "no conversation found" message or exits with an error within 15 s, with `New session`.
  - `Several fx panes share this folder, so none resumed on its own`, with `Resume conversation`.
- **Fork conversation.** `Fork conversation` in the pane context menu and the command palette opens a branch of the current Claude Code or Codex conversation in a split to the right (`claude --resume <id> --fork-session`, `codex fork <id>`). New bindable actions with no default shortcut: `fork_conversation`, `accept_conversation_notice`, and `dismiss_conversation_notice`.
- **`agents.claude_preassign_session_id`** (default `false`). When on, the Claude Code shim starts a fresh interactive `claude` with `--session-id <uuid>`, so the pane knows its conversation before the first hook.
- **Agent-to-agent messages.** The MCP bridge's new `write_pane` tool takes `target`, `text` (16 KiB at most), and `submit`. The first write from one agent to another shows `<source> wants to write into this pane` in the target pane, in the Attention Queue (`A` allows, `D` denies), and in the command palette, with `Allow for this agent session` and `Deny`. An approval lasts until either agent exits or relaunches, an unanswered request expires after 120 s, and writes are limited to a burst of 3 then 1 per second per pair. The text is relayed as a paste, stripped of control characters, and prefixed with `[Paneflow: message from <name>, surface <N>]`. An agent cannot write into its own pane or into an agent waiting for a decision. New host methods `pane.write`, `approval.follow`, and `approval.decide`; only the Paneflow window can follow or decide approvals.
- **Claude Code agent teams in panes (Linux and macOS).** The launcher's new `Claude Code (team)` entry runs `claude --teammate-mode tmux` with agent teams enabled. Each teammate opens in its own Paneflow pane, named by the team and closed when the team ends it, through a tmux shim at `~/.paneflow/bin/tmux-compat/tmux` that only that agent sees. A team holds at most 64 panes, closing the lead's pane releases its teammates as ordinary panes, and the team cannot close the lead. New IPC method `tmux.compat`.
- **Screen rules.** Each agent's working, idle, and blocked states come from `runtimes/<slug>/screen.toml` rules with a priority, a screen region, and regular expressions. A local `~/.paneflow/runtimes/<slug>/screen.toml` replaces, disables, or adds rules by id and applies within a second; an invalid file keeps the previous rules. A source holds at most 256 rules and 64 patterns per condition. OpenCode, Pi, and Hermes Agent now report working, idle, and blocked from their screens, and Gemini's API key entry box reads as blocked.
- **`paneflow agent capture <target> --state working|idle|blocked [--out DIR]`** saves the agent's screen, by default under `~/.paneflow/cache/captures/<slug>/`, and **`paneflow agent explain <target> [--json]`** shows every rule that applies to the pane, which one won, and where each came from.
- **fx (Linux and macOS).** fx is a new agent runtime, recognized only when its pane title starts with `fx v`, with a launcher button (`fx_button_visible`), screen rules, a bell that raises attention, and an MCP entry in `~/.fx/mcp.json`.
- **Conductor skill.** `paneflow integrations install claude-code`, and Install hooks in Settings > Agents, also install the `paneflow-conductor` skill in `~/.claude/skills/` (or under `CLAUDE_CONFIG_DIR`). A copy you edited is kept, and removing the integration deletes it only when unmodified.
- **The terminal bell raises attention** for agents without full hooks, at most once every 2 s. Your next keystroke clears it.
- **A failed agent turn raises attention.** A Claude Code `StopFailure` hook now marks the pane with `failed:<error>` and a needs-input notification, where the pane quietly went idle.
- **`paneflow wait --idle` follows an agent's turn** for agents with hooks or screen rules: it returns on idle, attention, or blocked, at once when the agent already waits, and no longer needs a window.
- **macOS microphone access.** Programs in a pane, such as voice input in a coding agent, can use the microphone after macOS asks: "Programs you run in PaneFlow, such as voice input in coding agents, may use the microphone." (#104)

### Changed

- **The insert-path picker searches anywhere, not only the working directory.** A query also fuzzy-matches your home folder, the folders that hold your recent workspaces (a workspace in `C:\dev\app` brings in all of `C:\dev`), and Paneflow's worktrees, with matches from the working directory ranked first. Typing a folder then a fragment, such as `~/Downloads/shot`, searches everything below that folder. Recent paths come back from any folder, and hidden files such as `.env` or `~/.zshrc` are found by name. Hidden folders, `.git`, `node_modules`, `AppData` on Windows, and `Library` on macOS are not searched inside unless you type their path. The index is released from memory 10 minutes after the last use and cached in `~/.paneflow/cache/path-index.bin`; a folder indexed more than 10 minutes ago is walked again in the background. On a million paths, a keystroke takes 12 to 24 ms instead of 200 to 280 ms, and the index holds them in 31 MB instead of 208 MB.
- **The `Updated to Paneflow` toast is a standard toast.** It drops its framed card, shadow, and close button for a `View release notes` action, and closes on its own after about 6 seconds.
- **Agent detection comes from the session host.** The tab badge and sidebar rows follow the agent the host observes in the pane's foreground, so agents without hooks, such as Amp, show as soon as they start, and a Codex pane has one sidebar row.
- **Settings agent lists show your platform's agents.** On Windows, Settings > Agents and the profile agent picker list Claude Code, Codex, Amp, Gemini, and GitHub Copilot.
- **Codex resumes and forks skip its update check** (`-c check_for_update_on_startup=false`), so an available Codex update no longer stalls a restore.
- **Codex's "Hooks need review" and "Update available" menus read as blocked**, so `paneflow send` no longer types into them.
- **`paneflow mcp install` lists agents in launcher order**: Claude Code, Codex, OpenCode, Gemini.
- **Symlinked agent config files are edited through the link** by the integration and MCP installers, where they were refused.
- **Lower idle and thinking cost.** Measured on Linux against v0.17.5 with an agent thinking: desktop CPU 25.04% to 2.79% of a core, GPU 39% to 12%.
  - Thinking spinners step on one shared clock, about 11 times a second, instead of redrawing the window at the display rate, and the cursor blink moves from 530 to 540 ms to land on the same steps.
  - A window that is not active no longer redraws for the cursor blink.
  - The session host lists processes once per 500 ms for all sessions instead of once per session, and reuses the foreground observation while it is unchanged.
  - Agent snapshots are sent and applied only when they change, and IPC requests wake the app instead of a 50 ms poll.
  - A sidebar diff-stat probe runs 3 git processes instead of 5, and the git watcher no longer reacts to its own probes.
  - Agent hooks no longer queue behind each other's disk writes: with a 100 ms write latency, the slowest 5% of a 200-hook burst went from 20.9 s to 222 ms.
- **On Linux and macOS, startup after a crash no longer waits about 140 ms** on the stale IPC socket.

### Fixed

- **Quit no longer hangs on a recycled process id.** When a process started in a pane exited and the system gave its id to another program, every stop ran to its deadline and quit reported a pending stop without closing. Fixed on Linux, macOS, and Windows; the program now holding the id is never signaled.
- **Windows: `Ctrl+C` interrupts programs in a pane again** when the session host was started with `Ctrl+C` ignored.
- **A pane keeps the name it was created with** when its program sets a terminal title, so it can still be targeted by that name.
- **A shell left by an exited agent no longer runs that agent's screen rules**, so a menu in the shell no longer raises attention.
- **Codex's memory consolidation session no longer replaces the conversation** recorded for a pane.
- **The agent shim no longer skips a folder** that holds a stray `paneflow-ai-hook` beside the real agent CLI, which made the agent fail to start with exit 127.
- **A prompt submitted before the agent was first detected keeps its turn.**
- **Background integration refreshes use the home they belong to**, so an isolated `PANEFLOW_HOME` no longer refreshes integrations against another home.
- **A pane whose shell exits while a child process still runs** reports Unverified instead of briefly showing Exited.
- The legacy state migration says it copied its files, which it always did.

### Security

- Agents can write into another pane only after a human allows that pair in the Paneflow window; no CLI verb, MCP tool, or script can grant the approval.
- The session host refuses input and command-launching session creation from clients other than the window unless scripting or orchestration is enabled, and logs each accepted control-client write without its content.
- Remote screen rules apply only with a valid minisign signature from the key built into Paneflow.

## [0.17.5] - 2026-10-01

Paneflow 0.17.5 comes out of a full audit of the app. Edits in the code editor are no longer lost when you close a tab or quit, removing a worktree no longer deletes uncommitted files that `git status` hid, and the git commands Paneflow runs in the background no longer execute a repository's hooks, filters, or fsmonitor. The terminal and its session host now agree on the theme and on Reset and Clear, the MCP bridge works with Claude Code again, and the IPC and CLI answer with precise errors instead of acting on the wrong pane. The release also adds an insert-path picker, image paste for agents, and an Interface style setting that brings transparency to Linux.

### Upgrade notes

- **Program notifications follow your notification setting.** A desktop notification sent by a program with OSC 9 or OSC 777 used to show whenever its pane was hidden, whatever your settings. It now follows Settings > General > Native OS notifications (`agent_panel.notify_when_agent_waiting`), which is off by default, and a pane sends at most 3 per minute. Turn that toggle on, or set `"agent_panel": {"notify_when_agent_waiting": "PrimaryScreen"}`, to keep build and program notifications.
- **macOS: the sidebar is opaque by default.** `macos_chrome_material` now defaults to `false`, to match the default `Themed` interface style. Pick `Blended` in Settings > Appearance > Interface style, or set `"macos_chrome_material": true`, to bring the native Sidebar material back.
- **macOS: Next Workspace moves to `Ctrl+Tab`.** Its default was `Cmd+Tab`, which the app switcher always took, so it never worked. `Ctrl+Tab` no longer reaches programs in the terminal on macOS; remap `next_workspace` if you need it there. On every platform, `Cmd/Ctrl+1` to `9` and Next Workspace now follow the sidebar order, which groups checkouts of the same repository, instead of creation order.
- **`Ctrl+Shift+I` (`Cmd+Shift+I` on macOS) opens the new path picker** in a terminal pane and no longer reaches the program. Remove or remap `insert_path` if a program you run uses that key.
- **Pasting an image pastes a file path.** With only an image on the clipboard, Paste used to send `Ctrl+V` (0x16) to the program. Paneflow now saves the image and pastes its path, which Claude Code and Codex attach as an image, including Claude Code on Windows, where `Ctrl+V` attached nothing.
- **A multi-line paste into a program without bracketed paste asks first.** Each line would run as soon as it arrived, so Paneflow now asks `Paste N lines?` with `Paste` and `Cancel`. One line with no trailing newline, or a paste into a program that enables bracketed paste, never prompts.
- **IPC and CLI scripts:**
  - `workspace.close` and `workspace.select` require `index`. `workspace.close` without it used to close the active workspace.
  - A parameter of the wrong type is refused with JSON-RPC `-32602` instead of falling back to a default. A `"surface_id": "42"` string used to send text to the active pane.
  - Errors carry specific codes instead of `-32603`: `-32602` invalid parameters, `-32005` confirmation required in Paneflow (unsaved files or busy agents on close), `-32002` timeout, `-32003` the pane runtime is gone or refused the input, `-32000` busy, `-32800` search superseded. `surface.send_text` and `surface.send_keystroke` now fail with `-32003` when the pane did not take the input, where they answered `{"sent": true}` and lost the text, and `surface.read` and `surface.search` fail instead of returning empty results.
  - `workspace.create` with a layout and `workspace.restore_layout` require `PANEFLOW_IPC_ORCHESTRATION=1` or `PANEFLOW_IPC_SCRIPTING=1` when the layout carries a command, a prompt, an environment, a session, or scrollback.
  - `surface.split` refuses a `cwd` outside the worktree bound to the tab, and `managed_worktree` opens the pane in the tab bound to that worktree.
  - The `ai.*` methods are gone from the app socket (`-32601`). Agent status comes from the `paneflow-ai-hook` reporter that `paneflow integrations install <runtime>` sets up; `events.subscribe` still delivers `ai.*` events.
  - `workspace.current` no longer includes surface scrollback, and `PANEFLOW_ALLOW_MULTIPLE` only takes effect with the exact value `1`.
- **MCP bridge:**
  - Reads are scoped to the workspace of the session the agent runs in, through `PANEFLOW_SESSION_ID`. An agent started outside a Paneflow pane now gets every read refused; launch it from a pane, or set `PANEFLOW_MCP_SCOPE=all` to read the whole instance on purpose.
  - If you set `CLAUDE_CONFIG_DIR` or `OPENCODE_CONFIG_DIR`, run `paneflow mcp install` again: the entry now goes to `$CLAUDE_CONFIG_DIR/.claude.json` and `$OPENCODE_CONFIG_DIR/opencode.json[c]`. The old entry in `~/.claude.json` or `$OPENCODE_CONFIG_DIR/opencode/` stays where it was until you remove it.
  - A relative `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, or `OPENCODE_CONFIG_DIR` is ignored with a warning, and the default location is used.
  - Codex started in a pane runs with `--no-daemon`, so its hooks and the bridge see that pane instead of the first pane that started the shared daemon.
- **Files Paneflow writes:**
  - A read-only `paneflow.json`, for example a link into the Nix store, is no longer replaced: each change shows `Could not save setting: <key>`.
  - Symlinked `paneflow.json`, `session.json`, `window-state.json`, and agent configs stay symlinks, and a dangling link fails the write instead of being replaced by a file.
  - On Linux and macOS, `~/.paneflow` is tightened to `0700` at launch. A home chosen with `PANEFLOW_HOME` keeps its mode.
  - `PANEFLOW_HOOK_LOG` must be an absolute path; a relative one logs nothing.
- **IPC socket path.** On macOS, an exported `XDG_RUNTIME_DIR` is now ignored and the socket lives at `$TMPDIR/paneflow/paneflow.sock`. On Linux, an `XDG_RUNTIME_DIR` that is not a writable directory is skipped for `$TMPDIR`, where Paneflow used to refuse to serve IPC at all. Scripts should read `PANEFLOW_SOCKET_PATH`, which every pane exports, rather than hard-code a path.
- **Terminal environment.** `terminal.env` can no longer set `ZDOTDIR` or `PANEFLOW_ORIG_ZDOTDIR`; each ignored key is logged once. `LANG=en_US.UTF-8` is injected only when `LANG`, `LC_ALL`, and `LC_CTYPE` are all unset.
- **Sessions kept running through the update stay on the previous session host** until they stop. On those, theme changes do not reach the host, and Clear scroll history and Reset terminal show a toast when the host cannot apply them. Stopping those sessions, or quitting with Stop everything, moves the next launch to the new host.

### Added

- **Insert-path picker.** `Ctrl+Shift+I` (`Cmd+Shift+I` on macOS), or `Insert path` in the command palette, opens a 420 px picker at the terminal cursor. An empty query lists up to 5 recent paths, then the working directory with folders first and hidden files left out. A query fuzzy-matches a background index of the working directory that follows `.gitignore`, and a query with a separator or `~` browses that folder. `Tab` completes, `Enter` or a click inserts the path relative to the working directory when it is inside it, absolute otherwise, quoted for the pane's shell, and `Esc` closes. Recent paths live in `~/.paneflow/path-history.json`, 50 at most. In a `wsl.exe` pane on Windows, the picker browses `/mnt/<drive>` and the distribution, and inserts Linux paths.
- **Image paste for agents.** Pasting an image-only clipboard (`Ctrl+Shift+V`, `Ctrl+V` on Linux and Windows, `Cmd+V` on macOS) saves the image under `~/.paneflow/cache/clipboard-images/` and pastes its path. PNG, JPEG, GIF, and WebP are kept as is, BMP and TIFF are converted to PNG, and images older than 7 days are removed at the next image paste. A `wsl.exe` pane receives the `/mnt/c/...` form.
- **Interface style.** Settings > Appearance, under the theme preset, and `Interface style` in the command palette. `Themed` paints the app in solid theme colors. `Blended` turns on every window material: Mica behind the sidebar and the terminal on Windows, the native Sidebar material on macOS, and on Linux a theme veil behind the sidebar and the title bar with a denser one behind the terminal. When the individual switches disagree, the setting reads `Custom`.
- **Linux transparency.** New `linux_chrome_material` and `linux_terminal_material` keys, also in Settings > Appearance > Linux > Sidebar transparency and Settings > Terminal > Window > Terminal transparency. The window turns transparent on Wayland and X11; the sidebar veil is 72% opaque on dark themes and 62% on light ones, and the terminal card is a 35% shade. Paneflow requests no blur: your compositor provides it, for example Blur my Shell on GNOME.
- **`terminal.osc52_clipboard`.** `copy` (default) lets the focused terminal write the clipboard with OSC 52, as before; `off` refuses every OSC 52 write. OSC 52 reads stay denied.
- **Undo close reattaches the session.** A pane or tab closed without a dialog keeps its session for 5 seconds, and `Cmd/Ctrl+Shift+T` within that time brings back the same process with its screen, styles, links, and cursor. Later, it opens a fresh shell in the same folder, as before. The `Tab closed` toast now stays 5 seconds.
- **Unsaved-changes dialog.** Closing a tab or a workspace, quitting, or restarting to update with modified files in the code editor asks `Save changes before ...?` with `Cancel`, `Don't Save`, and `Save`. A file that fails to save stays open and nothing is closed.
- **MCP:** `resources/templates/list` and paging on `pane://surface/{surface_id}/content{?lines,offset}` (`lines` 1 to 4000, default 200).
- **CLI:** `paneflow help` prints the help and exits 0 (it was an unknown-verb error), `paneflow --help` lists every verb, and `paneflow mcp install --force-dev` is required to point agents at a debug build.

### Changed

- **Toasts** lose the check icon on success (errors keep their alert glyph), become a 20 px squircle with 16 by 12 px padding, and show an arrow cursor instead of the terminal I-beam. At most 5 wait in the queue, and a repeat of the last one is dropped.
- **Hover and selection tints** of sidebar rows, menus, Settings navigation, and title bar controls derive from the theme text color, 10% on hover and 16% when active, instead of fixed white or gray. The active pane tab uses the same tint instead of a solid fill.
- **Multi-agent actions cover every tab.** Broadcast, jump to the next waiting agent (`Cmd/Ctrl+Shift+J`), the attention queue (`Cmd/Ctrl+Shift+U`), and fleet search (`Alt+F`) reach panes in inactive tabs and panes hidden by a zoom. Switching tabs no longer removes panes from their broadcast group.
- **Focus returns where it was** after the attention queue, fleet search, the broadcast picker, the close and quit dialogs, the unsaved-changes dialog, and the pane palette.
- **Swap mode** (`Cmd/Ctrl+Shift+S`) marks the source pane with `Swap: pick a direction, Esc cancels`, stays in its own window, and ends when the source pane closes.
- **Accessibility:** toggles, selects, filter fields, window controls, text fields, and pane header buttons expose roles and names, and show their label as a tooltip. Selects open from the keyboard. An agent error in a pane header shows an alert icon instead of a red dot. Reduce motion now also stops toast, progress, and spinner animations. The `Install MCP bridge` button meets 4.5:1 contrast on every built-in theme.
- **Updates** no longer fail when a download takes longer than 30 seconds: a download now stops only after 60 seconds without data or 15 minutes in total.
- **Reset terminal** (`Cmd/Ctrl+Shift+R`) resets the emulator and the session host instead of typing `ESC c` into the program. **Clear scroll history** (`Cmd/Ctrl+Shift+K`, `Cmd+K` on macOS) also clears the host, so the history no longer comes back after a reattach, a restart, or in the saved final output, and on the alternate screen it keeps the full-screen program's display.
- **Programs that ask for colors get the Paneflow theme.** OSC 10, 11, and 4 queries, the dark or light report (`CSI ?996n`, mode 2031), and the window and cell size in pixels now use the real theme and cell size instead of the engine defaults and 8 by 16 px cells.
- **Settings > Shortcuts** lists every key bound to an action, `Ctrl+-` and `⌘-` read correctly, and Escape with the theme menu open closes only that menu.
- `paneflow wait --pattern` matches a second occurrence of a line it already saw, fails when it cannot read the starting screen, and `paneflow wait --idle` exits 1 when the pane closes.
- Open in editor skips terminal editors named by `$VISUAL` or `$EDITOR`, such as vim or nvim, which used to start without a terminal.
- Package metadata (AppStream, `.desktop`, Debian) describes Paneflow as a native terminal multiplexer for coding agents.

### Fixed

- **Code editor:** `Ctrl+S` under the "changed on disk" banner no longer overwrites the other version, and `Keep mine` overrides only the version the banner showed. A write that lands while saving becomes a conflict instead of being overwritten. Reloading a file that turned binary, non-UTF-8, or larger than 10 MiB shows that state instead of "deleted", and saving a symlinked file keeps the link. On Linux, a program merely opening the file, Paneflow included, no longer triggers a reload.
- **Hunk revert** in the Changes tab leaves line endings outside the hunk alone, refuses when the file changed on disk, and refuses symlinks and read-only files instead of replacing them.
- **Worktrees:** `Remove worktree` in the tab menu always confirms, and rechecks running sessions before deleting. The clean check now sees untracked files hidden by `status.showUntrackedFiles=no` and modified submodules set to `ignore=all`, which used to be deleted without a snapshot. A kept worktree shows why in a toast, and so does a `.worktreeinclude` entry that cannot be copied. `paneflow up` setup commands are no longer killed by a long error output, and print their last error lines on timeout.
- **Git state:** a background check no longer takes `index.lock`, so an agent's `git commit` no longer fails on it. A `cd` into another repository no longer paints that repository's branch on the workspace, a failed check keeps the previous diff stats instead of showing 0, a branch named like a tag no longer reads `heads/<name>`, and reftable repositories no longer show `.invalid`. A failed pull request check retries after 10 minutes instead of at the next launch.
- **Terminal:**
  - A burst of bells or notifications no longer marks a running pane as exited.
  - Mouse reports land on the right cell with fractional cell sizes, and the 1015 and 1016 mouse modes are supported.
  - Ctrl or Cmd link hover works while scrolled back.
  - Dragging from a link selects text instead of opening it.
  - A selection over 400 KB keeps the selection and says it was not copied.
  - IME preedit text is visible, and the glyph under a block cursor stays readable on light themes.
  - The shell integration reports working directories with spaces, `%`, `#`, or non-ASCII names correctly, including under macOS `/bin/bash`, and ignores directories reported by a remote host over SSH.
  - A missing or non-executable `default_shell` falls back to the platform shell with a toast, and `default_shell` accepts `~/`.
  - Restoring many panes at once no longer lets a shell read a half-written integration script.
  - On Windows, files dropped or pasted into a `wsl.exe` pane are quoted for the Linux shell, so their backslashes survive.
- **Text fields:** the IME candidate window follows the caret in multi-line fields, a click lands on the right character in fields away from the window edge, the terminal search field keeps the terminal shortcuts and copies and pastes into itself, and Markdown search is a real text field with a cursor, paste, and IME.
- **Responsiveness:**
  - Reading and searching a pane's scrollback no longer runs on the render thread, so `paneflow wait` no longer stalls the window.
  - Session restore no longer blocks on a missing or unresponsive folder, such as a stuck network mount: a vanished workspace folder opens in the launch folder with a toast.
  - Links, help, and release pages open off the render thread and say so when no browser could be started.
  - On Linux and macOS, a background job started by your shell profile no longer makes Paneflow lose the `PATH` it imports from your login shell.
- **IPC and CLI:** a request reported as timed out no longer runs afterwards, a multi-line prompt from a workspace template or `workspace.up` arrives as one paste instead of submitting each line, and `paneflow flow` units with their own worktree run in that worktree instead of the first unit's checkout. The CLI gives up on an unreachable Paneflow after 10 seconds, and `paneflow search --human` prints real line numbers.
- **Panes:** a service chip no longer labels a port with the framework printed for another one, a pane is named after the program in the foreground of its terminal rather than a background helper, and on macOS listening ports are found past the first 1024 file descriptors.
- **MCP bridge:** `list_panes`, `read_pane`, and `search_pane` work from Claude Code again; every call failed on the `_meta` field Claude Code sends. Reads follow a tab moved to another workspace, and a terminal stacked behind another in its pane can be read.
- **Agent integrations:**
  - Updating the Codex MCP entry keeps your `env`, timeouts, tool lists, and `enabled = false`.
  - Codex hooks work under a Windows profile with a space in its name.
  - Gemini's `settings.json` with comments is edited in place, and a user `enabled: false` in opencode is kept.
  - Two Paneflow helper folders on `PATH` no longer make the agent shim loop, and helper folders of past versions are removed at startup.
  - An agent waiting for input lights its pane's attention marker even without a message, agent rows follow a tab dragged to another workspace, and two agents of the same tool keep separate rows.
  - The Sessions sidebar keeps a Claude or Pi session whose log has a line cut in the middle of a character.
- **Workspaces and tabs:** undo close pane restores into the workspace and tab it came from, a rename no longer lands on another tab after a close, the close button of a modified file tab ignores a double click, hiding the sidebar during a rename keeps the typed name, and toggling the sidebar while Settings is open closes Settings first.
- **Settings:** fast changes, such as clicking a stepper, no longer snap back, and a value the schema rejects says so instead of doing nothing. `Reset all to defaults` first saves `paneflow.json.before-reset`, and recording a shortcut while filtering binds the action you picked. An invalid `paneflow.json` being edited no longer resets the theme, config errors are now logged on macOS and Windows, and the JSON schema accepts the `path` and `session` surface keys Paneflow writes.
- **Updates:** on a macOS or Windows install Paneflow cannot classify, Update opens the release page instead of failing on the Linux tarball.
- **macOS menus** bring the Paneflow window forward and act on it when it is minimized or another window is in front, Quit works with no window open, and `Window > Next Workspace` follows the sidebar order.
- **Files:** a FIFO in place of `paneflow.json`, `session.json`, or an open file no longer hangs Paneflow, including at startup.
- Telemetry toasts are in English.

### Security

- Background git commands no longer run a repository's fsmonitor, hooks, external diff, textconv, or filter drivers declared in its own config, so opening an untrusted repository no longer executes its code. Filters from your global or system config, such as Git LFS, still apply.
- `.worktreeinclude` copies recreate symlinks as links and never follow them, so a `.env` linked to a secret outside the repository is no longer copied into a new worktree.
- Update downloads follow at most 5 redirects, each over HTTPS to a GitHub host, and the release page link is validated.
- A dev server URL in a service chip is used only when it is a real loopback address on the detected port.
- An MCP bridge in a session with no workspace reaches only its own pane, where it could read every other such session.
- Kitty graphics PNGs are capped at 8192 px per side before decoding. A long image such as 16384 by 1024 px, accepted before, is now refused.
- Every authorized write into a pane through IPC is logged at info level under `paneflow::ipc::write`, with the method, pane, caller, length, and authorization, never the text. Only `ai_unrestricted` writes were logged before, under `paneflow::ipc::unrestricted`.

## [0.17.4] - 2026-09-27

A patch that removes the limit of 20 open workspaces. A new workspace past the
twentieth no longer does nothing, and a session with more than 20 workspaces
restores all of them.

### Changed

- The number of open workspaces is no longer capped at 20. Before, a new
  workspace past the twentieth did nothing, whether from the sidebar button,
  the title bar `Files > New Workspace`, `Window > New Workspace` on macOS,
  the shortcut, a folder drop, a repository clone or the CLI, and a session
  with more workspaces restored only the first 20. A version up to 0.17.3
  still restores only the first 20 of such a session, and its next save drops
  the rest.

## [0.17.3] - 2026-09-27

A patch for the update and quit controls. The update pill says what a click
does and spins while Paneflow restarts into the update, and the quit dialog
reports stop and save problems in plain words with the raw errors behind
`Show details`. Quitting no longer stops on a save error for a terminal
restored from a pre-0.17 session.

### Changed

- The quit dialog that reports a stop or save problem now says what happened
  in plain words, with session counts instead of raw host errors, session IDs,
  and file paths. Those move to a collapsed `Show details` section, one error
  per line, ready for a bug report. When only saving failed, it reads
  `Unable to save session state` under `All sessions stopped.`, and its
  override button is `Quit anyway`, or `Quit without updating` during an
  update.
- The update controls say what a click does. The title bar pill reads
  `Restart to update` instead of `Restart Paneflow`, and its failure states
  read `Retry update` and `Retry update check` with an alert glyph. It acts on
  click release rather than on press, so dragging off it cancels. Every state
  takes the text of the Quit dialog's buttons, 12 px Medium with padding 10,
  and the blue states sit on `#1a6ff6`, so the white label reaches 4.5:1
  contrast, and hovering darkens it instead of lightening it. After a click on
  `Restart to update` it stays blue with a spinning comet in place of its icon
  while Paneflow stops its sessions and restarts, instead of giving no
  feedback, or turning into a grey `Installing update…` pill on Windows; every
  busy state of the pill uses that comet spinner, one turn per 700 ms, which
  stands still under reduced motion. The pill no longer has a `×`, so a
  release can no longer be hidden: the pill stays until the release is
  installed, and the `Update via package manager` and `Update via rpm-ostree`
  pills stay for the session. The sidebar `Update check failed` banner gains
  an explicit `Retry` button instead of retrying on any click, and its close
  button and the release toast's become 24 px squircle `Dismiss` buttons; the
  toast action buttons take the same squircle shape.

### Fixed

- Quitting no longer stops on "Unable to save the final state" for a terminal
  restored from a session created before 0.17 once an agent ran in it. A
  restart now creates the session's data directory, and a hook seed with no
  directory left is skipped instead of being retried forever, because the
  session record already holds the hook.
- Stopping a session whose terminal Paneflow failed to attach no longer times
  out. The session host now releases that terminal as the stop begins, so a
  shell with unread output can exit; on macOS it could not before.

## [0.17.2] - 2026-09-27

A patch for the Windows update path. Updating from 0.16 no longer stops on an
installer dialog about `paneflow-host`, the in-app update installs again under
Program Files, and an update no longer leaves a 75 MB copy of Paneflow in the
temporary folder. The title bar update pill now shows every release Paneflow
finds and follows the update through to the restart.

### Changed

- The title bar update pill appears for any release Paneflow knows about,
  whether the startup check, the four-hourly recheck, or `Help > Check for
  Updates…` found it. Before, only a manual check raised it, and it vanished
  once the download started. It now stays through the whole update:
  `v<x.y.z> available`, `Downloading update…`, `Installing update…`,
  `Restart Paneflow`, and `Update failed`, which retries on click. Installs
  managed by rpm-ostree or another package manager show `Update via rpm-ostree`
  or `Update via package manager`, which copy the command. The `×` on the
  available, failed, and package-manager states hides that release until a
  newer one ships.

### Fixed

- An agent row built from the screen no longer stays in the sidebar after the
  agent is gone when a hook event from another process was refused first.
- On Windows, updating from 0.16 no longer stops on an installer dialog asking
  to close `paneflow-host`, followed by a failure to close it. During an upgrade,
  the installer stops the session host itself and ends the sessions it still
  holds.
- On Windows, the in-app update installs again when Paneflow lives under
  Program Files. 0.17.0 and 0.17.1 deferred every update and relaunched the
  current version, because the updater tested write access to
  `paneflow-host.exe` without the rights to get it. From those two versions,
  run the new MSI once by hand.
- On Windows, each in-app update no longer leaves a 75 MB copy of
  `paneflow.exe` in the temporary folder. Paneflow removes those copies at the
  next start, including the ones earlier versions left behind.

## [0.17.1] - 2026-09-26

A patch for the 0.17.0 upgrade path. Claude Code and Codex hooks that 0.16.0
injected at launch are adopted without a manual install, restored panes run the
current helpers, and an agent whose hooks never reported still shows status
from its screen. Stop everything now reopens fresh terminals, the quit dialog
works from the keyboard, and pane tabs and sidebar rows gain badges and inline
actions.

### Changed

- Pane tabs lead with a squircle badge instead of a flat glyph: a graphite tile
  with a green prompt for a shell, and the running agent's logo once Paneflow
  detects an agent in the pane, on its brand color for Claude Code, Amp,
  DeepSeek Harness, Muse Code and Qoder, on graphite for the others.
- After Stop everything and quit (or restart), the next launch reopens the
  layout with a new shell in every terminal pane, in its last directory,
  instead of ended panes that each needed Restart. Agents and previous
  sessions are not relaunched, and the stopped session records are removed.
- The quit dialog works from the keyboard: a focus ring starts on the default
  action (Keep sessions running on quit, Cancel on an update restart, Retry
  save after a failed final save), Tab and the arrow keys move it, Enter or
  Space runs it and Escape closes. The retry buttons read Retry stopping,
  Retry update and Retry save.
- Hovering a tab or workspace row in the Workspaces sidebar reveals its close
  or new-tab glyph inline, beside the agent or pull-request badge, which now
  stays visible, as does the tab's diffstat.

### Fixed

- Upgrading a home where 0.16.0 injected agent hooks at launch installs the
  Claude Code and Codex integrations once, so those agents report status
  without a manual install. `<home>/integrations/launch-time-adoption.json`
  records that the adoption ran.
- Restored panes run the current version's agent shims and hook reporter after
  an upgrade: the host always sets `PANEFLOW_BIN_DIR` and drops older
  `cache/bin/<version>` entries from the pane `PATH`, and the desktop extracts
  the shims before starting the host.
- An agent whose hooks never reached Paneflow shows thinking, finished or
  waiting for input in the sidebar from its screen until a hook takes over.
- Clicking outside the focused sidebar filter hands focus back to the active
  pane.
- The host logs a refused hook event from an older reporter once per session
  generation instead of once per event.

## [0.17.0] - 2026-09-26

Agent status moves into a per-home worker, `paneflow serve`, that reads the
lifecycle hooks Claude Code and Codex report, rebuilds its state from disk and
decides which desktop notifications fire. Hooks are installed once per machine
instead of on every launch. Persistent sessions keep owning every process they
started until their fate is proven, a finished shell leaves its final output
on screen, and nothing restarts on its own. The terminal gains automatic text
contrast and a palette derived from the theme, and the command palette is
rebuilt.

### Added

- A per-home background worker started by the desktop as `paneflow serve run`.
  It owns no terminal: it reduces hook events to one state per session,
  rebuilds that state from the session manifests and hook seeds when it
  restarts, and decides desktop notifications. The desktop adopts a worker of
  the same build and replaces any other. New files `serve/owner.lock`,
  `serve/instance.json`, `serve/serve.log` and, on Windows,
  `serve/runtime/<sha256>/` under the state home; endpoint
  `paneflow-serve-<fingerprint>.sock` or
  `\\.\pipe\paneflow-serve-<fingerprint>`, owner-only. The sidebar shows the
  error with Retry when the worker cannot start.
- `paneflow serve start|status|stop [--drain-ms <ms>]` and `paneflow sessions
  [--json] [--follow]`, `paneflow sessions ack <session-id>...`, which read
  the worker's projection without a window.
- One-time hook integrations for Claude Code and Codex: Settings > Agents
  (Install hooks on the agent row), `paneflow integrations
  list|install|remove` and `paneflow hooks setup|status|uninstall`. Installing
  writes the global hook config (`$CLAUDE_CONFIG_DIR/settings.json` or
  `~/.claude/settings.json`, `$CODEX_HOME/hooks.json` or
  `~/.codex/hooks.json`), registers the `paneflow` MCP server and writes a
  marker under `<home>/integrations/`. The hooks are inert outside a
  Paneflow-hosted pane, Codex asks to trust them once with `/hooks`, and the
  worker adopts Paneflow entries a previous `paneflow hooks setup` wrote.
- Esc interrupts in Claude Code, Gemini CLI and Muse Code panes settle the
  pane to idle as canceled with no finished notification (a lone Esc after 150
  ms). Claude Code subagents keep the pane busy until the last one ends. A
  turn whose Stop never arrives settles to idle after 5 minutes without a
  screen change.
- Claude Code and Codex numbered approval menus mark the session as needing
  input in the sidebar; `menu_attention_detection` (default `true`) turns it
  off and is read when the worker starts.
- Automatic terminal contrast: `terminal.minimum_contrast` defaults to Auto,
  APCA Lc 60, and corrects only colors a program chose (truecolor and palette
  indices 16 to 255), keeping their hue in OKLCH and snapping a drained color
  to the nearest theme color. Settings > Terminal > Minimum contrast and a
  Minimum contrast palette command offer Auto, Off, 45, 60, 75 and 90.
- Palette indices 16 to 255 come from a palette generated from the active
  theme instead of the fixed xterm cube, on screen and in OSC 4 replies.
- The command palette is rebuilt from a catalog of 104 commands shown when the
  focused pane can run them, with nested pickers that preview and save a
  preference as you arrow through them, in-place toggles, a real text field
  and match highlighting, and focus restored on close.
- Closing a tab records it for undo: a toast with an Undo button, and
  `Cmd/Ctrl+Shift+T` restores the most recently closed tab or pane with its
  layout, directories and scrollback as new shells.
- `focus_workspaces_sidebar` (`Ctrl+Alt+S`, `Cmd+Option+S` on macOS) and
  keyboard navigation of the Workspaces sidebar: arrows, Home, End, Enter,
  Space, Left, Right, F2, Delete, Alt+Up, Alt+Down and Escape, with a screen
  reader tree.
- Ended hosted sessions keep up to 512 KiB of their final screen and
  scrollback in `<home>/host/session-data/<id>/final-output.txt` (64 MiB per
  home, oldest evicted), shown read-only when the session is reopened.
- An Other sessions sidebar group lists sessions no open workspace claims,
  even with no workspace open, and opening one attaches without starting a
  shell.
- `paneflow host status` reports a `resources` object with queues, budgets,
  connections and per-session usage.

### Changed

- A shell or command that exits, with any exit code, leaves its pane, detached
  window or Changes dock tab open as a read-only final view. Typing `exit` no
  longer closes the pane.
- Restoring a layout or clicking an ended session never starts a process. The
  pane bar offers Restart, New terminal, Attach or Retry, and an ended session
  restarts from the sidebar through Resume session.
- The host tracks every process of a session and reports it exited only when
  the shell and its tracked descendants are gone; a background job that
  outlives the shell keeps it unverified, and Stop terminates tracked
  descendants (pidfd on Linux, audit-token signals on macOS, retained handles
  on Windows).
- A host of another build is no longer retired: one matching the protocol and
  terminal engine is attached, and an incompatible one is left running with
  Retry and Stop host and restart on its panes.
- Stop everything on quit or update also stops owned sessions no pane shows,
  within 5 s, and keeps the window open with Retry, Keep running and quit and
  Cancel when a stop cannot be confirmed. The Windows MSI update goes through
  that dialog, and the relay defers while the host still serves or its binary
  is locked and passes `MSIRESTARTMANAGERCONTROL=Disable` to msiexec.
- Session records are written off the terminal path and critical and final
  states are synced and retried until storage recovers. The host answers
  explicit errors past 4,194,304 cells per terminal, 2 MiB of queued input, 2
  concurrent checkpoint captures within 256 MiB, 120 streaming connections and
  64 KiB control replies.
- Idle host cost drops: followers wait instead of polling every 15 ms, the
  runtime blocks on deadlines instead of a 20 ms tick, quiet sessions skip the
  viewport scan, and on Linux glibc the host caps malloc arenas at 2 unless
  `MALLOC_ARENA_MAX` is set and trims freed memory when a session retires.
- Claude Code and Codex report hook status only once their integration is
  installed; the shim no longer writes hook files at each launch, and the
  other agents are detection only. Agent state is no longer inferred from
  terminal progress or notification text.
- `paneflow hooks setup` installs the integrations, `uninstall` also removes
  the `paneflow` MCP entry, and `status` lists all 18 runtimes and always
  exits 0. Installing or removing keeps a user handler that shares a hook
  group with Paneflow's.
- Finished notifications fire only for a completed turn, needs input
  notifications at most once per 10 s, and the body is the agent's last
  message up to 200 characters.
- On Windows the pane palette, New pane menu and welcome screen list only
  Claude Code, Codex, Amp, Gemini and Copilot, the runtimes that declare
  Windows support.
- Without a window, `paneflow ps` and `paneflow status` report `unknown` for
  hooked agents; `paneflow sessions` reads the worker.
- Codex rows in the Sessions sidebar come from Paneflow-hosted sessions
  reported by the integration, within the host retention window. Gemini
  sessions are read and resumed by the trailing session id of each `gemini
  --list-sessions` line.
- Light themes darken their added, deleted and error hues and muted text to
  clear 4.5:1, and 38 preset colors are retuned to clear APCA tiers, notably
  red, blue, magenta and bright black on the dark presets.
- Folding or unfolding a workspace folder in the Workspaces sidebar animates
  its tab rows over 180 ms and crossfades the folder icon instead of snapping,
  and snaps as before when Settings > Appearance > Reduce motion is on.
  Workspace groups are 10 px apart, long titles show in full in a tooltip and
  menu labels use sentence case.
- The Changes dock slides closed over 280 ms instead of snapping, except when
  maximized or under Reduce motion.
- **Help > System Info** is redesigned: the build line sits under the title
  beside the app icon, the rest of the report is grouped into System and
  Rendering panels, and `Copy` is the primary action, in the app's solid blue.
  Escape closes the dialog, Enter copies the report, and focus returns to the
  pane that had it. The copied block is unchanged.
- **Help > About Paneflow** is redesigned on the same card as System Info and
  follows the active theme, so it no longer stays dark under a light theme. It
  shows the version, links to the website, the source code, and the release
  notes of the running version, and answers Escape, Enter, and the arrow keys.
- Tailwind Dark paints Settings and dialog cards in its own zinc neutral
  instead of the shared gray, and lifts its `surface` and `subtle` colors one
  step above that card, so select triggers, steppers, secondary buttons, menus
  opened over a card, and the System Info panels no longer vanish into it.
- The command palette is restyled: a filled search field with no border, 29 px
  rows on a rounded selection pill, 14 px labels, and a glyph beside the
  commands that have one, such as Split, Pane layout, Theme, and Settings.
- Settings > Agents lists the agents found on PATH with their hook state
  inline and folds the others into a Not installed card; Settings cards use 16
  px horizontal padding.
- Terminal file links open in the editor chosen in Settings
  (`external_editor`), and `visual_studio` is accepted by the schema. Changes
  dock file tabs use the Files sidebar icons.
- macOS `option_as_meta: true` makes Option plus a letter send Meta and
  applies on config reload. Terminals no longer answer Glyph Protocol queries,
  and a Linux middle-click paste reaches the engine as the primary selection.
- Shell integration no longer emits OSC 133 D, and the PowerShell prompt no
  longer calls `Get-History` on every prompt.
- Secondary, destructive and solid buttons report the Button role and their
  label to assistive technology.
- A custom `PANEFLOW_HOME` now owns its own IPC endpoint, `<runtime
  dir>/paneflow-ipc-<fingerprint>.sock` or
  `\\.\pipe\paneflow-ipc-<fingerprint>`, instead of sharing the default
  socket, so an instance on an isolated home runs beside the normal one. The
  CLI and the MCP bridge find it from `PANEFLOW_HOME`. Such an instance
  ignores a `PANEFLOW_SOCKET_PATH` that points elsewhere unless
  `PANEFLOW_ALLOW_SOCKET_OVERRIDE=1` is also set.
- A tab title saved with the retired `auto` source in `session.json` now
  restores as a title the user set.
- The repair that moves a workspace rooted at a bare terminal now runs only
  when a version 1 `session.json` is migrated; a workspace saved by a current
  build is restored where the user opened it.
- Host `agent.event` senders must pass `runtime_generation`.

### Removed

- The `context` field of `surface.split` and of `workspace.create` pane specs,
  which staged a context file for the pane. Pass values through `env` instead;
  a request that still sends `context` has it ignored.
- The `agent_panel.max_content_width`, `agent_panel.thinking_display`,
  `agent_panel.profiles`, `agent_panel.default_profile`, and
  `tool_permissions` keys of `paneflow.json`, which no build read. A config
  that still sets them loads as if they were absent.
- The Hermes and Cursor readers of the recent sessions sidebar. Neither
  `hermes sessions list` nor `cursor-agent ls` without a terminal yields a
  resumable session ID for the current directory, so they never listed a
  session, and the sidebar scan no longer runs them.
- The Launch Pad modal, its `open_launch_pad` action and the
  `Cmd/Ctrl+Shift+L` default binding. Creating a branch, its worktree and an
  agent pane in one step lives in the "New pane" palette's **New branch…**
  form and in the tab context menu, which carry the same branch name, base and
  worktree options; the optional prompt pre-fill the modal carried has no
  equivalent there. A `shortcuts` entry that still names `open_launch_pad` is
  skipped with a warning in the log and no longer appears in Settings >
  Keyboard Shortcuts, so it has to be removed from `paneflow.json` by hand.
- Per-launch hook injection by the shim, and the 400 ms poll of
  `~/.claude/sessions` that stood in for Claude Code hooks.

### Fixed

- Hovering the rows of the command palette no longer lags behind the pointer.
  The list now lays out only the rows in view instead of all of them on every
  hover change.
- A Paneflow build started from inside a Paneflow pane no longer takes over
  the running instance's identity from the variables the pane exports. A
  development build refused to start with "another Paneflow instance is
  already running", and once forced it read the installed app's state and
  replaced its worker; it now keeps its own home and socket. A desktop started
  from a pane also stops passing that pane's session and surface markers down
  to its own terminals.
- macOS: IPC replies larger than 8 KiB, such as `surface.list` with many panes
  or a long `surface.read`, were cut short. A socket accepted by the desktop
  inherited the listener's nonblocking mode, so the write stopped once the
  socket buffer filled.
- macOS: a background process started just before a session's shell exited now
  stays owned by that session, so stopping the session also stops it.
- The host no longer crashes on hook text over 4 KiB that contains multibyte
  characters.
- The first keystroke after a minute of idle in a persistent terminal is no
  longer lost: host control connections no longer time out after 60 s.
- Windows: a recycled process id no longer makes an unrelated process count as
  a session descendant and hold the session unverified.
- Unix: a host started on a socket another live host serves refuses instead of
  unlinking it.
- `surface.rename` accepts the documented `name` parameter.
- With no window running, CLI and MCP calls that address a pane by
  `surface_id` reach the listed pane.
- Windows: the Gemini CLI, Kiro, Grok and OpenCode session lists find `.cmd`
  shims through `PATHEXT`.

### Security

- Windows: the host pipe is owner-only, dropping the SYSTEM and Administrators
  grants. The worker endpoint is owner-only on every platform.
## [0.16.0] - 2026-09-18

Terminal sessions move out of the window and into `paneflow-host`, a detached
process with no GPU dependency that owns the PTYs, the child processes and the
canonical libghostty terminal. Quitting Paneflow, closing a window or updating
no longer ends the shells and agents running inside it: the desktop reattaches
to the same sessions with their screen and scrollback, and every restored pane
resumes at startup without a click. The sidebar lists those sessions as
first-class objects, the worktree removal asks before pulling a checkout out
from under a live shell, and Review mode is gone.

### Added

- `paneflow-host`, shipped beside the desktop in the `.deb`, `.rpm`,
  AppImage, `.tar.gz`, `.dmg` and MSI. The desktop and `paneflow host start`
  share one bootstrap that adopts a compatible host serving the same
  `PANEFLOW_HOME` or spawns one detached from the window. A host of another
  build is retired and replaced on the next launch, and its sessions come back
  as a new generation with a fresh shell in their recorded directory.
- Every terminal view attaches to a hosted session: it decodes the native
  libghostty checkpoint, follows the output stream from that offset, and
  travels input, resize, paste and focus over the control connection.
  Reconnecting, ended and unavailable states draw over the last frame with an
  explicit action. Three integration tests drive a real host and an attached
  mirror through restore, client drop and the first render resize.
- Sessions in the sidebar, under the last tab of their workspace: live rows
  keep their agent lane, ended rows dim with a lifecycle tooltip and collapse
  under one "N more ended sessions" row past `sidebar_ended_sessions`
  (default 5, Settings > General). Left-click reopens or resumes, right-click
  offers Open in layout, Stop session, Resume and Remove from list. Hide from
  Layout keeps a session running out of sight, Resume ended sessions brings a
  workspace's ended panes back in layout order, and a kept session is listed
  under the open workspace that contains its directory.
- One close policy for panes, surface tabs, workspace tabs, workspaces and
  quit: stop at once when the session hosts no agent or its agent is finished
  or errored, ask once for the whole action when an agent is thinking,
  waiting or in an unknown state. The quit dialog offers Keep running, Stop
  and Cancel; `on_quit` (`ask`, `keep`, `stop`) can skip it. The restart into
  an update warns how many running sessions it ends.
- `paneflow host start|status|stop [--force]` and `paneflow-host session
  list|create|inspect|stop|restart|remove`. `host stop` refuses while a
  session is live and lists them; `--force` stops them first and reports the
  count. The CLI and `paneflow-mcp` target the host when no window is
  listening, so listing, read, search, status, fleet and authorized send_text
  keep working against host-owned state.
- Agent state lives in the host: it ingests ai-hook events, persists the
  summary on the session manifest, reconciles busy records as stale after a
  restart and broadcasts every event on an `agent.follow` stream the desktop
  follows. Hidden sessions show their host state, or stale while the stream is
  disconnected.
- Remove in Settings > Worktrees asks before removing a worktree something
  still uses. The card names the workspaces rooted there, the tabs bound to it
  in any window and the sessions whose working directory sits inside it;
  confirming stops those sessions, closes those tabs and workspaces, then
  removes the checkout. Nothing changes when nothing is using it.
- Windows PTYs open through a pinned ConPTY runtime: the embedded
  `conpty.dll` and `OpenConsole.exe` pair is installed under
  `cache/conpty/<version>/<target>` and loaded by absolute path, so the
  system renderer that could emit a DEC 2026 end marker before restoring the
  cursor is out of the path. The binaries are pinned in
  `native/conpty/manifest.json` and fetched by `scripts/fetch-conpty.ps1`.
- Panes detach into native windows, and tabs and surfaces transfer between
  windows with one shared tab chrome.
- The pane tab bar `+` opens a menu of New pane presets: Terminal, the
  visible agents, then the workspace custom buttons, in the docked bar and in
  a detached window.
- Settings search matches every setting's title and description, moves the
  panel to the first matching section, highlights the matches in blue and
  collapses the rows and blocks that do not match, animated over 180 ms. The
  field is the same 36 px capsule as the sidebar workspace filter, which is
  now animated as well.
- The Keyboard Shortcuts page is a register of menu panels: chords drawn as
  keycaps, an accent dot and a hover reset on every customized binding,
  Backspace during recording unassigns an action, a chord another action owns
  is held and flagged until pressed again, group eyebrows name the context a
  binding needs, and a footer counts the customized bindings and holds the
  global reset.
- A manual update check from the macOS Paneflow menu, the Windows and Linux
  Help menu and the command palette, plus a Settings entry on `Cmd/Ctrl+,`.
  The result lands in a title bar pill: a spinner while checking, green when
  up to date, red when the feed is unreachable, and a solid blue pill that
  installs on click and stays until used. The sidebar update banner is gone.
- Tailwind theme preset, light and dark. The ANSI palette, foreground,
  background, cursor and selection come from Unpeel (MIT, UX Themes AS,
  see THIRD_PARTY_NOTICES.md): Tailwind 500 for the normal colors, 400 for
  the brights, `#fafafa` on `#1a1b1d` in dark and `#09090b` on white in
  light. It ships its own `UiColors`, so the chrome follows the palette
  instead of the shared dark surfaces.
- Select all in a terminal pane. `Ctrl+Shift+A` (`Cmd+A` on macOS) and
  Edit > Select All on macOS select the whole buffer, scrollback included,
  the way Ghostty does: leading and trailing blank cells are skipped, the
  selection stays highlighted, and the text is copied to the clipboard with
  the usual toast. The buffer is formatted off the render thread, so a long
  scrollback does not stall a frame. Refs #63.
- Overlay scrollbar in terminal panes. It shows whenever the viewport moves,
  wheel, drag, search jump, or output pushed while scrolled back, holds for a
  second and fades over 200 ms. Hovering the 10 px gutter on the right edge
  keeps it on screen, widens the 6 px thumb to the gutter and reveals the
  track; click-jump and drag still work and search match ticks keep their
  place. `reduce_motion` snaps instead of fading. `terminal.scrollbar: false`
  (Settings > Terminal > Scrollbar) hides it. Refs #63.

### Changed

- `session.json` moves to schema version 3: every workspace carries an id and
  every terminal surface a session reference. Version 2 files migrate in
  place without touching tab order, titles, directories, worktree bindings or
  detached-window layout, and recorded agent commands stay metadata that
  restore never re-runs. Host records live under `<home>/host/`.
- Quitting, closing the window or dropping a view never stops a hosted
  session. Closing a pane, a surface tab, a workspace tab or a workspace
  stops and forgets the sessions it contains instead of leaving a dimmed
  ended row; a terminal whose process exits on its own is forgotten the same
  way when its surface goes. The resume list holds the sessions nobody
  stopped: the ones a hidden pane left running or that outlived the app.
- Unfocused panes no longer dim by default: `unfocused_pane_opacity` now
  defaults to 1.0. Focus reads from the pane border and title bar; set a
  value below 1.0 to fade the siblings again.
- Programming ligatures are on by default (`terminal.ligatures: true`),
  matching Ghostty. The bundled JetBrains Mono Nerd Font ligates `->`,
  `=>`, `!=` and `//`; set `false` to keep the plain glyphs.
- Every bundled icon moves to a single 24 by 24 outline family at stroke
  1.5, so the sidebar, the settings nav, the pane header and the tab bar
  share one weight, and workspace folders use the Unpeel folder icons. Rows
  line up on one baseline, a tab that shows its diffstat without a branch
  renders the counts as a chip, and the right panel closes with a
  layout-sidebar-right icon rather than a cross.
- Every popup menu shares one geometry, 34 px rows with a 1 px gap and 7 px
  of padding inside the 18 px menu surface, and a unit test fails if those
  constants stop agreeing.
- The pinned `libghostty-vt` archive moves to Ghostty `0c2a290d`, which adds
  the `ghostty_search_*` API the terminal search now uses.
- The attention queue moves from `Cmd/Ctrl+Shift+A` to `Cmd/Ctrl+Shift+U`,
  freeing the chord every terminal uses for select all. The keybindings page
  used to list it as `Shift+K`, which is the scrollback clear.
- The diff dock maximize shortcut moves to `Cmd/Ctrl+Alt+M`.
- Managed worktrees prove their ownership from the `paneflow-owner` marker
  in their own git dir instead of their path under the current
  `worktrees.dir`, so changing that setting no longer drops every worktree
  created under the previous root from the inventory, the keep limit and the
  removal path. A snapshot restores where it was taken. Repository identity is
  canonicalized before it is hashed.

### Removed

- Review mode. The Changes and Files tabs of the Agents dock replaced the
  Review grid, so the mode switch, the diff pane grid, the Workspaces and
  Changes rails, the diff sidebar and the review keybindings are gone, with
  the pricing, session usage scans, attribution ranking and worktree diff
  stats nothing used anymore. Old session files still load: retired keys are
  ignored and a detached pane saved by Review is dropped instead of the whole
  session. The sidebar footer is a single Settings row.
- The profile menu, unreachable since its title bar trigger went, and the
  theme picker overlay it opened. Theme selection stays in
  Settings > Appearance; the Files and Help menus move to the title bar.

### Fixed

- Quitting, restarting and the MSI self-update save the session
  asynchronously and only exit once the write lands, so closing Paneflow no
  longer blocks the render thread or drops the final snapshot. When the
  previous session could not be restored, its file is protected: no new
  snapshot overwrites it, and a startup prompt offers to retry, quit, or start
  a new session after backing the original up. Transient IO errors are
  retried and an interrupted replacement leaves a pending save the next
  launch restores.
- A pane no longer flashes pure black for about half a second at startup:
  the placeholder grid shown before the engine's first frame carried an
  opaque black background instead of the theme background. Measured on a
  release build, 21.7 to 23.4 percent of the screen was black from 789 ms to
  1301 ms before, 0.0 percent after.
- Pasting frames the text with `ghostty_terminal_paste` on the runtime
  thread, so the bracketed paste markers and the newline conversion come from
  the parser's state at that instant instead of a stale mirror of mode 2004.
  Mode transitions and each paste frame are traced at debug level under
  `paneflow::terminal::ghostty`. Refs #65.
- A new PowerShell pane opens on a prompt instead of the version banner.
- Terminal `bright_black` is legible again in Paneflow Dark and Cursor
  Dark. It sat at APCA Lc 13 against the normalized `#181818` surface,
  and `terminal.minimum_contrast` is off by default, so the secondary text
  agents print in that slot was simply unreadable; the palette value now
  carries Lc 26.
- Terminal font size on macOS follows the platform point: `font_size: 13`
  renders 13 logical pixels there, as Ghostty and every macOS terminal do,
  instead of the 96 DPI conversion that made the same number a third
  larger than on Linux and Windows.
- `Ctrl+Shift+F` opens the terminal search again on Windows and Linux. The
  diff dock maximize shortcut resolved to the same chord there and shadowed
  it, and macOS also gets `Cmd+F` for the search. A test fails the build
  whenever a global default shares its resolved chord with any other
  default. Refs #63.
- Terminal search highlights stay on their text while the program keeps
  writing, and the match count follows the buffer. Plain-text queries now run
  on Ghostty's own incremental search, which tracks matches and the selected
  one across output, resize, reflow, and history pruning; wrapped matches
  highlight every row they span. Regex queries keep Paneflow's scanner and are
  re-anchored and rescanned as the scrollback grows. Refs #63.
- A session listing no longer carries every session's launch environment,
  which pushed the response past the 64 KiB control frame around fifteen
  sessions and blinded the sessions sidebar and the worktree removal card.
  The host keeps the twenty-five most recent finished records instead of
  every record forever, never drops a live one, and no longer refuses a
  seventeenth attached pane. A session left running is never forgotten.
- A host left over from another Paneflow build is retired on launch instead
  of being adopted silently or leaving every pane dead, a restart is reserved
  under the registry lock, and an exit the host could not confirm is reported
  as lost rather than as a clean stop.
- Terminal row layouts are reused across frames and interactive output is
  prioritized over bulk output, and the Ghostty search path and its keyboard
  navigation shed redundant work.
- Both render smoke gates follow the renamed font log line, and the dead
  embedded-font fallback warning that could never fire is gone.

## [0.15.1] - 2026-09-14

The v0.15.0 tag was never published: its release pipeline stopped at the
Windows MSI smoke test, which launched a fresh install and waited for a
terminal backend diagnostic that the new welcome screen never emits. The
smoke test now seeds a one-terminal session before launching. Everything
below is what 0.15.0 was meant to ship.

## [0.15.0] - 2026-09-13

### Added

- Muse Code joins the built-in agents, with live state. The tab-bar button
  runs `muse`, `muse_button_visible` controls it the way every other agent's
  key does, and the shim wraps `muse` so the sidebar spins while a turn runs,
  names the active tool, shows the approval wait, and settles on Done or
  Error. Muse Code speaks the Claude Code hook format but runs hooks with a
  cleared environment, so the shim registers a Paneflow-owned hook file
  through `managed_hooks_path` in `~/.config/muse/settings.json` and forwards
  the `PANEFLOW_*` variables through `managed_hooks_env_vars`; both entries
  are removed when the last session exits, and a settings file that already
  points `managed_hooks_path` elsewhere is left untouched. Muse Code 1.2 does
  not run its `Stop` hook on the Meta provider, so the turn end is also taken
  from `PostLLMCall`: `paneflow-ai-hook` treats a call that ends without tool
  calls as the stop and drops one that schedules tools. Refs #62.
- DeepSeek Harness joins the built-in agents, with live state. The tab-bar
  button runs `dsh --profile tui`, the profile the
  [deepseek-harness-tui](https://github.com/gxinxing/deepseek-harness-tui)
  plugin mounts, and `deepseek_harness_button_visible` controls the button
  the way every other agent's key does. The shim wraps `dsh` and boots it
  through a patch overlay that mounts the harness's own
  `@deepseek-ai/dsh-hooks-claude-code` bridge, so the sidebar spins while a
  turn runs, names the active tool, and settles on Done or Error. The
  overlay and its hook config live under the harness home and are removed
  when the last session exits; `dsh plugin`, `--help`, `--version`, and
  the config dumps reach `dsh` untouched. A harness install without the
  bridge package falls back to start, exit code, and end. Refs #60.
- A welcome screen, a command palette, and a clone modal. With no session to
  restore, Paneflow no longer fabricates a workspace from the launch
  directory: it opens a welcome screen with Get started (open folder, clone
  repository, command palette), the recent workspaces, and one line naming the
  agent CLIs found on the machine. Recent workspaces answer `secondary-1` to
  `secondary-5`, live in `~/.paneflow/recents.json`, and cap at eight. An
  empty workspace lands on the pane palette instead of a blank panel. The
  command palette on `secondary-shift-p` lists every action with its binding.
  Clone repository accepts a URL or an `owner/name` shorthand, lists your
  GitHub repositories through `gh repo list`, clones through `gh repo clone`
  when gh is signed in and through `git clone` otherwise, and shows git's
  progress while it runs. Refs #69.
- The file tree is colored by git status, ported from Zed's project panel:
  conflict, deleted, modified, and created hues on the row label, a status
  letter (`!`, `U`, `D`, `M`, `A`) on files, a summary dot on directories, all
  taken from the `vc_*` roles of the active theme. The read runs on the files
  worker thread and follows the git directory, so a commit or checkout run by
  an agent in another pane recolors the tree. Refs #75.
- A release notes toast on the first launch after an update: "Updated to
  Paneflow X.Y.Z" with a View release notes button that opens that version's
  changelog page. It covers every update path (in-app, DMG, AppImage, tar.gz,
  packages) by comparing a version marker under the Paneflow home cache, and
  it is the one toast that never auto-closes. Refs #77.

### Changed

- Paneflow opens straight into the workspace. The splash screen and its 900 ms
  floor are gone, the Windows singleton guard no longer sleeps on a missing
  named pipe, and the agent CLI probe runs off the render thread with a warm
  cache. On the reference Windows machine the first presented frame moves from
  about 1.5 s to 0.3 s (release build, medians of 10 launches).
  `PANEFLOW_STARTUP_TRACE=<file>` and `benchmarks/startup.sh` measure it.
  Refs #79.
- Launching `paneflow` from a terminal inside a project no longer opens that
  project as a workspace; it opens the welcome screen. Refs #69.
- Ctrl+V pastes into terminal panes on Windows and Linux, alongside the
  existing Ctrl+Shift+V, and tools that finish dictation by simulating Ctrl+V
  now reach the terminal. Cmd+V stays on macOS and Ctrl+C still reaches the
  shell. Set `"shortcuts": { "ctrl-v": "none" }` to hand Ctrl+V back to the
  program in the pane. Refs #64.

### Fixed

- Agent profile environment variables are readable and expand shell-style
  names. The Environment variables control in Settings > Agents now takes the
  full width of the editor instead of sharing a 300px column, so a name and a
  path are both legible, and the remove button sits beside the value rather
  than on top of its last characters. A value can now use `$NAME`, `${NAME}`,
  or `%NAME%` alongside the existing leading `~`, each resolved against
  Paneflow's own environment, with the resolved value shown under the row as
  you type. A name your environment does not define is refused on save instead
  of silently pointing the agent at a junk path. Refs #68.
- On Windows, "Open in File Explorer" opens the workspace directory, including
  paths with spaces, and editor and folder launches run detached from
  Paneflow's process job and standard streams, off the UI thread, with the
  resolved command, PID, and exit status logged and a toast on a failed
  launcher. Refs #67.
- Worktree paths reported by git are translated back into Paneflow's own form,
  so a worktrees root reached through a symlink (`/var` on macOS) or a Windows
  8.3 short name no longer makes Paneflow plan a duplicate checkout for a
  branch it created a moment earlier, or lose track of a managed worktree on
  session restore.

## [0.14.0] - 2026-09-09

### Added

- Custom agent profiles. Settings > Agents > Profiles (or the
  `agent_profiles` list in `paneflow.json`) adds launcher entries that run one
  of the built-in agents with extra environment variables and arguments, for
  example a second Claude Code account through `CLAUDE_CONFIG_DIR`. A profile
  shows up in the pane palette and the worktree launch pad next to the built-in
  agents and keeps the base agent's status tracking, hooks, and sessions.
  Environment variables are set on the agent process, not typed on the shell
  line, so the same profile works in bash, zsh, fish, and PowerShell.
- The AI Agent settings page is now Agents and reads like the Codex app.
  The agent list leads with Claude Code, Codex, OpenCode, Pi, and Grok and
  folds the other eleven behind "Show 11 more"; each row states whether the
  CLI is installed, its binary, and its version (probed off-thread with
  `--version`), and the toggle stays inert for agents that are not on PATH.
  Profiles are rows with hover actions and an editor that opens in place,
  with one key/value line per environment variable. Full access, AI free
  access, and the injection fence moved here from General.
- One home directory, `~/.paneflow`. Everything Paneflow keeps for you now
  sits in one place, the way `~/.claude` and `~/.codex` do:
  `paneflow.json`, `session.json`, `window-state.json`, the managed
  `worktrees/`, the helper binaries under `bin/`, shell integration, and
  caches. On Windows that is `%USERPROFILE%\.paneflow`; `PANEFLOW_HOME`
  moves the whole directory, for a second profile or a test machine. The
  first launch copies the configuration, session, and window state from the
  previous locations (`~/.config/paneflow`, `~/.cache/paneflow`,
  `~/.local/share/paneflow` and their macOS and Windows equivalents), and
  leaves the originals in place for older builds. Run `paneflow mcp install`
  again if an agent's MCP config points at the old helper path; Settings >
  Plugins reports it.
- Worktrees live in a Paneflow directory, not beside your repository. Managed
  worktrees now go under `~/.paneflow/worktrees/`, one subdirectory per
  repository, where they used to fill `<repo>.worktrees/` next to the checkout.
  A new Settings > Worktrees page sets that root, toggles automatic removal,
  sets how many managed worktrees to keep before the oldest unopened ones are
  trimmed (15 by default), and lists every worktree Paneflow manages with a
  remove action. The same keys are `worktrees.dir`, `worktrees.auto_remove`,
  and `worktrees.keep_limit` in `paneflow.json`. Worktrees created under the
  old sibling directory keep working where they are.
- A "Worktree" toggle in the New branch form. Off, the palette switches the
  workspace's own checkout to the branch instead of creating a worktree
  (`git switch -c`, or `git switch` for an existing branch, `--detach` with no
  name), and the pane opens at the repository root. The last choice is
  remembered as `worktrees.for_new_branches`. Paneflow refuses the switch
  while an agent is working in that checkout, since the worktree exists for
  exactly that case.
- Menus fade into place. Every menu, select popup, context menu, and submenu
  now opens with a 140 ms fade and a 4 px drop, the same easing as the sidebar
  slide, and the "New branch" form in the pane palette folds in and out the
  same way. "Reduce motion" in Settings > Appearance turns it off.
- Snapshots before removal. Removing a managed worktree, whether from the
  keep limit, a closing workspace, the tab menu, or Settings, first saves its
  uncommitted changes as a snapshot commit under `refs/paneflow/snapshots/`
  in the main repository: tracked edits, new files, and the branch it was on.
  Settings > Worktrees lists the snapshots with Restore, which recreates the
  worktree with those changes uncommitted on the same branch, and Delete. A
  clean worktree leaves no snapshot, and the branch is never deleted.
- Detached worktrees and "Create branch here…". Leaving the branch name empty
  in the palette starts a worktree detached at the chosen base, named
  `<base>-<sha7>`, so an experiment that goes nowhere leaves no branch behind.
  The tab's context menu then offers "Create branch here…" to name it, keeping
  uncommitted changes.
- `.worktreeinclude`. A file at the repository root lists the git-ignored files
  and directories to copy into every new worktree, one path per line. Without
  it Paneflow copies the top-level `.env*` files as before, plus
  `AGENTS.override.md` when present.
- New branch from the "New pane" palette. The branch picker starts with a
  "New branch…" item that unfolds a name field and a "From" select, defaulting
  to the branch the project is on; picking a preset then creates the branch
  and its worktree from that base and opens the pane there. The tab context menu offers the same entry, and the Launch Pad gains
  the same "From" select. `paneflow up` and flows take a matching `from` field
  next to `worktree`. A branch that is already checked out is reused by every
  path, where the Launch Pad used to refuse it, and typing the name of a
  branch that already exists checks that branch out instead of failing.

### Changed

- Settings > AI Agent is now Settings > Agents and Settings > MCP Servers is
  Settings > Plugins. No configuration key changed for either rename.

### Fixed

- With the indent guide on, tab title and checkout meta rows in the sidebar
  sit under the guide instead of reserving a blank icon slot, and the ellipsis
  lands at the right edge.
- Nothing of Paneflow's sits inside a worktree any more. The owner marker that
  identified a Paneflow-created checkout was written as `.paneflow-worktree` at
  the checkout root, untracked, so `git status` never came back clean: "Remove
  worktree" refused every checkout as dirty, the automatic teardown on close
  never fired, and `git worktree remove` itself needed `--force`. The marker
  now lives in the worktree's own git dir (`.git/worktrees/<name>/` in the main
  repository), invisible to `git status` and gone with the worktree. Existing
  markers are moved there and deleted from the checkout the first time the
  repository's worktrees are listed.
- Worktrees created from the branch picker are now tracked like those from the
  Launch Pad and `paneflow up`: a clean one is removed when its workspace
  closes, a dirty one is kept.

- The shim now honors `CLAUDE_CONFIG_DIR` when it checks for a persistent
  Claude Code hook, so a second config directory without one still receives the
  project-local hook. `paneflow mcp install` and its status and uninstall paths
  target the same directory, so `CLAUDE_CONFIG_DIR=... paneflow mcp install`
  hooks a second account.

## [0.13.0] - 2026-09-07

### Added

- Tabs follow the title their CLI sets. The terminal title a program writes
  (Claude Code publishes its topic title there, shells their prompt line)
  becomes the tab's name in the sidebar and keeps tracking it, the way cmux
  names its workspaces after the focused panel. Spinner glyphs and control
  characters are stripped first, and a tab holding several surfaces is left
  alone. The first-prompt placeholder and the resume-picker title still cover
  a CLI that never writes a terminal title. A name you typed always wins;
  "Reset name" hands the tab straight back to the current terminal title.
- Tabs can name themselves from the conversation. With `automation.tab_auto_naming`
  on in `paneflow.json` (off by default), the end of an agent turn summarizes the
  session's opening request and last few exchanges into a 2-5 word title, in
  the conversation's language, and refreshes it when the topic moves. The
  summary runs through the agent's own CLI with tools, MCP servers, and session
  persistence off (`claude -p`, `codex exec`, `opencode run`, `pi --print`), so
  it uses the account you already signed in with; a session on another agent
  borrows the first of those that is installed. At most one call per session
  every three minutes, only when the conversation grew, never blocking the
  agent, and silently skipped when no summarizer is on `PATH` or the call
  times out. A summarized name outranks the live terminal title; a name you
  typed outranks both, and "Reset name" reopens the tab.
- The Changes dock can take the whole cockpit. A maximize button in the dock's
  tab strip (or `Cmd/Ctrl+Shift+F`) hides the pane grid so Changes, an editor
  tab, or a dock terminal gets the full window width; the same control or
  shortcut restores the panes. Hidden panes keep running, so an agent working
  behind the dock is untouched and its focus comes back on restore. Opening
  the dock and maximizing it both animate like the sidebar slide, and
  `reduce_motion` settles them instantly.
- The editor's Minimap and Scrollbar toggles are a user setting. They live in
  the new `editor` section of `paneflow.json`, apply to every open file at
  once, and survive a restart.
- Panes have tabs. A tab bar under the pane header lists the pane's
  surfaces as squircle chips carrying the same title as the header, with a
  `+` chip that opens a new terminal in the active tab's directory. Tabs
  survive a restart with their scrollback; closing the last tab closes the
  pane.
- The rail answers every state with a word. Status moved to the trailing edge
  of both workspace and tab rows, on one X: `Input`, `Error`, the spinner
  alone while it works, and `Done` with the unread count. When no agent is reporting, the tab's pull
  request takes the slot in GitHub's state color as `Review`, `Draft`, or
  `Merged` (with the `PR` switch on). Under the pointer the status yields the
  slot to the hover action without reflowing the row.
- Unread agent completions survive a restart, and the workspace context menu
  gained `Mark as Read` and `Mute Notifications`. A muted workspace fires no
  desktop notification and records no unread completion.
- The update check repeats every four hours while Paneflow runs (every thirty
  minutes after a failed attempt), so a release published mid-session shows up
  in the title bar without a restart. A dismissed version stays dismissed; a
  newer one shows again.

### Fixed

- Pull request lanes and glyphs no longer wait for the first 30 second git
  tick: the lookup starts as soon as a checkout's branch is known, and the
  last known state of each tab's pull request is kept in the session file so
  it is drawn at launch and corrected in the background.

### Removed

- The `Stalled` agent state, with the `agent_stall_detection` and
  `agent_stall_threshold_secs` settings and the `agent_stalled` theme color. A
  long turn is a long turn, not a fault.
- The stack of pane icons on tab rows, which restated what a tab holds while
  occupying the lane the status needed.

## [0.12.0] - 2026-09-06

### Added

- Review mode now has two rails and a pane grid. The Workspaces rail lists
  every repository open in Agents as a folder row that folds its checkouts
  and git worktrees and remembers the folded rows across restarts; clicking
  a checkout shows its diff in the focused pane,
  dragging one onto a pane edge opens it side by side, and dropping it on
  the center replaces that pane's subject. The Changes rail follows the focused pane
  and carries the base branch picker. Diff panes are
  regular pane cards: split, close, zoom, focus navigation and header drag
  work as in Agents, the grid persists across restarts, and it is capped at
  six panes. Their header replaces the split buttons with the `...` options
  menu of the Changes tab (layout, highlight, whitespace, collapse or expand
  all, refresh), applied to that pane's diff.

- The Changes tab highlights the words that differ inside a modified block,
  on top of the line wash, so a one-word edit on a long line reads at a
  glance. The comparison is a port of IntelliJ's pipeline on imara-diff:
  lines carrying three or more non-blank characters are matched first,
  short lines are paired in the gaps between them, block boundaries slide
  onto empty lines, and each modified block gets a word pass with
  punctuation matching. Two submenus join the dock Options menu next to
  Layout: Highlight (Words, Lines, None) and Whitespace (Default, Trim,
  Ignore), so an agent's reformat can be read with the indentation changes
  muted. Both last for the session, like Split and Unified, and a block
  whose two sides differ only by whitespace is painted muted.

- A file opened in a dock tab shows its changes against `HEAD` in the
  gutter: a bar for an added or modified block, a dot for a deletion.
  Typing shifts the blocks without a diff, and only the touched blocks are
  re-diffed off the render thread after a short pause. Clicking a marker
  opens a popup with the block's previous text, syntax highlighted, with
  Copy and Revert; a revert is a single undo step. Escape, a click outside,
  or an agent rewriting the file closes the popup.

- Hovering a block of a modified file in the Changes tab shows a Revert
  chip. It writes the `HEAD` lines back through the atomic save path and
  refreshes the dock, and refuses when the file has unsaved changes in a
  dock tab or changed on disk since the dock was built.

- An Editor Controls button on the editor opens a menu that toggles a
  Zed-style minimap and the scrollbar, for the session. The Changes tab gets
  a permanent editor-style scrollbar of its own.

- The Files tree lives inside the editor dock next to the file tabs rather
  than in a sidebar of its own. Toggling Files opens the dock on the active
  file tab, or on the file picker when no file is open, and closes it again
  from a file tab.

### Removed

- `Review with agent` and the terminal panel it opened under a Review diff
  are gone, along with the `review_prefill_delay_ms` setting; the key is
  ignored if it is still present in `paneflow.json`. The Review rail menu
  no longer offers `Open Shell in Worktree`. Launch agents from Agents mode.

- The in-pane peek overlay that painted an agent's question over the
  terminal. The attention ring, the header dot, the sidebar row and the
  attention queue keep carrying it.

### Changed

- The toolbar above the Review diff is gone, along with the Multi-project
  and Worktree scopes, the repo tabs, the hunk counter, the cost badge, the
  `Unified | Split` segment, `Collapse all` and the cross-column scroll
  sync (`s`). `u` still toggles unified and split, `[` and `]` still walk
  the hunks, collapse all lives in the Changes rail header, and the agent
  attribution is a tooltip on the pane header diffstat. A pane shows one
  worktree, so the per-column headers and the internal column arrangement
  left with the toolbar.

- The code editor and diff view use Zed's highlighting queries for Rust,
  JSON/JSONC, shell, Python, TypeScript/TSX/JavaScript, Markdown, Go, YAML,
  CSS, C and C++. Calls, parameters, fields, macros and attributes receive
  the query's specific classes. Variables and namespaces use editor text,
  punctuation is neutral, and constructors use the function color in all
  eight palettes. Rust `use` paths and `mod` names stay neutral.
- Overlapping syntax captures follow Zed's last-active-capture rule. The
  complete [stock priority audit](src-app/src/diff/fixtures/stock-priority-audit.txt)
  records every conflicting node and changed byte range on the regression
  corpus. Retained stock queries now classify TOML keys as properties,
  Java classes and methods by their specific roles, and Ruby parameters
  and possible implicit method calls by their later query patterns; HTML
  has no priority changes on the corpus. The
  [audit notes](.agents/skills/maintainer/references/syntax-priority.md) explain these decisions.
- Vendored queries have a pinned source manifest, hashes and cross-platform
  sync checks. C++ uses Zed's grammar revision, including module syntax;
  JavaScript keeps the existing TSX parser. Markdown fenced-code injections
  and font styles are unchanged.

- The terminal grid is now measured on the font, the way Ghostty measures
  it: the cell is the font's widest advance by its own line height, each
  rounded to whole device pixels, and the baseline lands on a pixel row.
  The default JetBrains Mono at 13 pt used to be squeezed into a cell 8%
  shorter than its face, with descenders crossing into the next row; it now
  gets its designed spacing. `line_height` and `cell_width` are multipliers
  of those measured strides and default to `1.0` (they used to be `1.2` and
  `0.6` of the font size); a value carried over from an older config makes
  the grid taller and narrower than before, so re-check it.
- Underlines and strikethroughs are placed and sized from the font's own
  tables. Double, dotted, dashed, and curly underlines each have their own
  shape instead of collapsing to a single line, and they are painted under
  the glyphs so descenders stay legible.
- The renderer draws the whole box-drawing block itself (heavy, double,
  dashed, and mixed-weight joins, arcs, diagonals), plus the `░ ▒ ▓` shades,
  braille patterns, and the geometric Powerline symbols, at one
  font-derived stroke thickness on the device-pixel grid. Adjacent cells
  meet with no seam at any scale factor.
- The bar, underline, and hollow cursors take their thickness from the font
  metrics. The bar sits centered on the boundary between two characters and
  the hollow block is the block hollowed out by that thickness.
- The bundled font is the regular `JetBrainsMono Nerd Font` rather than the
  `Mono` variant: icons keep their designed size and the renderer constrains
  them to their cell, borrowing the empty cell after them when there is one
  (Ghostty's Nerd Font rule). Configs naming `JetBrainsMono Nerd Font Mono`
  or `JetBrainsMono NFM` keep resolving to the bundled family.
- SGR bold uses the Bold face rather than SemiBold, and SGR faint halves the
  foreground opacity (it used to keep 70%).
- The APCA contrast floor applied to the theme's ANSI colors is off by
  default and configurable as `terminal.minimum_contrast` (Zed's floor is
  `45`). Themes render their colors as designed.
- The editor dock no longer opens with a permanent Changes tab in first
  position. Changes is an entry of the dock's `+` menu next to the file
  picker, opens once, and closes like any other tab.
- A desktop notification is dropped only when its pane's workspace and tab
  are on screen in the active window, the test the completion dot already
  used. It used to be muted whenever the Paneflow window was active, so an
  agent asking for permission in another workspace never reached you while
  you worked elsewhere in Paneflow. Agent notifications and OSC 9 / OSC 777
  program notifications take the same answer.
- The workspace row no longer carries the detected dev-server port badge, so
  folder rows are single line. The service list stays in the workspace
  context menu.
- The editor colors the viewport without dropping a frame. A 2 MB Rust file
  shows its text in 1.3 ms with the parse off the render thread instead of
  waiting 45 ms for it, the highlight cap rises from 300 KB to 2 MB (1 MB for
  Markdown), a keystroke on 300 KB of Rust reaches its colored runs in
  0.71 ms at p95 where it took 1.77 ms, a wheel notch moves exactly three
  rows, reloads from disk diff off-thread and apply one batch, and idle
  terminal panes are cached during an editor scroll. Measured on the
  reproducible suite behind `benchmarks/editor.sh`, recorded under
  [`bench/results`](https://github.com/arthjean/paneflow/tree/824f10772be13809cc3fb1fc4895533442057fd8/bench/results).
- The four `libghostty-vt` archives are no longer committed. They are assets
  of the `libghostty-vt-<sha>` pre-release named in
  `native/libghostty/manifest.toml`; run `scripts/fetch-libghostty.sh` (or
  `.ps1`) once per pin before building from source. Cargo still performs no
  downloads.

### Fixed

- The sidebar bell rings only for agent-initiated requests. Claude Code's
  `waitingFor: "dialog open"`, written while you sit in a local slash command
  such as `/resume` or `/model`, now reads as idle, and an OSC 9 notification
  is a request only when its wording asks for permission, approval, input or
  confirmation; Claude Code's `idle_prompt` is idle and anything else says
  nothing.
- Switching Highlight or Whitespace repaints the existing diff in place
  instead of rebuilding it.

## [0.11.0] - 2026-09-02

### Added

- A tab binds to its own worktree. The "New pane" palette and the tab context
  menu list the repository's branches: picking one that has no worktree creates
  it under `<workspace>.worktrees/`, picking one that already has a worktree
  reuses it, and the pane starts there. An agent that creates a branch from
  inside a pane now moves that tab alone, where it used to drag every tab of
  the workspace with it.

- A tab bound to a branch offers "Remove worktree" in its context menu. The
  sidebar could create checkouts but never take one away, so
  `<repo>.worktrees/` grew for the life of a project with no way back. The
  branch is never deleted, and the removal is refused for a checkout holding
  uncommitted changes, one without Paneflow's owner marker, or one that is
  itself an open workspace. Each refusal is a toast rather than a log line.
  The git work runs off the render thread, and the repository's Worktree-scope
  diff hosts are invalidated so a lane appears or disappears without a scope
  toggle or a restart.

- A Customize Sidebar menu on the rail header, with a switch per value: Branch,
  PR, Diffstat and the indent guide, all off by default. A branch that already
  has a pull request swaps its glyph for the PR one, in GitHub's state colors.
  Below them, Expand all / Collapse all, and the fold state of each workspace
  row now survives a restart. This rail work started from @oliviermattei's
  [#46](https://github.com/arthjean/paneflow/pull/46), which proposed returning
  the branch and the diffstat to the rail as an opt-in and tying each tab row
  to its workspace with an indent guide.

### Changed

- The terminal is markedly faster and more responsive, most visibly on Windows.
  Four things were doing redundant work. The runtime thread rebuilt and
  published a full grid snapshot for every output batch, up to a thousand a
  second, where a display shows at most a couple of hundred; it now publishes
  at most one frame per 8 ms, and still publishes the first change after any
  idle gap immediately so keystroke echo is untouched. Programs that bracket a
  screen redraw with synchronized output (DEC 2026) had those half-drawn frames
  published and painted; they are now skipped at the source, the way Ghostty
  itself does it, which removed the reason Windows and macOS were holding every
  wakeup for an extra event-batch window before drawing. A pane whose grid had
  not changed was still fully re-laid-out whenever any other pane produced
  output, so a workspace of parallel agents paid for every pane on every frame;
  each pane now reuses its layout until something in it actually changes. And
  the per-cell contrast correction, which costs a handful of transcendental
  operations per cell, is memoized on the colors instead of recomputed for
  every cell of every frame. On the project's eight-pane render benchmark this
  is 32% off the median input-to-frame time, 26% off its 95th percentile and
  35% off total CPU, in exchange for roughly 1.6 MB of retained layout per open
  pane.

- Windows holds the process timer resolution at 1 ms while the window is open.
  Windows delivers timer expirations on a 15.6 ms clock tick unless a process
  asks for better, and since Windows 10 2004 that default is per-process. Every
  short timeout in the terminal pipeline was silently rounded up to it, which
  capped the update rate and added up to 15 ms of latency to output that had
  already been parsed.

### Fixed

- Quitting an agent leaves you in your own shell. A pane opened for an agent
  started PowerShell with `-NoProfile`, so the shell you got back after the
  agent exited had none of your prompt, aliases, functions or PSReadLine
  setup: it showed a bare `PS C:\dev\project>` and read as if Paneflow had
  launched something other than PowerShell. Windows was the only platform doing
  this, since the zsh, bash and fish paths always loaded the user's rc files.
  It also defeated Paneflow's own prompt integration, which dot-sources after
  `$PROFILE` specifically to wrap a prompt you defined rather than replace it.
  An agent pane now starts the same way as any other, and the `Clear-Host`
  already prefixed to the agent command keeps the TUI's first frame clean.

- The shell picked in Settings > General is honored on Windows. Choosing
  PowerShell stored a bare `pwsh.exe`, which was only ever resolved through
  `PATH`; an app launched from Explorer inherits whatever environment Explorer
  was started with, so a stale or truncated `PATH` silently rejected the choice
  and let the fallback chain pick another shell, occasionally the Command
  Prompt. Each named shell now also resolves from its absolute install
  location, the way the unconfigured fallback already did, and Windows
  PowerShell 5.1 is found under System32 even when its own `PATH` entry is
  missing. Picking PowerShell no longer gets you Windows PowerShell, or the
  other way round: the exact shell you chose is the one that launches.

  PowerShell 7 discovery is resolved once per run instead of once per pane, so
  restoring a many-pane workspace no longer re-walks `ProgramFiles` and `PATH`
  for every pane while the disk is busy. `RUST_LOG=info` now reports the shell
  each pane actually launched next to the configured value.

- The last frame of a program is no longer dropped. The publish rate limit
  applied unconditionally, so a change landing within 8 ms of the previous
  frame waited for the runtime loop, and that loop exits as soon as the child
  is reaped: a program's final output could disappear, and the bigger the
  closing burst, the more of it was lost. The limit now applies only while more
  PTY output is already queued behind the change, and the frame preceding
  `ChildExited` is flushed explicitly on both the POSIX and the Windows
  teardown path. The synchronized-output hold is unaffected, since a torn frame
  is wrong however idle the PTY is.

- The pull request marker works at all. `gh` has no global directory flag, so
  `gh -C <repo> pr list` exited 1 with `unknown shorthand flag: 'C'` on every
  call, and each failure blacklisted the repository for the rest of the
  session because `is_stale` never asks again. The lookup now runs with the
  repository as its working directory, and a `log::debug!` on the failing path
  prints what `gh` said: the caller turns this error into a silent blacklist
  entry, so a wrong invocation used to look exactly like a checkout with no
  GitHub remote.

- Windows verbatim paths no longer break worktree detection. A `\\?\`-prefixed
  path is handed to git as an argument and compared against the paths git
  prints, and the verbatim spelling fails at both: `git worktree add` cannot
  create leading directories under it, and it never compares equal to git's
  forward-slash output, so "is this checkout the repository's own?" answered no
  for every branch on Windows. `strip_verbatim_prefix` now lives once in
  `runtime_paths`, `workspace::git::canonicalize_or` strips too, and the two
  private copies that had grown in the IPC `workspace.create` path and in
  install-method detection call the shared helper.

## [0.10.0] - 2026-08-31

### Added

- Tabs name themselves. A tab opened from the preset picker used to sit in the
  sidebar as a fourth "Claude Code" row; it now names itself after the work
  going on inside it, so a rail of agents says what each one is doing. The
  opening words of the first prompt land immediately as a placeholder, and the
  title the agent's own CLI generates for its resume picker replaces it once
  the CLI has written one (Claude Code today; Codex and Pi generate none and
  keep the placeholder). No model of our own is ever called.

  Renaming a tab yourself turns naming off for that tab for good - a name you
  typed is never overwritten - and "Reset name" in the tab's context menu hands
  it back. A tab split between several agents is left alone, since no single
  one speaks for it.

- Panes show a progress chip in their header when the running program reports
  OSC 9;4 progress: a percentage, `working`, `paused`, or `error`. The chip
  clears when the program removes the indicator or the child exits.

- "Clear scroll history" and "Reset terminal" now have default shortcuts.
  Both actions worked but nothing bound them and no menu offered them, so they
  were unreachable unless you went and bound them by hand. Clearing the
  scrollback is Ctrl+Shift+K on Linux and Windows, Cmd+K on macOS (Cmd+Shift+K
  also works), matching kitty, Ghostty, iTerm2 and Terminal.app. Resetting the
  terminal, which is what recovers a pane wrecked by dumping a binary to it, is
  Ctrl+Shift+R or Cmd+Shift+R.

- Quit now has a keyboard shortcut on every platform: Ctrl+Q on Linux and
  Windows, Cmd+Q on macOS. It was a macOS-only binding before, so there was no
  way to quit Paneflow from the keyboard elsewhere. Note that this takes the
  chord away from the shell in every pane, where bare Ctrl+Q is XON flow
  control (the key that resumes output after Ctrl+S) or readline's
  quoted-insert; rebind or unbind it in Settings > Shortcuts if you need it
  back.

- Images render in the terminal. A program that transmits through the Kitty
  graphics protocol gets its placements painted in the grid, cropped and
  scaled as it asked, under or over the text according to their z-index.
  Image storage is capped at 32 MiB per pane.

- A program can raise a desktop notification with OSC 9 or OSC 777. It is
  suppressed while the window has focus, and the title and body go through the
  same bidi and zero-width strip an agent question does.

- A pointer drag held past the edge of a pane now scrolls the viewport and
  keeps extending the selection, instead of stopping at the last visible row.
  Hold `Alt` while dragging for a rectangular (block) selection.

- **Help > System Info** shows a bug report's environment section and copies
  it with one button: Paneflow version and install format, OS, display server,
  CPU, GPU and driver, renderer, and libghostty version. It says outright when
  the GPU is a software rasterizer, which is the answer to most "why is it
  slow" reports. The panel shows the block before you copy it, because it goes
  into a public issue: no project path, no environment dump, and the bug
  templates now have a slot for it.

- Settings > Shortcuts is nine collapsible groups (Panes, Workspaces, Tabs,
  Terminal, Search, Diff, Markdown, Agents, Application) declared by the action
  registry rather than implied by table order, with an expand and collapse all
  control. A text filter matches the action description and the keystroke, and
  since chords render as Apple HIG glyphs on macOS every entry also carries an
  ASCII spelling covering both readings of `secondary`. A key-capture toggle
  turns the next pressed chord into the filter, which answers "what already owns
  this chord?". "Reset to defaults" now asks before rewriting every binding.

- Agent status is reported without hooks. An organization can disable Claude
  Code's hooks wholesale from managed settings (`disableAllHooks`,
  `allowManagedHooksOnly`), after which the sidebar knew an agent was running
  and nothing else. Two sources already reaching Paneflow are now read: the
  pane's own OSC 9;4 and OSC 777 stream, and Claude Code's session registry at
  `<CLAUDE_CONFIG_DIR|~/.claude>/sessions/<pid>.json`. `AgentStateSource` ranks
  the three writers Terminal < SessionRegistry < Hook, so a weaker source never
  talks over a live stronger one and takes over only after 20 s of its silence.
  Nothing changes on a machine where hooks work.

### Changed

- The Attention Queue moves from Ctrl+Shift+K to Ctrl+Shift+A (Cmd+Shift+A on
  macOS). Ctrl+Shift+K is what every terminal uses to clear the scrollback, and
  that action now claims it. The queue keeps its place in the UI, so the chord
  it gave up is the one that was harder to discover.

- Workspaces can no longer be renamed. A workspace is named after the folder it
  holds, and a title free to drift from that folder left the sidebar claiming a
  name nothing on disk answered to, with no way back. Double-clicking a folder
  row now just selects it.

- The statically linked Ghostty terminal engine is now the only terminal
  engine, on every platform including macOS Apple Silicon. It is always linked
  and always used.

- The pinned `libghostty-vt` archive moves to Ghostty `f2d5758f` built with Zig
  0.16.0 on all three platforms. OSC 7 and the clipboard protocols are now
  decoded by libghostty itself instead of a Paneflow-side router; clipboard
  writes keep the same 100 KiB budget.

- `read_pane` over the MCP bridge returns the screen, not just the scrollback.
  `surface.read` returned the retained history, which stops at the viewport by
  design, so a pane running a full-screen TUI (where every agent CLI lives)
  read as empty. The response is now the history followed by the screen the
  program is currently painting, read through libghostty's formatter so
  soft-wrapped lines rejoin. The two halves do not overlap.

- Clicking a `.md` row in the Files sidebar opens it in the diff dock's editor
  as source, like every other file, instead of spawning a rendered markdown
  pane. The dock's highlighter already carries the markdown grammars. The
  markdown drag-to-pane gesture goes with it: a pane accepts a session drag and
  a pane drag only. Rendered markdown panes still open from a terminal OSC path
  click and still restore from a session.

- The Files sidebar rail is scoped to the tab that opened it. It was mounted
  outside any mode branch, so it survived into Review and Settings where its
  rows open nothing, and a single app-level flag put it in front of every
  sibling tab.

- macOS: the native window material is dropped in fullscreen, which moves the
  window onto its own Space with a black backdrop, leaving AppKit's
  behind-window material nothing to sample and the blur a flat, dead tint.
  Tiled and maximized windows stay in the desktop Space and keep a live blur.

- macOS: `gpui_macos`'s text system is pinned to `error` in the default log
  filter, since it emits per-glyph fallback warnings that flooded the default
  `warn` level during normal rendering. `RUST_LOG=info` still overrides it.

- Building from source now needs Rust 1.98.0, pinned in `rust-toolchain.toml`.
  Shipped binaries are unaffected.

### Removed

- The "Close window" shortcut action is gone. Paneflow only ever opens one
  window, and the action ran exactly the same code as Quit, so it was a second
  name for quitting that no default bound and no menu offered. The window's own
  close button and the window manager still close it.

- The Alacritty terminal backend and the `terminal.backend` setting are gone.
  There is no second parser and no runtime fallback: a `"backend"` key left in
  `paneflow.json` is ignored, and a Ghostty startup failure is now reported in
  the pane instead of silently switching engines. The `--no-default-features`
  recovery build no longer exists either, so Intel Macs (`x86_64-apple-darwin`)
  and Windows ARM64 (`aarch64-pc-windows-msvc`), which have no pinned Ghostty
  archive, can no longer be built.

### Fixed

- Settings > Shortcuts no longer lags with every section open. The page laid
  out all ~90 rows on every repaint, offscreen ones included, and since each
  row highlights on hover, moving the pointer across the list was enough to
  redraw the whole thing. It now renders only the rows the viewport shows, and
  filters when the query or the fold state changes rather than once per frame.
  A repaint of the fully expanded page went from 6.2 ms to 0.3 ms here.

- A configured `scrollback_lines` is honored. The line budget was passed to the
  terminal engine but its byte budget was not, so an 80-column pane pruned at
  roughly a thousand rows whatever the setting said.

- `OSC 4` color queries answer with the active theme. The renderer painted the
  theme while the engine answered from its own built-in palette, so a program
  asking what color 1 is got an answer the screen contradicted. Indexed colors
  written by a program now resolve against the theme too, and follow a theme
  change.

- An `XTGETTCAP` query for the terminal name answers `xterm-256color` instead
  of failing, which is what the PTY exports as `TERM`.

- `CSI 0 q` resets the cursor to the configured shape and blink rather than the
  engine's built-in default.

- Reopening a closed pane restores its scrollback with colors, styling and
  hyperlinks intact, instead of replaying it as plain text.

- Double-click and triple-click selection, and the cell a drag lands on, are
  now resolved by the terminal engine: a drag ending past the middle of a cell
  includes it, as it does in every other terminal.

- The sidebar inline rename accepts keystrokes again, on every platform. Both
  the workspace row and the tab row now host a real text field with a caret,
  selection, IME and clipboard, focused when the rename opens: it commits on
  `Enter` or when the focus leaves it, cancels on `Escape`, and hands the focus
  back to the active pane. Refs #32.

- Rebinding a shortcut was broken on every platform. A recorded chord was
  persisted through `Keystroke::to_string()`, the `Display` impl, rather than
  the `-`-separated syntax `Keystroke::parse` reads back, so a rebind stored a
  chord no keypress could match while displacing the default it replaced. A
  binding you rebound in an earlier release is still stored broken: rebind it
  once to fix it.

- A pane no longer inherits the host terminal's identity. `CommandBuilder` seeds
  a pane's environment from Paneflow's own and removing a key from the assembled
  map cannot unset an inherited name, so only an `env_remove` at the spawn
  boundary fixes it. An inherited `WT_SESSION` makes Claude Code disable OSC 9;4
  outright and an inherited `TMUX` makes it wrap notifications in multiplexer
  passthrough libghostty does not unwrap, so launching Paneflow from Windows
  Terminal or from inside tmux silently lost both channels in every pane. The
  launching agent session's `CLAUDE_CODE_SESSION_ID` leaked the same way.

- The detached diff dock is keyed on the tab, not the workspace. Two tabs of the
  same folder shared one dock, so opening it in one tab opened it in its
  sibling, with that sibling's tabs and last diff snapshot. Closing a background
  tab also leaked the parked dock and the terminals it held.

- The diff dock clamps its width to the room the main panel has. Opening a right
  rail narrowed the panel under a dock sized for the wide one and the dock
  pushed its right edge past the panel's clip. The stored width is now a
  preference fitted into the live width, and nothing is written back, so the
  dock returns to full width when the rail closes.

- The mouse encoder no longer clears its motion deduplication on every event, so
  a program in mouse-tracking mode stops receiving redundant motion reports.

## [0.9.0] - 2026-08-26

### Added

- A tab level between the workspace and the layout. A workspace owns a list of
  tabs, each carrying the layout tree the workspace used to carry, with per-tab
  zoom. The CLI sidebar workspace row becomes a collapsible folder and each tab
  a child row with inline rename, hover actions and reordering by id. New
  bindings `secondary-]` (`next_tab`) and `secondary-[` (`previous_tab`);
  `secondary-alt-t`, `secondary-w` and `secondary-tab` keep their meaning.
  Workspace tabs cap at 32.
- Editable `File` tabs in the diff dock, backed by a `ropey::Rope` loaded
  off-thread, incremental tree-sitter highlighting shared with the diff, native
  input and IME, undo and redo, save with a modified marker, and a conflict path
  for a file an agent rewrites underneath. File tabs cap at 8. New bindings
  `secondary-g` (file tab) and `secondary-j` (terminal tab), scoped off shells
  and text surfaces.
- The diff dock is reachable from a CLI pane. A `git-pull-request` button in the
  pane header toggles it on the pane's workspace root.
- The files sidebar opens any file, not just markdown, and filters as you type.
  Rows the editor would refuse stay dimmed but clickable, so the refusal is
  stated inside the tab.
- Theme presets: Paneflow, Vercel, Claude and Cursor, each in a light and a dark
  variant. `theme` stores the resolved variant; pre-preset names still resolve
  through an alias table. Settings, Themes leads with three full-bleed window
  mockups and a live terminal sample painted from the active theme.
- New `reduce_motion` config key (Settings, Themes, Preferences). When enabled,
  hover transitions settle instantly and the primary sidebar toggles without the
  slide.
- Panes that do not hold focus now fade to 70% opacity when a workspace holds
  more than one pane. Tune or disable it with `unfocused_pane_opacity` (`0.15`
  to `1.0`, `1.0` disables). The tab bar, attention glow, broadcast stripe and
  Composer stay at full contrast.
- `surface.*` IPC methods export a stable `workspace_id` and accept it as an
  optional parameter; a surface outside the requested workspace is rejected with
  `invalid_params`. Omitting the parameter keeps the previous behavior.
- `list_panes` over the MCP bridge names the holding tab.
- CLI panes float as continuous-corner cards, with matching row skins and
  delayed tooltips. A Linux-only application icon ships alongside.

### Changed

- Session schema v2. A workspace session carries a list of tab sessions rather
  than a single layout tree. v1 files are migrated on load, not rejected.
- A pane holds one surface. The in-pane tab strip gives way to a card header
  with the surface name, the agent pill and the actions.
- `BoundedOutput` fails with `ProcError::OutputLimitExceeded` instead of
  returning partial data with a truncation flag. Editors and file managers
  launched from Paneflow are spawned detached, backed on Windows by a job
  object.
- Find-in-buffer in the terminal is chunked, cancellable and budgeted, and the
  agent identity is declared at launch instead of discovered by scanning.
- GPUI is pinned back to upstream `zed-industries/zed` and the Paneflow fork is
  retired; only `gpui` and `gpui_platform` remain declared. Affects builds from
  source only.

### Removed

- The Agents view, its sidebar, bottom panel, view actions and project store.
  The mode switch drops to CLI and Review, and the `secondary-shift-a` binding
  is removed. A `session.json` from an older build restores in CLI mode with its
  workspaces intact. The CLI mode tab is now named "Agents".
- The agent identity pill and the Files sidebar button from the pane header,
  Rename from the workspace context menu, word-level intra-line highlighting in
  the diff, the `paneflow-acp` crate, and the Zed markdown global-theme
  bootstrap.

### Fixed

- Windows: the title bar minimum height matches the Win11 caption strip.
- Codex 0.149.1 user turns are read correctly and subagent rollouts are dropped.
- Synthetic Claude records stay out of sidebar titles, project slugs with
  trailing separators are normalized, and bound Claude sessions are resumed
  instead of re-minted.
- The launching agent session's environment markers are stripped from child
  PTYs, and every conflict-watcher wake in the code editor stays on the view's
  thread.
- The branches popover stays anchored while its list scrolls, the delete and
  clear icons paint instead of leaving blank space, and the tab-cycling chord
  assertion is platform-aware.

### Security

- Telemetry capture is gated behind a closed event schema. `TelemetryEvent` is
  now the only way to name an event or attach properties and the client owns the
  reserved keys, so the no-PII rule is held by the type system rather than by
  review. The queue is bounded on event count and serialized bytes, with an
  explicit shutdown flush deadline.
- The agent-config lease ownership bit is stored outside the locked file.

## [0.8.1] - 2026-07-21

### Changed

- Windows 10 1809+ and Windows 11 x64 builds now select the statically linked
  Ghostty terminal engine for new sessions when `terminal.backend` is `auto`.
  Explicit `ghostty` remains available for diagnosis and `alacritty` remains
  the immediate rollback. A Ghostty startup failure can fall back once before
  child spawn; live sessions never switch backend. Linux keeps its existing
  Ghostty selection, macOS remains on Alacritty, and persisted workspace and
  session formats are unchanged.

## [0.6.2] - 2026-06-24

Patch release focused on Windows trust and cleaner agent terminal startup.

### Changed

- Windows release builds now Authenticode-sign `paneflow.exe` before packaging
  the MSI, then sign the MSI as well. This makes the installed executable
  verifiable by Smart App Control instead of relying only on installer trust.
- Agent panes spawned through `paneflow up`, `paneflow flow`, and IPC now carry
  an explicit terminal surface profile into the app.
- PowerShell agent panes now start with `-NoProfile`, avoiding user profile
  startup noise while preserving normal PowerShell behavior for regular panes.

## [0.6.1] - 2026-06-24

Patch release focused on keeping long-running multi-agent work leaner and less
surprising after the Paneflow Conductor release. It also closes two macOS/UI
paper cuts from the issue #11 feedback loop and polishes toast feedback across
the app.

### Added

- Memory-oriented terminal surface profiles. Normal terminals keep the existing
  10,000-line scrollback default, while agent, Review, and cold cached terminal
  surfaces are capped at 4,000, 2,000, and 1,000 lines respectively.
- A memory smoke-test runbook covering the 6-8 agent workload, Review and
  Agents diff navigation, IPC bursts, and the OS verification gaps that must be
  called out explicitly.

### Changed

- Multi-agent retention is now structurally bounded instead of relying on
  process memory staying friendly. Agent terminal hot cache, bottom terminal
  retention, session sidebar rows, attribution matches, closed-pane scrollback,
  diff rows, raw diff file reads, and GPUI-bound IPC requests now have explicit
  caps.
- Hidden Review columns and closed Agents diff panels release their loaded row
  models, display caches, offsets, attribution data, and exited review-terminal
  references. Running review terminals are protected: Paneflow asks you to close
  them before hiding the column instead of silently killing work.
- IPC requests headed for the GPUI thread now use a bounded queue with
  backpressure, and each UI tick drains a bounded number of live and cancelled
  requests. Busy clients get a clear retryable overload error instead of
  letting request memory grow without a cap.
- Notification toasts use icon assets, tighter sizing, clearer action buttons,
  and error-style detection for failure messages.

### Fixed

- The sidebar's CLI / Review / Agents switch now stays visible as persistent
  primary navigation, with Settings moved to a compact utility button. Switching
  modes also closes the Settings popover so the footer state stays predictable.
- macOS GUI launches that inherit the filesystem root no longer create a fresh
  implicit workspace at `/` with a generic `Terminal 1` label. New implicit
  launches fall back to the home directory, and legacy restored `Terminal N`
  root workspaces are repaired without affecting explicitly requested root
  terminals.
- macOS native menu items stay enabled across CLI, Review, and Agents modes by
  registering app-global fallback handlers for the menu actions.
- Linux shim size budgets were rebaselined after the release-min helper binary
  grew from the conductor work, keeping CI focused on real size regressions.

## [0.6.0] - 2026-06-21

Paneflow Conductor. Paneflow becomes a control plane for a fleet of CLI coding
agents running side by side in panes. A new public `paneflow` CLI discovers,
reads, drives, and waits on those agents over the local IPC socket, never by
scraping the screen, and a harness-agnostic conductor SKILL lets any agent
(Claude Code, Codex, OpenCode, Gemini, ...) drive the others. Cross-platform:
Linux, macOS, and Windows over the named-pipe transport.

### Added

- The `paneflow` fleet CLI. `ps` / `ls` discover the running agents and the
  panes themselves; `status` / `read` / `search` inspect one agent's live state
  and scrollback; `send` dispatches a prompt (pre-filled by default, `--submit`
  to auto-submit, `--broadcast` to fan out across matching panes); `wait` and
  `watch` block on events instead of polling; `up` spawns agents from a
  declarative `paneflow.workspace.toml`; and `flow run` executes a declarative
  spawn -> wait -> feed -> review pipeline. Target any pane by `surface_id`,
  name, `cmdline:<substr>`, or `cwd:<path>`. The MCP tool names (`list_panes` /
  `read_pane` / `search_pane`) are accepted as aliases, and a genuinely unknown
  verb exits non-zero with an actionable error instead of opening a stray GUI
  window.
- Hooked agents with an authoritative state machine. Agents launched through
  `up` / `flow` (or carrying a hook integration) are tracked turn by turn: their
  `state` (`thinking`, `waiting_for_input`, `finished`, `errored`, `stalled`,
  `idle`, or `unknown_running`) is real, their `ai.stop` / `ai.notification`
  events fire, and their `last_result` is exposed. A self-diagnosing hook
  installer reports `hooked` plus a `reason` in the fleet, so an agent that was
  only spotted by a process scan reads `unknown_running` rather than faking a
  derived state.
- An outbound IPC event bus. `events.subscribe` streams `ai.*` transitions and
  surface changes, which `paneflow watch` renders as one JSON event per line
  with a 30s heartbeat. `wait --idle` blocks on output quiescence via the
  monotonic `output_generation` counter; `wait --pattern` blocks on a
  baseline-aware sentinel (it matches output produced after the wait starts, not
  the prompt echo); `--all` / `--any` gate across many panes at once.
- Deterministic auto-submit. `send --submit` wraps the prompt in bracketed paste
  and sends the carriage return as a separate, calibrated write, then confirms a
  hooked agent's turn actually started via `output_generation`. If no turn start
  is confirmed it exits non-zero instead of returning a false `submitted:true`.
- Structured inter-agent context. A turn's `last_result` is backfilled
  off-thread from the Stop-hook transcript, so a full-screen (alt-screen) TUI's
  report is captured in full rather than truncated to the viewport, and
  `send --report-file <path>` appends a precise file contract so an agent writes
  its complete report to disk and prints `REPORT_DONE <path>`.
- AI access controls under Settings > AI Agent. An `ai_unrestricted` free-access
  toggle sanctions CLI auto-submit and traced writes; an `ai_injection_fence`
  wraps `read` output in an `<untrusted_terminal_output>` fence (drop it with
  `read --raw` only when you trust the source). Writes are refused with a clear,
  actionable error unless free access is on or `PANEFLOW_IPC_SCRIPTING=1` is set.
- The harness-agnostic **Paneflow conductor** SKILL: a shell-only playbook for
  driving the fleet (discover -> read -> wait -> dispatch -> hand back), plus a
  committed `examples/review-pipeline.flow.toml` worked cross-vendor
  implement -> review pipeline to copy from.

### Changed

- The event bus streams over Windows named pipes through a `PeekNamedPipe`
  liveness guard, falling back to a bounded `output_generation` clock where a
  transport cannot tick subscriptions. The `paneflow` client resolves the
  build-profile socket path and honors `PANEFLOW_SOCKET_PATH`.
- The inter-agent context blob is written owner-only (0600/0700). The
  Thinking-stuck watchdog tightened to 60s, and a pane's label is applied
  atomically at spawn so it never flashes the generic agent name first.
- Em dashes were normalized to ASCII hyphens across the repo. A new `ABOUT.md`
  project overview landed, and the fleet / events / flow control-plane surface is
  documented under `docs/`.

### Fixed

- macOS: the parent-death reaper is guarded against PID reuse, and the shim adds
  an orphan guard (Windows gets a Ctrl+C `ai.stop`).
- A stale persistent hook is now ignored in favor of a project-local install.
- The Agents environment toolbar no longer covers the embedded CLI (a top band
  is reserved), and per-file horizontal scroll is restored in the diff body.
- Windows: the console-subsystem binary is kept (only the lonely GUI console is
  shed), the workspace test suite passes natively, and the macOS DMG and process
  unit tests are made cross-platform.

## [0.5.9] - 2026-06-18

A review-workflow release. The Agents diff dock and the Review view now render
through one shared diff pipeline, the review loop is fully keyboard-driven, and
the Review attribution badge can show which agent wrote a change alongside an
estimated, fully local token cost.

### Added

- Keyboard-first review loop. `]` / `[` jump between hunks, `u` toggles the
  unified/split view, `s` toggles cross-column scroll sync, `Esc` dismisses,
  and `a` acts on the focused hunk. Bindings are scoped to
  `DiffView && !Terminal && !TextInput` so an embedded review or shell terminal
  and the base-branch filter input keep their own keystrokes, and they are
  remappable through the action registry.
- Per-hunk act-on-hunk actions in the Review view, with prompts pre-filled into
  a freshly launched review CLI rather than auto-submitted.
- Agent attribution and estimated cost on the Review badge. Per-session token
  usage is folded across assistant turns by the Claude Code, Codex, and
  OpenCode scanners, and a build-time-embedded, versioned pricing table turns
  it into an estimated cost. It is 100% local with no network lookup; unknown
  models show their token counts with no fabricated cost.
- A `review_prefill_delay_ms` setting (default 2000 ms, clamped to
  [250, 10000]) with a `-` / `+` stepper under Settings > AI Agent > Review,
  tuning how long Paneflow waits before auto-typing a prompt into a freshly
  launched review CLI. The clipboard fallback keeps any value safe.

### Changed

- The Agents diff dock now renders through the same `DiffElement`, git pipeline,
  and row model as the Review view. The bespoke horizontal-scroll state was
  replaced by a single shared scroll handle, and the monolithic diff view was
  split into focused submodules (loader, scroller, interaction, review,
  attribution, render).
- New-chat thread titles are now derived from the on-disk session ai-title
  instead of staying on the generic agent label. Each Claude thread is bound to
  a forced `claude --session-id <uuid>` minted at creation so it maps 1:1 to its
  session file (resuming the same id appends, so a restart continues the same
  session); at turn end the polished ai-title is backfilled into the sidebar row
  off the main thread. A manual rename locks the title against later OSC updates
  and backfills. Every session id is re-validated before it reaches the command
  line, so a tampered `session.json` cannot inject an argument.

## [0.5.8] - 2026-06-17

An Agents sidebar cleanup. Thread status is now driven solely by the agent
hook lifecycle (Claude Code / Codex shims), removing the output-activity
heuristic that lit a "thinking" spinner from raw PTY traffic and produced
false positives. The environment panel also sits flush against the right edge.

### Changed

- Agents thread status now comes only from `ai.*` hook frames. The fallback
  heuristic that inferred "thinking" from PTY output bursts (for agents without
  a hook integration, such as OpenCode, Pi, and Hermes) is gone: it lit false
  spinners on dev-server output streaming under a bare-shell thread and on TUI
  redraws, and never matched the precise hook lifecycle that the Claude Code and
  Codex shims already provide.

### Fixed

- The Agents environment panel now sits flush against the right edge, tightened
  from a 38px to a 12px inset now that nothing reserves the gutter.

## [0.5.7] - 2026-06-17

A macOS reliability pass. The headline is the DMG self-updater, which froze
on every attempt because the codesign Team-ID pin silently failed; this also
relights the workspace agent dot, resolves bare configured shells under a GUI
launch, and stops a spurious "shell may have exited" warning. The pid-0 guard
lands on Linux too; the rest is macOS-only or dev-only.

### Fixed

- The DMG self-updater no longer freezes on macOS. The codesign Team-ID pin
  passed its requirement as a separate `-R <req>` argument, which macOS 15+/26
  read as a *file path*: codesign tried to open the inline requirement text as
  a file and aborted, so every DMG update failed and the updater stalled at the
  three-strikes "Update keeps failing" toast. The requirement now uses the
  attached `-R=<req>` form (a single argv element) that every supported macOS
  parses as inline requirement source.
- The workspace card now lights its agent dot on macOS again. `proc_listchildpids`
  returns zero children for an unprivileged caller on modern macOS, so the
  per-node subtree walk found nothing. Agent detection now builds a
  parent-to-children map from `proc_bsdinfo.pbi_ppid` once per scan and walks
  it breadth-first, mirroring the existing Linux fallback.
- A bare configured shell name (e.g. `"pwsh"`) is now resolved under a GUI
  launch whose inherited PATH omits `/opt/homebrew/bin`, instead of silently
  falling back to `/bin/sh`. After the PATH search misses, Paneflow probes the
  well-known Unix install dirs (Homebrew prefixes and system dirs), the macOS
  parallel to the Windows well-known-location probe.
- Display-only terminals no longer probe a bogus process. A display-only pane
  has no real PTY (`child_pid == 0`); on Linux that meant reading `/proc/0/cwd`,
  and on macOS `proc_pidinfo(0, …)` targeted the kernel swapper, failed with
  EPERM, and spammed a misleading "shell may have exited" warning on every poll
  tick. The cwd probe now bails before the syscall, matching the existing
  foreground-command guards on every platform.
- Debug builds no longer warn about running outside a `.app` bundle. A
  `target/debug/` binary is never inside a bundle (the expected dev path), so
  that message is now logged at debug level in debug builds; release binaries
  running outside a bundle still warn, since that is a genuine ad-hoc extraction
  worth surfacing.

## [0.5.6] - 2026-06-16

The Agents git diff dock becomes resizable and scrolls each file on its own,
and every diff surface in the app now draws from one color source.
Cross-platform.

### Added

- The Agents git diff dock is now resizable: drag its left edge to widen or
  narrow it. The width is clamped between a readable floor and a
  window-friendly ceiling so the dock can never swallow the terminal column or
  shrink below a usable code width.
- Each file in the Agents diff dock now scrolls horizontally on its own, so a
  long line in one file no longer drags the short files into the blank. Files
  that overflow grow a per-file horizontal scrollbar (click the track or drag
  the thumb) and accept horizontal wheel scrolling, while vertical scrolling
  stays shared across the dock.

### Changed

- Every diff surface now reads its +/- colors from a single shared source:
  Codex green/red on dark themes, the theme's version-control colors on light
  themes. The Agents diff dock, the Diff/Review view, the CLI workspace sidebar
  diffstat and the diff sidebar previously each inlined their own hex and could
  drift apart; they are now guaranteed to match.
- The Agents environment toolbar's editor split-button now shares the rounded
  radius of the toggle buttons beside it.

## [0.5.5] - 2026-06-16

The Agents view gains a Codex-style environment surface, and the CLI tab strip
is restyled to match it. Cross-platform.

### Added

- An environment card in the Agents view. It carries a per-repository git branch
  picker (a live-filtered, focus-trapped search field that also names a new
  branch) and an external-editor selector that reuses the same editor list and
  logos as the General settings tab. The card is scoped to the active thread's
  working directory, so project threads and free chats can each point at their
  own repository.
- A full-width bottom terminal dock in the Agents view, toggled from the
  environment toolbar. It hosts a tab strip of shell terminals: open as many as
  you like with `+`, close each one independently, and drag the dock's top edge
  to resize it. Every terminal is a real PTY whose scrollback and I/O survive tab
  switches and closing or reopening the dock, so coming back is always warm.
- A right-side git diff dock in the Agents view. It renders an off-thread diff
  snapshot for the active thread's working directory, with a unified or
  side-by-side split view, per-file fold state that survives re-renders, and an
  uncommitted-files count surfaced from `git diff --shortstat`.

### Changed

- The CLI multiplexer's terminal tabs are now floating, rounded chips instead of
  full-height bordered tabs. The active chip lifts on a whisper of the text
  color, inactive chips wash in on hover, and the chrome separators are gone, so
  the strip melts into the terminal body and speaks the same tab language as the
  new Agents bottom dock.

## [0.5.4] - 2026-06-16

A visual polish pass on the app chrome plus two Windows session fixes. The
chrome refresh lands on every platform; the session and title-bar fixes are
Windows-only.

### Fixed

- The agent-sessions sidebar now populates on Windows. Claude Code, Codex and
  opencode sessions for the open workspace were never listed because three
  things were wrong at once: the project-directory slug kept the drive
  letter's `:` (so `C:\dev\paneflow` looked for `C:-dev-paneflow` instead of
  the real `C--dev-paneflow`), the working-directory filter was case- and
  separator-sensitive, and the active terminal's cwd was never seeded on
  Windows. All three are fixed, so the sidebar resolves the same sessions your
  agent CLIs actually wrote.
- Terminal tabs and Agents threads no longer take the shell's own path as
  their name on Windows. PowerShell and cmd briefly title their window with
  their executable path (e.g. `C:\Program Files\PowerShell\7\pwsh.exe`) before
  your profile runs; PaneFlow now ignores a title that is merely a path to an
  `.exe` and keeps the real label.

### Changed

- A chrome refresh across the sidebars, title bar, context menus and settings.
  Hovered and selected rows now share one slightly brighter translucent
  material (closer to Codex/OpenAI's soft highlights), drop-shadows are gone
  for a flatter look, and the docked sessions and files rails use the same
  native window material as the rest of the app instead of a flat dark fill.
  Corner radii are unified across cards, rows and settings controls.
- Quieter logs. A failed update check from a transient network or GitHub
  hiccup, and a diff column superseded by a newer load, now log at debug
  instead of warn; only an actionable update failure (a persistent 4xx) still
  warns.

## [0.5.3] - 2026-06-15

A Windows quality pass: new terminals now open in the right directory, the
font picker is wired end-to-end, and two stray-window/log annoyances are gone.
No changes on Linux or macOS.

### Added

- Font picker on Windows. The Settings font list was empty on Windows because
  family enumeration was never implemented; it now enumerates installed
  fixed-pitch families via GDI (`EnumFontFamiliesExW`), alongside the fonts
  PaneFlow embeds. GDI is used only for discovery; GPUI/DirectWrite still does
  the rendering.
- Cascadia Mono as the Windows default font. A fresh install now defaults to
  the system Cascadia Mono, matching Windows Terminal, instead of the embedded
  IBM Plex Mono. Linux and macOS still default to the embedded mono, which also
  stays available everywhere as the fallback. Pick any installed font (or
  return to the default) from the Settings list.

### Changed

- The font-family picker moved from the Themes page to the Terminal page, next
  to font size, line height and ligatures. Searching "font" in Settings now
  jumps to the Terminal page, and the Themes page is theme-only.

### Fixed

- New terminals open in the workspace directory on Windows. Opening a new tab,
  splitting a pane, or duplicating a tab spawned the shell in
  `C:\Program Files\PaneFlow` (the install directory) instead of the project
  folder, because Windows can't introspect a child process's working
  directory. New panes now fall back to the workspace's own root, so every new
  terminal lands where you'd expect.
- No more console window flashing on Windows. Background helpers PaneFlow runs
  (git status polling, agent CLIs, MCP probes) each briefly popped an empty
  console window; they now spawn with `CREATE_NO_WINDOW`.
- No more spurious warning when a Windows shell closes. Typing `exit` logged a
  harmless-but-noisy `TerminateProcess failed` warning on every shell close;
  PaneFlow now detects the already-exited child and skips the kill path.

## [0.5.2] - 2026-06-15

A Windows hotfix: the in-app updater now works on MSI installs. No changes on
Linux or macOS.

### Fixed

- Windows self-update. Clicking "Update" on an MSI install failed with "HOME
  environment variable is not set" and never updated. The running binary's
  install location was misdetected - `std::fs::canonicalize` returns the
  extended-length `\\?\C:\…` path on Windows, which did not match
  `%ProgramFiles%`, so the install was classified as unknown and the updater
  fell back to the Linux tar.gz path (which reads `$HOME`). MSI installs are
  now detected correctly and the update runs through msiexec end-to-end. As a
  safety net, an unknown install on Windows no longer routes to the Linux
  updater either.

  Note: because the currently-running build carries the old, broken detection,
  it cannot self-update to this fix - install the 0.5.2 `.msi` manually once
  from the releases page, and the in-app updater will work for every release
  after it.

## [0.5.1] - 2026-06-15

A Windows polish patch on top of 0.5.0: the app and installer now carry the
right icon, and the stray console window is gone. No changes on Linux or macOS.

### Fixed

- No more stray console window on Windows. paneflow.exe is now built as a
  GUI-subsystem binary, so launching it from Explorer, a shortcut or the Start
  Menu no longer opens an empty extra terminal window beside the app. The
  scriptable CLI (paneflow mcp install, paneflow ls, --version, …) still works:
  the process re-attaches to the parent console when started from a terminal.
- The paneflow.exe icon in Explorer. The bare executable embedded no Windows
  resource and fell back to the generic Windows icon; it now ships the same
  multi-resolution PaneFlow icon as the installer.
- The Windows installer icon. The 0.5.0 MSI still showed the old logo on its
  Start Menu shortcut and Add-or-Remove-Programs entry - the WiX icon was the
  one output the new-logo regeneration had missed. It is now regenerated from
  the new logo, and the icon pipeline mirrors it on every run so it can no
  longer go stale.

### Documentation

- Refreshed the Windows install docs for the signed v0.5.0 .msi: the native
  installer is now documented as an available path (WSL2 kept as the
  alternative), with a SmartScreen "Run anyway" walkthrough (publisher:
  StriveX) and signature-verification steps, replacing the stale "no native
  build / Q3 2026" framing across the docs.

## [0.5.0] - 2026-06-15

This release brings Paneflow to Windows and lands a ground-up redesign of the
app shell.

### Added

- Windows support. Paneflow now runs on Windows 10 and 11. The title bar
  carries native Windows 11 caption buttons and a full-width inset panel, new
  terminals default to PowerShell, and live agent-status updates are delivered
  reliably over named pipes.
- Inline settings. The settings window is replaced by a Codex-style settings
  surface embedded directly in the app, built on a shared set of select,
  toggle and card primitives, with every page rebuilt on those controls.
- The PaneFlow Light theme returns, paired with a light app shell, and the
  window backdrop now seeds itself from the active theme mode.
- Configurable font fallbacks. A user-editable font_fallbacks list lets you
  control the monospace fallback chain.

### Changed

- Cockpit chrome redesign. A reworked window chrome with a native backdrop,
  title-bar Files and Help menus, a Profile menu, and a sidebar toggle. The
  title bar now spans the full window width on every desktop platform.
- One menu language across the app. The title-bar dropdowns, the workspace and
  agents context menus, the theme picker, and the diff scope, project, branch
  and base pickers all share a single elevated surface and select-row style.
- The agent launcher is laid out as a grid of filled tiles, and the agents
  sidebar search field matches the settings search pill.
- The About dialog is restyled as a native app dialog, and hover backgrounds
  align with the active selected state.
- The option-as-meta default is now platform specific.

### Fixed

- Self-update reliability across platforms: the macOS app bundle relaunches
  correctly and handles translocation, AppImage installs are detected via
  $APPIMAGE with the right package-manager routing, the Fedora upgrade path
  refreshes its metadata first, and a mismatched-signature install surfaces a
  clearer hint.
- Terminal teardown is guarded against PID reuse and works on kernels built
  without CONFIG_PROC_CHILDREN.
- The GUI now adopts the login-shell PATH on launch, so tools on your shell
  PATH are found when Paneflow is started from a launcher.
- Turn-end desktop notifications carry the Paneflow icon, and widget text
  keybindings are re-registered on every keymap apply.
- Linux packages depend on fontconfig so the settings font picker is
  populated.

## [0.4.4] - 2026-06-11

### Changed

- The in-pane find bar is now a real editable field. It hosts the same text
  input the agent sidebar uses, so opening a search puts a live caret in the
  field with selection, IME and clipboard support, and the query updates the
  match list as you type. Its chrome follows the active theme (One Dark /
  PaneFlow Light) instead of a fixed palette, with search, regex, fleet,
  previous, next and close controls, and a status line that reads the match
  position, an empty result, or an invalid pattern.
- Every agent other than Claude Code now shows the same rotating arc the agent
  sidebar uses while it is thinking, in a soft neutral grey, replacing the
  Codex-style pulsing dots. Claude Code keeps its own glyph spinner and salmon
  identity colour.

## [0.4.3] - 2026-06-11

### Added

- Composer: a bottom-anchored multi-line input (secondary-shift-space) over
  the focused pane. Enter pre-fills the agent through bracketed paste
  without submitting, so the prompt is yours to review before it is sent;
  secondary-enter pre-fills and submits in one keystroke.
- Named broadcast groups: assign panes to a group (secondary-shift-b to
  toggle membership, secondary-shift-m for the picker), each marked by a
  3px coloured edge stripe. The Composer fans one prompt out to every live
  member of the active group and shows a transient recap of who received
  it, so a broadcast is never silent.
- Queued prompts for busy agents: a prompt sent to a generating agent is
  held ("1 queued" tab chip) and flushed automatically on that session's
  next idle transition, instead of being dropped or spliced into the
  running turn.
- Attention Queue (secondary-shift-k): a single overlay listing every agent
  waiting for input across all workspaces, with its question and how long
  it has waited, longest-waiting first. Enter warps straight to that pane.
- Launch Pad (secondary-shift-l): worktree, split, agent launch and
  first-prompt prefill in one gesture.
- Agent status beyond Claude Code and Codex: the sidebar states, tab dots
  and notifications now apply to any agent CLI launched through the shimmed
  PATH, identified by its binary name; an unrecognized tool is reported as
  itself instead of being mislabeled as Claude.
- Scrollbar match rail: an active search projects every match as a tick on
  the scrollbar track (decimated to the pixel grid, so 10 000 matches cost
  the same as 10), with the existing proportional track click to jump.
- Fleet grep: from any pane's find bar, the "Fleet" toggle (or Alt+F) runs
  the same query across every pane of every workspace off the render
  thread, lists the matching panes with counts, flashes a transient match
  badge on their tabs, and Enter teleports with the local search pre-armed.
- Per-pane font zoom: Ctrl+= / Ctrl+- / Ctrl+0 (Cmd on macOS) change the
  focused pane's font size by 1 px steps within 8-32 px, with the PTY grid
  reflowing like a window resize. Persisted per pane across restarts;
  panes without an override keep following the global setting.

- Fleet observability: the port/process scan now attributes results to each
  pane. Tabs show a compact identity pill for the agent CLI running inside
  (PID-detected across 16 known agents, persisted across restarts as a
  dimmed "last known" until confirmed) and per-pane port badges, clickable
  when the port belongs to a frontend dev server. When a pane announces a
  URL whose port is actually owned by another pane, its badge turns into an
  alert naming the owner.

- Errored agent state: when an agent CLI launched through the shimmed PATH
  exits non-zero, its session turns red (tab dot + sidebar badge) and the
  desktop notification says "agent exited (exit N)" instead of a false
  "agent finished". Human interrupts (Ctrl+C, pane close, external kill)
  still count as finished, never as errors.
- Stalled agent detection (on by default): a thinking agent that emits no
  hook activity for 5 minutes is flagged "stalled" in the sidebar, with one
  desktop notification per stall episode. Threshold configurable via
  `agent_stall_threshold_secs`; kill switch via `agent_stall_detection`.

### Changed

- Dev-server detection is now OS-authoritative. A port badge's clickable
  link is derived from the command line of the process that owns the
  socket, so it no longer depends on catching the dev server's banner line
  in the terminal output. The link survives an in-shell restart (nodemon, a
  plain re-run) that re-binds the port, and sustained agent output no longer
  starves the scan that picks up new ports.

### Fixed

- Agent sessions are reaped the moment their pane closes instead of
  lingering up to 30s for the periodic sweep, covering the cases where the
  exit hook never arrives (shim killed, agent started without the shim).
- A recycled process id can no longer keep a finished agent's status alive:
  a session pins its process start time, and a reused pid whose start time
  differs is treated as gone.

## [0.4.2] - 2026-06-10

### Changed

- New logo artwork. Every icon size (16-512, master 1024, .icns, .ico) is
  regenerated with a transparent keyline margin: the squircle body is
  rendered at ~80% of the canvas, the value GNOME and macOS icon grids
  converge on, so the icon no longer renders oversized next to
  spec-compliant peers in the GNOME Shell dash and macOS dock.

## [0.4.1] - 2026-06-10

### Added

- Live activity indicator on Agents thread rows: a row whose agent is
  working shows a Codex-style spinner, driven by the same `ai.*` signals as
  the pane badges.

### Changed

- Agents panel polish: stronger selected-row contrast against the rail, a
  faint hairline between rail and panel, and a 16px panel corner radius
  matching the Cli/Diff silhouette.

## [0.4.0] - 2026-06-10

### Added

- `paneflow` CLI: a scriptable control plane over the IPC socket. `ls`,
  `read` and `search` expose pane scrollback with a unified target selector;
  `new`, `select`, `split` and `focus` drive the layout; `send` feeds text to
  a pane behind a scripting gate and never auto-submits; `key` sends a single
  non-submitting keystroke; `wait` blocks on pane readiness as an
  orchestration primitive.
- `paneflow up`: declarative agent workspaces. One command builds a
  workspace from a spec (per-pane cwd, agent to launch, prompt prefill),
  backed by a `workspace.up` IPC handler.
- Worktree-per-agent: a `worktree = "branch"` field in `up` gives each pane
  its own git worktree, with `.env*` copy, an optional setup command, a
  `${port_offset}` variable for port isolation, clean teardown when the
  workspace closes and pruning of orphaned worktrees at startup.
- `paneflow flow`: a flow engine for multi-agent pipelines. `flow.toml`
  declares spawn steps with `ready.pattern` barriers, gated send steps,
  `foreach` fan-out and fan-in, `capture` to pass data between steps, plus
  validation with cycle detection, `--dry-run`, reporting, exit codes and
  state resume. Submission stays double-gated end to end.
- Attention routing: a pane whose agent waits for input glows and its tab
  shows an attention dot; the desktop notification carries the agent's
  question; `Ctrl+Shift+J` cycles to the next waiting agent across
  workspaces; hovering the pane badge peeks at the question without
  stealing focus.
- Persistent agent-notification hooks: `paneflow hooks setup` installs a
  durable hook for supported agents, `paneflow hooks status` reports each
  agent honestly, and the launch shim defers to a persistent hook instead
  of injecting an ephemeral one.
- Turn-end desktop notification when the window is unfocused.

### Changed

- Agents view rebuilt as a Codex-style cockpit: rail sections (Search,
  Pinned, Projects, Chats), free chats anchored to the home directory, a
  contextual top bar with a thread overflow menu, and unified
  selection/empty states.
- Cockpit chrome across every mode: full-height rails with a floating
  rail-confined title bar, the update call-to-action moved into the sidebar
  in Cli/Agents, a single-row Diff toolbar with the scope breadcrumb
  inline, and quieter text inputs (1px white caret).
- The sessions sidebar now follows the active workspace instead of staying
  bound to the previous one.
- "PaneFlow Light" is temporarily out of the bundled theme set pending a
  light-theme redesign; configs naming it fall back to One Dark.

### Fixed

- A literal `--update-and-exit` token passed as a CLI or hooks argument can
  no longer hijack the process into the self-updater.

## [0.3.9] - 2026-06-09

- Rebuilt the native terminal engine on upstream `alacritty_terminal` with
  rendering parity: OSC 8 hyperlinks, configurable cursor shapes, a live
  scrollbar, and faithful cursor and alt-screen input handling.
- Added PTY teardown and exit-status reporting so a closed shell reports how it
  ended, plus golden snapshot tests that lock terminal rendering against
  regressions.
- Added a Terminal settings tab and a terminal configuration block in the config
  schema and loader.
- Hardened self-update end to end: release artifacts are now signed in CI, every
  download is verified against an embedded minisign key before install, updates
  swap in atomically with crash recovery, and an unsigned build refuses to
  self-update.
- Added per-platform update verification: macOS codesign and spctl gating with
  Team ID pinning, Windows Authenticode through WinVerifyTrust, hardened tar.gz
  and AppImage extraction, and native host architecture detection for Rosetta
  and WOW64.
- Eliminated panics on untrusted input across session restore, config parsing,
  IPC, date handling, and layout, replacing defensive indexing with fail-safe
  accessors.
- Bounded every external surface against resource exhaustion: the IPC server
  caps line size, concurrency, and idle time; external subprocesses run under a
  timeout with a watchdog; ingress and DoS caps are centralized in one module.
- Moved blocking work off the render thread: session saves, git diff stats,
  config loads, font enumeration, and the recursive file watcher now run in the
  background, with a cached config feeding every frame.
- Sanitized untrusted content paths: markdown rendering strips bidi and
  zero-width characters, git refs are stripped of control bytes before they
  reach agent prompts, and session ids are validated to block argument
  injection.
- Validated and clamped all persisted config and session input, with atomic
  write-and-rename for `paneflow.json` and symmetric bounds shared across
  session, IPC, and the config schema.
- Hardened terminal and shim lifecycle: PID-reuse guards, an environment
  deny-list and scrollback sanitization on session restore, codex flock
  serialization, and correct orphan cleanup under systemd.
- Improved Windows portability: portable shell launches, correct LOCALAPPDATA
  casing, Git for Windows PATH augmentation, and `dirs`-based home resolution.
- Reduced per-frame allocations in terminal paint, sidebar recompute, and
  layout, with memoized derivations and zero-allocation leaf lookups.
- Fixed non-US keyboard input, decoupled Alt-on-arrows from the option-as-meta
  setting, and reworked the keybindings editor to be action-indexed with
  collision detection.

## [0.3.8] - 2026-06-02

- Changed the Agents view to a terminal-only model: each thread now launches a
  CLI coding agent directly in a terminal pane with a pre-filled prompt instead
  of an in-app chat, keeping the agent in its native terminal with permission
  bypass respected exactly as the tab-bar buttons do.
- Added eleven launchable agents alongside Claude Code, Codex, OpenCode, Pi, and
  Hermes: Grok, Amp, Cursor, Gemini, Kiro, Antigravity, Copilot, CodeBuddy,
  Factory, Qoder, and Openclaw, each with its own tab-bar button, icon, and
  Settings visibility toggle.
- Each Terminal Thread now remembers which agent it launches and restores it on
  the next session.
- Removed the in-app ACP chat, its conversation timeline and composer, and the
  separate agent sign-in page; agents now authenticate in their own terminal.
- Hardened the Git diff viewer with safer working-tree reads, a shared
  generated-file skip-list, and a watcher-refresh race fix.
- Polished open-source onboarding: community-health files, issue templates, and
  README positioning on the agent cockpit and cross-platform story.

## [0.3.7] - 2026-06-01

- Added an in-app Git diff viewer with file trees, sticky headers, hunk jumps,
  gutter line numbers, per-file diffstats, and word-level highlighting.
- Added branch review flows that open selected agents in real terminal panes
  with a review prompt scoped to the branch worktree.
- Added hunk/file diff copy actions for sending precise context to agents.
- Improved Worktree branch-column behavior so deselecting a branch is explicit.

## [0.3.6] - 2026-05-29

- Added docked Agent Sessions and Files sidebars.
- Added markdown-file opening from the Files panel into an adjacent pane.
- Added drag-to-reorder tabs within a pane and drag-to-move tabs between panes.

## [0.3.5] - 2026-05-29

- Added the Paneflow MCP bridge so capable agents can read pane output through
  `list_panes`, `read_pane`, and `search_pane`.
- Added `paneflow mcp install`, `uninstall`, and `status` commands.
- Added readable pane references, persistent tab renames, and clipboard copy for
  pane references.

## [0.3.4] - 2026-05-28

- Hardened the CLI-agent subsystem for long sessions: bounded caches, parser
  limits, safer IPC behavior, better logging, and reduced retained UI state.
- Improved hot paths for markdown streaming, code highlighting, persisted-item
  collection, and activity-state computation.
- Added CI audit coverage and benchmark baselines for key performance paths.
- Changed `claude_code_bypass_permissions` to default to `false` on fresh
  installs.

## [0.3.3] - 2026-05-27

- Added multi-session tracking for concurrent Claude Code, Codex, and other
  agent sessions in the same workspace.
- Added Ctrl/Cmd-click handling for `file:line:column` references in terminal
  output and assistant messages.
- Added IPC singleton protection to prevent two app instances from racing over
  the same socket.
- Improved ACP client capability declarations for richer Codex and Claude Code
  streams.

## [0.3.2] - 2026-05-26

- Added Terminal Threads as first-class sidebar entries backed by Paneflow's PTY
  stack.
- Added editable project and thread names using the same text widget as the
  composer.
- Added background thread-title generation and title cleanup for agent-provided
  titles.

## [0.3.1] - 2026-05-26

- Maintenance release. See the GitHub compare link for the full commit list.

## [0.3.0] - 2026-05-25

- Opened the 0.3.x release line. See the GitHub compare link for the full commit
  list.

[Unreleased]: https://github.com/arthjean/paneflow/compare/v0.8.1...HEAD
[0.8.1]: https://github.com/arthjean/paneflow/compare/v0.8.0...v0.8.1
[0.6.2]: https://github.com/arthjean/paneflow/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/arthjean/paneflow/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/arthjean/paneflow/compare/v0.5.9...v0.6.0
[0.5.0]: https://github.com/arthjean/paneflow/compare/v0.4.4...v0.5.0
[0.4.4]: https://github.com/arthjean/paneflow/compare/v0.4.3...v0.4.4
[0.4.3]: https://github.com/arthjean/paneflow/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/arthjean/paneflow/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/arthjean/paneflow/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/arthjean/paneflow/compare/v0.3.9...v0.4.0
[0.3.9]: https://github.com/arthjean/paneflow/compare/v0.3.8...v0.3.9
[0.3.8]: https://github.com/arthjean/paneflow/compare/v0.3.7...v0.3.8
[0.3.7]: https://github.com/arthjean/paneflow/compare/v0.3.6...v0.3.7
[0.3.6]: https://github.com/arthjean/paneflow/compare/v0.3.5...v0.3.6
[0.3.5]: https://github.com/arthjean/paneflow/releases/tag/v0.3.5
[0.3.4]: https://github.com/arthjean/paneflow/releases/tag/v0.3.4
[0.3.3]: https://github.com/arthjean/paneflow/releases/tag/v0.3.3
[0.3.2]: https://github.com/arthjean/paneflow/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/arthjean/paneflow/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/arthjean/paneflow/compare/v0.2.17...v0.3.0
