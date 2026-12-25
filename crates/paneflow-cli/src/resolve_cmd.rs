use clap::{Args, ValueEnum};
use paneflow_api::methods::target::{
    ResolveParams, ResolveResult, TargetCandidate, TargetContext, TargetKind, TargetScope,
};
use paneflow_ipc_client::IpcTransport;
use serde_json::json;

use super::{CliError, EXIT_OK, EXIT_TARGET, selector};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Kind {
    Workspace,
    Tab,
    Surface,
    Client,
}

impl From<Kind> for TargetKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Workspace => Self::Workspace,
            Kind::Tab => Self::Tab,
            Kind::Surface => Self::Surface,
            Kind::Client => Self::Client,
        }
    }
}

#[derive(Debug, Args)]
pub struct ResolveArgs {
    #[arg(
        required = true,
        value_name = "TARGET",
        help = "An id, a name, `position:<n>`, or an explicit id such as `workspace:3`, `tab:4`, `surface:5`, `session:<id>` or `client:<id>`. Surfaces also have `cmdline:<substr>` and `cwd:<path>`"
    )]
    targets: Vec<String>,
    #[arg(
        long = "kind",
        value_enum,
        value_name = "KIND",
        help = "What to look for; repeat it for several. Workspaces, tabs and surfaces by default. `client` only goes alone"
    )]
    kinds: Vec<Kind>,
    #[arg(
        long,
        value_name = "TARGET",
        help = "Look only in this workspace, which takes the same forms"
    )]
    workspace: Option<String>,
    #[arg(
        long,
        value_name = "TARGET",
        help = "Look only in this tab, which takes the same forms. Needs `--kind surface`"
    )]
    tab: Option<String>,
    #[arg(
        long,
        help = "Weigh every workspace equally, instead of the calling pane's first"
    )]
    all: bool,
    #[arg(
        long,
        help = "Print everything the server knows about each target as JSON"
    )]
    json: bool,
}

pub fn run(client: &impl IpcTransport, args: ResolveArgs) -> Result<i32, CliError> {
    for target in args.targets.iter().chain(&args.workspace).chain(&args.tab) {
        selector::check(target)?;
    }
    let kinds: Vec<TargetKind> = if args.kinds.is_empty() {
        vec![TargetKind::Workspace, TargetKind::Tab, TargetKind::Surface]
    } else {
        args.kinds.into_iter().map(TargetKind::from).collect()
    };
    let kinds = if args.workspace.is_some() && kinds.len() == 3 {
        vec![TargetKind::Tab, TargetKind::Surface]
    } else {
        kinds
    };
    let what = kinds
        .iter()
        .map(|kind| kind.label())
        .collect::<Vec<_>>()
        .join(" or ");
    let is_scoped = args.workspace.is_some() || args.tab.is_some();
    let results = selector::ask(
        client,
        &ResolveParams {
            kinds,
            queries: args.targets,
            context: args.all.then(TargetContext::default),
            scope: is_scoped.then_some(TargetScope {
                workspace: args.workspace,
                tab: args.tab,
            }),
        },
    )?;
    let mut code = EXIT_OK;
    for result in &results {
        match &result.target {
            Some(target) if !args.json => println!("{}", selector::name_of(target)),
            Some(_) => {}
            None => {
                code = EXIT_TARGET;
                eprintln!("paneflow: {}", selector::failure(&what, result).message);
            }
        }
    }
    if args.json {
        super::print_json(&json!(ResolveResult { results }))?;
    }
    Ok(code)
}

pub fn one(
    client: &impl IpcTransport,
    kind: TargetKind,
    target: &str,
) -> Result<TargetCandidate, CliError> {
    let mut results = selector::ask(
        client,
        &ResolveParams {
            kinds: vec![kind],
            queries: vec![target.to_owned()],
            context: None,
            scope: None,
        },
    )?;
    let mut result = results.remove(0);
    result
        .target
        .take()
        .ok_or_else(|| selector::failure(kind.label(), &result))
}
