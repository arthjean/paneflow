use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use paneflow_layout::SurfaceId;
use paneflow_wire::bytes::{EndCode, StreamLink};

use super::live::{Running, Stage};
use super::{SurfaceStream, Surfaces};
use crate::server::Worker;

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

    fn add(&self, link: StreamLink) -> bool {
        let mut open = self.open();
        if let Some(code) = open.closed {
            link.end(code);
            return false;
        }
        open.links.retain(|link| !link.is_finished());
        open.links.push(link);
        true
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
    pub(super) fn remote_streams(&self) -> MutexGuard<'_, HashMap<u64, OpenStreams>> {
        self.remote_streams
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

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
        if !running.streams.add(link.clone()) {
            return;
        }
        launch_stream(link, stream, serving, move |stream| {
            running.surface.stream(stream)
        });
    }

    pub(crate) fn serve_remote_stream(
        &self,
        worker: &Worker,
        surface: u64,
        link: StreamLink,
        stream: SurfaceStream,
        run: impl FnOnce(SurfaceStream) + Send + 'static,
    ) {
        let Some(serving) = Serving::take(&self.streaming) else {
            return stream.bytes.end(EndCode::ResourceExhausted);
        };
        let streams = {
            let mut active = self.remote_streams();
            let state = worker.layout.current_state();
            if !state.surface(SurfaceId(surface)).is_some_and(|target| {
                target.definition.host.is_some() && !target.definition.is_terminal()
            }) {
                return stream.bytes.end(EndCode::SurfaceClosed);
            }
            active.entry(surface).or_default().clone()
        };
        if !streams.add(link.clone()) {
            return;
        }
        launch_stream(link, stream, serving, run);
    }
}

fn launch_stream(
    link: StreamLink,
    stream: SurfaceStream,
    serving: Serving,
    run: impl FnOnce(SurfaceStream) + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("paneflow-serve-stream".into())
        .spawn(move || {
            let _serving = serving;
            run(stream);
        });
    if let Err(error) = spawned {
        log::warn!("paneflow-serve: a data stream cannot run: {error}");
        link.end(EndCode::ResourceExhausted);
    }
}
