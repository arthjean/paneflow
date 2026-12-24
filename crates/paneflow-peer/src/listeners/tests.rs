use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use super::*;

const PLAN: &str = "PANEFLOW_TEST_LISTEN";

fn program(plan: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "listeners::tests::listening_program",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env(PLAN, plan);
    command
}

fn next_order() -> Option<String> {
    let mut order = String::new();
    std::io::stdin().read_line(&mut order).ok()?;
    let order = order.trim().to_string();
    (!order.is_empty()).then_some(order)
}

fn listen(address: &str) -> TcpListener {
    let listener = TcpListener::bind(address).unwrap();
    println!(
        "\nLISTENS {} {}",
        std::process::id(),
        listener.local_addr().unwrap().port()
    );
    listener
}

#[test]
#[ignore = "helper program that opens ports on demand"]
#[expect(clippy::zombie_processes)]
fn listening_program() {
    let Ok(plan) = std::env::var(PLAN) else {
        return;
    };
    match plan.as_str() {
        "through a child" => {
            next_order();
            program("listen").spawn().unwrap().wait().unwrap();
        }
        #[cfg(target_os = "linux")]
        "through a daemon" => {
            next_order();
            let mut daemon = program("listen");
            lead_a_session(&mut daemon);
            daemon.spawn().unwrap();
        }
        "through an orphan" => {
            next_order();
            program("listen").spawn().unwrap();
        }
        _ => {
            let mut held = None;
            let mut address = Some("127.0.0.1:0".to_string());
            while let Some(asked) = address {
                drop(held.take());
                match asked.as_str() {
                    "close" => println!("\nCLOSED"),
                    asked => held = Some(listen(asked)),
                }
                address = next_order();
            }
        }
    }
}

#[cfg(unix)]
fn lead_a_session(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

struct Pane {
    program: Child,
    orders: Option<ChildStdin>,
    said: BufReader<ChildStdout>,
    leader: PaneLeader,
}

impl Pane {
    fn running(plan: &str) -> Self {
        let mut command = program(plan);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let session = format!("pane-{}-{}", std::process::id(), plan.replace(' ', "-"));
        command.env("PANEFLOW_SESSION_ID", &session);
        #[cfg(unix)]
        lead_a_session(&mut command);
        let mut program = command.spawn().unwrap();
        let pid = program.id();
        let leader = PaneLeader {
            session,
            workspace: None,
            pid,
            started_at: crate::process_start_time(pid).unwrap(),
            process_session: Some(pid),
            #[cfg(windows)]
            job: Some(std::sync::Arc::new(
                crate::PaneJob::contain(pid, None).unwrap(),
            )),
        };
        Self {
            orders: program.stdin.take(),
            said: BufReader::new(program.stdout.take().unwrap()),
            program,
            leader,
        }
    }

    fn order(&mut self, order: &str) {
        let orders = self.orders.as_mut().unwrap();
        writeln!(orders, "{order}").unwrap();
        orders.flush().unwrap();
    }

    fn hears(&mut self, start: &str) -> String {
        loop {
            let mut line = String::new();
            assert_ne!(
                self.said.read_line(&mut line).unwrap(),
                0,
                "waits for {start}"
            );
            if let Some(rest) = line.trim().strip_prefix(start) {
                return rest.trim().to_string();
            }
        }
    }

    fn listens(&mut self) -> (u32, u16) {
        let said = self.hears("LISTENS");
        let (pid, port) = said.split_once(' ').unwrap();
        (pid.parse().unwrap(), port.parse().unwrap())
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        drop(self.orders.take());
        let _ = self.program.wait();
    }
}

fn held(panes: &[PanePorts], pane: usize) -> Vec<(String, u16, Option<u32>)> {
    panes[pane]
        .ports
        .iter()
        .map(|held| {
            (
                held.bound.address_text(),
                held.bound.port,
                held.holder.map(|holder| holder.pid),
            )
        })
        .collect()
}

fn on_loopback(port: u16, pid: u32) -> Vec<(String, u16, Option<u32>)> {
    vec![("127.0.0.1".into(), port, Some(pid))]
}

#[test]
fn a_port_belongs_to_the_pane_whose_program_opened_it_and_to_no_other() {
    let outside = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut first = Pane::running("listen");
    let mut second = Pane::running("through a child");
    second.order("go");
    let (first_pid, first_port) = first.listens();
    let (second_pid, second_port) = second.listens();
    assert_ne!(second_pid, second.leader.pid);
    let leaders = [first.leader.clone(), second.leader.clone()];
    let panes = PortScanner::default()
        .scan(&leaders, Thoroughness::Always)
        .unwrap();
    assert_eq!(held(&panes, 0), on_loopback(first_port, first_pid));
    assert_eq!(held(&panes, 1), on_loopback(second_port, second_pid));
    let outside = outside.local_addr().unwrap().port();
    assert!(
        panes
            .iter()
            .flat_map(|pane| &pane.ports)
            .all(|held| held.bound.port != outside)
    );
}

#[test]
fn a_program_that_outlives_its_parent_keeps_its_pane() {
    let mut pane = Pane::running("through an orphan");
    pane.order("go");
    let (pid, port) = pane.listens();
    pane.program.wait().unwrap();
    let panes = PortScanner::default()
        .scan(std::slice::from_ref(&pane.leader), Thoroughness::Always)
        .unwrap();
    assert_eq!(held(&panes, 0), on_loopback(port, pid));
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_that_became_a_daemon_before_any_look_keeps_its_pane() {
    let mut pane = Pane::running("through a daemon");
    pane.order("go");
    let (pid, port) = pane.listens();
    let ports_of = |leader: PaneLeader| {
        let panes = PortScanner::default()
            .scan(&[leader], Thoroughness::Always)
            .unwrap();
        held(&panes, 0)
    };
    assert_eq!(ports_of(pane.leader.clone()), on_loopback(port, pid));
    let started_later = PaneLeader {
        started_at: u64::MAX,
        ..pane.leader.clone()
    };
    assert_eq!(ports_of(started_later), []);
    let another = PaneLeader {
        session: "another".into(),
        ..pane.leader.clone()
    };
    assert_eq!(ports_of(another), []);
}

#[test]
fn a_port_opened_again_is_another_socket_and_a_closed_one_is_gone() {
    let mut pane = Pane::running("listen");
    let (pid, port) = pane.listens();
    let leaders = [pane.leader.clone()];
    let mut scanner = PortScanner::default();
    let mut scan = || {
        scanner
            .scan(&leaders, Thoroughness::SkipIfNothingMoved)
            .unwrap()
    };
    let first = scan();
    assert_eq!(held(&first, 0), on_loopback(port, pid));
    pane.order("close");
    pane.hears("CLOSED");
    assert_eq!(scan(), [PanePorts::default()]);
    pane.order(&format!("127.0.0.1:{port}"));
    pane.listens();
    let again = scan();
    assert_eq!(held(&again, 0), on_loopback(port, pid));
    assert_ne!(again[0].ports[0].socket, first[0].ports[0].socket);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_look_at_an_unmoved_table_attributes_nothing_again() {
    let mut pane = Pane::running("listen");
    pane.listens();
    let leaders = [pane.leader.clone()];
    let mut scanner = PortScanner::default();
    let panes = scanner.scan(&leaders, Thoroughness::Always).unwrap();
    let table = scanner.last.table.take().unwrap();
    assert!(!scanner.last.still_holds(&table, &leaders));
    scanner.last.table = Some(platform::read_table().unwrap());
    let seen = scanner.last.table.as_ref().unwrap();
    assert!(scanner.last.still_holds(seen, &leaders));
    assert!(!scanner.last.still_holds(seen, &[]));
    assert_eq!(panes, scanner.last.panes);
    drop(pane);
    let panes = scanner
        .scan(&leaders, Thoroughness::SkipIfNothingMoved)
        .unwrap();
    assert_eq!(panes[0].ports, []);
}

#[cfg(windows)]
#[test]
fn a_program_seen_once_in_a_pane_stays_there_when_its_parents_end() {
    let mut pane = Pane::running("through a child");
    pane.leader.job = None;
    pane.order("go");
    let (pid, port) = pane.listens();
    let leaders = [pane.leader.clone()];
    let mut scanner = PortScanner::default();
    let mut scan = || scanner.scan(&leaders, Thoroughness::Always).unwrap();
    assert_eq!(held(&scan(), 0), on_loopback(port, pid));
    pane.program.kill().unwrap();
    pane.program.wait().unwrap();
    assert_eq!(held(&scan(), 0), on_loopback(port, pid));
}

#[test]
fn a_held_port_is_checked_without_another_look() {
    let mut pane = Pane::running("listen");
    let (_, port) = pane.listens();
    let mut scanner = PortScanner::default();
    assert!(scanner.every_held_port_is_still_open());
    scanner
        .scan(std::slice::from_ref(&pane.leader), Thoroughness::Always)
        .unwrap();
    let _elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
    assert!(scanner.every_held_port_is_still_open());
    pane.order("close");
    pane.hears("CLOSED");
    assert!(!scanner.every_held_port_is_still_open());
    pane.order(&format!("127.0.0.1:{port}"));
    pane.listens();
    assert!(!scanner.every_held_port_is_still_open());
}

#[test]
fn a_leader_whose_pid_was_given_to_another_process_owns_nothing() {
    let mut pane = Pane::running("listen");
    pane.listens();
    let stale = PaneLeader {
        session: "ended".into(),
        started_at: pane.leader.started_at - 1,
        #[cfg(windows)]
        job: None,
        ..pane.leader.clone()
    };
    let panes = PortScanner::default()
        .scan(&[stale], Thoroughness::Always)
        .unwrap();
    assert_eq!(panes[0].ports, []);
}

#[cfg(windows)]
#[test]
fn a_socket_older_than_the_process_that_now_has_its_owners_pid_is_not_attributed() {
    let mut pane = Pane::running("listen");
    let (pid, port) = pane.listens();
    let listener = platform::read_table()
        .unwrap()
        .of(pid)
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(listener.bound.port, port);
    let table = platform::Table::holding(vec![platform::Listener {
        created_at: pane.leader.started_at - 1,
        ..listener
    }]);
    let panes = platform::attribute(
        &table,
        std::slice::from_ref(&pane.leader),
        &mut KnownMembers::default(),
    )
    .unwrap();
    assert_eq!(panes[0].ports, []);
}

#[test]
fn a_shared_port_names_the_process_that_started_first() {
    let bound = Bound::new("0.0.0.0".parse().unwrap(), 0, 80);
    let by = |started_at, pid| HeldPort {
        bound,
        socket: 9,
        holder: Some(PortHolder { started_at, pid }),
    };
    let mut pane = PanePorts::default();
    for held in [by(20, 1), by(10, 3), by(10, 2), by(30, 0)] {
        pane.hold(held);
    }
    pane.hold(HeldPort {
        holder: None,
        ..by(0, 0)
    });
    assert_eq!(pane.ports, [by(10, 2)]);
}

#[cfg(unix)]
#[test]
fn a_forked_worker_of_a_shared_socket_does_not_take_the_port_from_its_parent() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let worker = unsafe { libc::fork() };
    assert!(worker >= 0);
    if worker == 0 {
        loop {
            unsafe { libc::pause() };
        }
    }
    let pid = std::process::id();
    let leader = PaneLeader {
        session: "shared".into(),
        workspace: None,
        pid,
        started_at: crate::process_start_time(pid).unwrap(),
        process_session: None,
    };
    let panes = PortScanner::default().scan(&[leader], Thoroughness::Always);
    unsafe {
        libc::kill(worker, libc::SIGKILL);
        libc::waitpid(worker, std::ptr::null_mut(), 0);
    }
    assert_eq!(
        held(&panes.unwrap(), 0),
        on_loopback(listener.local_addr().unwrap().port(), pid)
    );
}

#[test]
fn addresses_are_plain_and_only_a_link_local_one_keeps_its_zone() {
    let text = |address: &str, zone| Bound::new(address.parse().unwrap(), zone, 1).address_text();
    assert_eq!(text("::ffff:127.0.0.1", 4), "127.0.0.1");
    assert_eq!(text("::1", 4), "::1");
    assert_eq!(text("::", 0), "::");
    assert_eq!(text("fe80::1", 4), "fe80::1%4");
    assert_eq!(text("fe80::1", 0), "fe80::1");
}
