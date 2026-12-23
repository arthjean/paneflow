---@meta paneflow

---@class paneflow
paneflow = {}

---@class paneflow.ctx
---@field surface_id integer? The surface the script, handler or timer belongs to
---@field pane_id integer? The pane that holds it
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
---@field session string?
---@field [string] any

---@class paneflow.layout.node
---@field type "pane"|"split"

---@class paneflow.json
paneflow.json = {}

---Encode a value; a table with keys 1 to n becomes an array, any other table an object.
---@param value any
---@param pretty boolean?
---@return string? json
---@return string? message
function paneflow.json.encode(value, pretty) end

---Decode JSON; null becomes nil and integers stay integers.
---@param text string
---@return any value
---@return string? message
function paneflow.json.decode(text) end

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

---Call any method by its full name.
---@param method string
---@param params table?
---@return table? result
---@return string? message
---@return integer? code
function paneflow.call(method, params) end

---Call fn(ctx, ev) for every matching event; at the top level only. A name may be a family such as terminal.*.
---@param event string
---@param fn fun(ctx: paneflow.ctx, ev: paneflow.event)
---@return boolean
function paneflow.on(event, fn) end

---Wait for the next matching event since the script started; nil and "timeout" when seconds pass first.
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

---@class paneflow.action.spec
---@field name string Lowercase letters, digits and underscores
---@field title string Shown in the command palette
---@field description string?
---@field category string? Palette group, Actions by default
---@field keywords string[]? Extra words the palette filter matches
---@field args table<string, string|table>? Argument types such as "string" or "number?", or JSON Schema tables
---@field agents boolean? Whether agents may run the action, false by default
---@field run fun(ctx: paneflow.action.ctx, args: table): any

---Declare an action while init.lua loads; call paneflow.action.invoke or paneflow.invoke to run one.
---@class paneflow.action
---@overload fun(spec: paneflow.action.spec): boolean?
paneflow.action = {}

---Run an action with arguments inside an action or a script; nil and a message when it fails.
---@param name string
---@param args table?
---@return any value
---@return string? message
function paneflow.invoke(name, args) end

---Bind a key to an action name while init.lua loads; Settings shortcuts win over it.
---@param key string A key in the syntax of paneflow.json shortcuts, such as "ctrl-alt-d"
---@param action string A Lua action or a built-in action name
---@param args table? Arguments for a Lua action
---@return boolean?
function paneflow.bind(key, action, args) end

---Remove this file's bindings of a key and drop the window's default for it.
---@param key string
---@return boolean
function paneflow.unbind(key) end

---@class paneflow.binding
---@field key string
---@field action string
---@field args table?
---@field source string

---@return paneflow.binding[]
function paneflow.bindings() end

---@class paneflow.client
paneflow.client = {}

---Queue a built-in window action; inside an action it runs once run returns without error.
---@param name string A name from paneflow.client.list_actions
---@return boolean
function paneflow.client.queue(name) end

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
---@field grant? string Accepted from earlier windows and ignored: the server authorizes what a Lua shortcut's run does
---@field key? string
---@field surface_id? integer
---@field window_id? integer
---@field workspace_id? integer

---@class paneflow.client.action.result
---@field handled boolean

---Run an action from the current keymap. Window actions return to the caller as client_action events with action, args, window_id, user, which is true only when the caller has the window principal, and repeat, which is true only when client.key matched a held key's repeat. A server action that brings a terminal into view (new_tab, next_tab, previous_tab, undo_close_pane, toggle_zoom) returns a client_shown event with surface_id, window_id, and the same user flag.
---@param params paneflow.client.action.params
---@return paneflow.client.action.result? result
---@return string? message
---@return integer? code
paneflow.client.action = function(params) end

---@class paneflow.client.bootstrap.params
---@field preferred_workspace_id? integer The workspace to return the view of; the active workspace when it is absent or names no workspace

---@class paneflow.client.bootstrap.result
---@field status any
---@field tickets table[]
---@field view? table
---@field workspaces table[]

---Return in one round trip what a client needs for its first frame: the server's status, the workspace list, the preferred workspace's view (the active one when it names none) and a data ticket for each visible terminal of that view.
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
---@field method string The stream to follow on this connection: events.follow, agent.follow, approval.follow or prompt.follow, authorized as that method
---@field params? any The stream's own parameters, as its method describes them

---@class paneflow.client.follow.result

---Follow one of the server's streams on this control connection: the stream's header answers the call, then each frame arrives as an event named after the stream. Following a stream again replaces the earlier follow.
---@param params paneflow.client.follow.params
---@return paneflow.client.follow.result? result
---@return string? message
---@return integer? code
paneflow.client.follow = function(params) end

---@class paneflow.client.key.params
---@field attachment? table
---@field key table
---@field option_as_meta? boolean
---@field shortcut_only? boolean Run the shortcut the key is bound to, if any, and never write the key to the program
---@field surface_id integer
---@field window_id? integer
---@field workspace_id integer

---@class paneflow.client.key.result
---@field bound? boolean
---@field handled boolean
---@field owner? string
---@field written? boolean

---Match a shortcut or encode the key using the terminal modes of a workspace surface. A shortcut bound to a window action, or to a server action that brings a terminal into view, returns to the caller as a client_action or client_shown event, as for client.action. The answer has bound set to true whenever a shortcut took the key. An encoded key returns written, which is true when it wrote bytes to the program, and the client that owns the terminal, when one does. An error whose data has action_failed set to true comes from the action the shortcut ran: the key itself was received.
---@param params paneflow.client.key.params
---@return paneflow.client.key.result? result
---@return string? message
---@return integer? code
paneflow.client.key = function(params) end

---@class paneflow.client.keymap.params

---@class paneflow.client.keymap.result
---@field bindings table[]
---@field revision integer

---List the active shortcuts after applying init.lua and paneflow.json.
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
---@field surface_id integer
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
---@field performs? string List only the clients whose hello named this client.perform action, such as counters

---@class paneflow.client.list.result
---@field clients table[]

---List the connected clients this caller may run a client.perform action on, with the ids client.perform takes.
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

---@class paneflow.client.perform.params
---@field action string The client action to run: counters, list_actions, surface_read or dispatch_action, plus scroll_replay in a debug build, each authorized as the method it stands for
---@field args? any
---@field client_id string The client_id client.list names, or that a client received in its welcome
---@field timeout_ms? integer How long to wait for the answer, 10000 by default and 30000 at most

---@class paneflow.client.perform.result

---Ask a connected client to run one of its own actions and return its answer.
---@param params paneflow.client.perform.params
---@return paneflow.client.perform.result? result
---@return string? message
---@return integer? code
paneflow.client.perform = function(params) end

---@class paneflow.client.reply.params
---@field error? string Why the client could not run the action
---@field request_id string The request_id of the client.perform event being answered
---@field result? any

---@class paneflow.client.reply.result
---@field delivered boolean

---Answer a client.perform event this client received.
---@param params paneflow.client.reply.params
---@return paneflow.client.reply.result? result
---@return string? message
---@return integer? code
paneflow.client.reply = function(params) end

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
---@field handler_errors integer
---@field handlers integer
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
---@field handler_errors integer
---@field handlers integer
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
---@field session? string Session to stream; give this or surface_id
---@field subprotocol? string Subprotocol the data connection will use, such as paneflow.data.terminal.v1; when set, the ticket works only on a connection that uses it
---@field surface_id? integer Connection-local surface alias from surface.list

---@class paneflow.data.connect.result
---@field ticket string
---@field workspace_id? integer

---Get a one-time ticket for a data connection that streams a surface's terminal bytes at /api/data.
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

---Stream the worker's numbered event log: a following header, then every event with consecutive seq values, keepalive frames when quiet, and an end frame when the worker closes the stream. A since that left the ring, or an epoch from another worker start, is refused with -32040 and data {reason: evicted, seq, epoch}.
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

---@class paneflow.grant
paneflow.grant = {}

---@class paneflow.grant.delegate.params
---@field duration_secs? integer Seconds the delegated grant lasts, until the delegator's grant ends by default
---@field rights ("write"|"spawn"|"layout")[]
---@field scope? "workspace"|"instance"
---@field session string The session of a pane the caller spawned with surface.split

---@class paneflow.grant.delegate.result
---@field expires_at_ms? integer
---@field granted boolean
---@field id? string
---@field reason? string

---Give a pane the caller spawned a grant no wider than one the caller holds.
---@param params paneflow.grant.delegate.params
---@return paneflow.grant.delegate.result? result
---@return string? message
---@return integer? code
paneflow.grant.delegate = function(params) end

---@class paneflow.grant.list.params

---@class paneflow.grant.list.result
---@field grants table[]
---@field revision integer

---List the grants panes hold, with the revision of the set; a pane sees the grants it holds or delegated.
---@param params paneflow.grant.list.params?
---@return paneflow.grant.list.result? result
---@return string? message
---@return integer? code
paneflow.grant.list = function(params) end

---@class paneflow.grant.request.params
---@field duration_secs? integer Seconds the grant lasts once allowed, 3600 by default; 0 asks for a grant with no expiry
---@field reason? string Why the agent needs it, shown to the human
---@field rights ("write"|"spawn"|"layout")[] Rights asked for, among write, spawn and layout
---@field scope? "workspace"|"instance" workspace reaches the calling pane's own workspace, instance every workspace

---@class paneflow.grant.request.result
---@field expires_at_ms? integer
---@field granted boolean
---@field id? string
---@field reason? string

---Ask the human for rights the calling pane does not hold, for a scope and a time.
---@param params paneflow.grant.request.params
---@return paneflow.grant.request.result? result
---@return string? message
---@return integer? code
paneflow.grant.request = function(params) end

---@class paneflow.grant.revoke.params
---@field id string The grant to revoke; every grant delegated from it is revoked too

---@class paneflow.grant.revoke.result
---@field revision integer
---@field revoked string[]

---Revoke a grant and every grant delegated from it.
---@param params paneflow.grant.revoke.params
---@return paneflow.grant.revoke.result? result
---@return string? message
---@return integer? code
paneflow.grant.revoke = function(params) end

---@class paneflow.hosts
paneflow.hosts = {}

---@class paneflow.hosts.list.params

---@class paneflow.hosts.list.result
---@field hash string
---@field hosts table[]

---List saved servers and their endpoints in connection order.
---@param params paneflow.hosts.list.params?
---@return paneflow.hosts.list.result? result
---@return string? message
---@return integer? code
paneflow.hosts.list = function(params) end

---@class paneflow.hosts.put.params
---@field host table

---@class paneflow.hosts.put.result
---@field hash string
---@field host table

---Save a remote server or replace it by ID. Labels must be unique ignoring case, with 1 to 64 characters and no surrounding whitespace. Labels cannot contain ://. Supply at least one SSH or WebSocket address. IDs starting with paired: require local control and the exact TLS addresses saved during pairing.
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
---@field unbound table[]

---List the key bindings init.lua declared and the keys it unbound, for the window to apply.
---@param params paneflow.keymap.list.params?
---@return paneflow.keymap.list.result? result
---@return string? message
---@return integer? code
paneflow.keymap.list = function(params) end

---@class paneflow.layout.adopt.params
---@field acknowledged integer The last revision the worker acknowledged to this client
---@field view table The layout model as plain data: {revision, state: {version, workspaces, active_workspace, active_space}, undo}, every workspace, tab, pane, split and surface carrying its stable id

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
---@field ids_from? integer The client's next id when it applied the op; ids the op allocates are taken from the client's leases from here
---@field op? table One op, applied with ids the client leased; exclusive with ops
---@field ops? table[] Ops applied in order, all or none. The server assigns every new id: name each element an op creates with its own placeholder id of 2^52 or more, which later ops of the request may name, and read the ids the server gave in the answer's ids
---@field spawned_by? string The session of the pane that requested this op; the worker records it as the spawner of the terminals the op creates. Only the attached window may send it

---@class paneflow.layout.apply.result
---@field events table[]
---@field ids? table<string, integer>
---@field revision integer
---@field revisions? table<string, integer>

---Apply layout ops to the server's model in order, all or none, and return the view revisions and assigned ids. API revision 2 adds detach_pane {pane}, place_detached_pane {pane, target, direction, edge}, and close_detached_pane {pane}. In each terminal the server starts for the request, it types the definition's command and submits it, then types the prompt without submitting it, once. A definition that sets a command, a prompt or an env needs the orchestration right or a layout grant. A surface that names a session, a reused, moved, placed or reopened pane, and a later restart type nothing. The server starts the new terminals before it publishes the layout, so no client sees one of them without its session. If some do not start, the layout is kept and the others run: the call fails with data {reason, surface_ids, ids}, where surface_ids names the terminals that did not start and ids holds the assigned ids; they stay in the layout without a session, and their command and prompt are not typed. A failure without surface_ids changed nothing and leaves no terminal running. A missing id returns not_found, as does a close_detached_pane for a pane already placed. Other model refusals include zoomed, pane_limit, tab_limit, surface_limit, ids_exhausted, invalid, and detached. Ops that would remove a tab another connection holds with layout.hold_unsaved fail conflict with data {reason: unsaved, tab_ids, files}, and nothing changes.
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

---Remove the records of ended sessions that no surface of the layout, no undo hold and no pending launch names, and with live, also stop the live sessions this host started that nothing holds. Only the Paneflow window, or a Paneflow worker connection attached with layout.attach, may call it; the window calls it after it restores, and the worker runs the host requests. Fails with -32070 and data {reason}: principal_refused for any other caller, not_attached for a worker connection that is not attached, or host_unreachable.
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
---@field source_session string The calling pane's session (PANEFLOW_SESSION_ID)
---@field submit? boolean
---@field text string Text to relay, prefixed with a provenance line

---@class paneflow.pane.write.result
---@field bytes? integer
---@field message? string
---@field request? string
---@field status string
---@field submit_mode? string
---@field submitted? boolean

---Relay a message from one agent's pane into another's, once a human allows the pair.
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
---@field kinds ("input"|"pick")[] The prompt kinds this client can show

---@class paneflow.prompt.follow.result
---@field kinds ("input"|"pick")[]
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
---@field token? string The requested frame's token; required for an agent's prompt

---@class paneflow.prompt.reply.result
---@field id integer
---@field reason "answered"|"cancelled"|"timeout"|"no_client"|"failed"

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
---@field kind "input"|"pick" input asks for a line of text, pick for a choice among items
---@field multiple? boolean Let the user tick several items; the answer is the list of ids
---@field origin? table Who asks, shown under the title
---@field placeholder? string
---@field timeout? number Seconds before the prompt ends with timeout: 300 by default, at most 3600
---@field title string
---@field value? string Text the field starts with
---@field wait_ms? integer Milliseconds to wait for the answer before returning pending with the id, 0 by default, at most 25000

---@class paneflow.prompt.request.result
---@field answer? string|string[]|table
---@field detail? string
---@field id? integer
---@field status "answered"|"pending"|"cancelled"|"timeout"|"no_client"|"unsupported"|"busy"|"rate_limited"|"failed"

---Ask the user through every attached client that can show the prompt; the first answer wins. Returns {status: answered, answer} within wait_ms, {status: pending, id} when wait_ms passes first, or the reason it ended: cancelled, timeout, no_client, unsupported, busy, rate_limited (an agent asking more than 3 times in a burst or more than once a second after it) or failed with a detail.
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
---@field detail? string
---@field id? integer
---@field status "answered"|"pending"|"cancelled"|"timeout"|"no_client"|"unsupported"|"busy"|"rate_limited"|"failed"

---Keep waiting on a pending prompt by id, with the same outcomes as prompt.request. A pane waits only on a prompt it asked itself; any other id reads as unknown.
---@param params paneflow.prompt.wait.params
---@return paneflow.prompt.wait.result? result
---@return string? message
---@return integer? code
paneflow.prompt.wait = function(params) end

---@class paneflow.server
paneflow.server = {}

---@class paneflow.server.pairing
paneflow.server.pairing = {}

---@class paneflow.server.pairing.confirm.params
---@field device_id string

---@class paneflow.server.pairing.confirm.result
---@field device_id string

---Approve the waiting device and close the pairing link.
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
---@field name string

---@class paneflow.server.pairing.open.result
---@field link string

---Replace the local server's five-minute pairing link and discard any pending request.
---@param params paneflow.server.pairing.open.params
---@return paneflow.server.pairing.open.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.open = function(params) end

---@class paneflow.server.pairing.reject.params
---@field device_id string

---@class paneflow.server.pairing.reject.result
---@field device_id string

---Reject the waiting device and close the pairing link.
---@param params paneflow.server.pairing.reject.params
---@return paneflow.server.pairing.reject.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.reject = function(params) end

---@class paneflow.server.pairing.remove.params
---@field device_id string

---@class paneflow.server.pairing.remove.result
---@field device_id string

---Revoke a paired device and disconnect its sessions.
---@param params paneflow.server.pairing.remove.params
---@return paneflow.server.pairing.remove.result? result
---@return string? message
---@return integer? code
paneflow.server.pairing.remove = function(params) end

---@class paneflow.server.status.params

---@class paneflow.server.status.result
---@field api_min_revision integer
---@field api_revision integer
---@field build_id string
---@field counters any
---@field endpoint string
---@field pairing? table
---@field pid integer
---@field uptime_ms integer
---@field version string

---Report the running server's identity, supported API revisions, endpoint, uptime, and work counters.
---@param params paneflow.server.status.params?
---@return paneflow.server.status.result? result
---@return string? message
---@return integer? code
paneflow.server.status = function(params) end

---@class paneflow.surface
paneflow.surface = {}

---@class paneflow.surface.event.params
---@field attachment? table
---@field event table
---@field surface_id integer
---@field workspace_id integer

---@class paneflow.surface.event.result
---@field sent boolean

---Send mouse, wheel, paste, or focus input using the terminal's active modes.
---@param params paneflow.surface.event.params
---@return paneflow.surface.event.result? result
---@return string? message
---@return integer? code
paneflow.surface.event = function(params) end

---@class paneflow.surface.focus.params
---@field surface_id integer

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
---@field scope? "workspace"|"all" "all" reads beyond the calling pane's workspace when orchestration is open for it
---@field scope_session? string List the workspace that holds this session
---@field workspace_id? integer List this workspace instead of the shown one

---@class paneflow.surface.list.result
---@field pane_count integer
---@field scope_workspace_id? integer
---@field surfaces table[]
---@field workspace integer

---List the surfaces of the shown workspace, or of one workspace, with their identity.
---@param params paneflow.surface.list.params?
---@return paneflow.surface.list.result? result
---@return string? message
---@return integer? code
paneflow.surface.list = function(params) end

---@class paneflow.surface.own.params
---@field generation? integer
---@field mode? string
---@field preferred_size? table
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.surface.own.result

---Take a terminal or request it when its owner leaves. Use workspace_id and surface_id, a session, or a surface.list alias. A preferred_size with cols, rows, and cell applies once the caller owns the terminal: at once for a take or for a request while nobody owns it, at handoff for any other request.
---@param params paneflow.surface.own.params?
---@return paneflow.surface.own.result? result
---@return string? message
---@return integer? code
paneflow.surface.own = function(params) end

---@class paneflow.surface.read.params
---@field fenced? boolean Wrap the text in an untrusted-output fence; the ai_injection_fence setting decides when absent
---@field lines? integer Trailing lines to return, clamped to 1..4000
---@field name? string Pick the surface by its unique name instead of its id
---@field offset? integer Lines to skip back from the end of the buffer
---@field scope? "workspace"|"all" "all" reads beyond the calling pane's workspace when orchestration is open for it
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
---@field fenced? boolean Add a text field holding every match in one untrusted-output fence; the ai_injection_fence setting decides when absent
---@field max_matches? integer Matches to return, clamped to 1..1000
---@field name? string
---@field pattern string Substring or pattern to find, at most 512 bytes
---@field scope? "workspace"|"all" "all" reads beyond the calling pane's workspace when orchestration is open for it
---@field scope_session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.surface.search.result
---@field matches table[]
---@field text? string
---@field truncated boolean

---Find the scrollback lines of a surface that contain a pattern.
---@param params paneflow.surface.search.params
---@return paneflow.surface.search.result? result
---@return string? message
---@return integer? code
paneflow.surface.search = function(params) end

---@class paneflow.surface.send_keystroke.params
---@field keystroke? string Dash-separated key such as escape, ctrl-c or alt-f; required, and never one that submits a line
---@field scope? "workspace"|"all"
---@field scope_session? string
---@field surface_id? integer

---@class paneflow.surface.send_keystroke.result
---@field sent boolean

---Send a named key such as escape or ctrl-c to a surface.
---@param params paneflow.surface.send_keystroke.params?
---@return paneflow.surface.send_keystroke.result? result
---@return string? message
---@return integer? code
paneflow.surface.send_keystroke = function(params) end

---@class paneflow.surface.send_text.params
---@field force? boolean Write even when the agent waits for a decision; the write is logged
---@field paste? boolean Force or refuse bracketed paste; decided from the target when absent
---@field scope? "workspace"|"all"
---@field scope_session? string The calling pane's session; writes stay in its workspace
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
---@field label? string
---@field managed_worktree? table
---@field name? string Alias of label
---@field profile? "normal"|"agent"|"cached"
---@field prompt? string
---@field surface_id? integer Split the pane holding this surface; the shown tab's first pane when absent
---@field worktree? table Create or reuse a Paneflow worktree for the new pane, which then starts in it; exclusive with managed_worktree

---@class paneflow.surface.split.result
---@field direction string
---@field new_tab boolean
---@field notices? string[]
---@field panes integer
---@field split boolean
---@field surface_id integer
---@field tab_id integer

---Split the pane holding a surface and start a terminal in the new pane.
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

---@class paneflow.system
paneflow.system = {}

---@class paneflow.system.capabilities.params

---@class paneflow.system.capabilities.result
---@field methods string[]
---@field orchestration boolean
---@field scripting boolean

---List the methods this endpoint serves and whether its gates are open.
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
---@field gate string
---@field gate_note? string
---@field in_capabilities boolean
---@field methods table[]
---@field name string
---@field owner string
---@field params any
---@field reply string
---@field result any
---@field stream boolean
---@field summary string

---Describe every method, or one: owner, gate, params and result schemas, examples.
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
---@field principal string
---@field reason? string
---@field session? string
---@field workspace? string

---Say how the answering process identifies the caller: window, worker, pane, external or unverified.
---@param params paneflow.system.whoami.params?
---@return paneflow.system.whoami.result? result
---@return string? message
---@return integer? code
paneflow.system.whoami = function(params) end

---@class paneflow.terminal
paneflow.terminal = {}

---@class paneflow.terminal.resize.params
---@field cell? table
---@field cols integer
---@field generation? integer
---@field rows integer
---@field session? string
---@field surface_id? integer
---@field workspace_id? integer

---@class paneflow.terminal.resize.result

---Set the size this client wants for an attached terminal. It applies now when this client owns the terminal or nobody does, otherwise when this client becomes the owner. Use workspace_id and surface_id, a session, or a surface.list alias. The reply names the current owner, when there is one.
---@param params paneflow.terminal.resize.params
---@return paneflow.terminal.resize.result? result
---@return string? message
---@return integer? code
paneflow.terminal.resize = function(params) end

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
---@field event_scope "workspace"|"all"
---@field workspace_ids? integer[]

---Send this client the structural events of one workspace until it closes, including visible view and detached inventory changes, and workspaces_changed. Attachments survive a resumed connection.
---@param params paneflow.workspace.attach.params
---@return paneflow.workspace.attach.result? result
---@return string? message
---@return integer? code
paneflow.workspace.attach = function(params) end

---@class paneflow.workspace.attach_all.params
---@field event_scope? "workspace"|"all" workspace sends the structural events of every workspace; all also sends every surface's events

---@class paneflow.workspace.attach_all.result
---@field event_scope "workspace"|"all"
---@field workspace_ids? integer[]

---Send this client the structural events of every workspace, and with event_scope all also every surface's events, until it closes.
---@param params paneflow.workspace.attach_all.params?
---@return paneflow.workspace.attach_all.result? result
---@return string? message
---@return integer? code
paneflow.workspace.attach_all = function(params) end

---@class paneflow.workspace.close.params
---@field index integer Zero-based workspace index

---@class paneflow.workspace.close.result
---@field closed integer

---Close the workspace at an index; the last workspace cannot be closed. Fails conflict with data {reason: unsaved, tab_ids, files} when a Paneflow window holds unsaved files in one of its tabs, and nothing closes.
---@param params paneflow.workspace.close.params
---@return paneflow.workspace.close.result? result
---@return string? message
---@return integer? code
paneflow.workspace.close = function(params) end

---@class paneflow.workspace.create.params
---@field cwd? string Directory of the first pane; it must exist
---@field layout? table
---@field name? string Workspace title
---@field space? string Space by name or id; the active space when absent

---@class paneflow.workspace.create.result
---@field index integer
---@field panes integer
---@field title string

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

---@class paneflow.workspace.detached.params
---@field workspace_id integer The workspace's stable id, as workspace.list gives it

---@class paneflow.workspace.detached.result
---@field panes table[]
---@field revision integer
---@field workspace_id integer

---Return the workspace's detached panes and their surfaces. Detached panes run without a placement and have no bootstrap data tickets. An unknown workspace returns not_found.
---@param params paneflow.workspace.detached.params
---@return paneflow.workspace.detached.result? result
---@return string? message
---@return integer? code
paneflow.workspace.detached = function(params) end

---@class paneflow.workspace.list.params

---@class paneflow.workspace.list.result
---@field workspaces table[]

---List every workspace with its stable id, the revision of its view, its title, directory, pane count and space.
---@param params paneflow.workspace.list.params?
---@return paneflow.workspace.list.result? result
---@return string? message
---@return integer? code
paneflow.workspace.list = function(params) end

---@class paneflow.workspace.restore_layout.params
---@field layout table Holds between 1 and 32 panes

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
---@field index integer Zero-based workspace index

---@class paneflow.workspace.select.result
---@field selected integer

---Show the workspace at an index.
---@param params paneflow.workspace.select.params
---@return paneflow.workspace.select.result? result
---@return string? message
---@return integer? code
paneflow.workspace.select = function(params) end

---@class paneflow.workspace.up.params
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

---Return one workspace's view: its tabs, split trees, panes and surfaces with their ids, and the revision workspace_view_changed announces. Fails not_found for an unknown workspace.
---@param params paneflow.workspace.view.params
---@return paneflow.workspace.view.result? result
---@return string? message
---@return integer? code
paneflow.workspace.view = function(params) end
