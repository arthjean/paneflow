use std::io::{self, BufRead, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;

use serde_json::{Value, json};

#[derive(Clone)]
struct Parent {
    address: String,
    token: String,
}

fn text<'a>(value: &'a Value, field: &str) -> io::Result<&'a str> {
    value[field]
        .as_str()
        .ok_or_else(|| io::Error::other(format!("Missing {field}.")))
}

impl Parent {
    fn report(&self, mut message: Value) -> io::Result<TcpStream> {
        let mut channel = TcpStream::connect(&self.address)?;
        message["token"] = json!(self.token);
        serde_json::to_writer(&mut channel, &message)?;
        channel.write_all(b"\n")?;
        Ok(channel)
    }

    fn listen(&self, address: &str) -> io::Result<String> {
        let incoming = TcpListener::bind(socket(address)?)?;
        let bound = format!("fixture://{}", incoming.local_addr()?);
        let listener = address.to_owned();
        let parent = self.clone();
        std::thread::spawn(move || {
            for mut stream in incoming.incoming().flatten() {
                let mut caller = String::new();
                if read_identity(&mut stream, &mut caller).is_err() {
                    continue;
                }
                if let Ok(local) = parent.report(json!({
                    "type": "incoming", "caller": caller, "listener": listener,
                })) {
                    relay(local, stream);
                }
            }
        });
        Ok(bound)
    }

    fn dial(&self, command: &Value) -> io::Result<()> {
        let id = &command["id"];
        let connected = socket(text(command, "address")?).and_then(TcpStream::connect);
        match connected {
            Ok(mut remote) => {
                let caller = if Path::new("network-unnamed").exists() {
                    ""
                } else {
                    "fixture-device"
                };
                remote.write_all(caller.as_bytes())?;
                remote.write_all(b"\n")?;
                let local = self.report(json!({"type": "connected", "id": id}))?;
                relay(local, remote);
            }
            Err(error) => {
                self.report(json!({"type": "connected", "id": id, "error": error.to_string()}))?;
            }
        }
        Ok(())
    }
}

fn socket(address: &str) -> io::Result<&str> {
    address
        .strip_prefix("fixture://")
        .ok_or_else(|| io::Error::other("Expected fixture://."))
}

fn read_identity(stream: &mut TcpStream, name: &mut String) -> io::Result<()> {
    let mut byte = [0];
    for _ in 0..64 {
        stream.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            return Ok(());
        }
        name.push(char::from(byte[0]));
    }
    Err(io::Error::other("The fixture identity is too long."))
}

fn relay(mut first: TcpStream, mut second: TcpStream) {
    let clones = first
        .try_clone()
        .and_then(|a| second.try_clone().map(|b| (a, b)));
    if let Ok((mut a, mut b)) = clones {
        std::thread::spawn(move || {
            let _ = io::copy(&mut a, &mut b);
            let _ = b.shutdown(Shutdown::Write);
        });
        std::thread::spawn(move || {
            let _ = io::copy(&mut second, &mut first);
            let _ = first.shutdown(Shutdown::Write);
        });
    }
}

pub(super) fn run() -> io::Result<()> {
    let mut commands = io::stdin().lock().lines();
    let start: Value = serde_json::from_str(&commands.next().transpose()?.unwrap_or_default())?;
    let parent = Parent {
        address: text(&start, "address")?.into(),
        token: text(&start, "token")?.into(),
    };
    if Path::new("network-crash").exists() {
        std::fs::remove_file("network-crash")?;
        return Err(io::Error::other("The fixture was asked to stop."));
    }
    let exe = std::env::current_exe()?;
    if exe.file_stem().and_then(|stem| stem.to_str()) == Some("paneflow-net-tailscale") {
        return tailscale(parent, &start["options"], commands);
    }
    if exe.file_stem().and_then(|stem| stem.to_str()) == Some("paneflow-net-fixture-login") {
        parent.report(json!({
            "type": "status", "state": "needs_login", "auth_url": "https://login.example.test/paneflow"
        }))?;
    } else {
        let mut bound = None;
        if let Some(addresses) = start["listen"].as_array() {
            for address in addresses.iter().filter_map(Value::as_str) {
                bound = Some(parent.listen(address)?);
            }
        }
        parent.report(json!({"type": "status", "state": "running", "address": bound}))?;
    }
    for command in commands {
        let command: Value = serde_json::from_str(&command?)?;
        match text(&command, "type")? {
            "listen" => {
                let bound = parent.listen(text(&command, "address")?)?;
                parent.report(json!({"type": "status", "state": "running", "address": bound}))?;
            }
            "dial" => parent.dial(&command)?,
            _ => {}
        }
    }
    Ok(())
}

fn tailscale(
    parent: Parent,
    options: &Value,
    commands: impl Iterator<Item = io::Result<String>>,
) -> io::Result<()> {
    let mut status = json!({
        "state": "needs_login",
        "allow_tailnet_members": options["allow_tailnet_members"],
        "outbound": options["outbound"],
        "control_url": options["control_url"],
        "https": {"state": "pending"},
    });
    let send = |status: &Value| {
        parent.report(json!({
            "type": "status", "state": status["state"], "auth_url": status["auth_url"],
            "tailscale": status,
        }))
    };
    send(&status)?;
    for command in commands {
        let command: Value = serde_json::from_str(&command?)?;
        match text(&command, "type")? {
            "shutdown" => return Ok(()),
            "login" => status["auth_url"] = json!("https://login.example.test/paneflow"),
            "rename" => {
                status["dns_name"] = json!(format!("{}.trial.ts.net", text(&command, "hostname")?))
            }
            "policy" => {
                status["allow_tailnet_members"] =
                    command["options"]["allow_tailnet_members"].clone();
                status["outbound"] = command["options"]["outbound"].clone();
            }
            "logout" => status["auth_url"] = Value::Null,
            _ => continue,
        }
        send(&status)?;
        parent.report(json!({"type":"reply", "id":command["id"]}))?;
    }
    Ok(())
}
