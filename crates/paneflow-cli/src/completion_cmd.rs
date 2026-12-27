use std::io::{self, Write as _};
use std::sync::mpsc;
use std::time::Duration;

use clap::{Arg, Command, CommandFactory as _, Subcommand};
use paneflow_api::methods::workspace::{WorkspaceList, WorkspaceView};
use paneflow_host::{HostClient, protocol::ClientHello};
use serde_json::{Value, json};

use super::{Cli, EXIT_OK, EXIT_RUNTIME};

const HUNG_SERVER_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, Subcommand)]
pub(super) enum Shell {
    #[command(
        about = "Print Bash completion code",
        after_help = "Example:\n  source <(paneflow completion bash)"
    )]
    Bash,
    #[command(
        about = "Print Zsh completion code",
        after_help = "Example:\n  autoload -Uz compinit\n  compinit\n  source <(paneflow completion zsh)"
    )]
    Zsh,
    #[command(
        about = "Print Fish completion code",
        after_help = "Example:\n  paneflow completion fish | source"
    )]
    Fish,
    #[command(
        name = "powershell",
        about = "Print PowerShell completion code",
        after_help = "Example:\n  paneflow completion powershell | Out-String | Invoke-Expression"
    )]
    Pwsh,
    #[command(
        about = "Print Nushell completion code",
        after_help = "Example:\n  paneflow completion nu | save -f paneflow-completion.nu\n  source paneflow-completion.nu"
    )]
    Nu,
}

pub(super) fn emit(shell: Option<Shell>) -> i32 {
    let Some(shell) = shell else {
        let mut cli = Cli::command();
        return cli
            .find_subcommand_mut("completion")
            .map_or(EXIT_RUNTIME, |command| match command.print_help() {
                Ok(()) => EXIT_OK,
                Err(_) => EXIT_RUNTIME,
            });
    };
    let script = match shell {
        Shell::Bash => include_str!("completion/bash.sh"),
        Shell::Zsh => include_str!("completion/zsh.zsh"),
        Shell::Fish => include_str!("completion/fish.fish"),
        Shell::Pwsh => include_str!("completion/powershell.ps1"),
        Shell::Nu => include_str!("completion/nu.nu"),
    };
    match io::stdout().write_all(script.replace("\r\n", "\n").as_bytes()) {
        Ok(()) => EXIT_OK,
        Err(_) => EXIT_RUNTIME,
    }
}

pub(super) fn complete(words: &[String]) -> i32 {
    let definition = command_definition();
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    let candidates = candidates(&definition, &words, live_names);
    let mut output = io::stdout().lock();
    for candidate in candidates {
        if writeln!(output, "{candidate}").is_err() {
            break;
        }
    }
    EXIT_OK
}

fn command_definition() -> Command {
    let mut command = Cli::command()
        .subcommand(
            Command::new("hooks")
                .disable_help_subcommand(true)
                .disable_help_flag(true)
                .subcommands([
                    Command::new("setup"),
                    Command::new("uninstall"),
                    Command::new("status"),
                ]),
        )
        .subcommand(
            Command::new("integrations")
                .disable_help_subcommand(true)
                .subcommands([
                    Command::new("list"),
                    Command::new("install")
                        .arg(Arg::new("runtime").index(1))
                        .arg(
                            Arg::new("force")
                                .long("force")
                                .action(clap::ArgAction::SetTrue),
                        ),
                    Command::new("remove").arg(Arg::new("runtime").index(1)),
                ]),
        );
    command.build();
    command
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Name {
    Workspace,
    Tab,
    Surface,
}

fn name_of(arg: &Arg, command: &Command) -> Option<Name> {
    match arg.get_id().as_str() {
        "workspace" if arg.get_index().is_some() => Some(Name::Workspace),
        "session" => Some(Name::Workspace),
        "window" => Some(Name::Tab),
        "block" | "beside" | "opener" => Some(Name::Surface),
        "target" if command.get_name() != "hosts" => Some(Name::Surface),
        "source" if matches!(command.get_name(), "move" | "swap") => Some(Name::Surface),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct Selection<'a> {
    workspace: Option<&'a str>,
    tab: Option<&'a str>,
    server: Option<&'a str>,
}

impl<'a> Selection<'a> {
    fn record(&mut self, arg: &Arg, word: &'a str) {
        let word = word
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .or_else(|| {
                word.strip_prefix('\'')
                    .and_then(|value| value.strip_suffix('\''))
            })
            .unwrap_or(word);
        match arg.get_id().as_str() {
            "workspace" | "session" => self.workspace = Some(word),
            "window" => self.tab = Some(word),
            "server" => self.server = Some(word),
            _ => {}
        }
    }
}

fn option<'a>(command: &'a Command, word: &str) -> Option<&'a Arg> {
    if let Some(long) = word.strip_prefix("--") {
        return command.get_arguments().find(|arg| {
            arg.get_long() == Some(long)
                || arg
                    .get_all_aliases()
                    .is_some_and(|aliases| aliases.contains(&long))
        });
    }
    let mut letters = word.strip_prefix('-')?.chars();
    let short = letters.next()?;
    if letters.next().is_some() {
        return None;
    }
    command.get_arguments().find(|arg| {
        arg.get_short() == Some(short)
            || arg
                .get_all_short_aliases()
                .is_some_and(|aliases| aliases.contains(&short))
    })
}

fn positional(command: &Command, index: usize) -> Option<&Arg> {
    let mut offset = 0_usize;
    for arg in command.get_positionals() {
        offset = offset.saturating_add(arg.get_num_args().map_or(1, |range| range.max_values()));
        if index < offset {
            return Some(arg);
        }
    }
    None
}

fn candidates(
    root: &Command,
    words: &[&str],
    names: impl FnOnce(Name, &Selection<'_>) -> Vec<String>,
) -> Vec<String> {
    let (typed, before) = words
        .split_last()
        .map_or(("", &[][..]), |(&last, before)| (last, before));
    let mut command = root;
    let mut position = 0;
    let mut waiting = None;
    let mut selection = Selection::default();
    for &word in before {
        if word == "--" {
            return Vec::new();
        }
        if let Some(arg) = waiting.take() {
            selection.record(arg, word);
        } else if let Some((flag, value)) = word.split_once('=')
            && let Some(arg) = option(command, flag)
        {
            selection.record(arg, value);
        } else if let Some(arg) = option(command, word) {
            waiting = arg.get_action().takes_values().then_some(arg);
        } else if let Some(subcommand) = command.find_subcommand(word) {
            command = subcommand;
            position = 0;
        } else if let Some(arg) = positional(command, position) {
            if arg.is_trailing_var_arg_set() {
                return Vec::new();
            }
            selection.record(arg, word);
            position += 1;
        }
    }

    let mut lead = None;
    let mut prefix = typed;
    let mut value = waiting;
    if value.is_none() {
        if let Some((flag, right)) = typed.split_once('=')
            && let Some(arg) = option(command, flag).filter(|arg| arg.get_action().takes_values())
        {
            lead = Some(flag);
            prefix = right;
            value = Some(arg);
        } else if !typed.starts_with('-') {
            value = positional(command, position);
        }
    }
    let mut results = Vec::new();
    if let Some(arg) = value {
        results.extend(
            arg.get_possible_values()
                .into_iter()
                .filter(|value| !value.is_hide_set())
                .map(|value| value.get_name().to_owned()),
        );
        if let Some(name) = name_of(arg, command) {
            results.extend(names(name, &selection));
        }
    }
    if waiting.is_none() && lead.is_none() {
        if !typed.starts_with('-') {
            results.extend(
                command
                    .get_subcommands()
                    .filter(|sub| !sub.is_hide_set())
                    .flat_map(|sub| {
                        std::iter::once(sub.get_name()).chain(sub.get_visible_aliases())
                    })
                    .map(str::to_owned),
            );
        }
        if typed.is_empty() || typed.starts_with('-') {
            for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
                results.extend(
                    arg.get_long_and_visible_aliases()
                        .into_iter()
                        .flatten()
                        .map(|name| format!("--{name}")),
                );
                results.extend(
                    arg.get_short_and_visible_aliases()
                        .into_iter()
                        .flatten()
                        .map(|name| format!("-{name}")),
                );
            }
        }
    }
    let prefix = prefix
        .strip_prefix(['\'', '"'])
        .unwrap_or(prefix)
        .to_lowercase();
    results.retain(|name| {
        !name.is_empty()
            && !name.chars().any(char::is_control)
            && name.to_lowercase().starts_with(&prefix)
    });
    results.sort();
    results.dedup();
    if let Some(flag) = lead {
        for result in &mut results {
            *result = format!("{flag}={result}");
        }
    }
    results
}

fn live_names(kind: Name, selected: &Selection<'_>) -> Vec<String> {
    let server = selected
        .server
        .map(str::to_owned)
        .or_else(|| std::env::var(paneflow_home::SERVER_ENV).ok());
    let endpoint = match server.as_deref() {
        Some(server) if !server.is_empty() => {
            let own = paneflow_home::reserved_host_endpoint();
            paneflow_home::honored_endpoint_override(
                paneflow_home::server_endpoint_from_url(server),
                own.as_deref(),
            )
        }
        _ => paneflow_home::host_endpoint_path_for_current_home(),
    };
    let Some(endpoint) = endpoint else {
        return Vec::new();
    };
    let workspace = selected.workspace.map(str::to_owned);
    let tab = selected.tab.map(str::to_owned);
    let (answer, answered) = mpsc::channel();
    let asked = std::thread::Builder::new()
        .name("paneflow-cli-completion".into())
        .spawn(move || {
            let selected = Selection {
                workspace: workspace.as_deref(),
                tab: tab.as_deref(),
                server: None,
            };
            let _ = answer.send(query_names(&endpoint, kind, &selected));
        });
    if asked.is_err() {
        return Vec::new();
    }
    answered
        .recv_timeout(HUNG_SERVER_DEADLINE)
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn query_names(
    endpoint: &std::path::Path,
    kind: Name,
    selected: &Selection<'_>,
) -> Option<Vec<String>> {
    let hello = ClientHello::local("paneflow-cli-completion");
    let mut client = HostClient::connect_within(endpoint, &hello, HUNG_SERVER_DEADLINE).ok()?;
    let mut read = |method, params| {
        client
            .call_within(method, params, HUNG_SERVER_DEADLINE)
            .ok()
    };
    names_from_view(kind, selected, &mut read)
}

fn names_from_view(
    kind: Name,
    selected: &Selection<'_>,
    read: &mut impl FnMut(&'static str, Value) -> Option<Value>,
) -> Option<Vec<String>> {
    let list: WorkspaceList = serde_json::from_value(read("workspace.list", json!({}))?).ok()?;
    if kind == Name::Workspace {
        return Some(
            list.workspaces
                .into_iter()
                .map(|workspace| workspace.title)
                .collect(),
        );
    }
    let workspace = match selected.workspace {
        Some(name) => list.workspaces.iter().find(|workspace| {
            workspace.title.eq_ignore_ascii_case(name)
                || matches_id(name, "workspace:", workspace.workspace_id)
        })?,
        None => list
            .workspaces
            .iter()
            .find(|workspace| workspace.active)
            .or_else(|| list.workspaces.first())?,
    };
    let view: WorkspaceView = serde_json::from_value(read(
        "workspace.view",
        json!({"workspace_id":workspace.workspace_id}),
    )?)
    .ok()?;
    if kind == Name::Tab {
        return Some(
            view.tabs
                .into_iter()
                .map(|tab| {
                    tab.name
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| format!("tab:{}", tab.tab_id))
                })
                .collect(),
        );
    }
    Some(
        view.tabs
            .into_iter()
            .filter(|tab| {
                selected.tab.is_none_or(|name| {
                    tab.name
                        .as_deref()
                        .is_some_and(|label| label.eq_ignore_ascii_case(name))
                        || matches_id(name, "tab:", tab.tab_id)
                })
            })
            .flat_map(|tab| tab.panes)
            .map(|pane| {
                pane.surface
                    .name
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| format!("surface:{}", pane.surface.surface_id))
            })
            .collect(),
    )
}

fn matches_id(value: &str, prefix: &str, id: u64) -> bool {
    value.strip_prefix(prefix).unwrap_or(value).parse::<u64>() == Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_definitions<'a>(root: &'a Command, current: &'a Command, path: &mut Vec<&'a str>) {
        let mut query = path.clone();
        query.push("");
        let offered = candidates(root, &query, |_, _| Vec::new());
        for arg in current.get_arguments().filter(|arg| !arg.is_hide_set()) {
            if let Some(long) = arg.get_long() {
                assert!(
                    offered.contains(&format!("--{long}")),
                    "missing flag {long} for {path:?}"
                );
            }
            if let Some(short) = arg.get_short() {
                assert!(
                    offered.contains(&format!("-{short}")),
                    "missing flag {short} for {path:?}"
                );
            }
        }
        for sub in current.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            assert!(
                offered.iter().any(|name| name == sub.get_name()),
                "missing command {:?} {}",
                path,
                sub.get_name()
            );
            path.push(sub.get_name());
            check_definitions(root, sub, path);
            path.pop();
        }
    }

    #[test]
    fn completion_reaches_each_visible_command_and_flag() {
        let definition = command_definition();
        check_definitions(&definition, &definition, &mut Vec::new());
        for (verb, _) in super::super::EXTERNAL_VERBS {
            assert!(definition.find_subcommand(verb).is_some());
        }
    }

    #[test]
    fn completion_does_not_read_live_names_when_completing_flags_or_shell_values() {
        let definition = command_definition();
        let offline = |_, _: &Selection<'_>| panic!("a static completion requested a server");
        assert_eq!(
            candidates(&definition, &["block", "move", "--spl"], offline),
            ["--split"]
        );
        assert_eq!(
            candidates(&definition, &["run", "--split=a"], offline),
            ["--split=above"]
        );
        assert!(candidates(&definition, &["run", "--", "--wait"], offline).is_empty());
    }

    #[test]
    fn completion_accepts_a_quoted_scope_and_a_partial_quoted_name() {
        let definition = command_definition();
        let words = [
            "run",
            "--session",
            "\"Workspace Alpha\"",
            "--window",
            "\"Wi",
        ];
        let offered = candidates(&definition, &words, |kind, selection| {
            assert_eq!(kind, Name::Tab);
            assert_eq!(selection.workspace, Some("Workspace Alpha"));
            vec!["Window Alpha".into(), "Unrelated".into()]
        });
        assert_eq!(offered, ["Window Alpha"]);
    }
}
