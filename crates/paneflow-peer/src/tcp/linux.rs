use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use super::{HiddenProcess, TcpPeers};
use crate::linux::{Kernel, LiveKernel, parse_stat, through_pidfd};
use crate::membership::ProcessTable as _;
use crate::{PeerIdentity, PeerRead, PeerSource};

fn hexadecimal_ip(text: &str) -> Option<IpAddr> {
    let word = |at: usize| {
        let digits = text.get(at..at + 8)?;
        Some(u32::from_str_radix(digits, 16).ok()?.to_ne_bytes())
    };
    match text.len() {
        8 => Some(IpAddr::from(word(0)?)),
        32 => {
            let mut octets = [0u8; 16];
            for (index, four) in octets.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *four = word(index * 8)?;
            }
            Some(IpAddr::from(octets).to_canonical())
        }
        _ => None,
    }
}

pub(crate) fn hexadecimal_address(text: &str) -> Option<SocketAddr> {
    let (ip, port) = text.split_once(':')?;
    Some(SocketAddr::new(
        hexadecimal_ip(ip)?,
        u16::from_str_radix(port, 16).ok()?,
    ))
}

fn inode_in(table: &str, client: SocketAddr, server: SocketAddr) -> Option<u64> {
    table.lines().skip(1).find_map(|line| {
        let mut fields = line.split_whitespace().skip(1);
        let local = hexadecimal_address(fields.next()?)?;
        let remote = hexadecimal_address(fields.next()?)?;
        if (local, remote) != (client, server) {
            return None;
        }
        fields
            .nth(6)?
            .parse::<u64>()
            .ok()
            .filter(|inode| *inode != 0)
    })
}

fn socket_inode(client: SocketAddr, server: SocketAddr) -> Result<u64, String> {
    let mut failure = None;
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        match std::fs::read_to_string(table) {
            Ok(text) => {
                if let Some(inode) = inode_in(&text, client, server) {
                    return Ok(inode);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => failure = Some(format!("cannot read {table}: {error}")),
        }
    }
    Err(failure.unwrap_or_else(|| format!("this machine holds no open TCP socket {client}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Files {
    HoldTheSocket,
    DoNotHoldIt,
    AreHidden,
}

fn is_gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

fn files(pid: u32, socket: &str) -> Files {
    let unread = |error: &io::Error| {
        if is_gone(error) {
            Files::DoNotHoldIt
        } else {
            Files::AreHidden
        }
    };
    let descriptors = match std::fs::read_dir(format!("/proc/{pid}/fd")) {
        Ok(descriptors) => descriptors,
        Err(error) => return unread(&error),
    };
    let mut files = Files::DoNotHoldIt;
    let mut listed = false;
    for descriptor in descriptors {
        listed = true;
        match descriptor.and_then(|descriptor| std::fs::read_link(descriptor.path())) {
            Ok(target) if target.as_os_str() == socket => return Files::HoldTheSocket,
            Ok(_) => {}
            Err(error) if unread(&error) == Files::AreHidden => files = Files::AreHidden,
            Err(_) => {}
        }
    }
    if listed { files } else { Files::AreHidden }
}

fn threads(pid: u32) -> io::Result<Vec<u32>> {
    std::fs::read_dir(format!("/proc/{pid}/task"))?
        .map(|thread| {
            thread?
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
                .ok_or_else(|| io::Error::other("a thread without a number"))
        })
        .collect()
}

fn every_thread_is_exiting(pid: u32) -> io::Result<bool> {
    let seen = threads(pid)?;
    for thread in &seen {
        match std::fs::read_to_string(format!("/proc/{pid}/task/{thread}/stat")) {
            Ok(text) => {
                let stat =
                    parse_stat(&text).ok_or_else(|| io::Error::other("a malformed thread stat"))?;
                if !stat.exiting && !stat.exited() {
                    return Ok(false);
                }
            }
            Err(error) if is_gone(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(threads(pid)?.iter().all(|thread| seen.contains(thread)))
}

fn lists_every_process(proc: &Path) -> bool {
    proc.join("1").exists()
}

fn names_user(status: &str, user: u32) -> bool {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .is_none_or(|ids| {
            ids.split_whitespace()
                .any(|id| id.parse::<u32>().is_ok_and(|id| id == user))
        })
}

fn hidden_process(pid: u32) -> Result<Option<HiddenProcess>, String> {
    match std::fs::read_to_string(format!("/proc/{pid}/status")) {
        Ok(status) if !names_user(&status, unsafe { libc::geteuid() }) => return Ok(None),
        Err(error) if is_gone(&error) => return Ok(None),
        Ok(_) | Err(_) => {}
    }
    match every_thread_is_exiting(pid) {
        Ok(true) => return Ok(None),
        Err(error) if is_gone(&error) => return Ok(None),
        Ok(false) => {}
        Err(error) => return Err(format!("cannot read the threads of {pid}: {error}")),
    }
    match LiveKernel.stat(pid) {
        Ok(stat) => Ok(Some(HiddenProcess {
            pid,
            started_at: stat.started_at,
            name: LiveKernel.describe(pid).0,
        })),
        Err(error) if is_gone(&error) => Ok(None),
        Err(error) => Err(format!("cannot read process {pid}: {error}")),
    }
}

fn identified(pid: u32, socket: &str) -> Result<PeerIdentity, String> {
    let pidfd = LiveKernel
        .pidfd_open(pid)
        .map_err(|error| format!("pidfd_open({pid}) failed: {error}"))?;
    match through_pidfd(&LiveKernel, pidfd, PeerSource::TcpSocket) {
        PeerRead::Identified(identity) if files(pid, socket) == Files::HoldTheSocket => {
            Ok(identity)
        }
        PeerRead::Identified(_) => Err(format!(
            "process {pid} let go of the TCP socket while it was identified"
        )),
        PeerRead::Unverified { reason } => Err(reason),
    }
}

pub(super) fn peers(client: SocketAddr, server: SocketAddr) -> Result<TcpPeers, String> {
    if !lists_every_process(Path::new("/proc")) {
        return Err(
            "/proc hides processes from this server (hidepid), so a pane's process could go unseen"
                .into(),
        );
    }
    let socket = format!("socket:[{}]", socket_inode(client, server)?);
    let processes =
        std::fs::read_dir("/proc").map_err(|error| format!("cannot list /proc: {error}"))?;
    let mut peers = TcpPeers::default();
    let mut unread = Vec::new();
    for process in processes {
        let process = process.map_err(|error| format!("cannot list /proc: {error}"))?;
        let Some(pid) = process
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        match files(pid, &socket) {
            Files::HoldTheSocket => peers.holders.push(identified(pid, &socket)?),
            Files::DoNotHoldIt => {}
            Files::AreHidden => unread.push(pid),
        }
    }
    for pid in unread {
        match files(pid, &socket) {
            Files::HoldTheSocket => peers.holders.push(identified(pid, &socket)?),
            Files::DoNotHoldIt => {}
            Files::AreHidden => peers.hidden.extend(hidden_process(pid)?),
        }
    }
    Ok(peers)
}

#[cfg(all(test, target_endian = "little"))]
mod tests {
    use super::*;

    const TABLE: &str = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11 1 0 100 0 0 10 0
   1: 0100007F:C350 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 22 1 0 20 4 30 10 -1
   2: 0100007F:C351 0100007F:1F90 06 00000000:00000000 03:00000000 00000000     0        0 0 3 0
   3: 0000000000000000FFFF00000100007F:C352 0000000000000000FFFF00000100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 33 1 0 20 4 30 10 -1
   4: 00000000000000000000000001000000:C353 00000000000000000000000001000000:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 44 1 0 20 4 30 10 -1
";

    #[test]
    fn a_status_that_names_no_user_is_never_taken_for_another_users() {
        let status = "Name:\tprobe\nUid:\t1000\t1000\t1000\t1000\n";
        assert!(names_user(status, 1000));
        assert!(!names_user(status, 0));
        assert!(names_user("Name:\tprobe\n", 1000));
    }

    #[test]
    fn a_proc_without_its_first_process_hides_others() {
        let proc = tempfile::tempdir().unwrap();
        assert!(!lists_every_process(proc.path()));
        std::fs::create_dir(proc.path().join("1")).unwrap();
        assert!(lists_every_process(proc.path()));
    }

    fn wait_for_a_dead_first_thread(pid: u32) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !LiveKernel.stat(pid).unwrap().exited() {
            assert!(std::time::Instant::now() < deadline, "the thread ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_process_that_has_ended_is_not_a_hidden_one() {
        let mut ended = std::process::Command::new("true").spawn().unwrap();
        wait_for_a_dead_first_thread(ended.id());
        let hidden = hidden_process(ended.id());
        ended.wait().unwrap();
        assert_eq!(hidden, Ok(None));
        assert!(!every_thread_is_exiting(std::process::id()).unwrap());
    }

    extern "C" fn sleep_forever(_: *mut libc::c_void) -> *mut libc::c_void {
        loop {
            unsafe { libc::pause() };
        }
    }

    #[test]
    fn a_process_that_outlives_its_first_thread_counts_as_hidden() {
        let child = unsafe { libc::fork() };
        assert!(child >= 0);
        if child == 0 {
            unsafe {
                let mut thread: libc::pthread_t = std::mem::zeroed();
                let started = libc::pthread_create(
                    &mut thread,
                    std::ptr::null(),
                    sleep_forever,
                    std::ptr::null_mut(),
                );
                if started != 0 {
                    libc::_exit(1);
                }
                libc::syscall(libc::SYS_exit, 0);
                libc::_exit(1);
            }
        }
        let pid = child as u32;
        wait_for_a_dead_first_thread(pid);
        let files = files(pid, "socket:[0]");
        let hidden = hidden_process(pid);
        unsafe {
            libc::kill(child, libc::SIGKILL);
            libc::waitpid(child, std::ptr::null_mut(), 0);
        }
        assert_eq!(files, Files::AreHidden);
        assert_eq!(hidden.unwrap().map(|process| process.pid), Some(pid));
    }

    #[test]
    fn the_client_end_is_found_by_both_its_addresses() {
        let inode = |client: &str, server: &str| {
            inode_in(TABLE, client.parse().unwrap(), server.parse().unwrap())
        };
        assert_eq!(inode("127.0.0.1:50000", "127.0.0.1:8080"), Some(22));
        assert_eq!(inode("127.0.0.1:8080", "127.0.0.1:50000"), None);
        assert_eq!(inode("127.0.0.1:50001", "127.0.0.1:8080"), None);
        assert_eq!(inode("127.0.0.1:50002", "127.0.0.1:8080"), Some(33));
        assert_eq!(inode("[::1]:50003", "[::1]:8080"), Some(44));
    }
}
