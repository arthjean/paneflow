use std::cell::RefCell;

use mlua::{Lua, Table, Value as LuaValue};
use paneflow_api::methods::config::{ConfigProblem, Severity};
use paneflow_api::methods::hosts::{
    ADDRESS_MAX_BYTES, DECLARED_ADDRESSES_MAX, DECLARED_MAX, Host, ICON_MAX_CHARS, ID_MAX_CHARS,
    PAIRED_PREFIX, display_text_fault, folded_label, label_fault, labels_match, local_address,
    remote_address,
};
use uuid::Uuid;

use crate::config::{Config, at_load, loaded_error, source_of, split_location};
use crate::runtime::shared;

const WHAT: &str = "paneflow.host";
const REPORTED_MAX: usize = 100;
const MEMBERS: [&str; 5] = ["id", "label", "icon", "endpoint", "endpoints"];
const LABEL_NAMESPACE: Uuid = Uuid::from_u128(0x6f0c_1d5e_84b2_4b0e_9a37_52d6_c1e8_07f4);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeclaredHosts {
    pub hosts: Vec<Host>,
    pub problems: Vec<ConfigProblem>,
}

#[derive(Default)]
pub(crate) struct Hosts {
    declared: RefCell<DeclaredHosts>,
    unreported: RefCell<Option<(usize, String)>>,
}

impl Hosts {
    pub fn declared(&self) -> DeclaredHosts {
        self.declared.borrow().clone()
    }

    pub fn summarize(&self, config: &Config) {
        if let Some((count, source)) = self.unreported.borrow_mut().take() {
            let message = format!("{WHAT}: {count} more declarations are left out up to this line");
            self.report(config, &source, message);
        }
    }

    fn report(&self, config: &Config, source: &str, message: String) {
        let (file, line) = split_location(source);
        self.declared.borrow_mut().problems.push(ConfigProblem {
            action: None,
            key: None,
            mode: None,
            file,
            line,
            severity: Severity::Warning,
            message: message.clone(),
        });
        config.report(Severity::Warning, source, message);
    }

    fn leave_out(&self, config: &Config, source: &str, fault: &str) {
        if self.declared.borrow().problems.len() < REPORTED_MAX {
            let message = format!("{WHAT}: {fault}, so this server is left out");
            return self.report(config, source, message);
        }
        let mut unreported = self.unreported.borrow_mut();
        let count = unreported.as_ref().map_or(0, |(count, _)| *count);
        *unreported = Some((count + 1, source.to_string()));
    }
}

fn id_of_label(label: &str) -> String {
    let name = folded_label(label);
    format!("host:{}", Uuid::new_v5(&LABEL_NAMESPACE, name.as_bytes()))
}

fn member_name(key: &LuaValue) -> String {
    match key {
        LuaValue::String(key) => {
            let key = key.to_string_lossy();
            let plain = key.len() <= 32
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
            if plain {
                format!("the member {key}")
            } else {
                "a member".to_string()
            }
        }
        LuaValue::Integer(index) => format!("the item {index}"),
        _ => "a member".to_string(),
    }
}

fn text(spec: &Table, name: &str) -> Result<Option<String>, String> {
    match spec.raw_get::<LuaValue>(name) {
        Ok(LuaValue::Nil) => Ok(None),
        Ok(LuaValue::String(text)) => match text.to_str() {
            Ok(text) => Ok(Some(text.to_string())),
            Err(_) => Err(format!("{name} is not valid UTF-8")),
        },
        Ok(other) => Err(format!(
            "{name} must be a string, not a {}",
            other.type_name()
        )),
        Err(_) => Err(format!("{name} cannot be read")),
    }
}

fn address(given: &str, name: &str) -> Result<String, String> {
    if given.len() > ADDRESS_MAX_BYTES {
        return Err(format!("{name} is longer than {ADDRESS_MAX_BYTES} bytes"));
    }
    if local_address(given) {
        return Ok(given.to_string());
    }
    remote_address(given).ok_or_else(|| {
        format!(
            "{name} is not an address: expected ssh://, ws://, wss://, unix://, npipe:// or a name with an optional port, and never a password"
        )
    })
}

fn addresses(spec: &Table) -> Result<Vec<String>, String> {
    let one = text(spec, "endpoint")?;
    let several: LuaValue = spec
        .raw_get("endpoints")
        .map_err(|_| "endpoints cannot be read".to_string())?;
    let several = match (one, several) {
        (Some(one), LuaValue::Nil) => return Ok(vec![address(&one, "endpoint")?]),
        (Some(_), _) => return Err("endpoint and endpoints cannot both be set".to_string()),
        (None, LuaValue::Nil) => return Err("endpoint is missing".to_string()),
        (None, LuaValue::Table(several)) => several,
        (None, other) => {
            return Err(format!(
                "endpoints must be a list of strings, not a {}",
                other.type_name()
            ));
        }
    };
    let length = several.raw_len();
    if several.pairs::<LuaValue, LuaValue>().count() != length {
        return Err("endpoints must be a list of strings".to_string());
    }
    if length == 0 {
        return Err("endpoints needs at least one address".to_string());
    }
    if length > DECLARED_ADDRESSES_MAX {
        return Err(format!(
            "endpoints has more than {DECLARED_ADDRESSES_MAX} addresses"
        ));
    }
    (1..=length)
        .map(|index| {
            let name = format!("endpoints[{index}]");
            match several.raw_get::<LuaValue>(index) {
                Ok(LuaValue::String(given)) => address(&given.to_string_lossy(), &name),
                Ok(other) => Err(format!(
                    "{name} must be a string, not a {}",
                    other.type_name()
                )),
                Err(_) => Err(format!("{name} cannot be read")),
            }
        })
        .collect()
}

fn parsed(spec: &LuaValue, source: &str) -> Result<Host, String> {
    let LuaValue::Table(spec) = spec else {
        return Err(format!(
            "the server must be a table such as {{ label = \"studio\", endpoint = \"ssh://studio\" }}, not a {}",
            spec.type_name()
        ));
    };
    for pair in spec.pairs::<LuaValue, LuaValue>() {
        let (key, _) = pair.map_err(|_| "the table cannot be read".to_string())?;
        let known = matches!(&key, LuaValue::String(key) if MEMBERS.contains(&key.to_string_lossy().as_str()));
        if !known {
            return Err(format!(
                "{} is unknown; it takes {}",
                member_name(&key),
                MEMBERS.join(", ")
            ));
        }
    }
    let label = text(spec, "label")?.ok_or("label is missing")?;
    if let Some(fault) = label_fault(&label) {
        return Err(format!("label: {fault}"));
    }
    let id = match text(spec, "id")? {
        None => id_of_label(&label),
        Some(id) if id.starts_with(PAIRED_PREFIX) => {
            return Err(format!(
                "id: {PAIRED_PREFIX} is reserved for paired servers"
            ));
        }
        Some(id) if id.is_empty() => return Err("id: expected a nonempty ID".to_string()),
        Some(id) => match display_text_fault(&id, ID_MAX_CHARS) {
            Some(fault) => return Err(format!("id: {fault}")),
            None => id,
        },
    };
    let icon = text(spec, "icon")?.filter(|icon| !icon.is_empty());
    if let Some(fault) = icon
        .as_deref()
        .and_then(|icon| display_text_fault(icon, ICON_MAX_CHARS))
    {
        return Err(format!("icon: {fault}"));
    }
    Ok(Host {
        id,
        label,
        endpoints: addresses(spec)?,
        icon,
        source: Some(source.to_string()),
        ..Host::default()
    })
}

fn conflict(held: &[Host], host: &Host) -> Option<String> {
    let place = |other: &Host| other.source.clone().unwrap_or_default();
    held.iter().find_map(|other| {
        if labels_match(&other.label, &host.label) {
            Some(format!(
                "the label \"{}\" is already used by the server declared at {}",
                host.label,
                place(other)
            ))
        } else if other.id == host.id {
            Some(format!(
                "the id of \"{}\" is already used by the server declared at {}",
                host.label,
                place(other)
            ))
        } else {
            None
        }
    })
}

fn host(lua: &Lua, spec: LuaValue) -> mlua::Result<LuaValue> {
    let shared = shared(lua)?;
    if !shared.serving || !at_load(&shared) {
        return Err(loaded_error(lua, WHAT));
    }
    let source = source_of(lua);
    let accepted = parsed(&spec, &source).and_then(|host| {
        let hosts = &mut shared.hosts.declared.borrow_mut().hosts;
        match conflict(hosts, &host) {
            Some(fault) => Err(fault),
            None if hosts.len() == DECLARED_MAX => Err(format!(
                "init.lua declares more than {DECLARED_MAX} servers"
            )),
            None => {
                hosts.push(host);
                Ok(())
            }
        }
    });
    Ok(match accepted {
        Ok(()) => LuaValue::Boolean(true),
        Err(fault) => {
            shared.hosts.leave_out(&shared.config, &source, &fault);
            LuaValue::Nil
        }
    })
}

pub(crate) fn install(lua: &Lua, paneflow: &Table) -> mlua::Result<()> {
    paneflow.set("host", lua.create_function(host)?)
}
