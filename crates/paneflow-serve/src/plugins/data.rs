use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use paneflow_host::drawn::{Screen, ScreenEvent, ScreenSize, Waited};
use paneflow_host::host::SessionAppearance;
use paneflow_plugin::protocol::{
    Channel, DATA_TIMEOUT, DataOpen, EndCode, Packet, StreamEvent, StreamHeader, StreamKey,
    TerminalEvent, TerminalOpen, TerminalSize, Theme,
};
use paneflow_wire::bytes::EndCode as ClientEnd;
use paneflow_wire::inbox::{Inbox, InboxLimits};
use serde::Serialize;
use serde_json::Value;

use crate::surface_types::SurfaceStream;

use super::{control::Connection, plugin_text};

const AT_ONCE: usize = 128;
const HANDSHAKE: InboxLimits = InboxLimits {
    line_bytes: 512,
    patience: Duration::from_millis(400),
};
const POLL: Duration = Duration::from_millis(40);

struct Offer {
    key: StreamKey,
    deliver: SyncSender<Channel>,
}

#[derive(Default)]
struct Pending {
    closed: bool,
    offers: BTreeMap<u64, Offer>,
    active: BTreeMap<u64, Weak<Channel>>,
    opening: usize,
}

struct Book {
    next: AtomicU64,
    pending: Mutex<Pending>,
}

impl Book {
    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(&self, line: &[u8], stream: TcpStream) -> io::Result<()> {
        let key: StreamKey = serde_json::from_slice(line)?;
        let mut pending = self.pending();
        let id = key.header.stream_id;
        if pending.offers.get(&id).is_some_and(|offer| {
            offer.key.header.block_id == key.header.block_id && offer.key.token == key.token
        }) && let Some(offer) = pending.offers.remove(&id)
        {
            let _ = offer.deliver.try_send(Channel::from_local_stream(stream)?);
        }
        Ok(())
    }
}

pub(super) struct Data {
    address: SocketAddr,
    book: Arc<Book>,
}

impl Data {
    pub fn listen() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let mut inbox = Inbox::new(listener, HANDSHAKE)?;
        let book = Arc::new(Book {
            next: AtomicU64::new(1),
            pending: Mutex::default(),
        });
        let owner = Arc::downgrade(&book);
        std::thread::Builder::new()
            .name("paneflow-plugin-data".into())
            .spawn(move || {
                while let Some(book) = owner.upgrade() {
                    if book.pending().closed {
                        break;
                    }
                    let Ok(opened) = inbox.turn() else { break };
                    if opened.is_empty() {
                        drop(book);
                        std::thread::sleep(inbox.pause());
                        continue;
                    }
                    for (line, stream) in opened {
                        let _ = book.open(&line, stream);
                    }
                }
            })?;
        Ok(Self { address, book })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    fn offer(&self, block: &str) -> io::Result<Opening<'_>> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
        let mut token = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            let _ = write!(token, "{byte:02x}");
        }
        let id = self.book.next.fetch_add(1, Ordering::Relaxed);
        let key = StreamKey {
            header: StreamHeader {
                block_id: block.into(),
                stream_id: id,
            },
            token,
        };
        let (deliver, channel) = mpsc::sync_channel(1);
        let mut pending = self.book.pending();
        if pending.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if pending.opening + pending.active.len() >= AT_ONCE {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        pending.offers.insert(
            id,
            Offer {
                key: key.clone(),
                deliver,
            },
        );
        pending.opening += 1;
        Ok(Opening {
            book: &self.book,
            id,
            key,
            channel,
        })
    }

    pub fn stop(&self) {
        let mut pending = self.book.pending();
        pending.closed = true;
        pending.offers.clear();
        for active in pending.active.values().filter_map(Weak::upgrade) {
            active.close();
        }
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Opening<'a> {
    book: &'a Book,
    id: u64,
    key: StreamKey,
    channel: Receiver<Channel>,
}

impl<'a> Opening<'a> {
    fn connect(
        self,
        link: &Connection,
        kind: &str,
        body: impl Serialize,
    ) -> Result<Open<'a>, String> {
        let mut body = serde_json::to_value(body).map_err(|error| error.to_string())?;
        body["type"] = Value::String(kind.into());
        link.request(body, DATA_TIMEOUT)
            .map_err(|error| error.message)?;
        let channel = self
            .channel
            .recv_timeout(DATA_TIMEOUT)
            .map_err(|_| "the plugin did not connect its data channel".to_string())?;
        let channel = Arc::new(channel);
        let mut pending = self.book.pending();
        if pending.closed {
            channel.close();
            return Err("the plugin stopped".into());
        }
        pending.active.insert(self.id, Arc::downgrade(&channel));
        Ok(Open {
            book: self.book,
            id: self.id,
            channel,
        })
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let mut pending = self.book.pending();
        pending.offers.remove(&self.id);
        pending.opening -= 1;
    }
}

struct Open<'a> {
    book: &'a Book,
    id: u64,
    channel: Arc<Channel>,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.channel.close();
        self.book.pending().active.remove(&self.id);
    }
}

fn client_end(code: EndCode) -> ClientEnd {
    match code {
        EndCode::Ok => ClientEnd::Ok,
        EndCode::Aborted => ClientEnd::Aborted,
        EndCode::SurfaceClosed => ClientEnd::SurfaceClosed,
        EndCode::RefNotFound => ClientEnd::RefNotFound,
        EndCode::SubprotocolNotSupported => ClientEnd::SubprotocolNotSupported,
        EndCode::ReconnectRequired => ClientEnd::ReconnectRequired,
        EndCode::Policy => ClientEnd::Policy,
        EndCode::Internal => ClientEnd::Internal,
        EndCode::ResourceExhausted => ClientEnd::ResourceExhausted,
    }
}

fn provider_end(code: ClientEnd) -> EndCode {
    match code {
        ClientEnd::Ok => EndCode::Ok,
        ClientEnd::Aborted => EndCode::Aborted,
        ClientEnd::SurfaceClosed => EndCode::SurfaceClosed,
        ClientEnd::RefNotFound => EndCode::RefNotFound,
        ClientEnd::SubprotocolNotSupported => EndCode::SubprotocolNotSupported,
        ClientEnd::ReconnectRequired => EndCode::ReconnectRequired,
        ClientEnd::Policy => EndCode::Policy,
        ClientEnd::Internal => EndCode::Internal,
        ClientEnd::ResourceExhausted => EndCode::ResourceExhausted,
    }
}

pub(super) fn surface(link: &Connection, block: &str, stream: SurfaceStream) {
    let bytes = stream.bytes;
    let opened = link
        .data()
        .offer(block)
        .map_err(|error| error.to_string())
        .and_then(|opening| {
            let request = DataOpen {
                key: opening.key.clone(),
                reference: stream.reference,
                client_id: stream.client_id,
                nonce: stream.nonce,
                subprotocol: stream.subprotocol,
            };
            opening.connect(link, "data.open", &request)
        });
    let Ok(open) = opened else {
        return bytes.end(ClientEnd::Internal);
    };
    let (Ok(mut input), Ok(mut output)) = (open.channel.try_clone(), open.channel.try_clone())
    else {
        return bytes.end(ClientEnd::Internal);
    };
    std::thread::scope(|scope| {
        let source = &bytes;
        let ingest = scope.spawn(move || {
            let mut buffer = vec![0; 32 * 1024];
            let mut count = 0;
            loop {
                match source.read(&mut buffer) {
                    Ok(0) if source.ended().is_none() => {
                        let _ = input.event(&StreamEvent::InputEnd { count, lost: false });
                        let end = source.wait_for_the_end();
                        if end != ClientEnd::Ok {
                            let _ = input.event(&StreamEvent::Cancel {
                                cause: provider_end(end),
                            });
                            input.close();
                        }
                        return;
                    }
                    Ok(n) if n != 0 && input.bytes(&buffer[..n]).is_ok() => count += n as u64,
                    _ => {
                        let cause = source.ended().map_or(EndCode::Internal, provider_end);
                        let _ = input.event(&StreamEvent::Cancel { cause });
                        input.close();
                        return;
                    }
                }
            }
        });
        let mut written = 0;
        let ended = loop {
            match output.recv() {
                Ok(Some(Packet::Bytes(chunk))) if bytes.write_all(&chunk).is_ok() => {
                    written += chunk.len() as u64;
                }
                Ok(Some(Packet::Event(StreamEvent::OutputEnd { count }))) if count == written => {
                    bytes.finish_writing();
                }
                Ok(Some(Packet::Event(StreamEvent::Closed(closed)))) if closed.count == written => {
                    break client_end(closed.code);
                }
                _ => break bytes.ended().unwrap_or(ClientEnd::Internal),
            }
        };
        bytes.end(ended);
        output.close();
        let _ = ingest.join();
    });
}

fn size(size: ScreenSize) -> TerminalSize {
    TerminalSize {
        columns: size.cols,
        rows: size.rows,
        cell_width: size.cell.width,
        cell_height: size.cell.height,
    }
}

fn theme(appearance: SessionAppearance) -> Theme {
    Theme {
        foreground: appearance.foreground,
        background: appearance.background,
        cursor: appearance.cursor,
        palette: appearance.palette,
        dark: appearance.dark,
    }
}

pub(super) fn terminal(link: &Connection, block: &str, screen: Screen) -> Result<(), String> {
    let opening = link
        .data()
        .offer(block)
        .map_err(|error| error.to_string())?;
    let request = TerminalOpen {
        key: opening.key.clone(),
        size: size(screen.size()),
        env: vec!["TERM=xterm-256color".into(), "COLORTERM=truecolor".into()],
        theme: screen.appearance().map(theme),
    };
    let open = opening.connect(link, "terminal.open", &request)?;
    let mut input = open
        .channel
        .try_clone()
        .map_err(|error| error.to_string())?;
    let mut output = open
        .channel
        .try_clone()
        .map_err(|error| error.to_string())?;
    let screen = &screen;
    let done = std::sync::atomic::AtomicBool::new(false);
    let done = &done;
    let result = std::thread::scope(|scope| {
        let painter = scope.spawn(move || {
            let result = paint(screen, &mut output);
            done.store(true, Ordering::Release);
            screen.handle().wake();
            result
        });
        feed_terminal(screen, &mut input, done);
        input.close();
        painter
            .join()
            .unwrap_or_else(|_| Err("the drawing thread stopped".into()))
    });
    if result.is_err() && !screen.is_closed() {
        link.interrupt("The plugin lost its terminal data channel.".into());
        while !screen.is_closed() {
            screen.wait(Some(POLL));
        }
    }
    result.flatten()
}

fn paint(screen: &Screen, output: &mut Channel) -> Result<Result<(), String>, String> {
    let mut count = 0;
    loop {
        match output.recv() {
            Ok(Some(Packet::Bytes(bytes))) => {
                if screen.write(&bytes).is_err() {
                    return Ok(Ok(()));
                }
                count += bytes.len() as u64;
            }
            Ok(Some(Packet::Event(StreamEvent::Closed(closed)))) if count == closed.count => {
                return Ok(match (closed.code, closed.terminal_result) {
                    (EndCode::Ok, None | Some(0)) => Ok(()),
                    (_, Some(code)) => Err(format!("The plugin terminal returned {code}.")),
                    _ => Err(closed
                        .message
                        .as_deref()
                        .and_then(plugin_text)
                        .unwrap_or_else(|| "The plugin ended its terminal.".into())),
                });
            }
            _ if screen.is_closed() => return Ok(Ok(())),
            _ => return Err("the terminal data channel ended".into()),
        }
    }
}

fn feed_terminal(screen: &Screen, input: &mut Channel, done: &std::sync::atomic::AtomicBool) {
    while !done.load(Ordering::Acquire) {
        let result = match screen.wait(Some(POLL)) {
            Waited::Event(ScreenEvent::Input(bytes)) => input.bytes(&bytes),
            Waited::Event(ScreenEvent::Resized(new)) => {
                input.event(&StreamEvent::Terminal(TerminalEvent::Resize(size(new))))
            }
            Waited::Event(ScreenEvent::Recolored(new)) => {
                input.event(&StreamEvent::Terminal(TerminalEvent::Theme(theme(*new))))
            }
            Waited::Event(ScreenEvent::RedrawAsked) => {
                input.event(&StreamEvent::Terminal(TerminalEvent::Redraw))
            }
            Waited::Event(ScreenEvent::Woken) | Waited::Elapsed => continue,
            Waited::Closed => break,
        };
        if result.is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn pending_data_channels_are_delivered_to_their_own_block_and_stop_with_the_listener() {
        let data = Data::listen().unwrap();
        let first = data.offer("first").unwrap();
        let second = data.offer("second").unwrap();
        assert_ne!(first.id, second.id);
        let mut second_client = Channel::connect(data.address(), &second.key).unwrap();
        let mut first_client = Channel::connect(data.address(), &first.key).unwrap();
        second_client.bytes(b"second output").unwrap();
        first_client.bytes(b"first output").unwrap();
        for (opening, expected) in [
            (first, &b"first output"[..]),
            (second, &b"second output"[..]),
        ] {
            let mut channel = opening.channel.recv_timeout(DATA_TIMEOUT).unwrap();
            let packet = channel.recv().unwrap();
            assert!(matches!(packet, Some(Packet::Bytes(bytes)) if bytes == expected));
        }
        let pending = data.offer("third").unwrap();
        data.stop();
        assert!(pending.channel.recv_timeout(DATA_TIMEOUT).is_err());
        assert!(data.offer("after shutdown").is_err());
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_plugin_connects_its_channel_while_other_connections_stay_silent() {
        let data = Data::listen().unwrap();
        let opening = data.offer("drawn").unwrap();
        let silent: Vec<_> = (0..100)
            .map(|_| TcpStream::connect(data.address()).unwrap())
            .collect();
        let mut client = Channel::connect(data.address(), &opening.key).unwrap();
        client.bytes(b"a drawing").unwrap();
        let mut channel = opening.channel.recv_timeout(DATA_TIMEOUT).unwrap();
        let packet = channel.recv().unwrap();
        assert!(matches!(packet, Some(Packet::Bytes(bytes)) if bytes == b"a drawing"));
        drop(silent);
    }
}
