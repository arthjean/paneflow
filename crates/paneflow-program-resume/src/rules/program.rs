use std::collections::BTreeMap;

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parent_programs: Vec<Fact<ParentProgram>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParentProgram {
    pub executable: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    script_is_first_arg: bool,
}

impl ParentProgram {
    pub fn from_argv(executable: String, argv: &[String]) -> Self {
        let script = first_plain_argument(argv).map(str::to_owned);
        Self {
            executable,
            script_is_first_arg: script.is_some() && script.as_ref() == argv.get(1),
            script,
        }
    }
}

impl OwnerFacts {
    pub fn variable(&self, name: &str, style: PathStyle) -> Option<&str> {
        self.variables
            .iter()
            .find(|(held, _)| style.same_variable(held, name))
            .map(|(_, value)| value.as_str())
    }

    pub fn parent_program(&self, index: usize) -> Option<&ParentProgram> {
        self.parent_programs.get(index).and_then(Fact::known)
    }
}

pub fn first_plain_argument(argv: &[String]) -> Option<&str> {
    argv.iter()
        .skip(1)
        .find(|argument| !argument.starts_with('-'))
        .map(String::as_str)
}

pub trait FileView {
    fn is_file(&self, path: &str) -> bool;
    fn same_file(&self, left: &str, right: &str) -> bool;
    fn shim_target(&self, path: &str) -> Option<String>;
    fn real_path(&self, path: &str) -> Option<String>;
    fn managed_node_launcher(&self, _program: &str, _entry: &str) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramCheck {
    pub program_path: String,
}

const SHELLS: [&str; 19] = [
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ash",
    "ksh",
    "mksh",
    "csh",
    "tcsh",
    "nu",
    "nushell",
    "xonsh",
    "elvish",
    "yash",
    "pwsh",
    "powershell",
    "cmd",
    "wsl",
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
    resolve(program, facts, style, files, &|candidate| {
        let target = target_of(candidate, files);
        owner_runs(&target, facts, style, files)
    })
}

fn resolve(
    program: &str,
    facts: &OwnerFacts,
    style: PathStyle,
    files: &dyn FileView,
    is_owner_program: &dyn Fn(&str) -> bool,
) -> Result<String, UntrustedReason> {
    let (Fact::Known(path), Fact::Known(cwd)) = (&facts.path, &facts.cwd) else {
        return Err(UntrustedReason::LaunchUnreadable);
    };
    if !matches!(facts.executable, Fact::Known(_)) {
        return Err(UntrustedReason::LaunchUnreadable);
    }
    if style.is_absolute(program) {
        return candidate_names(program, style, facts.pathext.as_deref())
            .into_iter()
            .find(|candidate| files.is_file(candidate))
            .ok_or(UntrustedReason::ProgramNotFound);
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
        .find(|candidate| is_owner_program(candidate))
        .ok_or(UntrustedReason::ProgramInDir)
}

fn target_of(program_path: &str, files: &dyn FileView) -> String {
    files
        .shim_target(program_path)
        .unwrap_or_else(|| program_path.to_owned())
}

fn runs(
    target: &str,
    executable: &str,
    script: Option<&str>,
    style: PathStyle,
    files: &dyn FileView,
) -> bool {
    if files.same_file(target, executable) {
        return true;
    }
    is_interpreter(executable, style)
        && script.is_some_and(|script| files.same_file(script, target))
}

fn owner_runs(target: &str, facts: &OwnerFacts, style: PathStyle, files: &dyn FileView) -> bool {
    let (Fact::Known(executable), Fact::Known(argv)) = (&facts.executable, &facts.argv) else {
        return false;
    };
    runs(target, executable, first_plain_argument(argv), style, files)
}

fn parent_runs(
    parent: &ParentProgram,
    target: &str,
    style: PathStyle,
    files: &dyn FileView,
) -> bool {
    runs(
        target,
        &parent.executable,
        parent.script.as_deref(),
        style,
        files,
    )
}

fn parent_interprets(
    parent: &ParentProgram,
    target: &str,
    style: PathStyle,
    files: &dyn FileView,
) -> bool {
    is_interpreter(&parent.executable, style)
        && parent
            .script
            .as_deref()
            .is_some_and(|script| files.same_file(script, target))
}

fn managed_node_parent(
    target: &str,
    facts: &OwnerFacts,
    style: PathStyle,
    files: &dyn FileView,
) -> bool {
    let (Some(executable), Some(argv), Some(parent)) = (
        facts.executable.known(),
        facts.argv.known(),
        facts.parent_program(0),
    ) else {
        return false;
    };
    if style != PathStyle::Windows
        || stem(executable, style) != "node"
        || !parent.script_is_first_arg
        || !files.same_file(executable, &parent.executable)
    {
        return false;
    }
    argv.get(1)
        .and_then(|entry| files.managed_node_launcher(target, entry))
        .zip(parent.script.as_deref())
        .is_some_and(|(launcher, script)| files.same_file(&launcher, script))
}

fn parent_dir(style: PathStyle, path: &str) -> Option<&str> {
    let name = style.file_name(path);
    if name.is_empty() {
        return None;
    }
    let head = &path[..path.len() - name.len()];
    let trimmed =
        head.trim_end_matches(|char| char == '/' || (style == PathStyle::Windows && char == '\\'));
    if trimmed.is_empty() {
        return (style == PathStyle::Unix && head.starts_with('/')).then_some("/");
    }
    Some(trimmed)
}

fn is_root(style: PathStyle, path: &str) -> bool {
    match style {
        PathStyle::Unix => path.trim_end_matches('/').is_empty(),
        PathStyle::Windows => {
            let normalized = style.normalize(path);
            let trimmed = normalized.trim_end_matches('\\');
            if trimmed.is_empty() || (trimmed.len() <= 2 && trimmed.ends_with(':')) {
                return true;
            }
            trimmed.strip_prefix("\\\\").is_some_and(|rest| {
                rest.split('\\')
                    .filter(|component| !component.is_empty())
                    .count()
                    <= 2
            })
        }
    }
}

fn install_folder(target: &str, style: PathStyle, files: &dyn FileView) -> Option<String> {
    let real = files.real_path(target)?;
    let folder = parent_dir(style, &real).and_then(|dir| parent_dir(style, dir))?;
    (!is_root(style, folder)).then(|| folder.to_owned())
}

fn exec_handoff(
    target: &str,
    executable: &str,
    exec_into: &[&str],
    style: PathStyle,
    files: &dyn FileView,
) -> bool {
    let name = stem(executable, style);
    if !exec_into
        .iter()
        .any(|declared| style.same_name(&name, declared))
    {
        return false;
    }
    let Some(folder) = install_folder(target, style, files) else {
        return false;
    };
    files
        .real_path(executable)
        .is_some_and(|owner| style.is_inside(&folder, &owner))
}

pub fn check_program(
    program: &str,
    facts: &OwnerFacts,
    style: PathStyle,
    files: &dyn FileView,
    exec_into: &[&str],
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
    let is_program = |candidate: &str| {
        let target = target_of(candidate, files);
        owner_runs(&target, facts, style, files)
            || managed_node_parent(&target, facts, style, files)
            || facts
                .parent_program(0)
                .is_some_and(|parent| parent_interprets(parent, &target, style, files))
            || exec_handoff(&target, executable, exec_into, style, files)
    };
    let program_path = resolve(program, facts, style, files, &is_program)?;
    if !is_program(&program_path) {
        return Err(UntrustedReason::ProgramDiffers);
    }
    let target = target_of(&program_path, files);
    let managed_parent = managed_node_parent(&target, facts, style, files);
    let wrapped = parents.iter().enumerate().any(|(index, kind)| {
        *kind == ParentKind::Other
            && !(index == 0 && managed_parent)
            && !facts
                .parent_program(index)
                .is_some_and(|parent| parent_runs(parent, &target, style, files))
    });
    if wrapped {
        return Err(UntrustedReason::Wrapped);
    }
    Ok(ProgramCheck { program_path })
}
