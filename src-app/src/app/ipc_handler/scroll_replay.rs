use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, PlatformInput};
use paneflow_api::methods::debug::{ScrollReplayParams, ScrollReplayed};

use super::registry::Call;
use super::{IpcReply, JsonRpcError};
use crate::PaneFlowApp;

const RETURN_TO_BOTTOM_SETTLE: Duration = Duration::from_millis(250);

impl PaneFlowApp {
    pub(super) fn debug_scroll_replay_reply(
        &mut self,
        call: Call<'_, ScrollReplayParams>,
        cx: &mut Context<Self>,
    ) -> IpcReply {
        let ready = |error: JsonRpcError| IpcReply::Ready(error.into_value());
        let ScrollReplayParams {
            surface_id,
            events,
            from_bottom,
            ..
        } = call.params;
        if let Err(message) = crate::scroll_probe::replay_bounds(&events) {
            return ready(JsonRpcError::invalid_params(message));
        }
        let Some(terminal) = self.terminal_for_surface(surface_id) else {
            return ready(JsonRpcError::invalid_params(format!(
                "surface {surface_id} not found; surface.list names the terminal surfaces"
            )));
        };
        if let Err(error) = self.authorize_surface_write(call.raw, surface_id, cx) {
            return ready(error);
        }
        let Some(window) = cx
            .windows()
            .into_iter()
            .find(|handle| handle.downcast::<PaneFlowApp>().is_some())
        else {
            return ready(JsonRpcError::internal("no Paneflow window is open"));
        };
        IpcReply::Async(cx.spawn(async move |_, cx: &mut gpui::AsyncApp| {
            if from_bottom.unwrap_or(false) {
                terminal.update(cx, |view, cx| view.return_to_live_bottom_for_replay(cx));
                cx.background_executor()
                    .timer(RETURN_TO_BOTTOM_SETTLE)
                    .await;
            }
            let Some(center) = terminal.read_with(cx, |view, _| view.scroll_replay_point()) else {
                return JsonRpcError::invalid_params(format!(
                    "surface {surface_id} has not been drawn; show it before replaying"
                ))
                .into_value();
            };
            let start = Instant::now();
            let mut dispatched = 0;
            for event in &events {
                let due = start + Duration::from_micros(event.t_us);
                let now = Instant::now();
                if due > now {
                    cx.background_executor().timer(due - now).await;
                }
                let input = crate::scroll_probe::replay_scroll_event(event, center);
                let delivered = cx.update_window(window, |_, window, cx| {
                    window.dispatch_event(PlatformInput::Scroll(input), cx);
                });
                if delivered.is_err() {
                    break;
                }
                dispatched += 1;
            }
            let replayed = ScrollReplayed {
                surface_id,
                dispatched,
                started_us: crate::scroll_probe::since_epoch_us(start),
                finished_us: crate::scroll_probe::since_epoch_us(Instant::now()),
            };
            serde_json::to_value(replayed).unwrap_or_else(|error| {
                JsonRpcError::internal(format!("the replay result did not serialize: {error}"))
                    .into_value()
            })
        }))
    }
}
