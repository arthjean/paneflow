use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use mlua::{Function, Lua, Table, Value as LuaValue};
use paneflow_api::methods::config::Severity;
use serde_json::Value;

use crate::config::{at_load, loaded_error, source_of};
use crate::runtime::shared;

const WHAT: &str = "paneflow.plugin";

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub settings: Option<Value>,
    pub enabled: bool,
    pub auto_update: bool,
    pub source: String,
    pub lua_source: Option<PathBuf>,
    pub invoke_actions: BTreeSet<String>,
    pub invoke_creator_actions: BTreeSet<String>,
    pub invoke_creator_methods: BTreeSet<String>,
    pub subscribe_renames: bool,
    pub describe_own_surface: bool,
}

fn name_is_valid(name: &str) -> bool {
    let edge = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = name.as_bytes();
    if bytes.len() > 64
        || !bytes.first().copied().is_some_and(edge)
        || !bytes.last().copied().is_some_and(edge)
        || !bytes
            .iter()
            .copied()
            .all(|byte| edge(byte) || b".-_".contains(&byte))
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name);
    !matches!(stem, "con" | "aux" | "nul" | "prn")
        && !["com", "lpt"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
        })
}

fn string(value: LuaValue, member: &str) -> Result<String, String> {
    let LuaValue::String(value) = value else {
        return Err(format!("{member} must be a string"));
    };
    let value = value
        .to_str()
        .map_err(|_| format!("{member} must be UTF-8"))?;
    if value.contains('\0') {
        return Err(format!("{member} contains a NUL byte"));
    }
    Ok(value.to_string())
}

fn table(value: LuaValue, member: &str) -> Result<Table, String> {
    match value {
        LuaValue::Table(value) => Ok(value),
        _ => Err(format!("{member} must be a table")),
    }
}

fn read(table: &Table, member: &str) -> Result<LuaValue, String> {
    table
        .raw_get(member)
        .map_err(|_| format!("{member} cannot be read"))
}

fn enabled(spec: &Table) -> Result<bool, String> {
    match read(spec, "enabled")? {
        LuaValue::Nil => Ok(true),
        LuaValue::Boolean(value) => Ok(value),
        _ => Err("enabled must be a boolean".into()),
    }
}

fn parse(lua: &Lua, value: LuaValue, source: String) -> Result<Declaration, String> {
    let spec = table(value, "the plugin declaration")?;
    for entry in spec.clone().pairs::<LuaValue, LuaValue>() {
        let (key, _) = entry.map_err(|error| error.to_string())?;
        let key = string(key, "a plugin member name")?;
        if !matches!(
            key.as_str(),
            "name"
                | "command"
                | "module"
                | "env"
                | "settings"
                | "enabled"
                | "auto_update"
                | "invoke_actions"
                | "invoke_creator_actions"
                | "invoke_creator_methods"
                | "subscribe_events"
                | "describe_own_surface"
        ) {
            return Err(format!("unknown member {key:?}"));
        }
    }
    let auto_update = match read(&spec, "auto_update")? {
        LuaValue::Nil => false,
        LuaValue::Boolean(value) => value,
        _ => return Err("auto_update must be a boolean".into()),
    };
    if let module @ LuaValue::String(_) = read(&spec, "module")? {
        return lua_module(lua, &spec, string(module, "module")?, source);
    }
    if read(&spec, "module")? != LuaValue::Nil {
        return Err("module must be a string".into());
    }
    for member in [
        "invoke_actions",
        "invoke_creator_actions",
        "invoke_creator_methods",
        "subscribe_events",
        "describe_own_surface",
    ] {
        if read(&spec, member)? != LuaValue::Nil {
            return Err(format!("{member} applies only to Lua modules"));
        }
    }
    let name = string(read(&spec, "name")?, "name")?;
    if !name_is_valid(&name) {
        return Err(format!("{name:?} cannot name a plugin"));
    }
    let command = table(read(&spec, "command")?, "command")?;
    let length = command.raw_len();
    if length == 0 || command.clone().pairs::<LuaValue, LuaValue>().count() != length {
        return Err("command must be a nonempty list of strings".into());
    }
    let mut command = command
        .sequence_values::<LuaValue>()
        .map(|value| {
            value
                .map_err(|error| error.to_string())
                .and_then(|value| string(value, "a command item"))
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter();
    let program = PathBuf::from(command.next().ok_or("command needs a program")?);
    if !program.is_absolute() {
        return Err(format!(
            "the program {} must be an absolute path",
            program.display()
        ));
    }
    if !program.is_file() {
        return Err(format!(
            "the program {} is not a regular file",
            program.display()
        ));
    }
    let mut env = BTreeMap::new();
    let entries = read(&spec, "env")?;
    if !matches!(entries, LuaValue::Nil) {
        for entry in table(entries, "env")?.pairs::<LuaValue, LuaValue>() {
            let (key, value) = entry.map_err(|error| error.to_string())?;
            let key = string(key, "an environment variable name")?;
            if key.is_empty() || key.contains('=') {
                return Err("env has an invalid variable name".into());
            }
            env.insert(key, string(value, "an environment variable value")?);
        }
    }
    let settings = match read(&spec, "settings")? {
        LuaValue::Nil => None,
        value @ LuaValue::Table(_) => Some(crate::json::to_json(lua, &value)?),
        _ => return Err("settings must be a table".into()),
    };
    Ok(Declaration {
        name,
        program,
        args: command.collect(),
        env,
        settings,
        enabled: enabled(&spec)?,
        auto_update,
        source,
        lua_source: None,
        invoke_actions: BTreeSet::new(),
        invoke_creator_actions: BTreeSet::new(),
        invoke_creator_methods: BTreeSet::new(),
        subscribe_renames: false,
        describe_own_surface: false,
    })
}

fn lua_module(
    lua: &Lua,
    spec: &Table,
    module: String,
    source: String,
) -> Result<Declaration, String> {
    if read(spec, "command")? != LuaValue::Nil || read(spec, "env")? != LuaValue::Nil {
        return Err("a Lua module cannot also specify a command or environment".into());
    }
    let shared = shared(lua).map_err(|error| error.to_string())?;
    let root = shared.config_root.as_ref().ok_or("no configuration root")?;
    let raw = PathBuf::from(&module);
    let relative = if raw.extension().is_some_and(|ext| ext == "lua") || raw.is_absolute() {
        raw
    } else {
        let mut path = PathBuf::new();
        for part in module.split('.') {
            if part.is_empty()
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
            {
                return Err("invalid Lua module name".into());
            }
            path.push(part);
        }
        path.set_extension("lua");
        path
    };
    let file = [root.join("lua").join(&relative), root.join(&relative)]
        .into_iter()
        .find(|file| file.is_file())
        .ok_or("the Lua module file was not found")?;
    let name = match read(spec, "name")? {
        LuaValue::Nil => file
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or("name is required")?
            .to_string(),
        value => string(value, "name")?,
    };
    let settings = match read(spec, "settings")? {
        LuaValue::Nil => None,
        value @ LuaValue::Table(_) => Some(crate::json::to_json(lua, &value)?),
        _ => return Err("settings must be a table".into()),
    };
    let mut declaration = lua_declaration(name, root, &file, settings, enabled(spec)?, source)?;
    declaration.invoke_actions = member_names(spec, "invoke_actions", "action")?;
    declaration.invoke_creator_actions = member_names(spec, "invoke_creator_actions", "action")?;
    declaration.invoke_creator_methods = member_names(spec, "invoke_creator_methods", "method")?;
    let events = member_names(spec, "subscribe_events", "event")?;
    if events.iter().any(|name| name != "surface.renamed") {
        return Err(
            "subscribe_events only allows surface.renamed of the module's own surfaces".into(),
        );
    }
    declaration.subscribe_renames = events.contains("surface.renamed");
    declaration.describe_own_surface = match read(spec, "describe_own_surface")? {
        LuaValue::Nil => false,
        LuaValue::Boolean(value) => value,
        _ => return Err("describe_own_surface must be a boolean".into()),
    };
    for name in &declaration.invoke_creator_actions {
        if !qualified(name) {
            return Err(format!(
                "creator action {name:?} must have the form creator.action"
            ));
        }
        if declaration.invoke_actions.contains(name) {
            return Err(format!(
                "action {name:?} cannot be granted as both a configuration and a creator action"
            ));
        }
    }
    for name in &declaration.invoke_creator_methods {
        if !qualified(name) {
            return Err(format!(
                "creator method {name:?} must have the form creator.method"
            ));
        }
        if declaration.invoke_actions.contains(name)
            || declaration.invoke_creator_actions.contains(name)
        {
            return Err(format!(
                "{name:?} cannot be granted as both a method and an action"
            ));
        }
    }
    Ok(declaration)
}

fn qualified(name: &str) -> bool {
    name.split_once('.')
        .is_some_and(|(creator, name)| !creator.trim().is_empty() && !name.trim().is_empty())
}

fn member_names(spec: &Table, member: &str, kind: &str) -> Result<BTreeSet<String>, String> {
    let allowed = read(spec, member)?;
    if allowed == LuaValue::Nil {
        return Ok(BTreeSet::new());
    }
    let allowed = table(allowed, member)?;
    if allowed.clone().pairs::<LuaValue, LuaValue>().count() != allowed.raw_len() {
        return Err(format!("{member} must be a list of {kind} names"));
    }
    let item = format!("an {kind} name");
    allowed
        .sequence_values::<LuaValue>()
        .map(|value| {
            let name = string(value.map_err(|error| error.to_string())?, &item)?;
            if name.trim().is_empty() {
                return Err(format!("{member} cannot contain an empty name"));
            }
            Ok(name)
        })
        .collect()
}

fn lua_declaration(
    name: String,
    root: &std::path::Path,
    file: &std::path::Path,
    settings: Option<Value>,
    enabled: bool,
    source: String,
) -> Result<Declaration, String> {
    if !name_is_valid(&name) {
        return Err(format!("{name:?} cannot name a plugin"));
    }
    let validated =
        crate::lua_plugin::validated_source(root, file).map_err(|error| error.to_string())?;
    let root = validated.0.to_str().ok_or("the Lua root must be UTF-8")?;
    let file = validated.1.to_str().ok_or("the Lua path must be UTF-8")?;
    Ok(Declaration {
        name,
        program: std::env::current_exe().map_err(|error| error.to_string())?,
        args: [
            "__internal",
            crate::lua_plugin::COMMAND,
            "--root",
            root,
            "--file",
            file,
        ]
        .map(str::to_string)
        .to_vec(),
        env: BTreeMap::new(),
        settings,
        enabled,
        auto_update: false,
        source,
        lua_source: Some(validated.1),
        invoke_actions: BTreeSet::new(),
        invoke_creator_actions: BTreeSet::new(),
        invoke_creator_methods: BTreeSet::new(),
        subscribe_renames: false,
        describe_own_surface: false,
    })
}

pub(crate) fn install(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    let plugin =
        lua.create_function(|lua, (_table, value): (Table, LuaValue)| declare(lua, value))?;
    paneflow.set("plugin", callable(lua, plugin)?)?;
    let surface_type =
        lua.create_function(|lua, (_table, spec): (Table, Table)| inline_surface(lua, spec))?;
    paneflow.set("surface_type", callable(lua, surface_type)?)?;
    if shared(lua)?.serving {
        crate::lua_plugin::install_tui(
            lua,
            paneflow,
            std::rc::Rc::new(std::cell::Cell::new(true)),
        )?;
    }
    Ok(())
}

pub(crate) fn callable(lua: &Lua, call: Function) -> mlua::Result<Table> {
    let metatable = lua.create_table()?;
    metatable.set("__call", call)?;
    let table = lua.create_table()?;
    table.set_metatable(Some(metatable))?;
    Ok(table)
}

fn inline_surface(lua: &Lua, spec: Table) -> mlua::Result<bool> {
    let shared = shared(lua)?;
    if !shared.serving || !at_load(&shared) {
        return Err(loaded_error(lua, "paneflow.surface_type"));
    }
    let _: String = spec.raw_get("name")?;
    let root = shared
        .config_root
        .as_ref()
        .ok_or_else(|| mlua::Error::runtime("no configuration root"))?;
    let file = paneflow_home::init_lua_to_load(root).map_err(mlua::Error::runtime)?;
    let mut plugins = shared.plugins.borrow_mut();
    if !plugins
        .iter()
        .any(|declaration| declaration.name == "lua-init")
    {
        let entry = lua_declaration("lua-init".into(), root, &file, None, true, source_of(lua))
            .map_err(mlua::Error::runtime)?;
        plugins.push(entry);
    }
    Ok(true)
}

pub(crate) fn install_restart(
    lua: &Lua,
    paneflow: &Table,
    guard: &mlua::Function,
) -> mlua::Result<()> {
    let table: Table = paneflow.get("plugin")?;
    let restart = lua.create_async_function(|lua, name: String| async move {
        let args = lua.create_table()?;
        args.set("name", name)?;
        crate::api::invoke(lua, "server.plugin_restart".into(), LuaValue::Table(args)).await
    })?;
    table.set(
        "restart",
        crate::guard::guarded(guard, "paneflow.plugin.restart", restart)?,
    )
}

fn declare(lua: &Lua, value: LuaValue) -> mlua::Result<LuaValue> {
    let shared = shared(lua)?;
    if !shared.serving || !at_load(&shared) {
        return Err(loaded_error(lua, WHAT));
    }
    let source = source_of(lua);
    let result = parse(lua, value, source.clone()).and_then(|declaration| {
        let mut plugins = shared.plugins.borrow_mut();
        if let Some(first) = plugins.iter().find(|other| other.name == declaration.name) {
            return Err(format!(
                "{} is already declared at {}",
                declaration.name, first.source
            ));
        }
        plugins.push(declaration);
        Ok(())
    });
    Ok(match result {
        Ok(()) => LuaValue::Boolean(true),
        Err(error) => {
            shared
                .config
                .report(Severity::Warning, &source, format!("{WHAT}: {error}"));
            LuaValue::Nil
        }
    })
}
