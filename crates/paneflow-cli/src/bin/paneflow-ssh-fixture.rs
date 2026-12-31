#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../tests/support/machine.rs"]
mod machine;

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio, exit};

const PASSPHRASE: &str = "Enter passphrase for key '/keys/id_test': ";
const PASSWORD: &str = "probe@lab's password: ";
const HOST_KEY: &str = "The authenticity of host 'lab (192.0.2.1)' can't be established.\nED25519 key fingerprint is SHA256:abcdef.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";

fn beside(name: &str) -> PathBuf {
    std::env::current_exe().unwrap().with_file_name(name)
}

fn count(name: &str) -> usize {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(beside(name))
        .unwrap()
        .write_all(b".")
        .unwrap();
    std::fs::read(beside(name)).unwrap().len()
}

fn fail(line: &str) -> ! {
    eprintln!("{line}");
    exit(255);
}

fn dropped() -> ! {
    fail(
        "kex_exchange_identification: read: Connection reset by peer\nConnection reset by 192.0.2.1 port 22",
    )
}

fn ask(prompt: &str) -> String {
    let asked = Command::new(std::env::var_os("SSH_ASKPASS").unwrap())
        .arg(prompt)
        .stderr(Stdio::inherit())
        .output()
        .unwrap();
    if !asked.status.success() {
        count("empty");
        fail("Permission denied (publickey,password).");
    }
    if prompt != HOST_KEY {
        count("sent");
    }
    String::from_utf8(asked.stdout)
        .unwrap()
        .trim_end_matches('\n')
        .to_owned()
}

fn expect(prompt: &str, right: &str) {
    if !(0..3).any(|_| ask(prompt) == right) {
        fail("Permission denied (publickey,password).");
    }
}

fn trust() {
    if ask(HOST_KEY) != "yes" {
        fail("Host key verification failed.");
    }
}

fn main() {
    if let Some(path) = std::env::var_os("PANEFLOW_TEST_APP_WITNESS") {
        std::fs::write(
            path,
            std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .as_bytes(),
        )
        .unwrap();
        return;
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(args[0], "-T");
    assert!(!args.iter().any(|arg| arg.contains("BatchMode")));
    assert_eq!(std::env::var("SSH_ASKPASS_REQUIRE").unwrap(), "force");
    let wanted = args.last().unwrap();
    let login = count("logins");
    if wanted == machine::SHELL {
        machine::serve(beside("machine"));
    }
    assert_eq!(wanted, paneflow_host::ssh::REMOTE_COMMAND);
    std::fs::write(beside("pid"), std::process::id().to_string()).unwrap();
    let host = args[args.len() - 2].as_str();
    std::fs::write(beside("host"), host).unwrap();
    let agent = std::env::var("SSH_AUTH_SOCK").unwrap_or_default();
    std::fs::write(beside("agent"), agent).unwrap();
    match host {
        "missing" => exit(127),
        "probe@lab" => assert_eq!(&args[1..4], ["-p", "2222", "--"]),
        "moved@lab" => {}
        "reconnect@lab" if login == 1 => {}
        "reconnect@lab" => expect(PASSWORD, "hunter2"),
        "passphrase@lab" => expect(PASSPHRASE, "open sésame"),
        "password@lab" | "narrow@lab" | "freezing@lab" => expect(PASSWORD, "hunter2"),
        "everything@lab" => {
            trust();
            expect(PASSPHRASE, "open sésame");
            expect(PASSWORD, "hunter2");
        }
        "sluggish@lab" => {
            for _ in 0..2 {
                assert_eq!(ask(PASSWORD), "hunter2");
                std::thread::sleep(std::time::Duration::from_secs(6));
            }
        }
        "impatient@lab" => {
            trust();
            expect(PASSWORD, "hunter2");
        }
        "cutting@lab" => {
            trust();
            ask(PASSWORD);
            if login < 3 {
                std::thread::sleep(std::time::Duration::from_secs(6));
                fail("Connection closed by 192.0.2.1 port 22");
            }
        }
        "locked@lab" => {
            ask(PASSWORD);
            fail("Connection closed by 192.0.2.1 port 22");
        }
        "busy@lab" if login < 3 => dropped(),
        "busy@lab" => {}
        "full@lab" => dropped(),
        "watched@lab" => {
            let endpoint = std::env::var("PANEFLOW_SSH_ASKPASS").unwrap();
            std::fs::write(beside("askpass"), endpoint).unwrap();
            expect(PASSWORD, "hunter2");
        }
        _ => fail("Permission denied (publickey)."),
    }
    eprintln!("{}", "noise".repeat(20000));
    println!("Welcome to lab");
    match host {
        "narrow@lab" => relay(Some(16 * 1024), None),
        "freezing@lab" if login == 1 => relay(None, Some(beside("frozen"))),
        "reconnect@lab" if login == 1 => relay_until_cut(),
        _ => {}
    }
    let status = dial_stdio(Stdio::inherit(), Stdio::inherit())
        .wait()
        .unwrap();
    exit(status.code().unwrap_or(1));
}

fn dial_stdio(stdin: Stdio, stdout: Stdio) -> std::process::Child {
    let moved = std::env::args().any(|arg| arg == "moved@lab");
    let other = std::fs::read_to_string(beside("moved")).ok();
    Command::new(std::env::var_os("PANEFLOW_TEST_SSH_CONTROLLER").unwrap())
        .args(["__internal", "dial-stdio"])
        .env(
            "PANEFLOW_HOME",
            other.filter(|_| moved).map_or_else(
                || std::env::var_os("PANEFLOW_TEST_SSH_REMOTE").unwrap(),
                Into::into,
            ),
        )
        .stdin(stdin)
        .stdout(stdout)
        .spawn()
        .unwrap()
}

fn relay(bytes_a_second: Option<usize>, frozen: Option<PathBuf>) -> ! {
    let mut remote = dial_stdio(Stdio::piped(), Stdio::piped());
    let (stdin, stdout) = (remote.stdin.take().unwrap(), remote.stdout.take().unwrap());
    let stays = frozen.clone();
    std::thread::spawn(move || pump(std::io::stdin(), stdin, bytes_a_second, stays));
    pump(stdout, std::io::stdout(), None, frozen);
    exit(remote.wait().unwrap().code().unwrap_or(1));
}

fn relay_until_cut() -> ! {
    let mut remote = dial_stdio(Stdio::piped(), Stdio::piped());
    let (stdin, stdout) = (remote.stdin.take().unwrap(), remote.stdout.take().unwrap());
    std::thread::spawn(move || pump(std::io::stdin(), stdin, None, None));
    std::thread::spawn(move || pump(stdout, std::io::stdout(), None, None));
    while !beside("cut").exists() {
        if let Some(status) = remote.try_wait().unwrap() {
            exit(status.code().unwrap_or(1));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = remote.kill();
    let _ = remote.wait();
    fail("Connection closed by 192.0.2.1 port 22");
}

fn pump(
    mut from: impl std::io::Read,
    mut to: impl std::io::Write,
    bytes_a_second: Option<usize>,
    frozen: Option<PathBuf>,
) {
    let mut bytes = [0; 4096];
    while let Ok(count @ 1..) = from.read(&mut bytes) {
        while frozen.as_ref().is_some_and(|frozen| frozen.exists()) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if let Some(rate) = bytes_a_second {
            std::thread::sleep(std::time::Duration::from_secs_f64(
                count as f64 / rate as f64,
            ));
        }
        if to
            .write_all(&bytes[..count])
            .and_then(|()| to.flush())
            .is_err()
        {
            return;
        }
    }
}
