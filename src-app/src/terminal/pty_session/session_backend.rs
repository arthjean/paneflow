use super::*;

#[derive(Clone)]
pub(crate) struct TerminalSessionBackend {
    ghostty: GhosttySession,
}

pub(crate) struct TerminalBackendEvent(pub(super) GhosttyUiEvent);

impl TerminalBackendEvent {
    pub(crate) fn is_wakeup(&self) -> bool {
        self.0.is_wakeup()
    }
}

pub(crate) struct TerminalBackendEvents(pub(super) Option<UnboundedReceiver<GhosttyUiEvent>>);

impl futures::Stream for TerminalBackendEvents {
    type Item = TerminalBackendEvent;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let Some(receiver) = self.0.as_mut() else {
            return std::task::Poll::Pending;
        };
        match std::pin::Pin::new(receiver).poll_next(cx) {
            std::task::Poll::Ready(Some(event)) => {
                std::task::Poll::Ready(Some(TerminalBackendEvent(event)))
            }
            std::task::Poll::Ready(None) | std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

impl futures::stream::FusedStream for TerminalBackendEvents {
    fn is_terminated(&self) -> bool {
        false
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SelectionCopy {
    Empty,
    Text(String),
    TooLarge { limit: usize },
}

pub(crate) struct PendingTerminalBackend {
    pub(in crate::terminal) ghostty: GhosttyRuntimePending,
}

#[cfg(test)]
thread_local! {
    static RENDER_CONTENT_TIMING_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RENDER_CONTENT_LOCK_DURATIONS: std::cell::RefCell<Vec<std::time::Duration>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn start_render_content_timing_probe() {
    RENDER_CONTENT_LOCK_DURATIONS.with(|durations| durations.borrow_mut().clear());
    RENDER_CONTENT_TIMING_ENABLED.with(|enabled| enabled.set(true));
}

#[cfg(test)]
pub(crate) fn take_render_content_lock_durations() -> Vec<std::time::Duration> {
    RENDER_CONTENT_TIMING_ENABLED.with(|enabled| enabled.set(false));
    RENDER_CONTENT_LOCK_DURATIONS.with(|durations| std::mem::take(&mut *durations.borrow_mut()))
}

impl TerminalSessionBackend {
    pub(super) fn new(ghostty: GhosttySession) -> Self {
        Self { ghostty }
    }

    pub(crate) fn render_content(
        &self,
        window_size: TerminalWindowSize,
        first_visible_row: i32,
        last_visible_row: i32,
        clear_on_resize: bool,
    ) -> (Content, bool) {
        #[cfg(test)]
        let snapshot_started_at = RENDER_CONTENT_TIMING_ENABLED
            .with(|enabled| enabled.get())
            .then(std::time::Instant::now);
        let rendered = self.ghostty.render_content(
            window_size,
            first_visible_row,
            last_visible_row,
            clear_on_resize,
        );
        #[cfg(test)]
        if let Some(snapshot_started_at) = snapshot_started_at {
            RENDER_CONTENT_LOCK_DURATIONS
                .with(|durations| durations.borrow_mut().push(snapshot_started_at.elapsed()));
        }
        rendered
    }

    pub(crate) fn notify_window_size(&self, size: TerminalWindowSize) {
        self.ghostty.resize(size);
    }

    pub(crate) fn modes(&self) -> Modes {
        self.ghostty.modes()
    }

    pub(crate) fn mouse_shape(&self) -> MouseShape {
        self.ghostty.mouse_shape()
    }

    pub(crate) fn grid_metrics(&self) -> GridMetrics {
        self.ghostty.grid_metrics()
    }

    pub(crate) fn clear_history(&self) {
        self.ghostty.clear_history();
    }

    pub(crate) fn reset_terminal(&self) {
        self.ghostty.reset_terminal();
    }

    pub(crate) fn scroll_to_bottom(&self) -> bool {
        self.scroll(GhosttyScroll::Bottom)
    }

    pub(crate) fn scroll_delta(&self, delta: i32) -> bool {
        self.scroll(GhosttyScroll::Delta(delta))
    }

    pub(crate) fn scroll_page_up(&self) -> bool {
        let lines = i32::try_from(self.grid_metrics().screen_lines).unwrap_or(i32::MAX);
        self.scroll(GhosttyScroll::Delta(lines))
    }

    pub(crate) fn scroll_page_down(&self) -> bool {
        let lines = i32::try_from(self.grid_metrics().screen_lines).unwrap_or(i32::MAX);
        self.scroll(GhosttyScroll::Delta(-lines))
    }

    fn scroll(&self, scroll: GhosttyScroll) -> bool {
        if matches!(scroll, GhosttyScroll::Delta(0)) {
            return false;
        }
        self.ghostty.scroll(scroll)
    }

    pub(crate) fn restore_display_offset(&self, target: usize) -> Result<(), ScrollRefusal> {
        let metrics = self.ghostty.grid_metrics();
        let history_size = usize::try_from(-i64::from(metrics.topmost_line.0)).unwrap_or(0);
        let row = history_size.saturating_sub(target.min(history_size));
        self.ghostty.scroll_to_viewport_row(row)
    }

    pub(crate) fn scroll_to_viewport_row(&self, row: usize) -> Result<(), ScrollRefusal> {
        self.ghostty.scroll_to_viewport_row(row)
    }

    #[cfg(test)]
    pub(crate) fn selection_geometry(
        &self,
        cell_width: f32,
        line_height: f32,
    ) -> SelectionGeometry {
        SelectionGeometry::of(&self.published_rows(), cell_width, line_height)
    }

    #[cfg(test)]
    pub(crate) fn published_rows(&self) -> paneflow_terminal_ghostty::ViewportRows {
        self.ghostty.published_rows()
    }

    pub(crate) fn press_selection(
        &self,
        kind: SelectionKind,
        pointer: GridPointer,
        seen: Option<SeenCell>,
    ) {
        self.ghostty.press_selection(kind, pointer, seen);
    }

    pub(crate) fn drag_selection(
        &self,
        pointer: GridPointer,
        geometry: SelectionGeometry,
        rectangle: bool,
        seen: Option<SeenCell>,
    ) {
        self.ghostty
            .drag_selection(pointer, geometry, rectangle, seen);
    }

    pub(crate) fn take_missed_drag(&self) -> Option<MissedDrag> {
        self.ghostty.take_missed_drag()
    }

    pub(crate) fn request_pressed_link(
        &self,
        point: Point,
        seen: SeenCell,
    ) -> Option<std::sync::mpsc::Receiver<Option<HyperlinkZone>>> {
        self.ghostty.request_pressed_link(point, seen)
    }

    pub(crate) fn release_selection(&self, point: Option<Point>, seen: Option<SeenCell>) {
        self.ghostty.release_selection(point, seen);
    }

    pub(crate) fn select_all_text(&self) -> Option<String> {
        self.ghostty.select_all_text()
    }

    pub(crate) fn selection_for_copy(&self) -> SelectionCopy {
        self.ghostty.selection_for_copy()
    }

    pub(crate) fn clear_selection(&self) {
        self.ghostty.clear_selection();
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.ghostty.selection_range().is_some()
    }

    pub(crate) fn request_osc8_hyperlink_at(&self, point: Point, seen: SeenCell) -> bool {
        self.ghostty.request_hyperlink_at(point, seen)
    }

    pub(crate) fn lines_on_screen(&self) -> Vec<GridLineText> {
        self.ghostty.lines_on_screen()
    }

    pub(crate) fn request_links_on_screen(
        &self,
    ) -> Option<std::sync::mpsc::Receiver<Vec<crate::terminal::types::HyperlinkZone>>> {
        self.ghostty.request_links_on_screen()
    }

    pub(crate) fn line_text_seen(&self, point: Point, seen: &SeenCell) -> Option<GridLineText> {
        self.ghostty.line_text_seen(point, seen)
    }

    pub(crate) fn line_text_at(&self, point: Point) -> Option<GridLineText> {
        self.ghostty.line_text_at(point)
    }

    #[cfg(test)]
    pub(crate) fn selection_range(&self) -> Option<crate::terminal::types::SelectionRange> {
        self.ghostty.selection_range()
    }

    pub(crate) fn search(&self, query: &str, regex: bool) -> crate::search::SearchResult {
        self.search_with_cancel(query, regex, &std::sync::atomic::AtomicBool::new(false))
    }

    pub(crate) fn set_native_search(
        &self,
        query: String,
        selection: paneflow_terminal_ghostty::InitialSelection,
    ) -> bool {
        self.ghostty.set_native_search(query, selection)
    }

    pub(crate) fn select_native_search(&self, previous: bool, generation: u64) -> bool {
        self.ghostty.select_native_search(previous, generation)
    }

    pub(crate) fn native_search_state(&self) -> Arc<crate::search::NativeSearchState> {
        self.ghostty.native_search_state()
    }

    pub(crate) fn search_with_cancel(
        &self,
        query: &str,
        regex: bool,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> crate::search::SearchResult {
        self.ghostty.search_with_cancel(query, regex, cancelled)
    }

    pub(crate) fn read_rows(
        &self,
        lines: usize,
        offset: usize,
        timeout: std::time::Duration,
    ) -> Result<crate::terminal::types::ScrollbackWindow, crate::terminal::types::TerminalQueryError>
    {
        self.ghostty.read_rows(lines, offset, timeout)
    }

    #[cfg(test)]
    pub(crate) fn stall_runtime_for_test(&self, duration: std::time::Duration) {
        self.ghostty.stall_runtime_for_test(duration);
    }

    #[cfg(test)]
    pub(crate) fn queue_output_for_test(&self, bytes: &[u8]) {
        self.ghostty.queue_output_for_test(bytes);
    }

    #[cfg(test)]
    pub(crate) fn hold_runtime_for_test(&self) -> crate::terminal::ghostty_session::HeldRuntime {
        self.ghostty.hold_runtime_for_test()
    }

    #[cfg(test)]
    pub(crate) fn scroll_sends_for_test(&self) -> (usize, usize) {
        self.ghostty.scroll_sends_for_test()
    }

    #[cfg(test)]
    pub(crate) fn shutdown_for_test(&self) {
        self.ghostty.shutdown();
    }

    #[cfg(test)]
    pub(crate) fn runtime_finished_for_test(&self) -> bool {
        self.ghostty.runtime_finished_for_test()
    }

    pub(crate) fn set_default_cursor(
        &self,
        shape: paneflow_terminal_ghostty::CursorShape,
        blink: bool,
    ) -> bool {
        self.ghostty.set_default_cursor(shape, blink)
    }

    pub(crate) fn enable_smooth_scroll_overscan(&self) -> bool {
        self.ghostty.enable_smooth_scroll_overscan()
    }

    pub(crate) fn set_option_as_alt(&self, enabled: bool) -> bool {
        self.ghostty.set_option_as_alt(enabled)
    }

    pub(crate) fn kitty_placements(
        &self,
    ) -> std::sync::Arc<[crate::terminal::kitty::KittyPlacement]> {
        self.ghostty.kitty_placements()
    }

    pub(crate) fn refresh_appearance(&self) -> bool {
        self.ghostty.refresh_appearance()
    }

    pub(crate) fn reveal_match(&self, found: &crate::search::SearchMatch) {
        let metrics = self.ghostty.grid_metrics();
        let row = |line: Line| line.0.saturating_sub(metrics.topmost_line.0).max(0) as usize;
        let history = row(Line(0));
        let target = paneflow_terminal_ghostty::reveal_viewport_top(
            row(found.start.line),
            row(found.end.line),
            history.saturating_sub(metrics.display_offset),
            metrics.screen_lines,
        );
        if let Some(target) = target {
            let _ = self.scroll_to_viewport_row(target);
        }
    }
}
