use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use paneflow_wire::bytes::{EndCode, StreamLink};

use super::live::{Running, Stage};
use super::{SurfaceStream, Surfaces};

const STREAMS_AT_ONCE: usize = 512;

#[derive(Default)]
struct Open {
    closed: Option<EndCode>,
    links: Vec<StreamLink>,
}

#[derive(Clone, Default)]
pub(super) struct OpenStreams(Arc<Mutex<Open>>);

impl OpenStreams {
    fn open(&self) -> MutexGuard<'_, Open> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, link: StreamLink) {
        let mut open = self.open();
        if let Some(code) = open.closed {
            link.end(code);
            return;
        }
        open.links.retain(|link| !link.is_finished());
        open.links.push(link);
    }

    pub(super) fn close(&self, code: EndCode) {
        let mut open = self.open();
        open.closed.get_or_insert(code);
        for link in open.links.drain(..) {
            link.end(code);
        }
    }
}

struct Serving(Arc<AtomicUsize>);

impl Serving {
    fn take(serving: &Arc<AtomicUsize>) -> Option<Self> {
        serving
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < STREAMS_AT_ONCE).then_some(count + 1)
            })
            .ok()
            .map(|_| Self(Arc::clone(serving)))
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Surfaces {
    pub(crate) fn serve_stream(&self, surface: u64, link: StreamLink, stream: SurfaceStream) {
        let running = match self.live().get(&surface).map(|instance| &instance.stage) {
            Some(Stage::Running(running)) => Running::clone(running),
            Some(Stage::Starting) => return stream.bytes.end(EndCode::ReconnectRequired),
            Some(Stage::Unavailable(_)) => return stream.bytes.end(EndCode::ReconnectRequired),
            Some(Stage::Ended) | None => return stream.bytes.end(EndCode::SurfaceClosed),
        };
        let Some(serving) = Serving::take(&self.streaming) else {
            return stream.bytes.end(EndCode::ResourceExhausted);
        };
        running.streams.add(link.clone());
        let spawned = std::thread::Builder::new()
            .name("paneflow-serve-stream".into())
            .spawn(move || {
                let _serving = serving;
                running.surface.stream(stream);
            });
        if let Err(error) = spawned {
            log::warn!("paneflow-serve: a data stream cannot run: {error}");
            link.end(EndCode::ResourceExhausted);
        }
    }
}
