use std::io::Write as _;

use clap::{Args, Subcommand, ValueEnum};
use paneflow_api::methods::target::{TargetCandidate, TargetKind};
use serde_json::{Value, json};

use super::run_cmd::{Scope, Split, call, slot};
use super::selector::Pane;
use super::server::Server;
use super::{CliError, EXIT_OK, print_json};

#[derive(Debug, Subcommand)]
pub(super) enum BlockCommand {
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
        BlockCommand::Capture(args) => capture(client, args),
        BlockCommand::Focus(args) => focus(client, args),
        BlockCommand::Move(args) => move_pane(client, args),
        BlockCommand::Swap(args) => swap(client, args),
        BlockCommand::Zoom(args) => zoom(client, args),
        BlockCommand::Surface(command) => super::surface_cmd::run(client, command),
    }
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
