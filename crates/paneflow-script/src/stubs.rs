mod library;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Value;

pub const LUA_KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in",
    "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let starts = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_');
    starts && chars.all(|c| c.is_ascii_alphanumeric() || c == '_') && !LUA_KEYWORDS.contains(&name)
}

fn quoted(name: &str) -> String {
    serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""))
}

fn member(base: &str, name: &str) -> String {
    if is_identifier(name) {
        format!("{base}.{name}")
    } else {
        format!("{base}[{}]", quoted(name))
    }
}

fn field_name(name: &str) -> String {
    if is_identifier(name) {
        name.to_string()
    } else {
        format!("[{}]", quoted(name))
    }
}

const SAID_TO_DIRECT_CLIENTS_AND_IN_LUA: &[(&str, &str)] = &[
    (
        "without ref, a terminal's connection-local alias from surface.list",
        "without ref, it must be a terminal",
    ),
    ("or a surface.list alias", "or surface_id alone"),
];

const ONLY_IN_LUA: &[(&str, &str)] = &[
    (
        "surface_type.list",
        "A Lua plugin module cannot read this list: there it returns nil, a message and a code.",
    ),
    (
        "surface.list",
        "Each surface_id is the number the layout gives it. In init.lua and in client scripts, sessions the layout does not hold are left out; agent.snapshot still lists them. paneflow do keeps them, without a surface_id, and can call session.list.",
    ),
];

fn in_lua(text: &str) -> String {
    SAID_TO_DIRECT_CLIENTS_AND_IN_LUA
        .iter()
        .fold(one_line(text), |text, (direct, lua)| {
            text.replace(direct, lua)
        })
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn resolve<'a>(root: &'a Value, schema: &'a Value) -> &'a Value {
    schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|reference| reference.strip_prefix('#'))
        .and_then(|pointer| root.pointer(pointer))
        .map_or(schema, |target| resolve(root, target))
}

struct Shape {
    lua: String,
    nullable: bool,
}

fn shape(root: &Value, schema: &Value, depth: usize) -> Shape {
    let schema = resolve(root, schema);
    if depth > 8 {
        return Shape {
            lua: "any".into(),
            nullable: false,
        };
    }
    if let Some(forms) = schema
        .get("anyOf")
        .or_else(|| schema.get("oneOf"))
        .and_then(Value::as_array)
    {
        let mut nullable = false;
        let mut kinds = Vec::new();
        for form in forms {
            let form = resolve(root, form);
            if form.get("type").and_then(Value::as_str) == Some("null") {
                nullable = true;
                continue;
            }
            let inner = shape(root, form, depth + 1);
            nullable |= inner.nullable;
            if !kinds.contains(&inner.lua) {
                kinds.push(inner.lua);
            }
        }
        return Shape {
            lua: if kinds.is_empty() {
                "any".into()
            } else {
                kinds.join("|")
            },
            nullable,
        };
    }
    if let Some(value) = schema.get("const") {
        return Shape {
            lua: match value {
                Value::String(text) => quoted(text),
                other => other.to_string(),
            },
            nullable: false,
        };
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        let literals: Vec<String> = values
            .iter()
            .map(|value| match value {
                Value::String(text) => quoted(text),
                other => other.to_string(),
            })
            .collect();
        return Shape {
            lua: literals.join("|"),
            nullable: false,
        };
    }
    let names: Vec<&str> = match schema.get("type") {
        Some(Value::String(name)) => vec![name.as_str()],
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let nullable = names.contains(&"null");
    let kinds: Vec<String> = names
        .into_iter()
        .filter(|name| *name != "null")
        .map(|name| match name {
            "integer" => "integer".to_string(),
            "number" => "number".to_string(),
            "string" => "string".to_string(),
            "boolean" => "boolean".to_string(),
            "array" => {
                let item = schema
                    .get("items")
                    .map_or("any".to_string(), |items| shape(root, items, depth + 1).lua);
                if item.contains('|') {
                    format!("({item})[]")
                } else {
                    format!("{item}[]")
                }
            }
            "object" => match schema.get("additionalProperties") {
                Some(values) if values.is_object() => {
                    format!("table<string, {}>", shape(root, values, depth + 1).lua)
                }
                _ => "table".to_string(),
            },
            _ => "any".to_string(),
        })
        .collect();
    Shape {
        lua: if kinds.is_empty() {
            "any".into()
        } else {
            kinds.join("|")
        },
        nullable,
    }
}

struct Field {
    name: String,
    lua: String,
    optional: bool,
    about: String,
}

fn fields(schema: &Value) -> Vec<Field> {
    let object = resolve(schema, schema);
    let forms: Vec<&Value> = match object.get("anyOf").or_else(|| object.get("oneOf")) {
        Some(Value::Array(forms)) => forms.iter().map(|form| resolve(schema, form)).collect(),
        _ => vec![object],
    };
    let mut collected: BTreeMap<String, Field> = BTreeMap::new();
    for form in forms {
        let required: Vec<&str> = form
            .get("required")
            .and_then(Value::as_array)
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let Some(properties) = form.get("properties").and_then(Value::as_object) else {
            continue;
        };
        for (name, property) in properties {
            let typed = shape(schema, property, 0);
            let about = property
                .get("description")
                .or_else(|| resolve(schema, property).get("description"))
                .and_then(Value::as_str)
                .map(one_line)
                .unwrap_or_default();
            collected.entry(name.clone()).or_insert(Field {
                name: name.clone(),
                lua: typed.lua,
                optional: typed.nullable || !required.contains(&name.as_str()),
                about,
            });
        }
    }
    collected.into_values().collect()
}

fn event_fields(schema: &Value) -> Vec<Field> {
    let forms: Vec<Value> = match schema.get("oneOf").and_then(Value::as_array) {
        Some(forms) => forms
            .iter()
            .map(|form| {
                let mut form = form.clone();
                form["$defs"] = schema["$defs"].clone();
                form
            })
            .collect(),
        None => vec![schema.clone()],
    };
    let mut merged: BTreeMap<String, (Field, usize)> = BTreeMap::new();
    for field in forms.iter().flat_map(fields) {
        match merged.get_mut(&field.name) {
            None => {
                merged.insert(field.name.clone(), (field, 1));
            }
            Some((held, seen)) => {
                *seen += 1;
                held.optional |= field.optional;
                if held.about != field.about {
                    held.about.clear();
                }
                if !held.lua.split('|').any(|known| known == field.lua) {
                    held.lua = format!("{}|{}", held.lua, field.lua);
                }
            }
        }
    }
    merged
        .into_values()
        .map(|(mut field, seen)| {
            field.optional |= seen < forms.len();
            field
        })
        .collect()
}

fn write_fields(out: &mut String, fields: &[Field]) {
    for field in fields {
        let _ = writeln!(
            out,
            "---@field {}{} {}{}",
            field_name(&field.name),
            if field.optional { "?" } else { "" },
            field.lua,
            if field.about.is_empty() {
                String::new()
            } else {
                format!(" {}", in_lua(&field.about))
            }
        );
    }
}

fn heard_table(example: &Value) -> Value {
    crate::events::Delivered::parse(example).map_or(Value::Null, |event| event.heard().into())
}

fn logged_event_stubs(logged: &[Value], out: &mut String) {
    let mut overloads = String::new();
    for (name, event) in method_names(logged) {
        let class = format!("paneflow.event.{name}");
        let mut fields = event_fields(&event["payload"]);
        if !fields.iter().any(|field| field.name == "type") {
            fields.push(Field {
                name: "type".to_string(),
                lua: quoted(name),
                optional: false,
                about: String::new(),
            });
        }
        let _ = write!(
            out,
            "\n---{}\n---Example: `{}`\n---@class {class}: paneflow.event\n",
            one_line(event["description"].as_str().unwrap_or_default()),
            lua_literal(&heard_table(&event["examples"][0]))
        );
        write_fields(out, &fields);
        let _ = writeln!(
            overloads,
            "---@overload fun(event: {}, fn: fun(ctx: paneflow.ctx, ev: {class})): boolean",
            quoted(name)
        );
    }
    let _ = write!(
        out,
        "\n---Call fn(ctx, ev) for every matching event; at the top level only. A name may be a family such as terminal.*.\n---@param event string\n---@param fn fun(ctx: paneflow.ctx, ev: paneflow.event)\n---@return boolean\n{overloads}function paneflow.on(event, fn) end\n"
    );
}

fn sent_event_stubs(sent: &[Value], out: &mut String) {
    for (name, event) in method_names(sent) {
        let _ = write!(
            out,
            "\n---The payload a connected client receives; a script does not hear it. {}\n",
            one_line(event["description"].as_str().unwrap_or_default()),
        );
        for example in event["examples"].as_array().into_iter().flatten() {
            let _ = writeln!(out, "---Example: `{}`", lua_literal(example));
        }
        let _ = writeln!(out, "---@class paneflow.sent.{name}");
        write_fields(out, &event_fields(&event["payload"]));
    }
}

fn method_names(descriptions: &[Value]) -> Vec<(&str, &Value)> {
    let mut methods: Vec<(&str, &Value)> = descriptions
        .iter()
        .filter_map(|description| Some((description["name"].as_str()?, description)))
        .collect();
    methods.sort_by(|left, right| left.0.cmp(right.0));
    methods
}

const RUNTIME_STUBS: &str = r#"---@class paneflow.ctx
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
"#;

const RUNTIME_NAMESPACES: &[&str] = &[
    "json", "layout", "exec", "args", "ctx", "action", "client", "ui", "surface",
];

pub fn lua_stubs(descriptions: &[Value], logged: &[Value], sent: &[Value]) -> String {
    let mut out = String::new();
    out.push_str("---@meta paneflow\n\n");
    out.push_str("---@class paneflow\npaneflow = {}\n\n");
    out.push_str(RUNTIME_STUBS);
    out.push_str(library::STUBS);
    logged_event_stubs(logged, &mut out);
    sent_event_stubs(sent, &mut out);
    let methods = method_names(descriptions);
    let mut declared: Vec<String> = RUNTIME_NAMESPACES
        .iter()
        .chain(library::NAMESPACES)
        .map(|name| format!("paneflow.{name}"))
        .collect();
    for (name, description) in methods {
        let parts: Vec<&str> = name.split('.').collect();
        let Some((leaf, namespaces)) = parts.split_last() else {
            continue;
        };
        if namespaces.is_empty() {
            continue;
        }
        let mut base = "paneflow".to_string();
        for namespace in namespaces {
            let next = member(&base, namespace);
            if !declared.contains(&next) {
                let _ = write!(out, "\n---@class {base}.{namespace}\n{next} = {{}}\n");
                declared.push(next.clone());
            }
            base = next;
        }
        let class = format!("paneflow.{name}");
        let params = fields(&description["params"]);
        let results = fields(&description["result"]);
        let _ = write!(out, "\n---@class {class}.params\n");
        write_fields(&mut out, &params);
        let _ = write!(out, "\n---@class {class}.result\n");
        for field in &results {
            let _ = writeln!(
                out,
                "---@field {}{} {}",
                field_name(&field.name),
                if field.optional { "?" } else { "" },
                field.lua
            );
        }
        let summary = description["summary"]
            .as_str()
            .map(in_lua)
            .unwrap_or_default();
        let only_in_lua = ONLY_IN_LUA
            .iter()
            .filter(|(method, _)| *method == name)
            .map(|(_, note)| format!(" {note}"))
            .collect::<String>();
        let any_required = params.iter().any(|field| !field.optional);
        let _ = write!(out, "\n---{summary}{only_in_lua}\n");
        let _ = writeln!(
            out,
            "---@param params {class}.params{}",
            if any_required { "" } else { "?" }
        );
        let _ = writeln!(out, "---@return {class}.result? result");
        out.push_str("---@return string? message\n---@return integer? code\n");
        let target = member(&base, leaf);
        let _ = writeln!(out, "{target} = function(params) end");
    }
    out
}

fn markdown_cell(text: &str) -> String {
    one_line(text).replace('|', "\\|")
}

fn lua_literal(value: &Value) -> String {
    match value {
        Value::Null => "nil".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => quoted(text),
        Value::Array(items) => format!(
            "{{ {} }}",
            items.iter().map(lua_literal).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(fields) => {
            if fields.is_empty() {
                return "{}".to_string();
            }
            let sorted: BTreeMap<&String, &Value> = fields.iter().collect();
            format!(
                "{{ {} }}",
                sorted
                    .into_iter()
                    .map(|(key, value)| format!("{} = {}", field_name(key), lua_literal(value)))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }
}

fn markdown_events(title: &str, about: &str, events: &[Value], out: &mut String) {
    let _ = write!(out, "\n# {title}\n\n{about}\n");
    for (name, event) in method_names(events) {
        let _ = write!(
            out,
            "\n## `{name}`\n\n{}\n\n",
            one_line(event["description"].as_str().unwrap_or_default())
        );
        let fields = event_fields(&event["payload"]);
        if fields.is_empty() {
            out.push_str("No fields.\n");
        } else {
            out.push_str("| Field | Type | Description |\n|---|---|---|\n");
        }
        for field in fields {
            let _ = writeln!(
                out,
                "| `{}` | `{}{}` | {} |",
                field.name,
                markdown_cell(&field.lua),
                if field.optional { "?" } else { "" },
                markdown_cell(&field.about)
            );
        }
        let _ = write!(
            out,
            "\n```json\n{}\n```\n",
            serde_json::to_string_pretty(&event["examples"][0]).unwrap_or_default()
        );
    }
}

pub fn markdown_reference(descriptions: &[Value], logged: &[Value], sent: &[Value]) -> String {
    let mut out = String::from(
        "# Paneflow API reference\n\nGenerated from the method registry linked into `paneflow` (`paneflow api docs`). Each method is reachable from Lua as `paneflow.<namespace>.<method>{...}` and from the shell as `paneflow api call <method>`.\n",
    );
    for (name, description) in method_names(descriptions) {
        let _ = write!(out, "\n## `{name}`\n\n");
        if let Some(summary) = description["summary"].as_str() {
            let _ = writeln!(out, "{}\n", one_line(summary));
        }
        let _ = writeln!(
            out,
            "Owner: {}. Reply: {}.",
            description["owner"].as_str().unwrap_or("-"),
            description["reply"].as_str().unwrap_or("-"),
        );
        out.push_str("\n### Parameters\n\n");
        let params = fields(&description["params"]);
        if params.is_empty() {
            out.push_str("None.\n");
        } else {
            out.push_str("| Name | Type | Required | Description |\n|---|---|---|---|\n");
            for field in params {
                let _ = writeln!(
                    out,
                    "| `{}` | `{}` | {} | {} |",
                    field.name,
                    markdown_cell(&field.lua),
                    if field.optional { "no" } else { "yes" },
                    markdown_cell(&field.about)
                );
            }
        }
        out.push_str("\n### Result\n\n");
        let results = fields(&description["result"]);
        if results.is_empty() {
            out.push_str("A value with no declared fields.\n");
        } else {
            out.push_str("| Field | Type |\n|---|---|\n");
            for field in results {
                let _ = writeln!(
                    out,
                    "| `{}` | `{}{}` |",
                    field.name,
                    markdown_cell(&field.lua),
                    if field.optional { "?" } else { "" }
                );
            }
        }
        if let Some(example) = description["examples"].as_array().and_then(|e| e.first()) {
            let call = match name.split_once('.') {
                Some(_) => {
                    let parts: Vec<&str> = name.split('.').collect();
                    let mut target = "paneflow".to_string();
                    for part in parts {
                        target = member(&target, part);
                    }
                    target
                }
                None => format!("paneflow.call({})", quoted(name)),
            };
            let params = &example["params"];
            let invocation = match params {
                Value::Object(fields) if fields.is_empty() => format!("{call}()"),
                Value::Null => format!("{call}()"),
                other => format!("{call}{}", lua_literal(other)),
            };
            let _ = write!(
                out,
                "\n### Example\n\n```lua\nlocal result = {invocation}\n```\n\n```json\n{}\n```\n",
                serde_json::to_string_pretty(&example["result"]).unwrap_or_default()
            );
        }
    }
    markdown_events(
        "Logged events",
        "Lua hears them with `paneflow.on` and `paneflow.wait`, and `paneflow events` prints them. The table lists the fields of `data`; Lua finds them on the event itself.",
        logged,
        &mut out,
    );
    markdown_events(
        "Client events",
        "The server sends them on a control connection. The table lists the fields of the payload.",
        sent,
        &mut out,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keywords_and_non_identifiers_take_the_bracket_form() {
        assert!(is_identifier("surface"));
        assert!(!is_identifier("end"));
        assert!(!is_identifier("send-text"));
        assert!(!is_identifier("2fast"));
        assert_eq!(
            member("paneflow.surface", "end"),
            "paneflow.surface[\"end\"]"
        );
        assert_eq!(field_name("send-text"), "[\"send-text\"]");
    }

    #[test]
    fn an_optional_parameter_is_marked_optional() {
        let stubs = lua_stubs(
            &[json!({
                "name": "demo.end",
                "summary": "A method named with a keyword",
                "params": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "integer"},
                        "label": {"type": ["string", "null"]},
                        "end": {"type": "boolean"},
                        "mode": {"enum": ["a", "b"]}
                    },
                    "required": ["id"]
                },
                "result": {"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"]}
            })],
            &[],
            &[],
        );
        assert!(stubs.contains("---@field id integer\n"), "{stubs}");
        assert!(stubs.contains("---@field label? string\n"), "{stubs}");
        assert!(stubs.contains("---@field [\"end\"]? boolean\n"), "{stubs}");
        assert!(stubs.contains("---@field mode? \"a\"|\"b\"\n"), "{stubs}");
        assert!(
            stubs.contains("paneflow.demo[\"end\"] = function(params) end"),
            "{stubs}"
        );
        assert!(
            stubs.contains("---@param params paneflow.demo.end.params\n"),
            "{stubs}"
        );
    }
}
