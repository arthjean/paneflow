use std::io::{self, Read};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

const MAX_UNREAD: usize = 128;
const IDLE: Duration = Duration::from_millis(40);
const READING: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, Copy)]
pub struct InboxLimits {
    pub line_bytes: usize,
    pub patience: Duration,
}

struct Unread {
    stream: TcpStream,
    line: Vec<u8>,
    deadline: Instant,
}

impl Unread {
    fn read(&mut self, line_bytes: usize) -> io::Result<bool> {
        let mut byte = [0];
        loop {
            match self.stream.read(&mut byte) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(_) if byte[0] == b'\n' => {
                    self.stream.set_nonblocking(false)?;
                    return Ok(true);
                }
                Ok(_) if self.line.len() >= line_bytes => {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(_) => self.line.push(byte[0]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        && Instant::now() < self.deadline =>
                {
                    return Ok(false);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

pub struct Inbox {
    listener: TcpListener,
    limits: InboxLimits,
    unread: Vec<Unread>,
}

impl Inbox {
    pub fn new(listener: TcpListener, limits: InboxLimits) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            limits,
            unread: Vec::new(),
        })
    }

    pub fn turn(&mut self) -> io::Result<Vec<(Vec<u8>, TcpStream)>> {
        for _ in 0..MAX_UNREAD {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if stream.set_nonblocking(true).is_ok() {
                        self.unread.push(Unread {
                            stream,
                            line: Vec::new(),
                            deadline: Instant::now() + self.limits.patience,
                        });
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        let mut opened = Vec::new();
        for mut unread in std::mem::take(&mut self.unread) {
            match unread.read(self.limits.line_bytes) {
                Ok(true) => opened.push((unread.line, unread.stream)),
                Ok(false) => self.unread.push(unread),
                Err(_) => {}
            }
        }
        let excess = self.unread.len().saturating_sub(MAX_UNREAD);
        self.unread.drain(..excess);
        Ok(opened)
    }

    pub fn pause(&self) -> Duration {
        if self.unread.is_empty() {
            IDLE
        } else {
            READING
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::{Ipv4Addr, SocketAddr};

    use super::*;

    const LIMITS: InboxLimits = InboxLimits {
        line_bytes: 64,
        patience: Duration::from_secs(600),
    };

    fn inbox(limits: InboxLimits) -> (Inbox, SocketAddr) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        (Inbox::new(listener, limits).unwrap(), address)
    }

    fn turns_until(inbox: &mut Inbox, mut done: impl FnMut(&Inbox) -> bool) -> Vec<Vec<u8>> {
        let limit = Instant::now() + Duration::from_secs(30);
        let mut heard = Vec::new();
        while !done(inbox) && heard.is_empty() {
            assert!(Instant::now() < limit, "nothing arrived");
            heard.extend(inbox.turn().unwrap().into_iter().map(|(line, _)| line));
            std::thread::sleep(READING);
        }
        heard
    }

    #[test]
    fn a_line_that_follows_its_connection_later_is_read_and_leaves_what_comes_next() {
        let (mut inbox, address) = inbox(LIMITS);
        let mut sender = TcpStream::connect(address).unwrap();
        turns_until(&mut inbox, |inbox| inbox.unread.len() == 1);
        sender.write_all(b"half a ").unwrap();
        turns_until(&mut inbox, |inbox| inbox.unread[0].line.len() == 7);
        sender.write_all(b"line\nnext").unwrap();
        let limit = Instant::now() + Duration::from_secs(30);
        let (line, mut stream) = loop {
            if let Some(opened) = inbox.turn().unwrap().pop() {
                break opened;
            }
            assert!(Instant::now() < limit, "the line never ended");
            std::thread::sleep(READING);
        };
        assert_eq!(line, b"half a line");
        let mut next = [0; 4];
        stream.read_exact(&mut next).unwrap();
        assert_eq!(&next, b"next");
    }

    #[test]
    fn a_silent_connection_waits_beside_the_lines_of_the_others() {
        let (mut inbox, address) = inbox(LIMITS);
        let silent = TcpStream::connect(address).unwrap();
        turns_until(&mut inbox, |inbox| inbox.unread.len() == 1);
        let mut senders = Vec::new();
        for line in [b"1\n", b"2\n", b"3\n"] {
            let mut sender = TcpStream::connect(address).unwrap();
            sender.write_all(line).unwrap();
            senders.push(sender);
        }
        let mut heard = Vec::new();
        while heard.len() < 3 {
            heard.extend(turns_until(&mut inbox, |_| false));
        }
        assert_eq!(heard, [b"1", b"2", b"3"]);
        assert_eq!(inbox.unread.len(), 1);
        inbox.unread[0].deadline = Instant::now();
        turns_until(&mut inbox, |inbox| inbox.unread.is_empty());
        drop(silent);
    }

    #[test]
    fn a_crowd_of_silent_connections_makes_room_for_the_newest() {
        let (mut inbox, address) = inbox(LIMITS);
        let silent: Vec<_> = (0..MAX_UNREAD + 40)
            .map(|_| {
                let stream = TcpStream::connect(address).unwrap();
                inbox.turn().unwrap();
                stream
            })
            .collect();
        assert!(inbox.unread.len() <= MAX_UNREAD);
        let mut sender = TcpStream::connect(address).unwrap();
        sender.write_all(b"9\n").unwrap();
        assert_eq!(turns_until(&mut inbox, |_| false), [b"9"]);
        drop(silent);
    }

    #[test]
    fn a_line_over_the_limit_is_dropped_and_one_at_the_limit_is_read() {
        let (mut inbox, address) = inbox(LIMITS);
        let mut long = TcpStream::connect(address).unwrap();
        long.write_all(&[b'a'; LIMITS.line_bytes + 1]).unwrap();
        long.write_all(b"\n").unwrap();
        let mut whole = TcpStream::connect(address).unwrap();
        whole.write_all(&[b'b'; LIMITS.line_bytes]).unwrap();
        whole.write_all(b"\n").unwrap();
        assert_eq!(
            turns_until(&mut inbox, |_| false),
            [vec![b'b'; LIMITS.line_bytes]]
        );
        turns_until(&mut inbox, |inbox| inbox.unread.is_empty());
    }
}
