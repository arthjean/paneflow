use paneflow_api::methods::surface::{
    EventParams, MouseAction as ReportedMouseAction, MouseButton as ReportedMouseButton,
    SurfaceEvent, WheelUnit,
};
use std::path::PathBuf;

use gpui::{
    ClipboardEntry, ClipboardItem, Context, ExternalPaths, Focusable, KeyDownEvent, KeyUpEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollEvent, TouchPhase, Window,
};

use paneflow_terminal_ghostty as ghostty;

use crate::app::diff_dock::code::spawn_blocking_then;
use crate::terminal::types::{
    GridPointer, HyperlinkSource, HyperlinkZone, Modes, Point, SelectionGeometry, SelectionKind,
    ShellQuoting, terminal_metric_to_u16,
};

use super::clipboard_image;
use super::file_drop::Given;
use super::ghostty_session::BottomReturn;
use super::path_picker::wsl;
#[cfg(debug_assertions)]
use super::probe_enabled;
use super::pty_session::{BackendInputResult, SelectionCopy};
use super::{TerminalEvent, TerminalView};

const PRESSED_LINK_PATIENCE: std::time::Duration = std::time::Duration::from_secs(1);
const SCROLLBAR_HIT_SLOP: gpui::Pixels = gpui::px(2.0);
const SCROLLBAR_PAGE_REPEAT_DELAY: std::time::Duration = std::time::Duration::from_millis(300);
const SCROLLBAR_PAGE_REPEAT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);
fn app_reads_the_wheel(modes: Modes) -> bool {
    modes.intersects(Modes::MOUSE_MODE)
        || modes.contains(Modes::ALT_SCREEN | Modes::ALTERNATE_SCROLL)
}

#[inline]
fn open_link_modifier_held(modifiers: &gpui::Modifiers) -> bool {
    #[cfg(target_os = "macos")]
    {
        modifiers.platform
    }
    #[cfg(not(target_os = "macos"))]
    {
        modifiers.control
    }
}

fn reported_pixels(pointer: &GridPointer, cell_width: f32, line_height: f32) -> (f32, f32) {
    let engine_cell = |measured| u32::from(terminal_metric_to_u16(measured).max(1));
    (
        pointer.x_in_cells_of(engine_cell(cell_width)) as f32,
        pointer.y_in_cells_of(engine_cell(line_height)) as f32,
    )
}

fn paste_needs_confirmation(text: &str, bracketed: bool) -> bool {
    !bracketed && text.contains('\n')
}

pub(crate) const PREFILL_CANCELLED: &str = "Paste cancelled";
pub(crate) const PREFILL_EMPTY: &str = "There is nothing to insert";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prefill {
    Inserted,
    Confirming,
}

pub(crate) fn prefill_text(text: &str) -> String {
    let cleaned: String = normalize_paste_text(text)
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    cleaned.trim_end_matches('\n').to_owned()
}

fn multiline_paste_prompt(lines: usize) -> String {
    if lines == 1 {
        "Paste a line that runs immediately?".to_owned()
    } else {
        format!("Paste {lines} lines?")
    }
}

pub(super) fn selection_too_large_notice(limit: usize) -> String {
    format!(
        "Selection not copied: it is larger than the {} KB copy limit.",
        limit / 1_000
    )
}

pub(super) fn direct_key(
    keystroke: &gpui::Keystroke,
    option_as_meta: bool,
    prefer_character_input: bool,
    action: ghostty::KeyAction,
) -> Option<ghostty::KeyInput> {
    if !crate::keys::is_shift_enter(keystroke, option_as_meta) && prefer_character_input {
        return None;
    }
    let input = ghostty_key_input(keystroke, action)?;
    if matches!(input.key, ghostty::Key::Character(_))
        && !(keystroke.modifiers.control
            || keystroke.modifiers.platform
            || (keystroke.modifiers.alt && option_as_meta))
    {
        return None;
    }
    Some(match shifted_symbol(&keystroke.key) {
        Some((symbol, us_key)) => with_shift_restored(input, symbol, us_key),
        None if is_meta_space(&input) => ghostty::KeyInput {
            unshifted_codepoint: Some(' '),
            ..input
        },
        None => input,
    })
}

fn is_meta_space(input: &ghostty::KeyInput) -> bool {
    input.key == ghostty::Key::Character(' ')
        && input.modifiers.contains(ghostty::Modifiers::ALT)
        && !input.modifiers.contains(ghostty::Modifiers::CONTROL)
        && !input.modifiers.contains(ghostty::Modifiers::SUPER)
}

fn shifted_symbol(key: &str) -> Option<(char, char)> {
    let mut chars = key.chars();
    let symbol = chars.next().filter(|_| chars.next().is_none())?;
    Some((
        symbol,
        paneflow_api::client_key::us_key_of_shifted_symbol(symbol)?,
    ))
}

fn with_shift_restored(
    mut input: ghostty::KeyInput,
    symbol: char,
    us_key: char,
) -> ghostty::KeyInput {
    input.key = ghostty::Key::Character(us_key);
    input.unshifted_codepoint = Some(us_key);
    input.modifiers = input.modifiers | ghostty::Modifiers::SHIFT;
    if encodes_from_its_symbol(symbol, input.modifiers) {
        input.consumed_modifiers = ghostty::Modifiers::SHIFT;
        input.text = symbol.to_string();
    } else if input.modifiers.contains(ghostty::Modifiers::ALT) {
        input.unshifted_codepoint = None;
    }
    input
}

fn encodes_from_its_symbol(symbol: char, modifiers: ghostty::Modifiers) -> bool {
    let has_control_byte = matches!(symbol, '^' | '_' | '?' | '~');
    !modifiers.contains(ghostty::Modifiers::SUPER)
        && (has_control_byte || !modifiers.contains(ghostty::Modifiers::CONTROL))
}

fn platform_would_also_deliver_text(keystroke: &gpui::Keystroke) -> bool {
    keystroke.key_char.is_some()
}

pub(super) use paneflow_ipc_client::send_text::normalize_paste_text;

fn ghostty_modifiers(modifiers: gpui::Modifiers) -> ghostty::Modifiers {
    let mut result = ghostty::Modifiers::empty();
    if modifiers.shift {
        result = result | ghostty::Modifiers::SHIFT;
    }
    if modifiers.control {
        result = result | ghostty::Modifiers::CONTROL;
    }
    if modifiers.alt {
        result = result | ghostty::Modifiers::ALT;
    }
    if modifiers.platform {
        result = result | ghostty::Modifiers::SUPER;
    }
    result
}

fn ghostty_key(key: &str, key_char: Option<&str>) -> Option<ghostty::Key> {
    let named = match key {
        "enter" => Some(ghostty::Key::Enter),
        "tab" => Some(ghostty::Key::Tab),
        "backspace" => Some(ghostty::Key::Backspace),
        "delete" => Some(ghostty::Key::Delete),
        "escape" => Some(ghostty::Key::Escape),
        "up" => Some(ghostty::Key::Up),
        "down" => Some(ghostty::Key::Down),
        "left" => Some(ghostty::Key::Left),
        "right" => Some(ghostty::Key::Right),
        "home" => Some(ghostty::Key::Home),
        "end" => Some(ghostty::Key::End),
        "pageup" => Some(ghostty::Key::PageUp),
        "pagedown" => Some(ghostty::Key::PageDown),
        "insert" => Some(ghostty::Key::Insert),
        "space" => Some(ghostty::Key::Character(' ')),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if let Some(number) = key.strip_prefix('f').and_then(|value| value.parse().ok())
        && (1..=25).contains(&number)
    {
        return Some(ghostty::Key::Function(number));
    }
    key.chars()
        .next()
        .filter(|_| key.chars().count() == 1)
        .or_else(|| {
            let value = key_char?;
            value.chars().next().filter(|_| value.chars().count() == 1)
        })
        .map(ghostty::Key::Character)
}

fn ghostty_key_input(
    keystroke: &gpui::Keystroke,
    action: ghostty::KeyAction,
) -> Option<ghostty::KeyInput> {
    let key = ghostty_key(&keystroke.key, keystroke.key_char.as_deref())?;
    let unshifted_codepoint = keystroke
        .key
        .chars()
        .next()
        .filter(|_| keystroke.key.chars().count() == 1);
    let shifted_meta_letter = meta_shifted_letter(keystroke);
    Some(ghostty::KeyInput {
        key,
        action,
        modifiers: ghostty_modifiers(keystroke.modifiers),
        consumed_modifiers: if shifted_meta_letter.is_some() {
            ghostty::Modifiers::SHIFT
        } else {
            ghostty::Modifiers::empty()
        },
        text: shifted_meta_letter.map(String::from).unwrap_or_default(),
        unshifted_codepoint,
        composing: false,
    })
}

fn meta_shifted_letter(keystroke: &gpui::Keystroke) -> Option<char> {
    let modifiers = keystroke.modifiers;
    if !modifiers.alt || !modifiers.shift || modifiers.control || modifiers.platform {
        return None;
    }
    let mut chars = keystroke.key.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), None) if letter.is_ascii_alphabetic() => Some(letter.to_ascii_uppercase()),
        _ => None,
    }
}

pub(super) fn ghostty_text_key_input(
    keystroke: &gpui::Keystroke,
    action: ghostty::KeyAction,
    prefer_character_input: bool,
    text: &str,
) -> ghostty::KeyInput {
    let mut input = ghostty_key_input(keystroke, action).unwrap_or(ghostty::KeyInput {
        key: ghostty::Key::Unidentified,
        action,
        modifiers: ghostty_modifiers(keystroke.modifiers),
        consumed_modifiers: ghostty::Modifiers::empty(),
        text: String::new(),
        unshifted_codepoint: None,
        composing: false,
    });
    let mut consumed = ghostty::Modifiers::empty();
    if keystroke.modifiers.shift {
        consumed = consumed | ghostty::Modifiers::SHIFT;
    }
    if prefer_character_input && keystroke.modifiers.control && keystroke.modifiers.alt {
        consumed = consumed | ghostty::Modifiers::CONTROL | ghostty::Modifiers::ALT;
    }
    input.consumed_modifiers = consumed;
    input.text = text.to_owned();
    input
}

pub(super) fn ghostty_release_id(keystroke: &gpui::Keystroke) -> String {
    match shifted_symbol(&keystroke.key) {
        Some((_, us_key)) => us_key.to_string(),
        None => keystroke.key.clone(),
    }
}

pub(super) fn link_is_unchanged(
    link: &HyperlinkZone,
    found_on: &ghostty::SeenCell,
    now: &ghostty::SeenCell,
) -> bool {
    match link.source {
        HyperlinkSource::Osc8 => now.is_the_link_of(found_on),
        _ => now.has_the_columns_of(found_on, link.start.column.0..=link.end.column.0),
    }
}

struct PointedCell {
    pointer: GridPointer,
    geometry: SelectionGeometry,
    seen: Option<ghostty::SeenCell>,
}

struct ReportedMouseInput {
    position: gpui::Point<gpui::Pixels>,
    action: ReportedMouseAction,
    reported_button: Option<ReportedMouseButton>,
    modifiers: gpui::Modifiers,
}

fn reported_mouse_button(button: MouseButton) -> Option<ReportedMouseButton> {
    match button {
        MouseButton::Left => Some(ReportedMouseButton::Left),
        MouseButton::Middle => Some(ReportedMouseButton::Middle),
        MouseButton::Right => Some(ReportedMouseButton::Right),
        MouseButton::Navigate(_) => None,
    }
}

fn pointer_mods(modifiers: gpui::Modifiers) -> String {
    [
        (modifiers.shift, "shift"),
        (modifiers.control, "ctrl"),
        (modifiers.alt, "alt"),
        (modifiers.platform, "super"),
    ]
    .into_iter()
    .filter_map(|(held, name)| held.then_some(name))
    .collect::<Vec<_>>()
    .join("+")
}

pub(super) fn paths_to_pty_text(
    paths: &[std::path::PathBuf],
    shell_quoting: ShellQuoting,
) -> Option<String> {
    let quoted: Vec<String> = paths
        .iter()
        .filter_map(|p| {
            let s = p.to_string_lossy();
            if s.contains('\n') || s.contains('\r') || s.contains('\0') {
                return None;
            }
            Some(quote_path_for_shell(&s, shell_quoting))
        })
        .collect();
    if quoted.is_empty() {
        None
    } else {
        Some(quoted.join(" "))
    }
}

pub(super) fn quote_path_for_shell(path: &str, shell_quoting: ShellQuoting) -> String {
    match shell_quoting {
        ShellQuoting::Posix | ShellQuoting::Wsl => quote_posix_path(path),
        ShellQuoting::PowerShell => quote_powershell_path(path),
        ShellQuoting::Cmd => quote_cmd_path(path),
    }
}

fn quote_posix_path(path: &str) -> String {
    if path.chars().all(posix_unquoted_path_char) {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

fn posix_unquoted_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':' | '@' | '%' | '+' | ',')
}

fn quote_powershell_path(path: &str) -> String {
    if path.chars().all(windows_unquoted_path_char) {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', "''"))
    }
}

fn windows_unquoted_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '/' | '\\' | '.' | '_' | '-' | ':')
}

const EMPTY_VARIABLE_OF_CMD: &str = "%%cd:~,%";

fn quote_cmd_path(path: &str) -> String {
    if path.chars().all(windows_unquoted_path_char) {
        path.to_string()
    } else {
        format!("\"{}\"", path.replace('%', EMPTY_VARIABLE_OF_CMD))
    }
}

impl TerminalView {
    pub(super) fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_active && !self.focus_handle(cx).is_focused(window) {
            return;
        }

        if self.used_up_by_a_shortcut(event, cx) {
            return;
        }

        if !self.terminal.host_link.accepts_input() {
            if event.keystroke.key == "enter" {
                self.resume_hosted_session(cx);
            }
            return;
        }

        #[cfg(debug_assertions)]
        let _probe_start = if probe_enabled() {
            Some(std::time::Instant::now())
        } else {
            None
        };

        if !self.cursor_visible {
            self.cursor_visible = true;
            cx.notify();
        }

        let keystroke = &event.keystroke;

        self.ghostty_pending_text_key = None;
        let action = if event.is_held {
            ghostty::KeyAction::Repeat
        } else {
            ghostty::KeyAction::Press
        };
        if let Some(input) = direct_key(
            keystroke,
            self.option_as_meta,
            event.prefer_character_input,
            action,
        ) {
            let plain_end = keystroke.key == "end"
                && !keystroke.modifiers.shift
                && !keystroke.modifiers.control
                && !keystroke.modifiers.alt
                && !keystroke.modifiers.platform;
            let bottom_return = match self.bottom_return_when_written() {
                BottomReturn::WhenWritten(typed_after) if plain_end => {
                    BottomReturn::UnlessBound(typed_after)
                }
                other => other,
            };
            let mut release = input.clone();
            release.action = ghostty::KeyAction::Release;
            release.text.clear();
            release.composing = false;
            if self.write_client_key(input, bottom_return) == BackendInputResult::Accepted {
                self.ghostty_pressed_keys
                    .insert(ghostty_release_id(keystroke), release);
            }
            if platform_would_also_deliver_text(keystroke) {
                cx.stop_propagation();
            }
        } else if ghostty_key(&keystroke.key, keystroke.key_char.as_deref()).is_some() {
            self.ghostty_pending_text_key =
                Some((keystroke.clone(), action, event.prefer_character_input));
        }

        #[cfg(debug_assertions)]
        if let Some(start) = _probe_start {
            let elapsed = start.elapsed();
            self.terminal.last_keystroke_at = Some(start);
            if elapsed.as_millis() > 1 {
                log::warn!(
                    "[latency] input-handler: {:.2}ms",
                    elapsed.as_secs_f64() * 1000.0
                );
            }
        }
    }

    pub(super) fn handle_key_up(
        &mut self,
        event: &KeyUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_active && !self.focus_handle(cx).is_focused(window) {
            return;
        }
        let release_id = ghostty_release_id(&event.keystroke);
        if self.held_keys.takes_the_release_of(&release_id) {
            return;
        }
        if let Some(input) = self.ghostty_pressed_keys.remove(&release_id)
            && self.write_client_key(input, BottomReturn::NotNeeded) == BackendInputResult::Rejected
        {
            log::warn!(
                target: "paneflow::terminal::ghostty",
                "Ghostty rejected a key release"
            );
        }
    }

    pub(super) fn release_ghostty_pressed_keys(&mut self) {
        self.ghostty_pending_text_key = None;
        for (_, input) in std::mem::take(&mut self.ghostty_pressed_keys) {
            if self.write_client_key(input, BottomReturn::NotNeeded) == BackendInputResult::Rejected
            {
                log::warn!(
                    target: "paneflow::terminal::ghostty",
                    "Ghostty rejected a key release during focus loss"
                );
            }
        }
    }

    fn pointed_at(&self, position: gpui::Point<gpui::Pixels>) -> PointedCell {
        self.pointed_at_offset(self.pane_relative(position))
    }

    pub(super) fn file_drag_cell_at(
        &self,
        position: gpui::Point<gpui::Pixels>,
    ) -> Option<paneflow_api::methods::surface_type::DragCell> {
        let point = self.pointed_at(position).pointer.cell;
        Some(paneflow_api::methods::surface_type::DragCell {
            column: u16::try_from(point.column.0).ok()?,
            row: u16::try_from(point.line.0).ok()?,
        })
    }

    fn pointed_at_offset(&self, position: (f32, f32)) -> PointedCell {
        let painted = self
            .painted_rows
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let geometry = SelectionGeometry::of(
            &painted,
            f32::from(self.cell_width),
            f32::from(self.line_height),
        );
        let pointer = geometry.pointer_at(position);
        let cell = pointer.cell;
        PointedCell {
            pointer,
            geometry,
            seen: painted.cell_at(cell.line.0, cell.column.0),
        }
    }

    fn press_selection_on(&self, kind: SelectionKind, pointed: &PointedCell) {
        self.terminal.session_backend().press_selection(
            kind,
            pointed.pointer,
            pointed.seen.clone(),
        );
    }

    fn hovered_link_under(&self, pointed: &PointedCell) -> Option<HyperlinkZone> {
        let link = self.ctrl_hovered_link.clone()?;
        link_is_unchanged(&link, self.hovered_row.as_ref()?, pointed.seen.as_ref()?).then_some(link)
    }

    fn pane_relative(&self, pos: gpui::Point<gpui::Pixels>) -> (f32, f32) {
        let origin = *self
            .element_origin
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        (f32::from(pos.x - origin.x), f32::from(pos.y - origin.y))
    }

    fn release_selection_at(&self, position: gpui::Point<gpui::Pixels>) {
        let PointedCell {
            pointer,
            geometry,
            seen,
        } = self.pointed_at(position);
        let inside = geometry.contains(pointer.position);
        self.terminal
            .session_backend()
            .release_selection(inside.then_some(pointer.cell), seen);
    }

    pub(super) fn follow_missed_drag(&self) {
        let backend = self.terminal.session_backend();
        if let Some(missed) = backend.take_missed_drag() {
            let PointedCell {
                pointer,
                geometry,
                seen,
            } = self.pointed_at_offset(missed.position);
            backend.drag_selection(pointer, geometry, missed.rectangle, seen);
        }
    }

    pub(super) fn write_surface_event(&self, event: SurfaceEvent) {
        let (workspace_id, surface_id) = self.server_address();
        self.terminal.write_surface_event(EventParams {
            attachment: None,
            run: None,
            workspace_id,
            surface_id,
            event,
        });
    }

    fn hold_button(&mut self, button: Option<ReportedMouseButton>) {
        self.held_buttons
            .extend(button.filter(|button| !self.held_buttons.contains(button)));
    }

    fn pointer_position(&self, position: gpui::Point<gpui::Pixels>) -> (f32, f32) {
        reported_pixels(
            &self.pointed_at(position).pointer,
            self.cell_width.as_f32(),
            self.line_height.as_f32(),
        )
    }

    fn write_mouse_report(&self, report: ReportedMouseInput) {
        let (x_px, y_px) = self.pointer_position(report.position);
        self.write_surface_event(SurfaceEvent::Mouse {
            action: report.action,
            button: report.reported_button.unwrap_or(ReportedMouseButton::None),
            x_px,
            y_px,
            mods: pointer_mods(report.modifiers),
            buttons: Some(self.held_buttons.clone()),
            click_count: None,
        });
    }

    fn scrollbar_hit(
        &self,
        position: gpui::Point<gpui::Pixels>,
    ) -> Option<super::element::ScrollbarMetrics> {
        if !self.scrollbar_enabled || !(self.scrollbar_visible || self.scrollbar_reveal.is_pinned())
        {
            return None;
        }
        let metrics = {
            *self
                .scrollbar_metrics
                .lock()
                .unwrap_or_else(|p| p.into_inner())
        }?;
        metrics
            .track_contains(position, SCROLLBAR_HIT_SLOP)
            .then_some(metrics)
    }

    pub(super) fn scrollbar_gutter_contains(&self, position: gpui::Point<gpui::Pixels>) -> bool {
        if !self.scrollbar_enabled {
            return false;
        }
        let metrics = {
            *self
                .scrollbar_metrics
                .lock()
                .unwrap_or_else(|p| p.into_inner())
        };
        metrics.is_some_and(|metrics| metrics.track_contains(position, SCROLLBAR_HIT_SLOP))
    }

    pub(super) fn scrollbar_set_hovered(&mut self, hovered: bool) -> bool {
        self.scrollbar_reveal
            .set_hovered(hovered, std::time::Instant::now())
    }

    pub(super) fn scrollbar_presence(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> super::scrollbar_reveal::ScrollbarPresence {
        if !self.scrollbar_enabled {
            return super::scrollbar_reveal::ScrollbarPresence::HIDDEN;
        }
        let now = std::time::Instant::now();
        let offset = self
            .terminal
            .session_backend()
            .grid_metrics()
            .display_offset;
        if offset != self.scrollbar_seen_offset {
            self.scrollbar_seen_offset = offset;
            self.scrollbar_reveal.touch(now);
        }
        let presence = self
            .scrollbar_reveal
            .presence(now, crate::ui_primitives::reduce_motion());
        self.scrollbar_visible = presence.is_visible();
        if presence.animating {
            window.request_animation_frame();
        }
        if let Some(delay) = presence.hide_after
            && !self.scrollbar_hide_scheduled
        {
            self.scrollbar_hide_scheduled = true;
            cx.spawn(
                async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |view, cx| {
                        view.scrollbar_hide_scheduled = false;
                        cx.notify();
                    });
                },
            )
            .detach();
        }
        presence
    }

    fn apply_scrollbar_jump(&mut self, target_offset: usize, history_size: usize) -> bool {
        let row = history_size.saturating_sub(target_offset.min(history_size));
        self.stop_scroll_motion();
        if self
            .terminal
            .session_backend()
            .scroll_to_viewport_row(row)
            .is_ok()
        {
            self.terminal.dirty = true;
            true
        } else {
            false
        }
    }

    fn apply_scrollbar_drag_delta(&mut self, delta_lines: i64) -> bool {
        self.stop_scroll_motion();
        if delta_lines == 0
            || !self
                .terminal
                .session_backend()
                .scroll_delta(delta_lines.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
        {
            return false;
        }
        self.terminal.dirty = true;
        true
    }

    pub(super) fn scrollbar_grabbed(&self) -> bool {
        self.scrollbar_drag.is_some() || self.scrollbar_paging.is_some()
    }

    fn scroll_scrollbar_page(&mut self, direction: super::element::ScrollbarPage) -> bool {
        self.stop_scroll_motion();
        let backend = self.terminal.session_backend();
        let moved = match direction {
            super::element::ScrollbarPage::Up => backend.scroll_page_up(),
            super::element::ScrollbarPage::Down => backend.scroll_page_down(),
        };
        if moved {
            self.terminal.dirty = true;
        }
        moved
    }

    fn start_scrollbar_paging(
        &mut self,
        direction: super::element::ScrollbarPage,
        pointer_y: gpui::Pixels,
        cx: &mut Context<Self>,
    ) {
        self.scrollbar_paging_generation = self.scrollbar_paging_generation.wrapping_add(1);
        let generation = self.scrollbar_paging_generation;
        self.scrollbar_paging = Some(super::view::ScrollbarPaging {
            direction,
            pointer_y,
            generation,
        });
        self.scroll_scrollbar_page(direction);
        self.scrollbar_reveal
            .set_dragging(true, std::time::Instant::now());
        cx.notify();
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                cx.background_executor()
                    .timer(SCROLLBAR_PAGE_REPEAT_DELAY)
                    .await;
                while this
                    .update(cx, |view, cx| view.repeat_scrollbar_page(generation, cx))
                    .unwrap_or(false)
                {
                    cx.background_executor()
                        .timer(SCROLLBAR_PAGE_REPEAT_INTERVAL)
                        .await;
                }
            },
        )
        .detach();
    }

    pub(super) fn repeat_scrollbar_page(
        &mut self,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(paging) = self
            .scrollbar_paging
            .filter(|paging| paging.generation == generation)
        else {
            return false;
        };
        let metrics = {
            *self
                .scrollbar_metrics
                .lock()
                .unwrap_or_else(|p| p.into_inner())
        };
        let Some(metrics) = metrics else {
            return false;
        };
        if metrics.page_toward(paging.pointer_y) == Some(paging.direction)
            && self.scroll_scrollbar_page(paging.direction)
        {
            cx.notify();
        }
        true
    }

    fn end_scrollbar_paging(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.scrollbar_paging = None;
        self.scrollbar_set_hovered(self.scrollbar_gutter_contains(position));
        self.scrollbar_reveal
            .set_dragging(false, std::time::Instant::now());
        cx.notify();
    }

    fn scrollbar_drag_target(drag: super::view::ScrollbarDrag, pointer_y: gpui::Pixels) -> usize {
        let usable = drag.metrics.thumb_travel().max(gpui::px(1.0));
        let dy = (pointer_y - drag.anchor_y) / usable;
        let delta_lines = (dy * drag.metrics.history_size as f32).round() as i64;
        (drag.anchor_offset as i64 - delta_lines).clamp(0, drag.metrics.history_size as i64)
            as usize
    }

    pub(super) fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            self.file_drag_press = None;
        }
        self.hold_button(reported_mouse_button(event.button));
        self.focus_handle(cx).focus(window, cx);
        self.terminal.claim_terminal();
        self.give_back_held_keys();

        if event.button == MouseButton::Left
            && let Some(metrics) = self.scrollbar_hit(event.position)
        {
            self.stop_scroll_motion();
            if !event.modifiers.alt
                && let Some(direction) = metrics.page_toward(event.position.y)
            {
                self.start_scrollbar_paging(direction, event.position.y, cx);
                return;
            }
            let mut last_target = metrics.display_offset;
            let anchor_offset = if metrics.y_on_thumb(event.position.y) {
                metrics.display_offset
            } else {
                let target = metrics.offset_for_y(event.position.y);
                if self.apply_scrollbar_jump(target, metrics.history_size) {
                    last_target = target;
                }
                target
            };
            self.scrollbar_drag = Some(super::view::ScrollbarDrag {
                anchor_y: event.position.y,
                anchor_offset,
                metrics,
                last_target,
            });
            self.scrollbar_reveal
                .set_dragging(true, std::time::Instant::now());
            cx.notify();
            return;
        }

        if event.button == MouseButton::Left
            && self.offers_surface_file()
            && !event.modifiers.shift
            && !open_link_modifier_held(&event.modifiers)
            && let Some(cell) = self.file_drag_cell_at(event.position)
        {
            self.file_drag_press = Some((cell, event.clone()));
            return;
        }

        if event.button == MouseButton::Left
            && open_link_modifier_held(&event.modifiers)
            && event.click_count == 1
            && self.ctrl_hovered_link.is_some()
        {
            let pointed = self.pointed_at(event.position);
            self.ctrl_hovered_link = self.hovered_link_under(&pointed);
            if let Some(link) = self.ctrl_hovered_link.clone() {
                self.mouse_down_link = Some(link.clone());
                self.mouse_down_cell = Some(pointed.pointer.cell);
                self.mouse_down_address = pointed
                    .seen
                    .clone()
                    .filter(|_| link.source == HyperlinkSource::Osc8)
                    .and_then(|seen| {
                        self.terminal
                            .session_backend()
                            .request_pressed_link(pointed.pointer.cell, seen)
                    });
                self.press_selection_on(SelectionKind::Simple, &pointed);
                self.start_selecting(window, cx);
                return;
            }
        }

        let mode = self.terminal.session_backend().modes();

        if mode.intersects(Modes::MOUSE_MODE) && !event.modifiers.shift {
            if let Some(reported_button) = reported_mouse_button(event.button) {
                self.write_mouse_report(ReportedMouseInput {
                    position: event.position,
                    action: ReportedMouseAction::Press,
                    reported_button: Some(reported_button),
                    modifiers: event.modifiers,
                });
            }
            return;
        }

        if event.button != MouseButton::Left {
            return;
        }

        let selection_type = match event.click_count {
            1 => SelectionKind::Simple,
            2 => SelectionKind::Semantic,
            3 => SelectionKind::Lines,
            _ => return,
        };

        self.press_selection_on(selection_type, &self.pointed_at(event.position));

        self.start_selecting(window, cx);
    }

    fn start_selecting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selecting = true;
        if let Some(hitbox) = self.pointer_hitbox.get() {
            window.capture_pointer(hitbox);
        }
        cx.notify();
    }

    pub(super) fn follow_scrollbar_drag(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut paging) = self.scrollbar_paging {
            if event.pressed_button == Some(MouseButton::Left) {
                paging.pointer_y = event.position.y;
                self.scrollbar_paging = Some(paging);
            } else {
                self.end_scrollbar_paging(event.position, cx);
            }
            return;
        }
        let Some(mut drag) = self.scrollbar_drag else {
            return;
        };
        if event.pressed_button == Some(MouseButton::Left) {
            let target = Self::scrollbar_drag_target(drag, event.position.y);
            let step = target as i64 - drag.last_target as i64;
            if target != drag.last_target && self.apply_scrollbar_drag_delta(step) {
                drag.last_target = target;
                self.scrollbar_drag = Some(drag);
                cx.notify();
            }
        } else {
            self.scrollbar_drag = None;
            self.scrollbar_reveal
                .set_dragging(false, std::time::Instant::now());
            cx.notify();
        }
    }

    pub(super) fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button.is_none() {
            self.held_buttons.clear();
        }
        self.hold_button(event.pressed_button.and_then(reported_mouse_button));
        let over_scrollbar = self.scrollbar_gutter_contains(event.position);
        if self.scrollbar_set_hovered(over_scrollbar) {
            cx.notify();
        }
        if self.scrollbar_grabbed() {
            return;
        }

        if over_scrollbar && !self.selecting {
            self.hovered_cell = None;
            if self.ctrl_hovered_link.take().is_some() {
                cx.notify();
            }
            return;
        }

        let mode = self.terminal.session_backend().modes();

        if !event.modifiers.shift
            && (mode.contains(Modes::MOUSE_MOTION)
                || (mode.contains(Modes::MOUSE_DRAG) && event.pressed_button.is_some()))
        {
            let reported_button = match event.pressed_button {
                Some(button) => match reported_mouse_button(button) {
                    Some(reported) => Some(reported),
                    None => return,
                },
                None => {
                    let pointed = self.pointed_at(event.position);
                    if pointed.geometry.ends_before(pointed.pointer.position) {
                        return;
                    }
                    None
                }
            };
            self.write_mouse_report(ReportedMouseInput {
                position: event.position,
                action: ReportedMouseAction::Motion,
                reported_button,
                modifiers: event.modifiers,
            });
            return;
        }

        let pointed = self.pointed_at(event.position);
        let hovered_changed = self.hover(event.position, &pointed);

        self.link_modifier_held = open_link_modifier_held(&event.modifiers);
        if self.link_modifier_held {
            if !hovered_changed {
                return;
            }

            self.refresh_hovered_link(pointed.pointer.cell, cx);
        } else if self.ctrl_hovered_link.is_some() {
            self.ctrl_hovered_link = None;
            cx.notify();
        }

        if !self.selecting {
            return;
        }

        let PointedCell {
            pointer,
            geometry,
            seen,
        } = pointed;
        let y = pointer.position.1;
        if (y < 0.0 || y > geometry.height()) && self.stop_scroll_motion() {
            self.terminal.dirty = true;
        }
        if self
            .mouse_down_cell
            .is_some_and(|down| down != pointer.cell)
        {
            self.mouse_down_link = None;
        }
        self.terminal.session_backend().drag_selection(
            pointer,
            geometry,
            event.modifiers.alt,
            seen,
        );

        cx.notify();
    }

    fn hover(&mut self, position: gpui::Point<gpui::Pixels>, pointed: &PointedCell) -> bool {
        let same_cell = self.hovered_cell == Some(pointed.pointer.cell);
        let same_row = match (&self.hovered_row, &pointed.seen) {
            (Some(hovered), Some(seen)) => seen.is_on_the_row_of(hovered),
            (hovered, seen) => hovered.is_none() && seen.is_none(),
        };
        let keeps_its_link = same_cell && self.hovered_link_under(pointed).is_some();
        self.hover_position = position;
        self.hovered_cell = Some(pointed.pointer.cell);
        self.hovered_row = pointed.seen.clone();
        !(same_cell && same_row) && !keeps_its_link
    }

    pub(super) fn follow_hovered_link(&mut self, cx: &mut Context<Self>) {
        if !self.link_modifier_held || self.hovered_cell.is_none() {
            return;
        }
        let pointed = self.pointed_at(self.hover_position);
        if self.hover(self.hover_position, &pointed) {
            self.refresh_hovered_link(pointed.pointer.cell, cx);
        }
    }

    fn refresh_hovered_link(&mut self, hover_point: Point, cx: &mut Context<Self>) {
        if let Some(seen) = self.hovered_row.clone() {
            self.terminal
                .session_backend()
                .request_osc8_hyperlink_at(hover_point, seen);
        }
        self.resolve_links_at_hover(hover_point, cx);
        cx.notify();
    }

    pub(super) fn apply_resolved_hover_link(
        &mut self,
        point: Point,
        seen: ghostty::SeenCell,
        link: Option<HyperlinkZone>,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = link else {
            return;
        };
        if !self.link_modifier_held
            || self.hovered_cell != Some(point)
            || !self
                .hovered_row
                .as_ref()
                .is_some_and(|hovered| link_is_unchanged(&link, &seen, hovered))
        {
            return;
        }
        self.ctrl_hovered_link = Some(link);
        cx.notify();
    }

    pub(super) fn handle_modifiers_changed(
        &mut self,
        event: &gpui::ModifiersChangedEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.link_modifier_held = open_link_modifier_held(&event.modifiers);
        if self.link_modifier_held {
            if self.hovered_cell.is_some() {
                let pointed = self.pointed_at(self.hover_position);
                self.hover(self.hover_position, &pointed);
                self.refresh_hovered_link(pointed.pointer.cell, cx);
            }
        } else if self.ctrl_hovered_link.is_some() {
            self.ctrl_hovered_link = None;
            cx.notify();
        }
    }

    fn open_hyperlink(
        &self,
        link: &HyperlinkZone,
        address_now: Option<std::sync::mpsc::Receiver<Option<HyperlinkZone>>>,
        alternate: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match link.source {
            HyperlinkSource::FilePath => {
                cx.emit(TerminalEvent::OpenMarkdownPath(std::path::PathBuf::from(
                    &link.uri,
                )));
            }
            HyperlinkSource::CodePath if super::link_fallback::link_is_ambiguous(link) => {
                cx.emit(TerminalEvent::PickCodePath {
                    query: link.uri.clone(),
                    window: window.window_handle(),
                });
            }
            HyperlinkSource::CodePath => {
                cx.emit(TerminalEvent::OpenCodePath {
                    path: std::path::PathBuf::from(&link.uri),
                    line: link.line,
                    col: link.col,
                    alternate,
                    window: window.window_handle(),
                });
            }
            HyperlinkSource::Osc8 | HyperlinkSource::Regex | HyperlinkSource::RemotePath => {
                let link = link.clone();
                let open_url = self.open_url;
                let remote = self.terminal.remote;
                cx.spawn(async move |this, cx| {
                    let link = smol::unblock(move || {
                        address_now
                            .and_then(|answer| answer.recv_timeout(PRESSED_LINK_PATIENCE).ok()?)
                            .unwrap_or(link)
                    })
                    .await;
                    let asked = this.update(cx, |view, cx| {
                        let Some(path) = view.path_on_its_host(&link) else {
                            return false;
                        };
                        cx.emit(TerminalEvent::OpenRemoteFile(path));
                        true
                    });
                    if asked.unwrap_or(true) || !link.is_openable {
                        return;
                    }
                    if crate::app::workspace_links::names_a_workspace(&link.uri) {
                        let _ = this.update(cx, |_, cx| {
                            cx.emit(TerminalEvent::OpenWorkspaceLink(link.uri));
                        });
                        return;
                    }
                    let forwarded = remote
                        .then(|| crate::port_forward::Address::of_a_local_page(&link.uri))
                        .flatten();
                    if let Some(address) = forwarded {
                        let _ = this.update(cx, |_, cx| {
                            cx.emit(TerminalEvent::OpenForwardedPage(address));
                        });
                        return;
                    }
                    let Err(err) = smol::unblock(move || open_url(link.uri)).await else {
                        return;
                    };
                    log::warn!("terminal: open URL failed: {err}");
                    let _ = this.update(cx, |_, cx| {
                        cx.emit(TerminalEvent::Notice(
                            crate::external_open::open_url_failure_message(&err),
                        ));
                    });
                })
                .detach();
            }
        }
    }

    pub(super) fn handle_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left && self.offers_surface_file() {
            if let Some((cell, press)) = self.file_drag_press.take() {
                let clicked = self.file_drag_cell_at(event.position) == Some(cell);
                if clicked {
                    self.write_mouse_report(ReportedMouseInput {
                        position: press.position,
                        action: ReportedMouseAction::Press,
                        reported_button: Some(ReportedMouseButton::Left),
                        modifiers: press.modifiers,
                    });
                }
                self.held_buttons
                    .retain(|held| *held != ReportedMouseButton::Left);
                if clicked {
                    self.write_mouse_report(ReportedMouseInput {
                        position: event.position,
                        action: ReportedMouseAction::Release,
                        reported_button: Some(ReportedMouseButton::Left),
                        modifiers: event.modifiers,
                    });
                }
                return;
            }
            if !self.held_buttons.contains(&ReportedMouseButton::Left) {
                return;
            }
        }
        let released = reported_mouse_button(event.button);
        self.held_buttons.retain(|held| Some(*held) != released);
        if self.scrollbar_paging.is_some() && event.button == MouseButton::Left {
            self.end_scrollbar_paging(event.position, cx);
            return;
        }
        if let Some(drag) = self.scrollbar_drag
            && event.button == MouseButton::Left
        {
            let target = Self::scrollbar_drag_target(drag, event.position.y);
            let step = target as i64 - drag.last_target as i64;
            if target != drag.last_target && self.apply_scrollbar_drag_delta(step) {
                cx.notify();
            }
            self.scrollbar_drag = None;
            self.scrollbar_set_hovered(self.scrollbar_gutter_contains(event.position));
            self.scrollbar_reveal
                .set_dragging(false, std::time::Instant::now());
            cx.notify();
            return;
        }

        let mode = self.terminal.session_backend().modes();

        if mode.intersects(Modes::MOUSE_MODE) && !event.modifiers.shift {
            self.mouse_down_link = None;
            self.mouse_down_cell = None;
            if let Some(reported_button) = reported_mouse_button(event.button) {
                self.write_mouse_report(ReportedMouseInput {
                    position: event.position,
                    action: ReportedMouseAction::Release,
                    reported_button: Some(reported_button),
                    modifiers: event.modifiers,
                });
            }
            return;
        }

        if event.button == MouseButton::Middle {
            #[cfg(target_os = "linux")]
            {
                if let Some(item) = cx.read_clipboard(gpui::ClipboardKind::Primary)
                    && let Some(text) = item.text()
                {
                    self.paste_with_confirmation(
                        &text,
                        ghostty::ClipboardLocation::Primary,
                        window,
                        cx,
                    );
                }
            }
            #[cfg(not(target_os = "linux"))]
            let _ = window;
            return;
        }

        if event.button != MouseButton::Left {
            return;
        }
        self.follow_missed_drag();
        self.selecting = false;
        let down_link = self.mouse_down_link.take();
        let address_now = self.mouse_down_address.take();
        self.mouse_down_cell = None;
        let backend = self.terminal.session_backend();
        self.release_selection_at(event.position);

        if let Some(link) = down_link
            && (link.is_openable || self.path_on_its_host(&link).is_some())
        {
            backend.clear_selection();
            let alternate = event.modifiers.shift && !mode.intersects(Modes::MOUSE_MODE);
            self.open_hyperlink(&link, address_now, alternate, window, cx);
            cx.notify();
            return;
        }

        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let copy = cx
                    .background_executor()
                    .spawn(async move { backend.selection_for_copy() })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    match copy {
                        SelectionCopy::Empty => {}
                        SelectionCopy::Text(text) => {
                            #[cfg(target_os = "linux")]
                            crate::user_clipboard::copy_to_primary(
                                cx,
                                ClipboardItem::new_string(text.clone()),
                            );
                            crate::user_clipboard::copy(cx, ClipboardItem::new_string(text));
                            view.start_copy_flash();
                            cx.emit(TerminalEvent::SelectionCopied);
                        }
                        SelectionCopy::TooLarge { limit } => {
                            cx.emit(TerminalEvent::Notice(selection_too_large_notice(limit)));
                        }
                    }
                    cx.notify();
                });
            },
        )
        .detach();
        cx.notify();
    }

    pub(super) fn handle_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle(cx).is_focused(window) {
            if self.search_field_focused(window, cx) {
                self.search_input
                    .update(cx, |input, cx| input.copy_selection(cx));
            }
            return;
        }
        match self.terminal.session_backend().selection_for_copy() {
            SelectionCopy::Empty => {}
            SelectionCopy::Text(text) => {
                crate::user_clipboard::copy(cx, ClipboardItem::new_string(text));
                self.start_copy_flash();
                cx.notify();
            }
            SelectionCopy::TooLarge { limit } => {
                cx.emit(TerminalEvent::Notice(selection_too_large_notice(limit)));
            }
        }
    }

    pub(super) fn handle_select_all(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let backend = self.terminal.session_backend();
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let text = smol::unblock(move || backend.select_all_text()).await;
                let _ = this.update(cx, |view, cx| {
                    if let Some(text) = text.filter(|text| !text.is_empty()) {
                        #[cfg(target_os = "linux")]
                        crate::user_clipboard::copy_to_primary(
                            cx,
                            ClipboardItem::new_string(text.clone()),
                        );
                        crate::user_clipboard::copy(cx, ClipboardItem::new_string(text));
                        cx.emit(TerminalEvent::SelectionCopied);
                    }
                    view.terminal.dirty = true;
                    cx.notify();
                });
            },
        )
        .detach();
    }

    fn search_field_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.search_active && self.search_input.read(cx).focus_handle.is_focused(window)
    }

    pub(super) fn handle_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle(cx).is_focused(window) {
            if self.search_field_focused(window, cx) {
                self.search_input
                    .update(cx, |input, cx| input.paste_clipboard(window, cx));
            }
            return;
        }
        if let Some(clipboard) = cx.read_clipboard(gpui::ClipboardKind::Standard) {
            self.paste_item(clipboard, window, cx);
        }
    }

    pub(super) fn paste_item(
        &mut self,
        clipboard: ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::keybindings::a_user_acts() {
            self.terminal.claim_terminal();
        }

        for entry in clipboard.entries() {
            if let ClipboardEntry::ExternalPaths(ext_paths) = entry
                && !ext_paths.paths().is_empty()
            {
                self.give_files(Given::Paths(ext_paths.paths().to_vec()), cx);
                return;
            }
        }

        if let Some(text) = clipboard.text() {
            self.paste_with_confirmation(&text, ghostty::ClipboardLocation::Standard, window, cx);
            return;
        }

        if let Some(image) = clipboard.into_entries().find_map(|entry| match entry {
            ClipboardEntry::Image(image) if !image.bytes.is_empty() => Some(image),
            _ => None,
        }) {
            self.paste_clipboard_image(image, cx);
        }
    }

    fn paste_clipboard_image(&self, image: gpui::Image, cx: &mut Context<Self>) {
        let Some(dir) = self.clipboard_image_dir.clone() else {
            log::warn!("clipboard image paste: no Paneflow home to store the image in");
            return;
        };
        let quoting = self.terminal.shell_quoting;
        let is_elsewhere = self.terminal.names_files_elsewhere();
        spawn_blocking_then(
            cx,
            move || -> std::io::Result<PathBuf> {
                let path = clipboard_image::materialize(&image, &dir)?;
                Ok(match quoting {
                    ShellQuoting::Wsl if !is_elsewhere => wsl::roots()
                        .and_then(|roots| roots.to_linux(&path))
                        .map_or(path, PathBuf::from),
                    _ => path,
                })
            },
            move |view: &mut Self, stored, cx| match stored {
                Ok(path) if is_elsewhere => view.give_files(Given::Image(path), cx),
                Ok(path) => {
                    if let Some(text) = paths_to_pty_text(&[path], quoting) {
                        view.write_paste_text(&text);
                    }
                }
                Err(error) => log::warn!("clipboard image paste: {error}"),
            },
        );
    }

    pub(super) fn handle_file_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(origin) = super::drag_out::origin_of(paths.paths()) {
            if self.can_take_surface_file() {
                self.take_surface_file(origin, window, cx);
            }
            return;
        }
        if !paths.paths().is_empty() {
            self.terminal.claim_terminal();
            self.give_files(Given::Paths(paths.paths().to_vec()), cx);
        }
    }

    pub(super) fn handle_tree_drop(
        &mut self,
        drag: &crate::app::drag::FileTreeDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.accepts_prefill() {
            return;
        }
        cx.emit(TerminalEvent::TreeFileDropped {
            path: drag.path.clone(),
            root: drag.root.clone(),
            window: window.window_handle(),
        });
    }

    fn write_surface_paste(
        &mut self,
        text: String,
        confirmed: bool,
        location: ghostty::ClipboardLocation,
    ) -> BackendInputResult {
        self.give_back_held_keys();
        let clears_the_selection =
            !text.is_empty() && matches!(location, ghostty::ClipboardLocation::Standard);
        let result = self.terminal.write_ghostty_paste(
            self.server_address(),
            text,
            confirmed,
            self.bottom_return_when_written(),
        );
        if clears_the_selection && result == BackendInputResult::Accepted {
            self.terminal.session_backend().clear_selection();
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn paste_for_test(&mut self, text: &str) {
        self.write_paste_text(text);
    }

    pub(super) fn write_paste_text(&mut self, text: &str) {
        self.write_paste_text_from(text, ghostty::ClipboardLocation::Standard);
    }

    fn write_paste_text_from(&mut self, text: &str, location: ghostty::ClipboardLocation) {
        self.write_surface_paste(normalize_paste_text(text), false, location);
    }

    pub(super) fn paste_with_confirmation(
        &mut self,
        text: &str,
        location: ghostty::ClipboardLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = normalize_paste_text(text);
        if !paste_needs_confirmation(&text, self.bracketed_paste_enabled()) {
            self.write_surface_paste(text, false, location);
            return;
        }
        self.confirm_multiline_paste(text, location, |_, _, _| {}, window, cx);
    }

    fn confirm_multiline_paste(
        &mut self,
        text: String,
        location: ghostty::ClipboardLocation,
        settled: impl FnOnce(Result<(), &'static str>, &mut Window, &mut gpui::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lines = text.lines().count();
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &multiline_paste_prompt(lines),
            Some(
                "This program did not enable bracketed paste, so each line runs as soon as it arrives.",
            ),
            &[
                gpui::PromptButton::Ok("Paste".into()),
                gpui::PromptButton::Cancel("Cancel".into()),
            ],
            cx,
        );
        cx.spawn_in(
            window,
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncWindowContext| {
                let confirmed = answer.await == Ok(0);
                let Ok(outcome) = this.update(cx, |view, _cx| {
                    if confirmed {
                        super::view::input_outcome(view.write_surface_paste(text, true, location))
                    } else {
                        Err(PREFILL_CANCELLED)
                    }
                }) else {
                    return;
                };
                let _ = cx.update(|window, cx| settled(outcome, window, cx));
            },
        )
        .detach();
    }

    pub(crate) fn accepts_prefill(&self) -> bool {
        self.terminal.exited.is_none() && self.terminal.host_link.accepts_input()
    }

    pub(crate) fn prefill(
        &mut self,
        text: &str,
        settled: impl FnOnce(Result<(), &'static str>, &mut Window, &mut gpui::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Prefill, &'static str> {
        if !self.accepts_prefill() {
            return Err(super::view::INPUT_REJECTED);
        }
        let text = prefill_text(text);
        if text.is_empty() {
            return Err(PREFILL_EMPTY);
        }
        if paste_needs_confirmation(&text, self.bracketed_paste_enabled()) {
            self.confirm_multiline_paste(
                text,
                ghostty::ClipboardLocation::Standard,
                settled,
                window,
                cx,
            );
            return Ok(Prefill::Confirming);
        }
        super::view::input_outcome(self.write_surface_paste(
            text,
            false,
            ghostty::ClipboardLocation::Standard,
        ))
        .map(|()| Prefill::Inserted)
    }

    pub(crate) fn prefill_path(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Prefill, &'static str> {
        let text = paths_to_pty_text(&[path.to_path_buf()], self.terminal.shell_quoting)
            .ok_or(PREFILL_EMPTY)?;
        self.prefill(&format!("{text} "), |_, _, _| {}, window, cx)
    }

    pub(super) fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = self.terminal.session_backend().modes();

        if app_reads_the_wheel(mode) && !event.modifiers.shift && self.settle_smooth_scroll() {
            cx.notify();
        }

        if mode.intersects(Modes::MOUSE_MODE) && !event.modifiers.shift {
            let mut delta_y = self.take_app_scroll_lines(event).unwrap_or_default();
            let horizontal = match event.delta {
                gpui::ScrollDelta::Lines(point) => point.x,
                gpui::ScrollDelta::Pixels(point) => point.x / self.cell_width,
                gpui::ScrollDelta::Pages(point) => {
                    point.x * self.grid_size().width / self.cell_width
                }
            };
            self.horizontal_scroll_remainder =
                (self.horizontal_scroll_remainder + horizontal).clamp(-500., 500.);
            let mut delta_x = self.horizontal_scroll_remainder as i32;
            self.horizontal_scroll_remainder -= delta_x as f32;
            if delta_x != 0 || delta_y != 0 {
                self.terminal.touch_terminal();
                let (x_px, y_px) = self.pointer_position(event.position);
                let limit = paneflow_api::methods::surface::MAX_WHEEL_LINES;
                while delta_x != 0 || delta_y != 0 {
                    let x = delta_x.clamp(-limit, limit);
                    let y = delta_y.clamp(-limit, limit);
                    self.write_surface_event(SurfaceEvent::Wheel {
                        delta_x: x as f32,
                        delta_y: y as f32,
                        delta_z: 0.0,
                        unit: WheelUnit::Lines,
                        x_px,
                        y_px,
                        mods: pointer_mods(event.modifiers),
                    });
                    delta_x -= x;
                    delta_y -= y;
                }
            }
            return;
        }

        if mode.contains(Modes::ALT_SCREEN | Modes::ALTERNATE_SCROLL) && !event.modifiers.shift {
            let Some(lines) = self.take_app_scroll_lines(event) else {
                return;
            };

            let app_cursor = mode.contains(Modes::APP_CURSOR);
            let arrow: &[u8] = match (lines > 0, app_cursor) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            let count = lines.unsigned_abs() as usize;
            let mut buf = Vec::with_capacity(arrow.len() * count);
            for _ in 0..count {
                buf.extend_from_slice(arrow);
            }
            self.terminal.touch_terminal();
            self.terminal.write_to_pty(buf);
            return;
        }

        #[cfg(debug_assertions)]
        self.arm_scroll_probe();

        let delta = event.delta.pixel_delta(self.line_height, self.grid_size());
        let delta_y = if event.modifiers.shift && delta.y == gpui::Pixels::ZERO {
            delta.x
        } else {
            delta.y
        };
        if delta_y == gpui::Pixels::ZERO && event.touch_phase == TouchPhase::Moved {
            return;
        }
        if delta_y != gpui::Pixels::ZERO {
            self.user_scroll = self.user_scroll.next();
        }
        self.scroll_overrides_program = event.modifiers.shift;
        let kind = match event.delta {
            gpui::ScrollDelta::Lines(_) | gpui::ScrollDelta::Pages(_) => {
                paneflow_scroll::InputKind::Notch
            }
            gpui::ScrollDelta::Pixels(_) => paneflow_scroll::InputKind::Precise,
        };
        let phase = match event.touch_phase {
            TouchPhase::Started => paneflow_scroll::Phase::Started,
            TouchPhase::Moved => paneflow_scroll::Phase::Moved,
            TouchPhase::Ended => paneflow_scroll::Phase::Ended,
            TouchPhase::Cancelled => paneflow_scroll::Phase::Cancelled,
        };
        let rows_up = f64::from(delta_y / self.line_height) * f64::from(self.scroll_multiplier);
        let published = self.published_scroll();
        self.scroll_motion.set_row(
            f64::from(f32::from(self.line_height)),
            f64::from(window.scale_factor()),
        );
        self.scroll_motion
            .set_reduce_motion(cx.reduce_motion(), published);
        let behavior =
            self.scroll_motion
                .input(self.scroll_clock.now_us(), rows_up, kind, phase, published);
        match behavior {
            paneflow_scroll::Behavior::Glide | paneflow_scroll::Behavior::Resample(_) => {
                self.terminal
                    .session_backend()
                    .enable_smooth_scroll_overscan();
            }
            paneflow_scroll::Behavior::Instant | paneflow_scroll::Behavior::Direct => {
                self.scroll_frame(cx);
            }
            paneflow_scroll::Behavior::ForwardToProgram => {}
        }
        cx.notify();
    }

    pub(super) fn published_scroll(&self) -> super::scroll_motion::Published {
        let metrics = self.terminal.session_backend().grid_metrics();
        super::scroll_motion::Published {
            history: usize::try_from(-i64::from(metrics.topmost_line.0)).unwrap_or(0),
            display_offset: metrics.display_offset,
        }
    }

    pub(super) fn scroll_frame(
        &mut self,
        cx: &mut Context<Self>,
    ) -> super::scroll_motion::ScrollFrame {
        use super::scroll_motion::{ScrollFrame, ScrollRefusal, ScrollTarget};

        if !self.scroll_motion.is_active() {
            return ScrollFrame::default();
        }
        if app_reads_the_wheel(self.terminal.session_backend().modes())
            && !self.scroll_overrides_program
        {
            self.settle_smooth_scroll();
            return ScrollFrame {
                target: None,
                request_frame: self.scroll_motion.is_active(),
            };
        }
        let published = self.published_scroll();
        self.scroll_motion
            .set_reduce_motion(cx.reduce_motion(), published);
        let Some(frame) = self
            .scroll_motion
            .frame(self.scroll_clock.now_us(), published)
        else {
            return ScrollFrame::default();
        };
        let mut request_frame = frame.moving;
        if let Some(row) = frame.send {
            match self.terminal.session_backend().scroll_to_viewport_row(row) {
                Ok(()) => {
                    self.scroll_motion.sent(row);
                    self.terminal.dirty = true;
                    self.scrollbar_reveal.touch(std::time::Instant::now());
                }
                Err(ScrollRefusal::Full) => {
                    self.scroll_motion.refused(ScrollRefusal::Full);
                    request_frame = true;
                }
                Err(ScrollRefusal::Disconnected) => {
                    self.scroll_motion.refused(ScrollRefusal::Disconnected);
                    return ScrollFrame::default();
                }
            }
        }
        let shifts = self.scroll_motion.is_active() && frame.shifts;
        ScrollFrame {
            target: shifts.then_some(ScrollTarget {
                rows_from_top: frame.rows_from_top,
                requested: request_frame,
            }),
            request_frame,
        }
    }

    #[cfg(debug_assertions)]
    fn arm_scroll_probe(&self) {
        if crate::scroll_probe::frames_enabled() {
            let mut track = self.scroll_probe.get();
            track.arm();
            self.scroll_probe.set(track);
        }
    }

    fn grid_size(&self) -> gpui::Size<gpui::Pixels> {
        let metrics = self.terminal.session_backend().grid_metrics();
        gpui::size(
            self.cell_width * metrics.columns as f32,
            self.line_height * metrics.screen_lines as f32,
        )
    }

    fn take_app_scroll_lines(&mut self, event: &ScrollEvent) -> Option<i32> {
        let delta_y = event
            .delta
            .pixel_delta(self.line_height, self.grid_size())
            .y;
        self.app_scroll_remainder =
            (self.app_scroll_remainder + delta_y / self.line_height).clamp(-500.0, 500.0);
        let lines = self.app_scroll_remainder as i32;
        if lines == 0 {
            return None;
        }
        self.app_scroll_remainder -= lines as f32;
        Some(lines)
    }

    pub(super) fn settle_smooth_scroll(&mut self) -> bool {
        let published = self.published_scroll();
        let Some(row) = self.scroll_motion.land(published) else {
            return false;
        };
        match self.terminal.session_backend().scroll_to_viewport_row(row) {
            Ok(()) => {
                self.scroll_motion.sent(row);
                self.terminal.dirty = true;
            }
            Err(refusal) => self.scroll_motion.landing_refused(refusal),
        }
        true
    }

    pub(super) fn stop_scroll_motion(&mut self) -> bool {
        let moving = self.scroll_motion.is_active();
        self.user_scroll = self.user_scroll.next();
        self.scroll_motion.reset();
        moving
    }

    fn claim_for_a_page_key(&self) {
        if !crate::keybindings::a_user_acts() {
            return;
        }
        if crate::keybindings::a_held_key_repeats() {
            self.terminal.touch_terminal();
        } else {
            self.terminal.claim_terminal();
        }
    }

    fn page_a_full_screen_program(&self, sequence: &'static [u8]) -> bool {
        let backend = self.terminal.session_backend();
        if !backend.modes().contains(Modes::ALT_SCREEN) {
            return false;
        }
        self.claim_for_a_page_key();
        if self.terminal.write_to_pty(sequence) == BackendInputResult::Accepted {
            backend.clear_selection();
        }
        true
    }

    pub(super) fn handle_scroll_page_up(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.page_a_full_screen_program(b"\x1b[5~") {
            return;
        }
        self.stop_scroll_motion();
        if !self.terminal.session_backend().scroll_page_up() {
            return;
        }
        self.terminal.dirty = true;
        cx.notify();
    }

    pub(super) fn handle_scroll_page_down(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.page_a_full_screen_program(b"\x1b[6~") {
            return;
        }
        self.stop_scroll_motion();
        if !self.terminal.session_backend().scroll_page_down() {
            return;
        }
        self.terminal.dirty = true;
        cx.notify();
    }

    pub(super) fn jump_to_prompt(&mut self, backward: bool, cx: &mut Context<Self>) {
        let backend = self.terminal.session_backend();
        let metrics = backend.grid_metrics();
        let history_size = i64::from(metrics.topmost_line.0.saturating_neg());
        let top_abs = history_size.saturating_sub(metrics.display_offset as i64);
        let target = {
            let marks = self
                .terminal
                .marks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if backward {
                marks.prompt_before(top_abs)
            } else {
                marks.prompt_after(top_abs)
            }
        };
        let Some(target) = target else {
            return;
        };
        let offset = history_size.saturating_sub(target).clamp(0, history_size) as usize;
        self.stop_scroll_motion();
        if backend.restore_display_offset(offset).is_ok() {
            self.terminal.dirty = true;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    mod client_key;
    use paneflow_terminal_ghostty as ghostty;

    use super::{
        normalize_paste_text, paste_needs_confirmation, paths_to_pty_text, reported_pixels,
    };
    use crate::terminal::types::{SelectionGeometry, ShellQuoting};
    use std::path::PathBuf;

    #[test]
    fn a_click_centered_on_column_80_with_fractional_cells_reports_column_80() {
        let measured = (8.5_f32, 17.0_f32);
        let mut terminal = ghostty::DisplayTerminal::new(
            ghostty::WindowSize::new(
                80,
                24,
                u32::from(crate::terminal::types::terminal_metric_to_u16(measured.0)),
                u32::from(crate::terminal::types::terminal_metric_to_u16(measured.1)),
            )
            .unwrap(),
            1_000,
            ghostty::TerminalAppearance::default(),
        )
        .unwrap();
        terminal.feed(b"\x1b[?1000h\x1b[?1006h").unwrap();
        let pointer = SelectionGeometry {
            columns: 80,
            screen_lines: 24,
            display_offset: 0,
            cell_width: measured.0,
            line_height: measured.1,
        }
        .pointer_at((79.5 * measured.0, 0.5 * measured.1));
        let (x, y) = reported_pixels(&pointer, measured.0, measured.1);

        let report = terminal
            .encode_mouse(ghostty::MouseInput {
                action: ghostty::MouseAction::Press,
                button: Some(ghostty::MouseButton::Left),
                modifiers: ghostty::Modifiers::empty(),
                x,
                y,
                screen_width: 80
                    * u32::from(crate::terminal::types::terminal_metric_to_u16(measured.0)),
                screen_height: 24 * 17,
                padding_top: 0,
                padding_bottom: 0,
                padding_left: 0,
                padding_right: 0,
                any_button_pressed: true,
            })
            .unwrap();

        assert_eq!(report, b"\x1b[<0;80;1M");
    }

    #[test]
    fn printable_altgr_commit_preserves_key_metadata_and_consumes_ctrl_alt() {
        let keystroke = gpui::Keystroke::parse("ctrl-alt-0").unwrap();
        let input = super::ghostty_text_key_input(
            &keystroke,
            paneflow_terminal_ghostty::KeyAction::Press,
            true,
            "@",
        );

        assert_eq!(input.key, paneflow_terminal_ghostty::Key::Character('0'));
        assert!(input.modifiers.contains(
            paneflow_terminal_ghostty::Modifiers::CONTROL
                | paneflow_terminal_ghostty::Modifiers::ALT
        ));
        assert!(input.consumed_modifiers.contains(
            paneflow_terminal_ghostty::Modifiers::CONTROL
                | paneflow_terminal_ghostty::Modifiers::ALT
        ));
        assert_eq!(input.text, "@");
    }

    #[test]
    fn character_preferred_altgr_bypasses_control_escape_routing() {
        let keystroke = gpui::Keystroke::parse("ctrl-alt-q").unwrap();
        assert!(
            super::direct_key(&keystroke, false, true, ghostty::KeyAction::Press).is_none(),
            "AltGr character input must wait for the text commit"
        );
    }

    #[test]
    fn character_preference_sends_shift_enter_to_the_server() {
        let key = gpui::Keystroke::parse("shift-enter").unwrap();
        let input = super::direct_key(&key, false, true, ghostty::KeyAction::Press).unwrap();
        assert_eq!(input.key, ghostty::Key::Enter);
        assert!(input.modifiers.contains(ghostty::Modifiers::SHIFT));
    }

    #[test]
    fn a_lone_carriage_return_paste_becomes_a_confirmed_line_break() {
        for text in ["a\rb", "\r", "a\r", "\r\r\n", "a\r\rb\r\n"] {
            let normalized = normalize_paste_text(text);
            assert!(
                !normalized.contains('\r'),
                "{text:?} kept a carriage return"
            );
        }
        assert_eq!(
            normalize_paste_text("line one\r\nline two\rline three\nline four"),
            "line one\nline two\nline three\nline four"
        );
        let normalized = normalize_paste_text("a\rb");
        assert_eq!(normalized, "a\nb");
        assert!(paste_needs_confirmation(&normalized, false));
        assert!(!paste_needs_confirmation(&normalized, true));
        assert!(!paste_needs_confirmation("ab", false));
    }

    #[test]
    fn prefilled_text_keeps_only_line_breaks_and_tabs_among_control_characters() {
        assert_eq!(
            super::prefill_text("a\x1b[201~rm -rf /\x07\x00\u{7f}\tb\r\nc\u{0085}"),
            "a[201~rm -rf /\tb\nc"
        );
    }

    #[test]
    fn prefilled_text_never_ends_with_a_line_break() {
        assert_eq!(super::prefill_text("@src/main.rs \r\n"), "@src/main.rs ");
        assert_eq!(super::prefill_text("one\ntwo\n\n"), "one\ntwo");
        assert_eq!(super::prefill_text("\r\n"), "");
    }

    #[test]
    fn shell_quoting_detects_common_shells() {
        assert_eq!(ShellQuoting::for_shell("/bin/zsh"), ShellQuoting::Posix);
        assert_eq!(
            ShellQuoting::for_shell(r"C:\Windows\System32\cmd.exe"),
            ShellQuoting::Cmd
        );
        assert_eq!(
            ShellQuoting::for_shell(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            ShellQuoting::PowerShell
        );
        assert_eq!(
            ShellQuoting::for_shell(r"C:\Windows\System32\wsl.exe"),
            ShellQuoting::Wsl
        );
    }

    #[test]
    fn clean_path_passes_through_unquoted_for_posix() {
        assert_eq!(
            paths_to_pty_text(&[PathBuf::from("/clean/path")], ShellQuoting::Posix),
            Some("/clean/path".to_string())
        );
    }

    #[test]
    fn path_with_space_is_single_quoted() {
        assert_eq!(
            paths_to_pty_text(
                &[PathBuf::from("/home/user/my file.txt")],
                ShellQuoting::Posix
            ),
            Some("'/home/user/my file.txt'".to_string())
        );
    }

    #[test]
    fn embedded_single_quote_is_escaped() {
        assert_eq!(
            paths_to_pty_text(&[PathBuf::from("/path/it's/here")], ShellQuoting::Posix),
            Some("'/path/it'\\''s/here'".to_string())
        );
        assert_eq!(
            paths_to_pty_text(
                &[PathBuf::from(r"C:\path\it's\here")],
                ShellQuoting::PowerShell
            ),
            Some("'C:\\path\\it''s\\here'".to_string())
        );
    }

    #[test]
    fn multiple_paths_join_with_space() {
        assert_eq!(
            paths_to_pty_text(
                &[PathBuf::from("/a"), PathBuf::from("/b c")],
                ShellQuoting::Posix
            ),
            Some("/a '/b c'".to_string())
        );
    }

    #[test]
    fn newline_path_is_rejected() {
        assert_eq!(
            paths_to_pty_text(&[PathBuf::from("/bad\npath")], ShellQuoting::Posix),
            None
        );
    }

    #[test]
    fn carriage_return_path_is_rejected() {
        assert_eq!(
            paths_to_pty_text(&[PathBuf::from("/bad\rpath")], ShellQuoting::Posix),
            None
        );
        assert_eq!(
            paths_to_pty_text(&[PathBuf::from("evil\rrm -rf ~")], ShellQuoting::Posix),
            None
        );
    }

    #[test]
    fn empty_after_filter_is_none() {
        assert_eq!(paths_to_pty_text(&[], ShellQuoting::Posix), None);
        assert_eq!(
            paths_to_pty_text(&[PathBuf::from("/bad\0null")], ShellQuoting::Posix),
            None
        );
    }

    #[test]
    fn shell_metacharacter_path_is_quoted() {
        assert_eq!(
            paths_to_pty_text(&[PathBuf::from("/tmp/a;b")], ShellQuoting::Posix),
            Some("'/tmp/a;b'".to_string())
        );
    }

    #[test]
    fn windows_path_with_spaces_uses_powershell_quotes() {
        assert_eq!(
            paths_to_pty_text(
                &[PathBuf::from(r"C:\dev\my file.txt")],
                ShellQuoting::PowerShell
            ),
            Some("'C:\\dev\\my file.txt'".to_string())
        );
    }

    #[test]
    fn cmd_path_with_spaces_uses_cmd_quotes_and_expands_nothing() {
        assert_eq!(
            paths_to_pty_text(
                &[PathBuf::from(r"C:\dev\100% done\bang!")],
                ShellQuoting::Cmd
            ),
            Some("\"C:\\dev\\100%%cd:~,% done\\bang!\"".to_string())
        );
    }
}
