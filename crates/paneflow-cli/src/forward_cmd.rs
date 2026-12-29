use clap::{Args, Subcommand};
use paneflow_api::methods::hosts::Host;
use serde_json::{Value, json};

use crate::server::{Server, saved};
use crate::{CliError, EXIT_OK, print_json};

#[derive(Debug, Subcommand)]
pub(super) enum ForwardCommand {
    #[command(about = "Start one or more persistent forwards")]
    New {
        #[arg(
            long,
            short = 'L',
            value_name = "BIND:TARGET",
            action = clap::ArgAction::Append,
            help = "Listen here on a port or socket, and connect to TARGET from the other server (repeatable)"
        )]
        local: Vec<String>,
        #[arg(
            long,
            short = 'R',
            value_name = "BIND:TARGET",
            action = clap::ArgAction::Append,
            help = "Listen on the other server on a port or socket, and connect to TARGET from here (repeatable)"
        )]
        remote: Vec<String>,
        #[command(flatten)]
        where_to: Destination,
    },
    #[command(about = "Listen here for a service on another server")]
    Open {
        #[arg(
            help = "A URL such as http://localhost:8080/app, HOST:PORT, or a port of the other server"
        )]
        target: String,
        #[arg(
            long,
            value_name = "ADDRESS",
            default_value = "127.0.0.1",
            help = "Listen on this address (* means every interface)"
        )]
        bind: String,
        #[arg(
            long,
            default_value_t = 0,
            help = "Listen on this port (0 picks a free port)"
        )]
        port: u16,
        #[arg(long, help = "Print the URL without opening it")]
        url_only: bool,
        #[arg(long, help = "Print the URL without opening it, as --url-only does")]
        no_open: bool,
        #[command(flatten)]
        where_to: Destination,
    },
    #[command(about = "Listen on another server for a service here")]
    Share {
        #[arg(help = "A URL such as http://localhost:3000, HOST:PORT, or a port of this computer")]
        target: String,
        #[arg(
            long,
            value_name = "ADDRESS",
            default_value = "127.0.0.1",
            help = "Listen on this address of the other server (* means every interface)"
        )]
        bind: String,
        #[arg(
            long,
            default_value_t = 0,
            help = "Listen on this port of the other server (0 picks a free port)"
        )]
        port: u16,
        #[command(flatten)]
        where_to: Destination,
    },
    #[command(about = "Use a local SSH agent from terminals in the destination workspace")]
    SshAgent {
        #[arg(
            long,
            help = "Socket path or named pipe of the agent, defaulting to SSH_AUTH_SOCK"
        )]
        agent: Option<String>,
        #[command(flatten)]
        where_to: Destination,
    },
    #[command(about = "List the servers' tunnel surfaces")]
    Ls {
        #[arg(
            long,
            help = "Workspace title or ID to list, instead of the active workspace"
        )]
        session: Option<String>,
        #[arg(long, help = "List the tunnels of every workspace")]
        all: bool,
        #[arg(long, help = "Print the tunnels as JSON")]
        json: bool,
        #[arg(long, help = "Print only the surface IDs")]
        quiet: bool,
        #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", help = "Use compact IDs; numeric Paneflow IDs already use their full compact form")]
        short: Option<bool>,
    },
    #[command(about = "Close tunnel surfaces and their connections")]
    Close {
        #[arg(
            required_unless_present_any = ["all", "orphaned"],
            conflicts_with_all = ["all", "orphaned"],
            help = "IDs of the tunnel surfaces to close, as paneflow forward ls prints them"
        )]
        surfaces: Vec<u64>,
        #[arg(long, help = "Workspace title or ID for the tunnels to close")]
        session: Option<String>,
        #[arg(
            long,
            conflicts_with = "orphaned",
            help = "Close every tunnel in the selected workspace"
        )]
        all: bool,
        #[arg(
            long,
            help = "Close tunnels in the selected workspace that lost their required owner"
        )]
        orphaned: bool,
    },
}

#[derive(Debug, Args)]
pub(super) struct Destination {
    #[arg(
        long,
        help = "Label or ID of a saved server, or omit to forward within this server"
    )]
    host: Option<String>,
    #[arg(
        long,
        requires = "host",
        help = "This server's saved label or ID on the other server, for remote listening"
    )]
    return_host: Option<String>,
    #[arg(long, help = "Workspace title or ID for the listener")]
    session: Option<String>,
}

struct Spec {
    listen: Value,
    dial: Value,
    target: String,
}

fn bad(message: impl Into<String>) -> CliError {
    CliError::runtime(message)
}

fn address(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn host_name(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

fn endpoint(text: &str, listening: bool) -> Result<Value, CliError> {
    if text.contains(['/', '\\']) {
        return Ok(json!({"path":text}));
    }
    let (host, port) = text.rsplit_once(':').unwrap_or(("127.0.0.1", text));
    let host = host_name(host);
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|port| listening || *port != 0)
        .ok_or_else(|| bad(format!("Invalid port in {text:?}.")))?;
    if listening {
        let host = match host {
            "*" => "0.0.0.0",
            "" => "127.0.0.1",
            host => host,
        };
        Ok(json!({"address":host, "port":port}))
    } else if host.is_empty() {
        Err(bad("Supply a target host."))
    } else {
        Ok(json!({"host":host, "port":port}))
    }
}

impl Spec {
    fn from_parts(bind: &str, target: &str) -> Result<Self, CliError> {
        let dial = endpoint(target, false)?;
        let target = dial["path"].as_str().map_or_else(
            || {
                address(
                    dial["host"].as_str().unwrap_or_default(),
                    dial["port"].as_u64().unwrap_or_default() as u16,
                )
            },
            str::to_owned,
        );
        Ok(Self {
            listen: endpoint(bind, true)?,
            dial,
            target,
        })
    }

    fn parse(spec: &str) -> Result<Self, CliError> {
        let mut bracketed = false;
        let mut colons = Vec::new();
        for (index, ch) in spec.char_indices() {
            match ch {
                '[' => bracketed = true,
                ']' => bracketed = false,
                ':' if !bracketed => colons.push(index),
                _ => {}
            }
        }
        for index in colons {
            let (bind, target) = spec.split_at(index);
            if let Ok(parts) = Self::from_parts(bind, &target[1..]) {
                return Ok(parts);
            }
        }
        Err(bad(format!(
            "Invalid forward {spec:?}. Use [bind:]port:host:port or an absolute socket path at either end."
        )))
    }
}

fn find_host(server: &Server, given: &str) -> Result<Host, CliError> {
    let hosts = server.hosts()?;
    match hosts.hosts.iter().find(|host| host.id == given) {
        Some(host) => Ok(host.clone()),
        None => crate::server::find_host(hosts, given),
    }
}

fn workspaces(server: &Server) -> Result<Vec<Value>, CliError> {
    Ok(server.call("workspace.list", json!({}))?["workspaces"]
        .as_array()
        .cloned()
        .unwrap_or_default())
}

fn workspace(server: &Server, given: Option<&str>) -> Result<Option<u64>, CliError> {
    let Some(given) = given else { return Ok(None) };
    let id = given.parse::<u64>().ok();
    workspaces(server)?
        .into_iter()
        .find(|workspace| {
            workspace["workspace_id"].as_u64() == id || workspace["title"].as_str() == Some(given)
        })
        .and_then(|workspace| workspace["workspace_id"].as_u64())
        .map(Some)
        .ok_or_else(|| CliError::target(format!("No workspace named {given:?}.")))
}

fn surfaces(server: &Server, workspace: u64) -> Result<Vec<Value>, CliError> {
    Ok(
        server.call("workspace.list_surfaces", json!({"workspace_id":workspace}))?["surfaces"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    )
}

fn tunnel_ids(server: &Server, workspace: u64) -> Result<Vec<u64>, CliError> {
    Ok(surfaces(server, workspace)?
        .into_iter()
        .filter(|surface| surface["type"] == "tunnel")
        .filter_map(|surface| surface["surface_id"].as_u64())
        .collect())
}

fn selected_workspace(server: &Server) -> Result<u64, CliError> {
    let rows = workspaces(server)?;
    let mut active = rows
        .iter()
        .filter(|workspace| workspace["active"] == true)
        .filter_map(|workspace| workspace["workspace_id"].as_u64());
    match (active.next(), active.next()) {
        (Some(workspace), None) => Ok(workspace),
        _ => Err(CliError::target(
            "Select a workspace explicitly with --session.",
        )),
    }
}

fn closing_workspace(server: &Server, given: &str) -> Result<u64, CliError> {
    let rows = workspaces(server)?;
    if let Ok(id) = given.parse::<u64>()
        && rows.iter().any(|workspace| workspace["workspace_id"] == id)
    {
        return Ok(id);
    }
    let mut matching = rows
        .iter()
        .filter(|workspace| workspace["title"].as_str() == Some(given))
        .filter_map(|workspace| workspace["workspace_id"].as_u64());
    match (matching.next(), matching.next()) {
        (Some(id), None) => Ok(id),
        (None, _) => Err(CliError::target(format!("No workspace named {given:?}."))),
        _ => Err(CliError::target(format!(
            "Several workspaces are named {given:?}. Use --session with the workspace ID."
        ))),
    }
}

fn create(
    server: &Server,
    variant: &str,
    options: Value,
    workspace: Option<u64>,
    detached: bool,
) -> Result<u64, CliError> {
    let mut params = json!({"variant":variant, "options":options, "detached":detached});
    if let Some(workspace) = workspace {
        if detached {
            params["workspace_id"] = json!(workspace);
        } else {
            params["surface_id"] = surfaces(server, workspace)?
                .iter()
                .find(|surface| surface["placement"] != "detached")
                .map(|surface| surface["surface_id"].clone())
                .ok_or_else(|| CliError::target("The workspace has no visible pane."))?;
        }
    }
    server.call("surface.create", params)?["surface_id"]
        .as_u64()
        .ok_or_else(|| bad("The server did not return a tunnel ID."))
}

fn info(server: &Server, surface: u64) -> Result<Value, CliError> {
    let mut answer = server.call(
        "surface.call",
        json!({"surface_id":surface,"method":"info","args":{}}),
    )?;
    answer["surface_id"] = json!(surface);
    Ok(answer)
}

fn close(server: &Server, surface: u64) -> Result<(), CliError> {
    if server.call("surface.describe", json!({"surface_id":surface}))?["surface"]["type"]
        != "tunnel"
    {
        return Err(CliError::target(format!(
            "Surface {surface} is not a tunnel."
        )));
    }
    server
        .call("surface.close", json!({"surface_id":surface}))
        .map(|_| ())
}

fn install(
    client: &Server,
    mut spec: Spec,
    destination: &Destination,
    reverse: bool,
) -> Result<Value, CliError> {
    let host = destination
        .host
        .as_deref()
        .map(|name| find_host(client, name))
        .transpose()?;
    let other = host
        .as_ref()
        .map(saved)
        .transpose()?
        .map(|(server, _, _)| server);
    if let Some((host, other)) = host.as_ref().zip(other.as_ref()) {
        let (listen, dial, record) = if reverse {
            let name = destination.return_host.as_deref().ok_or_else(|| bad("For remote listening, specify --return-host as this server is saved on the other server."))?;
            (other, client, find_host(other, name)?)
        } else {
            (client, other, host.clone())
        };
        let workspace = workspace(listen, destination.session.as_deref())?;
        let access = uuid::Uuid::new_v4().simple().to_string();
        spec.dial["access"] = json!(access);
        let remote_surface = create(dial, "tunnel.dial", spec.dial, None, true)?;
        spec.listen["remote_host"] = json!(record.id);
        spec.listen["remote_surface"] = json!(remote_surface);
        spec.listen["access"] = json!(access);
        spec.listen["retire_remote"] = json!(true);
        spec.listen["client_target"] = json!(spec.target);
        let surface = match create(listen, "tunnel.listen", spec.listen, workspace, false) {
            Ok(surface) => surface,
            Err(error) => {
                if let Err(cleanup) = close(dial, remote_surface) {
                    return Err(bad(format!(
                        "{} Could not close remote tunnel {remote_surface}: {}",
                        error.message, cleanup.message
                    )));
                }
                return Err(error);
            }
        };
        let mut info = info(listen, surface)?;
        if reverse {
            info["host"] = json!(host.label);
        }
        Ok(info)
    } else {
        spec.listen["client_target"] = json!(spec.target);
        let workspace = workspace(client, destination.session.as_deref())?;
        let surface = create(client, "tunnel.listen", spec.listen, workspace, false)?;
        info(client, surface)
    }
}

fn web_target(target: &str) -> (&str, String, &str) {
    let (scheme, address) = if let Some(address) = target.strip_prefix("https://") {
        ("https", address)
    } else {
        ("http", target.strip_prefix("http://").unwrap_or(target))
    };
    let (authority, path) = address
        .split_once('/')
        .map_or((address, ""), |(authority, _)| {
            (authority, &address[authority.len()..])
        });
    let target = if authority.parse::<u16>().is_ok() {
        format!("127.0.0.1:{authority}")
    } else if authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
    {
        authority.to_string()
    } else {
        format!("{authority}:{}", if scheme == "https" { 443 } else { 80 })
    };
    (scheme, target, path)
}

fn launch_browser(url: &str) -> Result<(), CliError> {
    let result =
        if let Some(browser) = std::env::var_os("PANEFLOW_BROWSER").filter(|exe| !exe.is_empty()) {
            use std::process::{Command, Stdio};

            let mut command = Command::new(browser);
            command
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt as _;
                use windows_sys::Win32::System::Threading::{
                    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
                };

                command.creation_flags(
                    CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS,
                );
            }
            command.spawn().map(|_| ())
        } else {
            open::that_detached(url)
        };
    result.map_err(|error| {
        bad(format!(
            "The tunnel is ready at {url}. Could not open a browser: {error}"
        ))
    })
}

pub(super) fn run(client: &Server, command: ForwardCommand) -> Result<i32, CliError> {
    match command {
        ForwardCommand::New {
            local,
            remote,
            where_to,
        } => {
            if local.is_empty() && remote.is_empty() {
                return Err(bad("Supply --local or --remote."));
            }
            let forwards = local
                .iter()
                .map(|spec| Ok((Spec::parse(spec)?, false)))
                .chain(remote.iter().map(|spec| Ok((Spec::parse(spec)?, true))))
                .collect::<Result<Vec<_>, CliError>>()?;
            for (spec, reverse) in forwards {
                print_json(&install(client, spec, &where_to, reverse)?)?;
            }
        }
        ForwardCommand::Open {
            target,
            bind,
            port,
            where_to,
            url_only,
            no_open,
        } => {
            let (scheme, target, path) = web_target(&target);
            let spec = Spec::from_parts(&address(&bind, port), &target)?;
            let opened = install(client, spec, &where_to, false)?;
            let address = opened["address"]
                .as_str()
                .ok_or_else(|| bad("The tunnel did not have a listening address."))?;
            let url = format!("{scheme}://{address}{path}");
            println!("{url}");
            if !url_only && !no_open {
                launch_browser(&url)?;
            }
        }
        ForwardCommand::Share {
            target,
            bind,
            port,
            where_to,
        } => {
            let (scheme, target, path) = web_target(&target);
            let spec = Spec::from_parts(&address(&bind, port), &target)?;
            let opened = install(client, spec, &where_to, true)?;
            let address = opened["address"]
                .as_str()
                .ok_or_else(|| bad("The tunnel did not have a listening address."))?;
            println!("{scheme}://{address}{path}");
        }
        ForwardCommand::SshAgent { agent, where_to } => {
            let agent = agent.or_else(|| {
                std::env::var("SSH_AUTH_SOCK")
                    .ok()
                    .filter(|path| !path.is_empty())
            });
            #[cfg(windows)]
            let agent = agent.or_else(|| Some(r"\\.\pipe\openssh-ssh-agent".into()));
            let path = agent.ok_or_else(|| {
                bad("Set --agent or SSH_AUTH_SOCK to the local SSH agent socket.")
            })?;
            let dial = endpoint(&path, false)?;
            if dial.get("path").is_none() {
                return Err(bad("Supply the SSH agent's socket path."));
            }
            let spec = Spec {
                listen: json!({"ssh_agent":true}),
                dial,
                target: path,
            };
            print_json(&install(client, spec, &where_to, true)?)?;
        }
        ForwardCommand::Ls {
            session,
            all,
            json,
            quiet,
            short: _,
        } => {
            let only = workspace(client, session.as_deref())?;
            let mut rows = Vec::new();
            for workspace in workspaces(client)? {
                let Some(id) = workspace["workspace_id"].as_u64() else {
                    continue;
                };
                if only.is_some_and(|only| id != only)
                    || (only.is_none() && !all && workspace["active"] == false)
                {
                    continue;
                }
                for id in tunnel_ids(client, id)? {
                    let row = info(client, id).unwrap_or_else(|error| json!({"surface_id":id,"state":"unavailable","error":error.message}));
                    rows.push(row);
                }
            }
            if quiet {
                for row in rows {
                    println!("{}", row["surface_id"]);
                }
            } else if json {
                print_json(&Value::Array(rows))?;
            } else {
                for row in rows {
                    let destination = row["address"]
                        .as_str()
                        .or_else(|| row["target"].as_str())
                        .or_else(|| row["error"].as_str())
                        .unwrap_or_default();
                    println!(
                        "{}\t{}\t{destination}",
                        row["surface_id"],
                        row["state"].as_str().unwrap_or_default()
                    );
                }
            }
        }
        ForwardCommand::Close {
            surfaces,
            session,
            all,
            orphaned,
        } => {
            let workspace = session
                .as_deref()
                .map(|name| closing_workspace(client, name))
                .transpose()?;
            let targets = if all || orphaned {
                let id = match workspace {
                    Some(id) => id,
                    None => selected_workspace(client)?,
                };
                tunnel_ids(client, id)?
            } else {
                if let Some(workspace) = workspace {
                    let allowed = tunnel_ids(client, workspace)?;
                    if let Some(surface) = surfaces.iter().find(|id| !allowed.contains(id)) {
                        return Err(CliError::target(format!(
                            "Surface {surface} is not a tunnel in the selected workspace."
                        )));
                    }
                }
                surfaces
            };
            for surface in targets {
                if orphaned {
                    let state = info(client, surface)?;
                    match state["orphaned"].as_bool() {
                        Some(false) => continue,
                        Some(true) => {}
                        None => {
                            return Err(bad(
                                "This server does not report whether a tunnel has an owner.",
                            ));
                        }
                    }
                }
                close(client, surface)?;
            }
        }
    }
    Ok(EXIT_OK)
}
