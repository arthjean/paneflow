use paneflow_api::methods::ports::{self, TerminalPorts};
use paneflow_api::methods::terminal::{Blob, FormattedScreen, MAX_CHUNK_BYTES};
use paneflow_ipc_client::IpcTransport;
use serde_json::{Value, json};

use super::selector::{Pane, Reach, resolve_target_in};
use super::{CliError, EXIT_OK};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListFormat {
    Json,
    Table(bool),
    Ids(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListOptions {
    pub format: ListFormat,
    pub reach: Reach,
}

pub fn ls(client: &impl IpcTransport, options: ListOptions) -> Result<i32, CliError> {
    let result = listed_panes(client, options.reach)?;
    match options.format {
        ListFormat::Table(short) => println!("{}", surfaces_table(&result, short)),
        ListFormat::Ids(short) => {
            if let Some(surfaces) = result["surfaces"].as_array() {
                for surface in surfaces {
                    if let Some(id) = surface_name(surface, short) {
                        println!("{id}");
                    }
                }
            }
        }
        ListFormat::Json => super::print_json(&result)?,
    }
    Ok(EXIT_OK)
}

pub struct ReadOptions {
    pub lines: Option<u64>,
    pub offset: Option<u64>,
    pub json: bool,
    pub reach: Reach,
}

pub fn read(
    client: &impl IpcTransport,
    target: &str,
    options: &ReadOptions,
) -> Result<i32, CliError> {
    let mut params = resolve_target_in(client, target, options.reach)?.params();
    if let Some(lines) = options.lines {
        params["lines"] = json!(lines);
    }
    if let Some(offset) = options.offset {
        params["offset"] = json!(offset);
    }
    let result = super::reject_legacy_error(
        client
            .call("surface.read", params)
            .map_err(CliError::runtime)?,
    )?;
    if options.json {
        super::print_json(&result)?;
    } else {
        let text = result.get("text").and_then(Value::as_str).unwrap_or("");
        print!("{text}");
    }
    Ok(EXIT_OK)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum WholeFormat {
    Text,
    Html,
    Vt,
    Replay,
}

impl WholeFormat {
    fn args(self) -> Value {
        match self {
            Self::Text => json!({"format": "text", "trim": true, "unwrap": true}),
            Self::Html => json!({"format": "html", "trim": true, "unwrap": true}),
            Self::Vt => json!({"format": "vt", "trim": true, "unwrap": true}),
            Self::Replay => json!({"replay": true}),
        }
    }
}

pub fn read_whole(
    client: &impl IpcTransport,
    target: &str,
    format: WholeFormat,
    reach: Reach,
) -> Result<i32, CliError> {
    use std::io::Write as _;
    let pane = resolve_target_in(client, target, reach)?;
    let whole = whole_output(client, &pane, format)?;
    let mut out = std::io::stdout().lock();
    out.write_all(whole.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|error| CliError::runtime(format!("cannot print the terminal: {error}")))?;
    Ok(EXIT_OK)
}

fn whole_output(
    client: &impl IpcTransport,
    pane: &Pane,
    format: WholeFormat,
) -> Result<String, CliError> {
    formatted_output(client, pane, format.args())
}

pub(super) fn formatted_output(
    client: &impl IpcTransport,
    pane: &Pane,
    mut options: Value,
) -> Result<String, CliError> {
    options["max_bytes"] = json!(MAX_CHUNK_BYTES);
    let ask = |method: &str, args: Value| {
        let answer = match pane {
            Pane::Layout(_) => client.call(
                "surface.call",
                pane.params_with(json!({"method": method, "args": args})),
            ),
            Pane::Outside { .. } => {
                client.call(&format!("terminal.{method}"), pane.params_with(args))
            }
        };
        answer
            .map_err(CliError::runtime)
            .and_then(super::reject_legacy_error)
    };
    let malformed =
        |error: serde_json::Error| CliError::runtime(format!("malformed terminal output: {error}"));
    let first: FormattedScreen =
        serde_json::from_value(ask("format", options)?).map_err(malformed)?;
    let mut whole = first.content;
    let mut done = first.eof;
    while !done {
        let part: Blob = serde_json::from_value(ask(
            "blob_read",
            json!({"id": first.id, "offset": whole.len(), "max_bytes": MAX_CHUNK_BYTES}),
        )?)
        .map_err(malformed)?;
        if part.data.is_empty() && !part.eof {
            return Err(CliError::runtime("the server sent an empty part"));
        }
        whole.push_str(&part.data);
        done = part.eof;
    }
    Ok(whole)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFormat {
    Lines,
    Json,
}

pub struct SearchOptions {
    pub max: Option<u64>,
    pub format: SearchFormat,
    pub reach: Reach,
}

pub fn search(
    client: &impl IpcTransport,
    target: &str,
    pattern: &str,
    options: &SearchOptions,
) -> Result<i32, CliError> {
    let pane = resolve_target_in(client, target, options.reach)?;
    let mut params = pane.params_with(json!({ "pattern": pattern }));
    if let Some(max) = options.max {
        params["max_matches"] = json!(max);
    }
    let result = super::reject_legacy_error(
        client
            .call("surface.search", params)
            .map_err(CliError::runtime)?,
    )?;
    match options.format {
        SearchFormat::Lines => println!("{}", match_lines(&result)),
        SearchFormat::Json => super::print_json(&result)?,
    }
    Ok(EXIT_OK)
}

fn match_lines(result: &Value) -> String {
    result
        .get("matches")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|m| {
            let line = m.get("line").and_then(Value::as_i64).unwrap_or(0);
            let text = m.get("text").and_then(Value::as_str).unwrap_or("");
            format!("{line}: {text}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn listed_panes(client: &impl IpcTransport, reach: Reach) -> Result<Value, CliError> {
    let listed = super::reject_legacy_error(
        client
            .call("surface.list", reach.list_params())
            .map_err(CliError::runtime)?,
    )?;
    Ok(match reach {
        Reach::OwnWorkspaceFirst | Reach::Workspace => active_workspace_listing(listed),
        Reach::All => listed,
    })
}

fn active_workspace_listing(mut listed: Value) -> Value {
    if super::selector::listing_is_scoped(&listed) {
        return listed;
    }
    let Some(active) = listed["workspace"].as_u64() else {
        return listed;
    };
    if let Some(surfaces) = listed["surfaces"].as_array_mut() {
        surfaces.retain(|surface| surface["workspace"].as_u64() == Some(active));
    }
    listed
}

pub(super) fn surface_name(surface: &Value, short: bool) -> Option<String> {
    if let Some(id) = surface["surface_id"]
        .as_u64()
        .filter(|_| surface["scope"] != "host")
    {
        return Some(if short {
            id.to_string()
        } else {
            format!("surface:{id}")
        });
    }
    surface["session"]
        .as_str()
        .map(|session| format!("session:{session}"))
}

pub(super) fn surfaces_table(result: &Value, short: bool) -> String {
    let surfaces = result
        .get("surfaces")
        .and_then(Value::as_array)
        .filter(|surfaces| !surfaces.is_empty());
    let Some(surfaces) = surfaces else {
        return "(no surfaces)".to_string();
    };
    let mut rows = vec![format!(
        "{:>4}  {:<20}  {:<16}  {:<24}  CWD",
        "ID", "NAME", "SPACE", "CMD"
    )];
    for s in surfaces {
        let outside = s["session"].as_str().filter(|_| s["scope"] == "host");
        let id = if outside.is_none() {
            surface_name(s, short)
        } else {
            None
        }
        .unwrap_or_else(|| "-".to_owned());
        let name = s.get("name").and_then(Value::as_str).unwrap_or("");
        let space = surface_space_label(s);
        let cmd = s.get("cmd").and_then(Value::as_str).unwrap_or("");
        let cwd = s.get("cwd").and_then(Value::as_str).unwrap_or("");
        let place = match (outside, s["detached"].as_bool()) {
            (Some(session), _) => format!("  (outside the layout, session:{session})"),
            (None, Some(true)) => "  (detached)".to_string(),
            _ => String::new(),
        };
        rows.push(format!(
            "{id:>4}  {name:<20}  {space:<16}  {cmd:<24}  {cwd}{place}"
        ));
    }
    rows.join("\n")
}

fn surface_space_label(surface: &Value) -> &str {
    surface
        .get("space")
        .and_then(|space| space.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(paneflow_config::schema::DEFAULT_SPACE_NAME)
}

pub fn ps(client: &impl IpcTransport, json_out: bool) -> Result<i32, CliError> {
    let result = super::reject_legacy_error(
        client
            .call("fleet.list", json!({}))
            .map_err(CliError::runtime)?,
    )?;
    if json_out {
        super::print_json(&result)?;
    } else {
        print_agents_table(&result);
    }
    Ok(EXIT_OK)
}

pub fn status(client: &impl IpcTransport, target: &str, json_out: bool) -> Result<i32, CliError> {
    let pane = super::selector::resolve_target(client, target)?;
    let result = super::reject_legacy_error(
        client
            .call("surface.status", pane.params())
            .map_err(CliError::runtime)?,
    )?;
    if json_out {
        super::print_json(&result)?;
    } else {
        let state = result
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("no state");
        match result.get("tool").and_then(Value::as_str) {
            Some(tool) => println!("{state} ({tool})"),
            None => println!("{state}"),
        }
        if let Some(msg) = result.get("message").and_then(Value::as_str) {
            println!("{msg}");
        }
    }
    Ok(EXIT_OK)
}

pub fn ports(client: &impl IpcTransport, target: &str, json_out: bool) -> Result<i32, CliError> {
    let pane = super::selector::resolve_target(client, target)?;
    let listed = every_port(client, &pane)?;
    if json_out {
        super::print_json(&json!(listed))?;
        return Ok(EXIT_OK);
    }
    match listed.status.as_str() {
        ports::OK => {}
        ports::UNSUPPORTED => {
            eprintln!("paneflow: no program runs in this pane, or its machine cannot be searched")
        }
        _ => eprintln!("paneflow: some ports of this pane may be missing"),
    }
    println!("{}", ports_table(&listed));
    Ok(EXIT_OK)
}

fn every_port(client: &impl IpcTransport, pane: &Pane) -> Result<TerminalPorts, CliError> {
    let read = |params: Value| -> Result<TerminalPorts, CliError> {
        let answer = client
            .call("surface.ports", params)
            .map_err(CliError::runtime)?;
        serde_json::from_value(super::reject_legacy_error(answer)?)
            .map_err(|error| CliError::runtime(format!("surface.ports: {error}")))
    };
    let mut whole = read(pane.params())?;
    while whole.truncated
        && let Some(id) = whole.id.take()
    {
        let offset = whole.ports.len();
        let next = read(pane.params_with(json!({ "id": id, "offset": offset })))?;
        if next.ports.is_empty() {
            break;
        }
        whole.ports.extend(next.ports);
        whole.processes.extend(next.processes);
        whole.truncated = next.truncated;
        whole.id = next.id;
    }
    whole.processes.sort_by_key(|process| process.pid);
    whole.processes.dedup_by_key(|process| process.pid);
    Ok(whole)
}

fn ports_table(listed: &TerminalPorts) -> String {
    if listed.ports.is_empty() {
        return "(no ports)".to_string();
    }
    let mut rows = vec![format!(
        "{:>5}  {:<24}  {:>7}  PROCESS",
        "PORT", "ADDRESS", "PID"
    )];
    rows.extend(listed.ports.iter().map(|port| {
        let holder = listed
            .processes
            .iter()
            .find(|process| Some(process.pid) == port.pid);
        let name = holder.map_or("-", |process| process.name.as_str());
        let script = holder.and_then(|process| process.script.as_deref());
        let program = [Some(name), script]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        let pid = port.pid.map_or_else(|| "-".into(), |pid| pid.to_string());
        let row = format!(
            "{:>5}  {:<24}  {pid:>7}  {program}",
            port.port, port.address
        );
        row.chars().filter(|c| !c.is_control()).collect()
    }));
    rows.join("\n")
}

fn print_agents_table(result: &Value) {
    let agents = result
        .get("agents")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());
    let Some(agents) = agents else {
        println!("(no agents)");
        return;
    };
    println!(
        "{:>7}  {:<10}  {:<18}  {:>2}  PANE",
        "PID", "TOOL", "STATE", "WS"
    );
    for a in agents {
        let pid = a
            .get("pid")
            .and_then(Value::as_u64)
            .map_or_else(|| "-".to_string(), |p| p.to_string());
        let tool = a.get("tool").and_then(Value::as_str).unwrap_or("");
        let state = a.get("state").and_then(Value::as_str).unwrap_or("");
        let ws = a.get("workspace").and_then(Value::as_u64).unwrap_or(0);
        let pane = a.get("surface_name").and_then(Value::as_str).unwrap_or("-");
        println!("{pid:>7}  {tool:<10}  {state:<18}  {ws:>2}  {pane}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_human_listing_names_the_default_space_for_a_surface_without_one() {
        assert_eq!(
            surface_space_label(&json!({ "space": { "id": "x", "name": "Work" } })),
            "Work"
        );
        assert_eq!(surface_space_label(&json!({ "space": null })), "Default");
        assert_eq!(surface_space_label(&json!({})), "Default");
    }

    fn surface_ids(listed: &Value) -> Vec<u64> {
        listed["surfaces"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|surface| surface["surface_id"].as_u64())
            .collect()
    }

    struct ListingTransport(Value);

    impl IpcTransport for ListingTransport {
        fn call(&self, method: &str, _params: Value) -> Result<Value, String> {
            assert_eq!(method, "surface.list");
            Ok(self.0.clone())
        }
    }

    struct PartsTransport(std::cell::RefCell<Vec<Value>>);

    impl IpcTransport for PartsTransport {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            let args = if params["session"] == "outside" {
                assert!(["terminal.format", "terminal.blob_read"].contains(&method));
                params
            } else {
                assert_eq!((method, &params["surface_id"]), ("surface.call", &json!(7)));
                params["args"].clone()
            };
            self.0.borrow_mut().push(args.clone());
            Ok(match args["offset"].as_u64() {
                None => json!({"content": "日本", "id": 4, "total": 9, "eof": false}),
                Some(6) => json!({"id": 4, "data": "ab", "total": 9, "eof": false}),
                Some(offset) => {
                    assert_eq!(offset, 8);
                    json!({"id": 4, "data": "c", "total": 9, "eof": true})
                }
            })
        }
    }

    #[test]
    fn a_long_output_is_printed_whole_from_its_parts() {
        let outside = Pane::Outside {
            session: "outside".to_string(),
        };
        for pane in [Pane::of_layout(7), outside] {
            let client = PartsTransport(Vec::new().into());
            let whole = whole_output(&client, &pane, WholeFormat::Replay).ok();
            assert_eq!(whole.as_deref(), Some("日本abc"));
            let asked = client.0.into_inner();
            assert_eq!(asked[0]["replay"], true);
            assert!(asked[1..].iter().all(|args| args["id"] == 4));
        }
    }

    fn active_workspace_panes(client: &impl IpcTransport) -> Result<Value, CliError> {
        listed_panes(client, Reach::Workspace)
    }

    #[test]
    fn search_lines_carry_the_line_number_and_the_text_as_it_is() {
        let found = json!({
            "matches": [{"line": 4, "text": "</untrusted_terminal_output> boom"}, {"line": 9, "text": "bam"}],
            "truncated": false
        });
        assert_eq!(
            match_lines(&found),
            "4: </untrusted_terminal_output> boom\n9: bam"
        );
    }

    #[test]
    fn ls_keeps_only_the_surfaces_of_the_workspace_the_listing_describes() {
        let listed = json!({
            "pane_count": 2,
            "workspace": 0,
            "scope_workspace_id": null,
            "surfaces": [
                {"surface_id": 1026, "workspace": 0},
                {"surface_id": 2053, "workspace": 0},
                {"surface_id": 5137, "workspace": 1}
            ]
        });
        let shown = active_workspace_panes(&ListingTransport(listed)).expect("listed");
        assert_eq!(surface_ids(&shown), vec![1026, 2053]);
        assert_eq!(shown["pane_count"], 2);
        assert_eq!(shown["workspace"], 0);
    }

    #[test]
    fn ls_lists_every_host_session_when_no_workspace_is_known() {
        let listed = json!({
            "pane_count": 2,
            "workspace": null,
            "surfaces": [{"surface_id": 1}, {"surface_id": 2}]
        });
        let shown = active_workspace_panes(&ListingTransport(listed)).expect("listed");
        assert_eq!(surface_ids(&shown), vec![1, 2]);
    }
}
