use std::io::{self, Cursor};
use std::time::{Duration, Instant};

use tungstenite::Bytes;
use tungstenite::protocol::frame::coding::{Control, Data, OpCode};
use tungstenite::protocol::frame::{Frame, FrameHeader};

use crate::transport::{Peer, RecvHalf, SendHalf, is_timeout};

const MAX_CONTROL_PAYLOAD: usize = 125;
const RECV_CHUNK: usize = 64 * 1024;

#[derive(Debug)]
pub enum WsError {
    Io(io::Error),
    Truncated,
    TooLarge { size: usize, limit: usize },
    InvalidUtf8,
    Protocol(String),
}

impl std::fmt::Display for WsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "transport failed: {error}"),
            Self::Truncated => formatter.write_str("the peer closed the connection inside a frame"),
            Self::TooLarge { size, limit } => {
                write!(
                    formatter,
                    "a message of {size} bytes passes the {limit} byte limit"
                )
            }
            Self::InvalidUtf8 => formatter.write_str("a text message is not valid UTF-8"),
            Self::Protocol(reason) => write!(formatter, "WebSocket protocol error: {reason}"),
        }
    }
}

impl std::error::Error for WsError {}

pub enum FrameRead {
    Frame(Frame),
    Idle,
    Eof,
}

pub struct FrameReader {
    recv: RecvHalf,
    buffer: Vec<u8>,
    received: u64,
    masked_peer: bool,
}

fn unmask(payload: &mut [u8], mask: [u8; 4]) {
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[index % 4];
    }
}

impl FrameReader {
    pub fn new(recv: RecvHalf, masked_peer: bool) -> Self {
        Self {
            recv,
            buffer: Vec::new(),
            received: 0,
            masked_peer,
        }
    }

    pub fn peer(&self) -> Peer {
        self.recv.peer()
    }

    fn parse(&mut self, max_payload: usize) -> Result<Option<Frame>, WsError> {
        let mut cursor = Cursor::new(&self.buffer[..]);
        let parsed = FrameHeader::parse(&mut cursor)
            .map_err(|error| WsError::Protocol(error.to_string()))?;
        let Some((mut header, length)) = parsed else {
            return Ok(None);
        };
        let header_len = cursor.position() as usize;
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        if header.rsv1 || header.rsv2 || header.rsv3 {
            return Err(WsError::Protocol("a reserved bit is set".into()));
        }
        match header.opcode {
            OpCode::Data(Data::Reserved(code)) | OpCode::Control(Control::Reserved(code)) => {
                return Err(WsError::Protocol(format!("reserved opcode {code}")));
            }
            OpCode::Control(_) if length > MAX_CONTROL_PAYLOAD || !header.is_final => {
                return Err(WsError::Protocol(
                    "a control frame is fragmented or longer than 125 bytes".into(),
                ));
            }
            OpCode::Control(_) => {}
            OpCode::Data(_) if length > max_payload => {
                return Err(WsError::TooLarge {
                    size: length,
                    limit: max_payload,
                });
            }
            OpCode::Data(_) => {}
        }
        if header.mask.is_some() != self.masked_peer {
            return Err(WsError::Protocol(if self.masked_peer {
                "a client frame is not masked".into()
            } else {
                "a server frame is masked".into()
            }));
        }
        let total = header_len.saturating_add(length);
        if self.buffer.len() < total {
            return Ok(None);
        }
        let mut payload: Vec<u8> = self.buffer[header_len..total].to_vec();
        self.buffer.drain(..total);
        if let Some(mask) = header.mask.take() {
            unmask(&mut payload, mask);
        }
        Ok(Some(Frame::from_payload(header, Bytes::from(payload))))
    }

    pub fn discard(&mut self, deadline: Instant, max_bytes: usize) {
        self.buffer.clear();
        self.recv.discard(deadline, max_bytes);
    }

    pub fn read(&mut self, max_payload: usize, deadline: Instant) -> Result<FrameRead, WsError> {
        let mut scratch = vec![0u8; RECV_CHUNK];
        loop {
            if let Some(frame) = self.parse(max_payload)? {
                return Ok(FrameRead::Frame(frame));
            }
            match self.recv.recv(&mut scratch, deadline) {
                Ok(0) if self.buffer.is_empty() => return Ok(FrameRead::Eof),
                Ok(0) => return Err(WsError::Truncated),
                Ok(read) => {
                    self.received += read as u64;
                    self.buffer.extend_from_slice(&scratch[..read]);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if is_timeout(&error) => return Ok(FrameRead::Idle),
                Err(error) => return Err(WsError::Io(error)),
            }
        }
    }
}

pub struct FrameWriter {
    send: SendHalf,
    masks: bool,
}

fn random_mask() -> [u8; 4] {
    let mut mask = [0u8; 4];
    if getrandom::fill(&mut mask).is_err() {
        mask = [0x5a, 0xa5, 0x3c, 0xc3];
    }
    mask
}

impl FrameWriter {
    pub fn new(send: SendHalf, masks: bool) -> Self {
        Self { send, masks }
    }

    pub fn peer(&self) -> Peer {
        self.send.peer()
    }

    pub(crate) fn keep_reader_after_failed_send(&mut self) {
        self.send.keep_reader_after_failed_send();
    }

    pub fn write(&mut self, mut frame: Frame, timeout: Duration) -> io::Result<()> {
        if self.masks {
            frame.header_mut().mask = Some(random_mask());
        }
        let mut bytes = Vec::with_capacity(frame.len());
        frame
            .format(&mut bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        self.send.send_all(&bytes, timeout)
    }

    pub fn write_raw(&mut self, bytes: &[u8], timeout: Duration) -> io::Result<()> {
        self.send.send_all(bytes, timeout)
    }
}

pub fn frame(opcode: OpCode, is_final: bool, payload: impl Into<Bytes>) -> Frame {
    Frame::from_payload(
        FrameHeader {
            is_final,
            opcode,
            ..FrameHeader::default()
        },
        payload.into(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<(u16, String)>),
}

pub enum MessageRead {
    Message(Message),
    Idle,
    Eof,
}

enum Partial {
    Text(Vec<u8>),
    Binary(Vec<u8>),
}

pub struct MessageReader {
    frames: FrameReader,
    partial: Option<Partial>,
}

fn close_message(payload: &[u8]) -> Result<Message, WsError> {
    match payload.len() {
        0 => Ok(Message::Close(None)),
        1 => Err(WsError::Protocol("a close frame carries one byte".into())),
        _ => {
            let code = u16::from_be_bytes([payload[0], payload[1]]);
            let reason = std::str::from_utf8(&payload[2..]).map_err(|_| WsError::InvalidUtf8)?;
            Ok(Message::Close(Some((code, reason.to_string()))))
        }
    }
}

impl MessageReader {
    pub fn new(frames: FrameReader) -> Self {
        Self {
            frames,
            partial: None,
        }
    }

    pub fn peer(&self) -> Peer {
        self.frames.peer()
    }

    pub(crate) fn received_bytes(&self) -> u64 {
        self.frames.received
    }

    pub fn discard(&mut self, deadline: Instant, max_bytes: usize) {
        self.partial = None;
        self.frames.discard(deadline, max_bytes);
    }

    pub fn read(&mut self, max_message: usize, deadline: Instant) -> Result<MessageRead, WsError> {
        loop {
            let held = match &self.partial {
                Some(Partial::Text(bytes) | Partial::Binary(bytes)) => bytes.len(),
                None => 0,
            };
            let frame = match self.frames.read(max_message.saturating_sub(held), deadline) {
                Ok(FrameRead::Frame(frame)) => frame,
                Ok(FrameRead::Idle) => return Ok(MessageRead::Idle),
                Ok(FrameRead::Eof) if self.partial.is_some() => return Err(WsError::Truncated),
                Ok(FrameRead::Eof) => return Ok(MessageRead::Eof),
                Err(WsError::TooLarge { size, .. }) => {
                    return Err(WsError::TooLarge {
                        size: size.saturating_add(held),
                        limit: max_message,
                    });
                }
                Err(error) => return Err(error),
            };
            let is_final = frame.header().is_final;
            let opcode = frame.header().opcode;
            let payload = frame.into_payload().to_vec();
            let complete = match (opcode, self.partial.take()) {
                (OpCode::Control(Control::Ping), partial) => {
                    self.partial = partial;
                    return Ok(MessageRead::Message(Message::Ping(payload)));
                }
                (OpCode::Control(Control::Pong), partial) => {
                    self.partial = partial;
                    return Ok(MessageRead::Message(Message::Pong(payload)));
                }
                (OpCode::Control(Control::Close), _) => {
                    return close_message(&payload).map(MessageRead::Message);
                }
                (OpCode::Data(Data::Text), None) => Partial::Text(payload),
                (OpCode::Data(Data::Binary), None) => Partial::Binary(payload),
                (OpCode::Data(Data::Continue), Some(Partial::Text(mut held))) => {
                    held.extend_from_slice(&payload);
                    Partial::Text(held)
                }
                (OpCode::Data(Data::Continue), Some(Partial::Binary(mut held))) => {
                    held.extend_from_slice(&payload);
                    Partial::Binary(held)
                }
                (OpCode::Data(Data::Continue), None) => {
                    return Err(WsError::Protocol(
                        "a continuation frame starts no message".into(),
                    ));
                }
                (OpCode::Data(_), Some(_)) => {
                    return Err(WsError::Protocol(
                        "a new message starts inside a fragmented one".into(),
                    ));
                }
                (OpCode::Data(Data::Reserved(_)) | OpCode::Control(Control::Reserved(_)), _) => {
                    return Err(WsError::Protocol("reserved opcode".into()));
                }
            };
            if !is_final {
                self.partial = Some(complete);
                continue;
            }
            return match complete {
                Partial::Text(bytes) => String::from_utf8(bytes)
                    .map(|text| MessageRead::Message(Message::Text(text)))
                    .map_err(|_| WsError::InvalidUtf8),
                Partial::Binary(bytes) => Ok(MessageRead::Message(Message::Binary(bytes))),
            };
        }
    }
}

pub struct MessageWriter {
    frames: FrameWriter,
}

impl MessageWriter {
    pub fn new(frames: FrameWriter) -> Self {
        Self { frames }
    }

    pub fn peer(&self) -> Peer {
        self.frames.peer()
    }

    pub fn frames(&mut self) -> &mut FrameWriter {
        &mut self.frames
    }

    pub fn text(&mut self, text: &str, timeout: Duration) -> io::Result<()> {
        self.frames.write(
            frame(OpCode::Data(Data::Text), true, text.as_bytes().to_vec()),
            timeout,
        )
    }

    pub fn binary(&mut self, bytes: &[u8], timeout: Duration) -> io::Result<()> {
        self.frames.write(
            frame(OpCode::Data(Data::Binary), true, bytes.to_vec()),
            timeout,
        )
    }

    pub fn ping(&mut self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        self.frames.write(
            frame(OpCode::Control(Control::Ping), true, payload.to_vec()),
            timeout,
        )
    }

    pub fn pong(&mut self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        self.frames.write(
            frame(OpCode::Control(Control::Pong), true, payload.to_vec()),
            timeout,
        )
    }

    pub fn close(&mut self, code: u16, reason: &str, timeout: Duration) -> io::Result<()> {
        let mut payload = code.to_be_bytes().to_vec();
        let mut end = reason.len().min(MAX_CONTROL_PAYLOAD - 2);
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        payload.extend_from_slice(&reason.as_bytes()[..end]);
        self.frames.write(
            frame(OpCode::Control(Control::Close), true, payload),
            timeout,
        )
    }
}
