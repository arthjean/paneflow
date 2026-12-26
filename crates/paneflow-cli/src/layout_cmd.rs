use std::io::Write as _;

use clap::{Args, Subcommand, ValueEnum};
use paneflow_api::methods::target::{TargetCandidate, TargetKind};
use serde_json::{Value, json};

use super::run_cmd::{Scope, Split, call, slot};
use super::selector::Pane;
use super::server::Server;
use super::{CliError, EXIT_OK, print_json};

#[derive(Debug, Subcommand)]
pub(super) enum LayoutCommand {
    #[command(about = "Capture terminal output as text, HTML, or terminal escapes")]
    Capture(CaptureArgs),
    #[command(about = "Move a pane beside another pane")]
    Move(MoveArgs),
    #[command(about = "Exchange the positions of two panes")]
    Swap(SwapArgs),
    #[command(about = "Zoom a pane or restore the split layout")]
    Zoom(ZoomArgs),
    #[command(
        subcommand,
        about = "Create a surface of any type, or call what its type offers"
    )]
    Surface(super::surface_cmd::SurfaceCommand),
    #[command(subcommand, about = "Inspect and control blocks in the workspace")]
    Block(BlockCommand),
    #[command(about = "Give a targeted surface the keyboard focus")]
    Focus(FocusArgs),
}

pub(super) fn run(client: &Server, command: LayoutCommand) -> Result<i32, CliError> {
    match command {
        LayoutCommand::Capture(args) => capture(client, args),
        LayoutCommand::Move(args) => move_pane(client, args),
        LayoutCommand::Swap(args) => swap(client, args),
        LayoutCommand::Zoom(args) => zoom(client, args),
        LayoutCommand::Surface(command) => super::surface_cmd::run(client, command),
        LayoutCommand::Block(command) => block(client, command),
        LayoutCommand::Focus(args) => focus(client, args),
    }
}

#[derive(Debug, Subcommand)]
pub(super) enum BlockCommand {
    #[command(about = "List surfaces in the selected workspace or tab")]
    Ls(BlockListArgs),
    #[command(about = "Send text to a surface")]
    Send {
        #[command(flatten)]
        input: BlockInput,
        #[arg(long, help = "Submit the text after sending it")]
        submit: bool,
    },
    #[command(about = "Send a named keystroke to a surface")]
    SendKey {
        #[command(flatten)]
        input: BlockInput,
        #[arg(long, help = "Key event, press when omitted")]
        action: Option<super::send_cmd::Action>,
    },
    #[command(about = "Capture terminal output as text, HTML, or terminal escapes")]
    Capture(CaptureArgs),
    #[command(about = "Give a surface the keyboard focus")]
    Focus(FocusArgs),
    #[command(about = "Move a pane beside another pane")]
    Move(MoveArgs),
    #[command(about = "Exchange the positions of two panes")]
    Swap(SwapArgs),
    #[command(about = "Zoom a pane or restore the split layout")]
    Zoom(ZoomArgs),
    #[command(flatten)]
    Surface(super::surface_cmd::SurfaceCommand),
}

pub(super) fn block(client: &Server, command: BlockCommand) -> Result<i32, CliError> {
    match command {
        BlockCommand::Ls(args) => list_blocks(client, args),
        BlockCommand::Send { input, submit } => {
            let (target, text) = input.resolve(client)?;
            super::send_cmd::send(
                client,
                &target,
                &text,
                super::send_cmd::SendOptions {
                    submit,
                    ..super::send_cmd::SendOptions::polled_by(
                        &super::poll_profile::PollProfile::for_this_build(),
                    )
                },
                None,
            )
        }
        BlockCommand::SendKey { input, action } => {
            let (target, key) = input.resolve(client)?;
            super::send_cmd::key(
                client,
                &target,
                &key,
                super::selector::Reach::OwnWorkspaceFirst,
                None,
                action.map(Into::into),
            )
        }
        BlockCommand::Capture(args) => capture(client, args),
        BlockCommand::Focus(args) => focus(client, args),
        BlockCommand::Move(args) => move_pane(client, args),
        BlockCommand::Swap(args) => swap(client, args),
        BlockCommand::Zoom(args) => zoom(client, args),
        BlockCommand::Surface(command) => super::surface_cmd::run(client, command),
    }
}

#[derive(Debug, Args)]
pub(super) struct BlockInput {
    #[command(flatten)]
    scope: Scope,
    #[arg(
        long,
        short = 'b',
        help = "Target surface instead of the first positional argument"
    )]
    block: Option<String>,
    #[arg(help = "Target surface, or input when --block is given")]
    target_or_input: String,
    #[arg(
        required_unless_present = "block",
        conflicts_with = "block",
        help = "Text or named keystroke"
    )]
    input: Option<String>,
}

impl BlockInput {
    fn resolve(self, client: &Server) -> Result<(String, String), CliError> {
        let Self {
            scope,
            block,
            target_or_input,
            input,
        } = self;
        let (target, input) = match (block, input) {
            (Some(target), None) => (target, target_or_input),
            (None, Some(input)) => (target_or_input, input),
            _ => return Err(CliError::runtime("Supply a surface and a value.")),
        };
        let surface = scope
            .pick(client, TargetKind::Surface, &target)?
            .surface_id
            .ok_or_else(|| CliError::target("the target is outside the layout"))?;
        Ok((format!("surface:{surface}"), input))
    }
}

#[derive(Debug, Args)]
pub(super) struct BlockListArgs {
    #[command(flatten)]
    scope: Scope,
    #[arg(long, conflicts_with_all = ["session", "window"], help = "List surfaces in every workspace")]
    all: bool,
    #[arg(
        long,
        conflicts_with = "local",
        help = "List surfaces on this saved server"
    )]
    host: Option<String>,
    #[arg(long, help = "List only surfaces run by this server")]
    local: bool,
    #[arg(long, conflicts_with = "quiet", help = "Print the listing as JSON")]
    json: bool,
    #[arg(long, help = "Print only surface IDs")]
    quiet: bool,
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", help = "Use compact numeric IDs instead of typed IDs")]
    short: Option<bool>,
}

fn list_blocks(client: &Server, args: BlockListArgs) -> Result<i32, CliError> {
    use paneflow_api::methods::workspace::{WorkspaceList, WorkspaceView};

    let tab = args
        .scope
        .window
        .as_deref()
        .map(|name| args.scope.pick(client, TargetKind::Tab, name))
        .transpose()?;
    let workspace_id = if let Some(tab) = &tab {
        tab.workspace_id
    } else if let Some(name) = &args.scope.session {
        args.scope
            .pick(client, TargetKind::Workspace, name)?
            .workspace_id
    } else {
        None
    };
    let tab_id = tab.and_then(|tab| tab.tab_id);
    let host = args
        .host
        .as_deref()
        .map(|name| super::surface_cmd::saved_host(client, name))
        .transpose()?;
    let workspaces: WorkspaceList =
        serde_json::from_value(call(client, "workspace.list", json!({}))?)
            .map_err(|error| CliError::runtime(format!("invalid workspace list: {error}")))?;
    let listing = if args.all {
        super::read_cmds::listed_panes(client, super::selector::Reach::All)?
    } else if let Some(id) = workspace_id {
        call(client, "surface.list", json!({"workspace_id":id}))?
    } else {
        super::read_cmds::listed_panes(client, super::selector::Reach::OwnWorkspaceFirst)?
    };
    let active = workspaces.workspaces.iter().find(|row| row.active);
    let selected = workspace_id.or_else(|| {
        (!args.all)
            .then(|| {
                listing["scope_workspace_id"]
                    .as_u64()
                    .or_else(|| active.map(|row| row.workspace_id))
                    .or_else(|| workspaces.workspaces.first().map(|row| row.workspace_id))
            })
            .flatten()
    });
    let metadata = listing["surfaces"]
        .as_array()
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let mut surfaces = Vec::new();
    for row in workspaces
        .workspaces
        .iter()
        .filter(|row| selected.is_none_or(|id| id == row.workspace_id))
    {
        let view: WorkspaceView = serde_json::from_value(call(
            client,
            "workspace.view",
            json!({"workspace_id":row.workspace_id}),
        )?)
        .map_err(|error| CliError::runtime(format!("invalid workspace view: {error}")))?;
        for tab in view
            .tabs
            .into_iter()
            .filter(|tab| tab_id.is_none_or(|id| id == tab.tab_id))
        {
            for pane in tab.panes {
                let surface = pane.surface;
                if host
                    .as_ref()
                    .is_some_and(|host| surface.host.as_ref() != Some(host))
                    || (args.local && surface.host.is_some())
                {
                    continue;
                }
                let source = metadata.iter().copied().find(|record| {
                    if let Some(session) = record["session"].as_str() {
                        surface.session.as_deref() == Some(session)
                    } else {
                        record["surface_id"].as_u64() == Some(surface.surface_id)
                    }
                });
                let name = surface
                    .name
                    .as_deref()
                    .or_else(|| source.and_then(|record| record["name"].as_str()))
                    .unwrap_or(&surface.variant);
                surfaces.push(json!({
                    "surface_id":surface.surface_id,"name":name,
                    "title":source.map(|record| &record["title"]).and_then(Value::as_str).unwrap_or(name),
                    "cwd":source.and_then(|record| record["cwd"].as_str()),
                    "cmd":source.and_then(|record| record["cmd"].as_str()),
                    "workspace_id":view.workspace_id,"workspace":row.index,"scope":"layout",
                    "tab_id":tab.tab_id,"tab_title":tab.name,"space":row.space,
                    "sandboxed":source.is_some_and(|record| record["sandboxed"].as_bool() == Some(true)),
                    "detached":false,"host":surface.host,
                }));
            }
        }
    }
    let listing = json!({
        "pane_count":surfaces.len(),"workspace":active.map(|row| row.index),
        "scope_workspace_id":selected,"surfaces":surfaces,
    });
    if args.quiet {
        for row in surfaces {
            if let Some(id) = super::read_cmds::surface_name(&row, args.short.unwrap_or(true)) {
                println!("{id}");
            }
        }
    } else if args.json {
        print_json(&listing)?;
    } else {
        println!(
            "{}",
            super::read_cmds::surfaces_table(&listing, args.short.unwrap_or(true))
        );
    }
    Ok(EXIT_OK)
}

#[derive(Debug, Args)]
struct ScopedOutput {
    #[command(flatten)]
    scope: Scope,
    #[arg(long, help = "Print the result as JSON")]
    json: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum FocusMotion {
    Left,
    Right,
    Up,
    Down,
    Next,
    Previous,
}

#[derive(Debug, Args)]
pub(super) struct FocusArgs {
    #[command(flatten)]
    output: ScopedOutput,
    #[arg(help = super::TARGET_HELP, conflicts_with = "direction")]
    target: Option<String>,
    #[arg(long, help = "Move focus relative to the focused pane")]
    direction: Option<FocusMotion>,
    #[arg(
        long,
        requires = "direction",
        help = "Continue from the other edge when necessary"
    )]
    wrap: bool,
    #[arg(
        long,
        conflicts_with = "json",
        help = "Print a human-readable confirmation"
    )]
    human: bool,
}

impl ScopedOutput {
    fn surface(&self, client: &Server, name: &str) -> Result<TargetCandidate, CliError> {
        self.scope.pick(client, TargetKind::Surface, name)
    }

    fn slot(&self, client: &Server, name: &str) -> Result<u64, CliError> {
        let surface = self
            .surface(client, name)?
            .surface_id
            .ok_or_else(|| CliError::target("the target is outside the layout"))?;
        slot(client, surface)
    }

    fn report(&self, reply: &Value, message: impl std::fmt::Display) -> Result<i32, CliError> {
        if self.json {
            print_json(reply)?;
        } else {
            println!("{message}");
        }
        Ok(EXIT_OK)
    }
}

#[derive(Debug, Args)]
pub(super) struct ZoomArgs {
    #[command(flatten)]
    output: ScopedOutput,
    #[arg(help = "Surface to zoom, or the focused surface")]
    target: Option<String>,
    #[arg(short = 'b', long, conflicts_with = "target", help = "Target surface")]
    block: Option<String>,
    #[arg(long, conflicts_with = "off", help = "Zoom the surface")]
    on: bool,
    #[arg(long, help = "Restore the split layout")]
    off: bool,
}

#[derive(Debug, Args)]
pub(super) struct MoveArgs {
    #[command(flatten)]
    output: ScopedOutput,
    #[arg(help = "Surface in the pane to move")]
    source: String,
    #[arg(help = "Surface in the destination pane")]
    target: String,
    #[arg(
        long,
        default_value = "right",
        help = "Edge of the destination to place the pane at"
    )]
    split: Split,
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=99), help = "Percentage of the split for the moved pane")]
    ratio: Option<u8>,
}

#[derive(Debug, Args)]
pub(super) struct SwapArgs {
    #[command(flatten)]
    output: ScopedOutput,
    #[arg(help = "Surface in the first pane")]
    source: String,
    #[arg(help = "Surface in the second pane")]
    target: String,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CaptureFormat {
    Text,
    Html,
    Vt,
}

impl CaptureFormat {
    const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Html => "html",
            Self::Vt => "vt",
        }
    }
}

#[derive(Debug, Args)]
pub(super) struct CaptureArgs {
    #[command(flatten)]
    output: ScopedOutput,
    #[arg(help = "Target terminal, or the focused surface")]
    target: Option<String>,
    #[arg(short = 'b', long, conflicts_with = "target", help = "Target terminal")]
    block: Option<String>,
    #[arg(long, default_value = "text", help = "Terminal output format")]
    format: CaptureFormat,
    #[arg(long, help = "Remove trailing whitespace from rows")]
    trim: bool,
    #[arg(long, help = "Join rows split by terminal wrapping")]
    unwrap: bool,
}

pub(super) fn zoom(client: &Server, args: ZoomArgs) -> Result<i32, CliError> {
    let target = args
        .target
        .as_deref()
        .or(args.block.as_deref())
        .unwrap_or("");
    let pane = args.output.slot(client, target)?;
    let zoom = args
        .on
        .then_some(true)
        .or_else(|| args.off.then_some(false));
    let reply = call(
        client,
        "layout.apply",
        json!({"ops":[{"op":"zoom_pane","pane":pane,"zoom":zoom}]}),
    )?;
    let zoom = &reply["results"][0]["zoom"];
    let zoomed = zoom["zoomed"]
        .as_bool()
        .ok_or_else(|| CliError::runtime("missing zoom state"))?;
    args.output.report(
        zoom,
        if zoomed {
            "Zoomed the pane."
        } else {
            "Restored the split layout."
        },
    )
}

pub(super) fn focus(client: &Server, args: FocusArgs) -> Result<i32, CliError> {
    let scope = &args.output.scope;
    let reply = if let Some(direction) = args.direction {
        let workspace = if let Some(window) = &scope.window {
            let target = scope.pick(client, TargetKind::Tab, window)?;
            call(
                client,
                "workspace.focus_tab",
                json!({"workspace_id":target.workspace_id,"tab_id":target.tab_id}),
            )?;
            target.workspace_id
        } else if let Some(workspace) = &scope.session {
            super::resolve_cmd::one(client, TargetKind::Workspace, workspace)?.workspace_id
        } else {
            None
        };
        let mut params = json!({"workspace_id":workspace,"wrap":args.wrap});
        let method = match direction {
            FocusMotion::Next => "workspace.focus_next_pane",
            FocusMotion::Previous => "workspace.focus_previous_pane",
            step => {
                params["direction"] = json!(
                    step.to_possible_value()
                        .map(|value| value.get_name().to_owned())
                );
                "workspace.focus_direction"
            }
        };
        call(client, method, params)?
    } else {
        if scope.window.is_none()
            && scope.session.is_none()
            && let Some(target) = &args.target
        {
            return super::control_cmds::focus(client, target, args.human);
        }
        let target = args
            .output
            .surface(client, args.target.as_deref().unwrap_or(""))?;
        let surface = target
            .surface_id
            .ok_or_else(|| CliError::target("the target is outside the layout"))?;
        call(client, "surface.focus", json!({"surface_id":surface}))?
    };
    if args.human {
        if let Some(surface) = reply["surface_id"].as_u64() {
            println!("Focused surface {surface}.");
        } else {
            println!("No surface has focus.");
        }
    } else {
        print_json(&reply)?;
    }
    Ok(EXIT_OK)
}

pub(super) fn move_pane(client: &Server, args: MoveArgs) -> Result<i32, CliError> {
    let source = args.output.slot(client, &args.source)?;
    let target = args.output.slot(client, &args.target)?;
    let (direction, edge) = args.split.placement();
    let ratio = args.ratio.map(|value| {
        let share = f64::from(value) / 100.0;
        if edge == "before" { share } else { 1.0 - share }
    });
    let result = call(
        client,
        "layout.apply",
        json!({"ops":[{"op":"move_pane","pane":source,
        "target":target,"direction":direction,"edge":edge,"ratio":ratio}]}),
    )?;
    args.output.report(&result, "Moved the pane.")
}

pub(super) fn swap(client: &Server, args: SwapArgs) -> Result<i32, CliError> {
    let source = args.output.slot(client, &args.source)?;
    let target = args.output.slot(client, &args.target)?;
    let result = call(
        client,
        "layout.apply",
        json!({"ops":[{"op":"swap_panes","a":source,"b":target}]}),
    )?;
    args.output.report(&result, "Swapped the panes.")
}

pub(super) fn capture(client: &Server, args: CaptureArgs) -> Result<i32, CliError> {
    let query = args
        .target
        .as_deref()
        .or(args.block.as_deref())
        .unwrap_or("");
    let target = args.output.surface(client, query)?;
    let pane = if let Some(surface) = target.surface_id {
        Pane::of_layout(surface)
    } else if let Some(session) = target.session {
        Pane::Outside { session }
    } else {
        return Err(CliError::target("the target is not a terminal"));
    };
    let format = args.format.name();
    let content = super::read_cmds::formatted_output(
        client,
        &pane,
        json!({"format":format,
        "trim":args.trim,"unwrap":args.unwrap}),
    )?;
    if args.output.json {
        return args.output.report(
            &json!({"target":pane.json(),"format":format,"content":content}),
            "",
        );
    }
    let mut out = std::io::stdout().lock();
    out.write_all(content.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|error| CliError::runtime(format!("cannot print the terminal: {error}")))?;
    Ok(EXIT_OK)
}
