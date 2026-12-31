use std::ffi::{OsStr, OsString};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use clap::Parser;
use paneflow_api::methods::ports::{ListeningPort, TerminalPorts};
use paneflow_host::pages::{OPEN_PROGRAM, SHOWS_PAGES};
use serde_json::{Value, json};
use url::{Host, Url};

use super::{CliError, EXIT_OK, ask_cmd::env_id, client_cmd, server};

const WORKSPACE_LINK: &str = "paneflow://workspace/";
const DEEPEST_PAGE: u8 = 4;

#[derive(Parser, Debug)]
#[command(
    name = OPEN_PROGRAM,
    version,
    about = "Open addresses and files on the computer of the Paneflow window",
    long_about = "Open addresses and files on the computer of the Paneflow window.\n\nPaneflow sets BROWSER to this program in its terminals, so a program that opens a page opens it where you are. When a sign-in page comes back to a port of this machine, the window listens on the same port until the sign-in is over. Set PANEFLOW_BROWSER=off to leave BROWSER alone."
)]
struct OpenProgram {
    #[arg(
        long,
        value_name = "CLIENT",
        help = "The window to open in: its id, its label, or the last 4 to 32 hexadecimal digits of its id; PANEFLOW_CLIENT by default"
    )]
    client: Option<String>,
    #[arg(short, long, help = "Say which window opens it, and why")]
    verbose: bool,
    #[arg(required = true, value_name = "URL|FILE")]
    operands: Vec<OsString>,
}

pub(crate) fn is_program(argv0: Option<&OsStr>) -> bool {
    argv0
        .map(Path::new)
        .and_then(Path::file_stem)
        .and_then(OsStr::to_str)
        .is_some_and(|stem| stem.eq_ignore_ascii_case(OPEN_PROGRAM))
}

pub(crate) fn run_program() -> i32 {
    let asked = OpenProgram::parse();
    let opened = asked
        .operands
        .iter()
        .map(|operand| page_of(operand))
        .collect::<Result<Vec<_>, _>>()
        .and_then(|pages| open(&pages, asked.client, asked.verbose));
    match opened {
        Ok(()) => EXIT_OK,
        Err(error) => {
            eprintln!("{OPEN_PROGRAM}: {}", error.message);
            error.code
        }
    }
}

pub(crate) fn take_addresses(operands: &mut Vec<PathBuf>) -> Result<Vec<Url>, CliError> {
    let mut pages = Vec::new();
    let mut refused = None;
    operands.retain(|operand| {
        let is_address = !operand.exists() && operand.to_str().is_some_and(has_a_scheme);
        if is_address {
            match page_of(operand.as_os_str()) {
                Ok(page) => pages.push(page),
                Err(error) => refused = refused.take().or(Some(error)),
            }
        }
        !is_address
    });
    refused.map_or(Ok(pages), Err)
}

fn has_a_scheme(text: &str) -> bool {
    text.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme.starts_with(|first: char| first.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
    })
}

fn page_of(operand: &OsStr) -> Result<Url, CliError> {
    let shown = operand.to_string_lossy();
    let path = Path::new(operand);
    if path.exists() || !has_a_scheme(&shown) {
        return page_of_a_file(path, &shown);
    }
    let page = Url::parse(&shown)
        .map_err(|error| CliError::target(format!("{shown} is not a URL: {error}")))?;
    match page.scheme() {
        "http" | "https" | "mailto" => Ok(page),
        "file" => {
            let path = page.to_file_path().map_err(|()| {
                CliError::target(format!("{shown} does not name a file of this machine"))
            })?;
            page_of_a_file(&path, &shown)
        }
        _ if page.as_str().starts_with(WORKSPACE_LINK) => Ok(page),
        _ => Err(CliError::target(format!(
            "Paneflow can't open \"{shown}\". It opens http, https and mailto links, links to a workspace, and files."
        ))),
    }
}

fn page_of_a_file(path: &Path, shown: &str) -> Result<Url, CliError> {
    let found = std::fs::metadata(path)
        .map_err(|_| CliError::target(format!("{shown}: no such file, and not a URL")))?;
    if found.is_dir() {
        return Err(CliError::target(format!(
            "{shown} is a directory, and only files can be opened"
        )));
    }
    let path = std::path::absolute(path)
        .map_err(|error| CliError::runtime(format!("{shown}: {error}")))?;
    Url::from_file_path(path)
        .map_err(|()| CliError::runtime(format!("{shown} has no address of its own")))
}

pub(crate) fn open(pages: &[Url], client: Option<String>, explains: bool) -> Result<(), CliError> {
    let server = server::server()?;
    let surface = env_id("PANEFLOW_SURFACE_ID");
    let (client, why) = chosen_client(server, client, surface)?;
    if explains {
        eprintln!("{OPEN_PROGRAM}: using {client}, {why}");
    }
    for page in pages {
        let forward = return_port(page, || listeners_of(server, surface?), &ancestors());
        if let Some((forward, why)) = forward.as_ref().filter(|_| explains) {
            let port = &forward["port"];
            eprintln!("{OPEN_PROGRAM}: asking for a forward of port {port}: {why}");
        }
        let mut args = json!({"url": page.as_str()});
        if let Some((forward, _)) = forward {
            args["forward"] = forward;
        }
        server.call(
            "client.perform",
            json!({
                "client_id": client,
                "action": SHOWS_PAGES,
                "args": args,
                "origin": "cli",
                "surface_id": surface,
            }),
        )?;
    }
    Ok(())
}

fn chosen_client(
    server: &server::Server,
    named: Option<String>,
    surface: Option<u64>,
) -> Result<(String, &'static str), CliError> {
    let named = named
        .or_else(|| std::env::var(client_cmd::CLIENT_ENV).ok())
        .filter(|named| !named.trim().is_empty());
    if let Some(named) = named {
        return Ok((client_cmd::find(server, &named)?, "the one you named"));
    }
    let listed = server.call("client.list", json!({"performs": SHOWS_PAGES}))?;
    let able: Vec<&str> = listed["clients"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|client| client["client_id"].as_str())
        .collect();
    let owner = surface
        .and_then(|surface| {
            server
                .call("surface.describe", json!({"surface_id": surface}))
                .ok()
        })
        .and_then(|described| described["surface"]["owner"].as_str().map(str::to_owned));
    if let Some(owner) = owner.filter(|owner| able.contains(&owner.as_str())) {
        return Ok((owner, "the window that shows this pane"));
    }
    match able.as_slice() {
        [only] => Ok(((*only).to_owned(), "the only window connected")),
        [] => Err(CliError::target(
            "no Paneflow window is connected to open it",
        )),
        several => Err(CliError::target(format!(
            "{} windows are connected ({}); name one with --client",
            several.len(),
            several.join(", ")
        ))),
    }
}

fn listeners_of(server: &server::Server, surface: u64) -> Option<Vec<ListeningPort>> {
    let listed = server
        .call("surface.ports", json!({"surface_id": surface}))
        .ok()?;
    let listed: TerminalPorts = serde_json::from_value(listed).ok()?;
    Some(
        listed
            .ports
            .into_iter()
            .filter(|listener| {
                listener
                    .address
                    .parse::<IpAddr>()
                    .is_ok_and(|address| address.is_loopback() || address.is_unspecified())
            })
            .collect(),
    )
}

fn is_web(page: &Url) -> bool {
    matches!(page.scheme(), "http" | "https")
}

fn is_of_this_machine(page: &Url) -> bool {
    match page.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

fn ports_it_comes_back_to(page: &Url, depth: u8, found: &mut Vec<u16>) {
    let fields = [page.query(), page.fragment()].into_iter().flatten();
    let values = fields.flat_map(|text| url::form_urlencoded::parse(text.as_bytes()));
    for (_, value) in values {
        let Ok(next) = Url::parse(value.trim()) else {
            continue;
        };
        if !is_web(&next) {
            continue;
        }
        match next.port().filter(|_| is_of_this_machine(&next)) {
            Some(port) => found.push(port),
            None if depth > 0 => ports_it_comes_back_to(&next, depth - 1, found),
            None => {}
        }
    }
}

fn return_port(
    page: &Url,
    listeners: impl FnOnce() -> Option<Vec<ListeningPort>>,
    ancestors: &[u32],
) -> Option<(Value, String)> {
    if !is_web(page) || is_of_this_machine(page) {
        return None;
    }
    let mut named = Vec::new();
    ports_it_comes_back_to(page, DEEPEST_PAGE, &mut named);
    let listeners = listeners().unwrap_or_default();
    let of = |port: &u16| listeners.iter().find(|listener| listener.port == *port);
    if let Some(listener) = named.iter().find_map(of) {
        let port = listener.port;
        let why = format!("the page comes back to port {port}, where a program listens");
        return Some((forward_to(listener), why));
    }
    if let Some(port) = named.first() {
        let why = format!(
            "the page comes back to port {port}, where nothing in this terminal listens yet"
        );
        return Some((json!({"port": port}), why));
    }
    let mut own = listeners
        .iter()
        .filter(|listener| listener.pid.is_some_and(|pid| ancestors.contains(&pid)));
    let listener = own.next()?;
    let is_the_only_port = own.all(|other| other.port == listener.port);
    is_the_only_port.then(|| {
        let why = format!(
            "the program that opened the page listens on port {}",
            listener.port
        );
        (forward_to(listener), why)
    })
}

fn forward_to(listener: &ListeningPort) -> Value {
    let mut forward = json!({"port": listener.port});
    let loopback = listener
        .address
        .parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback());
    if loopback {
        forward["address"] = json!(listener.address);
    }
    if let Some(pid) = listener.pid {
        forward["pid"] = json!(pid);
    }
    forward
}

fn ancestors() -> Vec<u32> {
    #[cfg(windows)]
    let running: Vec<(u32, u32)> = paneflow_host::process::windows_process_entries_named()
        .unwrap_or_default()
        .into_iter()
        .map(|entry| (entry.pid, entry.parent_pid))
        .collect();
    #[cfg(unix)]
    let running: Vec<(u32, u32)> = paneflow_host::process::unix_process_entries()
        .unwrap_or_default()
        .into_iter()
        .map(|(process, parent, _)| (process.pid, parent))
        .collect();
    let mut found = Vec::new();
    let mut child = std::process::id();
    while let Some((_, parent)) = running
        .iter()
        .find(|(pid, parent)| *pid == child && *parent != 0 && !found.contains(parent))
    {
        found.push(*parent);
        child = *parent;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener(port: u16, address: &str, pid: u32) -> ListeningPort {
        ListeningPort {
            port,
            address: address.into(),
            protocol: "tcp".into(),
            first_seen_at_ms: 0,
            pid: Some(pid),
        }
    }

    fn asked(page: &str, listeners: &[ListeningPort]) -> Option<Value> {
        let page = Url::parse(page).unwrap();
        return_port(&page, || Some(listeners.to_vec()), &[70, 7]).map(|(forward, _)| forward)
    }

    #[test]
    fn a_sign_in_page_names_the_port_it_comes_back_to() {
        let back = "https://id.example/authorize?client=1&redirect_uri=http%3A%2F%2Flocalhost%3A8976%2Fcallback";
        assert_eq!(asked(back, &[]), Some(json!({"port": 8976})));
        assert_eq!(
            asked(
                back,
                &[listener(1, "127.0.0.1", 7), listener(8976, "127.0.0.1", 42)]
            ),
            Some(json!({"port": 8976, "address": "127.0.0.1", "pid": 42}))
        );
        assert_eq!(
            asked(back, &[listener(8976, "0.0.0.0", 42)]),
            Some(json!({"port": 8976, "pid": 42}))
        );
        for page in [
            "https://id.example/#redirect_uri=%20http://[::1]:8976/",
            "https://id.example/?next=https%3A%2F%2Fother.example%2F%3Fback%3Dhttp%253A%252F%252Fapp.localhost%253A8976",
        ] {
            assert_eq!(asked(page, &[]), Some(json!({"port": 8976})), "{page}");
        }
        for page in [
            "https://id.example/?redirect_uri=https%3A%2F%2Fapp.example%3A8976",
            "https://id.example/?redirect_uri=http%3A%2F%2Flocalhost",
            "https://id.example/?port=8976",
            "http://localhost:3000/?redirect_uri=http%3A%2F%2Flocalhost%3A8976",
            "mailto:me@example.com?body=http%3A%2F%2Flocalhost%3A8976",
        ] {
            assert_eq!(asked(page, &[]), None, "{page}");
        }
    }

    #[test]
    fn a_page_without_a_return_address_comes_back_to_the_one_port_of_its_program() {
        let page = "https://id.example/device";
        let (own, stranger) = (listener(9000, "::1", 7), listener(9001, "127.0.0.1", 8));
        assert_eq!(
            asked(page, &[stranger.clone(), own.clone()]),
            Some(json!({"port": 9000, "address": "::1", "pid": 7}))
        );
        assert_eq!(asked(page, &[stranger]), None);
        let several = [own, listener(9002, "127.0.0.1", 70)];
        assert_eq!(asked(page, &several), None);
    }

    #[test]
    fn a_file_that_exists_is_a_file_and_every_other_operand_needs_a_scheme_that_opens() {
        let folder = tempfile::tempdir().unwrap();
        let report = folder.path().join("a report.html");
        std::fs::write(&report, "x").unwrap();
        let page = page_of(report.as_os_str()).unwrap();
        assert!(
            page.as_str().starts_with("file:///") && page.as_str().ends_with("a%20report.html")
        );
        assert_eq!(page_of(page.as_str().as_ref()).unwrap(), page);
        let refusal = |operand: &OsStr| page_of(operand).unwrap_err().message;
        assert!(refusal(folder.path().as_os_str()).ends_with("only files can be opened"));
        assert_eq!(
            refusal("missing.txt".as_ref()),
            "missing.txt: no such file, and not a URL"
        );
        for (operand, opens) in [
            ("https://example.com", true),
            ("mailto:me@example.com", true),
            ("paneflow://workspace/3?host=a", true),
            ("paneflow://setup", false),
            ("javascript:alert(1)", false),
        ] {
            assert_eq!(page_of(operand.as_ref()).is_ok(), opens, "{operand}");
        }
        let mut operands = vec![
            report.clone(),
            "https://example.com".into(),
            r"C:\no".into(),
        ];
        let pages = take_addresses(&mut operands).unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(operands, [report, r"C:\no".into()]);
    }

    #[test]
    fn this_program_descends_from_the_one_that_started_it() {
        let found = ancestors();
        assert!(!found.is_empty() && !found.contains(&std::process::id()));
    }

    #[test]
    fn only_a_program_of_that_name_opens_its_operands() {
        assert!(is_program(Some("paneflow-open".as_ref())));
        assert!(is_program(Some(
            "/home/u/.paneflow/bin/open/paneflow-open".as_ref()
        )));
        assert!(!is_program(Some("/usr/bin/paneflow".as_ref())));
        assert!(!is_program(None));
    }
}
