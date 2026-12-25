use std::sync::Arc;

use paneflow_api::methods::events::SURFACE_EVENT;
use paneflow_api::methods::selection::{
    INLINE_SELECTION_BYTES, PointerNews, PrivateEvent, SelectionCopied, UrlClicked,
};
use paneflow_config::schema::SessionId;
use paneflow_terminal_ghostty::{PointerOutcome, SelectedText};

use super::ControlShared;

pub(super) fn reader(client: &str) -> String {
    format!("selection:{client}")
}

impl ControlShared {
    pub(super) fn pointer_news(
        &self,
        client: &str,
        session: &SessionId,
        outcome: PointerOutcome,
    ) -> Option<PointerNews> {
        match outcome {
            PointerOutcome::LeftToTheProgram | PointerOutcome::Taken => None,
            PointerOutcome::Clicked(url) => Some(PointerNews::UrlClicked(UrlClicked { url })),
            PointerOutcome::Selected(SelectedText { text, bytes }) => {
                let (text, id) = match text {
                    Some(text) if text.len() > INLINE_SELECTION_BYTES => {
                        let content = Arc::from(text);
                        let id = self.kept_outputs.keep(&reader(client), session, content);
                        (None, Some(id))
                    }
                    text => (text, None),
                };
                Some(PointerNews::SelectionCopied(SelectionCopied {
                    text,
                    id,
                    bytes,
                }))
            }
        }
    }

    pub(super) fn tell_the_client(
        &self,
        client: &str,
        address: (u64, u64),
        session: &SessionId,
        news: &PointerNews,
    ) {
        let event = PrivateEvent::new(
            crate::manifest::now_ms(),
            address,
            session.to_string(),
            news,
        );
        self.hub
            .publish(client, SURFACE_EVENT, serde_json::json!(event));
    }
}
