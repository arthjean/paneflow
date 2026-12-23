use super::*;

#[derive(Default)]
pub(super) struct BracketedPasteTrace {
    enabled: bool,
    changed_at: Option<Instant>,
}

impl BracketedPasteTrace {
    pub(super) fn observe(&mut self, terminal: &ghostty::DisplayTerminal) {
        let Ok(modes) = terminal.modes() else {
            return;
        };
        if modes.bracketed_paste == self.enabled {
            return;
        }
        self.enabled = modes.bracketed_paste;
        self.changed_at = Some(Instant::now());
        log::debug!(
            target: "paneflow::terminal::ghostty",
            "bracketed paste mode {}",
            if self.enabled { "enabled" } else { "disabled" },
        );
    }

    pub(super) fn note_paste(&self, text_bytes: usize) {
        let since_change = self
            .changed_at
            .map(|at| at.elapsed().as_millis())
            .unwrap_or(0);
        log::debug!(
            target: "paneflow::terminal::ghostty",
            "paste of {text_bytes} bytes with bracketed paste {}, mode last changed {since_change} ms ago",
            if self.enabled { "enabled" } else { "disabled" },
        );
    }
}

pub(super) fn reject_input(
    inner: &SessionInner,
    input_kind: &'static str,
    error: impl std::fmt::Display,
) {
    let _ = inner
        .events_tx
        .unbounded_send(GhosttyUiEvent::InputRejected(format!(
            "Ghostty {input_kind} encoder rejected input: {error}"
        )));
}

pub(super) enum CommandOutcome {
    Handled,
    Unhandled(RuntimeMessage),
}

pub(super) fn handle_terminal_command(
    inner: &SessionInner,
    terminal: &mut ghostty::DisplayTerminal,
    gate: &mut PublishGate,
    message: RuntimeMessage,
) -> CommandOutcome {
    match message {
        RuntimeMessage::Visibility(visible) => {
            if let Err(error) = gate.set_visible(inner, terminal, visible) {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty could not publish a pane that became visible: {error}"
                );
            }
        }
        RuntimeMessage::Scroll(scroll) => {
            if let Err(error) = terminal.scroll(scroll) {
                log::warn!(target: "paneflow::terminal::ghostty", "Ghostty scroll failed: {error}");
            }
            if let Err(error) = gate.publish_now(inner, terminal) {
                log::warn!(target: "paneflow::terminal::ghostty", "Ghostty scroll failed: {error}");
            }
        }
        RuntimeMessage::ScrollToViewportRow(row) => {
            let result = terminal
                .scroll_to_viewport_row(row)
                .map_err(|error| error.to_string())
                .and_then(|()| gate.publish_now(inner, terminal));
            if let Err(error) = result {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty absolute scroll failed: {error}"
                );
            }
        }
        RuntimeMessage::PressSelection {
            pointer,
            seen,
            behavior,
        } => {
            gate.catch_up(inner, terminal);
            let options = ghostty::PressOptions {
                position: Some(gesture_position(&pointer)),
                behaviors: Some(ghostty::GestureBehaviors {
                    single_click: behavior,
                    ..ghostty::GestureBehaviors::default()
                }),
                ..ghostty::PressOptions::default()
            };
            let aim = match behavior {
                ghostty::GestureBehavior::Word => ghostty::Aim::Word,
                ghostty::GestureBehavior::Line => ghostty::Aim::Line,
                _ => ghostty::Aim::Cell,
            };
            let pressed = match shown_now(inner, ghostty_point(pointer.cell), seen.as_ref(), aim) {
                Some(point) => terminal.gesture_press(point, &options),
                None => terminal
                    .gesture_reset()
                    .and_then(|()| terminal.clear_selection())
                    .map(|()| None),
            };
            match pressed {
                Ok(range) => publish_gesture_selection(inner, range),
                Err(error) => log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty selection press failed: {error}"
                ),
            }
        }
        RuntimeMessage::DragSelection(generation) => {
            let target = {
                let mut gesture = lock_gesture(inner);
                if gesture.queued_generation == Some(generation) {
                    gesture.queued_generation = None;
                }
                if gesture.generation != generation {
                    None
                } else {
                    let target = gesture.requested.take();
                    gesture.in_flight = target.clone().map(|target| (generation, target));
                    target
                }
            };
            if let Some(target) = target {
                let options = ghostty::DragOptions {
                    position: Some(gesture_position(&target.pointer)),
                    rectangle: target.rectangle,
                    word_boundaries: Vec::new(),
                };
                gate.catch_up(inner, terminal);
                let reached = dragged_to(inner, &target);
                let result = reached
                    .map(|point| terminal.gesture_drag(point, target.geometry, &options))
                    .transpose();
                let mut gesture = lock_gesture(inner);
                if gesture
                    .in_flight
                    .as_ref()
                    .is_some_and(|(pending, applied)| *pending == generation && *applied == target)
                {
                    gesture.in_flight = None;
                }
                let publish = gesture.generation == generation;
                let missed = publish && reached.is_none() && gesture.requested.is_none();
                if missed {
                    gesture.missed = Some(target);
                } else if publish && matches!(result, Ok(Some(_))) {
                    gesture.applied = Some(target);
                }
                drop(gesture);
                if missed {
                    let _ = inner
                        .events_tx
                        .unbounded_send(GhosttyUiEvent::SelectionDragMissed);
                }
                match result {
                    Ok(range) => {
                        if let Some(range) = range.filter(|_| publish) {
                            publish_gesture_selection(inner, range);
                        }
                    }
                    Err(error) => log::warn!(
                        target: "paneflow::terminal::ghostty",
                        "Ghostty selection drag failed: {error}"
                    ),
                }
            }
        }
        RuntimeMessage::ReleaseSelection { point, seen } => {
            gate.catch_up(inner, terminal);
            let point =
                point.and_then(|point| shown_now(inner, point, seen.as_ref(), ghostty::Aim::Cell));
            if let Err(error) = terminal.gesture_release(point) {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty selection release failed: {error}"
                );
            }
            let mut gesture = lock_gesture(inner);
            gesture.in_flight = None;
            gesture.applied = None;
            gesture.missed = None;
        }
        RuntimeMessage::ClearSelection => {
            if let Err(error) = terminal.gesture_reset() {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty selection gesture reset failed: {error}"
                );
            }
            match terminal.clear_selection() {
                Ok(()) => {
                    let mut gesture = lock_gesture(inner);
                    gesture.in_flight = None;
                    gesture.applied = None;
                    drop(gesture);
                    update_shared_selection(inner, None);
                }
                Err(error) => log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty selection clear failed: {error}"
                ),
            }
        }
        RuntimeMessage::ClearScrollback => {
            forget_command_marks(inner);
            if let Err(error) = terminal.clear_history() {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty scrollback clear failed: {error}"
                );
            }
            let _ = gate.publish_now(inner, terminal);
        }
        RuntimeMessage::ResetTerminal => {
            forget_command_marks(inner);
            terminal.reset();
            let _ = gate.publish_now(inner, terminal);
        }
        RuntimeMessage::SetDefaultCursor { shape, blink } => {
            if let Err(error) = terminal.set_default_cursor(shape, blink) {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty default cursor could not be configured: {error}"
                );
            }
        }
        RuntimeMessage::EnableSmoothScrollOverscan => {
            apply_smooth_scroll_overscan(inner, terminal);
            let _ = gate.publish_now(inner, terminal);
        }
        RuntimeMessage::SetOptionAsAlt(enabled) => {
            if let Err(error) = terminal.set_option_as_alt(option_as_alt(enabled)) {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "option as alt could not be applied: {error}"
                );
            }
        }
        RuntimeMessage::UpdateAppearance(appearance) => {
            if let Err(error) = terminal.set_palette(&current_ghostty_palette()) {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty color palette could not be updated: {error}"
                );
            }
            if let Err(error) = terminal.set_appearance(appearance) {
                let _ = inner
                    .events_tx
                    .unbounded_send(GhosttyUiEvent::RuntimeFailed(format!(
                        "Ghostty appearance update failed: {error}"
                    )));
            }
        }
        RuntimeMessage::SearchChunk {
            start_row,
            max_cells,
            reply,
        } => {
            let _ = reply.send(
                terminal
                    .search_chunk(start_row, max_cells)
                    .map_err(|error| error.to_string()),
            );
        }
        RuntimeMessage::SetNativeSearch { query, selection } => {
            gate.search_query = query;
            gate.last_search_rail_refresh = None;
            gate.search_error = terminal
                .start_search(&gate.search_query, selection)
                .err()
                .map(|error| error.to_string());
            if let Err(error) = gate.publish_now(inner, terminal) {
                log::warn!(target: "paneflow::terminal::ghostty", "Ghostty search publication failed: {error}");
            }
        }
        RuntimeMessage::SelectNativeSearch {
            previous,
            generation,
        } => {
            gate.navigation_generation = generation;
            gate.search_error = terminal
                .search_select(previous)
                .err()
                .map(|error| error.to_string());
            if let Err(error) = gate.publish_now(inner, terminal) {
                log::warn!(target: "paneflow::terminal::ghostty", "Ghostty search navigation publication failed: {error}");
            }
        }
        RuntimeMessage::ReadRows {
            lines,
            offset,
            reply,
        } => {
            let _ = reply.send(
                terminal
                    .row_window(lines, offset)
                    .map_err(|error| error.to_string()),
            );
        }
        RuntimeMessage::SelectionText(reply) => {
            let _ = reply.send(terminal.selection_text());
        }
        RuntimeMessage::SelectAll(reply) => {
            let _ = reply.send(select_all_text(inner, terminal));
        }
        RuntimeMessage::HyperlinkHover { point, seen } => {
            let link = hyperlink_zone_at(inner, terminal, gate, point, &seen);
            let _ = inner
                .events_tx
                .unbounded_send(GhosttyUiEvent::HyperlinkResolved { point, seen, link });
        }
        RuntimeMessage::HyperlinkPressed { point, seen, reply } => {
            let _ = reply.send(hyperlink_zone_at(inner, terminal, gate, point, &seen));
        }
        #[cfg(test)]
        RuntimeMessage::ExtractScrollback(reply) => {
            let _ = reply.send(
                terminal
                    .extract_scrollback()
                    .map_err(|error| error.to_string()),
            );
        }
        #[cfg(test)]
        RuntimeMessage::ScreenText(reply) => {
            let _ = reply.send(
                terminal
                    .format(ghostty::FormatterOptions::plain_text())
                    .map_err(|error| error.to_string()),
            );
        }
        RuntimeMessage::RestoreScrollback { text, reply } => {
            let _ = terminal.restore_scrollback(&text);
            let _ = gate.publish_now(inner, terminal);
            let _ = reply.send(());
        }
        #[cfg(test)]
        RuntimeMessage::StallForTest(duration) => std::thread::sleep(duration),
        #[cfg(test)]
        RuntimeMessage::PanicForTest => std::panic::resume_unwind(Box::new("asked by a test")),
        #[cfg(test)]
        RuntimeMessage::HoldForTest {
            entered,
            release,
            timed_out,
        } => {
            let _ = entered.send(());
            if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                release.recv_timeout(Duration::from_secs(240))
            {
                timed_out.store(true, Ordering::Release);
            }
        }
        other => return CommandOutcome::Unhandled(other),
    }
    CommandOutcome::Handled
}

pub(super) fn complete_resize(inner: &SessionInner, command: ResizeCommand, succeeded: bool) {
    let size = command.size;
    let mut resize = inner
        .resize
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    resize.submitted = None;
    if succeeded {
        resize.applied = Some(size);
    } else if command.clear_initial {
        resize.clear_initial_requested = true;
    }
    if resize.requested != size || resize.clear_initial_requested {
        inner.command_backpressure.store(true, Ordering::Release);
    }
    drop(resize);
    notify_command_capacity(inner);
}

#[cfg(test)]
pub(super) fn complete_resize_during_drain(inner: &SessionInner) {
    let mut resize = inner
        .resize
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    resize.submitted = None;
    resize.clear_initial_requested = false;
    drop(resize);
    notify_command_capacity(inner);
}

pub(super) fn advance_selection_autoscroll(
    inner: &Arc<SessionInner>,
    terminal: &mut ghostty::DisplayTerminal,
    gate: &mut PublishGate,
    last_tick: &mut Instant,
) {
    let Some(target) = lock_gesture(inner).applied.clone() else {
        return;
    };
    if last_tick.elapsed() < SELECTION_AUTOSCROLL_INTERVAL {
        return;
    }
    *last_tick = Instant::now();
    let state = match terminal.gesture_state() {
        Ok(state) => state,
        Err(error) => {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "Ghostty gesture state read failed: {error}"
            );
            return;
        }
    };
    let (delta, viewport_row) = match state.autoscroll {
        ghostty::GestureAutoscroll::None => return,
        ghostty::GestureAutoscroll::Up => (1, 0),
        ghostty::GestureAutoscroll::Down => (
            -1,
            i32::try_from(inner.state.read().metrics.screen_lines.saturating_sub(1))
                .unwrap_or(i32::MAX),
        ),
    };
    if let Err(error) = terminal.scroll(ghostty::Scroll::Delta(delta)) {
        log::warn!(target: "paneflow::terminal::ghostty", "autoscroll could not move the viewport: {error}");
        return;
    }
    let options = ghostty::DragOptions {
        position: Some(gesture_position(&target.pointer)),
        rectangle: target.rectangle,
        word_boundaries: Vec::new(),
    };
    let viewport = ghostty::Point::new(viewport_row, target.pointer.cell.column.0);
    match terminal.gesture_autoscroll_tick(viewport, target.geometry, &options) {
        Ok(_) => {
            if let Err(error) = gate.publish_now(inner, terminal) {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty selection autoscroll refresh failed: {error}"
                );
            }
        }
        Err(error) => log::warn!(
            target: "paneflow::terminal::ghostty",
            "Ghostty selection autoscroll failed: {error}"
        ),
    }
}

pub(super) fn lock_gesture(inner: &SessionInner) -> std::sync::MutexGuard<'_, GestureUpdateState> {
    inner
        .gesture
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn publish_gesture_selection(inner: &SessionInner, range: Option<ghostty::SelectionRange>) {
    update_shared_selection(inner, range.map(selection_range_from_ghostty));
}

fn shown_now(
    inner: &SessionInner,
    point: ghostty::Point,
    seen: Option<&ghostty::SeenCell>,
    aim: ghostty::Aim,
) -> Option<ghostty::Point> {
    let shown = inner.state.read().content.viewport.clone();
    let line = shown.line_showing(seen?, aim)?;
    Some(ghostty::Point::new(line, point.column))
}

fn dragged_to(inner: &SessionInner, target: &DragTarget) -> Option<ghostty::Point> {
    let shown = inner.state.read().content.viewport.clone();
    let y = target.pointer.position.1;
    let line = if y < 0.0 {
        shown.first_line()
    } else if y > target.geometry.screen_height as f32 {
        shown.last_line()
    } else {
        shown.line_nearest(target.seen.as_ref()?)
    };
    Some(ghostty::Point::new(line?, target.pointer.cell.column.0))
}

fn hyperlink_zone_at(
    inner: &SessionInner,
    terminal: &mut ghostty::DisplayTerminal,
    gate: &mut PublishGate,
    point: Point,
    seen: &ghostty::SeenCell,
) -> Option<HyperlinkZone> {
    match hyperlink_seen_at(inner, terminal, gate, point, seen) {
        Ok(link) => link.map(|link| HyperlinkZone {
            is_openable: super::element::is_url_scheme_openable(&link.uri),
            uri: link.uri,
            start: point,
            end: point,
            source: HyperlinkSource::Osc8,
            line: None,
            col: None,
        }),
        Err(error) => {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "Ghostty hyperlink lookup failed: {error}"
            );
            None
        }
    }
}

fn hyperlink_seen_at(
    inner: &SessionInner,
    terminal: &mut ghostty::DisplayTerminal,
    gate: &mut PublishGate,
    point: Point,
    seen: &ghostty::SeenCell,
) -> ghostty::Result<Option<ghostty::Hyperlink>> {
    let rows = if terminal.render_hold().is_some() {
        terminal.snapshot_live()?;
        terminal.viewport_rows()
    } else {
        gate.catch_up(inner, terminal);
        inner.state.read().content.viewport.clone()
    };
    match rows.line_of(seen, ghostty::Aim::Link) {
        Some(line) => terminal.hyperlink_at(ghostty::Point::new(line, point.column.0)),
        None => Ok(None),
    }
}

fn select_all_text(
    inner: &SessionInner,
    terminal: &mut ghostty::DisplayTerminal,
) -> Result<Option<String>, String> {
    terminal
        .gesture_reset()
        .map_err(|error| error.to_string())?;
    {
        let mut gesture = lock_gesture(inner);
        gesture.in_flight = None;
        gesture.applied = None;
    }
    if !terminal.select_all().map_err(|error| error.to_string())? {
        update_shared_selection(inner, None);
        return Ok(None);
    }
    let range = terminal
        .selection_range()
        .map_err(|error| error.to_string())?;
    publish_gesture_selection(inner, range);
    terminal.selection_text().map_err(|error| error.to_string())
}

pub(super) fn gesture_behavior(kind: SelectionKind) -> ghostty::GestureBehavior {
    match kind {
        SelectionKind::Simple => ghostty::GestureBehavior::Cell,
        SelectionKind::Semantic => ghostty::GestureBehavior::Word,
        SelectionKind::Lines => ghostty::GestureBehavior::Line,
    }
}

pub(super) fn gesture_geometry(geometry: SelectionGeometry) -> Option<ghostty::GestureGeometry> {
    let columns = u32::try_from(geometry.columns).ok()?;
    let height = geometry.height().max(0.0).round() as u32;
    let laid_out = geometry.cell_width > 0.0;
    if columns == 0 || !laid_out || height == 0 {
        return None;
    }
    Some(ghostty::GestureGeometry {
        columns,
        cell_width: GESTURE_CELL_WIDTH,
        padding_left: 0,
        screen_height: height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for_native_search(
        session: &GhosttySession,
        query: &str,
        expected_matches: usize,
    ) -> Arc<crate::search::NativeSearchState> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let state = session.native_search_state();
            if state.query == query && state.complete {
                assert!(state.error.is_none(), "{:?}", state.error);
                if state.total_matches == expected_matches {
                    return state;
                }
            }
            assert!(
                Instant::now() < deadline,
                "native search did not finish: {state:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn native_search_completes_in_idle_runtime_and_publishes_scrolled_history() {
        let size = TerminalWindowSize::new(80, 6, 8, 16);
        let (session, pending, _events) = GhosttySession::pending(size);
        session
            .start_display(pending, 20_000)
            .expect("display runtime");
        session.write_output(format!("old-marker\r\n{}", "filler\r\n".repeat(12_000)).as_bytes());
        assert!(session.set_native_search("old-marker".into(), ghostty::InitialSelection::Newest));
        let before = wait_for_native_search(&session, "old-marker", 1);
        assert!(
            before
                .selected_match
                .as_ref()
                .expect("selected match")
                .start
                .line
                .0
                < -11_000
        );
        assert_eq!(before.selected, Some(0));
        {
            let state = session.inner.state.read();
            let displayed_line = state
                .search
                .selected_match
                .as_ref()
                .expect("selected match")
                .start
                .line
                .0
                + state.metrics.display_offset as i32;
            assert!((0..6).contains(&displayed_line));
            assert_eq!(state.content.cells[displayed_line as usize * 80].c, 'o');
        }
        session.write_output(b"old-marker\r\n");
        let after = wait_for_native_search(&session, "old-marker", 2);
        assert_eq!(after.selected, Some(0));
        assert_eq!(
            after
                .selected_match
                .as_ref()
                .expect("selected match")
                .start
                .line
                .0,
            before
                .selected_match
                .as_ref()
                .expect("selected match")
                .start
                .line
                .0
                - 1
        );
        assert_eq!(after.rail_offsets.len(), 2);
        assert!(session.set_native_search(String::new(), ghostty::InitialSelection::Newest));
        wait_for_native_search(&session, "", 0);
        session.shutdown();
    }

    #[test]
    fn native_search_acknowledges_each_navigation_without_rebuilding_the_rail() {
        let size = TerminalWindowSize::new(80, 8, 8, 16);
        let (session, pending, _events) = GhosttySession::pending(size);
        session
            .start_display(pending, 1_000)
            .expect("display runtime");
        session.write_output("marker\r\n".repeat(100).as_bytes());
        assert!(session.set_native_search("marker".into(), ghostty::InitialSelection::Newest));
        let initial = wait_for_native_search(&session, "marker", 100);
        let mut expected = 99;
        for (index, previous) in [true, true, false, true, false, false]
            .into_iter()
            .enumerate()
        {
            assert!(
                session.select_native_search(
                    previous,
                    initial.navigation_generation + index as u64 + 1
                )
            );
            expected = if previous {
                (expected + 99) % 100
            } else {
                (expected + 1) % 100
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let state = session.native_search_state();
                if state.navigation_generation == initial.navigation_generation + index as u64 + 1 {
                    assert_eq!(state.selected, Some(expected));
                    assert!(state.error.is_none(), "{:?}", state.error);
                    assert!(Arc::ptr_eq(&initial.rail_offsets, &state.rail_offsets));
                    break;
                }
                assert!(Instant::now() < deadline, "navigation was not acknowledged");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        session.shutdown();
    }

    #[test]
    fn select_all_publishes_the_whole_buffer_and_returns_its_text() {
        let size = TerminalWindowSize::new(80, 6, 8, 16);
        let (session, pending, _events) = GhosttySession::pending(size);
        session
            .start_display(pending, 1_000)
            .expect("display runtime");
        session.write_output(
            format!("first-marker\r\n{}last-marker", "filler\r\n".repeat(40)).as_bytes(),
        );
        let text = session
            .select_all_text()
            .expect("select all must return the buffer text");
        assert!(text.starts_with("first-marker"), "{text:?}");
        assert!(text.ends_with("last-marker"), "{text:?}");
        let range = session
            .selection_range()
            .expect("select all must publish a selection");
        assert!(range.start.line.0 < 0, "{range:?}");
        assert!(range.end.line.0 >= 0, "{range:?}");
        session.shutdown();
    }

    #[test]
    fn select_all_on_an_empty_terminal_returns_nothing() {
        let size = TerminalWindowSize::new(80, 6, 8, 16);
        let (session, pending, _events) = GhosttySession::pending(size);
        session
            .start_display(pending, 100)
            .expect("display runtime");
        assert_eq!(session.select_all_text(), None);
        assert_eq!(session.selection_range(), None);
        session.shutdown();
    }

    #[test]
    fn native_search_reports_invalid_query_without_failing_the_terminal() {
        let size = TerminalWindowSize::new(80, 6, 8, 16);
        let (session, pending, _events) = GhosttySession::pending(size);
        session
            .start_display(pending, 100)
            .expect("display runtime");
        let query = "x".repeat(ghostty::MAX_QUERY_LEN + 1);
        assert!(session.set_native_search(query.clone(), ghostty::InitialSelection::Newest));
        session.write_output(b"still alive");
        let state = session.native_search_state();
        assert_eq!(state.query, query);
        assert!(state.complete);
        assert!(state.error.is_some());
        assert!(session.set_native_search("alive".into(), ghostty::InitialSelection::Newest));
        wait_for_native_search(&session, "alive", 1);
        session.shutdown();
    }

    #[test]
    fn resize_storm_is_coalesced_and_zero_dimensions_are_clamped() {
        let (session, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        for index in 0..200 {
            session.resize(TerminalWindowSize::new(index, index, 8, 16));
        }

        let queued = pending.mailbox.drain();
        assert_eq!(queued.len(), 1);
        let first = match &queued[0] {
            RuntimeMessage::Resize(command) => *command,
            _ => panic!("expected coalesced resize"),
        };
        assert_eq!(first.size, TerminalWindowSize::new(1, 1, 8, 16));
        assert!(!first.clear_initial);
        let resize = session
            .inner
            .resize
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(resize.requested.cols, 199);
        assert_eq!(resize.requested.rows, 199);
        assert_eq!(resize.requested.cell_width, 8);
        assert_eq!(resize.requested.cell_height, 16);
        drop(resize);

        complete_resize(&session.inner, first, true);
        session.retry_backpressured_commands();
        assert!(matches!(
            pending.mailbox.drain().as_slice(),
            [RuntimeMessage::Resize(command)]
                if command.size == TerminalWindowSize::new(199, 199, 8, 16)
                    && !command.clear_initial
        ));
    }

    #[test]
    fn resize_during_drain_is_completed_without_apply_or_requeue() {
        let initial = TerminalWindowSize::new(80, 24, 8, 16);
        let requested = TerminalWindowSize::new(100, 30, 9, 18);
        let (session, pending, _events_rx) = GhosttySession::pending(initial);
        session.resize(requested);
        let command = match pending.mailbox.try_recv().unwrap() {
            RuntimeMessage::Resize(command) => command,
            _ => panic!("expected queued resize"),
        };

        session.inner.shutdown_sent.store(true, Ordering::Release);
        complete_resize_during_drain(&session.inner);
        session.resize(TerminalWindowSize::new(120, 40, 10, 20));
        session.retry_backpressured_commands();

        assert!(pending.mailbox.drain().is_empty());
        let resize = session
            .inner
            .resize
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(resize.submitted, None);
        assert_eq!(resize.applied, Some(initial));
        assert_eq!(resize.requested, command.size);
    }

    #[test]
    fn applied_resize_is_not_resubmitted_on_backend_wakeup() {
        let initial = TerminalWindowSize::new(80, 24, 8, 16);
        let resized = TerminalWindowSize::new(100, 30, 8, 16);
        let (session, pending, _events_rx) = GhosttySession::pending(initial);

        session.retry_backpressured_commands();
        assert!(pending.mailbox.drain().is_empty());

        session.resize(resized);
        assert!(matches!(
            pending.mailbox.drain().as_slice(),
            [RuntimeMessage::Resize(command)] if command.size == resized && !command.clear_initial
        ));
        complete_resize(
            &session.inner,
            ResizeCommand {
                size: resized,
                clear_initial: false,
            },
            true,
        );

        session.retry_backpressured_commands();
        assert!(pending.mailbox.drain().is_empty());
    }

    #[test]
    fn provisional_matching_layout_does_not_consume_initial_clear() {
        let initial = TerminalWindowSize::new(120, 40, 0, 0);
        let desired = TerminalWindowSize::new(91, 33, 10, 21);
        let (session, pending, _events_rx) = GhosttySession::pending(initial);

        let (_, provisional_clear_consumed) = session.render_content(initial, 0, 40, true);

        assert!(!provisional_clear_consumed);
        assert!(pending.mailbox.drain().is_empty());

        let (_, actual_clear_consumed) = session.render_content(desired, 0, 33, true);

        assert!(actual_clear_consumed);
        assert!(matches!(
            pending.mailbox.drain().as_slice(),
            [RuntimeMessage::Resize(command)]
                if command.size == desired && command.clear_initial
        ));
    }

    #[test]
    fn selection_drag_updates_are_coalesced_without_text_requests() {
        let (session, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let geometry = SelectionGeometry {
            columns: 80,
            screen_lines: 24,
            display_offset: 0,
            cell_width: 8.0,
            line_height: 16.0,
        };
        let pressed = geometry.pointer_at((24.0, 32.0));
        assert_eq!(pressed.cell, Point::new(2, 3));
        session.press_selection(SelectionKind::Simple, pressed, None);
        for column in 4..80 {
            session.drag_selection(
                geometry.pointer_at((column as f32 * 8.0, 32.0)),
                geometry,
                false,
                None,
            );
        }

        let queued = pending.mailbox.drain();
        assert_eq!(queued.len(), 2);
        assert!(matches!(queued[0], RuntimeMessage::PressSelection { .. }));
        assert!(matches!(queued[1], RuntimeMessage::DragSelection(_)));
        let gesture = session.lock_gesture();
        assert_eq!(gesture.queued_generation, Some(gesture.generation));
        assert_eq!(gesture.kind, Some(SelectionKind::Simple));
        let requested = gesture.requested.clone().expect("the last drag is pending");
        assert_eq!(requested.pointer.cell, Point::new(2, 79));
        assert_eq!(requested.pointer.position, (79.0 * 8.0, 32.0));
        assert!(!requested.rectangle);
        drop(gesture);

        session.clear_selection();
        session.press_selection(SelectionKind::Simple, pressed, None);
        let queued = pending.mailbox.drain();
        assert_eq!(queued.len(), 2);
        assert!(matches!(queued[0], RuntimeMessage::ClearSelection));
        assert!(matches!(queued[1], RuntimeMessage::PressSelection { .. }));
    }

    #[test]
    fn a_key_answered_late_leaves_a_selection_made_after_it() {
        let (session, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let select = |line| {
            let pointer = SelectionGeometry {
                columns: 80,
                screen_lines: 24,
                display_offset: 0,
                cell_width: 8.0,
                line_height: 16.0,
            }
            .pointer_at((24.0, line as f32 * 16.0));
            session.press_selection(SelectionKind::Simple, pointer, None);
            let selection = SelectionRange {
                start: Point::new(line, 3),
                end: Point::new(line, 9),
                is_block: false,
            };
            update_shared_selection(&session.inner, Some(selection));
            pending.mailbox.drain();
        };
        let typed = || {
            let key = serde_json::from_value(serde_json::json!({
                "workspace_id": 1, "surface_id": 1,
                "key": {"key": "key_x", "mods": "", "consumed_mods": "", "text": "x",
                        "unshifted_codepoint": 120, "composing": false, "action": "press"}
            }))
            .expect("a key");
            assert!(session.write_key(session.type_key(key)).is_sent());
            let queued = pending.mailbox.drain();
            let [RuntimeMessage::KeyInput(key)] = queued.as_slice() else {
                panic!("one key is queued");
            };
            key.selection_generation
        };

        select(2);
        let before_the_new_selection = typed();
        select(5);
        drop_selection_typed_over(&session.inner, before_the_new_selection);
        assert!(pending.mailbox.drain().is_empty());

        drop_selection_typed_over(&session.inner, typed());
        assert!(matches!(
            pending.mailbox.drain().as_slice(),
            [RuntimeMessage::ClearSelection]
        ));
    }

    #[test]
    fn a_drag_without_a_press_is_not_a_selection() {
        let (session, pending, _events_rx) =
            GhosttySession::pending(TerminalWindowSize::new(80, 24, 8, 16));
        let geometry = SelectionGeometry {
            columns: 80,
            screen_lines: 24,
            display_offset: 0,
            cell_width: 8.0,
            line_height: 16.0,
        };
        session.drag_selection(geometry.pointer_at((32.0, 32.0)), geometry, false, None);
        session.release_selection(Some(Point::new(2, 4)), None);
        assert!(pending.mailbox.drain().is_empty());
    }

    #[test]
    fn a_pane_with_no_layout_yet_has_no_drag_geometry() {
        assert!(
            gesture_geometry(SelectionGeometry {
                columns: 80,
                screen_lines: 24,
                display_offset: 0,
                cell_width: 0.0,
                line_height: 16.0,
            })
            .is_none()
        );
        let geometry = gesture_geometry(SelectionGeometry {
            columns: 80,
            screen_lines: 24,
            display_offset: 0,
            cell_width: 8.4,
            line_height: 15.98,
        })
        .expect("a laid-out pane has geometry");
        assert_eq!(geometry.cell_width, GESTURE_CELL_WIDTH);
        assert_eq!(geometry.screen_height, 384);
        assert_eq!(geometry.padding_left, 0);
    }

    #[test]
    fn point_only_simple_selection_is_not_copyable() {
        let point = Point::new(2, 3);
        let point_range = SelectionRange {
            start: point,
            end: point,
            is_block: false,
        };
        assert_eq!(
            filter_copyable_selection_text(
                Some(SelectionKind::Simple),
                Some(point_range),
                Some("x".into()),
            ),
            None
        );

        let drag_range = SelectionRange {
            end: Point::new(2, 4),
            ..point_range
        };
        assert_eq!(
            filter_copyable_selection_text(
                Some(SelectionKind::Simple),
                Some(drag_range),
                Some("xy".into()),
            ),
            Some("xy".into())
        );
        assert_eq!(
            filter_copyable_selection_text(
                Some(SelectionKind::Semantic),
                Some(point_range),
                Some("x".into()),
            ),
            Some("x".into())
        );
    }
}
