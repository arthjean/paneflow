use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::{FlagAction, FlagRule, FlagValues, Matcher, PathStyle, Rule, Word};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleError {
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for RuleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for RuleError {}

const RULE_MEMBERS: [&str; 7] = ["command", "flags", "except", "dir", "detect", "run", "env"];
const RESERVED_VARIABLES: &str = "PANEFLOW_";
const TOKEN_VARIABLE: &str = "OSC7577_TOKEN";
const FLAG_MEMBERS: [&str; 3] = ["action", "values", "aliases"];
const MATCHER_MEMBERS: [&str; 3] = ["match", "prefix", "dir"];

fn error(path: &str, message: impl Into<String>) -> RuleError {
    RuleError {
        path: path.to_owned(),
        message: message.into(),
    }
}

fn member(path: &str, key: &str) -> String {
    format!("{path}.{key}")
}

fn element(path: &str, index: usize) -> String {
    format!("{path}[{index}]")
}

fn unknown_member(path: &str, key: &str, known: &[&str]) -> RuleError {
    let hint = known
        .iter()
        .find(|candidate| close_to(key, candidate))
        .map(|candidate| format!(" (did you mean \"{candidate}\"?)"))
        .unwrap_or_default();
    error(
        &member(path, key),
        format!("unknown member \"{key}\"{hint}"),
    )
}

fn close_to(typed: &str, candidate: &str) -> bool {
    typed != candidate
        && (candidate.starts_with(typed) || typed.starts_with(candidate))
        && typed.len().abs_diff(candidate.len()) <= 2
}

pub(super) fn rule_from_json(
    name: &str,
    value: &Value,
    path: &str,
    style: PathStyle,
) -> Result<Rule, RuleError> {
    if name.is_empty() {
        return Err(error(path, "a rule needs a name"));
    }
    let Value::Object(object) = value else {
        return Err(error(path, "a rule is an object or false"));
    };
    for key in object.keys() {
        if !RULE_MEMBERS.contains(&key.as_str()) {
            return Err(unknown_member(path, key, &RULE_MEMBERS));
        }
    }
    let detect = match object.get("detect") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err(error(&member(path, "detect"), "detect is true or false")),
    };
    let command_path = member(path, "command");
    let command = match object.get("command") {
        Some(command) => command_from_json(command, &command_path, detect, style)?,
        None => return Err(error(&command_path, "command is missing")),
    };
    let flags_path = member(path, "flags");
    let flags = match object.get("flags") {
        None => None,
        Some(flags) => Some(flags_from_json(flags, &flags_path)?),
    };
    let except_path = member(path, "except");
    let except = match object.get("except") {
        None | Some(Value::Bool(false)) => Vec::new(),
        Some(except) => except_from_json(except, &except_path)?,
    };
    if !except.is_empty() && flags.is_none() {
        return Err(error(
            &except_path,
            "a rule with except must also have flags, even an empty object, because only flags says which arguments are a flag's values",
        ));
    }
    let dir_path = member(path, "dir");
    let dir = match object.get("dir") {
        None | Some(Value::Bool(false)) => Vec::new(),
        Some(dir) => dirs_from_json(dir, &dir_path, style)?,
    };
    let run_path = member(path, "run");
    let run = match object.get("run") {
        None => None,
        Some(run) => {
            if !detect {
                return Err(error(&run_path, "run needs detect: true"));
            }
            Some(run_from_json(run, &run_path, style)?)
        }
    };
    let variables_path = member(path, "env");
    let variables = match object.get("env") {
        None | Some(Value::Bool(false)) => BTreeMap::new(),
        Some(variables) => variables_from_json(variables, &variables_path)?,
    };
    Ok(Rule {
        name: name.to_owned(),
        command,
        flags,
        except,
        dir,
        detect,
        run,
        variables,
    })
}

fn variables_from_json(value: &Value, path: &str) -> Result<BTreeMap<String, bool>, RuleError> {
    let Value::Object(object) = value else {
        return Err(error(
            path,
            "env is an object keyed by variable name, or false for none",
        ));
    };
    let mut variables = BTreeMap::new();
    for (name, action) in object {
        let variable_path = member(path, name);
        variable_name(name, &variable_path)?;
        let kept = match action {
            Value::Bool(false) => false,
            Value::String(word) if word == "keep" => true,
            Value::String(word) if word == "drop" => false,
            Value::String(word) if word == "refuse" => {
                return Err(error(
                    &variable_path,
                    "a variable is either kept or not, so write \"drop\" or false",
                ));
            }
            _ => {
                return Err(error(
                    &variable_path,
                    "a variable is \"keep\", \"drop\" or false",
                ));
            }
        };
        variables.insert(name.clone(), kept);
    }
    Ok(variables)
}

fn variable_name(name: &str, path: &str) -> Result<(), RuleError> {
    let well_formed = !name.starts_with(|first: char| first.is_ascii_digit())
        && !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if !well_formed {
        return Err(error(
            path,
            "a variable's name holds letters, digits and _, and does not start with a digit",
        ));
    }
    let spelled = name.to_ascii_uppercase();
    if spelled.starts_with(RESERVED_VARIABLES) || spelled == TOKEN_VARIABLE {
        return Err(error(
            path,
            "Paneflow sets this variable for each terminal, so a rule cannot keep it",
        ));
    }
    Ok(())
}

fn string_list(value: &Value, path: &str, what: &str) -> Result<Vec<String>, RuleError> {
    match value {
        Value::String(text) => Ok(vec![text.clone()]),
        Value::Array(items) if !items.is_empty() => items
            .iter()
            .enumerate()
            .map(|(index, item)| match item {
                Value::String(text) => Ok(text.clone()),
                _ => Err(error(&element(path, index), format!("{what} is a string"))),
            })
            .collect(),
        _ => Err(error(
            path,
            format!("{what} is a string or a non-empty list of strings"),
        )),
    }
}

fn command_from_json(
    value: &Value,
    path: &str,
    detect: bool,
    style: PathStyle,
) -> Result<Vec<Word>, RuleError> {
    let Value::Array(items) = value else {
        return Err(error(path, "command is a non-empty list"));
    };
    if items.is_empty() {
        return Err(error(path, "command is a non-empty list"));
    }
    let mut words = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let item_path = element(path, index);
        if index == 0 {
            let names = match item {
                Value::Object(_) => {
                    return Err(error(
                        &item_path,
                        "the first element is the program's name or absolute path, never a matcher",
                    ));
                }
                other => string_list(other, &item_path, "a program")?,
            };
            for name in &names {
                program_word(name, &item_path, style)?;
            }
            words.push(Word::Literal(names));
            continue;
        }
        let word = match item {
            Value::Object(object) => {
                Word::Match(matcher_from_json(object, &item_path, detect, style)?)
            }
            other => {
                let literals = string_list(other, &item_path, "a word")?;
                if literals.iter().any(String::is_empty) {
                    return Err(error(&item_path, "a word is never empty"));
                }
                Word::Literal(literals)
            }
        };
        words.push(word);
    }
    Ok(words)
}

fn program_word(name: &str, path: &str, style: PathStyle) -> Result<(), RuleError> {
    if name.starts_with('~') {
        return Err(error(
            path,
            format!(
                "\"{name}\" starts with ~, which stands for the home directory only in dir and in under, so this rule never matches. Write the program's name or its full path"
            ),
        ));
    }
    if style.is_bare_name(name) || style.is_absolute(name) {
        Ok(())
    } else {
        Err(error(
            path,
            format!(
                "\"{name}\" is neither a program name nor an absolute path, so this rule never matches"
            ),
        ))
    }
}

fn matcher_from_json(
    object: &Map<String, Value>,
    path: &str,
    detect: bool,
    style: PathStyle,
) -> Result<Matcher, RuleError> {
    for key in object.keys() {
        if !MATCHER_MEMBERS.contains(&key.as_str()) {
            return Err(unknown_member(path, key, &MATCHER_MEMBERS));
        }
    }
    let kind = match object.get("match") {
        Some(Value::String(kind)) => kind.as_str(),
        _ => {
            return Err(error(
                &member(path, "match"),
                "match is uuid, id, name, absolute, under or any",
            ));
        }
    };
    let prefix = match object.get("prefix") {
        None => None,
        Some(Value::String(prefix)) => Some(prefix.clone()),
        Some(_) => return Err(error(&member(path, "prefix"), "prefix is a string")),
    };
    if prefix.is_some() && !matches!(kind, "uuid" | "id" | "name") {
        return Err(error(
            &member(path, "prefix"),
            "only uuid, id and name take a prefix",
        ));
    }
    if object.contains_key("dir") && kind != "under" {
        return Err(error(&member(path, "dir"), "only under takes a dir"));
    }
    let prefix = prefix.unwrap_or_default();
    match kind {
        "uuid" => Ok(Matcher::Uuid { prefix }),
        "id" => Ok(Matcher::Id { prefix }),
        "name" => Ok(Matcher::Name { prefix }),
        "absolute" if prefix.is_empty() => Ok(Matcher::Absolute),
        "absolute" => Err(error(&member(path, "prefix"), "absolute has no prefix")),
        "any" if detect => Ok(Matcher::Any),
        "any" => Err(error(
            &member(path, "match"),
            "any works only in a rule with detect: true, because a program that reports could put anything in its place",
        )),
        "under" => {
            let dir_path = member(path, "dir");
            match object.get("dir") {
                Some(Value::String(dir)) => {
                    directory(dir, &dir_path, style)?;
                    Ok(Matcher::Under { dir: dir.clone() })
                }
                _ => Err(error(&dir_path, "under needs a dir")),
            }
        }
        other => Err(error(
            &member(path, "match"),
            format!("unknown matcher \"{other}\" (uuid, id, name, absolute, under or any)"),
        )),
    }
}

fn directory(dir: &str, path: &str, style: PathStyle) -> Result<(), RuleError> {
    let home_relative = dir == "~"
        || dir.starts_with("~/")
        || (style == PathStyle::Windows && dir.starts_with("~\\"));
    if home_relative || style.is_absolute(dir) {
        Ok(())
    } else {
        let expected = match style {
            PathStyle::Unix => "start with / or ~",
            PathStyle::Windows => "start with a drive letter, a share or ~",
        };
        Err(error(
            path,
            format!("the directory \"{dir}\" must {expected}"),
        ))
    }
}

fn dirs_from_json(value: &Value, path: &str, style: PathStyle) -> Result<Vec<String>, RuleError> {
    let dirs = string_list(value, path, "a directory")?;
    for (index, dir) in dirs.iter().enumerate() {
        let dir_path = if matches!(value, Value::Array(_)) {
            element(path, index)
        } else {
            path.to_owned()
        };
        directory(dir, &dir_path, style)?;
    }
    Ok(dirs)
}

fn except_from_json(value: &Value, path: &str) -> Result<Vec<String>, RuleError> {
    let words = string_list(value, path, "an excepted word")?;
    for word in &words {
        if word.is_empty() || word.starts_with('-') || word.chars().any(char::is_whitespace) {
            return Err(error(
                path,
                format!(
                    "\"{word}\" is not a subcommand: a word can't be empty, start with - or hold a space"
                ),
            ));
        }
    }
    Ok(words)
}

fn run_from_json(value: &Value, path: &str, style: PathStyle) -> Result<Vec<String>, RuleError> {
    let Value::Array(items) = value else {
        return Err(error(path, "run is a non-empty list of fixed words"));
    };
    if items.is_empty() {
        return Err(error(path, "run is a non-empty list of fixed words"));
    }
    let mut words = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item {
            Value::String(word) => words.push(word.clone()),
            _ => {
                return Err(error(
                    &element(path, index),
                    "run holds fixed words, never a matcher",
                ));
            }
        }
    }
    program_word(&words[0], &element(path, 0), style)?;
    Ok(words)
}

fn flags_from_json(value: &Value, path: &str) -> Result<BTreeMap<String, FlagRule>, RuleError> {
    let Value::Object(object) = value else {
        return Err(error(path, "flags is an object keyed by flag name"));
    };
    let mut flags = BTreeMap::new();
    let mut spellings: BTreeMap<String, String> = BTreeMap::new();
    for (name, flag) in object {
        let flag_path = member(path, name);
        if !name.starts_with('-') || name.len() < 2 {
            return Err(error(&flag_path, "a flag's name starts with -"));
        }
        let parsed = flag_from_json(flag, &flag_path)?;
        for spelling in std::iter::once(name).chain(parsed.aliases.iter()) {
            if let Some(owner) = spellings.insert(spelling.clone(), name.clone()) {
                return Err(error(
                    &flag_path,
                    format!("\"{spelling}\" is already a spelling of \"{owner}\""),
                ));
            }
        }
        flags.insert(name.clone(), parsed);
    }
    Ok(flags)
}

fn action_from_word(word: &Value, path: &str) -> Result<FlagAction, RuleError> {
    match word {
        Value::Bool(false) => Ok(FlagAction::Refuse),
        Value::String(word) => match word.as_str() {
            "keep" => Ok(FlagAction::Keep),
            "drop" => Ok(FlagAction::Drop),
            "refuse" => Ok(FlagAction::Refuse),
            other => {
                let hint = ["keep", "drop", "refuse"]
                    .iter()
                    .find(|candidate| {
                        close_to(other, candidate) || shares_letters(other, candidate)
                    })
                    .map(|candidate| format!(" (did you mean \"{candidate}\"?)"))
                    .unwrap_or_default();
                Err(error(path, format!("unknown action \"{other}\"{hint}")))
            }
        },
        _ => Err(error(
            path,
            "an action is \"keep\", \"drop\", \"refuse\" or false",
        )),
    }
}

fn shares_letters(typed: &str, candidate: &str) -> bool {
    let mut typed_letters: Vec<char> = typed.chars().collect();
    let mut candidate_letters: Vec<char> = candidate.chars().collect();
    typed_letters.dedup();
    candidate_letters.dedup();
    typed_letters == candidate_letters
}

fn flag_from_json(value: &Value, path: &str) -> Result<FlagRule, RuleError> {
    let Value::Object(object) = value else {
        return Ok(FlagRule {
            action: action_from_word(value, path)?,
            values: FlagValues::None,
            aliases: Vec::new(),
        });
    };
    for key in object.keys() {
        if !FLAG_MEMBERS.contains(&key.as_str()) {
            return Err(unknown_member(path, key, &FLAG_MEMBERS));
        }
    }
    let action = match object.get("action") {
        None => FlagAction::Keep,
        Some(word) => action_from_word(word, &member(path, "action"))?,
    };
    let values_path = member(path, "values");
    let values = match object.get("values") {
        None => FlagValues::None,
        Some(Value::Number(number)) if number.as_u64() == Some(1) => FlagValues::One,
        Some(Value::Number(number)) if number.as_u64() == Some(0) => {
            return Err(error(
                &values_path,
                "unknown values 0 (did you mean \"none\"?)",
            ));
        }
        Some(Value::String(word)) => match word.as_str() {
            "none" => FlagValues::None,
            "optional" => FlagValues::Optional,
            "many" => FlagValues::Many,
            "1" => {
                return Err(error(
                    &values_path,
                    "unknown values \"1\" (did you mean the number 1, without quotes?)",
                ));
            }
            other => return Err(error(&values_path, format!("unknown values \"{other}\""))),
        },
        Some(_) => {
            return Err(error(
                &values_path,
                "values is \"none\", 1, \"optional\" or \"many\"",
            ));
        }
    };
    let aliases_path = member(path, "aliases");
    let aliases = match object.get("aliases") {
        None => Vec::new(),
        Some(aliases) => string_list(aliases, &aliases_path, "an alias")?,
    };
    if let Some(alias) = aliases
        .iter()
        .find(|alias| !alias.starts_with('-') || alias.len() < 2)
    {
        return Err(error(
            &aliases_path,
            format!("the alias \"{alias}\" does not start with -"),
        ));
    }
    Ok(FlagRule {
        action,
        values,
        aliases,
    })
}

pub(super) fn rule_to_json(rule: &Rule) -> Value {
    let mut object = Map::new();
    object.insert(
        "command".to_owned(),
        Value::Array(rule.command.iter().map(word_to_json).collect()),
    );
    if let Some(flags) = &rule.flags {
        let flags: Map<String, Value> = flags
            .iter()
            .map(|(name, flag)| (name.clone(), flag_to_json(flag)))
            .collect();
        object.insert("flags".to_owned(), Value::Object(flags));
    }
    if !rule.except.is_empty() {
        object.insert("except".to_owned(), json!(rule.except));
    }
    if !rule.dir.is_empty() {
        object.insert("dir".to_owned(), json!(rule.dir));
    }
    if rule.detect {
        object.insert("detect".to_owned(), Value::Bool(true));
    }
    if let Some(run) = &rule.run {
        object.insert("run".to_owned(), json!(run));
    }
    if !rule.variables.is_empty() {
        let variables: Map<String, Value> = rule
            .variables
            .iter()
            .map(|(name, kept)| (name.clone(), json!(if *kept { "keep" } else { "drop" })))
            .collect();
        object.insert("env".to_owned(), Value::Object(variables));
    }
    Value::Object(object)
}

fn word_to_json(word: &Word) -> Value {
    match word {
        Word::Literal(words) if words.len() == 1 => Value::String(words[0].clone()),
        Word::Literal(words) => json!(words),
        Word::Match(matcher) => {
            let (kind, prefix) = match matcher {
                Matcher::Uuid { prefix } => ("uuid", prefix.as_str()),
                Matcher::Id { prefix } => ("id", prefix.as_str()),
                Matcher::Name { prefix } => ("name", prefix.as_str()),
                Matcher::Under { dir } => return json!({"match": "under", "dir": dir}),
                Matcher::Absolute => ("absolute", ""),
                Matcher::Any => ("any", ""),
            };
            if prefix.is_empty() {
                json!({"match": kind})
            } else {
                json!({"match": kind, "prefix": prefix})
            }
        }
    }
}

fn flag_to_json(flag: &FlagRule) -> Value {
    let action = match flag.action {
        FlagAction::Keep => "keep",
        FlagAction::Drop => "drop",
        FlagAction::Refuse => "refuse",
    };
    if flag.values == FlagValues::None && flag.aliases.is_empty() {
        return Value::String(action.to_owned());
    }
    let mut object = Map::new();
    object.insert("action".to_owned(), Value::String(action.to_owned()));
    let values = match flag.values {
        FlagValues::None => json!("none"),
        FlagValues::One => json!(1),
        FlagValues::Optional => json!("optional"),
        FlagValues::Many => json!("many"),
    };
    object.insert("values".to_owned(), values);
    if !flag.aliases.is_empty() {
        object.insert("aliases".to_owned(), json!(flag.aliases));
    }
    Value::Object(object)
}
