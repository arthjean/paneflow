use gpui::{Context, Focusable, Global, WeakEntity, Window};
use paneflow_terminal_ghostty::InitialSelection;

use super::TerminalView;

const NATIVE_SEARCH_RETRY_MS: u64 = 80;

#[derive(Default)]
struct FindSession {
    text: String,
    shown_in: Option<WeakEntity<TerminalView>>,
}

impl Global for FindSession {}

impl TerminalView {
    pub(super) fn clear_scroll_history(&mut self, cx: &mut Context<Self>) {
        self.stop_scroll_motion();
        self.terminal.session_backend().clear_history();
        cx.notify();
    }

    pub(super) fn reset_terminal(&mut self, cx: &mut Context<Self>) {
        self.stop_scroll_motion();
        self.terminal.session_backend().reset_terminal();
        cx.notify();
    }

    pub(crate) fn font_zoom_step(&mut self, delta: f32, cx: &mut Context<Self>) {
        let current = self
            .terminal
            .font_size_override
            .unwrap_or_else(crate::terminal::element::global_font_size);
        let next = (current + delta).clamp(
            crate::terminal::element::MIN_FONT_SIZE,
            crate::terminal::element::MAX_FONT_SIZE,
        );
        if next == current && self.terminal.font_size_override.is_some() {
            return;
        }
        if next == current && self.terminal.font_size_override.is_none() {
            return;
        }
        self.terminal.font_size_override = Some(next);
        cx.emit(super::TerminalEvent::FontZoomChanged);
        cx.notify();
    }

    pub(crate) fn font_zoom_reset(&mut self, cx: &mut Context<Self>) {
        if self.terminal.font_size_override.take().is_some() {
            cx.emit(super::TerminalEvent::FontZoomChanged);
            cx.notify();
        }
    }

    pub(super) fn request_fleet_search(&mut self, cx: &mut Context<Self>) {
        if !self.search_active || self.search_query.trim().is_empty() {
            return;
        }
        cx.emit(super::TerminalEvent::FleetSearchRequested {
            query: self.search_query.clone(),
        });
    }

    pub fn arm_search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.show_search(cx);
        self.take_search_text(query.to_owned(), cx);
        self.search_input
            .update(cx, |input, cx| input.set_value(query.to_owned(), cx));
    }

    pub(super) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_search(cx);
        self.search_input
            .update(cx, |input, cx| input.select_all_text(cx));
        self.focus_search_field(window, cx);
    }

    pub(super) fn focus_search_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_active {
            return;
        }
        let field = self.search_input.read(cx).focus_handle(cx);
        field.focus(window, cx);
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_search(cx);
        cx.default_global::<FindSession>().shown_in = None;
        self.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn follow_search(&mut self, cx: &mut Context<Self>) {
        let open = cx
            .try_global::<FindSession>()
            .is_some_and(|session| session.shown_in.is_some());
        if open {
            self.show_search(cx);
        }
    }

    fn show_search(&mut self, cx: &mut Context<Self>) {
        if self.search_active {
            return;
        }
        let here = cx.entity().downgrade();
        let session = cx.default_global::<FindSession>();
        let text = session.text.clone();
        let previous = session.shown_in.replace(here.clone());
        if let Some(previous) = previous
            .filter(|previous| *previous != here)
            .and_then(|previous| previous.upgrade())
        {
            previous.update(cx, |view, cx| view.hide_search(cx));
        }
        self.search_active = true;
        self.search_query = text.clone();
        self.search_input.update(cx, |input, cx| {
            input.set_value(text, cx);
            input.settle_caret_trail();
        });
        self.start_search(InitialSelection::Unselected, cx);
    }

    fn hide_search(&mut self, cx: &mut Context<Self>) {
        self.search_active = false;
        self.search_query.clear();
        self.start_search(InitialSelection::Unselected, cx);
    }

    pub(super) fn on_search_input_changed(&mut self, cx: &mut Context<Self>) {
        if !self.search_active {
            return;
        }
        let mut text = self.search_input.read(cx).value();
        let mut end = text.len().min(crate::search::MAX_QUERY_LEN);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        if text != self.search_query {
            self.take_search_text(text, cx);
        }
    }

    fn take_search_text(&mut self, text: String, cx: &mut Context<Self>) {
        cx.default_global::<FindSession>().text.clone_from(&text);
        self.search_query = text;
        self.start_search(InitialSelection::Newest, cx);
    }

    fn start_search(&mut self, selection: InitialSelection, cx: &mut Context<Self>) {
        self.search_error = None;
        self.search_native_snapshot = None;
        self.search_native_navigation_in_flight = None;
        self.search_native_navigation_queue.clear();
        self.queue_native_search(self.search_query.clone(), selection, cx);
        cx.notify();
    }

    pub(super) fn search_newer(&mut self, cx: &mut Context<Self>) {
        self.navigate_native_search(false, cx);
    }

    pub(super) fn search_older(&mut self, cx: &mut Context<Self>) {
        self.navigate_native_search(true, cx);
    }

    pub(super) fn sync_search_with_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some((query, selection)) = self.search_native_pending.take() {
            self.queue_native_search(query, selection, cx);
        }
        if !self.search_active || self.search_query.is_empty() {
            return;
        }
        let state = self.terminal.session_backend().native_search_state();
        if state.query != self.search_query || self.search_native_pending.is_some() {
            return;
        }
        if self
            .search_native_snapshot
            .as_ref()
            .is_some_and(|previous| std::sync::Arc::ptr_eq(previous, &state))
        {
            return;
        }
        self.search_error.clone_from(&state.error);
        if self.search_native_navigation_in_flight == Some(state.navigation_generation) {
            self.search_native_navigation_in_flight = None;
        }
        let moved_to = state.selected_match.as_ref().filter(|selected| {
            self.search_native_snapshot
                .as_ref()
                .is_none_or(|previous| previous.selected_match.as_ref() != Some(*selected))
        });
        if let Some(selected) = moved_to
            && self.stop_scroll_motion()
        {
            self.terminal.session_backend().reveal_match(selected);
            self.terminal.dirty = true;
        }
        self.search_native_snapshot = Some(state);
    }

    fn queue_native_search(
        &mut self,
        query: String,
        selection: InitialSelection,
        cx: &mut Context<Self>,
    ) {
        if self
            .terminal
            .session_backend()
            .set_native_search(query.clone(), selection)
        {
            self.search_native_pending = None;
            return;
        }
        self.search_native_pending = Some((query, selection));
        self.schedule_native_search_retry(cx);
    }

    fn schedule_native_search_retry(&mut self, cx: &mut Context<Self>) {
        if self.search_native_retry_scheduled {
            return;
        }
        self.search_native_retry_scheduled = true;
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                smol::Timer::after(std::time::Duration::from_millis(NATIVE_SEARCH_RETRY_MS)).await;
                let _ = this.update(cx, |view, cx| {
                    view.search_native_retry_scheduled = false;
                    cx.notify();
                });
            },
        )
        .detach();
    }

    fn navigate_native_search(&mut self, previous: bool, cx: &mut Context<Self>) {
        if self.search_match_count() == 0 {
            return;
        }
        self.search_native_navigation_queue.push_back(previous);
        self.dispatch_native_search_navigation(cx);
        cx.notify();
    }

    pub(super) fn search_match_count(&self) -> usize {
        self.search_native_snapshot
            .as_ref()
            .map_or(0, |state| state.total_matches)
    }

    pub(super) fn search_position(&self) -> usize {
        self.search_native_snapshot.as_ref().map_or(0, |state| {
            state
                .selected
                .map_or(1, |index| state.total_matches.saturating_sub(index))
                .min(state.total_matches)
        })
    }

    pub(super) fn dispatch_native_search_navigation(&mut self, cx: &mut Context<Self>) {
        if self.search_native_navigation_in_flight.is_some() {
            return;
        }
        let Some(&previous) = self.search_native_navigation_queue.front() else {
            return;
        };
        let generation = self.search_native_navigation_generation.wrapping_add(1);
        if self
            .terminal
            .session_backend()
            .select_native_search(previous, generation)
        {
            self.stop_scroll_motion();
            self.search_native_navigation_queue.pop_front();
            self.search_native_navigation_generation = generation;
            self.search_native_navigation_in_flight = Some(generation);
        } else {
            self.schedule_native_search_retry(cx);
        }
    }
}
