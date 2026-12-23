use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::config::{lenient_opt_bool, lenient_opt_string};
use super::PaneFlowConfig;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_opt_string"
    )]
    pub name: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_opt_string"
    )]
    pub command: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_opt_bool"
    )]
    pub admin: Option<bool>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_opt_bool"
    )]
    pub disabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    pub id: String,
    pub name: String,
    pub command: String,
    pub admin: bool,
    pub builtin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellInvocation {
    PlatformDefault,
    Found { program: String, args: Vec<String> },
    Missing { command: String },
}

struct BuiltinShell {
    id: &'static str,
    name: &'static str,
    command: &'static str,
    admin: bool,
}

const fn builtin(id: &'static str, name: &'static str, command: &'static str) -> BuiltinShell {
    BuiltinShell {
        id,
        name,
        command,
        admin: false,
    }
}

#[cfg(windows)]
const fn builtin_admin(
    id: &'static str,
    name: &'static str,
    command: &'static str,
) -> BuiltinShell {
    BuiltinShell {
        id,
        name,
        command,
        admin: true,
    }
}

const LATEST_POWERSHELL: &str = "powershell";

#[cfg(windows)]
const BUILTIN_SHELLS: &[BuiltinShell] = &[
    builtin("cmd", "Command Prompt", "cmd.exe"),
    builtin(LATEST_POWERSHELL, "PowerShell", LATEST_POWERSHELL),
    builtin("wsl", "WSL", "wsl.exe"),
    builtin("git_bash", "Git Bash", "bash.exe"),
    builtin_admin("cmd_admin", "Command Prompt (Admin)", "cmd.exe"),
    builtin_admin("powershell_admin", "PowerShell (Admin)", LATEST_POWERSHELL),
    builtin_admin("wsl_admin", "WSL (Admin)", "wsl.exe"),
];

#[cfg(not(windows))]
const BUILTIN_SHELLS: &[BuiltinShell] = &[
    builtin("zsh", "zsh", "zsh"),
    builtin("bash", "bash", "bash"),
    builtin("sh", "sh", "/bin/sh"),
    builtin("fish", "fish", "fish"),
];

fn filled(text: Option<&String>) -> Option<String> {
    text.map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

pub fn split_command_line(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part: Option<String> = None;
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => part.get_or_insert_default().push(ch),
            None if ch == '"' || (ch == '\'' && part.is_none()) => {
                quote = Some(ch);
                part.get_or_insert_default();
            }
            None if ch.is_whitespace() => parts.extend(part.take()),
            None => part.get_or_insert_default().push(ch),
        }
    }
    parts.extend(part);
    parts
}

fn invocation_of(
    command: &str,
    listed: bool,
    usable: &impl Fn(&str) -> Option<String>,
) -> ShellInvocation {
    let find = |program: &str| {
        let newest = (listed && program == LATEST_POWERSHELL && cfg!(windows))
            .then(|| usable("pwsh"))
            .flatten();
        newest.or_else(|| usable(program))
    };
    if let Some(program) = find(command) {
        return ShellInvocation::Found {
            program,
            args: Vec::new(),
        };
    }
    let mut parts = split_command_line(command).into_iter();
    match parts.next().and_then(|program| find(&program)) {
        Some(program) => ShellInvocation::Found {
            program,
            args: parts.collect(),
        },
        None => ShellInvocation::Missing {
            command: command.to_string(),
        },
    }
}

impl Shell {
    pub fn invocation(&self, usable: impl Fn(&str) -> Option<String>) -> ShellInvocation {
        invocation_of(&self.command, true, &usable)
    }

    pub fn program_label(&self) -> String {
        let program = split_command_line(&self.command)
            .into_iter()
            .next()
            .unwrap_or_default();
        program
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&program)
            .to_string()
    }
}

impl PaneFlowConfig {
    pub fn listed_shells(&self) -> Vec<Shell> {
        let builtins = BUILTIN_SHELLS.iter().map(|shell| {
            let entry = self.shells.get(shell.id);
            let shown = Shell {
                id: shell.id.to_string(),
                name: entry
                    .and_then(|entry| filled(entry.name.as_ref()))
                    .unwrap_or_else(|| shell.name.to_string()),
                command: entry
                    .and_then(|entry| filled(entry.command.as_ref()))
                    .unwrap_or_else(|| shell.command.to_string()),
                admin: cfg!(windows) && entry.and_then(|entry| entry.admin).unwrap_or(shell.admin),
                builtin: true,
            };
            (shown, entry)
        });
        let added = self
            .shells
            .iter()
            .filter(|(id, _)| !is_builtin(id))
            .filter_map(|(id, entry)| {
                let command = filled(entry.command.as_ref())?;
                let shown = Shell {
                    id: id.clone(),
                    name: filled(entry.name.as_ref()).unwrap_or_else(|| id.clone()),
                    command,
                    admin: cfg!(windows) && entry.admin.unwrap_or(false),
                    builtin: false,
                };
                Some((shown, Some(entry)))
            });
        builtins
            .chain(added)
            .filter(|(_, entry)| !entry.is_some_and(|entry| entry.disabled == Some(true)))
            .map(|(shell, _)| shell)
            .collect()
    }

    pub fn listed_shell(&self, id: &str) -> Option<Shell> {
        self.listed_shells()
            .into_iter()
            .find(|shell| shell.id == id)
    }

    pub fn shell_invocation(
        &self,
        requested: Option<&str>,
        usable: impl Fn(&str) -> Option<String>,
    ) -> ShellInvocation {
        let requested = requested
            .and_then(|id| self.listed_shell(id))
            .filter(|shell| !shell.admin);
        if let Some(shell) = requested {
            return shell.invocation(usable);
        }
        let Some(default) = filled(self.default_shell.as_ref()) else {
            return ShellInvocation::PlatformDefault;
        };
        match self.listed_shell(&default) {
            Some(shell) if shell.admin => ShellInvocation::PlatformDefault,
            Some(shell) => shell.invocation(usable),
            None => invocation_of(&default, false, &usable),
        }
    }

    pub fn shells_with(&self, shell: &Shell) -> BTreeMap<String, ShellConfig> {
        let mut shells = self.shells.clone();
        shells.insert(
            shell.id.clone(),
            ShellConfig {
                name: Some(shell.name.clone()),
                command: Some(shell.command.clone()),
                admin: Some(shell.admin),
                disabled: None,
            },
        );
        shells
    }

    pub fn shells_without(&self, id: &str) -> BTreeMap<String, ShellConfig> {
        let mut shells = self.shells.clone();
        if is_builtin(id) {
            shells.entry(id.to_string()).or_default().disabled = Some(true);
        } else {
            shells.remove(id);
        }
        shells
    }

    pub fn new_shell_id(&self, name: &str) -> String {
        let mut base = String::new();
        for ch in name.trim().chars().flat_map(char::to_lowercase) {
            if ch.is_alphanumeric() {
                base.push(ch);
            } else if !base.is_empty() && !base.ends_with('_') {
                base.push('_');
            }
        }
        let base = match base.trim_end_matches('_') {
            "" => "shell",
            base => base,
        };
        let taken: BTreeSet<&str> = BUILTIN_SHELLS
            .iter()
            .map(|shell| shell.id)
            .chain(self.shells.keys().map(String::as_str))
            .collect();
        std::iter::once(base.to_string())
            .chain((2..).map(|number| format!("{base}_{number}")))
            .find(|id| !taken.contains(id.as_str()))
            .unwrap_or_else(|| base.to_string())
    }
}

fn is_builtin(id: &str) -> bool {
    BUILTIN_SHELLS.iter().any(|shell| shell.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(json: serde_json::Value) -> PaneFlowConfig {
        serde_json::from_value(json).expect("a config")
    }

    fn found(program: &str, args: &[&str]) -> ShellInvocation {
        ShellInvocation::Found {
            program: program.to_string(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
        }
    }

    #[test]
    fn a_command_line_splits_on_spaces_outside_quotes_and_keeps_backslashes() {
        assert_eq!(
            split_command_line(r#""C:\Program Files\Git\bin\bash.exe" --login -i"#),
            [r"C:\Program Files\Git\bin\bash.exe", "--login", "-i"]
        );
        assert_eq!(
            split_command_line(r#"a "" 'b c' d'e"#),
            ["a", "", "b c", "d'e"]
        );
        assert!(split_command_line("  ").is_empty());
    }

    #[test]
    fn a_default_shell_path_with_spaces_works_without_quotes() {
        let path = r"C:\Program Files\Git\bin\bash.exe";
        let config = config(serde_json::json!({ "default_shell": path }));
        let usable = |program: &str| (program == path).then(|| program.to_string());
        assert_eq!(config.shell_invocation(None, usable), found(path, &[]));
    }

    #[test]
    fn an_added_shell_runs_by_id_and_keeps_its_arguments() {
        let config = config(serde_json::json!({
            "default_shell": "box",
            "shells": { "box": { "name": "Box", "command": "ssh box -t" } }
        }));
        let usable = |program: &str| (program == "ssh").then(|| "/bin/ssh".to_string());
        assert_eq!(
            config.shell_invocation(None, usable),
            found("/bin/ssh", &["box", "-t"])
        );
        assert_eq!(
            config.shell_invocation(Some("gone"), usable),
            found("/bin/ssh", &["box", "-t"]),
            "an unknown shell falls back to the default one"
        );
    }

    #[test]
    fn removing_hides_a_built_in_shell_and_deletes_an_added_one() {
        let mut config = config(serde_json::json!({
            "shells": { "box": { "name": "Box", "command": "ssh box" } }
        }));
        let builtin = config.listed_shells()[0].id.clone();
        config.shells = config.shells_without(&builtin);
        config.shells = config.shells_without("box");
        assert!(config.listed_shell(&builtin).is_none());
        assert_eq!(config.shells.keys().collect::<Vec<_>>(), [&builtin]);
        config.shells.clear();
        assert!(config.listed_shell(&builtin).is_some());
    }

    #[test]
    fn a_new_shell_never_takes_the_id_of_another() {
        let mut config = PaneFlowConfig::default();
        let builtin = config.listed_shells()[0].id.clone();
        assert_eq!(config.new_shell_id(&builtin), format!("{builtin}_2"));
        assert_eq!(config.new_shell_id("My Box!"), "my_box");
        config
            .shells
            .insert("my_box".into(), ShellConfig::default());
        assert_eq!(config.new_shell_id("My Box!"), "my_box_2");
        assert_eq!(config.new_shell_id("***"), "shell");
    }

    #[cfg(windows)]
    #[test]
    fn the_listed_powershell_prefers_version_7_and_an_admin_shell_never_opens_in_a_pane() {
        let config = PaneFlowConfig::default();
        let both = |program: &str| Some(program.to_string());
        let old = |program: &str| (program != "pwsh").then(|| program.to_string());
        assert_eq!(
            config.shell_invocation(Some("powershell"), both),
            found("pwsh", &[])
        );
        assert_eq!(
            config.shell_invocation(Some("powershell"), old),
            found("powershell", &[])
        );
        assert_eq!(
            config.shell_invocation(Some("cmd_admin"), both),
            ShellInvocation::PlatformDefault
        );
    }
}
