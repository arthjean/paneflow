use std::cell::RefCell;

use mlua::{Function, Lua, Table, Value as LuaValue};
use paneflow_api::methods::config::Severity;
use serde_json::{Map, Value};

use crate::config::{at_load, loaded_error, source_of};
use crate::error::located;
use crate::json::to_json;
use crate::runtime::shared;

pub use paneflow_config::schema::PROGRAM_RESUME_RULES_KEY as RESUME_RULES;
pub const OPEN_HANDLERS: &str = "open.handlers";

#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredSetting {
    pub name: String,
    pub value: Value,
    pub source: String,
}

#[derive(Default)]
pub(crate) struct Settings {
    declared: RefCell<Vec<DeclaredSetting>>,
}

impl Settings {
    pub fn declared(&self) -> Vec<DeclaredSetting> {
        self.declared.borrow().clone()
    }
}

fn segments(name: &str) -> Option<Vec<&str>> {
    let rest = name.strip_prefix(RESUME_RULES)?;
    if rest.is_empty() {
        return Some(Vec::new());
    }
    let segments: Vec<&str> = rest.strip_prefix('.')?.split('.').collect();
    segments
        .iter()
        .all(|segment| !segment.is_empty())
        .then_some(segments)
}

fn nested(path: &[&str], value: Value) -> Value {
    path.iter().rev().fold(value, |value, segment| {
        Value::Object(Map::from_iter([((*segment).to_string(), value)]))
    })
}

pub fn resume_rules(declared: &[DeclaredSetting]) -> Option<Value> {
    let mut rules: Option<Value> = None;
    for setting in declared {
        let Some(path) = segments(&setting.name) else {
            continue;
        };
        let value = nested(&path, setting.value.clone());
        match &mut rules {
            Some(rules) => paneflow_config::declared::merge(rules, value),
            None => rules = Some(value),
        }
    }
    rules
}

pub fn open_handlers(declared: &[DeclaredSetting]) -> Map<String, Value> {
    let mut handlers = Map::new();
    for setting in declared {
        if setting.name == OPEN_HANDLERS {
            if let Some(values) = setting.value.as_object() {
                handlers.extend(
                    values
                        .iter()
                        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.clone())),
                );
            }
        } else if let Some(key) = setting.name.strip_prefix("open.handlers.") {
            handlers.insert(key.trim().to_ascii_lowercase(), setting.value.clone());
        }
    }
    handlers
}

pub fn declared_at<'a>(declared: &'a [DeclaredSetting], path: &str) -> Option<&'a DeclaredSetting> {
    declared
        .iter()
        .filter(|setting| {
            path.strip_prefix(setting.name.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
        })
        .max_by_key(|setting| setting.name.len())
}

fn set(lua: &Lua, (name, value): (LuaValue, LuaValue)) -> mlua::Result<LuaValue> {
    let shared = shared(lua)?;
    if !shared.serving || !at_load(&shared) {
        return Err(loaded_error(lua, "paneflow.set"));
    }
    let source = source_of(lua);
    let refuse = |severity: Severity, message: String| {
        shared.config.report(severity, &source, message);
        Ok(LuaValue::Nil)
    };
    let LuaValue::String(name) = &name else {
        return refuse(
            Severity::Error,
            format!(
                "paneflow.set: the setting must be a name such as \"{RESUME_RULES}.ssh\", not a {}",
                name.type_name()
            ),
        );
    };
    let name = name.to_string_lossy();
    let open = name == OPEN_HANDLERS
        || name
            .strip_prefix("open.handlers.")
            .is_some_and(|key| !key.is_empty());
    let path = segments(&name);
    if path.is_none() && !open {
        return refuse(
            Severity::Warning,
            format!(
                "paneflow.set: '{name}' is not a setting init.lua can change; it can change {RESUME_RULES} or {OPEN_HANDLERS}"
            ),
        );
    }
    if value.is_nil() {
        return refuse(
            Severity::Error,
            format!("paneflow.set {name}: the value is nil. Set an item to false to remove it"),
        );
    }
    let value = match to_json(lua, &value) {
        Ok(value) if name == OPEN_HANDLERS && !value.is_object() => {
            return refuse(
                Severity::Error,
                format!(
                    "paneflow.set {name}: the value must be a table of media types and surface variants"
                ),
            );
        }
        Ok(value) if path.as_ref().is_some_and(Vec::is_empty) && !value.is_object() => {
            return refuse(
                Severity::Error,
                format!("paneflow.set {name}: the value must be a table of rules by name"),
            );
        }
        Ok(value) => value,
        Err(message) => {
            return refuse(Severity::Error, format!("paneflow.set {name}: {message}"));
        }
    };
    shared.settings.declared.borrow_mut().push(DeclaredSetting {
        name,
        value,
        source,
    });
    Ok(LuaValue::Boolean(true))
}

fn matcher(lua: &Lua, kind: &'static str) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("match", kind)?;
    let metatable = lua.create_table()?;
    let plain: Function = lua.named_registry_value(crate::guard::PLAIN_KEY)?;
    let call = lua.create_function(move |lua, (_, given): (LuaValue, LuaValue)| {
        let what = format!("paneflow.match.{kind}");
        let given = crate::options::table(lua, &what, given, &["prefix"])?;
        let made = lua.create_table()?;
        made.set("match", kind)?;
        if let Some(prefix) = crate::options::string(lua, &what, given.as_ref(), "prefix")? {
            made.set("prefix", prefix)?;
        }
        Ok(made)
    })?;
    metatable.set("__call", plain.call::<Function>(call)?)?;
    table.set_metatable(Some(metatable))?;
    Ok(table)
}

pub(crate) fn install(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    paneflow.set("set", lua.create_function(set)?)?;
    let table = lua.create_table()?;
    for kind in ["any", "id", "name", "uuid"] {
        table.set(kind, matcher(lua, kind)?)?;
    }
    table.set(
        "under",
        lua.create_function(|lua, dir: LuaValue| {
            let LuaValue::String(dir) = &dir else {
                return Err(located(
                    lua,
                    format!(
                        "paneflow.match.under: the directory must be a string, not a {}",
                        dir.type_name()
                    ),
                ));
            };
            let made = lua.create_table()?;
            made.set("match", "under")?;
            made.set("dir", dir)?;
            Ok(made)
        })?,
    )?;
    paneflow.set("match", table)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn declared(name: &str, value: Value) -> DeclaredSetting {
        DeclaredSetting {
            name: name.to_string(),
            value,
            source: "init.lua:1".to_string(),
        }
    }

    #[test]
    fn declarations_merge_in_order_and_the_last_one_wins() {
        let rules = resume_rules(&[
            declared(
                RESUME_RULES,
                json!({"ssh": {"command": ["ssh"]}, "top": false}),
            ),
            declared(&format!("{RESUME_RULES}.ssh.dir"), json!("~/work")),
            declared(&format!("{RESUME_RULES}.top"), json!({"command": ["top"]})),
        ]);
        assert_eq!(
            rules,
            Some(json!({
                "ssh": {"command": ["ssh"], "dir": "~/work"},
                "top": {"command": ["top"]}
            }))
        );
        assert_eq!(resume_rules(&[]), None);
    }

    #[test]
    fn a_path_belongs_to_the_closest_declaration() {
        let all = [
            declared(RESUME_RULES, json!({})),
            declared(&format!("{RESUME_RULES}.ssh"), json!({})),
        ];
        let at = |path: &str| {
            declared_at(&all, &format!("{RESUME_RULES}{path}")).map(|held| held.name.as_str())
        };
        assert_eq!(
            at(".ssh.command[1]"),
            Some("terminal.program_resume.rules.ssh")
        );
        assert_eq!(at(".sshx"), Some(RESUME_RULES));
        assert!(declared_at(&all, "terminal.font").is_none());
    }
}
