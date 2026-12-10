use serde::{Deserialize, Serialize};

use super::path::DEFAULT_PATHEXT;
use super::{PathStyle, UntrustedReason};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fact<T> {
    Known(T),
    #[default]
    Unreadable,
}

impl<T> From<Option<T>> for Fact<T> {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Unreadable, Self::Known)
    }
}

impl<T> Fact<T> {
    pub fn known(&self) -> Option<&T> {
        match self {
            Self::Known(value) => Some(value),
            Self::Unreadable => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParentKind {
    Shell,
    Paneflow,
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerFacts {
    #[serde(default)]
    pub executable: Fact<String>,
    #[serde(default)]
    pub argv: Fact<Vec<String>>,
    #[serde(default)]
    pub path: Fact<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pathext: Option<String>,
    #[serde(default)]
    pub cwd: Fact<String>,
    #[serde(default)]
    pub parents: Fact<Vec<ParentKind>>,
}

pub trait FileView {
    fn is_file(&self, path: &str) -> bool;
    fn same_file(&self, left: &str, right: &str) -> bool;
    fn shim_target(&self, path: &str) -> Option<String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramCheck {
    pub program_path: String,
}

const SHELLS: [&str; 15] = [
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "mksh",
    "tcsh",
    "csh",
    "nu",
    "xonsh",
    "elvish",
    "pwsh",
    "powershell",
    "cmd",
];

fn stem(executable: &str, style: PathStyle) -> String {
    let name = style.program_name(style.file_name(executable), None);
    match style {
        PathStyle::Unix => name.to_owned(),
        PathStyle::Windows => name.to_ascii_lowercase(),
    }
}

pub fn is_shell(executable: &str, style: PathStyle) -> bool {
    let stem = stem(executable, style);
    SHELLS.contains(&stem.as_str())
}

pub fn is_interpreter(executable: &str, style: PathStyle) -> bool {
    let stem = stem(executable, style);
    stem == "node"
        || stem == "bun"
        || stem.strip_prefix("python").is_some_and(|version| {
            version
                .chars()
                .all(|char| char.is_ascii_digit() || char == '.')
        })
}

fn candidate_names(program: &str, style: PathStyle, pathext: Option<&str>) -> Vec<String> {
    if style == PathStyle::Unix {
        return vec![program.to_owned()];
    }
    if style.program_name(program, pathext) != program {
        return vec![program.to_owned()];
    }
    pathext
        .unwrap_or(DEFAULT_PATHEXT)
        .split(';')
        .filter(|extension| !extension.is_empty())
        .map(|extension| format!("{program}{extension}"))
        .collect()
}

pub fn resolve_program(
    program: &str,
    facts: &OwnerFacts,
    style: PathStyle,
    files: &dyn FileView,
) -> Result<String, UntrustedReason> {
    let (Fact::Known(path), Fact::Known(cwd), Fact::Known(executable)) =
        (&facts.path, &facts.cwd, &facts.executable)
    else {
        return Err(UntrustedReason::LaunchUnreadable);
    };
    if style.is_absolute(program) {
        return if files.is_file(program) {
            Ok(program.to_owned())
        } else {
            Err(UntrustedReason::ProgramNotFound)
        };
    }
    if !style.is_bare_name(program) {
        return Err(UntrustedReason::ProgramNotFound);
    }
    let names = candidate_names(program, style, facts.pathext.as_deref());
    let mut found = Vec::new();
    for entry in path
        .as_deref()
        .unwrap_or_default()
        .split(style.path_list_separator())
        .filter(|entry| style.is_absolute(entry) && !style.has_parent_component(entry))
    {
        for name in &names {
            let candidate = style.join(entry, name);
            if files.is_file(&candidate) {
                found.push(candidate);
            }
        }
    }
    if found.is_empty() {
        return Err(UntrustedReason::ProgramNotFound);
    }
    if let Some(outside) = found
        .iter()
        .find(|candidate| !style.is_at_or_inside(cwd, candidate))
    {
        return Ok(outside.clone());
    }
    found
        .into_iter()
        .find(|candidate| runs(candidate, executable, facts, style, files))
        .ok_or(UntrustedReason::ProgramInDir)
}

fn runs(
    program_path: &str,
    executable: &str,
    facts: &OwnerFacts,
    style: PathStyle,
    files: &dyn FileView,
) -> bool {
    let target = files
        .shim_target(program_path)
        .unwrap_or_else(|| program_path.to_owned());
    if files.same_file(&target, executable) {
        return true;
    }
    if !is_interpreter(executable, style) {
        return false;
    }
    facts
        .argv
        .known()
        .and_then(|argv| {
            argv.iter()
                .skip(1)
                .find(|argument| !argument.starts_with('-'))
        })
        .is_some_and(|script| files.same_file(script, &target))
}

pub fn check_program(
    program: &str,
    facts: &OwnerFacts,
    style: PathStyle,
    files: &dyn FileView,
) -> Result<ProgramCheck, UntrustedReason> {
    let (
        Fact::Known(executable),
        Fact::Known(_),
        Fact::Known(_),
        Fact::Known(_),
        Fact::Known(parents),
    ) = (
        &facts.executable,
        &facts.argv,
        &facts.path,
        &facts.cwd,
        &facts.parents,
    )
    else {
        return Err(UntrustedReason::LaunchUnreadable);
    };
    let program_path = resolve_program(program, facts, style, files)?;
    if !runs(&program_path, executable, facts, style, files) {
        return Err(UntrustedReason::ProgramDiffers);
    }
    if parents.contains(&ParentKind::Other) {
        return Err(UntrustedReason::Wrapped);
    }
    Ok(ProgramCheck { program_path })
}
