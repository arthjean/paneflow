mod screen;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, IsTerminal as _, Write as _};
use std::time::Duration;

use paneflow_api::methods::hosts::{
    HostList, label_fault, label_from_name, labels_match, ssh_address,
};
use paneflow_host::ssh::{Questions, RemoteShell, in_a_terminal, quoted};
use serde_json::{Value, json};

use super::server::{self, accepts, asking_here};
use super::{CliError, EXIT_OK};
use screen::{Screen, printable};

const INSTALLER: &str = include_str!("../../../packaging/server/install.sh");
const RELEASE_KEYS: [Option<&str>; 2] = [
    option_env!("PANEFLOW_MINISIGN_PUBKEY"),
    option_env!("PANEFLOW_MINISIGN_PUBKEY_NEXT"),
];
const LOGIN_WAIT: Duration = Duration::from_secs(30);
const QUESTION_WAIT: Duration = Duration::from_secs(120);
const STEP_WAIT: Duration = Duration::from_secs(15 * 60);
const LONGEST_ANSWER: usize = 1024 * 1024;
const PROBE: &str = r#"fact() { printf '%s=%s\n' "$1" "$(printf %s "$2" | tr '\n' ' ')"; }
fact system "$(uname -s)"
fact account "$(id -un)"
[ "$(uname -s)" = Linux ] || exit 0
if [ ! -d /run/systemd/system ] || ! command -v systemctl >/dev/null; then
    fact systemd none
else
    export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
    if refusal=$(systemctl --user show --property=UnitPath 2>&1 >/dev/null); then
        fact systemd ready
    else
        fact systemd refused
        fact refusal "$refusal"
    fi
fi
if [ "$(id -u)" = 0 ]; then fact sudo root
elif ! command -v sudo >/dev/null; then fact sudo none
elif sudo -n true 2>/dev/null; then fact sudo free
else fact sudo asks
fi"#;

pub struct Asked {
    pub address: String,
    pub package: bool,
    pub label: Option<String>,
    pub yes: bool,
    pub version: Option<String>,
    pub base_url: Option<String>,
    pub public_keys: Vec<String>,
    pub json: bool,
}

fn refused(message: impl Into<String>) -> CliError {
    CliError::runtime(message)
}

enum Listing {
    Saved(String),
    ToSave(String),
}

impl Listing {
    fn label(&self) -> &str {
        match self {
            Self::Saved(label) | Self::ToSave(label) => label,
        }
    }
}

fn listing(hosts: &HostList, address: &str, label: Option<&str>) -> Result<Listing, CliError> {
    let target = |address: &str| {
        ssh_address(address).map(|target| (target.destination, target.port.map(str::to_owned)))
    };
    let (destination, port) = target(address).ok_or_else(|| {
        refused(format!(
            "{address:?} is not an address such as ssh://user@machine"
        ))
    })?;
    let wanted = Some((destination.clone(), port));
    let saved = hosts
        .hosts
        .iter()
        .find(|host| host.endpoints.iter().any(|saved| target(saved) == wanted));
    if let Some(saved) = saved {
        if label.is_some_and(|label| label != saved.label) {
            return Err(refused(format!(
                "{address} is already saved as {:?}. Leave out --label, or remove that entry first with `paneflow hosts rm`. Nothing was changed.",
                saved.label
            )));
        }
        return Ok(Listing::Saved(saved.label.clone()));
    }
    let label = label.map_or_else(
        || {
            let machine = destination
                .split_once('@')
                .map_or(destination.as_str(), |(_, machine)| machine);
            label_from_name(machine)
        },
        str::to_owned,
    );
    if let Some(fault) = label_fault(&label) {
        return Err(refused(format!("--label: {fault}. Nothing was changed.")));
    }
    if hosts
        .hosts
        .iter()
        .any(|host| labels_match(&host.label, &label))
    {
        return Err(refused(format!(
            "another server is already saved as {label:?}. Choose a name for this one with --label. Nothing was changed."
        )));
    }
    Ok(Listing::ToSave(label))
}

fn trusted_keys(asked: &[String]) -> Result<String, CliError> {
    let keys: Vec<&str> = if asked.is_empty() {
        RELEASE_KEYS
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .collect()
    } else {
        asked.iter().map(String::as_str).collect()
    };
    if keys.is_empty() {
        return Err(refused(
            "this build of Paneflow holds no public key, so it cannot check a download. Pass --public-key. Nothing was changed.",
        ));
    }
    let base64 = |key: &&str| {
        key.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
    };
    if let Some(key) = keys.iter().find(|key| !base64(key)) {
        return Err(refused(format!(
            "{key:?} is not a minisign public key. Nothing was changed."
        )));
    }
    Ok(keys.join(" "))
}

fn installer_options(asked: &Asked) -> Result<Vec<String>, CliError> {
    let mut options = vec![
        if asked.package { "--package" } else { "--user" }.to_owned(),
        "--public-key".into(),
        trusted_keys(&asked.public_keys)?,
    ];
    if let Some(url) = &asked.base_url {
        if !url.contains("://") || !url.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(refused(format!(
                "{url:?} is not a download address. Nothing was changed."
            )));
        }
        options.extend(["--base-url".into(), url.clone()]);
    }
    Ok(options)
}

fn installer(options: &[String], more: &[&str]) -> String {
    let options = options
        .iter()
        .map(String::as_str)
        .chain(more.iter().copied());
    options.fold(
        format!("sh -c {} paneflow-server-install", quoted(INSTALLER)),
        |command, option| format!("{command} {}", quoted(option)),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Administrator {
    Already,
    WithoutAPassword,
    Asks,
    Unavailable,
}

struct Machine<'a> {
    name: String,
    address: &'a str,
    questions: Questions,
    shell: RemoteShell,
    screen: RefCell<Screen<io::Stderr>>,
    yes: bool,
}

struct Facts(HashMap<String, String>);

impl Facts {
    fn read(text: &str) -> Self {
        Self(
            text.lines()
                .filter_map(|line| line.split_once('='))
                .map(|(key, value)| (key.to_owned(), printable(value)))
                .collect(),
        )
    }

    fn get(&self, key: &str) -> &str {
        self.0.get(key).map_or("", String::as_str)
    }
}

impl<'a> Machine<'a> {
    fn connect(address: &'a str, yes: bool) -> Result<Self, CliError> {
        let name = ssh_address(address)
            .map(|target| target.destination)
            .unwrap_or_default();
        let questions = asking_here();
        let shell = RemoteShell::open(address, &questions, LOGIN_WAIT).map_err(|error| {
            if error.kind() == io::ErrorKind::Unsupported {
                refused(format!(
                    "{name}: {} Paneflow installs its server only on Linux so far. Nothing was changed.",
                    printable(&error.to_string())
                ))
            } else {
                refused(format!("{name}: {error} Nothing was changed."))
            }
        })?;
        Ok(Self {
            screen: RefCell::new(Screen::of(&name)),
            name,
            address,
            questions,
            shell,
            yes,
        })
    }

    fn say(&self, text: &str) {
        self.screen.borrow_mut().line(text);
    }

    fn cut(&self, error: &io::Error) -> CliError {
        refused(format!(
            "the connection to {} ended before the installation did: {}. Run the same command again to carry on.",
            self.name,
            printable(&error.to_string()).trim_end_matches('.')
        ))
    }

    fn ask(&self, script: &str) -> Result<(i32, String), CliError> {
        let mut said = String::new();
        let status = self
            .shell
            .run(script, QUESTION_WAIT, &mut |line| {
                if said.len() + line.len() < LONGEST_ANSWER {
                    said.push_str(line);
                    said.push('\n');
                }
            })
            .map_err(|error| self.cut(&error))?;
        Ok((status, said))
    }

    fn does(&self, script: &str) -> Result<bool, CliError> {
        self.shell
            .run(script, STEP_WAIT, &mut |line| self.say(line))
            .map(|status| status == 0)
            .map_err(|error| self.cut(&error))
    }

    fn does_as_administrator(
        &self,
        rights: Administrator,
        command: &str,
    ) -> Result<bool, CliError> {
        let asks = match rights {
            Administrator::Already => return self.does(command),
            Administrator::WithoutAPassword => return self.does(&format!("sudo -n {command}")),
            Administrator::Unavailable => return Ok(false),
            Administrator::Asks => format!("sudo {command}"),
        };
        let mut screen = self.screen.borrow_mut();
        let ended = in_a_terminal(self.address, &self.questions, &asks, &mut |output| {
            let _ = screen.write(output);
        });
        screen.end_line();
        ended
            .map(|status| status.success())
            .map_err(|error| self.cut(&error))
    }

    fn agrees(&self, question: &str) -> Result<bool, CliError> {
        if self.yes {
            return Ok(true);
        }
        agrees_here(question)
    }
}

fn agrees_here(question: &str) -> Result<bool, CliError> {
    let answer = || {
        let mut output = io::stderr().lock();
        write!(output, "{question} [y/N] ")?;
        output.flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        Ok(accepts(&answer))
    };
    answer().map_err(|error: io::Error| refused(format!("cannot confirm: {error}")))
}

fn administrator(machine: &Machine<'_>) -> Result<(String, Administrator), CliError> {
    let name = &machine.name;
    let facts = Facts::read(&machine.ask(PROBE)?.1);
    match facts.get("system") {
        "Linux" => {}
        other => {
            let system = match other {
                "" => "a system that does not name itself",
                "Darwin" => "macOS",
                _ if ["MINGW", "MSYS", "CYGWIN", "Windows"]
                    .iter()
                    .any(|windows| other.starts_with(windows)) =>
                {
                    "Windows"
                }
                other => other,
            };
            return Err(refused(format!(
                "{name} runs {system}, and Paneflow installs its server only on Linux so far. Nothing was changed."
            )));
        }
    }
    match facts.get("systemd") {
        "ready" => {}
        "refused" => {
            return Err(refused(format!(
                "systemd on {name} does not answer for this account, so it cannot keep the server running: {}. Nothing was changed.",
                facts.get("refusal")
            )));
        }
        _ => {
            return Err(refused(format!(
                "{name} does not run systemd, which keeps the server running and starts it with the machine. Nothing was changed."
            )));
        }
    }
    let rights = match facts.get("sudo") {
        "root" => Administrator::Already,
        "free" => Administrator::WithoutAPassword,
        "asks" => Administrator::Asks,
        _ => Administrator::Unavailable,
    };
    Ok((facts.get("account").to_owned(), rights))
}

fn someone_is_here() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

struct Software {
    program: String,
    version: String,
    changed: bool,
}

fn install_software(
    machine: &Machine<'_>,
    asked: &Asked,
    account: &str,
    rights: Administrator,
) -> Result<Software, CliError> {
    let name = &machine.name;
    let options = installer_options(asked)?;
    let wanted: Vec<&str> = asked
        .version
        .iter()
        .flat_map(|version| ["--version", version])
        .collect();
    let mut check = vec!["--check"];
    check.extend(&wanted);
    let (status, said) = machine.ask(&installer(&options, &check))?;
    if status != 0 {
        let reason: Vec<String> = said
            .lines()
            .map(printable)
            .map(|line| {
                line.strip_prefix("paneflow: ")
                    .map_or(line.clone(), str::to_owned)
            })
            .collect();
        let mut reason = reason.join("\n");
        if !reason.contains("Nothing was changed") {
            reason.push_str(" Nothing was changed.");
        }
        return Err(refused(format!("{name}: {reason}")));
    }
    let facts = Facts::read(&said);
    let (owner, installed) = (facts.get("owner"), facts.get("installed"));
    let program = facts.get("program").to_owned();
    if owner == "application" || owner == "package" && !asked.package {
        if installed.is_empty() {
            return Err(refused(format!(
                "Paneflow is installed on {name} in {program}, but it does not run there. Repair or remove it first. Nothing was changed."
            )));
        }
        let (_, help) = machine.ask(&format!("{} server install --help", quoted(&program)))?;
        let runs_as_a_service = help
            .lines()
            .any(|line| line.starts_with("Usage:") && line.contains("server install"));
        if !runs_as_a_service {
            return Err(refused(format!(
                "Paneflow {installed} is installed on {name} in {program}, and it is too old to run as a service. Update it there first. Nothing was changed."
            )));
        }
        machine.say(&format!(
            "Paneflow {installed} is already installed in {program}. This command does not update it{}.",
            if owner == "package" { " without --package" } else { "" }
        ));
        return Ok(Software {
            version: installed.to_owned(),
            program,
            changed: false,
        });
    }
    let version = facts.get("version").to_owned();
    if facts.get("action") != "install" {
        machine.say(&format!("Paneflow server {version} is already installed."));
        return Ok(Software {
            program,
            version,
            changed: false,
        });
    }
    if asked.package {
        if rights == Administrator::Unavailable {
            return Err(refused(format!(
                "--package needs administrator rights, and {account} cannot use sudo on {name}. Without --package, the server is installed for {account} alone. Nothing was changed."
            )));
        }
        if rights == Administrator::Asks && !someone_is_here() {
            return Err(refused(format!(
                "sudo on {name} asks for a password, and nobody is at a terminal to give it. Nothing was changed."
            )));
        }
    }
    let what = match (installed, asked.package) {
        ("", false) => format!("Install Paneflow server {version} on {name}, for {account} alone?"),
        ("", true) => format!(
            "Install the paneflow-server package {version} on {name} as an administrator, for every account?"
        ),
        (old, _) => format!("Replace Paneflow server {old} with {version} on {name}?"),
    };
    if !machine.agrees(&what)? {
        return Err(refused(format!("canceled. Nothing was changed on {name}.")));
    }
    let command = installer(&options, &["--version", &version, "--replaces", installed]);
    let ended = if asked.package {
        machine.does_as_administrator(rights, &command)?
    } else {
        machine.does(&command)?
    };
    let (_, answered) = machine.ask(&format!("{} --version", quoted(&program)))?;
    if !ended || printable(&answered) != format!("paneflow {version}") {
        return Err(refused(format!(
            "Paneflow server {version} was not installed on {name}. Run the same command again once the problem above is solved."
        )));
    }
    Ok(Software {
        program,
        version,
        changed: true,
    })
}

fn status(machine: &Machine<'_>, program: &str) -> Result<Value, CliError> {
    let (_, said) = machine.ask(&format!("{program} server status 2>/dev/null"))?;
    Ok(serde_json::from_str(&said).unwrap_or(Value::Null))
}

fn is_set_up(service: &Value) -> bool {
    service["starts_at"].is_string() && service["program_missing"] != json!(true)
}

fn set_the_service_up(
    machine: &Machine<'_>,
    software: &Software,
    account: &str,
) -> Result<Value, CliError> {
    let name = &machine.name;
    let program = quoted(&software.program);
    let before = status(machine, &program)?;
    let service = &before["service"];
    let runs = before["version"].is_string();
    if is_set_up(service) && runs {
        return replace_an_older_server(machine, software, before);
    }
    let (question, command) = if is_set_up(service) {
        (
            format!("Start the server of {account} on {name}?"),
            format!("{program} host start >/dev/null"),
        )
    } else {
        (
            format!("Set the server up as a service of {account} on {name}, and start it?"),
            format!("{program} server install"),
        )
    };
    if !machine.agrees(&question)? {
        return Err(refused(format!(
            "canceled. Paneflow {} is installed on {name}, and its server was left as it was.",
            software.version
        )));
    }
    let done = machine.does(&command)?;
    let after = status(machine, &program)?;
    if !done || !is_set_up(&after["service"]) || !after["version"].is_string() {
        return Err(refused(format!(
            "the server did not start on {name}. Run the same command again once the problem above is solved."
        )));
    }
    Ok(after)
}

fn replace_an_older_server(
    machine: &Machine<'_>,
    software: &Software,
    before: Value,
) -> Result<Value, CliError> {
    let running = printable(before["version"].as_str().unwrap_or_default());
    if running == software.version {
        return Ok(before);
    }
    let name = &machine.name;
    let program = quoted(&software.program);
    let later = |reason: &str| {
        machine.say(&format!(
            "{reason}The server keeps running version {running} until it restarts. To switch, run `paneflow server restart` there, which ends the running programs."
        ));
    };
    let programs = before["session_count"].as_u64().unwrap_or(1);
    let command = if programs == 0 {
        if !machine.agrees(&format!(
            "Restart the server on {name} to switch from {running} to {}? Nothing runs in it.",
            software.version
        ))? {
            later("");
            return Ok(before);
        }
        format!("{program} server stop --if-idle && {program} host start >/dev/null 2>&1")
    } else {
        let ends_them = !machine.yes
            && agrees_here(&format!(
                "Restart the server on {name} to switch from {running} to {}? This ENDS every program running there ({programs}).",
                software.version
            ))?;
        if !ends_them {
            later(&format!("Programs running in it: {programs}. "));
            return Ok(before);
        }
        format!("{program} server restart --yes")
    };
    if !machine.does(&command)? {
        later("The server was not restarted. ");
    }
    let after = status(machine, &program)?;
    if after["version"].is_string() {
        return Ok(after);
    }
    Err(refused(format!(
        "the server did not come back on {name}. Run the same command again to start it."
    )))
}

fn start_with_the_machine(
    machine: &Machine<'_>,
    software: &Software,
    account: &str,
    rights: Administrator,
    now: Value,
) -> Result<Value, CliError> {
    if now["service"]["boot_refused"].is_null() {
        return Ok(now);
    }
    let usable = match rights {
        Administrator::Asks => someone_is_here(),
        Administrator::Unavailable => false,
        Administrator::Already | Administrator::WithoutAPassword => true,
    };
    let command = format!("loginctl enable-linger {}", quoted(account));
    if usable
        && machine.agrees(&format!(
            "Let the server start with {}, and not only when {account} logs in? This runs `{command}` there as an administrator.",
            machine.name
        ))?
    {
        machine.does_as_administrator(rights, &command)?;
        return status(machine, &quoted(&software.program));
    }
    Ok(now)
}

pub fn install(asked: &Asked) -> Result<i32, CliError> {
    if ssh_address(&asked.address).is_none() {
        return Err(refused(format!(
            "{:?} is not an address such as ssh://user@machine",
            asked.address
        )));
    }
    installer_options(asked)?;
    if !asked.yes && !someone_is_here() {
        return Err(refused(
            "installing on another machine asks before each step. Run this in a terminal, or pass --yes. Nothing was changed.",
        ));
    }
    let list = server::server()?;
    let listing = listing(&list.hosts()?, &asked.address, asked.label.as_deref())?;
    let may_save = list.call("system.whoami", json!({}))?["principal"] != json!("pane");
    if !may_save && matches!(listing, Listing::ToSave(_)) {
        eprintln!(
            "paneflow: a program in a Paneflow terminal cannot change your list of servers, so this machine will not be saved."
        );
    }
    let machine = Machine::connect(&asked.address, asked.yes)?;
    let name = &machine.name;
    let (account, rights) = administrator(&machine)?;
    let software = install_software(&machine, asked, &account, rights)?;
    let now = set_the_service_up(&machine, &software, &account)?;
    let now = start_with_the_machine(&machine, &software, &account, rights, now)?;
    let reached = machine
        .shell
        .reaches_paneflow(QUESTION_WAIT)
        .map_err(|error| machine.cut(&error))?;
    if let Err(said) = reached {
        return Err(refused(format!(
            "the server runs on {name}, but a command sent over ssh cannot reach it: {}",
            printable(&said)
        )));
    }
    let saved = match &listing {
        Listing::Saved(_) => true,
        Listing::ToSave(_) if !may_save => false,
        Listing::ToSave(label) => {
            let agreed = machine.agrees(&format!(
                "Save {} in your servers as {label:?}?",
                asked.address
            ))?;
            if agreed {
                list.call(
                    "hosts.put",
                    json!({"host": {"label": label, "endpoints": [asked.address]}}),
                )?;
            }
            agreed
        }
    };
    let starts_with_the_machine = now["service"]["starts_at"] == json!("boot");
    let running = printable(now["version"].as_str().unwrap_or_default());
    if asked.json {
        super::print_json(&json!({
            "address": asked.address,
            "label": listing.label(),
            "saved": saved,
            "account": account,
            "installed": software.version,
            "changed": software.changed,
            "running": running,
            "starts_with_the_machine": starts_with_the_machine,
        }))?;
        return Ok(EXIT_OK);
    }
    println!(
        "Paneflow server {running} runs on {name}{}.",
        if starts_with_the_machine {
            " and starts with the machine"
        } else {
            ""
        }
    );
    if !starts_with_the_machine {
        println!(
            "It starts when {account} logs in and stops when {account} logs out. To start it with the machine, an administrator runs there: loginctl enable-linger {account}"
        );
    }
    if saved {
        println!(
            "It is saved as {label:?}: open it in the app, or run `paneflow -S {word} ls`.",
            label = listing.label(),
            word = quoted_label(listing.label())
        );
    } else {
        println!(
            "It is not saved. To save it, run this in a terminal outside Paneflow: paneflow hosts add {} {}",
            quoted_label(listing.label()),
            asked.address
        );
    }
    Ok(EXIT_OK)
}

fn quoted_label(label: &str) -> String {
    if label.contains(char::is_whitespace) {
        format!("\"{label}\"")
    } else {
        label.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use paneflow_api::methods::hosts::Host;

    use super::*;

    fn saved(entries: &[(&str, &str)]) -> HostList {
        HostList {
            hosts: entries
                .iter()
                .map(|(label, address)| Host {
                    label: (*label).into(),
                    endpoints: vec![(*address).into()],
                    ..Host::default()
                })
                .collect(),
            ..HostList::default()
        }
    }

    #[test]
    fn a_machine_is_listed_once_and_never_takes_the_name_of_another() {
        let hosts = saved(&[
            ("Studio", "ssh://dev@lab"),
            ("Attic", "ssh://dev@attic:2222"),
        ]);
        let label = |address, asked| {
            listing(&hosts, address, asked).map(|listing| match listing {
                Listing::Saved(label) => ("saved", label),
                Listing::ToSave(label) => ("new", label),
            })
        };
        assert_eq!(
            label("ssh://dev@lab", None).unwrap(),
            ("saved", "Studio".into())
        );
        assert_eq!(label("ssh://ops@lab", None).unwrap(), ("new", "lab".into()));
        assert_eq!(
            label("ssh://dev@lab:22", Some("B")).unwrap(),
            ("new", "B".into())
        );
        for (address, asked, reason) in [
            ("ssh://dev@attic", None, "already saved as \"attic\""),
            ("ssh://dev@new", Some("STUDIO"), "already saved as"),
            ("ssh://dev@lab", Some("Lab"), "already saved as \"Studio\""),
            ("ssh://dev@new", Some("a://b"), "--label"),
            ("ssh://dev@lab;reboot", None, "not an address"),
        ] {
            let error = label(address, asked).unwrap_err().message;
            assert!(error.contains(reason), "{address}: {error}");
        }
    }

    #[test]
    fn nothing_given_here_leaves_its_word_in_the_remote_shell() {
        let asked = |url: Option<&str>, key: &str| Asked {
            address: "ssh://lab".into(),
            package: false,
            label: None,
            yes: true,
            version: None,
            base_url: url.map(str::to_owned),
            public_keys: vec![key.to_owned()],
            json: false,
        };
        let options = installer_options(&asked(Some("https://a/';reboot;'"), "RWQ=")).unwrap();
        assert!(installer(&options, &[]).ends_with(r"'https://a/'\'';reboot;'\'''"));
        assert!(installer_options(&asked(None, "RWQ=\nreboot")).is_err());
        assert!(installer_options(&asked(Some("https://a b"), "RWQ=")).is_err());
        assert!(installer_options(&asked(Some("a"), "RWQ=")).is_err());
    }

    #[test]
    fn the_installer_fits_on_a_windows_command_line_for_a_sudo_that_asks() {
        let script = installer(&["x".repeat(600)], &[]);
        let encoded = script.len().div_ceil(3) * 4;
        assert!(encoded < 31_000, "{encoded} characters");
        assert!(!INSTALLER.contains('\r'), "sh reads no carriage return");
    }
}
