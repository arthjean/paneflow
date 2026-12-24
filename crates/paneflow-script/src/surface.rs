use mlua::{Function, Lua, MultiValue, Table, Value as LuaValue};

use crate::api::invoke;
use crate::error::located;
use crate::options::nil_and;
use crate::runtime::shared;

struct Wanted {
    id: Option<u64>,
    type_name: Option<String>,
    workspace_id: Option<u64>,
}

fn wanted(lua: &Lua, id: Option<u64>, opts: Option<Table>) -> mlua::Result<Wanted> {
    let mut wanted = Wanted {
        id,
        type_name: None,
        workspace_id: None,
    };
    let Some(opts) = opts else {
        return Ok(wanted);
    };
    for pair in opts.pairs::<String, LuaValue>() {
        match pair? {
            (name, LuaValue::String(value)) if name == "type" => {
                wanted.type_name = Some(value.to_string_lossy());
            }
            (name, LuaValue::Integer(value)) if name == "workspace_id" => {
                wanted.workspace_id = u64::try_from(value).ok();
            }
            (name, value) => {
                return Err(located(
                    lua,
                    format!(
                        "paneflow.surface: {name} cannot be a {}; the options are type (a string) and workspace_id (an integer)",
                        value.type_name()
                    ),
                ));
            }
        }
    }
    Ok(wanted)
}

async fn open(
    lua: Lua,
    methods: Table,
    (id, opts): (Option<u64>, Option<Table>),
) -> mlua::Result<MultiValue> {
    let wanted = wanted(&lua, id, opts)?;
    let context = {
        let shared = shared(&lua)?;
        crate::config::current_ids(&shared).unwrap_or_else(|| shared.context.borrow().clone())
    };
    let Some(id) = wanted.id.or(context.surface_id) else {
        return nil_and(&lua, "paneflow.surface: no surface id was given");
    };
    let params = lua.create_table()?;
    params.set("surface_id", id)?;
    let answer = invoke(
        lua.clone(),
        "surface.describe".into(),
        LuaValue::Table(params),
    )
    .await?;
    let Some(LuaValue::Table(described)) = answer.front() else {
        return Ok(answer);
    };
    let described: Table = described.get("surface")?;
    let type_name: String = described.get("type")?;
    let workspace_id: u64 = described.get("workspace_id")?;
    if let Some(asked) = wanted.type_name
        && asked != type_name
    {
        return nil_and(
            &lua,
            format!("surface {id} is of type {type_name}, not {asked}"),
        );
    }
    if let Some(asked) = wanted.workspace_id
        && asked != workspace_id
    {
        return nil_and(
            &lua,
            format!("surface {id} is in workspace {workspace_id}, not {asked}"),
        );
    }
    let handle = lua.create_table()?;
    handle.set("id", id)?;
    handle.set("workspace_id", workspace_id)?;
    handle.set("type", type_name)?;
    handle.set("session", described.get::<Option<String>>("session")?)?;
    handle.set_metatable(Some(methods))?;
    Ok(MultiValue::from_iter([LuaValue::Table(handle)]))
}

async fn call(
    lua: Lua,
    (handle, method, args): (Table, String, Option<Table>),
) -> mlua::Result<MultiValue> {
    let params = lua.create_table()?;
    params.set("surface_id", handle.get::<u64>("id")?)?;
    params.set("method", method)?;
    params.set("args", args)?;
    invoke(lua, "surface.call".into(), LuaValue::Table(params)).await
}

async fn event(lua: Lua, (handle, event): (Table, Table)) -> mlua::Result<MultiValue> {
    let params = lua.create_table()?;
    params.set("workspace_id", handle.get::<u64>("workspace_id")?)?;
    params.set("surface_id", handle.get::<u64>("id")?)?;
    params.set("event", event)?;
    invoke(lua, "surface.event".into(), LuaValue::Table(params)).await
}

fn close_options(lua: &Lua, opts: Option<Table>) -> mlua::Result<Option<i64>> {
    let mut undoable_for_secs = None;
    for pair in opts.iter().flat_map(Table::pairs::<String, LuaValue>) {
        match pair? {
            (name, LuaValue::Integer(secs)) if name == "undoable_for_secs" => {
                undoable_for_secs = Some(secs);
            }
            (name, value) => {
                return Err(located(
                    lua,
                    format!(
                        "surface:close: {name} cannot be a {}; the option is undoable_for_secs (an integer)",
                        value.type_name()
                    ),
                ));
            }
        }
    }
    Ok(undoable_for_secs)
}

async fn close(lua: Lua, (handle, opts): (Table, Option<Table>)) -> mlua::Result<MultiValue> {
    let undoable_for_secs = close_options(&lua, opts)?;
    let op = lua.create_table()?;
    op.set("op", "close_surface")?;
    op.set("surface", handle.get::<u64>("id")?)?;
    op.set("undoable_for_secs", undoable_for_secs)?;
    let params = lua.create_table()?;
    params.set("op", op)?;
    let answer = invoke(lua, "layout.apply".into(), LuaValue::Table(params)).await?;
    Ok(match answer.front() {
        Some(LuaValue::Nil) | None => answer,
        Some(_) => MultiValue::from_iter([LuaValue::Boolean(true)]),
    })
}

pub(crate) fn install(lua: &Lua, paneflow: &Table, guard: &Function) -> mlua::Result<()> {
    let guarded = |name: &str, function: Function| crate::guard::guarded(guard, name, function);
    let methods = lua.create_table()?;
    methods.set(
        "call",
        guarded("surface:call", lua.create_async_function(call)?)?,
    )?;
    methods.set(
        "event",
        guarded("surface:event", lua.create_async_function(event)?)?,
    )?;
    methods.set(
        "close",
        guarded("surface:close", lua.create_async_function(close)?)?,
    )?;
    let of_handle = lua.create_table()?;
    of_handle.set("__index", methods)?;
    let open = guarded(
        "paneflow.surface",
        lua.create_async_function(move |lua, args| open(lua, of_handle.clone(), args))?,
    )?;
    let callable: Function = lua
        .load("local open = ... return function(_, ...) return open(...) end")
        .call(open)?;
    let of_namespace = lua.create_table()?;
    of_namespace.set("__call", callable)?;
    let namespace = lua.create_table()?;
    namespace.set_metatable(Some(of_namespace))?;
    paneflow.set("surface", namespace)
}
