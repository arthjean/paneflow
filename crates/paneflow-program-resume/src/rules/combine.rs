use std::collections::BTreeSet;

use serde_json::{Map, Value};

use super::load::{RuleError, rule_from_json};
use super::{PathStyle, Rule};

#[derive(Debug, Clone, PartialEq)]
pub struct BuiltinRule {
    pub name: String,
    pub agent: bool,
    pub spec: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombineOptions {
    pub defaults: bool,
    pub agent_builtins: bool,
    pub style: PathStyle,
}

impl Default for CombineOptions {
    fn default() -> Self {
        Self {
            defaults: true,
            agent_builtins: true,
            style: PathStyle::host(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotInForceCause {
    Removed,
    DefaultsOff,
    AgentRestoreOff,
    Mistake,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotInForce {
    pub name: String,
    pub cause: NotInForceCause,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleSet {
    pub rules: Vec<Rule>,
    pub changed: Vec<String>,
    pub not_in_force: Vec<NotInForce>,
    pub warnings: Vec<RuleError>,
}

impl RuleSet {
    pub fn rule(&self, name: &str) -> Option<&Rule> {
        self.rules.iter().find(|rule| rule.name == name)
    }
}

pub fn combine(
    builtins: &[BuiltinRule],
    user: Option<&Value>,
    user_path: &str,
    options: CombineOptions,
) -> RuleSet {
    let mut set = RuleSet::default();
    let user = match user {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(user)) => user.clone(),
        Some(_) => {
            set.warnings.push(RuleError {
                path: user_path.to_owned(),
                message: "rules is an object keyed by rule name".to_owned(),
            });
            Map::new()
        }
    };
    let builtin_names: BTreeSet<&str> = builtins.iter().map(|rule| rule.name.as_str()).collect();
    for builtin in builtins {
        let change = user.get(&builtin.name);
        let change_path = format!("{user_path}.{}", builtin.name);
        let off = if !options.defaults {
            Some((
                NotInForceCause::DefaultsOff,
                "terminal.program_resume.defaults is false",
            ))
        } else if builtin.agent && !options.agent_builtins {
            Some((
                NotInForceCause::AgentRestoreOff,
                "agents.restore_conversations is false",
            ))
        } else {
            None
        };
        if let Some((cause, why)) = off {
            if let Some(change) = change
                && change != &Value::Bool(false)
            {
                set.warnings.push(RuleError {
                    path: change_path,
                    message: format!(
                        "this changes the built-in rule {}, which is off because {why}, so the change does not apply. Give the rule a new name to add it",
                        builtin.name
                    ),
                });
            }
            set.not_in_force.push(NotInForce {
                name: builtin.name.clone(),
                cause,
            });
            continue;
        }
        let (spec, path) = match change {
            None => (
                builtin.spec.clone(),
                format!("built-in rule {}", builtin.name),
            ),
            Some(Value::Bool(false)) => {
                set.not_in_force.push(NotInForce {
                    name: builtin.name.clone(),
                    cause: NotInForceCause::Removed,
                });
                continue;
            }
            Some(Value::Object(change)) => {
                set.changed.push(builtin.name.clone());
                (merge_rule(&builtin.spec, change), change_path)
            }
            Some(_) => {
                set.warnings.push(RuleError {
                    path: change_path,
                    message: format!(
                        "a change to the built-in rule {} is an object or false, so the built-in rule is left out",
                        builtin.name
                    ),
                });
                set.not_in_force.push(NotInForce {
                    name: builtin.name.clone(),
                    cause: NotInForceCause::Mistake,
                });
                continue;
            }
        };
        match rule_from_json(&builtin.name, &spec, &path, options.style) {
            Ok(rule) => set.rules.push(rule),
            Err(mut mistake) => {
                if change.is_some() {
                    mistake
                        .message
                        .push_str(", so the built-in rule is left out");
                }
                set.warnings.push(mistake);
                set.not_in_force.push(NotInForce {
                    name: builtin.name.clone(),
                    cause: NotInForceCause::Mistake,
                });
            }
        }
    }
    let mut added: Vec<(&String, &Value)> = user
        .iter()
        .filter(|(name, _)| !builtin_names.contains(name.as_str()))
        .collect();
    added.sort_by(|left, right| left.0.cmp(right.0));
    for (name, value) in added {
        let path = format!("{user_path}.{name}");
        match value {
            Value::Bool(false) => {}
            value => match rule_from_json(name, value, &path, options.style) {
                Ok(rule) => set.rules.push(rule),
                Err(mut mistake) => {
                    mistake.message.push_str(", so this rule is ignored");
                    set.warnings.push(mistake);
                    set.not_in_force.push(NotInForce {
                        name: name.clone(),
                        cause: NotInForceCause::Mistake,
                    });
                }
            },
        }
    }
    set
}

fn merge_rule(builtin: &Value, change: &Map<String, Value>) -> Value {
    let mut merged = match builtin {
        Value::Object(builtin) => builtin.clone(),
        _ => Map::new(),
    };
    for (key, value) in change {
        let next = match (key.as_str(), merged.get(key), value) {
            ("flags", Some(Value::Object(current)), Value::Object(flags)) => {
                Value::Object(merge_flags(current, flags))
            }
            ("env", Some(Value::Object(current)), Value::Object(variables)) => {
                let mut merged = current.clone();
                merged.extend(variables.clone());
                Value::Object(merged)
            }
            _ => value.clone(),
        };
        merged.insert(key.clone(), next);
    }
    Value::Object(merged)
}

fn merge_flags(current: &Map<String, Value>, change: &Map<String, Value>) -> Map<String, Value> {
    let mut merged = current.clone();
    for (name, value) in change {
        let next = match (merged.get(name), value) {
            (Some(Value::Object(flag)), Value::String(_) | Value::Bool(false)) => {
                let mut flag = flag.clone();
                flag.insert("action".to_owned(), value.clone());
                Value::Object(flag)
            }
            (Some(Value::Object(flag)), Value::Object(change)) => {
                let mut flag = flag.clone();
                for (key, value) in change {
                    flag.insert(key.clone(), value.clone());
                }
                Value::Object(flag)
            }
            (Some(action @ (Value::String(_) | Value::Bool(false))), Value::Object(change))
                if !change.contains_key("action") =>
            {
                let mut flag = change.clone();
                flag.insert("action".to_owned(), action.clone());
                Value::Object(flag)
            }
            _ => value.clone(),
        };
        merged.insert(name.clone(), next);
    }
    merged
}
