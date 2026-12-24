use std::net::{IpAddr, SocketAddr};

use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_MODULE, MIB_TCP6TABLE_OWNER_MODULE,
    MIB_TCPROW_OWNER_MODULE, MIB_TCPTABLE_OWNER_MODULE, TCP_TABLE_OWNER_MODULE_CONNECTIONS,
    TCP_TABLE_OWNER_MODULE_LISTENER,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

use super::TcpPeers;
use crate::PeerRead;
use crate::listeners::Bound;
use crate::listeners::windows::Listener;

const MAX_TABLE_READS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Owner {
    pid: u32,
    socket_created_at: u64,
}

struct Row {
    zone: u32,
    local: SocketAddr,
    remote: SocketAddr,
    owner: Owner,
}

trait TableRow: Copy {
    const ROWS_AT: usize;
    fn read(&self) -> Row;
}

fn address(ip: impl Into<IpAddr>, port: u32) -> SocketAddr {
    SocketAddr::new(ip.into(), u16::from_be(port as u16))
}

impl TableRow for MIB_TCPROW_OWNER_MODULE {
    const ROWS_AT: usize = std::mem::offset_of!(MIB_TCPTABLE_OWNER_MODULE, table);

    fn read(&self) -> Row {
        Row {
            zone: 0,
            local: address(self.dwLocalAddr.to_ne_bytes(), self.dwLocalPort),
            remote: address(self.dwRemoteAddr.to_ne_bytes(), self.dwRemotePort),
            owner: Owner {
                pid: self.dwOwningPid,
                socket_created_at: self.liCreateTimestamp as u64,
            },
        }
    }
}

impl TableRow for MIB_TCP6ROW_OWNER_MODULE {
    const ROWS_AT: usize = std::mem::offset_of!(MIB_TCP6TABLE_OWNER_MODULE, table);

    fn read(&self) -> Row {
        Row {
            zone: self.dwLocalScopeId,
            local: address(self.ucLocalAddr, self.dwLocalPort),
            remote: address(self.ucRemoteAddr, self.dwRemotePort),
            owner: Owner {
                pid: self.dwOwningPid,
                socket_created_at: self.liCreateTimestamp as u64,
            },
        }
    }
}

fn rows<T: TableRow>(family: u16, table: i32) -> Result<Vec<Row>, String> {
    let mut size = 0u32;
    let mut buffer: Vec<u64> = Vec::new();
    for _ in 0..MAX_TABLE_READS {
        let status = unsafe {
            GetExtendedTcpTable(
                buffer.as_mut_ptr().cast(),
                &mut size,
                0,
                u32::from(family),
                table,
                0,
            )
        };
        match status {
            NO_ERROR if !buffer.is_empty() => {
                let table = buffer.as_ptr().cast::<u8>();
                let count = unsafe { table.cast::<u32>().read() } as usize;
                let held = (buffer.len() * 8 - T::ROWS_AT) / std::mem::size_of::<T>();
                return Ok((0..count.min(held))
                    .map(|index| {
                        let at = T::ROWS_AT + index * std::mem::size_of::<T>();
                        unsafe { table.add(at).cast::<T>().read_unaligned() }.read()
                    })
                    .collect());
            }
            NO_ERROR | ERROR_INSUFFICIENT_BUFFER => {
                size = size.saturating_add(16 * 1024);
                buffer = vec![0; (size as usize).div_ceil(8)];
            }
            code => return Err(format!("GetExtendedTcpTable failed: error {code}")),
        }
    }
    Err("the TCP table kept growing while it was read".into())
}

pub(crate) fn listeners() -> Result<Vec<Listener>, String> {
    let mut found = rows::<MIB_TCPROW_OWNER_MODULE>(AF_INET, TCP_TABLE_OWNER_MODULE_LISTENER)?;
    found.extend(rows::<MIB_TCP6ROW_OWNER_MODULE>(
        AF_INET6,
        TCP_TABLE_OWNER_MODULE_LISTENER,
    )?);
    Ok(found
        .iter()
        .map(|row| Listener {
            bound: Bound::new(row.local.ip(), row.zone, row.local.port()),
            pid: row.owner.pid,
            created_at: row.owner.socket_created_at,
        })
        .collect())
}

fn owner(client: SocketAddr, server: SocketAddr) -> Result<Owner, String> {
    let rows = if client.is_ipv4() {
        rows::<MIB_TCPROW_OWNER_MODULE>(AF_INET, TCP_TABLE_OWNER_MODULE_CONNECTIONS)?
    } else {
        rows::<MIB_TCP6ROW_OWNER_MODULE>(AF_INET6, TCP_TABLE_OWNER_MODULE_CONNECTIONS)?
    };
    rows.iter()
        .find(|row| row.local == client && row.remote == server && row.owner.pid != 0)
        .map(|row| row.owner)
        .ok_or_else(|| format!("this machine holds no open TCP socket {client}"))
}

pub(super) fn peers(client: SocketAddr, server: SocketAddr) -> Result<TcpPeers, String> {
    let found = owner(client, server)?;
    let identity = match crate::windows::identify_socket_owner(found.pid, found.socket_created_at) {
        PeerRead::Identified(identity) => identity,
        PeerRead::Unverified { reason } => return Err(reason),
    };
    if owner(client, server)? != found {
        return Err(format!(
            "the TCP socket {client} changed while it was identified"
        ));
    }
    Ok(TcpPeers {
        holders: vec![identity],
        hidden: Vec::new(),
    })
}
