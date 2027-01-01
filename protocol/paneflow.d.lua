---@meta paneflow

---@class paneflow
paneflow = {}

---@class paneflow.ctx
---@field surface_id integer? The surface the script, handler or timer belongs to, by the number paneflow ls, every event and every paneflow call give it
---@field pane_id integer? The pane that holds it
---@field slot_id integer? The place the pane takes in its tab, in the handler of a layout event
---@field tab_id integer? The tab that holds it
---@field workspace_id integer? The layout workspace that holds it
---@field origin "cli"|"timer"|"event"|string What started this code

---@class paneflow.timer
local timer = {}

---Stop the timer; returns whether it was active.
---@return boolean
function timer:cancel() end

---@return boolean
function timer:active() end

---@class paneflow.exec.result
---@field code integer? The exit code, nil when a signal ended the program
---@field signal integer? The signal that ended the program, on Unix
---@field stdout string? Captured output, nil when stdout = false
---@field stderr string? Captured errors, nil when stderr = false
---@field timed_out boolean True when the timeout stopped the program
---@field ok boolean True when the code is 0 and the program did not time out

---@class paneflow.exec.options
---@field cwd string? Directory to run in
---@field env table<string, string|false>? Variables to set, false removes one
---@field clear_env boolean? Start from an empty environment
---@field stdin string|boolean? Text to write to stdin, or false for no stdin
---@field timeout number? Seconds before the process tree is terminated
---@field stdout boolean|fun(chunk: string)? false discards, a function receives output as it arrives
---@field stderr boolean|fun(chunk: string)? false discards, a function receives output as it arrives
---@field text boolean? Decode output as text and turn CRLF into LF, true by default
---@field detach boolean? Keep the program running when the scope that started it ends; its output is discarded unless a function receives it

---@class paneflow.exec.handle
---@field pid integer
local handle = {}

---Wait for the program to end; nil and "timeout" when seconds pass first.
---@param seconds number?
---@return paneflow.exec.result?
---@return string? message
function handle:wait(seconds) end

---@param data string
---@return boolean? ok
---@return string? message
function handle:write(data) end

---@return boolean
function handle:close_stdin() end

---@param signal string|integer? TERM by default
---@return boolean
function handle:kill(signal) end

---@return boolean
function handle:running() end

---@class paneflow.event
---@field type string
---@field seq integer
---@field source "session"|"server" Whether it is about a terminal or a workspace, or about the server
---@field session string?
---@field surface_id integer? The terminal it is about
---@field workspace_id integer? The workspace it is about
---@field payload table<string, any> Every field of the event's data; each one is also a field of the event
---@field [string] any

---@class paneflow.layout.node
---@field type "pane"|"split"

---@class paneflow.json
paneflow.json = {}

---Encode a value; a table with keys 1 to n becomes an array, any other table an object.
---@param value any
---@param layout paneflow.json.encode.options|boolean? true for two spaces per level
---@return string? json
---@return string? message
function paneflow.json.encode(value, layout) end

---Decode JSON; null becomes nil and integers stay integers.
---@param text string
---@param opts paneflow.json.decode.options?
---@return any value
---@return string? message
function paneflow.json.decode(text, opts) end

---@class paneflow.layout
paneflow.layout = {}

---@param spec { surfaces: table[]?, command: string?, cwd: string?, name: string?, env: table<string, string>?, focus: boolean? }?
---@return paneflow.layout.node
function paneflow.layout.pane(spec) end

---Stack two nodes, the first taking ratio of the height.
---@param ratio number
---@param first paneflow.layout.node
---@param second paneflow.layout.node
---@return paneflow.layout.node
function paneflow.layout.horizontal(ratio, first, second) end

---Put two nodes side by side, the first taking ratio of the width.
---@param ratio number
---@param first paneflow.layout.node
---@param second paneflow.layout.node
---@return paneflow.layout.node
function paneflow.layout.vertical(ratio, first, second) end

---The key=value pairs or the --args JSON given to paneflow do.
---@type table<string, any>
paneflow.args = {}

---@type paneflow.ctx
paneflow.ctx = { origin = "cli" }

---Call a method by its full name. In a Lua surface method invoked by an authenticated client, only
---surface.describe is available. It describes the current surface and accepts no parameters.
---Other Lua surface callbacks have no server call scope.
---@param method string
---@param params table?
---@return table? result
---@return string? message
---@return integer? code
function paneflow.call(method, params) end

---Wait for the next matching event since the script started; nil and "timeout" when seconds pass first.
---In a Lua surface method invoked by an authenticated client, waits for the next surface.renamed
---event of the current surface. No replay or filters, and the wait ends with the callback or surface.
---@param event string
---@param filter table|fun(ev: paneflow.event, ctx: paneflow.ctx): boolean|nil
---@param timeout number?
---@return paneflow.event? ev
---@return paneflow.ctx|string ctx_or_message
function paneflow.wait(event, filter, timeout) end

---@param seconds number
function paneflow.sleep(seconds) end

---End the script at once with this exit status.
---@param status integer?
function paneflow.stop(status) end

---@param seconds number
---@param fn fun(ctx: paneflow.ctx)
---@return paneflow.timer
function paneflow.after(seconds, fn) end

---@param seconds number
---@param fn fun(ctx: paneflow.ctx)
---@return paneflow.timer
function paneflow.every(seconds, fn) end

---@class paneflow.exec
---Run a program from an argument list, never through a shell.
---@overload fun(argv: string[], opts: paneflow.exec.options?): paneflow.exec.result?, string?
paneflow.exec = {}

---Start a program and return a handle at once.
---@param argv string[]
---@param opts paneflow.exec.options?
---@return paneflow.exec.handle? handle
---@return string? message
function paneflow.exec.start(argv, opts) end

---@param level "debug"|"info"|"warn"|"error"|any
---@param message any?
function paneflow.log(level, message) end

---@class paneflow.action.ctx: paneflow.ctx
---@field origin "key"|"palette"|"cli"|"api"|"script"|"agent"|"timer"|"event"|string What started the run
---@field client_id string? The client the run belongs to, set by the server: the window that started it, or the caller that named its own id
---@field server string? The name, for paneflow.client.server, of the server the client shows when it is not this one

---@class paneflow.action.spec
---@field name string Lowercase letters, digits and underscores
---@field title string Shown in the command palette
---@field description string?
---@field category string? Palette group, Actions by default
---@field keywords string[]? Extra words the palette filter matches
---@field args table<string, string|table>? Argument types such as "string" or "number?", or JSON Schema tables
---@field agents boolean? Whether agents may run the action, false by default
---@field repeats boolean? Whether holding its key down runs the action again; by default only a key bound alone does
---@field run fun(ctx: paneflow.action.ctx, args: table): any

---Declare an action while init.lua loads; call paneflow.action.invoke or paneflow.invoke to run one.
---@class paneflow.action
---@overload fun(spec: paneflow.action.spec): boolean?
paneflow.action = {}

---Run an action with arguments inside an action or a script; nil and a message when it fails.
---A Lua surface method can invoke explicitly granted configuration actions or actions and methods
---of its own creator. It acts through the authenticated window, within the callback.
---A named creator action uses its declared arguments. A qualified creator method uses its own argument schema.
---@param name string
---@param args table?
---@return any value
---@return string? message
function paneflow.invoke(name, args) end

---@class paneflow.key.event
---@field key string The key, such as "key_s" or "arrow_left"
---@field mods string The modifiers held down, joined with +, such as "shift+ctrl"
---@field consumed_mods string The modifiers the keyboard layout used to produce the text
---@field text string The text the key typed, empty for a key that types nothing
---@field unshifted_codepoint integer The character the key types without shift, 0 when there is none
---@field composing boolean Whether the key is part of an unfinished composition
---@field action "press"|"repeat" repeat while the key is held down
---@field keybinding string The key in the syntax of paneflow.bind, such as "ctrl-s"
---@field physical_keybinding string The same key by its position, such as "ctrl-key_s"
---@field prefix string[]? The keys pressed before it when it ends a sequence, such as { "ctrl-x" }

---Bind a key to an action name or a function while init.lua loads; Settings shortcuts win over it.
---A function runs in terminals and returns true to keep the key; otherwise the program receives it.
---@param key string A key in the syntax of paneflow.json shortcuts: "ctrl-alt-d", "ctrl-b>c" for a sequence, "resize/left" for a key of the mode resize
---@param action string|fun(ctx: paneflow.action.ctx, ev: paneflow.key.event): boolean? A Lua action, a built-in action name, or a function
---@param args table? Arguments for the action
---@return boolean?
function paneflow.bind(key, action, args) end

---@class paneflow.mode.removal
---@field mode string

---Remove a key's bindings, this file's and those beneath it. In a mode, a key removed without an action name is also blocked.
---@param key string|paneflow.mode.removal|paneflow.binding A key, { mode = "resize" } for a whole mode, or a binding from paneflow.bindings()
---@param action string? Remove only the binding to this action
---@return boolean
function paneflow.unbind(key, action) end

---@class paneflow.binding
---@field key string The key as written, without its mode
---@field mode string? The mode it belongs to
---@field action string "client.key.forward" for a function
---@field args table?
---@field source string
---@field fn function? The function bound to the key

---@class paneflow.bindings.filter
---@field key string?
---@field mode string?
---@field action string?

---List the bindings this file made so far, all of them or those that match every field of the filter.
---@param filter paneflow.bindings.filter?
---@return paneflow.binding[]
function paneflow.bindings(filter) end

---@class paneflow.mode.options
---@field exclusive boolean? Ignore the keys the mode does not bind while it is active, false by default

---Set the options of a key mode while init.lua loads. A mode exists as soon as a key is bound in it.
---Enter it with the action enter_mode and { name = "resize" }; Escape or exit_mode leaves it.
---@param name string Lowercase letters, digits, underscores and hyphens
---@param opts paneflow.mode.options?
---@return boolean?
function paneflow.mode(name, opts) end

---@class paneflow.mode.info
---@field name string
---@field exclusive boolean
---@field source string

---List the key modes this file declared or bound a key in, sorted by name.
---@return paneflow.mode.info[]
function paneflow.modes() end

---@class paneflow.client
paneflow.client = {}

---Queue a built-in window action; inside an action it runs once run returns without error.
---Without options the client that started the run performs it. Arguments and options are for init.lua: a client script only reaches its own client.
---@param name string A name from paneflow.client.list_actions
---@param args table? The named arguments of the action
---@param options paneflow.client.queue.options?
---@return boolean? queued
---@return string? message
function paneflow.client.queue(name, args, options) end

---Name one client, or the window that attached last to a workspace or to the workspace of a surface.
---@class paneflow.client.queue.options
---@field client_id string? A client from paneflow.client.list
---@field workspace_id integer?
---@field surface_id integer?

---@class paneflow.client.server.handle
---@field name string
---@field call fun(method: string, params: table?): any, string? The result, or nil and a message; it fails after 10 s without an answer

---Reach another server through the client that started the action with client.action, which names its servers.
---@param name string One of the names the client gave
---@return paneflow.client.server.handle
function paneflow.client.server(name) end

---List the server names supplied by the client that started this action, in the order it supplied them.
---@return string[]
function paneflow.client.servers() end

---@class paneflow.ui
paneflow.ui = {}

---@class paneflow.ui.item
---@field id string Returned when the item is chosen
---@field title string? The label shown and filtered on, the id by default
---@field subtitle string?
---@field icon "document"|"folder"|"branch"|"terminal"|"code"|"server"|"database"|"package"|"globe"|"link"|"person"|"tag"|"clock"|"star"|"gear"|"plus"|nil
---@field detail string? Text shown at the end of the row
---@field selected boolean? Starts ticked when multiple is true

---@class paneflow.ui.input.spec
---@field title string
---@field placeholder string?
---@field value string? Text the field starts with
---@field confirm string? Label of the confirming row
---@field timeout number? Seconds before the prompt ends with "timeout", 300 by default, at most 3600

---@class paneflow.ui.pick.spec: paneflow.ui.input.spec
---@field items (string|paneflow.ui.item)[] At most 2000; a string is its own id and title
---@field multiple boolean? Tick several items; the answer is the list of ids in the order of items
---@field allow_other boolean? Accept typed text that matches no item; the answer is { text = ... }

---Ask the user for a line of text in every window that can show it; the first answer wins and the action's 30 s limit pauses while it waits.
---Returns nil and "cancelled", "timeout", "no_client", "unsupported", "busy" or "failed" (with a detail) when nobody answers.
---@param spec paneflow.ui.input.spec
---@return string? text
---@return string? reason
---@return string? detail
function paneflow.ui.input(spec) end

---Ask the user to choose among items; the answer is an id, a list of ids with multiple, or { text = ... } with allow_other.
---@param spec paneflow.ui.pick.spec
---@return string|string[]|{ text: string }|nil answer
---@return string? reason
---@return string? detail
function paneflow.ui.pick(spec) end

---@class paneflow.surface.options
---@field type string? Fail unless the surface has this type
---@field workspace_id integer? Fail unless the surface is in this workspace

---A surface on the server, as it was when the script asked for it.
---@class paneflow.surface.handle
---@field id integer
---@field workspace_id integer
---@field type string
---@field session string? The terminal session, for a terminal
local surface = {}

---Call a method its type declares; paneflow.surface.describe lists them.
---@param method string
---@param args table?
---@return any result
---@return string? message
---@return integer? code
function surface:call(method, args) end

---Send a paste, a focus change or a mouse event.
---@param event { type: "paste"|"focus"|"mouse"|"wheel", payload: table }
---@return paneflow.surface.event.result? result
---@return string? message
---@return integer? code
function surface:event(event) end

---Close it and stop its program. In a key function or an action a client started, undoable_for_secs keeps the program for that client's paneflow.client.undo_close, 600 seconds at most.
---@param opts { undoable_for_secs: integer? }?
---@return boolean? closed
---@return string? message
---@return integer? code
function surface:close(opts) end

---Hold a surface by its id, or the one the script runs for.
---@class paneflow.surface
---@overload fun(id: integer?, opts: paneflow.surface.options?): paneflow.surface.handle?, string?, integer?
paneflow.surface = {}

---A JSON null; encode writes it, and decode returns it with keep_null.
---@type lightuserdata
paneflow.json.null = nil

---Mark a table as an array, so an empty one encodes as [] and not {}.
---@generic T
---@param items T[]?
---@return T[]
function paneflow.json.array(items) end

---@class paneflow.json.encode.options
---@field indent integer|string|boolean? Spaces per level from 0 to 16, or a string of spaces or tabs

---@class paneflow.json.decode.options
---@field keep_null boolean? Return paneflow.json.null for a null instead of nil, false by default
---@field mark_arrays boolean? Mark arrays so an empty one stays an array when encoded, true by default

---@class paneflow.fs.stat
---@field kind "file"|"directory"|"link"|"other" "link" only with follow = false
---@field size integer
---@field mtime number? Last change, in seconds since 1970
---@field executable boolean On Windows, whether PATHEXT holds the extension

---@class paneflow.fs.entry
---@field name string
---@field kind "file"|"directory"|"link"|"other" What a link leads to; "link" when it leads nowhere
---@field link boolean

---@class paneflow.fs.stat.options
---@field follow boolean? Describe what a link leads to, true by default

---@class paneflow.fs.mkdir.options
---@field exclusive boolean? Fail when the directory already exists, false by default

---Files and directories. A path is absolute in init.lua and the files it loads; timers, handlers and keys keep running during an operation.
---@class paneflow.fs
paneflow.fs = {}

---@param path string
---@return boolean? found
---@return string? message
function paneflow.fs.exists(path) end

---@param path string
---@param opts paneflow.fs.stat.options?
---@return paneflow.fs.stat?
---@return string? message
function paneflow.fs.stat(path, opts) end

---The entries of a directory, sorted by name.
---@param path string
---@return paneflow.fs.entry[]?
---@return string? message
function paneflow.fs.list(path) end

---The absolute path with every link resolved.
---@param path string
---@return string?
---@return string? message
function paneflow.fs.realpath(path) end

---The bytes of a file of at most 64 MiB.
---@param path string
---@return string? contents
---@return string? message
function paneflow.fs.read(path) end

---Replace a file in one step, or create it; its directory must exist.
---@param path string
---@param contents string
---@return boolean? ok
---@return string? message
function paneflow.fs.write(path, contents) end

---Create a directory and the missing ones above it.
---@param path string
---@param opts paneflow.fs.mkdir.options?
---@return boolean? ok
---@return string? message
function paneflow.fs.mkdir(path, opts) end

---Create a link at path that leads to target. On Windows, a link to a directory becomes a junction when the user may not create symbolic links.
---@param target string
---@param path string
---@return boolean? ok
---@return string? message
function paneflow.fs.symlink(target, path) end

---Remove a file, a link or an empty directory; false when nothing was there.
---@param path string
---@return boolean? removed
---@return string? message
function paneflow.fs.remove(path) end

---The directory of the file that calls it.
---@return string?
---@return string? message
function paneflow.fs.script_dir() end

---@return string?
---@return string? message
function paneflow.fs.home_dir() end

---@class paneflow.time
paneflow.time = {}

---Seconds since 1970.
---@return number
function paneflow.time.now() end

---Seconds on a clock that never goes back, to measure a duration.
---@return number
function paneflow.time.monotonic() end

---Seconds since 1970 as an RFC 3339 time in UTC.
---@param seconds number
---@return string
function paneflow.time.format(seconds) end

---Seconds since 1970 from an RFC 3339 time.
---@param text string
---@return number? seconds
---@return string? message
function paneflow.time.parse(text) end

---Text measured in terminal cells, where a wide character takes two.
---@class paneflow.text
paneflow.text = {}

---@param text string
---@return integer
function paneflow.text.width(text) end

---Split text into lines of at most width cells, at spaces when it can.
---@param text string
---@param width integer
---@return string[]
function paneflow.text.wrap(text, width) end

---Add spaces up to width cells.
---@param text string
---@param width integer
---@return string
function paneflow.text.pad(text, width) end

---Keep the start of text and end it with an ellipsis when it is wider than width.
---@param text string
---@param width integer
---@return string
function paneflow.text.truncate(text, width) end

---Keep the end of text and start it with an ellipsis when it is wider than width.
---@param text string
---@param width integer
---@return string
function paneflow.text.truncate_left(text, width) end

---@class paneflow.lock
---@field abandoned boolean True when the last holder ended without releasing the lock
local lock = {}

---Give the lock back; false when it was already given back.
---@return boolean
function lock:release() end

---Take a named lock that every action, handler and timer of the server shares; nil and "busy" when it is held. It ends with the action, handler or timer that took it.
---@param name string
---@return paneflow.lock?
---@return "busy"? reason
function paneflow.lock(name) end

---Seconds before the running action is stopped; nil when nothing limits it.
---@return number?
function paneflow.time_left() end

---@class paneflow.profile.options
---@field interval number? Seconds between two samples, 0.001 by default

---@class paneflow.profile.line
---@field source string
---@field line integer
---@field self number Seconds spent on the line itself
---@field total number Seconds spent on the line and what it called

---@class paneflow.profile.function: paneflow.profile.line
---@field name string?
---@field line integer Where the function starts

---@class paneflow.profile.report
---@field duration number Seconds from start to stop
---@field interval number
---@field samples integer
---@field dropped integer Samples that came due while a single step was still running
---@field functions paneflow.profile.function[] Slowest first
---@field lines paneflow.profile.line[] Slowest first

---@class paneflow.profile.callback
---@field callback string The action, or the event or timer with the line of its function
---@field calls integer
---@field errors integer
---@field timeouts integer Runs stopped by a time limit
---@field max number Longest run in seconds, without the time spent waiting
---@field total number

---Find what makes a script slow.
---@class paneflow.profile
paneflow.profile = {}

---Start sampling the Lua code of every action, handler and timer.
---@param opts paneflow.profile.options?
---@return boolean
function paneflow.profile.start(opts) end

---Stop sampling; tostring of the report is a table of the slowest lines.
---@return paneflow.profile.report?
---@return string? message
function paneflow.profile.stop() end

---What each action, handler and timer cost since the script started, slowest first.
---@return paneflow.profile.callback[]
function paneflow.profile.callbacks() end

---@class paneflow.exec.session.options
---@field surface_id integer? The terminal whose directory to run in, the current one by default
---@field cwd string? Directory to run in instead
---@field env table<string, string>? Variables to set
---@field interactive boolean? Start the login shell as an interactive one too, on Unix; false by default
---@field max_bytes integer? Most output to return, 1048576 by default
---@field timeout number? Seconds before the program is stopped, 10 by default

---@class paneflow.exec.session.result
---@field code integer? The exit code, nil when a signal or the timeout ended the program
---@field ok boolean
---@field output string What the program left on its terminal
---@field timed_out boolean
---@field truncated boolean True when some output is missing

---Run a program in a terminal of its own that no window shows, with the environment of a new terminal; on Unix the login shell starts it.
---@param argv string[]
---@param opts paneflow.exec.session.options?
---@return paneflow.exec.session.result?
---@return string? message
function paneflow.exec.session(argv, opts) end

---The PATH a new terminal gets, to pass as env.PATH to paneflow.exec.
---@return string?
---@return string? message
function paneflow.exec.login_path() end

---Change a setting while init.lua loads. Set terminal.program_resume.rules to define resume rules or open.handlers to map media types to surface variants. Set an item to false to remove it.
---@param name string A name such as "terminal.program_resume.rules.ssh" or "open.handlers.text/csv"
---@param value table|string|number|boolean
---@return boolean?
function paneflow.set(name, value) end

---@class paneflow.host.options
---@field label string The name to show for the server: 1 to 64 characters, unique ignoring case
---@field endpoint string? Its address: ssh://user@studio, wss://studio, studio:8080, unix:///run/paneflow.sock or npipe://name
---@field endpoints string[]? Several addresses in the order to try them, instead of endpoint
---@field id string? A stable ID, made from the label by default
---@field icon string? The name of an icon for clients to show next to the label

---Declare a server to list in hosts.list while init.lua loads. An invalid declaration is left out and reported with its line. A server saved with the same id or label wins.
---@param host paneflow.host.options
---@return boolean?
function paneflow.host(host) end

---@class paneflow.plugin.options
---@field name string? Omit for a Lua module to use its filename.
---@field command string[]? The absolute program path followed by its arguments.
---@field module string? The Lua source file or module name below the configuration root.
---@field env? table<string, string>
---@field settings? table
---@field invoke_actions? string[] Configuration actions this Lua module may invoke during an authenticated window's surface method.
---@field invoke_creator_actions? string[] Qualified actions of its own creator this module may invoke during an authenticated window's surface method.
---@field invoke_creator_methods? string[] Qualified methods of its own creator this module may invoke during an authenticated window's surface method.
---@field subscribe_events? string[] Events the module may receive outside a call. Supports surface.renamed on its own live surfaces.
---@field describe_own_surface? boolean Allow a Lua module to read public metadata of its own live surface.
---@field enabled? boolean
---@field auto_update? boolean Restart a changed local command while its surfaces are open. Defaults to waiting for them to close.

---Declare a program or Lua module while init.lua loads. An invalid entry is left out and reported with its line.
---@overload fun(plugin: paneflow.plugin.options): true?
paneflow.plugin = {}

---Restart a plugin declared in the local server configuration.
---@param name string
function paneflow.plugin.restart(name) end

---@class paneflow.surface_type.spec
---@field name string
---@field title string?
---@field description string?
---@field create fun(self: paneflow.surface_instance, start: { restored: boolean })?
---@field close fun(self: paneflow.surface_instance)?
---@field key fun(self: paneflow.surface_instance, event: table)?
---@field keys table<string, fun(self: paneflow.surface_instance, event: paneflow.surface.key)>? Functions bound to specific keys.
---@field on paneflow.surface.callbacks?
---@field draw fun(self: paneflow.surface_instance, frame: paneflow.tui.frame)
---@field methods table?
---@field events table?
---@field actions table?
---@field options table? Field declarations for surface creation options.

---@class paneflow.surface.key
---@field key string
---@field text string
---@field mods string

---@class paneflow.surface.mouse
---@field kind "press"|"release"|"move"|"wheel"
---@field button "left"|"middle"|"right"|"eight"|"nine"|"ten"|"eleven"|"none"
---@field x integer One-based column.
---@field y integer One-based row.
---@field mods string
---@field dy integer

---@class paneflow.surface.callbacks
---@field key fun(self: paneflow.surface_instance, ev: paneflow.surface.key)?
---@field mouse fun(self: paneflow.surface_instance, ev: paneflow.surface.mouse)?
---@field paste fun(self: paneflow.surface_instance, ev: { text: string })?
---@field focus fun(self: paneflow.surface_instance, ev: { focused: boolean })?
---@field resize fun(self: paneflow.surface_instance, ev: { width: integer, height: integer })?
---@field theme fun(self: paneflow.surface_instance, ev: table)?
---@field ["surface.renamed"] fun(self: paneflow.surface_instance, ev: { surface_id: integer, seq: integer })? Requires the module's subscribe_events permission.

---@class paneflow.own_surface_projection
---@field surface_id integer
---@field workspace_id integer
---@field placement "tiled"|"floating"|"detached"
---@field tab_id? integer
---@field layer_id? integer
---@field slot_id? integer
---@field pane_id? integer
---@field type string
---@field variant string
---@field label string

---Read public metadata of the current live Lua surface. Requires describe_own_surface in the module declaration.
---@return paneflow.own_surface_projection? surface
---@return string? message
function paneflow.own_surface() end

---@class paneflow.surface_instance
---@field id string
---@field state table Data written to the surface checkpoint.
---@field cache table Data for the current run.
---@field options table
---@field every fun(self: paneflow.surface_instance, seconds: number, handler: function): paneflow.surface_timer
---@field after fun(self: paneflow.surface_instance, seconds: number, handler: function): paneflow.surface_timer
---@field redraw fun(self: paneflow.surface_instance)
---@field emit fun(self: paneflow.surface_instance, name: string, payload: any)
---@field set_title fun(self: paneflow.surface_instance, title: string)
---@field input fun(self: paneflow.surface_instance, spec: { title: string?, text: string? }): string? Opens a prompt in a key callback. Escape dismisses it.
---@field copy fun(self: paneflow.surface_instance, text: string) Offers text to the terminal clipboard policy.
---@field close fun(self: paneflow.surface_instance)

---@class paneflow.surface_timer
---@field stop fun(self: paneflow.surface_timer)

---Declare a terminal-drawn surface while init.lua or a Lua plugin module loads.
---@class paneflow.surface_type
---@overload fun(spec: paneflow.surface_type.spec): boolean
paneflow.surface_type = {}

---@class paneflow.tui.frame
---@field width integer
---@field height integer
---@field print fun(self: paneflow.tui.frame, x: integer, y: integer, text: string, style: any?): integer
---@field print_right fun(self: paneflow.tui.frame, y: integer, text: string, style: any?)
---@field fill fun(self: paneflow.tui.frame, text: string, style: any?)
---@field apply fun(self: paneflow.tui.frame, style: any)
---@field cut_top fun(self: paneflow.tui.frame, rows: integer): paneflow.tui.frame, paneflow.tui.frame
---@field cut_bottom fun(self: paneflow.tui.frame, rows: integer): paneflow.tui.frame, paneflow.tui.frame
---@field cut_left fun(self: paneflow.tui.frame, columns: integer): paneflow.tui.frame, paneflow.tui.frame
---@field cut_right fun(self: paneflow.tui.frame, columns: integer): paneflow.tui.frame, paneflow.tui.frame
---@field list fun(self: paneflow.tui.frame, spec: paneflow.tui.list_spec): paneflow.tui.list
---@field row fun(self: paneflow.tui.frame, y: integer, values: string[])
---@field hints fun(self: paneflow.tui.frame, hints: paneflow.tui.hint_spec[]): paneflow.tui.hints
---@field field fun(self: paneflow.tui.frame, field: paneflow.tui.field_value)
---@field text_view fun(self: paneflow.tui.frame, view: paneflow.tui.text_view_value)

---@class paneflow.tui.list_column
---@field title string?
---@field width integer|"auto"|nil
---@field min_width integer?
---@field max_width integer?
---@field align "left"|"right"|nil

---@class paneflow.tui.list_spec
---@field items any[]
---@field columns (integer|"auto"|paneflow.tui.list_column)[]?
---@field row? fun(item: any, index: integer): string|string[]
---@field row_version (fun(item: any, index: integer): any)? Reuses a row from last when its item, renderer and non-nil version are unchanged.
---@field last paneflow.tui.list|integer|nil An earlier list or the last index to show.
---@field selected integer?
---@field selected_style any?

---@class paneflow.tui.list
---@field top integer
---@field height integer Number of rows available for items.
---@field selected integer?
---@field at fun(self: paneflow.tui.list, row: integer): integer? A frame row maps to an item index. A header has no item.
---@field move fun(self: paneflow.tui.list, difference: integer): integer
---@field scroll fun(self: paneflow.tui.list, difference: integer): integer

---@class paneflow.tui.hint_spec
---@field key string?
---@field label string
---@field priority integer?

---@class paneflow.tui.hints
---@field at fun(self: paneflow.tui.hints, x: integer, y: integer?): string|integer|nil The key at the supplied cell. An unkeyed hint returns its index.

---@class paneflow.tui.field_value
---@field text string
---@field key fun(self: paneflow.tui.field_value, event: paneflow.surface.key|string): boolean
---@field insert fun(self: paneflow.tui.field_value, text: string): boolean

---@class paneflow.tui.text_view_value
---@field text string
---@field wrap boolean
---@field line_numbers boolean
---@field first integer First visible source line, starting at one.
---@field last integer Last visible source line, starting at one.
---@field line_count integer
---@field key fun(self: paneflow.tui.text_view_value, event: paneflow.surface.key|string): boolean
---@field scroll fun(self: paneflow.tui.text_view_value, lines: integer): integer

---Terminal drawing helpers available inside a Lua surface module.
paneflow.tui = {}

---@param spec table
---@return any
function paneflow.tui.style(spec) end

---@param spec { text: string?, limit: integer? }?
---@return paneflow.tui.field_value
function paneflow.tui.field(spec) end

---@param spec { text: string?, wrap: boolean?, line_numbers: boolean? }
---@return paneflow.tui.text_view_value
function paneflow.tui.text_view(spec) end

---@class paneflow.matcher
---@field match "any"|"id"|"name"|"uuid"|"under"
---@field prefix string?
---@field dir string?

---@class paneflow.matcher.options
---@field prefix string? Text the word must start with

---The words a resume rule accepts at one place of a command.
---@class paneflow.match
paneflow.match = {}

---Any word.
---@type paneflow.matcher|fun(opts: paneflow.matcher.options?): paneflow.matcher
paneflow.match.any = { match = "any" }

---A session id.
---@type paneflow.matcher|fun(opts: paneflow.matcher.options?): paneflow.matcher
paneflow.match.id = { match = "id" }

---A plain name.
---@type paneflow.matcher|fun(opts: paneflow.matcher.options?): paneflow.matcher
paneflow.match.name = { match = "name" }

---@type paneflow.matcher|fun(opts: paneflow.matcher.options?): paneflow.matcher
paneflow.match.uuid = { match = "uuid" }

---A path under a directory.
---@param dir string
---@return paneflow.matcher
function paneflow.match.under(dir) end

---Print values separated by tabs; in init.lua they go to the server's log.
---@param ... any
function print(...) end

---Load a Lua file by name, from the script's directory or the lua directory of the Paneflow home, once.
---@param name string
---@return any
function require(name) end

---End the script with an exit status, as paneflow.stop does.
---@param status integer|boolean?
function os.exit(status) end

---The utf8 library of Lua 5.4.
---@type utf8lib
utf8 = {}

---Operations on 32-bit integers.
---@class bit
bit = {}

---@param value number
---@return integer
function bit.tobit(value) end

---@param value number
---@param digits integer? 8 by default; negative for uppercase
---@return string
function bit.tohex(value, digits) end

---@param value number
---@return integer
function bit.bnot(value) end

---@param value number
---@param ... number
---@return integer
function bit.band(value, ...) end

---@param value number
---@param ... number
---@return integer
function bit.bor(value, ...) end

---@param value number
---@param ... number
---@return integer
function bit.bxor(value, ...) end

---@param value number
---@param count integer
---@return integer
function bit.lshift(value, count) end

---@param value number
---@param count integer
---@return integer
function bit.rshift(value, count) end

---@param value number
---@param count integer
---@return integer
function bit.arshift(value, count) end

---@param value number
---@param count integer
---@return integer
function bit.rol(value, count) end

---@param value number
---@param count integer
---@return integer
function bit.ror(value, count) end

---@param value number
---@return integer
function bit.bswap(value) end

---A block of bytes of a fixed size that can be changed in place; a script holds at most 64 MiB of them.
---@class buffer
buffer = {}

---@param size integer
---@return buffer
function buffer.create(size) end

---@param text string
---@return buffer
function buffer.fromstring(text) end

---@param b buffer
---@return string
function buffer.tostring(b) end

---@param b buffer
---@return integer
function buffer.len(b) end

---@param b buffer
---@param offset integer From 0
---@return integer
function buffer.readi8(b, offset) end

---@param b buffer
---@param offset integer
---@return integer
function buffer.readu8(b, offset) end

---@param b buffer
---@param offset integer
---@return integer
function buffer.readi16(b, offset) end

---@param b buffer
---@param offset integer
---@return integer
function buffer.readu16(b, offset) end

---@param b buffer
---@param offset integer
---@return integer
function buffer.readi32(b, offset) end

---@param b buffer
---@param offset integer
---@return integer
function buffer.readu32(b, offset) end

---@param b buffer
---@param offset integer
---@return number
function buffer.readf32(b, offset) end

---@param b buffer
---@param offset integer
---@return number
function buffer.readf64(b, offset) end

---@param b buffer
---@param offset integer
---@param value integer
function buffer.writei8(b, offset, value) end

---@param b buffer
---@param offset integer
---@param value integer
function buffer.writeu8(b, offset, value) end

---@param b buffer
---@param offset integer
---@param value integer
function buffer.writei16(b, offset, value) end

---@param b buffer
---@param offset integer
---@param value integer
function buffer.writeu16(b, offset, value) end

---@param b buffer
---@param offset integer
---@param value integer
function buffer.writei32(b, offset, value) end

---@param b buffer
---@param offset integer
---@param value integer
function buffer.writeu32(b, offset, value) end

---@param b buffer
---@param offset integer
---@param value number
function buffer.writef32(b, offset, value) end

---@param b buffer
---@param offset integer
---@param value number
function buffer.writef64(b, offset, value) end

---@param b buffer
---@param offset integer
---@param count integer
---@return string
function buffer.readstring(b, offset, count) end

---@param b buffer
---@param offset integer
---@param text string
---@param count integer?
function buffer.writestring(b, offset, text, count) end

---@param target buffer
---@param target_offset integer
---@param source buffer
---@param source_offset integer?
---@param count integer?
function buffer.copy(target, target_offset, source, source_offset, count) end

---@param b buffer
---@param offset integer
---@param value integer
---@param count integer?
function buffer.fill(b, offset, value, count) end

---Write values in a string.pack format and return the offset after them.
---@param b buffer
---@param offset integer
---@param format string
---@param ... any
---@return integer next
function buffer.pack(b, offset, format, ...) end

---Read values in a string.pack format, followed by the offset after them.
---@param b buffer
---@param offset integer
---@param format string
---@return any ...
function buffer.unpack(b, offset, format) end

---One reduced agent transition, the same frame agent.follow sends.
---Example: `{ activity_source = "declared", agent = { last_event_at_ms = 1763600000000, last_result = "Tests pass", pid = 4242, provider_session_id = "7d0c", source = "terminal", state = "finished", tool = "claude", updated_at_ms = 1763600000000 }, emitted_at_ms = 1763600000000, facts = {}, kind = "ai.stop", outcome = "completed", payload = { activity_source = "declared", agent = { last_event_at_ms = 1763600000000, last_result = "Tests pass", pid = 4242, provider_session_id = "7d0c", source = "terminal", state = "finished", tool = "claude", updated_at_ms = 1763600000000 }, declared_status = nil, emitted_at_ms = 1763600000000, event_source = nil, exit_code = nil, facts = {}, foreground_runtime_id = nil, hook_payload = nil, kind = "ai.stop", notify = nil, outcome = "completed", pid = 4242, program_status_capable = false, program_status_reported = false, runtime_id = nil, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", status = "idle", title = nil, tool = "claude", tool_name = nil, type = "event", updated_at_ms = 1763600000000 }, pid = 4242, program_status_capable = false, program_status_reported = false, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", status = "idle", surface_id = 7, tool = "claude", type = "event", updated_at_ms = 1763600000000, workspace_id = 1 }`
---@class paneflow.event.agent.projection: paneflow.event
---@field activity_source string declared when the program reports its own status, else none
---@field agent? table
---@field declared_status? table
---@field emitted_at_ms? integer
---@field event_source? string interrupt when the user stopped the agent
---@field exit_code? integer
---@field facts table
---@field foreground_runtime_id? string
---@field hook_payload any What the agent's hook sent, as the agent wrote it
---@field kind? string The agent event behind this change, such as ai.stop; null when the terminal alone changed
---@field notify? table The notification to show for this change, if any
---@field outcome? string
---@field pid? integer
---@field program_status_capable boolean
---@field program_status_reported boolean
---@field runtime_id? string
---@field session string The terminal session id the host assigned
---@field status string idle, busy, attention or errored
---@field title? string
---@field tool? string
---@field tool_name? string
---@field type "event"
---@field updated_at_ms integer

---The agent in a terminal changed state.
---Example: `{ payload = { previous = "busy", state = "attention", tool = "claude" }, previous = "busy", seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", state = "attention", surface_id = 7, tool = "claude", type = "agent.state_changed", workspace_id = 1 }`
---@class paneflow.event.agent.state_changed: paneflow.event
---@field previous string idle, busy, attention or errored
---@field state string idle, busy, attention or errored
---@field tool? string
---@field type "agent.state_changed"

---init.lua was loaded again. When ok is false the previous configuration stayed active.
---Example: `{ actions = 2, bindings = 1, errors = 1, found = true, ok = false, path = "/home/me/.paneflow/init.lua", payload = { actions = 2, bindings = 1, errors = 1, found = true, ok = false, path = "/home/me/.paneflow/init.lua", problem = { file = "init.lua", line = 7, message = "unexpected symbol near 'end'", severity = "error" }, warnings = 0 }, problem = { file = "init.lua", line = 7, message = "unexpected symbol near 'end'", severity = "error" }, seq = 42, source = "server", type = "config.reloaded", warnings = 0 }`
---@class paneflow.event.config.reloaded: paneflow.event
---@field actions integer
---@field bindings integer
---@field errors integer How many problems are errors
---@field found boolean Whether the file existed
---@field ok boolean
---@field path string Absolute path of the init.lua the worker reads
---@field problem? table The first problem; config.status lists them all
---@field warnings integer How many problems are warnings
---@field type "config.reloaded"

---A shortcut could not be read, or the action it runs failed.
---Example: `{ file = "init.lua", key = "ctrl-alt-d", line = 12, message = "no action named dev", payload = { file = "init.lua", key = "ctrl-alt-d", line = 12, message = "no action named dev", source = "init.lua:12" }, seq = 42, source = "init.lua:12", type = "config_error" }`
---@class paneflow.event.config_error: paneflow.event
---@field file? string Set when the action a shortcut runs failed
---@field key string
---@field line? integer
---@field message string
---@field source string Where the shortcut is written, such as init.lua:12
---@field type "config_error"

---The key bindings changed: read client.keymap unless you already hold this revision.
---Example: `{ generation = 2, hash = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08", payload = { generation = 2, hash = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08", revision = 4 }, revision = 4, seq = 42, source = "server", type = "keymap_changed" }`
---@class paneflow.event.keymap_changed: paneflow.event
---@field generation integer How many times this server has read its configuration
---@field hash string SHA-256 of init.lua and the modules it requires while it loads; empty without a file
---@field revision integer
---@field type "keymap_changed"

---The panes of a tab are arranged another way.
---Example: `{ payload = { revision = 13 }, revision = 13, seq = 42, source = "session", type = "layout.changed", workspace_id = 1 }`
---@class paneflow.event.layout.changed: paneflow.event
---@field revision integer
---@field type "layout.changed"

---Network plugin states changed. Read server.status on the local socket for a sign-in link.
---Example: `{ network_plugins = {  }, payload = { network_plugins = {  } }, seq = 42, source = "server", type = "network_plugins_changed" }`
---@class paneflow.event.network_plugins_changed: paneflow.event
---@field network_plugins table[]
---@field type "network_plugins_changed"

---A pane was removed.
---Example: `{ payload = {}, seq = 42, source = "session", type = "pane.closed", workspace_id = 1 }`
---@class paneflow.event.pane.closed: paneflow.event
---@field type "pane.closed"

---A pane was added to a place.
---Example: `{ payload = {}, seq = 42, source = "session", type = "pane.created", workspace_id = 1 }`
---@class paneflow.event.pane.created: paneflow.event
---@field type "pane.created"

---Another pane of the tab has the focus.
---Example: `{ payload = { same_slot = false }, same_slot = false, seq = 42, source = "session", type = "pane.focused", workspace_id = 1 }`
---@class paneflow.event.pane.focused: paneflow.event
---@field same_slot boolean Whether the focus stayed in its place and moved to another pane of the group there
---@field type "pane.focused"

---The list of configured plugins changed
---Example: `{ generation = 3, payload = { generation = 3 }, seq = 42, source = "server", type = "plugins_changed" }`
---@class paneflow.event.plugins_changed: paneflow.event
---@field generation integer
---@field type "plugins_changed"

---A place was removed from a tab.
---Example: `{ payload = {}, seq = 42, source = "session", type = "slot.closed", workspace_id = 1 }`
---@class paneflow.event.slot.closed: paneflow.event
---@field type "slot.closed"

---A place was added to a tab: it holds one pane, or a group of panes.
---Example: `{ payload = {}, seq = 42, source = "session", type = "slot.created", workspace_id = 1 }`
---@class paneflow.event.slot.created: paneflow.event
---@field type "slot.created"

---A surface became unavailable, starts again, or can be used again. The view of its workspace has a new revision too.
---Example: `{ availability = { message = "The surface could not start again.", reason = "restore_failed", retry_at = "2026-12-24T15:04:05Z", state = "unavailable" }, payload = { availability = { message = "The surface could not start again.", reason = "restore_failed", retry_at = "2026-12-24T15:04:05Z", state = "unavailable" } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "surface.availability_changed", workspace_id = 1 }`
---@class paneflow.event.surface.availability_changed: paneflow.event
---@field availability? table The availability workspace.view and surface.describe now give; absent once the surface can be used
---@field type "surface.availability_changed"

---A surface was removed.
---Example: `{ label = "tests", payload = { label = "tests", reason = "exit", type = "terminal", variant = "terminal.shell" }, reason = "exit", seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal", variant = "terminal.shell", workspace_id = 1 }`
---@class paneflow.event.surface.closed: paneflow.event
---@field host? string The host the surface ran on, as the ID of a record from hosts.list, which may no longer list it. Left out when it ran on this server
---@field label string The name of the surface, or the short name of its variant when it has none
---@field layer_id? integer The floating window that holds the pane; absent when it is tiled
---@field reason "request"|"exit"|"workspace"
---@field type string
---@field variant string Full name of the variant

---A surface was added to a pane.
---Example: `{ drag = {  }, drop = { "file", "directory" }, label = "tests", payload = { drag = {  }, drop = { "file", "directory" }, label = "tests", type = "terminal", ui = { "terminal" }, variant = "terminal.shell" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal", ui = { "terminal" }, variant = "terminal.shell", workspace_id = 1 }`
---@class paneflow.event.surface.created: paneflow.event
---@field drag string[]
---@field drop string[]
---@field host? string The host the surface runs on, as the ID of a record from hosts.list. Left out when it runs on this server
---@field label string The name of the surface, or the short name of its variant when it has none
---@field layer_id? integer The floating window that holds the pane; absent when it is tiled
---@field type string
---@field ui string[] The interfaces that can show it, the preferred one first
---@field variant string Full name of the variant

---A surface sent one of the events its type declares.
---Example: `{ name = "crossed", payload = { value = 12 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "meter", workspace_id = 1 }`
---@class paneflow.event.surface.emitted: paneflow.event
---@field name string Name of the event, as surface.describe lists it
---@field payload any In the shape of the schema the type gives for the event
---@field type string The type of the surface

---A surface has another name.
---Example: `{ payload = {}, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "surface.renamed", workspace_id = 1 }`
---@class paneflow.event.surface.renamed: paneflow.event
---@field type "surface.renamed"

---Types of surface were added, replaced, removed, stopped or started again: read surface_type.list. Changes close together come as one event.
---Example: `{ generation = 3, payload = { generation = 3, types = { "meter" } }, seq = 42, source = "server", type = "surface_types_changed", types = { "meter" } }`
---@class paneflow.event.surface_types_changed: paneflow.event
---@field generation integer The generation surface_type.list now returns
---@field types string[] Names of the types that changed
---@field type "surface_types_changed"

---A tab was removed.
---Example: `{ payload = {}, seq = 42, source = "session", type = "tab.closed", workspace_id = 1 }`
---@class paneflow.event.tab.closed: paneflow.event
---@field type "tab.closed"

---A tab was added to a workspace.
---Example: `{ name = "tests", payload = { name = "tests" }, seq = 42, source = "session", type = "tab.created", workspace_id = 1 }`
---@class paneflow.event.tab.created: paneflow.event
---@field name? string The name the user gave the tab; absent when it has none and shows a title of its own
---@field type "tab.created"

---A tab has another name, or none.
---Example: `{ name = "tests", payload = { name = "tests" }, seq = 42, source = "session", type = "tab.renamed", workspace_id = 1 }`
---@class paneflow.event.tab.renamed: paneflow.event
---@field name? string The name the user gave the tab; absent when it has none and shows a title of its own
---@field type "tab.renamed"

---Another tab became the active one of its workspace.
---Example: `{ payload = {}, seq = 42, source = "session", type = "tab.selected", workspace_id = 1 }`
---@class paneflow.event.tab.selected: paneflow.event
---@field type "tab.selected"

---The built-in Tailscale status changed. Read server.status on the local socket for a sign-in link.
---Example: `{ allow_tailnet_members = false, payload = { allow_tailnet_members = false, state = "disabled" }, seq = 42, source = "server", state = "disabled", type = "tailscale_status_changed" }`
---@class paneflow.event.tailscale_status_changed: paneflow.event
---@field account? table
---@field allow_tailnet_members boolean
---@field auth_url? string
---@field control_url? string
---@field dns_name? string
---@field error? string
---@field https? table
---@field outbound? boolean
---@field state string
---@field tags? string[]
---@field tailnet_name? string
---@field type "tailscale_status_changed"

---The program in a terminal rang the bell.
---Example: `{ bell_at_ms = 1763600000000, payload = { bell_at_ms = 1763600000000 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.bell", workspace_id = 1 }`
---@class paneflow.event.terminal.bell: paneflow.event
---@field bell_at_ms integer
---@field type "terminal.bell"

---A program in a terminal copied text with OSC 52. The server writes no clipboard: each client decides. When a program copies many times in quick succession some copies send no event, but the last one always does.
---Example: `{ bytes = 6, id = 1763600000000, payload = { bytes = 6, id = 1763600000000, text = "copied" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, text = "copied", type = "terminal.clipboard_written", workspace_id = 1 }`
---@class paneflow.event.terminal.clipboard_written: paneflow.event
---@field bytes integer The size of the text in bytes
---@field id integer Which copy this is; a later copy of the terminal has a higher id
---@field text? string What was copied. Absent when it is empty, over 4096 bytes, or told after a cut: read surface.announcements for it
---@field type "terminal.clipboard_written"

---The program in a terminal works in another directory.
---Example: `{ cwd = "/home/me/project", owner = { name = "zsh", pid = 4242 }, payload = { cwd = "/home/me/project", owner = { name = "zsh", pid = 4242 } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.cwd_changed", workspace_id = 1 }`
---@class paneflow.event.terminal.cwd_changed: paneflow.event
---@field cwd string
---@field owner? table The process in the foreground when the folder was reported
---@field type "terminal.cwd_changed"

---A program in a terminal asked to notify the user, with OSC 9 or 777. A terminal sends at most three a minute, and the same text once. Every client gets the event: take the notification with surface.announcements before showing it.
---Example: `{ body = "Build finished", id = 1763600000000, payload = { body = "Build finished", id = 1763600000000, title = "cargo" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, title = "cargo", type = "terminal.desktop_notification", workspace_id = 1 }`
---@class paneflow.event.terminal.desktop_notification: paneflow.event
---@field body string
---@field id integer Which notification this is; a later one of the terminal has a higher id
---@field title string Empty when the program gave none. The title and the body come from the program: show them as plain text
---@field type "terminal.desktop_notification"

---The program in a terminal ended, or the server lost it. An end the server could not verify has lifecycle unverified, and a second event follows once the server knows it.
---Example: `{ exit_code = 0, lifecycle = "exited", payload = { exit_code = 0, lifecycle = "exited" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.exited", workspace_id = 1 }`
---@class paneflow.event.terminal.exited: paneflow.event
---@field exit_code? integer Set when lifecycle is exited
---@field lifecycle "starting"|"running"|"exited"|"failed"|"lost"|"unverified"
---@field signal? string The signal that ended the program, on Unix
---@field type "terminal.exited"

---Another process runs in the foreground of a terminal.
---Example: `{ ancestors = { { name = "zsh", pid = 4200 } }, foreground = { argv0 = "cargo", name = "cargo", pid = 4242 }, generation = 3, payload = { ancestors = { { name = "zsh", pid = 4200 } }, foreground = { argv0 = "cargo", name = "cargo", pid = 4242 }, generation = 3 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.foreground_changed", workspace_id = 1 }`
---@class paneflow.event.terminal.foreground_changed: paneflow.event
---@field ancestors? table[] The parents of foreground, the nearest first, up to the program the terminal was started with
---@field foreground? table
---@field generation integer Which change this is, from 1, since the server started
---@field type "terminal.foreground_changed"

---The ports the programs of a terminal listen on changed: the same object surface.ports returns, at most once a second for a terminal. After a cut, read surface.ports once.
---Example: `{ payload = { ports = { { address = "127.0.0.1", first_seen_at_ms = 1763600000000, pid = 4242, port = 5173, protocol = "tcp" } }, processes = { { argv0 = "node", cwd = "/home/me/app", name = "node", path = "/usr/bin/node", pid = 4242, script = "/home/me/app/node_modules/.bin/vite" } }, status = "ok" }, ports = { { address = "127.0.0.1", first_seen_at_ms = 1763600000000, pid = 4242, port = 5173, protocol = "tcp" } }, processes = { { argv0 = "node", cwd = "/home/me/app", name = "node", path = "/usr/bin/node", pid = 4242, script = "/home/me/app/node_modules/.bin/vite" } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", status = "ok", surface_id = 7, type = "terminal.ports_changed", workspace_id = 1 }`
---@class paneflow.event.terminal.ports_changed: paneflow.event
---@field id? string On a truncated list: names the whole one. Send it back with offset to read on; it is kept for about five minutes after the list was last sent
---@field ports table[] Sorted by port, then by address
---@field processes table[] Each process a pid of ports names, once, sorted by pid. One that could not be described is absent
---@field status string ok: the list is complete. partial: ports may be missing, because a process could not be read, a program runs in WSL, or the search failed. unsupported: no program runs, or this system cannot be searched. Read a status you do not know as partial
---@field truncated? boolean True when ports were left out to keep the message small
---@field type "terminal.ports_changed"

---A program reported one of its statuses with OSC 7501. Every report of an id sends one, identical ones included. A terminal that sends more than 64 in a burst, or 32 a second, gets its waiting changes merged by id: the newest state of each id always arrives. An id removed and reported again while it waits sends only its new state, with a higher generation.
---Example: `{ id = "build/test", payload = { id = "build/test", reason = "report", record = { effective_app = "cargo", generation = 1763600000000000, id = "build/test", msg = "12 of 30", owner = { name = "cargo", pid = 4242 }, progress = 40, state = "working", title = "Tests", updated_at_ms = 1763600000000 } }, reason = "report", record = { effective_app = "cargo", generation = 1763600000000000, id = "build/test", msg = "12 of 30", owner = { name = "cargo", pid = 4242 }, progress = 40, state = "working", title = "Tests", updated_at_ms = 1763600000000 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.program_record_changed", workspace_id = 1 }`
---@class paneflow.event.terminal.program_record_changed: paneflow.event
---@field id string The id of the status, empty for the program's root status
---@field reason "report"
---@field record table
---@field type "terminal.program_record_changed"

---Statuses reported with OSC 7501 are gone, with the reason. An id that comes and goes while a terminal's changes wait to be merged sends nothing.
---Example: `{ ids = { "build", "build/test" }, payload = { ids = { "build", "build/test" }, reason = "prompt" }, reason = "prompt", seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.program_record_removed", workspace_id = 1 }`
---@class paneflow.event.terminal.program_record_removed: paneflow.event
---@field ids string[] The removed ids, sorted, never none; empty text is the root status
---@field reason "clear"|"child_exited"|"reset"|"prompt"|"foreground"|"evicted" clear: the program cleared the id or one of its ancestors. child_exited: the terminal's program ended, which drops working and blocked statuses. reset: the terminal was reset, or runs a new program. prompt: the shell shows its prompt again, which drops working and blocked statuses. foreground: another process took the foreground, which drops working and blocked statuses it does not own. evicted: a new id arrived while the terminal held as many statuses as it may, and this one had gone the longest without a report. A server that no longer remembers the reason, after hundreds of later removals, says clear.
---@field type "terminal.program_record_removed"

---The programs a terminal would restart, reported with OSC 7577 or detected, changed. The list is read when the event is sent, so quick changes can arrive as one event with the last reason.
---Example: `{ payload = { reason = "report", records = { { chosen = true, cwd = "/home/me/project", owner = { name = "claude", pid = 4242 }, program = "claude", record = 3, reported_at = 1763600000000, rule = "claude-code", source = "report", trusted = true, untrusted_reason = nil } } }, reason = "report", records = { { chosen = true, cwd = "/home/me/project", owner = { name = "claude", pid = 4242 }, program = "claude", record = 3, reported_at = 1763600000000, rule = "claude-code", source = "report", trusted = true, untrusted_reason = nil } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.program_resume_changed", workspace_id = 1 }`
---@class paneflow.event.terminal.program_resume_changed: paneflow.event
---@field reason "report"|"clear"|"rejected"|"owner_exited"|"rules_changed"|"detected"|"foreground" report: a program reported, or a restart used a record. clear: a program or the user removed a record. rejected: a report failed its checks and took its record away. owner_exited: a record's program ended. rules_changed: other resume rules apply. detected: a rule with detect found a program. foreground: another program came to the front, and a restart would now use another record.
---@field records table[] The whole list, newest first: replace the one you hold. Commands and variables are left out, since they can hold secrets; session.resume_records lists them
---@field type "terminal.program_resume_changed"

---The status a program declares for itself changed.
---Example: `{ declared_status = { app = "claude", state = "working", turns = 1 }, payload = { declared_status = { app = "claude", state = "working", turns = 1 }, program_status_capable = true, program_status_reported = true }, program_status_capable = true, program_status_reported = true, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.program_status_changed", workspace_id = 1 }`
---@class paneflow.event.terminal.program_status_changed: paneflow.event
---@field declared_status? table What the program last declared; null when it declares nothing
---@field program_status_capable boolean Whether the program can declare a status
---@field program_status_reported boolean Whether it declared one since it started
---@field type "terminal.program_status_changed"

---A program in a terminal reported its progress with OSC 9;4. Quick reports arrive as one event with the last of them, and one that repeats itself is sent every five seconds.
---Example: `{ id = 1763600000000, payload = { id = 1763600000000, progress = 40, state = "set" }, progress = 40, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", state = "set", surface_id = 7, type = "terminal.progress_report", workspace_id = 1 }`
---@class paneflow.event.terminal.progress_report: paneflow.event
---@field id integer Which report this is; a later one of the terminal has a higher id. Of two reports, the later one holds
---@field progress? integer From 0 to 100; absent when the program gave none
---@field state "set"|"indeterminate"|"pause"|"error"|"remove" remove: the terminal shows no progress any more
---@field type "terminal.progress_report"

---A session runs again under the same id.
---Example: `{ generation = 2, lifecycle = "running", payload = { generation = 2, lifecycle = "running" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.restarted", workspace_id = 1 }`
---@class paneflow.event.terminal.restarted: paneflow.event
---@field generation integer How many times the session was started, from 1
---@field lifecycle "starting"|"running"|"exited"|"failed"|"lost"|"unverified"
---@field type "terminal.restarted"

---The conversation a surface would resume changed, or there is none left.
---Example: `{ agent_session = { cwd = "/home/me/project", id = "7d0c", runtime = "claude" }, payload = { agent_session = { cwd = "/home/me/project", id = "7d0c", runtime = "claude" } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.resume_record_changed", workspace_id = 1 }`
---@class paneflow.event.terminal.resume_record_changed: paneflow.event
---@field agent_session? table
---@field type "terminal.resume_record_changed"

---A terminal has another size.
---Example: `{ cell = { height = 18, width = 9 }, client_id = "client:1", cols = 120, owner = "client:1", payload = { cell = { height = 18, width = 9 }, client_id = "client:1", cols = 120, owner = "client:1", rows = 40 }, rows = 40, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.size_changed", workspace_id = 1 }`
---@class paneflow.event.terminal.size_changed: paneflow.event
---@field cell table Size of one cell in pixels
---@field client_id? string The client whose call changed the size; absent when no call did
---@field cols integer
---@field owner? string The client whose size the terminal follows, or null
---@field rows integer
---@field type "terminal.size_changed"

---A session runs for the first time. A window can name a session in the layout before it starts it: this event tells when to attach.
---Example: `{ generation = 1, lifecycle = "running", payload = { generation = 1, lifecycle = "running" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, type = "terminal.started", workspace_id = 1 }`
---@class paneflow.event.terminal.started: paneflow.event
---@field generation integer How many times the session was started, from 1
---@field lifecycle "starting"|"running"|"exited"|"failed"|"lost"|"unverified"
---@field type "terminal.started"

---The program in a terminal set another title.
---Example: `{ owner = { name = "cargo", pid = 4242 }, payload = { owner = { name = "cargo", pid = 4242 }, title = "cargo build" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", source = "session", surface_id = 7, title = "cargo build", type = "terminal.title_changed", workspace_id = 1 }`
---@class paneflow.event.terminal.title_changed: paneflow.event
---@field owner? table The process in the foreground when the title was set
---@field title string
---@field type "terminal.title_changed"

---The plan limits or the activity ledger changed.
---Example: `{ payload = { usage = { import = { files = 0, running = false }, ledger_revision = 3, plans = { { agent = "codex", config_dir = "/home/me/.codex", label = "Default", primary = { resets_at = 1763610000, used_percent = 12.5, window_secs = 18000 }, received_at_ms = 1763600000000, state = "reported", updated_at_ms = 1763600000000 } } } }, seq = 42, source = "server", type = "usage.changed", usage = { import = { files = 0, running = false }, ledger_revision = 3, plans = { { agent = "codex", config_dir = "/home/me/.codex", label = "Default", primary = { resets_at = 1763610000, used_percent = 12.5, window_secs = 18000 }, received_at_ms = 1763600000000, state = "reported", updated_at_ms = 1763600000000 } } } }`
---@class paneflow.event.usage.changed: paneflow.event
---@field usage table
---@field type "usage.changed"

---A workspace was removed.
---Example: `{ payload = {}, seq = 42, source = "session", type = "workspace.closed", workspace_id = 1 }`
---@class paneflow.event.workspace.closed: paneflow.event
---@field type "workspace.closed"

---A workspace was added, at the end of the list unless a workspace.moved follows.
---Example: `{ payload = { title = "api" }, seq = 42, source = "session", title = "api", type = "workspace.created", workspace_id = 1 }`
---@class paneflow.event.workspace.created: paneflow.event
---@field space? string The id of the space it is in; absent outside every space
---@field title string
---@field type "workspace.created"

---A workspace has another place in the list. When several moved at once, applying the events in order gives the new list.
---Example: `{ before_workspace_id = 2, payload = { before_workspace_id = 2 }, seq = 42, source = "session", type = "workspace.moved", workspace_id = 1 }`
---@class paneflow.event.workspace.moved: paneflow.event
---@field before_workspace_id? integer The workspace it now comes before; absent when it is the last one
---@field type "workspace.moved"

---A workspace has another title.
---Example: `{ payload = { title = "api" }, seq = 42, source = "session", title = "api", type = "workspace.renamed", workspace_id = 1 }`
---@class paneflow.event.workspace.renamed: paneflow.event
---@field title string
---@field type "workspace.renamed"

---A workspace became the active one.
---Example: `{ payload = {}, seq = 42, source = "session", type = "workspace.selected", workspace_id = 1 }`
---@class paneflow.event.workspace.selected: paneflow.event
---@field type "workspace.selected"

---A workspace's view changed. data.revision is its new revision, not the view: a client holding a lower revision reads workspace.view. Titles, program status and agent state never send it.
---Example: `{ payload = { revision = 1763600000000042 }, revision = 1763600000000042, seq = 42, source = "session", type = "workspace_view_changed", workspace_id = 1 }`
---@class paneflow.event.workspace_view_changed: paneflow.event
---@field revision integer
---@field type "workspace_view_changed"

---A workspace was added, removed, renamed, reordered or made active: read workspace.list.
---Example: `{ payload = {}, seq = 42, source = "server", type = "workspaces_changed" }`
---@class paneflow.event.workspaces_changed: paneflow.event
---@field type "workspaces_changed"

---Call fn(ctx, ev) for every matching event; at the top level only. A name may be a family such as terminal.*.
---@param event string
---@param fn fun(ctx: paneflow.ctx, ev: paneflow.event)
---@return boolean
---@overload fun(event: "agent.projection", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.agent.projection)): boolean
---@overload fun(event: "agent.state_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.agent.state_changed)): boolean
---@overload fun(event: "config.reloaded", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.config.reloaded)): boolean
---@overload fun(event: "config_error", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.config_error)): boolean
---@overload fun(event: "keymap_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.keymap_changed)): boolean
---@overload fun(event: "layout.changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.layout.changed)): boolean
---@overload fun(event: "network_plugins_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.network_plugins_changed)): boolean
---@overload fun(event: "pane.closed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.pane.closed)): boolean
---@overload fun(event: "pane.created", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.pane.created)): boolean
---@overload fun(event: "pane.focused", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.pane.focused)): boolean
---@overload fun(event: "plugins_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.plugins_changed)): boolean
---@overload fun(event: "slot.closed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.slot.closed)): boolean
---@overload fun(event: "slot.created", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.slot.created)): boolean
---@overload fun(event: "surface.availability_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.surface.availability_changed)): boolean
---@overload fun(event: "surface.closed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.surface.closed)): boolean
---@overload fun(event: "surface.created", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.surface.created)): boolean
---@overload fun(event: "surface.emitted", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.surface.emitted)): boolean
---@overload fun(event: "surface.renamed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.surface.renamed)): boolean
---@overload fun(event: "surface_types_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.surface_types_changed)): boolean
---@overload fun(event: "tab.closed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.tab.closed)): boolean
---@overload fun(event: "tab.created", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.tab.created)): boolean
---@overload fun(event: "tab.renamed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.tab.renamed)): boolean
---@overload fun(event: "tab.selected", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.tab.selected)): boolean
---@overload fun(event: "tailscale_status_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.tailscale_status_changed)): boolean
---@overload fun(event: "terminal.bell", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.bell)): boolean
---@overload fun(event: "terminal.clipboard_written", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.clipboard_written)): boolean
---@overload fun(event: "terminal.cwd_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.cwd_changed)): boolean
---@overload fun(event: "terminal.desktop_notification", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.desktop_notification)): boolean
---@overload fun(event: "terminal.exited", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.exited)): boolean
---@overload fun(event: "terminal.foreground_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.foreground_changed)): boolean
---@overload fun(event: "terminal.ports_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.ports_changed)): boolean
---@overload fun(event: "terminal.program_record_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.program_record_changed)): boolean
---@overload fun(event: "terminal.program_record_removed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.program_record_removed)): boolean
---@overload fun(event: "terminal.program_resume_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.program_resume_changed)): boolean
---@overload fun(event: "terminal.program_status_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.program_status_changed)): boolean
---@overload fun(event: "terminal.progress_report", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.progress_report)): boolean
---@overload fun(event: "terminal.restarted", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.restarted)): boolean
---@overload fun(event: "terminal.resume_record_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.resume_record_changed)): boolean
---@overload fun(event: "terminal.size_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.size_changed)): boolean
---@overload fun(event: "terminal.started", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.started)): boolean
---@overload fun(event: "terminal.title_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.terminal.title_changed)): boolean
---@overload fun(event: "usage.changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.usage.changed)): boolean
---@overload fun(event: "workspace.closed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.workspace.closed)): boolean
---@overload fun(event: "workspace.created", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.workspace.created)): boolean
---@overload fun(event: "workspace.moved", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.workspace.moved)): boolean
---@overload fun(event: "workspace.renamed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.workspace.renamed)): boolean
---@overload fun(event: "workspace.selected", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.workspace.selected)): boolean
---@overload fun(event: "workspace_view_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.workspace_view_changed)): boolean
---@overload fun(event: "workspaces_changed", fn: fun(ctx: paneflow.ctx, ev: paneflow.event.workspaces_changed)): boolean
function paneflow.on(event, fn) end

---The payload a connected client receives; a script does not hear it. Sent after client.follow names the stream of the same name; the payload is one frame of that stream.
---Example: `{ sessions = {  }, type = "snapshot" }`
---Example: `{ activity_source = "declared", agent = { last_event_at_ms = 1763600000000, last_result = "Tests pass", pid = 4242, provider_session_id = "7d0c", source = "terminal", state = "finished", tool = "claude", updated_at_ms = 1763600000000 }, declared_status = nil, emitted_at_ms = 1763600000000, event_source = nil, exit_code = nil, facts = {}, foreground_runtime_id = nil, hook_payload = nil, kind = "ai.stop", notify = nil, outcome = "completed", pid = 4242, program_status_capable = false, program_status_reported = false, runtime_id = nil, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", status = "idle", title = nil, tool = "claude", tool_name = nil, type = "event", updated_at_ms = 1763600000000 }`
---Example: `{ type = "usage", usage = { import = { files = 0, running = false }, ledger_revision = 3, plans = { { agent = "codex", config_dir = "/home/me/.codex", label = "Default", primary = { resets_at = 1763610000, used_percent = 12.5, window_secs = 18000 }, received_at_ms = 1763600000000, state = "reported", updated_at_ms = 1763600000000 } } } }`
---Example: `{ reason = "the worker is stopping", type = "end" }`
---@class paneflow.sent.agent.follow
---@field activity_source? string declared when the program reports its own status, else none
---@field agent? table
---@field declared_status? table
---@field emitted_at_ms? integer
---@field event_source? string interrupt when the user stopped the agent
---@field exit_code? integer
---@field facts? table
---@field foreground_runtime_id? string
---@field hook_payload? any What the agent's hook sent, as the agent wrote it
---@field kind? string The agent event behind this change, such as ai.stop; null when the terminal alone changed
---@field notify? table The notification to show for this change, if any
---@field outcome? string
---@field pid? integer
---@field program_status_capable? boolean
---@field program_status_reported? boolean
---@field reason? string
---@field runtime_id? string
---@field session? string The terminal session id the host assigned
---@field sessions? table[] One row per session, as agent.snapshot returns them
---@field status? string idle, busy, attention or errored
---@field title? string
---@field tool? string
---@field tool_name? string
---@field type "snapshot"|"event"|"usage"|"end"
---@field updated_at_ms? integer
---@field usage? table

---The payload a connected client receives; a script does not hear it. Sent to attached clients when the agent in a terminal changes state. type names the agent.* event.
---Example: `{ payload = { previous = "busy", state = "attention", tool = "claude" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "agent.state_changed", workspace_id = 1 }`
---Example: `{ payload = { activity_source = "declared", agent = { last_event_at_ms = 1763600000000, last_result = "Tests pass", pid = 4242, provider_session_id = "7d0c", source = "terminal", state = "finished", tool = "claude", updated_at_ms = 1763600000000 }, declared_status = nil, emitted_at_ms = 1763600000000, event_source = nil, exit_code = nil, facts = {}, foreground_runtime_id = nil, hook_payload = nil, kind = "ai.stop", notify = nil, outcome = "completed", pid = 4242, program_status_capable = false, program_status_reported = false, runtime_id = nil, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", status = "idle", title = nil, tool = "claude", tool_name = nil, type = "event", updated_at_ms = 1763600000000 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "agent.projection", workspace_id = 1 }`
---@class paneflow.sent.agent_changed
---@field payload table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field session? string The terminal session id the host assigned
---@field surface_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "agent.state_changed"|"agent.projection"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A client.perform names this client: run the action and answer with client.reply {request_id, result} or {request_id, error}.
---Example: `{ action = "surface_read", args = { lines = 50, surface_id = 7 }, origin = "api", request_id = "perform-1", requester = { client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", info = { kind = "app", label = "Desk" } } }`
---@class paneflow.sent.client.perform
---@field action string
---@field args any The arguments of client.perform, null when it had none
---@field origin "key"|"palette"|"api"|"cli"
---@field request_id string Name it in client.reply
---@field requester? table Who called client.perform
---@field surface_id? integer
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A key this client sent with client.key, client.keys or client.action runs a window action: run it.
---Example: `{ action = "toggle_zoom", args = nil, ["repeat"] = false, user = true, window_id = 1 }`
---@class paneflow.sent.client_action
---@field action string
---@field args? table
---@field ["repeat"] boolean Whether the key was held down
---@field user boolean Whether the user pressed the key, not a program
---@field window_id? integer The window_id the client gave with the key

---The payload a connected client receives; a script does not hear it. An action this client started with client.action calls another server the client is connected to. Make the call there and answer with client.reply {request_id, result} or {request_id, error}. Without an answer within 10 seconds, the call fails in the action.
---Example: `{ args = {}, method = "workspace.list", request_id = "call-1", server = "studio" }`
---@class paneflow.sent.client_call_requested
---@field args any
---@field method string
---@field request_id string Name it in client.reply
---@field server string The id this client gave the server in client.action

---The payload a connected client receives; a script does not hear it. What client.list says about a client changed: its label, its connection or its workspaces. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ client = { client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", connected_at = "2026-12-24T09:30:00Z", connection_state = "connected", info = { kind = "app", label = "Desk" }, workspace_ids = { 1 } } }`
---@class paneflow.sent.client_changed
---@field client table

---The payload a connected client receives; a script does not hear it. A client attached to a workspace. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", connected_at = "2026-12-24T09:30:00Z", workspace_id = 1 }`
---@class paneflow.sent.client_connected
---@field client_id string
---@field connected_at string When it attached, as an RFC 3339 time in UTC
---@field identity? table Who the server knows the client to be
---@field workspace_id? integer Absent when the client attached to every workspace

---The payload a connected client receives; a script does not hear it. The connection of a client attached to a workspace was lost, or came back. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", connection_lost_at = "2026-12-24T09:30:00Z", connection_state = "lost", workspace_id = 1 }`
---@class paneflow.sent.client_connection_changed
---@field client_id string
---@field connection_lost_at? string Absent once the client is connected again
---@field connection_state "connected"|"lost"
---@field identity? table Who the server knows the client to be
---@field workspace_id? integer Absent when the client is attached to every workspace

---The payload a connected client receives; a script does not hear it. A client is no longer attached to a workspace. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", workspace_id = 1 }`
---@class paneflow.sent.client_disconnected
---@field client_id string
---@field identity? table Who the server knows the client to be
---@field workspace_id? integer Absent when the client was attached to every workspace

---The payload a connected client receives; a script does not hear it. A client connected. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ client = { client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", connected_at = "2026-12-24T09:30:00Z", connection_state = "connected", info = { kind = "app", label = "Desk" }, workspace_ids = { 1 } } }`
---@class paneflow.sent.client_joined
---@field client table

---The payload a connected client receives; a script does not hear it. A client left, or stayed lost for 60 seconds. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f" }`
---@class paneflow.sent.client_left
---@field client_id string

---The payload a connected client receives; a script does not hear it. A client.perform ended. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ action = "surface_read", client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", outcome = "performed", requester = { client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", info = { kind = "app", label = "Desk" } } }`
---@class paneflow.sent.client_performed
---@field action string
---@field client_id string The client that was asked
---@field error? table Why it was not performed; absent when it was
---@field outcome "performed"|"refused"|"failed"|"timeout"
---@field requester table

---The payload a connected client receives; a script does not hear it. The scripts of a client fell too far behind to receive an event. Sent once until they catch up, to the client itself. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", event_name = "terminal.title_changed", workspace_id = 1 }`
---@class paneflow.sent.client_script_events_dropped
---@field client_id string
---@field event_name string The first event its scripts missed, such as terminal.exited
---@field workspace_id? integer The workspace of the first event its scripts missed

---The payload a connected client receives; a script does not hear it. The scripts of a client ended on their own: they took too much time or memory, or stopped answering. Their shortcuts are gone: read client.keymap again, and give them back with client.set_script. Sent to the client itself. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ client_id = "client:6f1c2b9e-3d4a-4b8c-9e2f-0a1b2c3d4e5f", reason = "the script was stopped: it took too much memory" }`
---@class paneflow.sent.client_script_stopped
---@field client_id string
---@field reason string Why, in one sentence

---The payload a connected client receives; a script does not hear it. A key this client sent showed another surface: bring it into view.
---Example: `{ surface_id = 7, user = true, window_id = 1 }`
---@class paneflow.sent.client_shown
---@field surface_id integer
---@field user boolean Whether the user pressed the key, not a program
---@field window_id? integer The window_id the client gave with the key

---The payload a connected client receives; a script does not hear it. init.lua was loaded again. When ok is false the previous configuration stayed active. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ data = { actions = 2, bindings = 1, errors = 1, found = true, ok = false, path = "/home/me/.paneflow/init.lua", problem = { file = "init.lua", line = 7, message = "unexpected symbol near 'end'", severity = "error" }, warnings = 0 }, seq = 42, ts = 1763600000000, type = "config.reloaded" }`
---@class paneflow.sent.config.reloaded
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "config.reloaded"

---The payload a connected client receives; a script does not hear it. A shortcut could not be read, or the action it runs failed. Sent to every client attached to a workspace.
---Example: `{ data = { file = "init.lua", key = "ctrl-alt-d", line = 12, message = "no action named dev", source = "init.lua:12" }, seq = 42, ts = 1763600000000, type = "config_error" }`
---@class paneflow.sent.config_error
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "config_error"

---The payload a connected client receives; a script does not hear it. An event was larger than the message limit; this one takes its place and its seq. Read the state it concerned again. An event that carries a request is never dropped: the request fails with too_large.
---Example: `{ event_type = "surface_event", payload_type = "terminal.title_changed", session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", size = 1100000, surface_id = 7, workspace_id = 1 }`
---@class paneflow.sent.event_dropped
---@field event_type string The name of the event that was not delivered
---@field payload_type? string The type inside its payload, such as terminal.title_changed in a surface_event
---@field session? string The terminal session id the host assigned
---@field size integer Bytes of the event's {type, payload} object
---@field surface_id? integer
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. Sent after client.follow names the stream of the same name; the payload is one frame of that stream.
---Example: `{ data = { title = "api" }, seq = 42, ts = 1763600000000, type = "workspace.created", workspace_id = 1 }`
---Example: `{ data = {}, seq = 42, ts = 1763600000000, type = "workspace.closed", workspace_id = 1 }`
---Example: `{ data = { title = "api" }, seq = 42, ts = 1763600000000, type = "workspace.renamed", workspace_id = 1 }`
---Example: `{ data = { before_workspace_id = 2 }, seq = 42, ts = 1763600000000, type = "workspace.moved", workspace_id = 1 }`
---Example: `{ data = {}, seq = 42, ts = 1763600000000, type = "workspace.selected", workspace_id = 1 }`
---Example: `{ data = { name = "tests" }, seq = 42, tab_id = 2, ts = 1763600000000, type = "tab.created", workspace_id = 1 }`
---Example: `{ data = {}, seq = 42, tab_id = 2, ts = 1763600000000, type = "tab.closed", workspace_id = 1 }`
---Example: `{ data = { name = "tests" }, seq = 42, tab_id = 2, ts = 1763600000000, type = "tab.renamed", workspace_id = 1 }`
---Example: `{ data = {}, seq = 42, tab_id = 2, ts = 1763600000000, type = "tab.selected", workspace_id = 1 }`
---Example: `{ data = {}, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "slot.created", workspace_id = 1 }`
---Example: `{ data = {}, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "slot.closed", workspace_id = 1 }`
---Example: `{ data = {}, pane_id = 5, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "pane.created", workspace_id = 1 }`
---Example: `{ data = {}, pane_id = 5, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "pane.closed", workspace_id = 1 }`
---Example: `{ data = { same_slot = false }, pane_id = 5, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "pane.focused", workspace_id = 1 }`
---Example: `{ data = { drag = {  }, drop = { "file", "directory" }, label = "tests", type = "terminal", ui = { "terminal" }, variant = "terminal.shell" }, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.created", workspace_id = 1 }`
---Example: `{ data = { label = "tests", reason = "exit", type = "terminal", variant = "terminal.shell" }, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.closed", workspace_id = 1 }`
---Example: `{ data = { name = "crossed", payload = { value = 12 }, type = "meter" }, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.emitted", workspace_id = 1 }`
---Example: `{ data = { availability = { message = "The surface could not start again.", reason = "restore_failed", retry_at = "2026-12-24T15:04:05Z", state = "unavailable" } }, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.availability_changed", workspace_id = 1 }`
---Example: `{ data = {}, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.renamed", workspace_id = 1 }`
---Example: `{ data = { revision = 13 }, seq = 42, tab_id = 2, ts = 1763600000000, type = "layout.changed", workspace_id = 1 }`
---Example: `{ data = { revision = 1763600000000042 }, seq = 42, ts = 1763600000000, type = "workspace_view_changed", workspace_id = 1 }`
---Example: `{ data = {}, seq = 42, ts = 1763600000000, type = "workspaces_changed" }`
---Example: `{ data = { cwd = "/home/me/project", owner = { name = "zsh", pid = 4242 } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.cwd_changed", workspace_id = 1 }`
---Example: `{ data = { owner = { name = "cargo", pid = 4242 }, title = "cargo build" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.title_changed", workspace_id = 1 }`
---Example: `{ data = { cell = { height = 18, width = 9 }, client_id = "client:1", cols = 120, owner = "client:1", rows = 40 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.size_changed", workspace_id = 1 }`
---Example: `{ data = { bell_at_ms = 1763600000000 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.bell", workspace_id = 1 }`
---Example: `{ data = { bytes = 6, id = 1763600000000, text = "copied" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.clipboard_written", workspace_id = 1 }`
---Example: `{ data = { body = "Build finished", id = 1763600000000, title = "cargo" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.desktop_notification", workspace_id = 1 }`
---Example: `{ data = { id = 1763600000000, progress = 40, state = "set" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.progress_report", workspace_id = 1 }`
---Example: `{ data = { exit_code = 0, lifecycle = "exited" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.exited", workspace_id = 1 }`
---Example: `{ data = { generation = 1, lifecycle = "running" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.started", workspace_id = 1 }`
---Example: `{ data = { generation = 2, lifecycle = "running" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.restarted", workspace_id = 1 }`
---Example: `{ data = { ancestors = { { name = "zsh", pid = 4200 } }, foreground = { argv0 = "cargo", name = "cargo", pid = 4242 }, generation = 3 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.foreground_changed", workspace_id = 1 }`
---Example: `{ data = { ports = { { address = "127.0.0.1", first_seen_at_ms = 1763600000000, pid = 4242, port = 5173, protocol = "tcp" } }, processes = { { argv0 = "node", cwd = "/home/me/app", name = "node", path = "/usr/bin/node", pid = 4242, script = "/home/me/app/node_modules/.bin/vite" } }, status = "ok" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.ports_changed", workspace_id = 1 }`
---Example: `{ data = { declared_status = { app = "claude", state = "working", turns = 1 }, program_status_capable = true, program_status_reported = true }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.program_status_changed", workspace_id = 1 }`
---Example: `{ data = { agent_session = { cwd = "/home/me/project", id = "7d0c", runtime = "claude" } }, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "terminal.resume_record_changed", workspace_id = 1 }`
---Example: `{ data = { id = "build/test", reason = "report", record = { effective_app = "cargo", generation = 1763600000000000, id = "build/test", msg = "12 of 30", owner = { name = "cargo", pid = 4242 }, progress = 40, state = "working", title = "Tests", updated_at_ms = 1763600000000 } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.program_record_changed", workspace_id = 1 }`
---Example: `{ data = { ids = { "build", "build/test" }, reason = "prompt" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.program_record_removed", workspace_id = 1 }`
---Example: `{ data = { reason = "report", records = { { chosen = true, cwd = "/home/me/project", owner = { name = "claude", pid = 4242 }, program = "claude", record = 3, reported_at = 1763600000000, rule = "claude-code", source = "report", trusted = true, untrusted_reason = nil } } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.program_resume_changed", workspace_id = 1 }`
---Example: `{ data = { previous = "busy", state = "attention", tool = "claude" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "agent.state_changed", workspace_id = 1 }`
---Example: `{ data = { activity_source = "declared", agent = { last_event_at_ms = 1763600000000, last_result = "Tests pass", pid = 4242, provider_session_id = "7d0c", source = "terminal", state = "finished", tool = "claude", updated_at_ms = 1763600000000 }, declared_status = nil, emitted_at_ms = 1763600000000, event_source = nil, exit_code = nil, facts = {}, foreground_runtime_id = nil, hook_payload = nil, kind = "ai.stop", notify = nil, outcome = "completed", pid = 4242, program_status_capable = false, program_status_reported = false, runtime_id = nil, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", status = "idle", title = nil, tool = "claude", tool_name = nil, type = "event", updated_at_ms = 1763600000000 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "agent.projection", workspace_id = 1 }`
---Example: `{ data = { usage = { import = { files = 0, running = false }, ledger_revision = 3, plans = { { agent = "codex", config_dir = "/home/me/.codex", label = "Default", primary = { resets_at = 1763610000, used_percent = 12.5, window_secs = 18000 }, received_at_ms = 1763600000000, state = "reported", updated_at_ms = 1763600000000 } } } }, seq = 42, ts = 1763600000000, type = "usage.changed" }`
---Example: `{ data = { generation = 3 }, seq = 42, ts = 1763600000000, type = "plugins_changed" }`
---Example: `{ data = { network_plugins = {  } }, seq = 42, ts = 1763600000000, type = "network_plugins_changed" }`
---Example: `{ data = { allow_tailnet_members = false, state = "disabled" }, seq = 42, ts = 1763600000000, type = "tailscale_status_changed" }`
---Example: `{ data = { generation = 3, types = { "meter" } }, seq = 42, ts = 1763600000000, type = "surface_types_changed" }`
---Example: `{ data = { actions = 2, bindings = 1, errors = 1, found = true, ok = false, path = "/home/me/.paneflow/init.lua", problem = { file = "init.lua", line = 7, message = "unexpected symbol near 'end'", severity = "error" }, warnings = 0 }, seq = 42, ts = 1763600000000, type = "config.reloaded" }`
---Example: `{ data = { generation = 2, hash = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08", revision = 4 }, seq = 42, ts = 1763600000000, type = "keymap_changed" }`
---Example: `{ data = { file = "init.lua", key = "ctrl-alt-d", line = 12, message = "no action named dev", source = "init.lua:12" }, seq = 42, ts = 1763600000000, type = "config_error" }`
---Example: `{ reason = "the worker is stopping", type = "end" }`
---@class paneflow.sent.events.follow
---@field data? table
---@field pane_id? integer
---@field reason? string
---@field seq? integer Position in the worker's log: consecutive from 1 for a worker start
---@field session? string The terminal session id the host assigned
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field surface_id? integer
---@field tab_id? integer
---@field ts? integer Milliseconds since the Unix epoch when the worker appended it
---@field type "workspace.created"|"workspace.closed"|"workspace.renamed"|"workspace.moved"|"workspace.selected"|"tab.created"|"tab.closed"|"tab.renamed"|"tab.selected"|"slot.created"|"slot.closed"|"pane.created"|"pane.closed"|"pane.focused"|"surface.created"|"surface.closed"|"surface.emitted"|"surface.availability_changed"|"surface.renamed"|"layout.changed"|"workspace_view_changed"|"workspaces_changed"|"terminal.cwd_changed"|"terminal.title_changed"|"terminal.size_changed"|"terminal.bell"|"terminal.clipboard_written"|"terminal.desktop_notification"|"terminal.progress_report"|"terminal.exited"|"terminal.started"|"terminal.restarted"|"terminal.foreground_changed"|"terminal.ports_changed"|"terminal.program_status_changed"|"terminal.resume_record_changed"|"terminal.program_record_changed"|"terminal.program_record_removed"|"terminal.program_resume_changed"|"agent.state_changed"|"agent.projection"|"usage.changed"|"plugins_changed"|"network_plugins_changed"|"tailscale_status_changed"|"surface_types_changed"|"config.reloaded"|"keymap_changed"|"config_error"|"end"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. The list of hosts.list changed, because a client saved or removed a server or init.lua loaded again. Call hosts.list unless its last hash matches the hash in this event.
---Example: `{ hash = "3f1c0e9a-2b7d-4c3e-8f5a-1b2c3d4e5f60" }`
---@class paneflow.sent.hosts_changed
---@field hash string The hash hosts.list now returns

---The payload a connected client receives; a script does not hear it. The key bindings changed: read client.keymap unless you already hold this revision. Sent to every client attached to a workspace.
---Example: `{ data = { generation = 2, hash = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08", revision = 4 }, seq = 42, ts = 1763600000000, type = "keymap_changed" }`
---@class paneflow.sent.keymap_changed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "keymap_changed"

---The payload a connected client receives; a script does not hear it. The panes of a tab are arranged another way. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { revision = 13 }, seq = 42, tab_id = 2, ts = 1763600000000, type = "layout.changed", workspace_id = 1 }`
---@class paneflow.sent.layout.changed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "layout.changed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. Network plugin states changed. Read server.status on the local socket for a sign-in link. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ data = { network_plugins = {  } }, seq = 42, ts = 1763600000000, type = "network_plugins_changed" }`
---@class paneflow.sent.network_plugins_changed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "network_plugins_changed"

---The payload a connected client receives; a script does not hear it. A pane was removed. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = {}, pane_id = 5, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "pane.closed", workspace_id = 1 }`
---@class paneflow.sent.pane.closed
---@field data table
---@field pane_id? integer
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "pane.closed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A pane was added to a place. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = {}, pane_id = 5, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "pane.created", workspace_id = 1 }`
---@class paneflow.sent.pane.created
---@field data table
---@field pane_id? integer
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "pane.created"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. Another pane of the tab has the focus. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { same_slot = false }, pane_id = 5, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "pane.focused", workspace_id = 1 }`
---@class paneflow.sent.pane.focused
---@field data table
---@field pane_id? integer
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "pane.focused"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. The list of configured plugins changed Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ data = { generation = 3 }, seq = 42, ts = 1763600000000, type = "plugins_changed" }`
---@class paneflow.sent.plugins_changed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "plugins_changed"

---The payload a connected client receives; a script does not hear it. Sent after client.follow names the stream of the same name; the payload is one frame of that stream.
---Example: `{ id = 3, remaining_ms = 300000, requested_at_ms = 1763600000000, spec = { kind = "input", title = "Branch name" }, type = "requested" }`
---Example: `{ id = 3, reason = "answered", type = "ended" }`
---Example: `{ reason = "the worker is stopping", type = "end" }`
---@class paneflow.sent.prompt.follow
---@field id? integer
---@field origin? table
---@field reason? "answered"|"cancelled"|"timeout"|"no_client"|"failed"|"unsupported"|string
---@field remaining_ms? integer Milliseconds left before the prompt ends with timeout
---@field requested_at_ms? integer
---@field spec? table
---@field token? string This client's token for prompt.reply
---@field type "requested"|"ended"|"end"

---The payload a connected client receives; a script does not hear it. A place was removed from a tab. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = {}, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "slot.closed", workspace_id = 1 }`
---@class paneflow.sent.slot.closed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "slot.closed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A place was added to a tab: it holds one pane, or a group of panes. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = {}, seq = 42, slot_id = 4, tab_id = 2, ts = 1763600000000, type = "slot.created", workspace_id = 1 }`
---@class paneflow.sent.slot.created
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "slot.created"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A surface became unavailable, starts again, or can be used again. The view of its workspace has a new revision too. Sent to the clients attached to its workspace with workspace.attach, or with workspace.attach_all and event_scope all.
---Example: `{ data = { availability = { message = "The surface could not start again.", reason = "restore_failed", retry_at = "2026-12-24T15:04:05Z", state = "unavailable" } }, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.availability_changed", workspace_id = 1 }`
---@class paneflow.sent.surface.availability_changed
---@field data table
---@field pane_id? integer
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field session? string The terminal session id the host assigned
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field surface_id? integer
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "surface.availability_changed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A surface was removed. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { label = "tests", reason = "exit", type = "terminal", variant = "terminal.shell" }, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.closed", workspace_id = 1 }`
---@class paneflow.sent.surface.closed
---@field data table
---@field pane_id? integer
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field session? string The terminal session id the host assigned
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field surface_id? integer
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "surface.closed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A surface was added to a pane. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { drag = {  }, drop = { "file", "directory" }, label = "tests", type = "terminal", ui = { "terminal" }, variant = "terminal.shell" }, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.created", workspace_id = 1 }`
---@class paneflow.sent.surface.created
---@field data table
---@field pane_id? integer
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field session? string The terminal session id the host assigned
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field surface_id? integer
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "surface.created"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A surface sent one of the events its type declares. Sent to the clients attached to its workspace with workspace.attach, or with workspace.attach_all and event_scope all.
---Example: `{ data = { name = "crossed", payload = { value = 12 }, type = "meter" }, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.emitted", workspace_id = 1 }`
---@class paneflow.sent.surface.emitted
---@field data table
---@field pane_id? integer
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field session? string The terminal session id the host assigned
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field surface_id? integer
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "surface.emitted"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A surface has another name. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = {}, pane_id = 5, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", slot_id = 4, surface_id = 7, tab_id = 2, ts = 1763600000000, type = "surface.renamed", workspace_id = 1 }`
---@class paneflow.sent.surface.renamed
---@field data table
---@field pane_id? integer
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field session? string The terminal session id the host assigned
---@field slot_id? integer The place in the split tree that holds the pane; the panes of a group share it
---@field surface_id? integer
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "surface.renamed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. Sent to attached clients when something about a terminal changes: its title, working directory, foreground process, program status, resume record or bell, or when its session starts, runs again or exits. type names the terminal.* event and payload is its newest value; several changes of one kind in one flush send only the newest. terminal.selection_copied and terminal.url_clicked answer the mouse of one client: they go to that client alone, attached or not, and have no seq.
---Example: `{ payload = { cwd = "/home/me/project", owner = { name = "zsh", pid = 4242 } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.cwd_changed", workspace_id = 1 }`
---Example: `{ payload = { owner = { name = "cargo", pid = 4242 }, title = "cargo build" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.title_changed", workspace_id = 1 }`
---Example: `{ payload = { cell = { height = 18, width = 9 }, client_id = "client:1", cols = 120, owner = "client:1", rows = 40 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.size_changed", workspace_id = 1 }`
---Example: `{ payload = { bell_at_ms = 1763600000000 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.bell", workspace_id = 1 }`
---Example: `{ payload = { bytes = 6, id = 1763600000000, text = "copied" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.clipboard_written", workspace_id = 1 }`
---Example: `{ payload = { body = "Build finished", id = 1763600000000, title = "cargo" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.desktop_notification", workspace_id = 1 }`
---Example: `{ payload = { id = 1763600000000, progress = 40, state = "set" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.progress_report", workspace_id = 1 }`
---Example: `{ payload = { exit_code = 0, lifecycle = "exited" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.exited", workspace_id = 1 }`
---Example: `{ payload = { generation = 1, lifecycle = "running" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.started", workspace_id = 1 }`
---Example: `{ payload = { generation = 2, lifecycle = "running" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.restarted", workspace_id = 1 }`
---Example: `{ payload = { ancestors = { { name = "zsh", pid = 4200 } }, foreground = { argv0 = "cargo", name = "cargo", pid = 4242 }, generation = 3 }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.foreground_changed", workspace_id = 1 }`
---Example: `{ payload = { ports = { { address = "127.0.0.1", first_seen_at_ms = 1763600000000, pid = 4242, port = 5173, protocol = "tcp" } }, processes = { { argv0 = "node", cwd = "/home/me/app", name = "node", path = "/usr/bin/node", pid = 4242, script = "/home/me/app/node_modules/.bin/vite" } }, status = "ok" }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.ports_changed", workspace_id = 1 }`
---Example: `{ payload = { declared_status = { app = "claude", state = "working", turns = 1 }, program_status_capable = true, program_status_reported = true }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.program_status_changed", workspace_id = 1 }`
---Example: `{ payload = { agent_session = { cwd = "/home/me/project", id = "7d0c", runtime = "claude" } }, seq = 42, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.resume_record_changed", workspace_id = 1 }`
---Example: `{ payload = { bytes = 10, text = "cargo test" }, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.selection_copied", workspace_id = 1 }`
---Example: `{ payload = { url = "https://paneflow.dev/docs" }, session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, ts = 1763600000000, type = "terminal.url_clicked", workspace_id = 1 }`
---@class paneflow.sent.surface_event
---@field payload table
---@field seq? integer Position in the worker's log: consecutive from 1 for a worker start
---@field session? string The terminal session id the host assigned
---@field surface_id? integer
---@field ts integer
---@field type "terminal.cwd_changed"|"terminal.title_changed"|"terminal.size_changed"|"terminal.bell"|"terminal.clipboard_written"|"terminal.desktop_notification"|"terminal.progress_report"|"terminal.exited"|"terminal.started"|"terminal.restarted"|"terminal.foreground_changed"|"terminal.ports_changed"|"terminal.program_status_changed"|"terminal.resume_record_changed"|"terminal.selection_copied"|"terminal.url_clicked"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. Another client, or none, now sets a terminal's size. Sent to the clients that show it.
---Example: `{ owner = "client-2", previous_owner = nil, reason = "take", session = "0190e4d2-7b2a-7c3d-8e4f-a1b2c3d4e5f6", surface_id = 7, workspace_id = 1 }`
---@class paneflow.sent.surface_owner_changed
---@field owner? string The client whose size the terminal has; null when nobody owns it
---@field previous_owner? string
---@field reason string What moved the ownership: take, request, create, disown, detach, lost, disconnect, restore or undo
---@field session string The terminal session id the host assigned
---@field surface_id? integer The surface that shows the session, or the id this client asked for it with
---@field workspace_id? integer null while no workspace shows the session

---The payload a connected client receives; a script does not hear it. Types of surface were added, replaced, removed, stopped or started again: read surface_type.list. Changes close together come as one event. Sent to every client attached to a workspace.
---Example: `{ data = { generation = 3, types = { "meter" } }, seq = 42, ts = 1763600000000, type = "surface_types_changed" }`
---@class paneflow.sent.surface_types_changed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "surface_types_changed"

---The payload a connected client receives; a script does not hear it. A tab was removed. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = {}, seq = 42, tab_id = 2, ts = 1763600000000, type = "tab.closed", workspace_id = 1 }`
---@class paneflow.sent.tab.closed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "tab.closed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A tab was added to a workspace. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { name = "tests" }, seq = 42, tab_id = 2, ts = 1763600000000, type = "tab.created", workspace_id = 1 }`
---@class paneflow.sent.tab.created
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "tab.created"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A tab has another name, or none. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { name = "tests" }, seq = 42, tab_id = 2, ts = 1763600000000, type = "tab.renamed", workspace_id = 1 }`
---@class paneflow.sent.tab.renamed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "tab.renamed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. Another tab became the active one of its workspace. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = {}, seq = 42, tab_id = 2, ts = 1763600000000, type = "tab.selected", workspace_id = 1 }`
---@class paneflow.sent.tab.selected
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field tab_id? integer
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "tab.selected"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. The built-in Tailscale status changed. Read server.status on the local socket for a sign-in link. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ data = { allow_tailnet_members = false, state = "disabled" }, seq = 42, ts = 1763600000000, type = "tailscale_status_changed" }`
---@class paneflow.sent.tailscale_status_changed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "tailscale_status_changed"

---The payload a connected client receives; a script does not hear it. The plan limits or the activity ledger changed. Sent to the clients attached with workspace.attach_all and event_scope all.
---Example: `{ data = { usage = { import = { files = 0, running = false }, ledger_revision = 3, plans = { { agent = "codex", config_dir = "/home/me/.codex", label = "Default", primary = { resets_at = 1763610000, used_percent = 12.5, window_secs = 18000 }, received_at_ms = 1763600000000, state = "reported", updated_at_ms = 1763600000000 } } } }, seq = 42, ts = 1763600000000, type = "usage.changed" }`
---@class paneflow.sent.usage.changed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "usage.changed"

---The payload a connected client receives; a script does not hear it. A workspace was removed. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = {}, seq = 42, ts = 1763600000000, type = "workspace.closed", workspace_id = 1 }`
---@class paneflow.sent.workspace.closed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "workspace.closed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A workspace was added, at the end of the list unless a workspace.moved follows. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { title = "api" }, seq = 42, ts = 1763600000000, type = "workspace.created", workspace_id = 1 }`
---@class paneflow.sent.workspace.created
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "workspace.created"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A workspace has another place in the list. When several moved at once, applying the events in order gives the new list. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { before_workspace_id = 2 }, seq = 42, ts = 1763600000000, type = "workspace.moved", workspace_id = 1 }`
---@class paneflow.sent.workspace.moved
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "workspace.moved"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A workspace has another title. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { title = "api" }, seq = 42, ts = 1763600000000, type = "workspace.renamed", workspace_id = 1 }`
---@class paneflow.sent.workspace.renamed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "workspace.renamed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A workspace became the active one. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = {}, seq = 42, ts = 1763600000000, type = "workspace.selected", workspace_id = 1 }`
---@class paneflow.sent.workspace.selected
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "workspace.selected"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A workspace's view changed. data.revision is its new revision, not the view: a client holding a lower revision reads workspace.view. Titles, program status and agent state never send it. Sent to the clients attached to the workspace with workspace.attach or workspace.attach_all.
---Example: `{ data = { revision = 1763600000000042 }, seq = 42, ts = 1763600000000, type = "workspace_view_changed", workspace_id = 1 }`
---@class paneflow.sent.workspace_view_changed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "workspace_view_changed"
---@field workspace_id? integer

---The payload a connected client receives; a script does not hear it. A workspace was added, removed, renamed, reordered or made active: read workspace.list. Sent to every client attached to a workspace.
---Example: `{ data = {}, seq = 42, ts = 1763600000000, type = "workspaces_changed" }`
---@class paneflow.sent.workspaces_changed
---@field data table
---@field seq integer Position in the worker's log: consecutive from 1 for a worker start
---@field ts integer Milliseconds since the Unix epoch when the worker appended it
---@field type "workspaces_changed"

---@class paneflow.action.invoke.params
---@field args? table The action's arguments, checked against its declared schema
---@field ctx? table
---@field name string
---@field wait_ms? integer Milliseconds to wait for the run to end, at most 25000; past it the reply is {status: running, run_id} and action.wait keeps waiting. Absent waits for the end

---@class paneflow.action.invoke.result
---@field result? any
---@field run_id? string
---@field status? "done"|"running"|"rate_limited"

---Run an action of init.lua with arguments and return what it returned. Arguments are checked against its schema first; a run is stopped after 30 seconds. With wait_ms, a run still going past it answers {status: running, run_id} for action.wait. With ctx.origin agent, only an action declared with agents = true runs.
---@param params paneflow.action.invoke.params
---@return paneflow.action.invoke.result? result
---@return string? message
---@return integer? code
paneflow.action.invoke = function(params) end

---@class paneflow.action.list.params

---@class paneflow.action.list.result
---@field actions table[]

---List the actions init.lua declared, with their titles, argument schemas and sources.
---@param params paneflow.action.list.params?
---@return paneflow.action.list.result? result
---@return string? message
---@return integer? code
paneflow.action.list = function(params) end

---@class paneflow.action.wait.params
---@field run_id string
---@field wait_ms? integer Milliseconds to wait, 0 by default, at most 25000

---@class paneflow.action.wait.result
---@field result? any
---@field run_id? string
---@field status? "done"|"running"|"rate_limited"

---Keep waiting on an action run that action.invoke returned as {status: running, run_id}: the run's result with status done, the same running status, or the action's error.
---@param params paneflow.action.wait.params
---@return paneflow.action.wait.result? result
---@return string? message
---@return integer? code
paneflow.action.wait = function(params) end

---@class paneflow.agent
paneflow.agent = {}

---@class paneflow.agent.activity_log.params
---@field limit? integer Entries to return, 50 by default

---@class paneflow.agent.activity_log.result
---@field entries any[]

---Read the most recent agent activity entries.
---@param params paneflow.agent.activity_log.params?
---@return paneflow.agent.activity_log.result? result
---@return string? message
---@return integer? code
paneflow.agent.activity_log = function(params) end

---@class paneflow.agent.follow.params

---@class paneflow.agent.follow.result
---@field capabilities string[]
---@field core_connected boolean
---@field following? boolean
---@field sessions any[]
---@field usage any
---@field worker table

---Stream the session projection: a snapshot header, then one frame per reduced transition.
---@param params paneflow.agent.follow.params?
---@return paneflow.agent.follow.result? result
---@return string? message
---@return integer? code
paneflow.agent.follow = function(params) end

---@class paneflow.agent.snapshot.params

---@class paneflow.agent.snapshot.result
---@field capabilities string[]
---@field core_connected boolean
---@field following? boolean
---@field sessions any[]
---@field usage any
---@field worker table

---Read every session's reduced agent row and the usage frame.
---@param params paneflow.agent.snapshot.params?
---@return paneflow.agent.snapshot.result? result
---@return string? message
---@return integer? code
paneflow.agent.snapshot = function(params) end

---@class paneflow.agent_prompt
paneflow.agent_prompt = {}

---@class paneflow.agent_prompt.resolve.params
---@field agent? string The agent's runtime name, such as claude or codex
---@field event "ask_user_question"|"permission_request"
---@field payload any The hook's input JSON, as the agent wrote it
---@field session? string The Paneflow session of the agent; the worker replaces it with the caller's own session when the caller runs in a pane

---@class paneflow.agent_prompt.resolve.result
---@field output? any
---@field reason? string
---@field status "answered"|"declined"

---Ask the user, in the window, the question or the permission request a coding agent's hook received, when agent_prompts is paneflow in paneflow.json. Holds one 300 second deadline for the whole call and replies answered with the JSON the hook prints, or declined, after which the agent asks in its own terminal.
---@param params paneflow.agent_prompt.resolve.params
---@return paneflow.agent_prompt.resolve.result? result
---@return string? message
---@return integer? code
paneflow.agent_prompt.resolve = function(params) end

---@class paneflow.client.action.params
---@field action string
---@field args? table The action's arguments, instead of those of its shortcut
---@field grant? string Accepted from earlier windows and ignored: the server authorizes what a Lua shortcut's run does
---@field key? string
---@field origin? "key"|"palette"|"api"|"cli" What started the action, read in ctx.origin; key by default
---@field server? string The name, among servers, of the server the client shows; the action reads it in ctx.server
---@field servers? table[] The other servers this client is connected to. An action of init.lua can call one with paneflow.client.server: the server then sends this client client_call_requested
---@field surface_id? integer
---@field window_id? integer
---@field workspace_id? integer

---@class paneflow.client.action.result
---@field handled boolean
---@field ordered_after? string
---@field result? any

---Run an action from the current keymap. Window actions return to the caller as client_action events with action, args, window_id, user, which is true only when the caller has the window principal, and repeat, which is true only when client.key matched a held key's repeat. A server action that brings a terminal into view (new_tab, next_tab, previous_tab, undo_close_pane, toggle_zoom) returns a client_shown event with surface_id, window_id, and the same user flag.
---@param params paneflow.client.action.params
---@return paneflow.client.action.result? result
---@return string? message
---@return integer? code
paneflow.client.action = function(params) end

---@class paneflow.client.bootstrap.params
---@field attach_workspace_ids? integer[] The workspaces to attach to, as workspace.attach does; an unknown one is skipped. When absent, the workspace whose view comes back; an empty list attaches to none
---@field data_tickets? table[] The data tickets wanted for the visible surfaces of the views that come back; one plain ticket for each visible terminal when absent
---@field event_scope? "workspace"|"all" When given, also follow every workspace, as workspace.attach_all does with this scope
---@field preferred_workspace_id? integer The workspace to return the view of; the active workspace when it is absent or names no workspace

---@class paneflow.client.bootstrap.result
---@field attached_workspaces table[]
---@field client_id string
---@field status any
---@field tickets table[]
---@field view? table
---@field workspace? table
---@field workspaces table[]

---Return in one round trip what a client needs for its first frame: the server's status, the workspace list, the preferred workspace's view (the active one when it names none) and data tickets for the visible terminals. It also attaches the client to that workspace, or to the ones it names.
---@param params paneflow.client.bootstrap.params?
---@return paneflow.client.bootstrap.result? result
---@return string? message
---@return integer? code
paneflow.client.bootstrap = function(params) end

---@class paneflow.client.dispatch_action.params
---@field name string A name from client.list_actions, such as toggle_zoom

---@class paneflow.client.dispatch_action.result
---@field dispatched boolean
---@field name string

---Dispatch a built-in action in the window that started the run. Only that window can act on its current focus or use its clipboard. To name a target explicitly, use methods such as surface.send_text or session.stop.
---@param params paneflow.client.dispatch_action.params
---@return paneflow.client.dispatch_action.result? result
---@return string? message
---@return integer? code
paneflow.client.dispatch_action = function(params) end

---@class paneflow.client.follow.params
---@field method string The stream to follow on this connection: events.follow, agent.follow, or prompt.follow, authorized as that method
---@field params? any The stream's own parameters, as its method describes them

---@class paneflow.client.follow.result

---Follow one of the server's streams on this control connection: the stream's header answers the call, then each frame arrives as an event named after the stream. Following a stream again replaces the earlier follow; without since, the events the earlier follow had not delivered yet are lost.
---@param params paneflow.client.follow.params
---@return paneflow.client.follow.result? result
---@return string? message
---@return integer? code
paneflow.client.follow = function(params) end

---@class paneflow.client.inspect.params
---@field client_id string The client_id client.list names

---@class paneflow.client.inspect.result
---@field actions? table[]
---@field client table

---Read one client: what client.list says about it, and the actions it performs itself.
---@param params paneflow.client.inspect.params
---@return paneflow.client.inspect.result? result
---@return string? message
---@return integer? code
paneflow.client.inspect = function(params) end

---@class paneflow.client.key.params
---@field attachment? table
---@field binding? string Run the binding client.keymap lists under this key, instead of matching the key itself. For a client that resolved a mode, a sequence or a keyboard layout
---@field key table
---@field option_as_meta? boolean
---@field prefix? string[] The keys pressed before this one when it ends a key sequence, in order, such as ["ctrl-b"]. The key then reaches only the binding of that exact sequence. The server remembers no key between requests
---@field program_only? boolean Write the key to the program without looking for a shortcut, as for the keys of a sequence that was abandoned
---@field shortcut_only? boolean Run the shortcut the key is bound to, if any, and never write the key to the program
---@field surface_id? integer The terminal the key is typed in; the one in front of the workspace by default. A surface whose ui lists document before terminal takes no key, unless attachment names the session of the terminal the client draws for it
---@field window_id? integer
---@field workspace_id integer

---@class paneflow.client.key.result
---@field bound? boolean
---@field handled boolean
---@field owner? string
---@field written? boolean

---Match a shortcut or encode the key using the terminal modes of a workspace surface. A shortcut bound to a window action, or to a server action that brings a terminal into view, returns to the caller as a client_action or client_shown event, as for client.action. The answer has bound set to true whenever a shortcut took the key. An encoded key returns written, which is true when it wrote bytes to the program, and the client that owns the terminal, when one does. A Lua function bound to the key runs first; when it does not return true, the next function bound to the key runs, then the key goes to the program. An error whose data has action_failed set to true comes from the action the shortcut ran: the key itself was received. API revision 33: when an attachment is given and its terminal is now in another workspace, the not_found refusal has moved_to in its data, the id of that workspace; nothing was written, so the same key can be sent there.
---@param params paneflow.client.key.params
---@return paneflow.client.key.result? result
---@return string? message
---@return integer? code
paneflow.client.key = function(params) end

---@class paneflow.client.keymap.params
---@field actions? table[] The actions the client performs itself. With them, a binding of any layer to an action nobody has is reported in diagnostics
---@field defaults? table[] The client's own default layers, lowest first, instead of the defaults of the Paneflow window. They sit beneath init.lua
---@field overrides? table[] Layers above init.lua, paneflow.json and the scripts this client gave with client.set_script, lowest first
---@field server_actions? "all"|"configured"|"none" Which actions the answer lists: all by default, configured for those of init.lua, or none

---@class paneflow.client.keymap.result
---@field actions table[]
---@field bindings table[]
---@field config? table
---@field diagnostics table[]
---@field modes table[]
---@field revision integer

---List the active shortcuts after applying init.lua, paneflow.json and the scripts this client gave with client.set_script, with the key modes, the problems found, the actions a key can run and the file they come from. The server keeps no state between keys: the client waits for the next key of a sequence and holds the active modes, then sends the last key of a sequence to client.key with the earlier ones in prefix.
---@param params paneflow.client.keymap.params?
---@return paneflow.client.keymap.result? result
---@return string? message
---@return integer? code
paneflow.client.keymap = function(params) end

---@class paneflow.client.keys.params
---@field attachment? table
---@field keys table[] The keys in the order they were typed, at most 256
---@field option_as_meta? boolean
---@field run_by? integer Start no key once the server's clock_ms has reached this value. Compute it from the clock_ms of an earlier answer, plus the time the caller still gives this call
---@field surface_id integer The terminal the keys are typed in. A surface whose ui lists document before terminal takes no key, unless attachment names the session of the terminal the client draws for it
---@field window_id? integer
---@field workspace_id integer

---@class paneflow.client.keys.result
---@field answers table[]
---@field clock_ms integer

---Type several keys into one workspace surface, in order, as if each had its own client.key call. A key that does not reach the program ends the call, and the keys after it are not typed, so what the program receives never has a piece missing. A shortcut whose action fails does not end the call. A call that takes too long stops between two keys: send the keys left without an answer again.
---@param params paneflow.client.keys.params
---@return paneflow.client.keys.result? result
---@return string? message
---@return integer? code
paneflow.client.keys = function(params) end

---@class paneflow.client.list.params
---@field kinds? string[] List only the clients of these kinds, such as app; a client whose hello named no kind matches none
---@field performs? string List only the clients whose hello named this client.perform action, such as counters, and whose connection is not lost
---@field workspace_id? integer List only the clients attached to this workspace

---@class paneflow.client.list.result
---@field clients table[]

---List the connected clients, with the ids client.perform takes and the actions each one runs.
---@param params paneflow.client.list.params?
---@return paneflow.client.list.result? result
---@return string? message
---@return integer? code
paneflow.client.list = function(params) end

---@class paneflow.client.list_actions.params

---@class paneflow.client.list_actions.result
---@field actions table[]

---List the window's built-in actions: the names key bindings and client.dispatch_action accept.
---@param params paneflow.client.list_actions.params?
---@return paneflow.client.list_actions.result? result
---@return string? message
---@return integer? code
paneflow.client.list_actions = function(params) end

---@class paneflow.client.open_url.params
---@field forward? table The port a sign-in page comes back to. A window on another computer listens on the same port until the sign-in is over; a window on this computer ignores it
---@field url string An http, https or mailto address, a paneflow://workspace link, or the file:// address of a file on the machine the terminal runs on

---@class paneflow.client.open_url.result
---@field opened boolean

---Open an address or a file on the computer of the window. Address the window with client.perform and name the terminal that asks in surface_id.
---@param params paneflow.client.open_url.params
---@return paneflow.client.open_url.result? result
---@return string? message
---@return integer? code
paneflow.client.open_url = function(params) end

---@class paneflow.client.perform.params
---@field action string The client action to run: counters, list_actions, surface_read, dispatch_action or open_url, plus scroll_replay in a debug build, each authorized as the method it stands for
---@field args? any
---@field client_id string The client_id client.list names, or that a client received in its welcome
---@field origin? "key"|"palette"|"api"|"cli" What the request comes from, told to the client; api by default
---@field surface_id? integer The surface the action is about, told to the client
---@field timeout_ms? integer How long to wait for the answer, 10000 by default and 30000 at most
---@field workspace_id? integer The workspace the action is about, told to the client

---@class paneflow.client.perform.result
---@field performed_by string
---@field result? any

---Ask a connected client to run one of its own actions and return its answer.
---@param params paneflow.client.perform.params
---@return paneflow.client.perform.result? result
---@return string? message
---@return integer? code
paneflow.client.perform = function(params) end

---@class paneflow.client.reply.params
---@field error? table Why the client could not run the action or make the call
---@field request_id string The request_id of the client.perform or client_call_requested event being answered
---@field result? any

---@class paneflow.client.reply.result
---@field delivered boolean

---Answer a client.perform or client_call_requested event this client received.
---@param params paneflow.client.reply.params
---@return paneflow.client.reply.result? result
---@return string? message
---@return integer? code
paneflow.client.reply = function(params) end

---@class paneflow.client.set_label.params
---@field label string A short name for a person to tell the clients apart, at most 64 bytes without control characters. Spaces around it are removed, and an empty label removes it

---@class paneflow.client.set_label.result
---@field label? string

---Name the calling client. The label shows in client.list and client.inspect until the client leaves.
---@param params paneflow.client.set_label.params
---@return paneflow.client.set_label.result? result
---@return string? message
---@return integer? code
paneflow.client.set_label = function(params) end

---@class paneflow.client.set_script.params
---@field scripts table[] The scripts to load, in order, in one Lua state: at most 16, of 512 KiB together. They replace the scripts given before, and an empty list removes them

---@class paneflow.client.set_script.result
---@field all_keys? boolean
---@field bindings table[]
---@field diagnostics table[]

---Give the server Lua scripts that apply to the calling client only, in every workspace it is attached to. Their shortcuts come above the configuration of the server and beneath the client's own overrides in client.keymap. They run in a process of their own, without files, programs, environment or network, within limits of time and memory, and call the API as the client that gave them. They end when the client leaves.
---@param params paneflow.client.set_script.params
---@return paneflow.client.set_script.result? result
---@return string? message
---@return integer? code
paneflow.client.set_script = function(params) end

---@class paneflow.client.undo_close.params

---@class paneflow.client.undo_close.result
---@field revision integer
---@field surface_id? integer
---@field tab_id? integer
---@field workspace_id integer

---Bring back the last thing this connection closed with undoable_for_secs: a pane, a group, a floating window, a detached terminal, a tab or a whole workspace, where it was, with its ids and its running programs.
---@param params paneflow.client.undo_close.params?
---@return paneflow.client.undo_close.result? result
---@return string? message
---@return integer? code
paneflow.client.undo_close = function(params) end

---@class paneflow.client.unfollow.params
---@field method string The stream client.follow named

---@class paneflow.client.unfollow.result
---@field followed boolean

---Stop following a stream that client.follow started on this connection.
---@param params paneflow.client.unfollow.params
---@return paneflow.client.unfollow.result? result
---@return string? message
---@return integer? code
paneflow.client.unfollow = function(params) end

---@class paneflow.config
paneflow.config = {}

---@class paneflow.config.reload.params

---@class paneflow.config.reload.result
---@field actions integer
---@field bindings integer
---@field found boolean
---@field generation integer
---@field handler_errors integer
---@field handlers integer
---@field hash string
---@field loaded_at_ms? integer
---@field ok boolean
---@field path string
---@field problems table[]
---@field timer_errors integer
---@field timers integer

---Load init.lua again now and return the status; a failed load keeps the previous configuration active.
---@param params paneflow.config.reload.params?
---@return paneflow.config.reload.result? result
---@return string? message
---@return integer? code
paneflow.config.reload = function(params) end

---@class paneflow.config.status.params

---@class paneflow.config.status.result
---@field actions integer
---@field bindings integer
---@field found boolean
---@field generation integer
---@field handler_errors integer
---@field handlers integer
---@field hash string
---@field loaded_at_ms? integer
---@field ok boolean
---@field path string
---@field problems table[]
---@field timer_errors integer
---@field timers integer

---Read the state of init.lua: its path, whether it was found, when it loaded, what it declared and its load problems.
---@param params paneflow.config.status.params?
---@return paneflow.config.status.result? result
---@return string? message
---@return integer? code
paneflow.config.status = function(params) end

---@class paneflow.data
paneflow.data = {}

---@class paneflow.data.connect.params
---@field channel_nonce? string The channel nonce the data connection will have, as a decimal number from 1 to 18446744073709551615. Leave it out and the server picks one
---@field ref? string Stream of the surface to open, named by the surface itself: 1 to 256 bytes of text. Leave it out for the bytes of a terminal
---@field session? string Session to stream; give this or surface_id
---@field subprotocol? string Subprotocol the data connection will use, such as paneflow.data.terminal.v1; when set, the ticket works only on a connection that uses it
---@field surface_id? integer Surface to stream. With ref, its id in the layout; without ref, it must be a terminal
---@field workspace_id? integer Workspace the surface must be in; a surface anywhere else is not_found

---@class paneflow.data.connect.result
---@field expires_in_ms integer
---@field ticket string
---@field workspace_id? integer

---Get a one-time ticket for a data connection at /api/data: the bytes of a terminal, or, with ref, a two-way byte stream with another surface.
---@param params paneflow.data.connect.params?
---@return paneflow.data.connect.result? result
---@return string? message
---@return integer? code
paneflow.data.connect = function(params) end

---@class paneflow.events
paneflow.events = {}

---@class paneflow.events.follow.params
---@field epoch? string The epoch since belongs to; a different epoch is refused with an evicted error
---@field since? integer Replay the events after this seq first; refused with an evicted error when they left the ring
---@field types? string[] Only send these types: exact names or a family such as terminal.*
---@field workspace_id? integer Only send events about this layout workspace id

---@class paneflow.events.follow.result
---@field epoch string
---@field seq integer
---@field type "following"

---Stream the worker's numbered event log: a following header, then every event with rising seq values, consecutive when nothing is filtered or hidden from an older API revision, keepalive frames when quiet, and an end frame when the worker closes the stream. A since that left the ring, or an epoch from another worker start, is refused with -32040 and data {reason: evicted, seq, epoch}.
---@param params paneflow.events.follow.params?
---@return paneflow.events.follow.result? result
---@return string? message
---@return integer? code
paneflow.events.follow = function(params) end

---@class paneflow.fleet
paneflow.fleet = {}

---@class paneflow.fleet.list.params

---@class paneflow.fleet.list.result
---@field agents table[]

---List the agents running in every workspace.
---@param params paneflow.fleet.list.params?
---@return paneflow.fleet.list.result? result
---@return string? message
---@return integer? code
paneflow.fleet.list = function(params) end

---@class paneflow.focus_history
paneflow.focus_history = {}

---@class paneflow.focus_history.reverse.params
---@field cursor? integer The cursor of the last answer, to go further back than it did. Without one, two calls in a row go to the last pane and back
---@field not_tab_id? integer Skip the panes of this tab
---@field not_workspace_id? integer Skip the panes of this workspace
---@field tab_id? integer Only go back to a pane of this tab
---@field workspace_id? integer Only go back to a pane of this workspace

---@class paneflow.focus_history.reverse.result
---@field cursor? integer
---@field reversed boolean
---@field surface_id? integer
---@field tab_id? integer
---@field workspace_id? integer

---Focus the pane this user visited before the focused one, in any tab or workspace.
---@param params paneflow.focus_history.reverse.params?
---@return paneflow.focus_history.reverse.result? result
---@return string? message
---@return integer? code
paneflow.focus_history.reverse = function(params) end

---@class paneflow.hosts
paneflow.hosts = {}

---@class paneflow.hosts.list.params

---@class paneflow.hosts.list.result
---@field diagnostics? table[]
---@field hash string
---@field hosts table[]

---List the servers saved with hosts.put and the ones init.lua declares with paneflow.host, with their endpoints in connection order. Each server keeps its own list.
---@param params paneflow.hosts.list.params?
---@return paneflow.hosts.list.result? result
---@return string? message
---@return integer? code
paneflow.hosts.list = function(params) end

---@class paneflow.hosts.patch.params
---@field endpoints? string[] Replacement addresses in connection order; omit to keep them
---@field icon? string Replacement icon; omit to keep it or send an empty string to remove it
---@field id string ID of an existing server returned by hosts.list
---@field label? string

---@class paneflow.hosts.patch.result
---@field hash string
---@field host table

---Edit selected fields of an existing server by ID without replacing fields another caller changed.
---@param params paneflow.hosts.patch.params
---@return paneflow.hosts.patch.result? result
---@return string? message
---@return integer? code
paneflow.hosts.patch = function(params) end

---@class paneflow.hosts.put.params
---@field host table

---@class paneflow.hosts.put.result
---@field hash string
---@field host table

---Save a remote server or replace it by ID. Labels must be unique ignoring case, with 1 to 64 characters and no surrounding whitespace. Labels cannot contain :// or control characters. Supply at least one SSH or WebSocket address; a bare name such as studio:8080 means ws://studio:8080, and port 80 when it gives none. IDs starting with paired: require local control and the exact TLS addresses saved during pairing.
---@param params paneflow.hosts.put.params
---@return paneflow.hosts.put.result? result
---@return string? message
---@return integer? code
paneflow.hosts.put = function(params) end

---@class paneflow.hosts.remove.params
---@field id string

---@class paneflow.hosts.remove.result
---@field hash string
---@field removed boolean

---Remove a saved server by ID. Paired servers require local control.
---@param params paneflow.hosts.remove.params
---@return paneflow.hosts.remove.result? result
---@return string? message
---@return integer? code
paneflow.hosts.remove = function(params) end

---@class paneflow.keymap
paneflow.keymap = {}

---@class paneflow.keymap.list.params

---@class paneflow.keymap.list.result
---@field bindings table[]
---@field modes? table[]
---@field unbound table[]

---List the key bindings init.lua declared and the keys it unbound, for the window to apply.
---@param params paneflow.keymap.list.params?
---@return paneflow.keymap.list.result? result
---@return string? message
---@return integer? code
paneflow.keymap.list = function(params) end

---@class paneflow.layout.adopt.params
---@field acknowledged integer The last revision the worker acknowledged to this client
---@field view table The layout model as plain data: {revision, state: {version, workspaces, active_workspace, active_space}}, every workspace, tab, slot, pane, split and surface carrying its stable id; a node is a pane, a group of panes at one place, or a split

---@class paneflow.layout.adopt.result
---@field accepted boolean
---@field revision integer
---@field view? table

---Hand the worker a client's model after an outage. The worker takes it when its own revision is not greater than the revision it last acknowledged to the client, and otherwise returns its own view.
---@param params paneflow.layout.adopt.params
---@return paneflow.layout.adopt.result? result
---@return string? message
---@return integer? code
paneflow.layout.adopt = function(params) end

---@class paneflow.layout.apply.params
---@field guards? table[] With ops, require surfaces the batch closes or renames to still be in their requested workspaces or tabs
---@field idempotency_key? string Makes the call safe to send again: a repeat with the same key creates nothing and returns the first answer. A random string of at most 128 bytes, the same for every repeat of one request; it holds for 10 minutes, for the client that sent it and until the server restarts, and each `paneflow api call` is a new client; a connection that speaks an API revision before this field is refused
---@field ids_from? integer The client's next id when it applied the op; ids the op allocates are taken from the client's leases from here
---@field op? table One op, applied with ids the client leased; exclusive with ops
---@field ops? table[] Ops applied in order, all or none. The server assigns every new id: name each element an op creates with its own placeholder id of 2^52 or more, which later ops of the request may name, and read the ids the server gave in the answer's ids

---@class paneflow.layout.apply.result
---@field events table[]
---@field ids? table<string, integer>
---@field results table[]
---@field revision integer
---@field revisions? table<string, integer>

---Apply layout ops to the server's model in order, all or none, and return the view revisions and assigned ids. API revision 2 adds the floating layers of a tab: float_pane {pane, bounds} lifts a tiled pane into a layer of its own in front, open_floating {tab, pane, bounds, focus} opens a new pane in one, place_layer {layer, bounds} moves and resizes a layer, raise_layer {layer} brings it to the front, minimize_layer {layer} hides it while its terminals keep running, show_layer {layer, focus} shows it again, and close_layer {layer} closes its panes. Every pane holds one surface: the tabs of a pane are a group of panes that share a slot, add_surface adds a pane to the slot. An op whose pane field names a slot acts on the whole group. With the id of one pane of a group, close_pane, move_pane, float_pane, dock_pane and move_pane_to_new_tab take only that pane out, swap_panes trades it alone, and focus_pane, set_zoom and zoom_pane bring it to the front; every other op acts on its group. A group left with one pane becomes a plain pane, and one holds 8 panes at most unless the server was started with another --max-group-panes. undo_close gives a closed group back with its panes, their order and the one on screen, and puts a pane closed alone back at its rank. API revision 9 adds the ops and fields that follow. reorder_pane {pane, to} moves one pane to a rank of its group. lower_layer {layer, below} sends a layer to the back, or right behind the layer below names; raise_layer {layer, above} brings it to the front, or right in front of the layer above names; a layer of another tab is refused invalid. resize_pane {before, after, direction, ratio} moves the border between two panes that a split of that direction separates, where ratio is the share of the part that holds before. zoom_pane {pane, tab, zoom} zooms a pane, or the focused pane of the tab or of the shown tab; without zoom it toggles. split and move_pane take ratio, the share of the part before the new border, above 0, below 1 and 0.5 when absent. The pane of split and open_floating may be a whole layout {kind: split, direction, ratios, children}, whose leaves are {kind: pane, id, surfaces, active}; open_floating without tab opens in the shown tab, and open_tab with focus false leaves the shown tab in place. reorder_workspace {workspace, before} places a workspace before another, or last without before and to. move_pane, move_surface and swap_panes work across tabs and workspaces: when the pane in use moves, the focus and the shown tab follow it; any other pane leaves them in place. A tab left empty closes. move_pane_to_new_tab always shows the tab it places, and so does move_tab below revision 27. API revision 27: move_tab {tab, workspace, index or before, focus} moves a tab with its panes, floating ones included, its zoom, its focused pane and its programs, right before the tab before names, at index, or last; it leaves the shown workspace and tab in place unless focus is true. The client that moves a tab to another workspace owns its terminals if it is attached there; otherwise a client attached there that waits for one gets it, else nobody owns it. show_pane {pane, raise} shows the tab of a pane and focuses it, ends the zoom that hides it, and with raise brings its floating layer to the front. The target of split may be a split, which is then divided whole. API revision 14 adds create_detached, detach_surface and place_surface, the ops behind surface.create with detached, surface.detach and surface.place. API revision 22 adds undoable_for_secs to close_surface, close_pane, close_layer, close_tab, close_workspace and launch_template, for the tab it replaces: the seconds, 600 at most, in which undo_close, or client.undo_close, brings it back with its programs, for the connection that closed it only. Without it the programs stop at once. Before, keep_undo and keep_sessions kept them 60 seconds. close_tab {workspace} without tab closes the shown tab, and close_surface with keep_last is refused last_pane for the only pane of a tab. Ratios are finite and not negative, and are scaled to a sum of 1 with at least 0.01 each; bounds stay inside the tab; anything else fails refused with reason invalid. results tells what each op created, removed or zoomed. Bounds {x, y, width, height} are fractions of the tab and stay inside it. move_pane docks a floating pane beside a tiled one; dock_pane {pane} fills a tab that has no tiled pane. In each terminal the server starts for the request, it types the definition's command and submits it, then types the prompt without submitting it, once. A surface that names a session, a reused, moved, placed or reopened pane, and a later restart type nothing. The server starts the new terminals before it publishes the layout, so no client sees one of them without its session. If some do not start, the layout is kept and the others run: the call fails with data {reason, surface_ids, ids}, where surface_ids names the terminals that did not start and ids holds the assigned ids; they stay in the layout without a session, and their command and prompt are not typed. A failure without surface_ids changed nothing and leaves no terminal running. The server answers once the change is on its disk: a change it cannot save is refused with data {reason: not_saved} and the cause in the message, and one sent while it stops fails conflict with data {reason: shutting_down}. A missing id returns not_found. rename_surface, rename_tab and rename_workspace trim the name, drop its control characters and keep its first 128 characters; an empty name gives a surface or a tab its generated name back, and a workspace the name of its folder. Going past a limit of the server is refused with nothing created, the message names the limit, its value and the option that sets it, and data {reason, limit} holds the reason and the value: pane_limit for the panes of a tab, tab_limit for the tabs of a workspace, surface_limit for the panes of a group, workspace_limit for the workspaces and total_surface_limit for the surfaces of the server. server.status shows the limits as limits. A server restarted with a lower limit keeps everything it holds. Other model refusals include last_pane, zoomed, ids_exhausted, and invalid, which minimizing the only visible layer of a tab without tiled panes returns. Ops that would remove a tab another connection holds with layout.hold_unsaved fail conflict with data {reason: unsaved, tab_ids, files}, and nothing changes.
---@param params paneflow.layout.apply.params?
---@return paneflow.layout.apply.result? result
---@return string? message
---@return integer? code
paneflow.layout.apply = function(params) end

---@class paneflow.layout.attach.params
---@field client? string A name for the client in worker.status

---@class paneflow.layout.attach.result
---@field epoch string
---@field revision integer
---@field view table

---Attach this connection as a layout client until it closes, and return the view, its revision and the worker's epoch.
---@param params paneflow.layout.attach.params?
---@return paneflow.layout.attach.result? result
---@return string? message
---@return integer? code
paneflow.layout.attach = function(params) end

---@class paneflow.layout.hold_layer.params
---@field bounds? table Where the layer is now, as fractions of the tab; null shows its saved place again
---@field layer_id integer The floating layer the user drags or resizes

---@class paneflow.layout.hold_layer.result
---@field held boolean

---Show a floating layer where the user drags or resizes it, in every window and without saving it. workspace.view returns the held bounds and workspace_view_changed announces each one; layout.view keeps the saved ones. The hold ends when a layout.apply places the layer, when bounds is null, and when the connection closes, drops or resumes: every window then shows the saved place. A gesture holds the layer while it moves and sends place_layer once, on release. A caller without a connection of its own, such as a Lua script, fails refused with data {reason: no_connection}. A missing layer returns not_found, and bounds outside the tab return invalid.
---@param params paneflow.layout.hold_layer.params
---@return paneflow.layout.hold_layer.result? result
---@return string? message
---@return integer? code
paneflow.layout.hold_layer = function(params) end

---@class paneflow.layout.hold_unsaved.params
---@field tabs table[] Every tab whose files the window holds unsaved; it replaces what the connection reported before, and an empty list releases every tab

---@class paneflow.layout.hold_unsaved.result
---@field held integer

---Report the tabs whose files this window holds unsaved, replacing what this connection reported before; the report ends when the connection closes, drops or resumes, and a window that reconnects reports again. A caller without a connection of its own, such as a Lua script, fails refused with data {reason: no_connection}. While a connection holds a tab, a request from any other caller that would remove it, such as workspace.close or a layout.apply that closes or empties it, fails conflict with data {reason: unsaved, tab_ids, files}, and nothing changes. workspace.restore_layout keeps the tab, so it is never refused, and a session file rewritten outside the server is read again only once it keeps every held tab. With no window connected nothing is held, and a close proceeds.
---@param params paneflow.layout.hold_unsaved.params
---@return paneflow.layout.hold_unsaved.result? result
---@return string? message
---@return integer? code
paneflow.layout.hold_unsaved = function(params) end

---@class paneflow.layout.launch.params
---@field appearance? any The colors the terminal answers color queries with: {foreground, background, cursor, palette of 256 [r, g, b], dark}
---@field cell? any The cell size in pixels: {width, height}
---@field cols? integer Initial width in cells; 120 when absent
---@field confine_to? string A worktree the working directory must stay inside; a cwd outside it starts at the worktree
---@field cwd? string The working directory the client asks for
---@field env? table<string, string> Variables for this terminal, above the global and space ones
---@field fallback? string The directory used when cwd no longer exists
---@field rows? integer Initial height in cells; 40 when absent
---@field session string The session id the client chose for the new terminal
---@field surface_id integer The terminal surface to start

---@class paneflow.layout.launch.result
---@field events table[]
---@field notices string[]
---@field revision integer

---Start the terminal of a surface for the attached layout client that created it: the worker builds the launch from its configuration and the layout and creates the session under the id the client chose, which the client binds with bind_session. The surface must have no session or this one. Fails with -32070 and data {reason}: not_attached, not_found, invalid, host_unreachable or launch_failed with the host's message.
---@param params paneflow.layout.launch.params
---@return paneflow.layout.launch.result? result
---@return string? message
---@return integer? code
paneflow.layout.launch = function(params) end

---@class paneflow.layout.lease_ids.params

---@class paneflow.layout.lease_ids.result
---@field ["end"] integer
---@field start integer

---Grant this connection a contiguous block of 1,024 ids for the elements it creates; the worker never grants an id twice, across restarts included.
---@param params paneflow.layout.lease_ids.params?
---@return paneflow.layout.lease_ids.result? result
---@return string? message
---@return integer? code
paneflow.layout.lease_ids = function(params) end

---@class paneflow.layout.sweep.params
---@field keep? string[] Sessions the client holds outside the layout, such as dock terminals, which the sweep must keep
---@field live? boolean Also stop the live sessions this host started that nothing holds, as the first sweep after a restore does

---@class paneflow.layout.sweep.result
---@field forgotten string[]
---@field stopped string[]

---Remove the records of ended sessions that no surface of the layout, no undo hold and no pending launch names, and with live, also stop the live sessions this host started that nothing holds. Only the Paneflow window, or a Paneflow worker connection attached with layout.attach, may call it; the window calls it after it restores, and the worker runs the host requests. While a part of the saved layout that could not be read is still where it was kept (state.db.damaged-*, state.db.newer-*, session.json.partial-*, session.json.unreadable-*, or a session.json that was not imported whole), it removes and stops nothing; when an older Paneflow changed session.json afterwards, it spares the sessions that file names and those that existed when that was noticed. worker.status lists those files and their sessions under layout.set_aside. Fails with -32070 and data {reason}: principal_refused for any other caller, not_attached for a worker connection that is not attached, or host_unreachable.
---@param params paneflow.layout.sweep.params?
---@return paneflow.layout.sweep.result? result
---@return string? message
---@return integer? code
paneflow.layout.sweep = function(params) end

---@class paneflow.layout.view.params
---@field unless_revision? integer The revision the client holds; when it is still the worker's, view is null

---@class paneflow.layout.view.result
---@field attached boolean
---@field epoch string
---@field revision integer
---@field view? table

---Return the layout model the worker holds, with its revision and the worker's epoch.
---@param params paneflow.layout.view.params?
---@return paneflow.layout.view.result? result
---@return string? message
---@return integer? code
paneflow.layout.view = function(params) end

---@class paneflow.pane
paneflow.pane = {}

---@class paneflow.pane.write.params
---@field scope? "workspace"|"all"
---@field session string The session to write into
---@field source_session? string Accepted from earlier clients and ignored
---@field submit? boolean
---@field text string Text to type

---@class paneflow.pane.write.result
---@field bytes? integer
---@field status string
---@field submit_mode? string
---@field submitted? boolean

---Type text into a session, as surface.send_text does. Kept for clients released before every caller could type into any pane; new clients use surface.send_text.
---@param params paneflow.pane.write.params
---@return paneflow.pane.write.result? result
---@return string? message
---@return integer? code
paneflow.pane.write = function(params) end

---@class paneflow.peer
paneflow.peer = {}

---@class paneflow.peer.classify.params
---@field pid integer PID of the process to classify
---@field started_at integer Start time the caller read for that PID, in the host's process clock

---@class paneflow.peer.classify.result
---@field in_pane boolean
---@field session? string
---@field stale? boolean
---@field unverified? string
---@field workspace? string

---Say whether a process runs inside one of the host's panes, and which one.
---@param params paneflow.peer.classify.params
---@return paneflow.peer.classify.result? result
---@return string? message
---@return integer? code
paneflow.peer.classify = function(params) end

---@class paneflow.prompt
paneflow.prompt = {}

---@class paneflow.prompt.follow.params
---@field kinds ("input"|"pick"|"secret")[] The prompt kinds this client can show

---@class paneflow.prompt.follow.result
---@field kinds ("input"|"pick"|"secret")[]
---@field pending integer
---@field type "following"

---Stream the prompts this client can show: a following header, a requested frame for each pending prompt oldest first, then requested frames (id, spec, origin, remaining time, token) and ended frames (id, reason), keepalive frames when quiet. A pane never receives an agent's prompt.
---@param params paneflow.prompt.follow.params
---@return paneflow.prompt.follow.result? result
---@return string? message
---@return integer? code
paneflow.prompt.follow = function(params) end

---@class paneflow.prompt.reply.params
---@field answer? string|string[]|table The text, the id, the list of ids or {text}, as the prompt's kind takes
---@field cancel? boolean Dismiss the prompt; the asker receives cancelled
---@field id integer
---@field not_supported? boolean Say that this client cannot show the prompt. It needs the token of the requested frame. The prompt stays open for the other clients, and ends as unsupported once none is left
---@field token? string The requested frame's token; required for an agent's prompt and to answer a private one

---@class paneflow.prompt.reply.result
---@field id integer
---@field reason "answered"|"cancelled"|"timeout"|"no_client"|"failed"|"unsupported"

---Answer or cancel a pending prompt. The first reply wins and every follower receives ended; a later one is refused with -32060 and data {reason: not_pending}. An agent's prompt takes a reply only with its token, from outside every pane.
---@param params paneflow.prompt.reply.params
---@return paneflow.prompt.reply.result? result
---@return string? message
---@return integer? code
paneflow.prompt.reply = function(params) end

---@class paneflow.prompt.request.params
---@field allow_other? boolean Accept typed text that matches no item; the answer is {text}
---@field body? string Shown under the title, line breaks kept; at most 16384 bytes
---@field confirm? string Label of the confirming row
---@field items? (string|table)[] The choices of a pick prompt, at most 2000: an id string or an item
---@field kind "input"|"pick"|"secret" input asks for a line of text, pick for a choice among items, secret for a password shown to nobody (revision 5)
---@field multiple? boolean Let the user tick several items; the answer is the list of ids
---@field origin? table Who asks, shown under the title
---@field placeholder? string
---@field private? boolean Show the prompt only on the control connection that asks, and give its answer once, only there. Always so for a secret (revision 5)
---@field timeout? number Seconds before the prompt ends with timeout: 300 by default, at most 3600
---@field title string
---@field value? string Text the field starts with
---@field wait_ms? integer Milliseconds to wait for the answer before returning pending with the id, 0 by default, at most 25000

---@class paneflow.prompt.request.result
---@field answer? string|string[]|table
---@field answered_by? string
---@field detail? string
---@field id? integer
---@field status "answered"|"pending"|"cancelled"|"timeout"|"no_client"|"unsupported"|"busy"|"rate_limited"|"failed"

---Ask the user through every attached client that can show the prompt; the first answer wins. Returns {status: answered, answer} within wait_ms, {status: pending, id} when wait_ms passes first, or the reason it ended: cancelled, timeout, no_client, unsupported, busy, rate_limited (an agent asking more than 3 times in a burst or more than once a second after it) or failed with a detail. A secret, and any prompt with private = true, goes only to the control connection that asks: no other client sees it, answers it or waits on it, and its answer is given once and then forgotten. It ends no_client when that connection follows no prompts or closes.
---@param params paneflow.prompt.request.params
---@return paneflow.prompt.request.result? result
---@return string? message
---@return integer? code
paneflow.prompt.request = function(params) end

---@class paneflow.prompt.wait.params
---@field id integer
---@field wait_ms? integer Milliseconds to wait, 0 by default, at most 25000

---@class paneflow.prompt.wait.result
---@field answer? string|string[]|table
---@field answered_by? string
---@field detail? string
---@field id? integer
---@field status "answered"|"pending"|"cancelled"|"timeout"|"no_client"|"unsupported"|"busy"|"rate_limited"|"failed"

---Keep waiting on a pending prompt by id, with the same outcomes as prompt.request. A pane waits only on a prompt it asked itself; any other id reads as unknown, and so does a private prompt of another connection.
---@param params paneflow.prompt.wait.params
---@return paneflow.prompt.wait.result? result
---@return string? message
---@return integer? code
paneflow.prompt.wait = function(params) end

---@class paneflow.server
paneflow.server = {}

---@class paneflow.server.apple
paneflow.server.apple = {}

---@class paneflow.server.apple.grant_file_access.params
---@field files table[]

---@class paneflow.server.apple.grant_file_access.result
---@field files table[]

---Check whether the server can read local paths. Local control only.
---@param params paneflow.server.apple.grant_file_access.params
---@return paneflow.server.apple.grant_file_access.result? result
---@return string? message
---@return integer? code
paneflow.server.apple.grant_file_access = function(params) end

---@class paneflow.server.apple.privacy_status.params

---@class paneflow.server.apple.privacy_status.result
---@field responsible_path? string
---@field services table[]

---Report Apple privacy services. The service list is empty on Windows and Linux. Local control only.
---@param params paneflow.server.apple.privacy_status.params?
---@return paneflow.server.apple.privacy_status.result? result
---@return string? message
---@return integer? code
paneflow.server.apple.privacy_status = function(params) end

---@class paneflow.server.pairing
paneflow.server.pairing = {}

---@class paneflow.server.pairing.close.params

---@class paneflow.server.pairing.close.result
---@field pairing table

---Close the pairing link, so that no new device can ask. Paired devices stay paired.
---@param params paneflow.server.pairing.close.params?
---@return paneflow.server.pairing.close.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.close = function(params) end

---@class paneflow.server.pairing.confirm.params
---@field device_id string

---@class paneflow.server.pairing.confirm.result
---@field device_id string
---@field pairing table

---Pair the waiting device and close the pairing link. Call it only after the person has checked that the device shows the same code.
---@param params paneflow.server.pairing.confirm.params
---@return paneflow.server.pairing.confirm.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.confirm = function(params) end

---@class paneflow.server.pairing.list.params

---@class paneflow.server.pairing.list.result
---@field devices table<string, string>

---List paired devices by public key and name on the local server.
---@param params paneflow.server.pairing.list.params?
---@return paneflow.server.pairing.list.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.list = function(params) end

---@class paneflow.server.pairing.open.params
---@field name? string What the link calls the server. The machine's host name when left out

---@class paneflow.server.pairing.open.result
---@field link string
---@field pairing table

---Open a link that lets one device ask to pair for five minutes. It replaces the earlier link and discards its request. Allow 30 seconds for the call: the server first joins the relay set in server.pairing.relay.
---@param params paneflow.server.pairing.open.params?
---@return paneflow.server.pairing.open.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.open = function(params) end

---@class paneflow.server.pairing.reject.params
---@field device_id string

---@class paneflow.server.pairing.reject.result
---@field device_id string
---@field pairing table

---Turn the waiting device away. The device is told so, and cannot ask again with the same key through this link. The link works until `open_until`, so that another device can ask. Close it with server.pairing.close.
---@param params paneflow.server.pairing.reject.params
---@return paneflow.server.pairing.reject.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.reject = function(params) end

---@class paneflow.server.pairing.remove.params
---@field device_id string

---@class paneflow.server.pairing.remove.result
---@field device_id string
---@field pairing table

---Unpair a device and close its open connections at once, over the network and through the relay.
---@param params paneflow.server.pairing.remove.params
---@return paneflow.server.pairing.remove.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.remove = function(params) end

---@class paneflow.server.pairing.set_relay.params
---@field address? string An https:// address, or an http:// address on this machine. null removes the relay

---@class paneflow.server.pairing.set_relay.result
---@field pairing table

---Save the relay in server.pairing.relay and contact it once. Allow 30 seconds for the call. An address that is not valid is refused and nothing is saved; a relay that cannot be reached is saved, and the status says why. Setting the same address again checks the relay again. Changing or removing the relay closes the pairing link and cuts the devices connected through it.
---@param params paneflow.server.pairing.set_relay.params?
---@return paneflow.server.pairing.set_relay.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.set_relay = function(params) end

---@class paneflow.server.plugin_restart.params
---@field name string

---@class paneflow.server.plugin_restart.result

---Restart a plugin declared in the server configuration. Only callers on this machine may restart a plugin.
---@param params paneflow.server.plugin_restart.params
---@return paneflow.server.plugin_restart.result? result
---@return string? message
---@return integer? code
paneflow.server.plugin_restart = function(params) end

---@class paneflow.server.status.params

---@class paneflow.server.status.result
---@field api_min_revision integer
---@field api_revision integer
---@field asleep_count integer
---@field build_id string
---@field config? table
---@field counters any
---@field endpoint string
---@field exit_empty boolean
---@field host_id? string
---@field instance_id string
---@field limits? table
---@field listeners table[]
---@field network_plugins? table[]
---@field pairing? table
---@field pid integer
---@field plugins? table[]
---@field plugins_generation? integer
---@field session_count integer
---@field sleep_after_ms integer
---@field started_at string
---@field tailscale? table
---@field uptime_ms integer
---@field version string

---Report the running server's identity, supported API revisions, listeners, configuration, plugins, sessions, uptime, and work counters.
---@param params paneflow.server.status.params?
---@return paneflow.server.status.result? result
---@return string? message
---@return integer? code
paneflow.server.status = function(params) end

---@class paneflow.server.stop.params
---@field if_idle? boolean Refuse with a conflict when a program runs or another client is connected

---@class paneflow.server.stop.result

---Save the layout, end every running program and stop the server.
---@param params paneflow.server.stop.params?
---@return paneflow.server.stop.result? result
---@return string? message
---@return integer? code
paneflow.server.stop = function(params) end

---@class paneflow.server.tailscale
paneflow.server.tailscale = {}

---@class paneflow.server.tailscale.disable.params

---@class paneflow.server.tailscale.disable.result
---@field tailscale table

---Stop the built-in Tailscale node and keep its sign-in. Local control only.
---@param params paneflow.server.tailscale.disable.params?
---@return paneflow.server.tailscale.disable.result? result
---@return string? message
---@return integer? code
paneflow.server.tailscale.disable = function(params) end

---@class paneflow.server.tailscale.enable.params
---@field advertise_tags? string[]
---@field allow_tailnet_members? boolean
---@field auth_key? string
---@field control_url? string
---@field hostname? string
---@field outbound? boolean

---@class paneflow.server.tailscale.enable.result
---@field tailscale table

---Start the built-in Tailscale node or update its connection policy. Local control only.
---@param params paneflow.server.tailscale.enable.params?
---@return paneflow.server.tailscale.enable.result? result
---@return string? message
---@return integer? code
paneflow.server.tailscale.enable = function(params) end

---@class paneflow.server.tailscale.login.params

---@class paneflow.server.tailscale.login.result
---@field tailscale table

---Request a fresh sign-in link for the built-in Tailscale node. Local control only.
---@param params paneflow.server.tailscale.login.params?
---@return paneflow.server.tailscale.login.result? result
---@return string? message
---@return integer? code
paneflow.server.tailscale.login = function(params) end

---@class paneflow.server.tailscale.logout.params

---@class paneflow.server.tailscale.logout.result
---@field tailscale table

---Sign the built-in Tailscale node out and stop it. Local control only.
---@param params paneflow.server.tailscale.logout.params?
---@return paneflow.server.tailscale.logout.result? result
---@return string? message
---@return integer? code
paneflow.server.tailscale.logout = function(params) end

---@class paneflow.server.tailscale.rename.params
---@field hostname string

---@class paneflow.server.tailscale.rename.result
---@field tailscale table

---Rename the built-in Tailscale device. Local control only.
---@param params paneflow.server.tailscale.rename.params
---@return paneflow.server.tailscale.rename.result? result
---@return string? message
---@return integer? code
paneflow.server.tailscale.rename = function(params) end

---@class paneflow.server.version.params

---@class paneflow.server.version.result
---@field api_min_revision integer
---@field api_revision integer
---@field built_at? string
---@field commit? string
---@field dirty? boolean
---@field platform string
---@field version string

---Report the running server's version, platform and build.
---@param params paneflow.server.version.params?
---@return paneflow.server.version.result? result
---@return string? message
---@return integer? code
paneflow.server.version = function(params) end

---@class paneflow.session
paneflow.session = {}

---@class paneflow.session.reconnect.params
---@field session string The session id

---@class paneflow.session.reconnect.result

---Retry a remote terminal connection that needs an SSH answer.
---@param params paneflow.session.reconnect.params
---@return paneflow.session.reconnect.result? result
---@return string? message
---@return integer? code
paneflow.session.reconnect = function(params) end

---@class paneflow.surface.actions.params
---@field surface_id integer

---@class paneflow.surface.actions.result
---@field actions table[]

---List what a person can do in a surface now, with the keys that do it.
---@param params paneflow.surface.actions.params
---@return paneflow.surface.actions.result? result
---@return string? message
---@return integer? code
paneflow.surface.actions = function(params) end

---@class paneflow.surface.announcements.params
---@field hold? string With take: you hold the notifications instead of having them for good. Nobody else gets them until you name them in shown, send release, or your client leaves. A random string of at most 128 bytes, the same one for as long as you show this terminal: a repeat gives what you still hold, and the new ones. For a client on a control connection
---@field name? string
---@field pid? integer With hold: your own process ID. When you are connected without a relay, the server gives back what you hold as soon as this process has ended, instead of a minute after the connection was lost
---@field release? boolean true, with hold and without take: you will not show what you still hold, and the next client that takes gets it
---@field session? string Name the session instead of the surface that shows it
---@field shown? integer[] The ids of the notifications you showed to the user: nobody gets them again
---@field surface_id? integer
---@field take? boolean true: you show the notifications of the reply to the user, and nobody else gets them from this method again
---@field take_id? string Makes a take safe to send again when its answer was lost: a repeat with the same take_id gives the same notifications, and takes no other. A random string of at most 128 bytes, a new one after each answer; a connection that speaks an API revision before this field is refused

---@class paneflow.surface.announcements.result
---@field copy? table
---@field held? boolean
---@field notifications table[]
---@field owner? string
---@field progress? table

---Read what the programs of a terminal asked to show or to copy: notifications, the last copy and the progress.
---@param params paneflow.surface.announcements.params?
---@return paneflow.surface.announcements.result? result
---@return string? message
---@return integer? code
paneflow.surface.announcements = function(params) end

---@class paneflow.surface.call.params
---@field args? table Checked against the input_schema of the method
---@field method string Name of a method of the surface's type, such as send_text
---@field run? string The run this call is meant for, as surface.describe gave it. When the surface runs a later program, the call is refused with reason program_replaced and nothing runs
---@field surface_id integer

---@class paneflow.surface.call.result

---Call a method of a surface, as its type declares it.
---@param params paneflow.surface.call.params
---@return paneflow.surface.call.result? result
---@return string? message
---@return integer? code
paneflow.surface.call = function(params) end

---@class paneflow.surface.close.params
---@field keep_last? boolean Refuse, with reason last_pane, to close the only pane left in its tab, floating ones counted
---@field surface_id? integer The surface to close, shown or detached. Exclusive with tab_id
---@field tab_id? integer Close the surface in front of this tab
---@field undoable_for_secs? integer For how many seconds this connection can undo the close, 600 at most; until then the programs keep running, out of sight. Absent, zero or negative: they stop at once
---@field workspace_id? integer When given, the workspace that must hold the surface

---@class paneflow.surface.close.result
---@field revision integer
---@field surface_id integer
---@field workspace_id integer

---Close one surface: a terminal, a document or any other, shown in a tab or detached.
---@param params paneflow.surface.close.params?
---@return paneflow.surface.close.result? result
---@return string? message
---@return integer? code
paneflow.surface.close = function(params) end

---@class paneflow.surface.create.params
---@field detached? boolean Create it outside every tab: it runs and is listed, and surface.place shows it. Exclusive with direction
---@field direction? "horizontal"|"vertical" Split the pane this way: horizontal stacks the panes, vertical puts them side by side. Absent adds a pane to the group of the other surface
---@field host? string The host to run the surface on, as the ID of a record from hosts.list. The surface appears in this layout and the host's server runs it. Leave it out to run it on this server
---@field idempotency_key? string Makes the call safe to send again: a repeat with the same key creates nothing and returns the first answer. A random string of at most 128 bytes, the same for every repeat of one request; it holds for 10 minutes, for the client that sent it and until the server restarts, and each `paneflow api call` is a new client; a connection that speaks an API revision before this field is refused
---@field label? string Name of the surface, cut after 64 characters
---@field options? table Checked against the options_schema of the variant. For terminal.shell, command can be a line of shell input or a list of the program and its arguments. Choose shell none to run the list directly.
---@field surface_id? integer Create it beside this surface; the shown tab's first pane when absent
---@field variant string Full name of the variant, such as terminal.shell; a type name alone means its first variant
---@field workspace_id? integer The workspace of a detached surface; the one of surface_id, else the active one, when absent. Only with detached

---@class paneflow.surface.create.result
---@field host? string
---@field pane_id? integer
---@field revision integer
---@field session? string
---@field surface_id integer
---@field tab_id? integer
---@field type string
---@field variant string
---@field workspace_id integer

---Create a surface of any type in a new pane.
---@param params paneflow.surface.create.params
---@return paneflow.surface.create.result? result
---@return string? message
---@return integer? code
paneflow.surface.create = function(params) end

---@class paneflow.surface.describe.params
---@field surface_id integer

---@class paneflow.surface.describe.result
---@field api table
---@field run? string
---@field surface table

---Describe one surface: where it is, its type, and the methods and events it has.
---@param params paneflow.surface.describe.params
---@return paneflow.surface.describe.result? result
---@return string? message
---@return integer? code
paneflow.surface.describe = function(params) end

---@class paneflow.surface.detach.params
---@field surface_id integer
---@field workspace_id? integer When given, the workspace that must hold the surface

---@class paneflow.surface.detach.result
---@field revision integer
---@field surface_id integer
---@field workspace_id integer

---Take a surface out of its tab without ending it. Its program keeps running, and surface.place shows it again.
---@param params paneflow.surface.detach.params
---@return paneflow.surface.detach.result? result
---@return string? message
---@return integer? code
paneflow.surface.detach = function(params) end

---@class paneflow.surface.disown.params
---@field generation? integer Only with one terminal
---@field session? string
---@field surface_id? integer
---@field surface_ids? integer[] Several terminals of workspace_id at once; an empty list means every terminal of the workspace
---@field workspace_id? integer The workspace of surface_id or surface_ids. Alone, it means every terminal of the workspace

---@class paneflow.surface.disown.result
---@field owner? string
---@field surfaces table[]

---Give terminals back. One the caller owns goes to the client waiting for it with a request, else nobody owns it. One the caller waits for is no longer requested. Any other terminal is left as it is.
---@param params paneflow.surface.disown.params?
---@return paneflow.surface.disown.result? result
---@return string? message
---@return integer? code
paneflow.surface.disown = function(params) end

---@class paneflow.surface.event.params
---@field attachment? table
---@field event table
---@field run? string For a surface that is not a terminal: the run this event is meant for, as surface.describe gave it. A later program refuses it with reason program_replaced
---@field surface_id integer
---@field workspace_id integer

---@class paneflow.surface.event.result
---@field sent boolean

---Send mouse, wheel, paste, or focus input using the terminal's active modes. API revision 33: when an attachment is given and its terminal is now in another workspace, the not_found refusal has moved_to in its data, the id of that workspace; nothing was written, so the same event can be sent there.
---@param params paneflow.surface.event.params
---@return paneflow.surface.event.result? result
---@return string? message
---@return integer? code
paneflow.surface.event = function(params) end

---@class paneflow.surface.focus.params
---@field surface_id integer
---@field workspace_id? integer When given, the workspace that must hold the surface

---@class paneflow.surface.focus.result
---@field focused boolean
---@field scope string
---@field surface_id integer
---@field workspace integer

---Reveal a surface and give it the keyboard focus.
---@param params paneflow.surface.focus.params
---@return paneflow.surface.focus.result? result
---@return string? message
---@return integer? code
paneflow.surface.focus = function(params) end

---@class paneflow.surface.list.params
---@field scope? "workspace"|"all" "all" covers every workspace instead of the workspace of the calling pane
---@field scope_session? string List the workspace that holds this session
---@field workspace_id? integer List this workspace instead of the shown one

---@class paneflow.surface.list.result
---@field pane_count integer
---@field scope_workspace_id? integer
---@field surfaces table[]
---@field workspace integer

---List the surfaces of the shown workspace, or of one workspace, with their identity. Each surface_id is the number the layout gives it. In init.lua and in client scripts, sessions the layout does not hold are left out; agent.snapshot still lists them. paneflow do keeps them, without a surface_id, and can call session.list.
---@param params paneflow.surface.list.params?
---@return paneflow.surface.list.result? result
---@return string? message
---@return integer? code
paneflow.surface.list = function(params) end

---@class paneflow.surface.open.params
---@field direction? "horizontal"|"vertical"
---@field idempotency_key? string Makes the call safe to send again: a repeat with the same key creates nothing and returns the first answer. A random string of at most 128 bytes, the same for every repeat of one request; it holds for 10 minutes, for the client that sent it and until the server restarts, and each `paneflow api call` is a new client; a connection that speaks an API revision before this field is refused
---@field index? integer
---@field items table[]
---@field surface_id? integer The visible surface to split. Uses the focused pane when absent.
---@field with? string Only try this variant, even without a matching type claim.
---@field workspace_id? integer The workspace to open in, or the active workspace when absent.

---@class paneflow.surface.open.result
---@field mime string
---@field revision integer
---@field surface_id integer
---@field variant string

---Open files or directories in a surface chosen by media type.
---@param params paneflow.surface.open.params
---@return paneflow.surface.open.result? result
---@return string? message
---@return integer? code
paneflow.surface.open = function(params) end

---@class paneflow.surface.own.params
---@field generation? integer Only with one terminal
---@field mode? string
---@field preferred_size? table Only with one terminal
---@field session? string
---@field surface_id? integer
---@field surface_ids? integer[] Several terminals of workspace_id at once; an empty list means every terminal of the workspace
---@field workspace_id? integer The workspace of surface_id or surface_ids. Alone, it means every terminal of the workspace

---@class paneflow.surface.own.result
---@field owner? string
---@field surfaces table[]

---Take terminals or request them when their owner leaves. Use workspace_id with surface_id, with surface_ids or alone for all of them, a session, or surface_id alone. A preferred_size with cols, rows, and cell applies once the caller owns the terminal: at once for a take or for a request while nobody owns it, at handoff for any other request.
---@param params paneflow.surface.own.params?
---@return paneflow.surface.own.result? result
---@return string? message
---@return integer? code
paneflow.surface.own = function(params) end

---@class paneflow.surface.place.params
---@field beside? integer Show it beside this surface; in a new tab when absent. Exclusive with workspace_id
---@field direction? "horizontal"|"vertical" Split the pane of beside this way: horizontal stacks the panes, vertical puts them side by side. Absent adds a pane to its group
---@field focus? boolean Also give it the focus of its tab
---@field surface_id integer A detached surface
---@field workspace_id? integer The workspace of the new tab; the surface's own workspace when absent

---@class paneflow.surface.place.result
---@field pane_id integer
---@field revision integer
---@field surface_id integer
---@field tab_id integer
---@field workspace_id integer

---Show a detached surface in a tab: beside another surface, or in a new tab.
---@param params paneflow.surface.place.params
---@return paneflow.surface.place.result? result
---@return string? message
---@return integer? code
paneflow.surface.place = function(params) end

---@class paneflow.surface.ports.params
---@field id? string Read the stored list a truncated reply named with its id, instead of the ports of now
---@field name? string
---@field offset? integer With id: how many ports of the stored list you already hold
---@field session? string Name the session instead of the surface that shows it
---@field surface_id? integer

---@class paneflow.surface.ports.result
---@field id? string
---@field ports table[]
---@field processes table[]
---@field status string
---@field truncated? boolean

---List the TCP ports the programs of a terminal listen on, on the machine the terminal runs on.
---@param params paneflow.surface.ports.params?
---@return paneflow.surface.ports.result? result
---@return string? message
---@return integer? code
paneflow.surface.ports = function(params) end

---@class paneflow.surface.read.params
---@field lines? integer Trailing lines to return, clamped to 1..4000
---@field name? string Pick the surface by its unique name instead of its id
---@field offset? integer Lines to skip back from the end of the buffer
---@field scope? "workspace"|"all" "all" covers every workspace instead of the workspace of the calling pane
---@field scope_session? string
---@field surface_id? integer The surface to read; the first surface of the shown tab when absent
---@field workspace_id? integer

---@class paneflow.surface.read.result
---@field eof boolean
---@field lines integer
---@field output_generation integer
---@field text string
---@field total_lines integer
---@field truncated boolean

---Read a surface's trailing scrollback lines.
---@param params paneflow.surface.read.params?
---@return paneflow.surface.read.result? result
---@return string? message
---@return integer? code
paneflow.surface.read = function(params) end

---@class paneflow.surface.rename.params
---@field name? string The new name; an absent or empty name clears the custom name
---@field new_name? string Alias of name
---@field surface_id? integer

---@class paneflow.surface.rename.result
---@field name? string
---@field renamed boolean

---Give a surface a custom name, or clear it.
---@param params paneflow.surface.rename.params?
---@return paneflow.surface.rename.result? result
---@return string? message
---@return integer? code
paneflow.surface.rename = function(params) end

---@class paneflow.surface.search.params
---@field max_matches? integer Matches to return, clamped to 1..1000
---@field name? string
---@field pattern string Substring or pattern to find, at most 512 bytes
---@field scope? "workspace"|"all" "all" covers every workspace instead of the workspace of the calling pane
---@field scope_session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.surface.search.result
---@field matches table[]
---@field truncated boolean

---Find the scrollback lines of a surface that contain a pattern.
---@param params paneflow.surface.search.params
---@return paneflow.surface.search.result? result
---@return string? message
---@return integer? code
paneflow.surface.search = function(params) end

---@class paneflow.surface.send_keystroke.params
---@field action? "press"|"repeat"|"release" Key event: press (default), repeat or release
---@field keystroke? string Dash-separated key such as escape, ctrl-c or alt-f; required, and never one that submits a line
---@field scope? "workspace"|"all"
---@field scope_session? string
---@field surface_id? integer

---@class paneflow.surface.send_keystroke.result
---@field sent boolean

---Send a press, repeat or release for a named key to a surface. A release may produce no bytes in the current terminal mode.
---@param params paneflow.surface.send_keystroke.params?
---@return paneflow.surface.send_keystroke.result? result
---@return string? message
---@return integer? code
paneflow.surface.send_keystroke = function(params) end

---@class paneflow.surface.send_text.params
---@field force? boolean Write even when the agent waits for a decision; the write is logged
---@field paste? boolean Force or refuse bracketed paste; decided from the target when absent
---@field scope? "workspace"|"all"
---@field scope_session? string The calling pane's session; accepted, and does not limit which pane the call reaches
---@field submit? boolean Submit with a carriage return after the text
---@field surface_id? integer
---@field text? string Text to write; required unless submit is true. At most 64 KiB

---@class paneflow.surface.send_text.result
---@field agent_target boolean
---@field agent_tool? string
---@field length integer
---@field paste boolean
---@field sent boolean
---@field submit_mode? "deferred_paste_cr"|"inline_cr"
---@field submitted boolean
---@field terminal_bracketed_paste boolean

---Write text into a surface, submitting it only when asked.
---@param params paneflow.surface.send_text.params?
---@return paneflow.surface.send_text.result? result
---@return string? message
---@return integer? code
paneflow.surface.send_text = function(params) end

---@class paneflow.surface.split.params
---@field command? string
---@field cwd? string
---@field direction "horizontal"|"vertical" horizontal stacks the panes, vertical puts them side by side
---@field env? table<string, string>
---@field idempotency_key? string Makes the call safe to send again: a repeat with the same key creates nothing and returns the first answer. A random string of at most 128 bytes, the same for every repeat of one request; it holds for 10 minutes, for the client that sent it and until the server restarts, and each `paneflow api call` is a new client; a connection that speaks an API revision before this field is refused
---@field label? string
---@field managed_worktree? table
---@field name? string Alias of label
---@field profile? "normal"|"agent"|"cached"
---@field prompt? string
---@field split_id? integer Divide the whole area of this split, the new pane on one side and everything it holds on the other. Exclusive with surface_id and tab_id
---@field surface_id? integer Split the pane holding this surface; the focused pane of tab_id, or of the shown tab, when absent
---@field tab_id? integer Split the focused pane of this tab. Exclusive with surface_id
---@field worktree? table Create or reuse a Paneflow worktree for the new pane, which then starts in it; exclusive with managed_worktree

---@class paneflow.surface.split.result
---@field anchor_id? integer
---@field direction string
---@field new_tab boolean
---@field notices? string[]
---@field panes integer
---@field split boolean
---@field surface_id integer
---@field tab_id integer

---Split a pane, or the whole area of a split, and start a terminal in the new pane.
---@param params paneflow.surface.split.params
---@return paneflow.surface.split.result? result
---@return string? message
---@return integer? code
paneflow.surface.split = function(params) end

---@class paneflow.surface.status.params
---@field name? string
---@field surface_id? integer

---@class paneflow.surface.status.result
---@field active_tool_name? string
---@field hooked boolean
---@field idle_ms? integer
---@field last_result? string
---@field message? string
---@field output_generation integer
---@field session string
---@field state? string
---@field state_seq? integer
---@field surface_id integer
---@field tool? string
---@field waiting_ms? integer

---Read a surface's agent state, hook status and output generation.
---@param params paneflow.surface.status.params?
---@return paneflow.surface.status.result? result
---@return string? message
---@return integer? code
paneflow.surface.status = function(params) end

---@class paneflow.surface_type.list.params

---@class paneflow.surface_type.list.result
---@field generation integer
---@field host_id? string
---@field types table[]

---List the types of surface the server can create, with their variants, options, methods, events and interfaces. A Lua plugin module cannot read this list: there it returns nil, a message and a code.
---@param params paneflow.surface_type.list.params?
---@return paneflow.surface_type.list.result? result
---@return string? message
---@return integer? code
paneflow.surface_type.list = function(params) end

---@class paneflow.system
paneflow.system = {}

---@class paneflow.system.capabilities.params

---@class paneflow.system.capabilities.result
---@field methods string[]
---@field orchestration boolean
---@field scripting boolean

---List the methods this endpoint serves.
---@param params paneflow.system.capabilities.params?
---@return paneflow.system.capabilities.result? result
---@return string? message
---@return integer? code
paneflow.system.capabilities = function(params) end

---@class paneflow.system.counters.params

---@class paneflow.system.counters.result
---@field counters table

---Read the app's work counters: renders, git spawns, process spawns.
---@param params paneflow.system.counters.params?
---@return paneflow.system.counters.result? result
---@return string? message
---@return integer? code
paneflow.system.counters = function(params) end

---@class paneflow.system.describe.params
---@field method? string Describe only this method

---@class paneflow.system.describe.result
---@field callable boolean
---@field examples table[]
---@field fallback? string
---@field in_capabilities boolean
---@field methods table[]
---@field name string
---@field owner string
---@field params any
---@field reply string
---@field result any
---@field stream boolean
---@field summary string

---Describe every method, or one: owner, params and result schemas, examples.
---@param params paneflow.system.describe.params?
---@return paneflow.system.describe.result? result
---@return string? message
---@return integer? code
paneflow.system.describe = function(params) end

---@class paneflow.system.identify.params

---@class paneflow.system.identify.result
---@field name string
---@field protocol string
---@field version string

---Name the running app, its version and its wire protocol.
---@param params paneflow.system.identify.params?
---@return paneflow.system.identify.result? result
---@return string? message
---@return integer? code
paneflow.system.identify = function(params) end

---@class paneflow.system.ping.params

---@class paneflow.system.ping.result
---@field pong boolean

---Check that the endpoint answers.
---@param params paneflow.system.ping.params?
---@return paneflow.system.ping.result? result
---@return string? message
---@return integer? code
paneflow.system.ping = function(params) end

---@class paneflow.system.whoami.params

---@class paneflow.system.whoami.result
---@field account? string
---@field identity? table
---@field principal string
---@field reason? string
---@field session? string
---@field workspace? string

---Say how the answering process identifies the caller: window, worker, pane, external or unverified, with the account, process or device behind it.
---@param params paneflow.system.whoami.params?
---@return paneflow.system.whoami.result? result
---@return string? message
---@return integer? code
paneflow.system.whoami = function(params) end

---@class paneflow.target
paneflow.target = {}

---@class paneflow.target.complete.params
---@field context? table Where the caller is, as in target.resolve. Without a scope, only its workspace offers tabs and surfaces
---@field kinds ("workspace"|"tab"|"surface"|"client")[] What to complete, with the rules of target.resolve. Completions come in this order
---@field prefix? string The text typed so far, ignoring case for labels. Empty for everything
---@field scope? table

---@class paneflow.target.complete.result
---@field completions table[]

---List the labels, positions and ids that start with a text, to complete a name as someone types it.
---@param params paneflow.target.complete.params
---@return paneflow.target.complete.result? result
---@return string? message
---@return integer? code
paneflow.target.complete = function(params) end

---@class paneflow.target.resolve.params
---@field context? table Where the caller is. When absent, the pane the server knows the caller runs in. An empty object means nowhere, so every workspace counts the same. Ids that no longer exist are ignored
---@field kinds ("workspace"|"tab"|"surface"|"client")[] What a query may name. client is only allowed alone
---@field queries string[] The names to look up. An empty one asks for the default: the surface of the caller, its tab or its workspace, or without a caller what is shown
---@field scope? table

---@class paneflow.target.resolve.result
---@field results table[]

---Look up workspaces, tabs, surfaces or clients by id, label or position; each query says whether it names one thing, nothing or several.
---@param params paneflow.target.resolve.params
---@return paneflow.target.resolve.result? result
---@return string? message
---@return integer? code
paneflow.target.resolve = function(params) end

---@class paneflow.terminal
paneflow.terminal = {}

---@class paneflow.terminal.blob_read.params
---@field generation? integer
---@field id? integer The id terminal.format or terminal.selection_copied gave; your newest output when absent
---@field max_bytes? integer Most bytes of data in the reply, counted as JSON writes them: 49152 when absent, 983040 at most
---@field offset? integer Byte to read from, 0 when absent. Add the UTF-8 length of what you read
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.blob_read.result
---@field data string
---@field eof boolean
---@field id integer
---@field total integer

---Read the rest of an output terminal.format cut, or a long selection.
---@param params paneflow.terminal.blob_read.params?
---@return paneflow.terminal.blob_read.result? result
---@return string? message
---@return integer? code
paneflow.terminal.blob_read = function(params) end

---@class paneflow.terminal.clipboard_read.params
---@field generation? integer
---@field id? integer The id terminal.clipboard_written gave; the newest copy when absent or 0
---@field max_bytes? integer Most bytes of data in the reply, counted as JSON writes them: 49152 when absent, 983040 at most
---@field offset? integer Byte to read from, 0 when absent. Add the UTF-8 length of what you read
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.clipboard_read.result
---@field data string
---@field eof boolean
---@field id integer
---@field total integer

---Read, part by part, the last text a program in a terminal copied.
---@param params paneflow.terminal.clipboard_read.params?
---@return paneflow.terminal.clipboard_read.result? result
---@return string? message
---@return integer? code
paneflow.terminal.clipboard_read = function(params) end

---@class paneflow.terminal.cwd.params
---@field generation? integer
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.cwd.result
---@field cwd? string
---@field owner? table

---Read the folder a program reported to its terminal, and which program did.
---@param params paneflow.terminal.cwd.params?
---@return paneflow.terminal.cwd.result? result
---@return string? message
---@return integer? code
paneflow.terminal.cwd = function(params) end

---@class paneflow.terminal.download_begin.params
---@field generation? integer
---@field if_none_match? string The version you already have. When the file still has it, the answer is not_modified and the ref is not used
---@field path string The file to read, as the terminal shows it
---@field ref string download: followed by a new UUID; data.connect takes it next
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.download_begin.result
---@field expires_in_ms? integer
---@field modified_at? string
---@field name string
---@field not_modified? boolean
---@field path string
---@field size integer
---@field version? string

---Read a file a terminal names, from the server's machine.
---@param params paneflow.terminal.download_begin.params
---@return paneflow.terminal.download_begin.result? result
---@return string? message
---@return integer? code
paneflow.terminal.download_begin = function(params) end

---@class paneflow.terminal.drop.params
---@field generation? integer
---@field items table[]
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.drop.result
---@field send? table[]

---Drop files and folders on a terminal: paste their paths, after a copy when they are on another machine.
---@param params paneflow.terminal.drop.params
---@return paneflow.terminal.drop.result? result
---@return string? message
---@return integer? code
paneflow.terminal.drop = function(params) end

---@class paneflow.terminal.format.params
---@field area? table Every line kept and the screen when absent
---@field extra? table What a vt output also restores around the text
---@field format? "text"|"html"|"vt" text when absent
---@field generation? integer
---@field max_bytes? integer Most bytes of content in the reply, counted as JSON writes them, 983040 at most. The rest is read with terminal.blob_read. When absent the reply holds everything, or fails with too_large
---@field replay? boolean Give the vt output that shows the same screen in a new terminal of the same size: wrapped lines joined, blanks kept, every extra. It takes no format, trim, unwrap or extra
---@field session? string
---@field surface_id? integer
---@field trim? boolean Drop the blanks at the end of each line
---@field unwrap? boolean Join the lines the terminal wrapped
---@field workspace_id? integer

---@class paneflow.terminal.format.result
---@field content string
---@field eof boolean
---@field id? integer
---@field total integer

---Read a terminal as text, HTML or escape sequences, whole or over an area.
---@param params paneflow.terminal.format.params?
---@return paneflow.terminal.format.result? result
---@return string? message
---@return integer? code
paneflow.terminal.format = function(params) end

---@class paneflow.terminal.input.params
---@field generation? integer
---@field parts table[] What to send, in order
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.input.result
---@field bytes_written integer

---Send text, pastes and keys to a terminal as one write that no other input can split.
---@param params paneflow.terminal.input.params
---@return paneflow.terminal.input.result? result
---@return string? message
---@return integer? code
paneflow.terminal.input = function(params) end

---@class paneflow.terminal.input_mode.params
---@field generation? integer
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.input_mode.result
---@field canonical boolean
---@field echo boolean
---@field signals boolean

---Tell how the system treats what is typed in a terminal, such as while a password is asked.
---@param params paneflow.terminal.input_mode.params?
---@return paneflow.terminal.input_mode.result? result
---@return string? message
---@return integer? code
paneflow.terminal.input_mode = function(params) end

---@class paneflow.terminal.list_dir.params
---@field files? boolean true: list files too, and not only folders
---@field generation? integer
---@field limit? integer The most entries to return; 2000 when absent
---@field path? string The folder to list; the one of the program that has the terminal when absent
---@field prefix? string Only the names that start with this, whatever their case
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.list_dir.result
---@field entries table[]
---@field home? string
---@field path string
---@field status "ok"|"missing"|"not_dir"|"denied"
---@field truncated? boolean

---List a folder as the program in a terminal sees it, to complete a path.
---@param params paneflow.terminal.list_dir.params?
---@return paneflow.terminal.list_dir.result? result
---@return string? message
---@return integer? code
paneflow.terminal.list_dir = function(params) end

---@class paneflow.terminal.modes.params
---@field generation? integer
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.modes.result
---@field modes table[]
---@field screen "primary"|"alternate"

---Tell which screen a terminal shows and which modes are set.
---@param params paneflow.terminal.modes.params?
---@return paneflow.terminal.modes.result? result
---@return string? message
---@return integer? code
paneflow.terminal.modes = function(params) end

---@class paneflow.terminal.process.params
---@field generation? integer
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.process.result
---@field ancestors? table[]
---@field child? table
---@field foreground? table
---@field home? string
---@field last_exit? table

---Tell which process has a terminal now, and its parents up to the shell, without their arguments.
---@param params paneflow.terminal.process.params?
---@return paneflow.terminal.process.result? result
---@return string? message
---@return integer? code
paneflow.terminal.process = function(params) end

---@class paneflow.terminal.resize.params
---@field cell? table
---@field cols integer
---@field generation? integer
---@field rows integer
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.resize.result

---Set the size this client wants for an attached terminal. It applies now when this client owns the terminal or nobody does, otherwise when this client becomes the owner. Use workspace_id and surface_id, a session, or surface_id alone. The reply names the current owner, when there is one.
---@param params paneflow.terminal.resize.params
---@return paneflow.terminal.resize.result? result
---@return string? message
---@return integer? code
paneflow.terminal.resize = function(params) end

---@class paneflow.terminal.size.params
---@field generation? integer
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.size.result
---@field cell table
---@field cols integer
---@field desired table[]
---@field owner? string
---@field rows integer

---Tell the size of a terminal, who sets it, and the size each client wants.
---@param params paneflow.terminal.size.params?
---@return paneflow.terminal.size.result? result
---@return string? message
---@return integer? code
paneflow.terminal.size = function(params) end

---@class paneflow.terminal.title.params
---@field generation? integer
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.title.result
---@field owner? table
---@field title? string

---Read the title a program gave its terminal, and which program did.
---@param params paneflow.terminal.title.params?
---@return paneflow.terminal.title.result? result
---@return string? message
---@return integer? code
paneflow.terminal.title = function(params) end

---@class paneflow.terminal.upload_begin.params
---@field batch? string A new UUID the files of one paste share. Give batch, index and count together, or none of them for a single file
---@field count? integer How many files the batch has
---@field generation? integer
---@field index? integer The place of this file in the batch, from 0
---@field name string The name of the file. Only its last part is kept
---@field ref string upload: followed by a new UUID; data.connect takes it next
---@field session? string
---@field size integer Exactly how many bytes the stream will hold
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.upload_begin.result
---@field expires_in_ms integer

---Send a file to the server and type its path into a terminal.
---@param params paneflow.terminal.upload_begin.params
---@return paneflow.terminal.upload_begin.result? result
---@return string? message
---@return integer? code
paneflow.terminal.upload_begin = function(params) end

---@class paneflow.tmux
paneflow.tmux = {}

---@class paneflow.tmux.compat.params
---@field argv string[] The tmux command line, at most 256 arguments and 256 KiB
---@field scope_session? string
---@field surface_id integer The calling pane's surface
---@field team string Team name, 1 to 64 bytes

---@class paneflow.tmux.compat.result
---@field exit integer
---@field stderr string
---@field stdout string

---Run a tmux command for an agent team, as the paneflow tmux shim does.
---@param params paneflow.tmux.compat.params
---@return paneflow.tmux.compat.result? result
---@return string? message
---@return integer? code
paneflow.tmux.compat = function(params) end

---@class paneflow.usage
paneflow.usage = {}

---@class paneflow.usage.import.params
---@field accounts? table[]
---@field force? boolean usage.import only: start again even when an import already ran

---@class paneflow.usage.import.result

---Start importing past activity from the agents' local logs.
---@param params paneflow.usage.import.params?
---@return paneflow.usage.import.result? result
---@return string? message
---@return integer? code
paneflow.usage.import = function(params) end

---@class paneflow.usage.refresh.params
---@field accounts? table[]
---@field force? boolean usage.import only: start again even when an import already ran

---@class paneflow.usage.refresh.result

---Read fresh usage for the running agents and the listed accounts.
---@param params paneflow.usage.refresh.params?
---@return paneflow.usage.refresh.result? result
---@return string? message
---@return integer? code
paneflow.usage.refresh = function(params) end

---@class paneflow.usage.snapshot.params

---@class paneflow.usage.snapshot.result

---Read the usage ledger snapshot.
---@param params paneflow.usage.snapshot.params?
---@return paneflow.usage.snapshot.result? result
---@return string? message
---@return integer? code
paneflow.usage.snapshot = function(params) end

---@class paneflow.worker
paneflow.worker = {}

---@class paneflow.worker.hello.params

---@class paneflow.worker.hello.result
---@field build_id string
---@field capabilities string[]
---@field endpoint string
---@field home string
---@field name string
---@field pid integer
---@field protocol integer
---@field required_core_protocol integer
---@field started_at_ms integer
---@field version string

---Open a worker connection and read the worker's identity and capabilities.
---@param params paneflow.worker.hello.params?
---@return paneflow.worker.hello.result? result
---@return string? message
---@return integer? code
paneflow.worker.hello = function(params) end

---@class paneflow.worker.shutdown.params

---@class paneflow.worker.shutdown.result
---@field pid integer
---@field stopping boolean

---Ask the worker to stop; terminals keep running in the host.
---@param params paneflow.worker.shutdown.params?
---@return paneflow.worker.shutdown.result? result
---@return string? message
---@return integer? code
paneflow.worker.shutdown = function(params) end

---@class paneflow.worker.status.params

---@class paneflow.worker.status.result
---@field capabilities string[]
---@field core_connected boolean
---@field counters any
---@field endpoint string
---@field home string
---@field pid integer
---@field protocol integer
---@field session_count integer
---@field version string

---Read the worker's pid, version, session count and counters.
---@param params paneflow.worker.status.params?
---@return paneflow.worker.status.result? result
---@return string? message
---@return integer? code
paneflow.worker.status = function(params) end

---@class paneflow.workspace
paneflow.workspace = {}

---@class paneflow.workspace.attach.params
---@field workspace_id integer The workspace's stable id, as workspace.list gives it

---@class paneflow.workspace.attach.result
---@field client_id string
---@field event_scope "workspace"|"all"
---@field view table
---@field workspace_ids? integer[]

---Send this client the structural events of one workspace until it closes, including view changes, and workspaces_changed. Attachments survive a resumed connection.
---@param params paneflow.workspace.attach.params
---@return paneflow.workspace.attach.result? result
---@return string? message
---@return integer? code
paneflow.workspace.attach = function(params) end

---@class paneflow.workspace.attach_all.params
---@field event_scope? "workspace"|"all" workspace sends the structural events of every workspace; all also sends every surface's events

---@class paneflow.workspace.attach_all.result
---@field client_id string
---@field event_scope "workspace"|"all"
---@field workspace_ids? integer[]
---@field workspaces table[]

---Send this client the structural events of every workspace, and with event_scope all also every surface's events, until it closes.
---@param params paneflow.workspace.attach_all.params?
---@return paneflow.workspace.attach_all.result? result
---@return string? message
---@return integer? code
paneflow.workspace.attach_all = function(params) end

---@class paneflow.workspace.close.params
---@field index integer Zero-based workspace index
---@field undoable_for_secs? integer For how many seconds this connection can undo the close, 600 at most; until then the programs keep running, out of sight. Absent, zero or negative: they stop at once

---@class paneflow.workspace.close.result
---@field closed integer

---Close the workspace at an index; the last workspace cannot be closed. Fails conflict with data {reason: unsaved, tab_ids, files} when a Paneflow window holds unsaved files in one of its tabs, and nothing closes. Its programs stop, detached ones included, unless undoable_for_secs keeps them for client.undo_close.
---@param params paneflow.workspace.close.params
---@return paneflow.workspace.close.result? result
---@return string? message
---@return integer? code
paneflow.workspace.close = function(params) end

---@class paneflow.workspace.create.params
---@field cwd? string Directory of the first pane; it must exist
---@field idempotency_key? string Makes the call safe to send again: a repeat with the same key creates nothing and returns the first answer. A random string of at most 128 bytes, the same for every repeat of one request; it holds for 10 minutes, for the client that sent it and until the server restarts, and each `paneflow api call` is a new client; a connection that speaks an API revision before this field is refused
---@field layout? table
---@field name? string Workspace title
---@field space? string Space by name or id; the active space when absent

---@class paneflow.workspace.create.result
---@field index integer
---@field panes integer
---@field tabs table[]
---@field title string
---@field workspace_id integer

---Open a workspace with one terminal, or with a layout document.
---@param params paneflow.workspace.create.params?
---@return paneflow.workspace.create.result? result
---@return string? message
---@return integer? code
paneflow.workspace.create = function(params) end

---@class paneflow.workspace.current.params

---@class paneflow.workspace.current.result
---@field cwd string
---@field index integer
---@field layout? table
---@field panes integer
---@field space? table
---@field title string

---Describe the shown workspace with its layout document, or null when none is shown.
---@param params paneflow.workspace.current.params?
---@return paneflow.workspace.current.result? result
---@return string? message
---@return integer? code
paneflow.workspace.current = function(params) end

---@class paneflow.workspace.detach.params
---@field workspace_id integer The workspace's stable id, as workspace.list gives it

---@class paneflow.workspace.detach.result
---@field detached boolean

---Stop sending this client the events of one workspace. Its connection and its other attachments stay, and it gives back the terminals of the workspace it owned.
---@param params paneflow.workspace.detach.params
---@return paneflow.workspace.detach.result? result
---@return string? message
---@return integer? code
paneflow.workspace.detach = function(params) end

---@class paneflow.workspace.focus_direction.params
---@field direction "left"|"right"|"up"|"down"
---@field workspace_id? integer The workspace to move in; the shown one when absent
---@field wrap? boolean Go on from the other end when nothing is left on this side

---@class paneflow.workspace.focus_direction.result
---@field changed boolean
---@field revision integer
---@field surface_id? integer
---@field tab_id integer

---Focus the pane displayed on one side of the focused one, in the tab the workspace shows.
---@param params paneflow.workspace.focus_direction.params
---@return paneflow.workspace.focus_direction.result? result
---@return string? message
---@return integer? code
paneflow.workspace.focus_direction = function(params) end

---@class paneflow.workspace.focus_next_pane.params
---@field workspace_id? integer The workspace to move in; the shown one when absent
---@field wrap? boolean Go on from the other end when nothing is left on this side

---@class paneflow.workspace.focus_next_pane.result
---@field changed boolean
---@field revision integer
---@field surface_id? integer
---@field tab_id integer

---Focus the pane after the focused one, in the tab the workspace shows.
---@param params paneflow.workspace.focus_next_pane.params?
---@return paneflow.workspace.focus_next_pane.result? result
---@return string? message
---@return integer? code
paneflow.workspace.focus_next_pane = function(params) end

---@class paneflow.workspace.focus_next_tab.params
---@field workspace_id? integer The workspace to move in; the shown one when absent
---@field wrap? boolean Go on from the other end when nothing is left on this side

---@class paneflow.workspace.focus_next_tab.result
---@field changed boolean
---@field revision integer
---@field surface_id? integer
---@field tab_id integer

---Show the tab after the shown one, with the pane that had its focus.
---@param params paneflow.workspace.focus_next_tab.params?
---@return paneflow.workspace.focus_next_tab.result? result
---@return string? message
---@return integer? code
paneflow.workspace.focus_next_tab = function(params) end

---@class paneflow.workspace.focus_previous_pane.params
---@field workspace_id? integer The workspace to move in; the shown one when absent
---@field wrap? boolean Go on from the other end when nothing is left on this side

---@class paneflow.workspace.focus_previous_pane.result
---@field changed boolean
---@field revision integer
---@field surface_id? integer
---@field tab_id integer

---Focus the pane before the focused one, in the tab the workspace shows.
---@param params paneflow.workspace.focus_previous_pane.params?
---@return paneflow.workspace.focus_previous_pane.result? result
---@return string? message
---@return integer? code
paneflow.workspace.focus_previous_pane = function(params) end

---@class paneflow.workspace.focus_previous_tab.params
---@field workspace_id? integer The workspace to move in; the shown one when absent
---@field wrap? boolean Go on from the other end when nothing is left on this side

---@class paneflow.workspace.focus_previous_tab.result
---@field changed boolean
---@field revision integer
---@field surface_id? integer
---@field tab_id integer

---Show the tab before the shown one, with the pane that had its focus.
---@param params paneflow.workspace.focus_previous_tab.params?
---@return paneflow.workspace.focus_previous_tab.result? result
---@return string? message
---@return integer? code
paneflow.workspace.focus_previous_tab = function(params) end

---@class paneflow.workspace.focus_tab.params
---@field tab_id integer
---@field workspace_id? integer When given, the workspace that must hold the tab

---@class paneflow.workspace.focus_tab.result
---@field changed boolean
---@field revision integer
---@field surface_id? integer
---@field tab_id integer

---Show a tab, with the pane that had its focus.
---@param params paneflow.workspace.focus_tab.params
---@return paneflow.workspace.focus_tab.result? result
---@return string? message
---@return integer? code
paneflow.workspace.focus_tab = function(params) end

---@class paneflow.workspace.list.params

---@class paneflow.workspace.list.result
---@field workspaces table[]

---List every workspace with its stable id, the revision of its view, its title, directory, pane count and space.
---@param params paneflow.workspace.list.params?
---@return paneflow.workspace.list.result? result
---@return string? message
---@return integer? code
paneflow.workspace.list = function(params) end

---@class paneflow.workspace.list_clients.params
---@field workspace_id integer

---@class paneflow.workspace.list_clients.result
---@field clients table[]

---List the clients attached to one workspace, in the order they attached. A client whose connection was lost stays listed for up to 60 seconds, while it may still come back.
---@param params paneflow.workspace.list_clients.params
---@return paneflow.workspace.list_clients.result? result
---@return string? message
---@return integer? code
paneflow.workspace.list_clients = function(params) end

---@class paneflow.workspace.list_surfaces.params
---@field workspace_id integer The workspace's stable id, as workspace.list gives it

---@class paneflow.workspace.list_surfaces.result
---@field surfaces table[]

---List every surface of one workspace, the detached ones included, with where it is, its type and its owner.
---@param params paneflow.workspace.list_surfaces.params
---@return paneflow.workspace.list_surfaces.result? result
---@return string? message
---@return integer? code
paneflow.workspace.list_surfaces = function(params) end

---@class paneflow.workspace.restore_layout.params
---@field idempotency_key? string Makes the call safe to send again: a repeat with the same key creates nothing and returns the first answer. A random string of at most 128 bytes, the same for every repeat of one request; it holds for 10 minutes, for the client that sent it and until the server restarts, and each `paneflow api call` is a new client; a connection that speaks an API revision before this field is refused
---@field layout table Holds at least one pane, and no more than the panes_per_tab limit of server.status

---@class paneflow.workspace.restore_layout.result
---@field panes integer
---@field restored boolean

---Conform the shown tab to a layout document, reusing its panes.
---@param params paneflow.workspace.restore_layout.params
---@return paneflow.workspace.restore_layout.result? result
---@return string? message
---@return integer? code
paneflow.workspace.restore_layout = function(params) end

---@class paneflow.workspace.select.params
---@field index? integer Zero-based workspace index, unless workspace_id is given
---@field workspace_id? integer The workspace, wherever it moved. Send either this or index, not both

---@class paneflow.workspace.select.result
---@field selected integer

---Show a workspace, given by its id or its index.
---@param params paneflow.workspace.select.params?
---@return paneflow.workspace.select.result? result
---@return string? message
---@return integer? code
paneflow.workspace.select = function(params) end

---@class paneflow.workspace.up.params
---@field idempotency_key? string Makes the call safe to send again: a repeat with the same key creates nothing and returns the first answer. A random string of at most 128 bytes, the same for every repeat of one request; it holds for 10 minutes, for the client that sent it and until the server restarts, and each `paneflow api call` is a new client; a connection that speaks an API revision before this field is refused
---@field layout? string Layout preset
---@field name? string Workspace title
---@field panes table[]
---@field space? string

---@class paneflow.workspace.up.result
---@field index integer
---@field labels string[]
---@field notices? string[]
---@field panes integer
---@field surface_ids integer[]
---@field title string

---Open a workspace from pane specs, each with its own directory, command or prompt.
---@param params paneflow.workspace.up.params
---@return paneflow.workspace.up.result? result
---@return string? message
---@return integer? code
paneflow.workspace.up = function(params) end

---@class paneflow.workspace.view.params
---@field workspace_id integer The workspace's stable id, as workspace.list gives it

---@class paneflow.workspace.view.result
---@field active_tab_id? integer
---@field layout table
---@field revision integer
---@field tabs table[]
---@field title string
---@field workspace_id integer

---Return one workspace's view: its tabs, split trees, groups, floating layers, panes and surfaces with their ids, and the revision workspace_view_changed announces. Fails not_found for an unknown workspace.
---@param params paneflow.workspace.view.params
---@return paneflow.workspace.view.result? result
---@return string? message
---@return integer? code
paneflow.workspace.view = function(params) end
