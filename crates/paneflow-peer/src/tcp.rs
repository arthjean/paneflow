use std::net::{IpAddr, SocketAddr};

use crate::PeerIdentity;

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(windows)]
pub(crate) mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenProcess {
    pub pid: u32,
    pub started_at: u64,
    pub name: Option<String>,
}

#[derive(Debug, Default)]
pub struct TcpPeers {
    pub holders: Vec<PeerIdentity>,
    pub hidden: Vec<HiddenProcess>,
}

fn canonical(address: SocketAddr) -> SocketAddr {
    SocketAddr::new(address.ip().to_canonical(), address.port())
}

pub fn read_tcp_peers(client: SocketAddr, server: SocketAddr) -> Result<TcpPeers, String> {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        let peers = platform::peers(canonical(client), canonical(server))?;
        if peers.holders.is_empty() {
            return Err(format!(
                "no readable process of this user holds the TCP socket {client}"
            ));
        }
        Ok(peers)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (canonical(client), canonical(server));
        Err("TCP peer identity is not implemented on this operating system".into())
    }
}

#[cfg(windows)]
pub fn is_address_of_this_machine(address: IpAddr) -> bool {
    match std::net::UdpSocket::bind((address.to_canonical(), 0)) {
        Ok(_) => true,
        Err(error) => error.kind() != std::io::ErrorKind::AddrNotAvailable,
    }
}

#[cfg(unix)]
pub fn is_address_of_this_machine(address: IpAddr) -> bool {
    let address = address.to_canonical();
    address.is_loopback()
        || interface_addresses().is_none_or(|assigned| assigned.contains(&address))
}

#[cfg(unix)]
fn interface_addresses() -> Option<Vec<IpAddr>> {
    let mut first: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut first) } != 0 {
        return None;
    }
    let mut assigned = Vec::new();
    let mut next = first;
    while let Some(entry) = unsafe { next.as_ref() } {
        next = entry.ifa_next;
        let address = entry.ifa_addr;
        if address.is_null() {
            continue;
        }
        match i32::from(unsafe { (*address).sa_family }) {
            libc::AF_INET => {
                let inet = unsafe { address.cast::<libc::sockaddr_in>().read_unaligned() };
                assigned.push(IpAddr::from(inet.sin_addr.s_addr.to_ne_bytes()));
            }
            libc::AF_INET6 => {
                let inet = unsafe { address.cast::<libc::sockaddr_in6>().read_unaligned() };
                assigned.push(IpAddr::from(inet.sin6_addr.s6_addr));
            }
            _ => {}
        }
    }
    unsafe { libc::freeifaddrs(first) };
    Some(assigned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn connected(listening: &str, reached: &str) -> (TcpStream, TcpStream, SocketAddr) {
        let listener = TcpListener::bind((listening, 0)).unwrap();
        let server = listener.local_addr().unwrap();
        let client = TcpStream::connect((reached, server.port())).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        (client, accepted, server)
    }

    #[test]
    fn a_program_of_this_machine_is_named_by_its_end_of_the_connection() {
        for (listening, reached) in [
            ("127.0.0.1", "127.0.0.1"),
            #[cfg(unix)]
            ("127.0.0.1", "::ffff:127.0.0.1"),
            ("::1", "::1"),
        ] {
            let (_client, accepted, server) = connected(listening, reached);
            let holders = read_tcp_peers(accepted.peer_addr().unwrap(), server)
                .unwrap_or_else(|reason| panic!("{reached}: {reason}"))
                .holders;
            assert!(
                holders
                    .iter()
                    .any(|holder| holder.pid() == std::process::id()
                        && Some(holder.started_at())
                            == crate::process_start_time(std::process::id())),
                "{reached}: {holders:?}"
            );
        }
    }

    #[test]
    fn a_closed_client_end_names_no_other_program() {
        let (client, accepted, server) = connected("127.0.0.1", "127.0.0.1");
        let peer = accepted.peer_addr().unwrap();
        drop(client);
        let holders = read_tcp_peers(peer, server).unwrap_or_default().holders;
        assert!(
            holders
                .iter()
                .all(|holder| holder.pid() == std::process::id()),
            "{holders:?}"
        );
    }

    #[test]
    fn only_the_addresses_of_this_machine_are_its_own() {
        for own in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
            assert!(is_address_of_this_machine(own.parse().unwrap()), "{own}");
        }
        for foreign in ["192.0.2.1", "2001:db8::1"] {
            assert!(
                !is_address_of_this_machine(foreign.parse().unwrap()),
                "{foreign}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    const HIDE_FROM: &str = "PANEFLOW_TEST_HIDE_FROM";

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "helper subprocess that hides its files"]
    fn hidden_program() {
        if std::env::var_os(HIDE_FROM).is_none() {
            return;
        }
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) }, 0);
        println!("\nHIDDEN");
        let _ = std::io::stdin().read_line(&mut String::new());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_of_this_user_that_hides_its_files_is_reported_beside_the_holders() {
        use std::io::BufRead as _;
        use std::process::{Command, Stdio};

        if unsafe { libc::geteuid() } == 0 {
            eprintln!("skipped: root reads the files of every process");
            return;
        }
        let mut program = Command::new(std::env::current_exe().unwrap())
            .args([
                "tcp::tests::hidden_program",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env(HIDE_FROM, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let ready = std::io::BufReader::new(program.stdout.take().unwrap())
            .lines()
            .any(|line| line.unwrap() == "HIDDEN");
        let (_client, accepted, server) = connected("127.0.0.1", "127.0.0.1");
        let peers = read_tcp_peers(accepted.peer_addr().unwrap(), server);
        let hidden = (
            program.id(),
            crate::process_start_time(program.id()).unwrap(),
        );
        drop(program.stdin.take());
        program.wait().unwrap();
        assert!(ready);
        let peers = peers.unwrap();
        assert!(
            peers
                .hidden
                .iter()
                .any(|process| (process.pid, process.started_at) == hidden),
            "{peers:?}"
        );
        assert!(
            peers.hidden.iter().all(|process| process.pid != 1),
            "a process of another user is not reported: {peers:?}"
        );
        assert!(
            peers
                .holders
                .iter()
                .any(|holder| holder.pid() == std::process::id()),
            "{peers:?}"
        );
    }
}
