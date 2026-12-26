use clap::Subcommand;
use paneflow_api::methods::layout::LayoutGuard;
use paneflow_api::methods::target::TargetKind;
use paneflow_ipc_client::IpcTransport;
use serde_json::{Value, json};

use super::run_cmd::{Scope, Split, placement_ops};
use super::selector::{LayoutId, resolve_in_layout};
use super::{CliError, EXIT_OK, SplitDir};

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub(super) enum CreateSplit {
    #[value(alias = "h")]
    Horizontal,
    #[value(alias = "v")]
    Vertical,
    Left,
    Right,
    Above,
    Below,
}

impl CreateSplit {
    fn for_placement(self) -> Split {
        match self {
            Self::Horizontal | Self::Below => Split::Below,
            Self::Vertical | Self::Right => Split::Right,
            Self::Left => Split::Left,
            Self::Above => Split::Above,
        }
    }

    fn direct(self) -> Option<SplitDir> {
        match self {
            Self::Horizontal => Some(SplitDir::Horizontal),
            Self::Vertical => Some(SplitDir::Vertical),
            _ => None,
        }
    }
}

#[derive(Subcommand, Debug)]
pub(super) enum SurfaceCommand {
    #[command(about = "List the types of surface the server can create")]
    Types {
        #[arg(
            long,
            help = "Print every schema as JSON instead of one line per variant"
        )]
        json: bool,
    },
    #[command(
        about = "Create a surface of any type in a new pane and print its ids as JSON",
        long_about = "Create a surface of any type in a new pane and print its ids as JSON.\n\nExample:\n  paneflow surface create document.markdown --options '{\"path\":\"/home/me/notes.md\"}' --split v"
    )]
    #[command(visible_alias = "new")]
    Create {
        #[arg(help = "Full name of the variant, such as terminal.shell")]
        variant: String,
        #[arg(
            long,
            value_name = "JSON",
            help = "The options of the variant as a JSON object, or @path to read them from a file"
        )]
        options: Option<String>,
        #[arg(long, help = "Name of the surface")]
        label: Option<String>,
        #[arg(
            long,
            short = 'b',
            visible_alias = "block",
            help = "Create it beside this surface. Target: surface id, name, `cmdline:<substr>`, or `cwd:<path>`"
        )]
        target: Option<String>,
        #[arg(
            long,
            value_name = "LABEL",
            help = "Run it on this saved server; `paneflow hosts ls` lists them. It still shows in this layout"
        )]
        host: Option<String>,
        #[arg(
            long,
            value_name = "DIRECTION",
            help = "Split the pane instead of adding a pane to its group"
        )]
        split: Option<CreateSplit>,
        #[arg(
            long,
            conflicts_with_all = ["split", "focus"],
            help = "Create it outside every tab; `paneflow surface place` shows it"
        )]
        detached: bool,
        #[arg(
            long,
            value_name = "ID",
            requires = "detached",
            help = "Workspace id of a detached surface; the active workspace when absent"
        )]
        workspace: Option<u64>,
        #[command(flatten)]
        scope: Scope,
        #[arg(long, requires = "split", value_parser = clap::value_parser!(u8).range(1..=99), help = "Percentage of the split for the new surface")]
        ratio: Option<u8>,
        #[arg(long, help = "Give the new surface the focus of its tab")]
        focus: bool,
        #[arg(long, help = "Print the result as JSON")]
        json: bool,
    },
    #[command(
        about = "Take a surface out of its tab without ending it, and print where it is as JSON",
        long_about = "Take a surface out of its tab without ending it. Its program keeps running, `paneflow ls` still lists it, and `paneflow surface place` shows it again."
    )]
    Detach {
        #[arg(help = "Surface id, name, `cmdline:<substr>`, `cwd:<path>`, or `surface:<id>`")]
        target: String,
    },
    #[command(
        about = "Show a detached surface in a tab and print its ids as JSON",
        long_about = "Show a detached surface in a tab and print its ids as JSON.\n\nExample:\n  paneflow surface place 7 --beside 9 --split v"
    )]
    Place {
        #[arg(help = "Surface id, name, `cmdline:<substr>`, `cwd:<path>`, or `surface:<id>`")]
        target: String,
        #[arg(
            long,
            value_name = "TARGET",
            help = "Show it beside this surface; in a new tab when absent"
        )]
        beside: Option<String>,
        #[arg(
            long,
            value_name = "DIRECTION",
            requires = "beside",
            help = "Split the pane instead of adding a pane to its group"
        )]
        split: Option<SplitDir>,
        #[arg(
            long,
            value_name = "ID",
            conflicts_with = "beside",
            help = "Workspace id of the new tab; the surface's own workspace when absent"
        )]
        workspace: Option<u64>,
        #[arg(long, help = "Also give it the focus of its tab")]
        focus: bool,
    },
    #[command(
        about = "Close a surface, in a tab or detached, and end its program",
        long_about = "Close a surface, in a tab or detached, and end its program. The record of a detached terminal that already ended goes with it.\n\nExample:\n  paneflow surface close 7"
    )]
    Close {
        #[arg(help = "Surface id, name, `cmdline:<substr>`, `cwd:<path>`, or `surface:<id>`")]
        target: String,
        #[command(flatten)]
        scope: Scope,
    },
    #[command(about = "Print where a surface is, its type, and its methods and events as JSON")]
    #[command(visible_alias = "inspect")]
    Describe {
        #[arg(help = "Surface id, name, `cmdline:<substr>`, `cwd:<path>`, or `surface:<id>`")]
        target: String,
        #[command(flatten)]
        scope: Scope,
        #[arg(long, help = "Print the surface description as JSON, the default")]
        json: bool,
    },
    #[command(about = "Rename a surface")]
    Rename {
        target: String,
        name: String,
        #[command(flatten)]
        scope: Scope,
    },
    #[command(about = "Print what can be done in a surface now, and the keys that do it, as JSON")]
    Actions {
        #[arg(help = "Surface id, name, `cmdline:<substr>`, `cwd:<path>`, or `surface:<id>`")]
        target: String,
    },
    #[command(about = "Call a method of a surface and print its answer as JSON")]
    Call {
        #[arg(help = "Target surface, or method if --block is given")]
        target_or_method: String,
        #[arg(
            required_unless_present = "block",
            conflicts_with = "block",
            help = "Name of the method"
        )]
        method: Option<String>,
        #[arg(long, short = 'b', help = "Target surface")]
        block: Option<String>,
        #[arg(
            long,
            value_name = "JSON",
            help = "The arguments as a JSON object, or @path to read them from a file"
        )]
        args: Option<String>,
        #[command(flatten)]
        scope: Scope,
    },
}

fn availability_note(availability: &Value) -> String {
    let Some(state) = availability["state"].as_str() else {
        return String::new();
    };
    let reason = availability["reason"].as_str().unwrap_or_default();
    let next_try = availability["retry_at"]
        .as_str()
        .map_or_else(String::new, |at| format!(", next try at {at}"));
    format!(" ({state}: {reason}{next_try})")
}

fn variant_lines(listed: &Value) -> String {
    listed["types"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|known| {
            let state = availability_note(&known["availability"]);
            let variants = known["variants"].as_array().into_iter().flatten();
            variants.map(move |variant| {
                format!(
                    "{:<24}  {}{state}\n",
                    variant["variant"].as_str().unwrap_or_default(),
                    variant["description"].as_str().unwrap_or_default()
                )
            })
        })
        .collect()
}

pub(super) fn saved_host(client: &impl IpcTransport, label: &str) -> Result<String, CliError> {
    let saved = client
        .call("hosts.list", json!({}))
        .map_err(CliError::runtime)?;
    let saved = serde_json::from_value(saved)
        .map_err(|error| CliError::runtime(format!("invalid hosts.list response: {error}")))?;
    super::server::find_host(saved, label).map(|host| host.id)
}

fn scoped_surface(
    client: &impl IpcTransport,
    target: &str,
    scope: &Scope,
) -> Result<LayoutId, CliError> {
    guarded_surface(client, target, scope).map(|(surface, _)| surface)
}

fn guarded_surface(
    client: &impl IpcTransport,
    target: &str,
    scope: &Scope,
) -> Result<(LayoutId, Option<LayoutGuard>), CliError> {
    if scope.session.is_none() && scope.window.is_none() {
        return resolve_in_layout(client, target).map(|surface| (surface, None));
    }
    let target = scope.pick(client, TargetKind::Surface, target)?;
    let (Some(surface_id), Some(workspace_id)) = (target.surface_id, target.workspace_id) else {
        return Err(CliError::target("the target is outside the layout"));
    };
    let tab_id = if scope.window.is_some() {
        Some(
            target
                .tab_id
                .ok_or_else(|| CliError::target("the target is outside the tab"))?,
        )
    } else {
        None
    };
    Ok((
        LayoutId::of_layout(surface_id),
        Some(LayoutGuard {
            surface_id,
            workspace_id,
            tab_id,
        }),
    ))
}

fn layout_request(ops: Vec<Value>, guard: Option<LayoutGuard>) -> Value {
    let mut request = json!({"ops":ops});
    if let Some(guard) = guard {
        request["guards"] = json!([guard]);
    }
    request
}

pub(super) fn run(client: &impl IpcTransport, command: SurfaceCommand) -> Result<i32, CliError> {
    let object = |given: Option<String>, flag: &str| {
        given
            .map(|raw| super::api_cmd::read_object(&raw, flag))
            .transpose()
    };
    let (method, params) = match command {
        SurfaceCommand::Types { json } => {
            let listed = IpcTransport::call(client, "surface_type.list", json!({}))
                .map_err(CliError::runtime)?;
            if !json {
                print!("{}", variant_lines(&listed));
                return Ok(EXIT_OK);
            }
            super::print_json(&listed)?;
            return Ok(EXIT_OK);
        }
        SurfaceCommand::Create {
            variant,
            options,
            label,
            target,
            host,
            split,
            detached,
            workspace,
            scope,
            ratio,
            focus,
            json: _,
        } => {
            let mut params = json!({"variant": variant});
            if let Some(options) = object(options, "--options")? {
                params["options"] = options.into();
            }
            if let Some(label) = label {
                params["label"] = label.into();
            }
            let deferred_split = split.filter(|split| split.direct().is_none() || ratio.is_some());
            let needs_anchor =
                deferred_split.is_some() || scope.session.is_some() || scope.window.is_some();
            let anchor = if needs_anchor {
                Some(
                    scope
                        .pick(
                            client,
                            TargetKind::Surface,
                            target.as_deref().unwrap_or_default(),
                        )?
                        .surface_id
                        .map(LayoutId::of_layout)
                        .ok_or_else(|| CliError::target("the target is outside the layout"))?,
                )
            } else {
                target
                    .as_deref()
                    .map(|target| resolve_in_layout(client, target))
                    .transpose()?
            };
            if let Some(anchor) = anchor {
                params["surface_id"] = json!(anchor);
            }
            if let Some(host) = host {
                params["host"] = saved_host(client, &host)?.into();
            }
            if let Some(split) = split
                .and_then(CreateSplit::direct)
                .filter(|_| deferred_split.is_none())
            {
                params["direction"] = split.as_ipc().into();
            }
            if detached || deferred_split.is_some() {
                params["detached"] = true.into();
            }
            if let Some(workspace) = workspace {
                params["workspace_id"] = workspace.into();
            }
            if let Some(split) = deferred_split {
                let anchor = anchor.ok_or_else(|| CliError::target("no surface to split"))?;
                return create_beside(client, params, anchor, split.for_placement(), ratio, focus);
            }
            if focus {
                let created = client
                    .call("surface.create", params)
                    .map_err(CliError::runtime)?;
                client
                    .call(
                        "surface.focus",
                        json!({"surface_id": created["surface_id"]}),
                    )
                    .map_err(CliError::runtime)?;
                super::print_json(&created)?;
                return Ok(EXIT_OK);
            }
            ("surface.create", params)
        }
        SurfaceCommand::Detach { target } => (
            "surface.detach",
            json!({"surface_id": resolve_in_layout(client, &target)?}),
        ),
        SurfaceCommand::Place {
            target,
            beside,
            split,
            workspace,
            focus,
        } => {
            let mut params = json!({"surface_id": resolve_in_layout(client, &target)?});
            if let Some(beside) = beside {
                params["beside"] = json!(resolve_in_layout(client, &beside)?);
            }
            if let Some(split) = split {
                params["direction"] = split.as_ipc().into();
            }
            if let Some(workspace) = workspace {
                params["workspace_id"] = workspace.into();
            }
            if focus {
                params["focus"] = true.into();
            }
            ("surface.place", params)
        }
        SurfaceCommand::Close { target, scope } => {
            let (surface, guard) = guarded_surface(client, &target, &scope)?;
            (
                "layout.apply",
                layout_request(vec![json!({"op":"close_surface","surface":surface})], guard),
            )
        }
        SurfaceCommand::Describe {
            target,
            scope,
            json: _,
        } => (
            "surface.describe",
            json!({"surface_id": scoped_surface(client, &target, &scope)?}),
        ),
        SurfaceCommand::Rename {
            target,
            name,
            scope,
        } => {
            let (surface, guard) = guarded_surface(client, &target, &scope)?;
            (
                "layout.apply",
                layout_request(
                    vec![json!({"op":"rename_surface","surface":surface,"name":name})],
                    guard,
                ),
            )
        }
        SurfaceCommand::Actions { target } => (
            "surface.actions",
            json!({"surface_id": resolve_in_layout(client, &target)?}),
        ),
        SurfaceCommand::Call {
            target_or_method,
            method,
            block,
            args,
            scope,
        } => {
            let (target, method) = match (block, method) {
                (Some(target), None) => (target, target_or_method),
                (None, Some(method)) => (target_or_method, method),
                _ => return Err(CliError::runtime("Supply a surface and a method.")),
            };
            let mut params =
                json!({"surface_id": scoped_surface(client, &target, &scope)?, "method": method});
            if let Some(args) = object(args, "--args")? {
                params["args"] = args.into();
            }
            ("surface.call", params)
        }
    };
    let answer = IpcTransport::call(client, method, params).map_err(CliError::runtime)?;
    super::print_json(&answer)?;
    Ok(EXIT_OK)
}

fn create_beside(
    client: &impl IpcTransport,
    params: Value,
    anchor: LayoutId,
    split: Split,
    ratio: Option<u8>,
    focus: bool,
) -> Result<i32, CliError> {
    let target = client
        .call("surface.describe", json!({"surface_id":anchor}))
        .map_err(CliError::runtime)?;
    let slot = target["surface"]["slot_id"]
        .as_u64()
        .ok_or_else(|| CliError::target("the split target is outside the layout"))?;
    let mut created = client
        .call("surface.create", params)
        .map_err(CliError::runtime)?;
    let surface = created["surface_id"]
        .as_u64()
        .ok_or_else(|| CliError::runtime("the server created a surface without an ID"))?;
    let ops = placement_ops(surface, slot, split, ratio, focus);
    let placed = client.call("layout.apply", json!({"ops":ops}));
    if placed.is_err() {
        let _ = client.call("surface.close", json!({"surface_id":surface}));
    }
    let placed = placed.map_err(CliError::runtime)?;
    let details = client
        .call("surface.describe", json!({"surface_id":surface}))
        .map_err(CliError::runtime)?;
    for key in ["pane_id", "tab_id", "workspace_id"] {
        created[key] = details["surface"][key].clone();
    }
    if let Some(workspace) = created["workspace_id"].as_u64()
        && let Some(revision) = placed["revisions"].get(workspace.to_string())
    {
        created["revision"] = revision.clone();
    }
    super::print_json(&created)?;
    Ok(EXIT_OK)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    struct Recorded(RefCell<Vec<(String, Value)>>);

    impl IpcTransport for Recorded {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            if method == "target.resolve" {
                return crate::selector::testing::resolve(self, params);
            }
            if method == "surface.list" {
                return Ok(json!({"surfaces": [
                    {"surface_id": 7, "scope": "layout"},
                    {"surface_id": 9, "scope": "layout"},
                ]}));
            }
            self.0.borrow_mut().push((method.to_string(), params));
            Ok(json!({}))
        }
    }

    #[test]
    fn a_surface_command_sends_what_was_asked_and_no_more() {
        let client = Recorded::default();
        for command in [
            SurfaceCommand::Create {
                variant: "document.markdown".into(),
                options: Some(r#"{"path":"/a.md"}"#.into()),
                label: Some("notes".into()),
                target: Some("7".into()),
                host: None,
                split: Some(CreateSplit::Vertical),
                detached: false,
                workspace: None,
                scope: Scope::default(),
                ratio: None,
                focus: false,
                json: false,
            },
            SurfaceCommand::Create {
                variant: "terminal".into(),
                options: None,
                label: None,
                target: None,
                host: None,
                split: None,
                detached: true,
                workspace: Some(3),
                scope: Scope::default(),
                ratio: None,
                focus: false,
                json: false,
            },
            SurfaceCommand::Detach { target: "7".into() },
            SurfaceCommand::Place {
                target: "7".into(),
                beside: Some("9".into()),
                split: Some(SplitDir::Vertical),
                workspace: None,
                focus: false,
            },
            SurfaceCommand::Place {
                target: "7".into(),
                beside: None,
                split: None,
                workspace: None,
                focus: true,
            },
            SurfaceCommand::Close {
                target: "7".into(),
                scope: Scope::default(),
            },
            SurfaceCommand::Call {
                target_or_method: "7".into(),
                method: Some("clear".into()),
                block: None,
                args: None,
                scope: Scope::default(),
            },
        ] {
            assert_eq!(run(&client, command).unwrap(), EXIT_OK);
        }
        assert_eq!(
            *client.0.borrow(),
            [
                (
                    "surface.create".to_string(),
                    json!({"variant": "document.markdown", "options": {"path": "/a.md"},
                        "label": "notes", "surface_id": 7, "direction": "vertical"})
                ),
                (
                    "surface.create".to_string(),
                    json!({"variant": "terminal", "detached": true, "workspace_id": 3})
                ),
                ("surface.detach".to_string(), json!({"surface_id": 7})),
                (
                    "surface.place".to_string(),
                    json!({"surface_id": 7, "beside": 9, "direction": "vertical"})
                ),
                (
                    "surface.place".to_string(),
                    json!({"surface_id": 7, "focus": true})
                ),
                (
                    "layout.apply".to_string(),
                    json!({"ops": [{"op": "close_surface", "surface": 7}]})
                ),
                (
                    "surface.call".to_string(),
                    json!({"surface_id": 7, "method": "clear"})
                ),
            ]
        );
        let refused = SurfaceCommand::Call {
            target_or_method: "7".into(),
            method: Some("clear".into()),
            block: None,
            args: Some("[1]".into()),
            scope: Scope::default(),
        };
        assert!(run(&client, refused).is_err());
        assert_eq!(client.0.borrow().len(), 7);
    }

    #[test]
    fn the_types_are_listed_one_variant_per_line() {
        let listed = json!({"types": [{"variants": [
            {"variant": "terminal.shell", "description": "A shell."},
            {"variant": "terminal.log", "description": "A log."}
        ]}, {"variants": [{"variant": "counter.plain", "description": "Counts."}],
            "availability": {"state": "unavailable", "reason": "crashed",
                "retry_at": "2026-12-24T15:04:05Z"}}]});
        assert_eq!(
            variant_lines(&listed),
            "terminal.shell            A shell.\nterminal.log              A log.\ncounter.plain             Counts. (unavailable: crashed, next try at 2026-12-24T15:04:05Z)\n"
        );
    }
}
