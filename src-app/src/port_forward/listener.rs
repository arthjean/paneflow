use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener};

pub(super) fn on_this_computer(wanted: u16) -> io::Result<TcpListener> {
    let any = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    Ok(at_that_port(wanted).unwrap_or(any))
}

pub(super) fn at_that_port(wanted: u16) -> io::Result<TcpListener> {
    if let Err(error) = TcpListener::bind((Ipv6Addr::LOCALHOST, wanted))
        && error.kind() == io::ErrorKind::AddrInUse
    {
        return Err(error);
    }
    alone_on(wanted)
}

pub(super) fn is_taken(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::AddrInUse
        || cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied
}

#[cfg(not(windows))]
fn alone_on(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
}

#[cfg(windows)]
fn alone_on(port: u16) -> io::Result<TcpListener> {
    use std::os::windows::io::{FromRawSocket as _, OwnedSocket};

    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, IN_ADDR, IN_ADDR_0, INVALID_SOCKET, IPPROTO_TCP, SO_EXCLUSIVEADDRUSE, SOCK_STREAM,
        SOCKADDR_IN, SOL_SOCKET, SOMAXCONN, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
        WSASocketW, bind, listen, setsockopt,
    };

    const SIZE_OF_AN_ADDRESS: i32 = size_of::<SOCKADDR_IN>() as i32;
    let failed = || io::Error::last_os_error();
    let raw = unsafe {
        WSASocketW(
            i32::from(AF_INET),
            SOCK_STREAM,
            IPPROTO_TCP,
            std::ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if raw == INVALID_SOCKET {
        return Err(failed());
    }
    let socket = unsafe { OwnedSocket::from_raw_socket(raw as u64) };
    let exclusive = 1_i32.to_ne_bytes();
    let address = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: port.to_be(),
        sin_addr: IN_ADDR {
            S_un: IN_ADDR_0 {
                S_addr: u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets()),
            },
        },
        sin_zero: [0; 8],
    };
    let listening = unsafe {
        setsockopt(
            raw,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            exclusive.as_ptr(),
            exclusive.len() as i32,
        ) == 0
            && bind(raw, (&raw const address).cast(), SIZE_OF_AN_ADDRESS) == 0
            && listen(raw, SOMAXCONN as i32) == 0
    };
    if listening {
        Ok(TcpListener::from(socket))
    } else {
        Err(failed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_port_is_taken_when_it_is_free_and_another_one_otherwise() {
        let free = on_this_computer(0).unwrap().local_addr().unwrap().port();
        let same = on_this_computer(free).unwrap();
        assert_eq!(same.local_addr().unwrap().port(), free);

        let other = on_this_computer(free).unwrap().local_addr().unwrap();
        assert_ne!(other.port(), free);
        assert!(other.ip().is_loopback());
        assert!(is_taken(&at_that_port(free).unwrap_err()));
        drop(same);

        if let Ok(taken) = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) {
            let port = taken.local_addr().unwrap().port();
            let beside = on_this_computer(port).unwrap().local_addr().unwrap();
            assert_ne!(beside.port(), port);
        }
    }
}
