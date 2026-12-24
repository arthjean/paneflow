use crate::admission::{Admission, Permit};
use crate::certificate::Certificate;
use crate::report::turned_away;
use iroh_relay::quic::ALPN_QUIC_ADDR_DISC;
use noq::crypto::rustls::QuicServerConfig;
use noq::udp::RecvMeta;
use noq::{
    AsyncUdpSocket, Endpoint, EndpointConfig, Incoming, Runtime, ServerConfig, TokioRuntime,
    TransportConfig, UdpSender,
};
use noq_proto::DEFAULT_SUPPORTED_VERSIONS;
use std::io::{self, IoSliceMut};
use std::net::{SocketAddr, UdpSocket};
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

const SILENCE: Duration = Duration::from_secs(40);
const TIME_TO_BE_KNOWN: Duration = Duration::from_secs(10);
const LONG_HEADER: u8 = 0x80;
const WAITING: usize = 256;
const WAITING_BYTES: u64 = 8 * 1024;

pub(crate) fn bind(socket: UdpSocket, certificate: &Arc<Certificate>) -> io::Result<Endpoint> {
    let tls = certificate.tls(ALPN_QUIC_ADDR_DISC)?;
    let crypto = QuicServerConfig::try_from(tls).map_err(io::Error::other)?;
    let mut transport = TransportConfig::default();
    transport
        .max_concurrent_uni_streams(0_u8.into())
        .max_concurrent_bidi_streams(0_u8.into())
        .datagram_receive_buffer_size(None)
        .max_idle_timeout(Some(SILENCE.try_into().map_err(io::Error::other)?))
        .send_observed_address_reports(true);
    let mut config = ServerConfig::with_crypto(Arc::new(crypto));
    config
        .transport_config(Arc::new(transport))
        .migration(false)
        .max_incoming(WAITING)
        .incoming_buffer_size(WAITING_BYTES)
        .incoming_buffer_size_total(WAITING_BYTES * WAITING as u64);
    let socket = TokioRuntime.wrap_udp_socket(socket)?;
    Endpoint::new_with_abstract_socket(
        EndpointConfig::default(),
        Some(config),
        Box::new(KnownVersions(socket)),
        Arc::new(TokioRuntime),
    )
}

#[derive(Debug)]
struct KnownVersions(Box<dyn AsyncUdpSocket>);

fn is_answerable(packet: &[u8]) -> bool {
    match packet {
        [first, version @ ..] if first & LONG_HEADER != 0 => {
            version.first_chunk::<4>().is_some_and(|version| {
                DEFAULT_SUPPORTED_VERSIONS.contains(&u32::from_be_bytes(*version))
            })
        }
        _ => true,
    }
}

impl AsyncUdpSocket for KnownVersions {
    fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
        self.0.create_sender()
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        received: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let count = ready!(self.0.poll_recv(cx, buffers, received))?;
        for (buffer, meta) in buffers.iter().zip(received.iter_mut()).take(count) {
            let packets = buffer[..meta.len].chunks(meta.stride.max(1));
            if !packets.into_iter().all(is_answerable) {
                meta.len = 0;
            }
        }
        Poll::Ready(Ok(count))
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }

    fn max_receive_segments(&self) -> NonZeroUsize {
        self.0.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.0.may_fragment()
    }
}

pub(crate) async fn answer(endpoint: Endpoint, admission: Arc<Admission>) {
    while let Some(incoming) = endpoint.accept().await {
        if !incoming.remote_address_validated() {
            let _ = incoming.retry();
            continue;
        }
        match admission.admit(incoming.remote_address().ip(), Instant::now()) {
            Some(permit) => {
                let evicted = permit.evicted();
                tokio::spawn(evicted.run_until_cancelled_owned(tell_its_address(incoming, permit)));
            }
            None => {
                turned_away();
                incoming.refuse();
            }
        }
    }
}

async fn tell_its_address(incoming: Incoming, permit: Permit) {
    if let Ok(Ok(connection)) = tokio::time::timeout(TIME_TO_BE_KNOWN, incoming).await {
        connection.closed().await;
    }
    drop(permit);
}
