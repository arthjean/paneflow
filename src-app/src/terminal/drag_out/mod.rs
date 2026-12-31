#[cfg(windows)]
mod copy;
mod offer;
#[cfg(windows)]
pub(super) mod windows;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use gpui::{Context, ExternalDragPayload, FileDragPaths};

use super::file_drop::{DragOrigin, SurfaceFileDrag};
use super::{TerminalEvent, TerminalView};
use offer::Announced;
pub(super) use offer::Offer;

const NOT_READY: &str = "Paneflow is still reading this item. Drag it again in a moment.";
const ONLY_FROM_HERE: &str = "On this system, you can drag out only the files of this computer. Open the file to copy it here.";

static OUTSIDE: Mutex<Option<Arc<Offer>>> = Mutex::new(None);

fn leaves_with(offer: Option<Arc<Offer>>) {
    *OUTSIDE.lock().unwrap_or_else(PoisonError::into_inner) = offer;
}

#[cfg(all(test, windows))]
pub(super) fn what_is_outside() -> Option<Arc<Offer>> {
    OUTSIDE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(super) fn origin_of(paths: &[PathBuf]) -> Option<DragOrigin> {
    let offer = OUTSIDE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()?;
    let [dropped] = paths else {
        return None;
    };
    match offer.announced() {
        Announced::Item { path, .. } if Path::new(dropped) == path => Some(offer.origin.clone()),
        _ => None,
    }
}

impl SurfaceFileDrag {
    pub(super) fn prepare(&self) {
        if !cfg!(windows) {
            self.ask();
        }
    }

    pub(super) fn ask(&self) {
        let offer = self.0.borrow().clone().map(Offer::new);
        if let Some(offer) = &offer {
            let asking = Arc::clone(offer);
            std::thread::spawn(move || {
                let _ = asking.offered();
            });
        }
        *self.1.borrow_mut() = offer;
    }

    pub(super) fn payload(&self) -> Result<Option<ExternalDragPayload>, String> {
        let Some(offer) = self.1.borrow().clone() else {
            return Ok(None);
        };
        match offer.announced() {
            Announced::NotYet => Err(NOT_READY.to_owned()),
            Announced::Nothing => Ok(None),
            Announced::Refused(reason) => Err(reason),
            Announced::Item { is_here: false, .. } => Err(ONLY_FROM_HERE.to_owned()),
            Announced::Item {
                path, is_a_folder, ..
            } => {
                leaves_with(Some(offer));
                Ok(Some(ExternalDragPayload::Files(FileDragPaths::new([(
                    path,
                    is_a_folder,
                )]))))
            }
        }
    }
}

impl TerminalView {
    pub(super) fn say_it_was_not_dragged(&self, reason: &str, cx: &mut Context<Self>) {
        cx.emit(TerminalEvent::Notice(format!("Couldn't drag: {reason}")));
    }

    #[cfg(windows)]
    pub(super) fn drag_out_of_the_window(
        &mut self,
        event: &gpui::DragMoveEvent<SurfaceFileDrag>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let position = event.event.position;
        let inside = gpui::Bounds::new(gpui::Point::default(), window.viewport_size());
        if inside.contains(&position) && !windows::is_covered(window) {
            return;
        }
        let Some(origin) = event.drag(cx).0.borrow_mut().take() else {
            return;
        };
        cx.stop_active_drag(window);
        let offer = Offer::new(origin);
        leaves_with(Some(Arc::clone(&offer)));
        let (tell, told) = futures::channel::oneshot::channel();
        windows::start(offer, move |ended| {
            leaves_with(None);
            let _ = tell.send(ended);
        });
        cx.spawn(async move |view, cx| {
            if let Ok(Err(reason)) = told.await {
                let _ = view.update(cx, |view, cx| view.say_it_was_not_dragged(&reason, cx));
            }
        })
        .detach();
    }
}
