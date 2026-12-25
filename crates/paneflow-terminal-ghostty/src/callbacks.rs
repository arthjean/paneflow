use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use paneflow_libghostty_sys as sys;

use crate::handles::{OwnedHandle, check, create};
use crate::{BackendEvent, ColorScheme, Overscan, RenderHold, Result, WindowSize};

const MAX_PENDING_WRITE_PTY_BYTES: usize = 1024 * 1024;
const MAX_PENDING_CLIPBOARD_EVENTS: usize = 32;
const BELL_INTERVAL: Duration = Duration::from_millis(250);
const MAX_PENDING_NOTIFICATION_EVENTS: usize = 16;
const MAX_PENDING_UNKNOWN_SEQUENCE_EVENTS: usize = 32;
const MAX_PENDING_SEMANTIC_PROMPT_EVENTS: usize = 64;
const PROGRAM_STATUS_QUERY_ANSWER: &[u8] = b"\x1b]7501;?";

const _: sys::GhosttyTerminalWritePtyFn = Some(crate::callback_ffi::write_pty);
const _: sys::GhosttyTerminalBellFn = Some(crate::callback_ffi::bell);
const _: sys::GhosttyTerminalEnquiryFn = Some(crate::callback_ffi::enquiry);
const _: sys::GhosttyTerminalXtversionFn = Some(crate::callback_ffi::xtversion);
const _: sys::GhosttyTerminalTitleChangedFn = Some(crate::callback_ffi::title_changed);
const _: sys::GhosttyTerminalPwdChangedFn = Some(crate::callback_ffi::pwd_changed);
const _: sys::GhosttyTerminalClipboardWriteFn = Some(crate::callback_ffi::clipboard_write);
const _: sys::GhosttyTerminalProgressReportFn = Some(crate::callback_ffi::progress_report);
const _: sys::GhosttyTerminalSizeFn = Some(crate::callback_ffi::size);
const _: sys::GhosttyTerminalColorSchemeFn = Some(crate::callback_ffi::color_scheme);
const _: sys::GhosttyTerminalDeviceAttributesFn = Some(crate::callback_ffi::device_attributes);
const _: sys::GhosttyTerminalDesktopNotificationFn = Some(crate::callback_ffi::desktop_notification);
const _: sys::GhosttyTerminalUnknownSequenceFn = Some(crate::callback_ffi::unknown_sequence);
const _: sys::GhosttyTerminalClipboardReadFn = Some(crate::callback_ffi::clipboard_read);
const _: sys::GhosttyTerminalProgramStatusFn = Some(crate::callback_ffi::program_status);
const _: sys::GhosttyTerminalSemanticPromptFn = Some(crate::callback_ffi::semantic_prompt);
const _: sys::GhosttyTerminalResetFn = Some(crate::callback_ffi::reset);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RenderSlot {
    #[default]
    Main,
    LiveDuringHold,
}

unsafe fn new_render_state(
    operation: &'static str,
    allocator: *const sys::GhosttyAllocator,
    overscan: Overscan,
) -> Result<OwnedHandle<sys::GhosttyRenderState>> {
    let handle = unsafe {
        create(
            operation,
            allocator,
            sys::ghostty_render_state_new,
            sys::ghostty_render_state_free,
        )?
    };
    if overscan != Overscan::default() {
        crate::snapshot_ffi::set_render_overscan(handle.raw(), overscan)?;
    }
    Ok(handle)
}

type RenderHoldFn = unsafe extern "C" fn(sys::GhosttyTerminal, *mut c_void, bool);

const _: fn(sys::GhosttyTerminalRenderHoldFn) -> Option<RenderHoldFn> = std::convert::identity;
const _: RenderHoldFn = crate::callback_ffi::render_hold;

pub(crate) struct CallbackState {
    events: RefCell<VecDeque<BackendEvent>>,
    pending_write_pty_bytes: Cell<usize>,
    pending_clipboard_events: Cell<usize>,
    last_bell_at: Cell<Option<Instant>>,
    pending_notification_events: Cell<usize>,
    pending_unknown_sequence_events: Cell<usize>,
    pending_semantic_prompt_events: Cell<usize>,
    program_status: RefCell<crate::program_status::ProgramStatusRecords>,
    recent_requests: RefCell<crate::RecentRequests>,
    keeps_recent_requests: Cell<bool>,
    size: Cell<WindowSize>,
    color_scheme: Cell<ColorScheme>,
    program_facts: RefCell<crate::ProgramFacts>,
    allocator: *const sys::GhosttyAllocator,
    overscan_request: Cell<Overscan>,
    main_render_state: RefCell<OwnedHandle<sys::GhosttyRenderState>>,
    main_missed_terminal_dirt: Cell<bool>,
    live_during_hold_render_state: RefCell<Option<OwnedHandle<sys::GhosttyRenderState>>>,
    rendered_scrollbar: Cell<Option<sys::GhosttyTerminalScrollbar>>,
    render_hold: Cell<Option<RenderHold>>,
    render_holds_started: Cell<u64>,
    #[cfg(test)]
    pub(crate) panic_next: Cell<bool>,
}

impl CallbackState {
    pub(crate) unsafe fn new(
        size: WindowSize,
        color_scheme: ColorScheme,
        allocator: *const sys::GhosttyAllocator,
    ) -> Result<Self> {
        let main_render_state =
            unsafe { new_render_state("render_state_new", allocator, Overscan::default())? };
        let live_during_hold_render_state = unsafe {
            new_render_state(
                "render_state_new_live_during_hold",
                allocator,
                Overscan::default(),
            )?
        };
        Ok(Self {
            events: RefCell::new(VecDeque::new()),
            pending_write_pty_bytes: Cell::new(0),
            pending_clipboard_events: Cell::new(0),
            last_bell_at: Cell::new(None),
            pending_notification_events: Cell::new(0),
            pending_unknown_sequence_events: Cell::new(0),
            pending_semantic_prompt_events: Cell::new(0),
            program_status: RefCell::new(crate::program_status::ProgramStatusRecords::default()),
            recent_requests: RefCell::new(crate::RecentRequests::default()),
            keeps_recent_requests: Cell::new(false),
            size: Cell::new(size),
            color_scheme: Cell::new(color_scheme),
            program_facts: RefCell::new(crate::ProgramFacts::default()),
            allocator,
            overscan_request: Cell::new(Overscan::default()),
            main_render_state: RefCell::new(main_render_state),
            main_missed_terminal_dirt: Cell::new(false),
            live_during_hold_render_state: RefCell::new(Some(live_during_hold_render_state)),
            rendered_scrollbar: Cell::new(None),
            render_hold: Cell::new(None),
            render_holds_started: Cell::new(0),
            #[cfg(test)]
            panic_next: Cell::new(false),
        })
    }

    pub(crate) fn render_state(&self) -> sys::GhosttyRenderState {
        self.main_render_state.borrow().raw()
    }

    pub(crate) fn set_overscan_request(&self, overscan: Overscan) -> Result<()> {
        crate::snapshot_ffi::set_render_overscan(self.render_state(), overscan)?;
        if let Some(live) = self.live_during_hold_render_state.borrow().as_ref() {
            crate::snapshot_ffi::set_render_overscan(live.raw(), overscan)?;
        }
        self.overscan_request.set(overscan);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn holds_live_during_hold_render_state(&self) -> bool {
        self.live_during_hold_render_state.borrow().is_some()
    }

    pub(crate) fn claim_terminal_dirt(&self, slot: RenderSlot) -> Result<sys::GhosttyRenderState> {
        match slot {
            RenderSlot::Main => {
                if self.main_missed_terminal_dirt.get() {
                    *self.main_render_state.borrow_mut() = unsafe {
                        new_render_state(
                            "render_state_new_after_missed_dirt",
                            self.allocator,
                            self.overscan_request.get(),
                        )?
                    };
                    self.main_missed_terminal_dirt.set(false);
                    self.live_during_hold_render_state.borrow_mut().take();
                }
                Ok(self.render_state())
            }
            RenderSlot::LiveDuringHold => {
                let mut live = self.live_during_hold_render_state.borrow_mut();
                let raw = match live.as_ref() {
                    Some(handle) => handle.raw(),
                    None => {
                        let handle = unsafe {
                            new_render_state(
                                "render_state_new_live_during_hold",
                                self.allocator,
                                self.overscan_request.get(),
                            )?
                        };
                        let raw = handle.raw();
                        *live = Some(handle);
                        raw
                    }
                };
                self.main_missed_terminal_dirt.set(true);
                Ok(raw)
            }
        }
    }

    pub(crate) fn render_hold(&self) -> Option<RenderHold> {
        self.render_hold.get()
    }

    pub(crate) fn rendered_scrollbar(&self) -> Option<sys::GhosttyTerminalScrollbar> {
        self.rendered_scrollbar.get()
    }

    pub(crate) fn record_rendered_scrollbar(&self, scrollbar: sys::GhosttyTerminalScrollbar) {
        self.rendered_scrollbar.set(Some(scrollbar));
    }

    pub(crate) fn begin_render_hold(&self, terminal: sys::GhosttyTerminal) {
        let Ok(render_state) = self.claim_terminal_dirt(RenderSlot::Main) else {
            self.render_hold.set(None);
            return;
        };
        let captured = unsafe { sys::ghostty_render_state_update(render_state, terminal) };
        if captured != sys::GhosttyResult_GHOSTTY_SUCCESS {
            self.render_hold.set(None);
            return;
        }
        self.rendered_scrollbar
            .set(crate::snapshot_ffi::terminal_scrollbar(terminal).ok());
        let generation = self.render_holds_started.get().wrapping_add(1);
        self.render_holds_started.set(generation);
        self.render_hold.set(Some(RenderHold {
            started_at: Instant::now(),
            generation,
        }));
    }

    pub(crate) fn end_render_hold(&self) {
        self.render_hold.set(None);
    }

    pub(crate) fn set_size(&self, size: WindowSize) {
        self.size.set(size);
    }

    pub(crate) fn size(&self) -> WindowSize {
        self.size.get()
    }

    pub(crate) fn color_scheme(&self) -> ColorScheme {
        self.color_scheme.get()
    }

    pub(crate) fn set_color_scheme(&self, color_scheme: ColorScheme) {
        self.color_scheme.set(color_scheme);
    }

    pub(crate) fn push_working_directory(&self, cwd: String) {
        if self.program_facts.borrow().working_directory.as_deref() == Some(cwd.as_str()) {
            return;
        }
        self.push(BackendEvent::WorkingDirectory(cwd));
    }

    pub(crate) fn program_facts(&self) -> std::cell::Ref<'_, crate::ProgramFacts> {
        self.program_facts.borrow()
    }

    pub(crate) fn keep_recent_requests(&self) {
        self.keeps_recent_requests.set(true);
    }

    pub(crate) fn recent_requests(&self) -> std::cell::Ref<'_, crate::RecentRequests> {
        self.recent_requests.borrow()
    }

    fn note_request(&self, event: &BackendEvent) {
        if !matches!(
            event,
            BackendEvent::ClipboardStore(_) | BackendEvent::DesktopNotification { .. }
        ) {
            return;
        }
        let mut recent = self.recent_requests.borrow_mut();
        recent.seen += 1;
        if !self.keeps_recent_requests.get() {
            return;
        }
        match event {
            BackendEvent::ClipboardStore(text) => recent.keep_copy(text),
            BackendEvent::DesktopNotification { title, body } => {
                recent.keep_notification(title, body);
            }
            _ => {}
        }
    }

    pub(crate) fn push(&self, event: BackendEvent) {
        self.note_request(&event);
        if matches!(event, BackendEvent::Progress(_)) && self.program_status.borrow().has_reported()
        {
            return;
        }
        self.program_facts.borrow_mut().note(&event);
        let mut events = self.events.borrow_mut();
        match event {
            BackendEvent::WritePty(bytes) => {
                if bytes.starts_with(PROGRAM_STATUS_QUERY_ANSWER) {
                    self.program_status.borrow_mut().mark_capable();
                }
                let pending = self.pending_write_pty_bytes.get();
                let Some(total) = pending.checked_add(bytes.len()) else {
                    push_overflow(&mut events, 1, bytes.len());
                    return;
                };
                if total > MAX_PENDING_WRITE_PTY_BYTES {
                    push_overflow(&mut events, 1, bytes.len());
                    return;
                }
                self.pending_write_pty_bytes.set(total);
                if let Some(BackendEvent::WritePty(pending)) = events.back_mut() {
                    pending.extend_from_slice(&bytes);
                } else {
                    events.push_back(BackendEvent::WritePty(bytes));
                }
            }
            BackendEvent::ClipboardStore(text) => {
                let pending = self.pending_clipboard_events.get();
                if pending >= MAX_PENDING_CLIPBOARD_EVENTS {
                    let replaced = events
                        .iter()
                        .rposition(|event| matches!(event, BackendEvent::ClipboardStore(_)))
                        .and_then(|newest| events.remove(newest));
                    if let Some(BackendEvent::ClipboardStore(replaced)) = replaced {
                        push_overflow(&mut events, 1, replaced.len());
                    }
                } else {
                    self.pending_clipboard_events.set(pending + 1);
                }
                events.push_back(BackendEvent::ClipboardStore(text));
            }
            BackendEvent::Title(title) => {
                events.retain(|event| !matches!(event, BackendEvent::Title(_)));
                events.push_back(BackendEvent::Title(title));
            }
            BackendEvent::WorkingDirectory(cwd) => {
                events.retain(|event| !matches!(event, BackendEvent::WorkingDirectory(_)));
                events.push_back(BackendEvent::WorkingDirectory(cwd));
            }
            BackendEvent::Progress(report) => {
                events.retain(|event| !matches!(event, BackendEvent::Progress(_)));
                events.push_back(BackendEvent::Progress(report));
            }
            BackendEvent::Bell => {
                let now = Instant::now();
                if self
                    .last_bell_at
                    .get()
                    .is_some_and(|last| now.duration_since(last) < BELL_INTERVAL)
                {
                    return;
                }
                self.last_bell_at.set(Some(now));
                events.push_back(BackendEvent::Bell);
            }
            BackendEvent::DesktopNotification { title, body } => {
                let pending = self.pending_notification_events.get();
                if pending >= MAX_PENDING_NOTIFICATION_EVENTS {
                    push_overflow(&mut events, 1, title.len() + body.len());
                } else {
                    self.pending_notification_events.set(pending + 1);
                    events.push_back(BackendEvent::DesktopNotification { title, body });
                }
            }
            BackendEvent::UnknownSequence {
                kind,
                content,
                raw,
                truncated,
            } => {
                let pending = self.pending_unknown_sequence_events.get();
                if pending >= MAX_PENDING_UNKNOWN_SEQUENCE_EVENTS {
                    push_overflow(&mut events, 1, content.len());
                } else {
                    self.pending_unknown_sequence_events.set(pending + 1);
                    events.push_back(BackendEvent::UnknownSequence {
                        kind,
                        content,
                        raw,
                        truncated,
                    });
                }
            }
            event @ BackendEvent::SemanticPrompt { kind, .. } => {
                if kind == crate::SemanticPromptKind::PromptStart {
                    self.program_status.borrow_mut().prompt_started();
                }
                self.admit_semantic_prompt(&mut events, event);
            }
            BackendEvent::Reset => {
                self.program_status.borrow_mut().full_reset();
                events.retain(|event| !is_superseded_by_reset(event));
                self.pending_semantic_prompt_events.set(0);
                events.push_back(BackendEvent::Reset);
            }
            BackendEvent::CallbackPanicked => {
                if !events
                    .iter()
                    .any(|event| matches!(event, BackendEvent::CallbackPanicked))
                {
                    events.push_back(BackendEvent::CallbackPanicked);
                }
            }
            BackendEvent::InputDropped { bytes } => {
                if let Some(BackendEvent::InputDropped { bytes: pending }) = events
                    .iter_mut()
                    .find(|event| matches!(event, BackendEvent::InputDropped { .. }))
                {
                    *pending = pending.saturating_add(bytes);
                } else {
                    events.push_back(BackendEvent::InputDropped { bytes });
                }
            }
            BackendEvent::EffectsOverflow {
                dropped_events,
                dropped_bytes,
            } => push_overflow(&mut events, dropped_events, dropped_bytes),
        }
    }

    fn admit_semantic_prompt(&self, events: &mut VecDeque<BackendEvent>, event: BackendEvent) {
        if events.back() == Some(&event) {
            return;
        }
        let pending = self.pending_semantic_prompt_events.get();
        if pending >= MAX_PENDING_SEMANTIC_PROMPT_EVENTS {
            push_overflow(events, 1, 0);
            return;
        }
        self.pending_semantic_prompt_events.set(pending + 1);
        events.push_back(event);
    }

    pub(crate) fn apply_program_status(&self, report: crate::ProgramStatusReport) {
        let mut records = self.program_status.borrow_mut();
        if crate::program_status::departure_from_r1(&report).is_some() {
            records.drop_departure();
            return;
        }
        records.apply(report);
    }

    pub(crate) fn program_status(
        &self,
    ) -> std::cell::Ref<'_, crate::program_status::ProgramStatusRecords> {
        self.program_status.borrow()
    }

    pub(crate) fn program_status_mut(
        &self,
    ) -> std::cell::RefMut<'_, crate::program_status::ProgramStatusRecords> {
        self.program_status.borrow_mut()
    }

    pub(crate) fn has_events(&self) -> bool {
        !self.events.borrow().is_empty()
    }

    pub(crate) fn keep_facts(
        &self,
        history_clear_pending: bool,
        key_encoder_overrides: crate::input_options::KeyEncoderOverrides,
    ) -> crate::KeptFacts {
        crate::KeptFacts {
            program_status: self.program_status.take(),
            program_facts: self.program_facts.take(),
            recent_requests: self.recent_requests.take(),
            keeps_recent_requests: self.keeps_recent_requests.get(),
            last_bell_at: self.last_bell_at.get(),
            render_holds_started: self.render_holds_started.get(),
            history_clear_pending,
            key_encoder_overrides,
        }
    }

    pub(crate) fn restore_facts(&self, facts: crate::KeptFacts) {
        self.program_status.replace(facts.program_status);
        self.program_facts.replace(facts.program_facts);
        self.recent_requests.replace(facts.recent_requests);
        self.keeps_recent_requests.set(facts.keeps_recent_requests);
        self.last_bell_at.set(facts.last_bell_at);
        self.render_holds_started.set(facts.render_holds_started);
    }

    pub(crate) fn drain(&self) -> Vec<BackendEvent> {
        self.pending_write_pty_bytes.set(0);
        self.pending_clipboard_events.set(0);
        self.pending_notification_events.set(0);
        self.pending_unknown_sequence_events.set(0);
        self.pending_semantic_prompt_events.set(0);
        self.events.borrow_mut().drain(..).collect()
    }
}

fn is_superseded_by_reset(event: &BackendEvent) -> bool {
    matches!(
        event,
        BackendEvent::SemanticPrompt { .. } | BackendEvent::Reset
    )
}

fn push_overflow(events: &mut VecDeque<BackendEvent>, dropped_events: usize, dropped_bytes: usize) {
    if let Some(BackendEvent::EffectsOverflow {
        dropped_events: pending_events,
        dropped_bytes: pending_bytes,
    }) = events
        .iter_mut()
        .find(|event| matches!(event, BackendEvent::EffectsOverflow { .. }))
    {
        *pending_events = pending_events.saturating_add(dropped_events);
        *pending_bytes = pending_bytes.saturating_add(dropped_bytes);
    } else {
        events.push_back(BackendEvent::EffectsOverflow {
            dropped_events,
            dropped_bytes,
        });
    }
}

pub(crate) fn install(terminal: sys::GhosttyTerminal, state: *mut CallbackState) -> Result<()> {
    set(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_USERDATA,
        state.cast(),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_WRITE_PTY,
        crate::callback_ffi::write_pty as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_BELL,
        crate::callback_ffi::bell as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_ENQUIRY,
        crate::callback_ffi::enquiry as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_XTVERSION,
        crate::callback_ffi::xtversion as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_TITLE_CHANGED,
        crate::callback_ffi::title_changed as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_PWD_CHANGED,
        crate::callback_ffi::pwd_changed as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE,
        crate::callback_ffi::clipboard_write as *const (),
    )?;
    let clipboard_max_bytes = crate::callback_ffi::MAX_CLIPBOARD_BYTES;
    set(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE_MAX_BYTES,
        (&raw const clipboard_max_bytes).cast(),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_CLIPBOARD_READ,
        crate::callback_ffi::clipboard_read as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_DESKTOP_NOTIFICATION,
        crate::callback_ffi::desktop_notification as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_UNKNOWN_SEQUENCE,
        crate::callback_ffi::unknown_sequence as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_PROGRESS_REPORT,
        crate::callback_ffi::progress_report as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_SIZE,
        crate::callback_ffi::size as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_COLOR_SCHEME,
        crate::callback_ffi::color_scheme as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_DEVICE_ATTRIBUTES,
        crate::callback_ffi::device_attributes as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_RESET,
        crate::callback_ffi::reset as *const (),
    )?;
    Ok(())
}

pub(crate) fn install_program_status(terminal: sys::GhosttyTerminal) -> Result<()> {
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_PROGRAM_STATUS,
        crate::callback_ffi::program_status as *const (),
    )?;
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_SEMANTIC_PROMPT,
        crate::callback_ffi::semantic_prompt as *const (),
    )
}

pub(crate) fn install_render_hold(terminal: sys::GhosttyTerminal) -> Result<()> {
    set_callback(
        terminal,
        sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_RENDER_HOLD,
        crate::callback_ffi::render_hold as *const (),
    )
}

fn set(
    terminal: sys::GhosttyTerminal,
    option: sys::GhosttyTerminalOption,
    value: *const c_void,
) -> Result<()> {
    let result = unsafe { sys::ghostty_terminal_set(terminal, option, value) };
    check("terminal_set", result)
}

fn set_callback(
    terminal: sys::GhosttyTerminal,
    option: sys::GhosttyTerminalOption,
    callback: *const (),
) -> Result<()> {
    set(terminal, option, callback.cast())
}

pub(crate) unsafe fn with_state(userdata: *mut c_void, f: impl FnOnce(&CallbackState)) {
    if userdata.is_null() {
        return;
    }
    let state = unsafe { &*userdata.cast::<CallbackState>() };
    let result = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(test)]
        if state.panic_next.replace(false) {
            std::panic::resume_unwind(Box::new("forced callback panic"));
        }
        f(state);
    }));
    if result.is_err() {
        state.push(BackendEvent::CallbackPanicked);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> CallbackState {
        unsafe {
            CallbackState::new(
                WindowSize::new(80, 24, 8, 16).unwrap(),
                ColorScheme::Dark,
                std::ptr::null(),
            )
        }
        .unwrap()
    }

    #[test]
    fn callback_panic_is_contained_and_reported() {
        let state = state();
        state.panic_next.set(true);
        unsafe {
            crate::callback_ffi::bell(
                std::ptr::null_mut(),
                (&state as *const CallbackState).cast_mut().cast(),
            )
        };
        assert_eq!(state.drain(), [BackendEvent::CallbackPanicked]);
    }

    #[test]
    fn every_write_pty_callback_queues_its_reply() {
        let state = state();
        let data = b"response";
        for _ in 0..2_000 {
            unsafe {
                crate::callback_ffi::write_pty(
                    std::ptr::null_mut(),
                    (&state as *const CallbackState).cast_mut().cast(),
                    data.as_ptr(),
                    data.len(),
                )
            };
        }
        let drained = state.drain();
        assert!(
            drained
                .iter()
                .all(|event| matches!(event, BackendEvent::WritePty(_))),
            "a write_pty callback queued another event: {drained:?}"
        );
        let written: usize = drained
            .iter()
            .map(|event| match event {
                BackendEvent::WritePty(bytes) => bytes.len(),
                _ => 0,
            })
            .sum();
        assert_eq!(written, 2_000 * data.len());
    }

    #[test]
    fn protocol_replies_are_coalesced_without_an_event_count_limit() {
        let state = state();
        for _ in 0..1_000 {
            state.push(BackendEvent::WritePty(vec![b'x']));
        }

        assert_eq!(state.drain(), [BackendEvent::WritePty(vec![b'x'; 1_000])]);
    }

    #[test]
    fn a_bell_flood_yields_one_bell_per_interval_and_never_overflows() {
        let state = state();
        for _ in 0..10_000 {
            state.push(BackendEvent::Bell);
        }
        assert_eq!(state.drain(), [BackendEvent::Bell]);

        for _ in 0..10_000 {
            state.push(BackendEvent::Bell);
        }
        assert!(state.drain().is_empty());

        let last_bell_at = state.last_bell_at.get().expect("the first bell was recorded");
        state.last_bell_at.set(last_bell_at.checked_sub(BELL_INTERVAL));
        state.push(BackendEvent::Bell);
        assert_eq!(state.drain(), [BackendEvent::Bell]);
    }

    fn done_report(id: usize) -> crate::ProgramStatusReport {
        crate::ProgramStatusReport {
            state: crate::ProgramStatusState::Done,
            kind: None,
            progress: None,
            id: format!("job{id}"),
            app: String::new(),
            title: String::new(),
            message: String::new(),
        }
    }

    #[test]
    fn a_report_flood_is_applied_in_full_and_never_queues_an_event() {
        let state = state();
        for id in 0..10_000 {
            state.apply_program_status(done_report(id));
        }

        assert!(state.drain().is_empty());
        let records = state.program_status();
        assert_eq!(
            records.len(),
            crate::program_status::MAX_PROGRAM_STATUS_RECORDS
        );
        assert_eq!(records.finished(), 10_000);
        assert!(records.get("job9999").is_some());
    }

    #[test]
    fn a_report_past_a_limit_of_r1_is_dropped_whole_by_the_callback() {
        let state = state();
        let mut report = done_report(1);
        report.app = "a".repeat(crate::program_status::MAX_APP_BYTES + 1);
        state.apply_program_status(report);

        assert!(state.program_status().is_empty());
        assert!(!state.program_status().has_reported());
        assert_eq!(state.program_status().dropped_departures(), 1);
    }

    #[test]
    fn a_semantic_prompt_flood_is_bounded_and_overflows_explicitly() {
        let state = state();
        for index in 0..=MAX_PENDING_SEMANTIC_PROMPT_EVENTS {
            state.push(BackendEvent::Title(index.to_string()));
            state.push(BackendEvent::SemanticPrompt {
                kind: crate::SemanticPromptKind::CommandEnd,
                prompt_kind: crate::PromptKind::Primary,
                exit_code: None,
            });
        }
        let events = state.drain();

        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, BackendEvent::SemanticPrompt { .. }))
                .count(),
            MAX_PENDING_SEMANTIC_PROMPT_EVENTS
        );
        assert!(events.contains(&BackendEvent::EffectsOverflow {
            dropped_events: 1,
            dropped_bytes: 0,
        }));
    }

    #[test]
    fn a_repeated_semantic_prompt_is_queued_once() {
        let state = state();
        let prompt = BackendEvent::SemanticPrompt {
            kind: crate::SemanticPromptKind::PromptStart,
            prompt_kind: crate::PromptKind::Primary,
            exit_code: None,
        };
        for _ in 0..100_000 {
            state.push(prompt.clone());
        }
        state.push(BackendEvent::Bell);
        state.push(prompt.clone());

        assert_eq!(
            state.drain(),
            [prompt.clone(), BackendEvent::Bell, prompt]
        );
    }

    #[test]
    fn progress_stops_after_a_status_report_until_a_full_reset() {
        let state = state();
        let forty = BackendEvent::Progress(crate::ProgressReport {
            state: crate::ProgressState::Set,
            percent: Some(40),
        });
        state.push(forty.clone());
        assert_eq!(state.drain(), std::slice::from_ref(&forty));

        state.apply_program_status(done_report(1));
        state.push(BackendEvent::SemanticPrompt {
            kind: crate::SemanticPromptKind::PromptStart,
            prompt_kind: crate::PromptKind::Primary,
            exit_code: None,
        });
        state.push(forty.clone());
        assert!(
            !state.drain().contains(&forty),
            "a prompt does not end the mapping stop"
        );

        state.push(BackendEvent::Reset);
        state.push(forty.clone());
        assert_eq!(state.drain(), [BackendEvent::Reset, forty]);
    }

    #[test]
    fn protocol_overflow_is_explicit() {
        let state = state();
        state.push(BackendEvent::WritePty(vec![0; MAX_PENDING_WRITE_PTY_BYTES]));
        state.push(BackendEvent::WritePty(vec![0; 1]));

        assert!(matches!(
            state.drain().last(),
            Some(BackendEvent::EffectsOverflow {
                dropped_events: 1,
                dropped_bytes: 1,
            })
        ));
    }
}
