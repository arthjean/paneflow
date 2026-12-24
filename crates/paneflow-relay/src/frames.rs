use crate::budget::{Budget, Share};
use bytes::Bytes;
use futures_util::{Sink, Stream};
use iroh_relay::protos::common::FrameType;
use iroh_relay::protos::streams::StreamError;
use iroh_relay::{ExportKeyingMaterial, MAX_PACKET_SIZE};
use n0_error::{AnyError, anyerr};
use paneflow_relay_protocol::Identity;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_websockets::{Limits, Message, Payload, ServerBuilder, WebSocketStream};

const DATAGRAM: u8 = FrameType::ClientToRelayDatagram as u8;
const DATAGRAMS: u8 = FrameType::ClientToRelayDatagramBatch as u8;
const TO_CLIENT: [u8; 2] = [
    FrameType::RelayToClientDatagram as u8,
    FrameType::RelayToClientDatagramBatch as u8,
];
const PING: u8 = FrameType::Ping as u8;
const PONG: u8 = FrameType::Pong as u8;

pub(crate) struct Frames<S> {
    socket: WebSocketStream<S>,
    passage: Option<Passage>,
    sending: Vec<[Share; 2]>,
    gives_way: bool,
}

pub(crate) struct Passage {
    pub(crate) only_reaches: Option<Identity>,
    pub(crate) budget: Arc<Budget>,
}

enum Fate {
    Passes(Bytes),
    Dropped,
    Refused,
}

impl Passage {
    fn fate(&self, frame: &[u8]) -> Fate {
        match frame {
            [DATAGRAM | DATAGRAMS, rest @ ..] => {
                let Some(receiver) = rest.first_chunk::<32>() else {
                    return Fate::Refused;
                };
                let is_reached = self
                    .only_reaches
                    .is_none_or(|server| server.as_bytes() == receiver);
                is_reached
                    .then(|| self.budget.hold(receiver, frame))
                    .flatten()
                    .map_or(Fate::Dropped, Fate::Passes)
            }
            [PING | PONG, payload @ ..] if payload.len() == 8 => {
                Fate::Passes(Bytes::copy_from_slice(frame))
            }
            _ => Fate::Refused,
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Frames<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self {
            socket: ServerBuilder::new()
                .limits(Limits::default().max_payload_len(Some(MAX_PACKET_SIZE)))
                .serve(stream),
            passage: None,
            sending: Vec::new(),
            gives_way: false,
        }
    }

    pub(crate) fn seat(&mut self, passage: Passage) {
        self.passage = Some(passage);
    }

    pub(crate) fn get_ref(&self) -> &S {
        self.socket.get_ref()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Stream for Frames<S> {
    type Item = Result<Bytes, StreamError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if std::mem::take(&mut self.gives_way) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        loop {
            let message = match ready!(Pin::new(&mut self.socket).poll_next(cx)) {
                Some(Ok(message)) if message.is_close() => return Poll::Ready(None),
                Some(Ok(message)) if message.is_binary() => message,
                Some(Ok(_)) => {
                    return Poll::Ready(Some(Err(anyerr!("only binary messages are accepted"))));
                }
                Some(Err(error)) => return Poll::Ready(Some(Err(AnyError::from_std(error)))),
                None => return Poll::Ready(None),
            };
            let frame = Bytes::from(message.into_payload());
            let fate = match &self.passage {
                Some(passage) => passage.fate(&frame),
                None => Fate::Passes(frame),
            };
            match fate {
                Fate::Passes(frame) => {
                    self.gives_way = true;
                    return Poll::Ready(Some(Ok(frame)));
                }
                Fate::Dropped => {}
                Fate::Refused => {
                    return Poll::Ready(Some(Err(anyerr!("not a frame a client sends"))));
                }
            }
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Sink<Bytes> for Frames<S> {
    type Error = StreamError;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), StreamError>> {
        Pin::new(&mut self.socket)
            .poll_ready(cx)
            .map_err(AnyError::from_std)
    }

    fn start_send(mut self: Pin<&mut Self>, frame: Bytes) -> Result<(), StreamError> {
        let is_datagram = frame.first().is_some_and(|kind| TO_CLIENT.contains(kind));
        if let Some(passage) = self.passage.as_ref().filter(|_| is_datagram) {
            let Some(shares) = passage.budget.send(&frame) else {
                return Ok(());
            };
            self.sending.push(shares);
        }
        Pin::new(&mut self.socket)
            .start_send(Message::binary(Payload::from(frame)))
            .map_err(AnyError::from_std)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), StreamError>> {
        ready!(Pin::new(&mut self.socket).poll_flush(cx)).map_err(AnyError::from_std)?;
        self.sending.clear();
        Poll::Ready(Ok(()))
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), StreamError>> {
        Pin::new(&mut self.socket)
            .poll_close(cx)
            .map_err(AnyError::from_std)
    }
}

impl<S: ExportKeyingMaterial + AsyncRead + AsyncWrite + Unpin> ExportKeyingMaterial for Frames<S> {
    fn export_keying_material<T: AsMut<[u8]>>(
        &self,
        output: T,
        label: &[u8],
        context: Option<&[u8]>,
    ) -> Option<T> {
        self.socket
            .get_ref()
            .export_keying_material(output, label, context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::TotalBudget;
    use futures_util::{SinkExt, StreamExt};
    use tokio_websockets::ClientBuilder;

    fn passage() -> Passage {
        let budget = Budget::new(TotalBudget::new());
        budget.open(Identity::new([7; 32]), true);
        budget.open(Identity::new([8; 32]), false);
        Passage {
            only_reaches: Some(Identity::new([7; 32])),
            budget,
        }
    }

    #[test]
    fn a_device_reaches_its_server_and_nobody_else() {
        let passage = passage();
        let fate = |frame: &[u8]| passage.fate(frame);
        let datagram = |kind: &[u8], to: [u8; 32]| [kind, &to, &[0, 1, 2]].concat();
        for kind in [DATAGRAM, DATAGRAMS] {
            assert!(matches!(fate(&datagram(&[kind], [7; 32])), Fate::Passes(_)));
            assert!(matches!(fate(&datagram(&[kind], [8; 32])), Fate::Dropped));
            assert!(matches!(fate(&[kind, 7, 7]), Fate::Refused));
        }
        for disguised in [
            datagram(&[0x40, DATAGRAM], [8; 32]),
            vec![0x40, PING, 0, 0, 0, 0, 0, 0, 0, 0],
            vec![PING, 0],
            vec![],
        ] {
            assert!(matches!(fate(&disguised), Fate::Refused));
        }
    }

    #[tokio::test]
    async fn a_client_that_does_not_read_holds_its_space_to_a_limit() {
        let budget = Budget::new(TotalBudget::new());
        let datagram = || Bytes::from([&TO_CLIENT[..1], &[1; 60 * 1024]].concat());
        let mut stalled = Vec::new();
        for _ in 0..600 {
            let (near, far) = tokio::io::duplex(1024);
            let mut frames = Frames::new(near);
            frames.seat(Passage {
                only_reaches: None,
                budget: budget.clone(),
            });
            let sent = futures_util::FutureExt::now_or_never(frames.send(datagram()));
            stalled.push((sent.is_none(), frames, far));
        }
        let writing = stalled.iter().filter(|(is_writing, ..)| *is_writing);
        assert!((100..500).contains(&writing.count()));
        assert!(budget.send(&datagram()).is_none());
        drop(stalled);

        let (near, far) = tokio::io::duplex(1024 * 1024);
        let mut frames = Frames::new(near);
        frames.seat(Passage {
            only_reaches: None,
            budget: budget.clone(),
        });
        frames.send(datagram()).await.unwrap();
        assert!(frames.sending.is_empty());
        drop(far);
    }

    #[tokio::test]
    async fn nonsense_ends_a_connection_and_a_large_message_is_never_held() {
        for (message, passes) in [
            (
                Message::binary(Payload::from(vec![PING, 0, 0, 0, 0, 0, 0, 0, 0])),
                true,
            ),
            (Message::binary(Payload::from(vec![DATAGRAM; 9])), false),
            (
                Message::binary(Payload::from(vec![0; MAX_PACKET_SIZE + 1])),
                false,
            ),
            (Message::text("hello"), false),
        ] {
            let (near, far) = tokio::io::duplex(1024 * 1024);
            let mut frames = Frames::new(near);
            frames.seat(passage());
            let mut device = ClientBuilder::new().take_over(far);
            device.send(message).await.unwrap();
            assert_eq!(frames.next().await.unwrap().is_ok(), passes);
        }
    }
}
