use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};

use crate::bytes::{ByteStream, EndCode};

pub trait Relayed: Sync {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize>;
    fn write(&self, bytes: &[u8]) -> io::Result<()>;
    fn shutdown(&self, how: Shutdown);
}

macro_rules! relays {
    ($socket:ty) => {
        impl Relayed for $socket {
            fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
                Read::read(&mut &*self, buffer)
            }

            fn write(&self, bytes: &[u8]) -> io::Result<()> {
                (&mut &*self).write_all(bytes)
            }

            fn shutdown(&self, how: Shutdown) {
                let _ = <$socket>::shutdown(self, how);
            }
        }
    };
}

relays!(TcpStream);
#[cfg(unix)]
relays!(std::os::unix::net::UnixStream);

pub fn transfer(
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
    mut write: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut buffer = [0; 16 * 1024];
    loop {
        match read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(length) => write(&buffer[..length])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

pub fn relay(socket: &impl Relayed, bytes: &ByteStream) {
    std::thread::scope(|scope| {
        let reading = std::thread::Builder::new()
            .name("paneflow-tunnel-to-wire".into())
            .spawn_scoped(scope, || {
                match transfer(
                    |buffer| socket.read(buffer),
                    |buffer| bytes.write_all(buffer),
                ) {
                    Ok(()) => bytes.finish_writing(),
                    Err(_) => {
                        bytes.end(EndCode::Aborted);
                        socket.shutdown(Shutdown::Both);
                    }
                }
            });
        if reading.is_err() {
            bytes.end(EndCode::ResourceExhausted);
            return;
        }
        match transfer(|buffer| bytes.read(buffer), |buffer| socket.write(buffer)) {
            Ok(()) => socket.shutdown(Shutdown::Write),
            Err(_) => {
                bytes.end(EndCode::Aborted);
                socket.shutdown(Shutdown::Both);
            }
        }
    });
    if bytes.ended().is_none() {
        bytes.end(EndCode::Ok);
    }
}
