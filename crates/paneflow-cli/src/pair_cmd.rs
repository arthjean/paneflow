use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, SystemTime};

use clap::{Args, Subcommand};
use paneflow_api::methods::host::{
    PairedDevice, PairingOpenResult, PairingRequest, PairingStatus, RelayState, RelayStatus,
};
use paneflow_api::methods::hosts::labels_match;
use paneflow_host::pairing::{self, spaced};
use serde_json::{Value, json};

use super::server::{self, Server};
use super::{CliError, EXIT_OK, EXIT_RUNTIME, print_json};

const LIFETIME: Duration = Duration::from_secs(300);
const TICK: Duration = Duration::from_millis(500);
const EXIT_INTERRUPTED: i32 = 130;
const ELSEWHERE: &str = "Only the server's own computer can manage pairing, from a terminal outside Paneflow's panes. Run `paneflow pair` there, or reach it through SSH: paneflow -S ssh://HOST pair";

pub(super) const ABOUT: &str = "Pair a device, so that it can reach this server from any network.

On the computer with the server, `paneflow pair` shows a QR code and a link. Open the link on the other device, or run the command shown there. When the device asks to pair, both sides show the same six-digit code: compare them, then accept.

The link lets one device pair, for 5 minutes or until this command stops. It still works for another device after you turn one away. With --no-wait or --json, or when standard input is not a terminal, the command prints the link and exits, and the link keeps working. Answer the device with `paneflow pair confirm` or `paneflow pair reject`.

On the other computer, `paneflow pair LINK` asks the server to pair and saves it, so that -S reaches it by name.

Devices on other networks go through a relay you host. Set it with `paneflow pair relay ADDRESS`. Paneflow provides none.";

pub(super) const EXAMPLES: &str = "Examples:
  paneflow pair relay https://relay.example.com/
  paneflow pair
  paneflow pair \"paneflow://pair?...\" --name studio
  paneflow pair confirm 493817";

#[derive(Args, Debug)]
pub(super) struct PairArgs {
    #[arg(help = "The link shown by the server to pair with")]
    pub(super) link: Option<String>,
    #[arg(
        long,
        help = "What the link calls this server (defaults to the host name). With LINK, the label to save the server under"
    )]
    name: Option<String>,
    #[arg(
        long,
        conflicts_with = "link",
        help = "Print the link and exit without waiting for a device"
    )]
    no_wait: bool,
    #[arg(
        long,
        help = "Print the link and the pairing status as JSON without waiting. With LINK, print the saved server"
    )]
    json: bool,
    #[command(subcommand)]
    command: Option<PairCommand>,
}

#[derive(Args, Debug)]
pub(super) struct Output {
    #[arg(long, help = "Print the pairing status as JSON")]
    json: bool,
}

#[derive(Subcommand, Debug)]
pub(super) enum PairCommand {
    #[command(about = "List the paired devices and the device that waits for an answer")]
    List {
        #[command(flatten)]
        output: Output,
    },
    #[command(
        about = "Show, set or remove the relay that devices on other networks go through",
        long_about = "Show, set or remove the relay that devices on other networks go through.\n\nThe address starts with https://. http:// is accepted only for a relay on this computer. The server saves it, then contacts the relay once; the command exits 1 when the relay cannot be used. Give the same address again to check the relay again.",
        after_help = "Examples:\n  paneflow pair relay\n  paneflow pair relay https://relay.example.com/\n  paneflow pair relay --remove"
    )]
    Relay {
        #[arg(help = "Such as https://relay.example.com/. Without it, show the relay")]
        address: Option<String>,
        #[arg(long, conflicts_with = "address", help = "Stop using a relay")]
        remove: bool,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Unpair a device and close its connections")]
    Remove {
        #[arg(help = "The device's name or ID, from `paneflow pair list`")]
        device: String,
        #[command(flatten)]
        output: Output,
    },
    #[command(
        about = "Allow the device that waits to pair, without another question",
        long_about = "Allow the device that waits to pair, without another question. First check that the device shows the same code."
    )]
    Confirm {
        #[arg(help = "The device's six-digit code or ID")]
        device: String,
        #[command(flatten)]
        output: Output,
    },
    #[command(
        about = "Turn away the device that waits to pair",
        long_about = "Turn away the device that waits to pair. The link still works for another device. To stop it, run `paneflow pair close`."
    )]
    Reject {
        #[arg(help = "The device's six-digit code or ID")]
        device: String,
        #[command(flatten)]
        output: Output,
    },
    #[command(
        about = "Stop the pairing link from working. A device that waits is turned away, and paired devices stay paired"
    )]
    Close {
        #[command(flatten)]
        output: Output,
    },
}

pub(super) fn run(args: PairArgs, client: &Server) -> Result<i32, CliError> {
    match (args.command, args.link) {
        (Some(command), _) => manage(command, client),
        (None, Some(link)) => join(&link, args.name.as_deref(), args.json, client),
        (None, None) => invite(args.name.as_deref(), args.no_wait, args.json, client),
    }
}

fn call(client: &Server, method: &str, params: Value) -> Result<Value, CliError> {
    client
        .raw(method, params)
        .map_err(|error| match error.code.as_str() {
            "refused" => CliError::runtime(ELSEWHERE),
            "bad_request" | "conflict" | "not_supported" | "timeout" => {
                CliError::runtime(error.message)
            }
            _ => server::cli_error(&error),
        })
}

fn read<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, CliError> {
    serde_json::from_value(value)
        .map_err(|error| CliError::runtime(format!("unexpected answer from the server: {error}")))
}

fn status(client: &Server) -> Result<PairingStatus, CliError> {
    match call(client, "server.status", json!({}))?["pairing"].take() {
        Value::Null => Err(CliError::runtime(ELSEWHERE)),
        pairing => read(pairing),
    }
}

fn manage(command: PairCommand, client: &Server) -> Result<i32, CliError> {
    let (method, params, said, output) = match command {
        PairCommand::List { output } => {
            let status = status(client)?;
            if output.json {
                print_json(&json!(status))?;
            } else {
                println!("{}", listed(&status));
            }
            return Ok(EXIT_OK);
        }
        PairCommand::Relay {
            address,
            remove,
            output,
        } => return relay(address, remove, output.json, client),
        PairCommand::Remove { device, output } => {
            let status = status(client)?;
            let device = paired(&status, &device)?;
            (
                "server.pairing.remove",
                json!({"device_id": device.id}),
                format!("Unpaired {}. Its connections are closed.", device.name),
                output,
            )
        }
        PairCommand::Confirm { device, output } => {
            let request = waiting(status(client)?.request, &device)?;
            (
                "server.pairing.confirm",
                json!({"device_id": request.device_id}),
                format!("Paired {}.", request.name),
                output,
            )
        }
        PairCommand::Reject { device, output } => {
            let request = waiting(status(client)?.request, &device)?;
            (
                "server.pairing.reject",
                json!({"device_id": request.device_id}),
                format!(
                    "Turned away {}. The link still works for another device.",
                    request.name
                ),
                output,
            )
        }
        PairCommand::Close { output } => (
            "server.pairing.close",
            json!({}),
            "The pairing link no longer works.".to_owned(),
            output,
        ),
    };
    let result = call(client, method, params)?;
    if output.json {
        print_json(&result["pairing"])?;
    } else {
        println!("{said}");
    }
    Ok(EXIT_OK)
}

fn paired<'a>(status: &'a PairingStatus, named: &str) -> Result<&'a PairedDevice, CliError> {
    if let Some(device) = status.devices.iter().find(|device| device.id == named) {
        return Ok(device);
    }
    let mut matching = status
        .devices
        .iter()
        .filter(|device| labels_match(&device.name, named));
    match (matching.next(), matching.next()) {
        (Some(device), None) => Ok(device),
        (Some(_), Some(_)) => Err(CliError::target(format!(
            "several paired devices are named {named:?}. Give an ID from `paneflow pair list`"
        ))),
        (None, _) => Err(CliError::target(format!(
            "no paired device is named {named:?}. See `paneflow pair list`"
        ))),
    }
}

fn waiting(request: Option<PairingRequest>, named: &str) -> Result<PairingRequest, CliError> {
    let request = request.ok_or_else(|| CliError::target("no device is waiting to pair"))?;
    let digits: String = named.split_whitespace().collect();
    if digits == request.code || named == request.device_id {
        Ok(request)
    } else {
        Err(CliError::target(
            "the device waiting to pair has a different ID and code. See `paneflow pair list`",
        ))
    }
}

fn listed(status: &PairingStatus) -> String {
    let mut lines = Vec::new();
    if let Some(request) = &status.request {
        lines.push(format!(
            "Waiting: {} with code {}, ID {}",
            request.name,
            spaced(&request.code),
            request.device_id
        ));
    }
    if let Some(until) = &status.open_until {
        lines.push(format!("Link works until: {until}"));
    }
    if let Some(error) = &status.error {
        lines.push(format!("Problem: {error}"));
    }
    if status.devices.is_empty() {
        lines.push("No paired devices.".to_owned());
    }
    let width = status
        .devices
        .iter()
        .map(|device| device.name.chars().count())
        .max()
        .unwrap_or(0);
    for device in &status.devices {
        lines.push(format!(
            "{:<width$}  {}  {:<20}  {}",
            device.name,
            device.id,
            device.paired_at.as_deref().unwrap_or("-"),
            if device.connected {
                "connected"
            } else {
                "not connected"
            }
        ));
    }
    lines.join("\n")
}

fn relay_state(relay: &RelayStatus) -> String {
    let said = match relay.state {
        RelayState::Idle => "set, not contacted yet. The server contacts it when you pair a device",
        RelayState::Connecting => "connecting",
        RelayState::Ready => "ready",
        RelayState::Connected => "connected",
        RelayState::Retrying => "not reachable, trying again",
        RelayState::NotAllowed => "does not allow this server",
        RelayState::Failed => "cannot be used",
    };
    let mut lines = vec![
        format!("Relay: {}", relay.address),
        format!("State: {said}"),
    ];
    lines.extend(relay.error.as_ref().map(|error| format!("Reason: {error}")));
    lines.extend(
        relay
            .server_id
            .as_ref()
            .map(|id| format!("This server: {id}")),
    );
    if relay.state == RelayState::NotAllowed
        && let Some(id) = &relay.server_id
    {
        lines.push(format!(
            "\nOn the computer that runs the relay, allow this server:\n\n  paneflow-relay allow {id} {}\n\nThen run this again:\n\n  paneflow pair relay {}",
            pairing::name_for_the_relay(),
            relay.address
        ));
    }
    lines.join("\n")
}

fn relay(
    address: Option<String>,
    remove: bool,
    json: bool,
    client: &Server,
) -> Result<i32, CliError> {
    let is_a_change = remove || address.is_some();
    let set = |address: Option<String>| {
        let result = call(
            client,
            "server.pairing.set_relay",
            json!({"address": address}),
        )?;
        read(result["pairing"].clone())
    };
    let status = if is_a_change {
        set(address)?
    } else {
        let known = status(client)?;
        match &known.relay {
            Some(relay) if relay.state == RelayState::Ready => {
                set(Some(relay.address.clone())).unwrap_or(known)
            }
            _ => known,
        }
    };
    let failed = status.relay.as_ref().is_some_and(|relay| {
        is_a_change && !matches!(relay.state, RelayState::Ready | RelayState::Connected)
    });
    if json {
        print_json(&json!(status))?;
    } else {
        match &status.relay {
            Some(relay) => println!("{}", relay_state(relay)),
            None if remove => {
                println!("No relay is used now. Devices on other networks cannot connect.");
            }
            None => println!(
                "No relay is set. Devices on other networks need one, and Paneflow does not provide it.\nHost a relay with paneflow-relay, then run: paneflow pair relay https://relay.example.com/"
            ),
        }
    }
    Ok(if failed { EXIT_RUNTIME } else { EXIT_OK })
}

fn invite(name: Option<&str>, no_wait: bool, json: bool, client: &Server) -> Result<i32, CliError> {
    let waits_for_an_answer = !json && !no_wait && io::stdin().is_terminal();
    let is_interrupted = Arc::new(AtomicBool::new(false));
    if waits_for_an_answer {
        let flag = Arc::clone(&is_interrupted);
        let _ = ctrlc::set_handler(move || flag.store(true, Ordering::Release));
    }
    let opened = call(client, "server.pairing.open", json!({"name": name}))?;
    if is_interrupted.load(Ordering::Acquire) {
        return stop_pairing(client);
    }
    if json {
        print_json(&opened)?;
        return Ok(EXIT_OK);
    }
    let PairingOpenResult { link, pairing } = read(opened)?;
    if let Some(error) = &pairing.error {
        eprintln!("{error} Only devices that reach this computer directly can use this link.\n");
    }
    if !waits_for_an_answer {
        println!("{link}");
        eprintln!(
            "The link works for 5 minutes. See the device that asks with `paneflow pair list`, then answer it with `paneflow pair confirm CODE` or `paneflow pair reject CODE`."
        );
        return Ok(EXIT_OK);
    }
    if io::stdout().is_terminal()
        && let Some(code) = qr(&link)
    {
        println!("Scan this code with the other device:\n\n{code}\n\nOr run this there:\n");
    } else {
        println!("Run this on the other computer:\n");
    }
    println!("  paneflow pair \"{link}\"\n");
    println!("The link works for 5 minutes, for one device. Press Ctrl+C to cancel it.");
    answer(&pairing, &is_interrupted, client)
}

pub(super) fn qr(link: &str) -> Option<String> {
    use qrcode::render::unicode::Dense1x2;
    let code = qrcode::QrCode::with_error_correction_level(link, qrcode::EcLevel::L).ok()?;
    let drawn = code
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Dark)
        .light_color(Dense1x2::Light)
        .build();
    if !super::server::color_stdout() {
        return Some(drawn.trim_end_matches('\n').to_owned());
    }
    Some(
        drawn
            .lines()
            .map(|line| format!("\x1b[38;5;231;48;5;16m{line}\x1b[0m"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn typed_lines() -> Receiver<String> {
    let (sender, lines) = channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { return };
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    lines
}

fn stop_pairing(client: &Server) -> Result<i32, CliError> {
    call(client, "server.pairing.close", json!({}))?;
    println!("\nStopped. The link no longer works.");
    Ok(EXIT_INTERRUPTED)
}

fn answer(
    opened: &PairingStatus,
    is_interrupted: &AtomicBool,
    client: &Server,
) -> Result<i32, CliError> {
    let started = SystemTime::now();
    let known: Vec<&str> = opened.devices.iter().map(|it| it.id.as_str()).collect();
    let mut asking: Option<PairingRequest> = None;
    let mut typed: Option<Receiver<String>> = None;
    loop {
        if is_interrupted.load(Ordering::Acquire) {
            return stop_pairing(client);
        }
        let now = status(client)?;
        if let Some(device) = now
            .devices
            .iter()
            .find(|device| !known.contains(&device.id.as_str()))
        {
            println!("\nPaired {}.", device.name);
            return Ok(EXIT_OK);
        }
        if now.open_until.is_none() && now.request.is_none() {
            let is_expired = started.elapsed().is_ok_and(|elapsed| elapsed >= LIFETIME);
            return Err(CliError::runtime(if is_expired {
                "\nThe link has expired, and no device paired. Run `paneflow pair` for a new one."
            } else {
                "\nThe link was closed, and no device paired."
            }));
        }
        if now.request != asking {
            if let (Some(gone), None) = (&asking, &now.request) {
                println!(
                    "\n{} stopped asking. Waiting for another device.",
                    gone.name
                );
            }
            asking = now.request;
            if let Some(request) = &asking {
                let lines = typed.get_or_insert_with(typed_lines);
                while lines.try_recv().is_ok() {}
                println!(
                    "\n{} asks to pair. It shows the code {}.",
                    request.name,
                    spaced(&request.code)
                );
                prompt()?;
            }
        }
        let Some((request, lines)) = asking.as_ref().zip(typed.as_ref()) else {
            std::thread::sleep(TICK);
            continue;
        };
        match lines.recv_timeout(TICK) {
            Ok(line) => match line.trim().to_ascii_lowercase().as_str() {
                "y" | "yes" => {
                    let id = json!({"device_id": request.device_id});
                    call(client, "server.pairing.confirm", id)?;
                    println!(
                        "Paired {}. See your devices with `paneflow pair list`.",
                        request.name
                    );
                    return Ok(EXIT_OK);
                }
                "n" | "no" => {
                    let id = json!({"device_id": request.device_id});
                    call(client, "server.pairing.reject", id)?;
                    println!("Turned away {}. Waiting for another device.", request.name);
                    asking = None;
                }
                _ => prompt()?,
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => is_interrupted.store(true, Ordering::Release),
        }
    }
}

fn prompt() -> Result<(), CliError> {
    print!("Does the other device show the same code? [y/n] ");
    io::stdout()
        .flush()
        .map_err(|error| CliError::runtime(error.to_string()))
}

fn join(link: &str, name: Option<&str>, json: bool, client: &Server) -> Result<i32, CliError> {
    if !server::is_local(client) {
        return Err(CliError::runtime(
            "a link pairs the computer you run this on. Run it without -S and without PANEFLOW_SERVER",
        ));
    }
    let home = server::home_named(None)?;
    if let Some((id, label)) = pairing::invited_by(link) {
        let label = name.unwrap_or(&label);
        let is_taken = client
            .hosts()?
            .hosts
            .iter()
            .any(|host| host.id != id && labels_match(&host.label, label));
        if is_taken {
            return Err(CliError::runtime(format!(
                "a saved server is already named {label:?}. Choose another name with --name"
            )));
        }
    }
    eprintln!("Connecting...");
    let pending = pairing::ask(link, &pairing::this_computer()).map_err(CliError::runtime)?;
    eprintln!(
        "This computer shows the code {}. Accept it on the other computer only if it shows the same.\nWaiting for the answer...",
        spaced(&pending.request.code)
    );
    let joined = pending
        .join(&home, client.link(), name)
        .map_err(CliError::runtime)?;
    if json {
        print_json(&joined.host)?;
    } else {
        println!(
            "Paired with {label}. Reach it with -S, as in: paneflow -S \"{label}\" ls",
            label = joined.label
        );
    }
    Ok(EXIT_OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str) -> PairedDevice {
        PairedDevice {
            id: id.into(),
            name: name.into(),
            paired_at: None,
            connected: false,
        }
    }

    #[test]
    fn a_device_is_named_by_its_id_or_by_a_name_only_it_has() {
        let status = PairingStatus {
            devices: vec![
                device("a", "Laptop"),
                device("b", "Phone"),
                device("c", "phone"),
            ],
            ..PairingStatus::default()
        };
        assert_eq!(paired(&status, "laptop").unwrap().id, "a");
        assert_eq!(paired(&status, "c").unwrap().id, "c");
        assert!(
            paired(&status, "Phone")
                .unwrap_err()
                .message
                .contains("several")
        );
        assert!(
            paired(&status, "desk")
                .unwrap_err()
                .message
                .contains("no paired device")
        );
    }

    #[test]
    fn an_answer_names_the_waiting_device_by_its_code_or_id_and_no_other() {
        let request = PairingRequest {
            device_id: "ed25519:aa".into(),
            name: "Laptop".into(),
            code: "493817".into(),
            requested_at: String::new(),
        };
        for named in ["493817", "493 817", "ed25519:aa"] {
            assert!(waiting(Some(request.clone()), named).is_ok(), "{named}");
        }
        assert!(waiting(Some(request), "493818").is_err());
        assert!(waiting(None, "493817").is_err());
    }
}
