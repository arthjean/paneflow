use std::collections::HashMap;
use std::io::{self, Read as _};

use super::{Bound, HeldPort, KnownMembers, PanePorts, unix};
use crate::PaneLeader;
use crate::linux::LiveKernel;
use crate::tcp::linux::hexadecimal_address;

const LISTENING: &str = "0A";
const PANE_SESSION: &[u8] = b"PANEFLOW_SESSION_ID=";
const MAX_ENVIRONMENT: u64 = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Table(Vec<(Bound, u64)>);

fn listeners_in(table: &str) -> impl Iterator<Item = (Bound, u64)> + '_ {
    table.lines().skip(1).filter_map(|line| {
        let mut fields = line.split_whitespace().skip(1);
        let local = hexadecimal_address(fields.next()?)?;
        if fields.nth(1)? != LISTENING {
            return None;
        }
        let inode = fields.nth(5)?.parse().ok().filter(|inode| *inode != 0)?;
        Some((Bound::new(local.ip(), 0, local.port()), inode))
    })
}

pub(super) fn read_table() -> io::Result<Table> {
    let mut listeners = Vec::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        match std::fs::read_to_string(table) {
            Ok(text) => listeners.extend(listeners_in(&text)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    listeners.sort_unstable();
    Ok(Table(listeners))
}

pub(super) fn all_open(held: &[&HeldPort]) -> io::Result<bool> {
    let Table(listeners) = read_table()?;
    Ok(held
        .iter()
        .all(|held| listeners.binary_search(&(held.bound, held.socket)).is_ok()))
}

fn socket_inode(target: &std::path::Path) -> Option<u64> {
    target
        .to_str()?
        .strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

fn is_gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

fn socket_inodes(pid: u32) -> io::Result<Vec<u64>> {
    let mut inodes = Vec::new();
    for descriptor in std::fs::read_dir(format!("/proc/{pid}/fd"))? {
        match descriptor.and_then(|descriptor| std::fs::read_link(descriptor.path())) {
            Ok(target) => inodes.extend(socket_inode(&target)),
            Err(error) if is_gone(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(inodes)
}

fn network_of(process: &str) -> Option<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/{process}/ns/net")).ok()
}

fn session_in(environment: &[u8]) -> Option<String> {
    let session = environment
        .split(|byte| *byte == 0)
        .find_map(|variable| variable.strip_prefix(PANE_SESSION))?;
    String::from_utf8(session.to_vec()).ok()
}

fn session_started_in(pid: u32) -> io::Result<Option<String>> {
    let mut environment = Vec::new();
    std::fs::File::open(format!("/proc/{pid}/environ"))?
        .take(MAX_ENVIRONMENT)
        .read_to_end(&mut environment)?;
    Ok(session_in(&environment))
}

pub(super) fn attribute(
    Table(listeners): &Table,
    leaders: &[PaneLeader],
    known: &mut KnownMembers,
) -> io::Result<Vec<PanePorts>> {
    let mut bound: HashMap<u64, Vec<Bound>> = HashMap::new();
    for (at, inode) in listeners {
        bound.entry(*inode).or_default().push(*at);
    }
    let pids = std::fs::read_dir("/proc")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok());
    let members = unix::members(LiveKernel, pids, leaders, known, session_started_in);
    let own_network = network_of("self");
    let mut panes = vec![PanePorts::default(); leaders.len()];
    for (process, pane) in members {
        let pane = &mut panes[pane];
        let inodes = match socket_inodes(process.pid) {
            Ok(inodes) => inodes,
            Err(error) => {
                pane.partial |= !is_gone(&error);
                continue;
            }
        };
        let network = network_of(&process.pid.to_string());
        pane.partial |= network.is_some() && network != own_network;
        for inode in inodes {
            for at in bound.get(&inode).into_iter().flatten() {
                pane.hold(HeldPort {
                    bound: *at,
                    socket: inode,
                    holder: Some(process),
                });
            }
        }
    }
    Ok(panes)
}

#[cfg(all(test, target_endian = "little"))]
mod tests {
    use super::*;

    #[test]
    fn only_the_whole_name_of_the_variable_tells_the_session() {
        let session = |environment: &[u8]| session_in(environment);
        assert_eq!(
            session(b"A=1\0PANEFLOW_SESSION_ID=one\0B=2\0").as_deref(),
            Some("one")
        );
        assert_eq!(session(b"MY_PANEFLOW_SESSION_ID=one\0"), None);
        assert_eq!(session(b""), None);
    }

    #[test]
    fn only_listening_sockets_are_read_with_their_address_and_inode() {
        let table = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11 1 0 100 0 0 10 0
   1: 0100007F:C350 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 22 1 0 20 4 30 10 -1
   2: 00000000000000000000000000000000:0BB8 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 33 1 0 100 0 0 10 0
   3: 0000000000000000FFFF00000100007F:0BB9 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 44 1 0 100 0 0 10 0
";
        let read: Vec<_> = listeners_in(table)
            .map(|(bound, inode)| (bound.address_text(), bound.port, inode))
            .collect();
        assert_eq!(
            read,
            [
                ("127.0.0.1".to_string(), 8080, 11),
                ("::".to_string(), 3000, 33),
                ("127.0.0.1".to_string(), 3001, 44),
            ]
        );
    }
}
