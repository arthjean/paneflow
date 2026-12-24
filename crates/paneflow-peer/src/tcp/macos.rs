use std::io;
use std::net::{IpAddr, SocketAddr};

use super::{HiddenProcess, TcpPeers};
use crate::listeners::Bound;
use crate::macos::{LiveTable, bsd_info, field, kernel_process, process_executable, started_at};
use crate::membership::ProcessTable as _;
use crate::{Account, PeerIdentity, PeerSource};

const PROX_FDTYPE_SOCKET: u32 = 2;
const PROC_PIDFDSOCKETINFO: libc::c_int = 3;
const SOCKINFO_TCP: i32 = 2;
const INI_IPV4: u8 = 1;
const SOCKET_FDINFO_BYTES: usize = 792;
const SOCKET_KIND: usize = 256;
const REMOTE_PORT: usize = 264;
const LOCAL_PORT: usize = 268;
const ADDRESS_FAMILY_FLAGS: usize = 288;
const REMOTE_ADDRESS: usize = 296;
const LOCAL_ADDRESS: usize = 312;
const TCP_STATE: usize = 344;
const TCP_LISTENING: i32 = 1;
const LOCAL_INTERFACE: usize = 340;
const SOCKET_ADDRESS: usize = 160;
const SPARE_ENTRIES: usize = 64;

pub(crate) fn processes() -> io::Result<Vec<i32>> {
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let count = usize::try_from(count)
        .ok()
        .filter(|count| *count > 0)
        .ok_or_else(io::Error::last_os_error)?;
    let mut pids = vec![0i32; count + SPARE_ENTRIES];
    let listed = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(pids.as_slice()) as libc::c_int,
        )
    };
    let listed = usize::try_from(listed)
        .ok()
        .filter(|listed| *listed > 0)
        .ok_or_else(io::Error::last_os_error)?;
    pids.truncate(listed);
    pids.retain(|pid| *pid > 0);
    Ok(pids)
}

pub(crate) fn is_gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

fn descriptors(pid: i32) -> io::Result<Vec<libc::proc_fdinfo>> {
    let entry = std::mem::size_of::<libc::proc_fdinfo>();
    let list = |buffer: *mut libc::c_void, size: usize| {
        let written = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, buffer, size as libc::c_int)
        };
        usize::try_from(written)
            .ok()
            .filter(|written| *written > 0)
            .map(|written| written / entry)
            .ok_or_else(io::Error::last_os_error)
    };
    let count = list(std::ptr::null_mut(), 0)?;
    let mut found: Vec<libc::proc_fdinfo> = Vec::with_capacity(count + SPARE_ENTRIES);
    let written = list(found.as_mut_ptr().cast(), found.capacity() * entry)?;
    unsafe { found.set_len(written.min(found.capacity())) };
    Ok(found)
}

fn address(info: &[u8], ip: usize, port: usize) -> io::Result<SocketAddr> {
    let octets: [u8; 16] = field(info, ip)?;
    let family: [u8; 1] = field(info, ADDRESS_FAMILY_FLAGS)?;
    let ip = if family[0] & INI_IPV4 != 0 {
        IpAddr::from([octets[12], octets[13], octets[14], octets[15]])
    } else {
        IpAddr::from(octets).to_canonical()
    };
    let port = i32::from_ne_bytes(field(info, port)?);
    Ok(SocketAddr::new(ip, u16::from_be(port as u16)))
}

fn tcp_socket(pid: i32, descriptor: i32) -> Option<[u8; SOCKET_FDINFO_BYTES]> {
    let mut info = [0u8; SOCKET_FDINFO_BYTES];
    let written = unsafe {
        libc::proc_pidfdinfo(
            pid,
            descriptor,
            PROC_PIDFDSOCKETINFO,
            info.as_mut_ptr().cast(),
            info.len() as libc::c_int,
        )
    };
    if usize::try_from(written).ok()? != info.len()
        || i32::from_ne_bytes(field(&info, SOCKET_KIND).ok()?) != SOCKINFO_TCP
    {
        return None;
    }
    Some(info)
}

fn tcp_ends(pid: i32, descriptor: i32) -> Option<(SocketAddr, SocketAddr)> {
    let info = tcp_socket(pid, descriptor)?;
    Some((
        address(&info, LOCAL_ADDRESS, LOCAL_PORT).ok()?,
        address(&info, REMOTE_ADDRESS, REMOTE_PORT).ok()?,
    ))
}

fn listener(info: &[u8]) -> Option<(Bound, u64)> {
    if i32::from_ne_bytes(field(info, TCP_STATE).ok()?) != TCP_LISTENING {
        return None;
    }
    let local = address(info, LOCAL_ADDRESS, LOCAL_PORT).ok()?;
    let zone = u32::from(u16::from_ne_bytes(field(info, LOCAL_INTERFACE).ok()?));
    let socket = u64::from_ne_bytes(field(info, SOCKET_ADDRESS).ok()?);
    Some((Bound::new(local.ip(), zone, local.port()), socket))
}

pub(crate) fn listeners_of(pid: i32) -> io::Result<Vec<(Bound, u64)>> {
    Ok(descriptors(pid)?
        .iter()
        .filter(|descriptor| descriptor.proc_fdtype == PROX_FDTYPE_SOCKET)
        .filter_map(|descriptor| listener(&tcp_socket(pid, descriptor.proc_fd)?))
        .collect())
}

fn holds(pid: i32, ends: (SocketAddr, SocketAddr)) -> io::Result<bool> {
    Ok(descriptors(pid)?
        .iter()
        .filter(|descriptor| descriptor.proc_fdtype == PROX_FDTYPE_SOCKET)
        .any(|descriptor| tcp_ends(pid, descriptor.proc_fd) == Some(ends)))
}

fn hidden_process(pid: i32) -> Result<Option<HiddenProcess>, String> {
    match kernel_process(pid) {
        Ok(process) if process.real_user != unsafe { libc::geteuid() } => Ok(None),
        Ok(process) => Ok(Some(HiddenProcess {
            pid: pid as u32,
            started_at: process.record.started_at,
            name: LiveTable.describe(pid as u32).0,
        })),
        Err(error) if is_gone(&error) => Ok(None),
        Err(error) => Err(format!("cannot read process {pid}: {error}")),
    }
}

fn identified(pid: i32, ends: (SocketAddr, SocketAddr)) -> io::Result<PeerIdentity> {
    let info = bsd_info(pid)?;
    let started = started_at(&info);
    let executable = process_executable(pid as u32);
    if !holds(pid, ends)? || started_at(&bsd_info(pid)?) != started {
        return Err(io::Error::other(
            "it let go of the TCP socket while it was identified",
        ));
    }
    Ok(PeerIdentity {
        pid: pid as u32,
        started_at: started,
        executable,
        source: PeerSource::TcpSocket,
        account: Account {
            uid: Some(info.pbi_uid),
            gid: Some(info.pbi_gid),
            sid: None,
        },
        _anchor: None,
    })
}

pub(super) fn peers(client: SocketAddr, server: SocketAddr) -> Result<TcpPeers, String> {
    let ends = (client, server);
    let mut peers = TcpPeers::default();
    for pid in processes().map_err(|error| format!("cannot list the processes: {error}"))? {
        match holds(pid, ends) {
            Ok(true) => {
                let identity = identified(pid, ends)
                    .map_err(|error| format!("cannot identify process {pid}: {error}"))?;
                peers.holders.push(identity);
            }
            Ok(false) => {}
            Err(error) if is_gone(&error) => {}
            Err(_) => peers.hidden.extend(hidden_process(pid)?),
        }
    }
    Ok(peers)
}
