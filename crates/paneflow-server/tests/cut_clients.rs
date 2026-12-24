use std::path::Path;
use std::time::Duration;

use paneflow_api::history::API_REVISION;
use paneflow_wire::client::{Control, Opened, hello};
use paneflow_wire::link::LinkEvent;
use serde_json::{Value, json};

use crate::public_api::{Server, start_server_with};

const PATIENCE: Duration = Duration::from_secs(30);
const MIB: usize = 1024 * 1024;
const ROUNDS: usize = 100;
const CALLS: usize = 63;

#[derive(Debug, Clone, Copy)]
struct Footprint {
    bytes: usize,
    threads: usize,
}

#[cfg(windows)]
fn footprint(pid: u32) -> Footprint {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        assert!(!process.is_null(), "the server runs");
        let read = GetProcessMemoryInfo(
            process,
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        );
        CloseHandle(process);
        assert_ne!(read, 0);
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut threads = 0;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert_ne!(snapshot, INVALID_HANDLE_VALUE);
        let mut more = Process32FirstW(snapshot, &raw mut entry);
        while more != 0 {
            if entry.th32ProcessID == pid {
                threads = entry.cntThreads as usize;
            }
            more = Process32NextW(snapshot, &raw mut entry);
        }
        CloseHandle(snapshot);
    }
    Footprint {
        bytes: counters.PrivateUsage,
        threads,
    }
}

#[cfg(target_os = "linux")]
fn footprint(pid: u32) -> Footprint {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let field = |name: &str| -> usize {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|number| number.parse().ok())
            .unwrap()
    };
    Footprint {
        bytes: field("VmRSS:") * 1024,
        threads: field("Threads:"),
    }
}

#[cfg(target_os = "macos")]
fn footprint(pid: u32) -> Footprint {
    let ps = |arguments: &[&str]| {
        let output = std::process::Command::new("ps")
            .args(arguments)
            .arg(pid.to_string())
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    Footprint {
        bytes: ps(&["-o", "rss=", "-p"]).trim().parse::<usize>().unwrap() * 1024,
        threads: ps(&["-M"]).lines().count() - 1,
    }
}

struct Watched {
    server: Server,
    honest: Control,
    before: Footprint,
}

fn open(server: &Server) -> Control {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let opened = Control::open(
            server.endpoint().as_path(),
            &hello(API_REVISION, 1, None),
            PATIENCE,
        );
        match opened {
            Ok(Opened::Welcome(control)) => return *control,
            _ => assert!(
                std::time::Instant::now() < deadline,
                "the server takes no new client"
            ),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn answered(control: &mut Control, method: &str, params: Value) -> Value {
    let answer = control.call(method, params).unwrap();
    assert!(answer.get("error").is_none(), "{method}: {answer}");
    answer["payload"].clone()
}

impl Watched {
    fn start(home: &Path) -> Self {
        let server = start_server_with(home, &[]);
        let mut honest = open(&server);
        honest.set_timeout(PATIENCE);
        answered(&mut honest, "workspace.list", json!({}));
        let before = footprint(server.pid());
        Self {
            server,
            honest,
            before,
        }
    }

    fn stays_small_and_answers(&mut self, round: usize) {
        answered(&mut self.honest, "system.ping", json!({}));
        answered(&mut self.honest, "workspace.list", json!({}));
        let now = footprint(self.server.pid());
        let (bytes, threads) = (
            now.bytes.saturating_sub(self.before.bytes),
            now.threads.saturating_sub(self.before.threads),
        );
        assert!(
            bytes < 160 * MIB && threads < 256,
            "after {round} rounds the server holds {} MiB and {threads} threads more",
            bytes / MIB
        );
    }
}

fn large() -> Value {
    json!({"text": "x".repeat(1_000_000)})
}

#[test]
fn clients_that_cut_the_line_leave_nothing_behind_in_the_server() {
    let home = tempfile::tempdir().unwrap();
    let mut watched = Watched::start(home.path());
    let silent = open(&watched.server);
    let perform =
        json!({"client_id": silent.client_id(), "action": "counters", "timeout_ms": 30_000});
    for round in 0..ROUNDS {
        let mut hostile = open(&watched.server);
        for call in 0..CALLS {
            hostile
                .send_request_with_id(&call.to_string(), "client.perform", perform.clone())
                .unwrap();
        }
        hostile
            .send_request_with_id("large", "client.perform", large())
            .unwrap();
        hostile.into_socket().drop_without_close();
        watched.stays_small_and_answers(round + 1);
    }
}

#[test]
fn one_shot_callers_that_leave_keep_no_place_in_the_server() {
    let home = tempfile::tempdir().unwrap();
    let mut watched = Watched::start(home.path());
    let silent = open(&watched.server);
    let body = json!({"method": "client.perform", "payload": {
        "client_id": silent.client_id(), "action": "counters", "timeout_ms": 30_000,
    }})
    .to_string();
    let request = format!(
        "POST /api/call HTTP/1.1\r\nHost: paneflow\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    for round in 0..3 {
        for _ in 0..ROUNDS {
            let connected =
                paneflow_wire::Duplex::connect(watched.server.endpoint().as_path(), PATIENCE);
            let mut caller = connected.unwrap();
            let _ = caller.send_half().send_all(request.as_bytes(), PATIENCE);
            caller.peer().break_off();
        }
        drop(open(&watched.server));
        watched.stays_small_and_answers(round + 1);
    }
}

#[test]
fn calls_that_time_out_give_back_what_they_held() {
    let home = tempfile::tempdir().unwrap();
    let mut watched = Watched::start(home.path());
    let silent = open(&watched.server);
    let perform = json!({"client_id": silent.client_id(), "action": "counters", "timeout_ms": 1});
    for round in 0..ROUNDS {
        let mut hostile = open(&watched.server);
        hostile.set_timeout(PATIENCE);
        for call in 0..CALLS {
            hostile
                .send_request_with_id(&call.to_string(), "client.perform", perform.clone())
                .unwrap();
        }
        hostile
            .send_request_with_id("large", "client.perform", large())
            .unwrap();
        if round % 2 == 0 {
            hostile.response("large").unwrap();
        }
        hostile.into_socket().drop_without_close();
        watched.stays_small_and_answers(round + 1);
    }
}

#[test]
fn questions_that_are_cancelled_or_whose_asker_left_give_back_what_they_held() {
    let home = tempfile::tempdir().unwrap();
    let mut watched = Watched::start(home.path());
    let (window, shown) = paneflow_wire::link::Link::open_with_channel(
        watched.server.endpoint().as_path(),
        paneflow_wire::link::LinkHello::new("app", "window", "1"),
    )
    .unwrap();
    window
        .call(
            "client.follow",
            json!({"method": "prompt.follow", "params": {"kinds": ["input"]}}),
            PATIENCE,
        )
        .unwrap();
    let ask =
        json!({"kind": "input", "title": "Name", "value": "x".repeat(1_000), "wait_ms": 25_000});
    for round in 0..ROUNDS {
        let mut hostile = open(&watched.server);
        for call in 0..4 {
            hostile
                .send_request_with_id(&call.to_string(), "prompt.request", ask.clone())
                .unwrap();
        }
        hostile
            .send_request_with_id("large", "prompt.wait", large())
            .unwrap();
        let mut cancelled = 0;
        while cancelled < 4 {
            if let LinkEvent::Event { payload, .. } = shown.recv_timeout(PATIENCE).unwrap()
                && payload["type"] == "requested"
            {
                window
                    .call(
                        "prompt.reply",
                        json!({"id": payload["id"], "cancel": true}),
                        PATIENCE,
                    )
                    .unwrap();
                cancelled += 1;
            }
        }
        if round % 2 == 0 {
            hostile.into_socket().drop_without_close();
        }
        watched.stays_small_and_answers(round + 1);
    }
    window.close();
}
