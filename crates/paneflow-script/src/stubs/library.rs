pub(super) const NAMESPACES: &[&str] = &["fs", "time", "text", "profile", "match", "surface_type"];

pub(super) const STUBS: &str = r#"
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
"#;
