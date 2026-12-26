use clap::{ArgAction, Args, Subcommand};
use paneflow_api::methods::target::{ResolveParams, TargetKind, TargetScope};
use paneflow_api::methods::workspace::{WorkspaceList, WorkspaceView};
use paneflow_program_resume::escape_for_display;
use serde_json::{Value, json};

use super::server::Server;
use super::{CliError, EXIT_OK, print_json, selector};

#[derive(Debug, Args)]
pub(super) struct ListOutput {
    #[arg(long, conflicts_with = "quiet", help = "Print JSON")]
    pub json: bool,
    #[arg(long, short, help = "Print only IDs, one per line")]
    pub quiet: bool,
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", help = "Use short names for IDs")]
    pub short: Option<bool>,
}

impl ListOutput {
    pub fn short(&self) -> bool {
        self.short.unwrap_or(false)
    }
}

#[derive(Debug, Subcommand)]
pub(super) enum SessionCommand {
    #[command(about = "Create a workspace with a terminal")]
    New(NewWorkspace),
    #[command(name = "ls", visible_alias = "list", about = "List workspaces")]
    List(ListOutput),
    #[command(about = "Show a workspace, its tabs, and its clients")]
    Inspect {
        session: Option<String>,
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Rename a workspace")]
    Rename {
        #[arg(required = true, num_args = 1..=2, value_names = ["SESSION", "LABEL"])]
        target_and_label: Vec<String>,
    },
    #[command(about = "Reorder a workspace")]
    Move {
        session: String,
        #[command(flatten)]
        position: Position,
    },
    #[command(about = "Close workspaces and stop their programs")]
    Kill {
        #[arg(required = true)]
        sessions: Vec<String>,
    },
}

#[derive(Debug, Args)]
#[group(multiple = false)]
pub(super) struct Position {
    #[arg(long, help = "Place immediately before this target")]
    before: Option<String>,
    #[arg(long, help = "Place immediately after this target")]
    after: Option<String>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..), help = "Move to this one-based position")]
    index: Option<u64>,
}

#[derive(Debug, Args)]
pub(super) struct WindowScope {
    #[arg(
        short,
        long,
        visible_alias = "workspace",
        help = "Select the workspace by ID, name, or position"
    )]
    pub session: Option<String>,
}

#[derive(Debug, Args)]
pub(super) struct StartTerminal {
    #[command(flatten)]
    terminal: super::run_cmd::TerminalArgs,
    #[arg(long, help = "Run on this saved host")]
    host: Option<String>,
    #[arg(long, help = "Print the result as JSON")]
    json: bool,
    #[arg(last = true, value_name = "COMMAND", num_args = 1..)]
    command: Vec<String>,
}

#[derive(Debug, Args)]
pub(super) struct NewWorkspace {
    #[arg(value_name = "LABEL", conflicts_with = "name")]
    label: Option<String>,
    #[arg(long, help = "Workspace title")]
    name: Option<String>,
    #[arg(long, conflicts_with_all = ["host", "command", "window", "env", "interactive", "shell", "keep_open"], help = "Space to create the workspace in, by name or ID")]
    space: Option<String>,
    #[arg(long, help = "Label the first tab")]
    window: Option<String>,
    #[command(flatten)]
    start: StartTerminal,
}

#[derive(Debug, Subcommand)]
pub(super) enum WindowCommand {
    #[command(about = "Open a tab with a terminal")]
    New {
        label: Option<String>,
        #[command(flatten)]
        scope: WindowScope,
        #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value_t = true, action = ArgAction::Set, help = "Make the new tab active")]
        focus: bool,
        #[command(flatten)]
        start: StartTerminal,
    },
    #[command(name = "ls", visible_alias = "list", about = "List tabs")]
    List {
        #[command(flatten)]
        scope: WindowScope,
        #[arg(
            long,
            conflicts_with = "session",
            help = "List tabs in every workspace"
        )]
        all: bool,
        #[command(flatten)]
        output: ListOutput,
    },
    #[command(about = "Show a tab and its panes")]
    Inspect {
        window: Option<String>,
        #[command(flatten)]
        scope: WindowScope,
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Focus a tab, next, or prev")]
    Focus {
        window: Option<String>,
        #[command(flatten)]
        scope: WindowScope,
        #[arg(long, help = "Wrap next or prev at the ends")]
        wrap: bool,
    },
    #[command(about = "Rename a tab")]
    Rename {
        #[arg(required = true, num_args = 1..=2, value_names = ["WINDOW", "LABEL"])]
        target_and_label: Vec<String>,
        #[command(flatten)]
        scope: WindowScope,
    },
    #[command(about = "Close tabs and stop their programs")]
    Close {
        #[arg(required = true)]
        windows: Vec<String>,
        #[command(flatten)]
        scope: WindowScope,
    },
    #[command(about = "Reorder a tab or move it to another workspace")]
    Move {
        window: Option<String>,
        #[command(flatten)]
        scope: WindowScope,
        #[command(flatten)]
        position: Position,
        #[arg(long, value_name = "SESSION", help = "Move into this workspace")]
        to: Option<String>,
        #[arg(long, requires = "to", help = "Focus the tab in its destination")]
        focus: bool,
    },
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, CliError> {
    serde_json::from_value(value).map_err(|error| {
        CliError::runtime(format!("the server returned an invalid layout: {error}"))
    })
}

fn workspaces(server: &Server) -> Result<WorkspaceList, CliError> {
    decode(server.call("workspace.list", json!({}))?)
}

fn workspace(server: &Server, query: Option<&str>) -> Result<u64, CliError> {
    if let Some(query) = query {
        selector::check(query)?;
    }
    super::resolve_cmd::one(server, TargetKind::Workspace, query.unwrap_or_default())?
        .workspace_id
        .ok_or_else(|| CliError::runtime("the server returned a workspace without an ID"))
}

fn view(server: &Server, workspace_id: u64) -> Result<WorkspaceView, CliError> {
    decode(server.call("workspace.view", json!({ "workspace_id": workspace_id }))?)
}

fn tab(server: &Server, workspace_id: u64, query: Option<&str>) -> Result<u64, CliError> {
    if let Some(query) = query {
        selector::check(query)?;
    }
    let mut results = selector::ask(
        server,
        &ResolveParams {
            kinds: vec![TargetKind::Tab],
            queries: vec![query.unwrap_or_default().to_owned()],
            context: None,
            scope: Some(TargetScope {
                workspace: Some(format!("workspace:{workspace_id}")),
                tab: None,
            }),
        },
    )?;
    let result = results.remove(0);
    result
        .target
        .as_ref()
        .and_then(|target| target.tab_id)
        .ok_or_else(|| selector::failure("tab", &result))
}

fn apply(server: &Server, ops: Vec<Value>) -> Result<Value, CliError> {
    server.call("layout.apply", json!({ "ops": ops }))
}

fn name(prefix: &str, id: u64, compact: bool) -> String {
    if compact {
        id.to_string()
    } else {
        format!("{prefix}:{id}")
    }
}

fn numbered(position: u64, count: usize) -> usize {
    usize::try_from(position - 1)
        .unwrap_or(usize::MAX)
        .min(count)
}

fn placement(
    position: Position,
    moving: u64,
    order: &[u64],
    mut resolve: impl FnMut(&str) -> Result<u64, CliError>,
    allow_end: bool,
) -> Result<(Option<u64>, Option<usize>), CliError> {
    if let Some(target) = position.before.as_deref().or(position.after.as_deref()) {
        let anchor = resolve(target)?;
        if anchor == moving {
            return Err(CliError::target("the target and its anchor are the same"));
        }
        let index = order
            .iter()
            .position(|&id| id == anchor)
            .ok_or_else(|| CliError::target("the anchor is no longer in the destination"))?;
        if position.before.is_some() {
            return Ok((Some(anchor), None));
        }
        return Ok((
            order[index + 1..].iter().copied().find(|&id| id != moving),
            None,
        ));
    }
    if let Some(index) = position.index {
        return Ok((None, Some(numbered(index, order.len()))));
    }
    if allow_end {
        Ok((None, None))
    } else {
        Err(CliError::runtime("specify --before, --after, or --index"))
    }
}

pub(super) fn session(server: &Server, command: SessionCommand) -> Result<i32, CliError> {
    match command {
        SessionCommand::New(args) => return create_workspace(server, args, false),
        SessionCommand::List(output) => {
            let listed = workspaces(server)?;
            if output.json {
                print_json(&json!(listed))?;
            } else {
                for row in listed.workspaces {
                    let id = name("workspace", row.workspace_id, output.short());
                    if output.quiet {
                        println!("{id}");
                    } else {
                        println!("{id}\t{}", escape_for_display(&row.title));
                    }
                }
            }
        }
        SessionCommand::Inspect {
            session,
            json: as_json,
        } => {
            let id = workspace(server, session.as_deref())?;
            let view = view(server, id)?;
            let clients = server.call("client.list", json!({ "workspace_id": id }))?;
            if as_json {
                print_json(&json!({ "workspace": view, "clients": clients["clients"] }))?;
            } else {
                println!("Workspace {}: {}", id, escape_for_display(&view.title));
                for tab in view.tabs {
                    println!(
                        "{}\t{}",
                        name("tab", tab.tab_id, false),
                        escape_for_display(tab.name.as_deref().unwrap_or_default())
                    );
                }
                if let Some(clients) = clients["clients"].as_array() {
                    for client in clients {
                        println!("{}", super::client_cmd::line(client));
                    }
                }
            }
        }
        SessionCommand::Rename { target_and_label } => {
            let (session, label) = rename_arguments(&target_and_label)?;
            let id = workspace(server, session)?;
            apply(
                server,
                vec![json!({ "op": "rename_workspace", "workspace": id, "title": label })],
            )?;
        }
        SessionCommand::Move { session, position } => {
            let id = workspace(server, Some(&session))?;
            let order: Vec<_> = workspaces(server)?
                .workspaces
                .iter()
                .map(|row| row.workspace_id)
                .collect();
            let (before, to) = placement(
                position,
                id,
                &order,
                |target| workspace(server, Some(target)),
                false,
            )?;
            apply(
                server,
                vec![
                    json!({ "op": "reorder_workspace", "workspace": id, "before": before, "to": to }),
                ],
            )?;
        }
        SessionCommand::Kill { sessions } => {
            let ops = sessions
                .iter()
                .map(|session| workspace(server, Some(session)))
                .collect::<Result<std::collections::BTreeSet<_>, _>>()?
                .into_iter()
                .map(|id| json!({ "op": "close_workspace", "workspace": id, "focus": false }))
                .collect();
            apply(server, ops)?;
        }
    }
    Ok(EXIT_OK)
}

pub(super) fn window(server: &Server, command: WindowCommand) -> Result<i32, CliError> {
    match command {
        WindowCommand::New {
            label,
            scope,
            focus,
            start,
        } => {
            let id = workspace(server, scope.session.as_deref())?;
            let (options, host) = terminal_parameters(server, &start)?;
            let created = create_tab(server, id, label.as_deref(), focus, options, host)?;
            if start.json {
                print_json(&created)?;
            } else {
                println!("Opened tab {}.", created["tab_id"]);
            }
        }
        WindowCommand::List { scope, all, output } => {
            let ids = if all {
                workspaces(server)?
                    .workspaces
                    .into_iter()
                    .map(|row| row.workspace_id)
                    .collect()
            } else {
                vec![workspace(server, scope.session.as_deref())?]
            };
            let mut rows = Vec::new();
            for id in ids {
                let view = view(server, id)?;
                for (index, tab) in view.tabs.into_iter().enumerate() {
                    if output.json {
                        rows.push(json!({ "workspace_id": id, "tab_id": tab.tab_id, "position": index + 1, "name": tab.name, "active": view.active_tab_id == Some(tab.tab_id) }));
                    } else {
                        let id = name("tab", tab.tab_id, output.short());
                        if output.quiet {
                            println!("{id}");
                        } else {
                            println!(
                                "{id}\t{}",
                                escape_for_display(tab.name.as_deref().unwrap_or_default())
                            );
                        }
                    }
                }
            }
            if output.json {
                print_json(&json!({ "tabs": rows }))?;
            }
        }
        WindowCommand::Inspect {
            window,
            scope,
            json: as_json,
        } => {
            let workspace_id = workspace(server, scope.session.as_deref())?;
            let id = tab(server, workspace_id, window.as_deref())?;
            let view = view(server, workspace_id)?;
            let tab = view
                .tabs
                .iter()
                .find(|tab| tab.tab_id == id)
                .ok_or_else(|| CliError::target("the tab is no longer in this workspace"))?;
            if as_json {
                print_json(
                    &json!({ "workspace_id": workspace_id, "tab": tab, "active": view.active_tab_id == Some(id) }),
                )?;
            } else {
                println!(
                    "{}\t{}\t{} panes",
                    name("tab", id, false),
                    escape_for_display(tab.name.as_deref().unwrap_or_default()),
                    tab.panes.len()
                );
            }
        }
        WindowCommand::Focus {
            window,
            scope,
            wrap,
        } => {
            let workspace_id = workspace(server, scope.session.as_deref())?;
            if let Some(id) = focus_tab(server, workspace_id, window.as_deref(), wrap)? {
                apply(server, vec![json!({ "op": "select_tab", "tab": id })])?;
            }
        }
        WindowCommand::Rename {
            target_and_label,
            scope,
        } => {
            let (window, label) = rename_arguments(&target_and_label)?;
            let workspace_id = workspace(server, scope.session.as_deref())?;
            let id = tab(server, workspace_id, window)?;
            apply(
                server,
                vec![json!({ "op": "rename_tab", "tab": id, "name": label })],
            )?;
        }
        WindowCommand::Close { windows, scope } => {
            let workspace_id = workspace(server, scope.session.as_deref())?;
            let ops = windows
                .iter()
                .map(|window| tab(server, workspace_id, Some(window)))
                .collect::<Result<std::collections::BTreeSet<_>, _>>()?
                .into_iter()
                .map(|id| json!({ "op": "close_tab", "tab": id, "workspace": workspace_id }))
                .collect();
            apply(server, ops)?;
        }
        WindowCommand::Move {
            window,
            scope,
            position,
            to,
            focus,
        } => {
            let source = workspace(server, scope.session.as_deref())?;
            let id = tab(server, source, window.as_deref())?;
            let destination = to
                .as_deref()
                .map(|to| workspace(server, Some(to)))
                .transpose()?
                .unwrap_or(source);
            let order: Vec<_> = view(server, destination)?
                .tabs
                .iter()
                .map(|tab| tab.tab_id)
                .collect();
            let (before, index) = placement(
                position,
                id,
                &order,
                |target| tab(server, destination, Some(target)),
                to.is_some(),
            )?;
            let op = if source == destination {
                if focus {
                    return Err(CliError::target("--focus requires another workspace"));
                }
                let to = before
                    .and_then(|before| {
                        order
                            .iter()
                            .copied()
                            .filter(|&tab| tab != id)
                            .position(|tab| tab == before)
                    })
                    .or(index)
                    .unwrap_or(order.len().saturating_sub(1));
                json!({ "op": "reorder_tab", "tab": id, "to": to })
            } else {
                json!({ "op": "move_tab", "tab": id, "workspace": destination, "before": before, "index": index, "focus": focus })
            };
            apply(server, vec![op])?;
        }
    }
    Ok(EXIT_OK)
}

fn rename_arguments(args: &[String]) -> Result<(Option<&str>, &str), CliError> {
    match args {
        [label] => Ok((None, label)),
        [target, label] => Ok((Some(target), label)),
        _ => Err(CliError::target(
            "rename requires a label and accepts one target",
        )),
    }
}

fn focus_tab(
    server: &Server,
    workspace: u64,
    query: Option<&str>,
    wrap: bool,
) -> Result<Option<u64>, CliError> {
    let step = match query {
        Some("next") => 1,
        Some("prev" | "previous") => -1,
        _ if wrap => return Err(CliError::target("--wrap needs next or prev")),
        _ => return tab(server, workspace, query).map(Some),
    };
    let current = tab(server, workspace, None)?;
    let view = view(server, workspace)?;
    let at = view
        .tabs
        .iter()
        .position(|tab| tab.tab_id == current)
        .ok_or_else(|| CliError::target("the current tab is no longer in this workspace"))?;
    let len = view.tabs.len();
    let adjacent = match step {
        1 if at + 1 < len => at + 1,
        -1 if at > 0 => at - 1,
        1 if wrap => 0,
        -1 if wrap => len - 1,
        _ => return Ok(None),
    };
    Ok(Some(view.tabs[adjacent].tab_id))
}

const WORKSPACE_PLACEHOLDER: u64 = 1 << 52;
const TAB_PLACEHOLDER: u64 = WORKSPACE_PLACEHOLDER + 1;
const SLOT_PLACEHOLDER: u64 = WORKSPACE_PLACEHOLDER + 2;

fn terminal_parameters(
    server: &Server,
    start: &StartTerminal,
) -> Result<(Value, Option<String>), CliError> {
    let options = start.terminal.options(&start.command, false)?;
    let host = start
        .host
        .as_deref()
        .map(|name| super::surface_cmd::saved_host(server, name))
        .transpose()?;
    Ok((options, host))
}

fn allocated(result: &Value, id: u64) -> Result<u64, CliError> {
    result["ids"][id.to_string()]
        .as_u64()
        .ok_or_else(|| CliError::runtime("the server did not assign an ID to the new layout"))
}

pub(super) fn create_workspace(
    server: &Server,
    args: NewWorkspace,
    legacy: bool,
) -> Result<i32, CliError> {
    let name = args.name.as_deref().or(args.label.as_deref());
    if args.start.host.is_none()
        && !args.start.terminal.overrides_defaults()
        && args.start.command.is_empty()
        && args.window.is_none()
    {
        let result = super::control_cmds::create_workspace(
            server,
            name,
            args.start.terminal.cwd.as_deref(),
            args.space.as_deref(),
        )?;
        if legacy || args.start.json {
            print_json(&result)?;
        } else {
            println!("Opened workspace {}.", result["workspace_id"]);
        }
        return Ok(EXIT_OK);
    }

    let (options, host) = terminal_parameters(server, &args.start)?;
    let active_space = workspaces(server)?
        .workspaces
        .into_iter()
        .find(|row| row.active)
        .and_then(|row| row.space)
        .map(|space| space.id);
    let created = apply(
        server,
        vec![json!({
            "op": "create_workspace",
            "select": false,
            "workspace": {
                "id": WORKSPACE_PLACEHOLDER,
                "title": name.unwrap_or("Terminal"),
                "cwd": args.start.terminal.cwd.as_deref().unwrap_or_default(),
                "space": active_space,
                "durable_id": paneflow_config::schema::WorkspaceId::new(),
                "custom_buttons": [],
                "managed_worktrees": [],
                "tabs": [],
                "active_tab": 0
            }
        })],
    )?;
    let id = allocated(&created, WORKSPACE_PLACEHOLDER)?;
    let created = create_tab(server, id, args.window.as_deref(), true, options, host);
    match created {
        Ok(created) if legacy || args.start.json => print_json(&created)?,
        Ok(_) => println!("Opened workspace {id}."),
        Err(error) => {
            let _ = apply(
                server,
                vec![json!({ "op": "close_empty_workspace", "workspace": id })],
            );
            return Err(error);
        }
    }
    Ok(EXIT_OK)
}

fn create_tab(
    server: &Server,
    workspace: u64,
    label: Option<&str>,
    focus: bool,
    options: Value,
    host: Option<String>,
) -> Result<Value, CliError> {
    let surface = server.call(
        "surface.create",
        json!({
            "variant": "terminal.shell",
            "detached": true,
            "workspace_id": workspace,
            "options": options,
            "host": host
        }),
    )?;
    let id = surface["surface_id"]
        .as_u64()
        .ok_or_else(|| CliError::runtime("the server returned a surface without an ID"))?;
    let mut ops = vec![json!({
        "op": "place_surface",
        "surface": id,
        "place": {
            "at": "new_tab",
            "workspace": workspace,
            "tab": TAB_PLACEHOLDER,
            "slot": SLOT_PLACEHOLDER
        },
        "focus": focus
    })];
    if let Some(label) = label {
        ops.push(json!({ "op": "rename_tab", "tab": TAB_PLACEHOLDER, "name": label }));
    }
    let result = match apply(server, ops) {
        Ok(result) => result,
        Err(error) => {
            let _ = server.call("surface.close", json!({ "surface_id": id }));
            return Err(error);
        }
    };
    Ok(json!({
        "workspace_id": workspace,
        "tab_id": allocated(&result, TAB_PLACEHOLDER)?,
        "surface_id": id,
        "session": surface["session"],
    }))
}
