use std::ops::Range;
use std::time::Instant;

use paneflow_libghostty_sys as sys;

use crate::callbacks::{self, CallbackState};
use crate::constructor::configure_safety_limits;
use crate::engine::DisplayTerminal;
use crate::history_room::{bytes_the_engine_allows, most_room};
use crate::input_options::KeyEncoderOverrides;
use crate::program_status::ProgramStatusRecords;
use crate::snapshot_room::has_page_larger_than_smallest;
use crate::snapshot_equality::hold_the_same;
use crate::snapshot_fit::{
    announce_history_limit, announced_history_limit, with_pages_no_larger_than_needed,
};
use crate::{
    ColorScheme, GhosttyError, ImageLimits, RecentRequests, Result, SnapshotDecoder, WindowSize,
};

const ENVELOPE_BYTES: usize = 10;
const RECORD_HEADER_BYTES: usize = 10;
const CONTINUATION_TAG: u16 = 7;
const GROUND_CONTINUATION_RECORD: [u8; RECORD_HEADER_BYTES] =
    [0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x27, 0x80, 0x63, 0xd1];

#[derive(Debug)]
pub struct KeptFacts {
    pub program_status: ProgramStatusRecords,
    pub(crate) program_facts: crate::ProgramFacts,
    pub(crate) recent_requests: RecentRequests,
    pub(crate) keeps_recent_requests: bool,
    pub(crate) last_bell_at: Option<Instant>,
    pub(crate) render_holds_started: u64,
    pub(crate) history_clear_pending: bool,
    pub(crate) key_encoder_overrides: KeyEncoderOverrides,
}

impl KeptFacts {
    pub fn program_facts(&self) -> &crate::ProgramFacts {
        &self.program_facts
    }

    pub fn recent_requests(&self) -> &RecentRequests {
        &self.recent_requests
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineLimits {
    pub continuation_max_bytes: usize,
    pub images: ImageLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeSettings {
    size: WindowSize,
    color_scheme: ColorScheme,
    limits: EngineLimits,
    scrollback_max_bytes: usize,
    has_history_room: bool,
    most_bytes_once_woken: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SleepingState {
    copy: Vec<u8>,
    continuation: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SleepRefusal {
    #[error("events of the program are still waiting")]
    UndrainedEvents,
    #[error("the program is writing to the clipboard")]
    ClipboardTransferUnderWay,
    #[error("the program holds the screen")]
    RenderHold,
    #[error("a selection or a search is open")]
    Selection,
    #[error("the terminal cannot be copied")]
    CannotBeCopied,
    #[error("the copy would not bring everything back")]
    CopyIsNotFaithful,
}

impl SleepingState {
    pub fn as_bytes(&self) -> &[u8] {
        &self.copy
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.copy
    }

    pub fn from_bytes(copy: Vec<u8>) -> Result<Self> {
        let malformed =
            || GhosttyError::InvalidSnapshot("it has no unfinished sequence record".into());
        let mut at = ENVELOPE_BYTES;
        loop {
            let payload = at + RECORD_HEADER_BYTES;
            let header = copy.get(at..payload).ok_or_else(malformed)?;
            let tag = u16::from_le_bytes([header[0], header[1]]);
            let length = u32::from_le_bytes([header[2], header[3], header[4], header[5]]);
            let end = usize::try_from(length)
                .ok()
                .and_then(|length| payload.checked_add(length))
                .filter(|end| *end <= copy.len())
                .ok_or_else(malformed)?;
            if tag == CONTINUATION_TAG {
                return Ok(Self {
                    copy,
                    continuation: payload..end,
                });
            }
            at = end;
        }
    }

    pub fn checked(
        self,
        settings: &WakeSettings,
        configure: impl Fn(&mut DisplayTerminal) -> Result<()>,
    ) -> std::result::Result<Self, SleepRefusal> {
        let configured = settings.scrollback_max_bytes;
        let allowed =
            bytes_the_engine_allows(configured, settings.size.cols, settings.size.rows);
        let needs_room = settings.has_history_room
            || has_page_larger_than_smallest(&self.copy).unwrap_or(true);
        let room = if needs_room { most_room(allowed) } else { configured };
        let whole_if_it_needs = |copy: &Self, most: usize, room: usize| {
            copy.bytes_once_woken(settings)
                .filter(|needed| *needed <= most)
                .and_then(|_| copy.back_whole_within(room, settings, &configure))
        };
        let most = settings.most_bytes_once_woken;
        whole_if_it_needs(&self, allowed.min(most), room)
            .or_else(|| {
                let fitted = Self {
                    copy: with_pages_no_larger_than_needed(&self.copy)?,
                    continuation: self.continuation.clone(),
                };
                whole_if_it_needs(&fitted, most, most_room(allowed))
            })
            .or_else(|| whole_if_it_needs(&self, most, most_room(allowed)))
            .ok_or(SleepRefusal::CopyIsNotFaithful)
    }

    fn back_whole_within(
        &self,
        bytes: usize,
        settings: &WakeSettings,
        configure: impl FnOnce(&mut DisplayTerminal) -> Result<()>,
    ) -> Option<Self> {
        let mut copy = self.clone();
        announce_history_limit(&mut copy.copy, Some(bytes))?;
        copy.comes_back_whole(settings, configure).then_some(copy)
    }

    fn bytes_once_woken(&self, settings: &WakeSettings) -> Option<usize> {
        let mut unlimited = self.clone();
        announce_history_limit(&mut unlimited.copy, None)?;
        let twin = unlimited.decode(settings, false).ok()?;
        usize::try_from(twin.memory_usage().ok()?.primary_resident_bytes).ok()
    }

    fn comes_back_whole(
        &self,
        settings: &WakeSettings,
        configure: impl FnOnce(&mut DisplayTerminal) -> Result<()>,
    ) -> bool {
        self.restore(settings, configure)
            .and_then(|twin| twin.encode_with_history_limit(announced_history_limit(&self.copy)))
            .is_ok_and(|copy_of_twin| hold_the_same(&copy_of_twin, &self.copy))
    }

    pub fn wake(
        &self,
        facts: KeptFacts,
        settings: &WakeSettings,
        configure: impl FnOnce(&mut DisplayTerminal) -> Result<()>,
    ) -> std::result::Result<DisplayTerminal, Box<(KeptFacts, GhosttyError)>> {
        match self.restore(settings, configure) {
            Ok(mut terminal) => {
                terminal.adopt_facts(facts);
                Ok(terminal)
            }
            Err(error) => Err(Box::new((facts, error))),
        }
    }

    fn restore(
        &self,
        settings: &WakeSettings,
        configure: impl FnOnce(&mut DisplayTerminal) -> Result<()>,
    ) -> Result<DisplayTerminal> {
        let mut terminal = self.decode(settings, true)?;
        configure(&mut terminal)?;
        let configured = settings.scrollback_max_bytes;
        match terminal.scrollback_max_bytes()? {
            None => terminal.set_scrollback_max_bytes(Some(configured))?,
            Some(limit) if limit == configured => {}
            Some(_) => {
                terminal.keep_room_for_woken_history(configured)?;
            }
        }
        terminal.write_continuation(self.continuation());
        Ok(terminal)
    }

    fn continuation(&self) -> &[u8] {
        &self.copy[self.continuation.clone()]
    }

    fn at_ground(&self) -> Vec<u8> {
        let before = self.continuation.start - RECORD_HEADER_BYTES;
        [
            &self.copy[..before],
            &GROUND_CONTINUATION_RECORD,
            &self.copy[self.continuation.end..],
        ]
        .concat()
    }

    fn decode(&self, settings: &WakeSettings, compress_history: bool) -> Result<DisplayTerminal> {
        let limits = settings.limits;
        let at_ground = self.at_ground();
        let mut decoder = SnapshotDecoder::from_bytes(&at_ground)?;
        decoder.set_max_continuation_bytes(limits.continuation_max_bytes)?;
        decoder.set_retain_continuation(true)?;
        decoder.set_compress_history(compress_history)?;
        decoder.set_image_limits(limits.images)?;
        let terminal = decoder.decode_untouched()?;
        let mut callbacks =
            Box::new(unsafe { CallbackState::new(settings.size, settings.color_scheme, std::ptr::null())? });
        callbacks::install(terminal.raw(), (&mut *callbacks) as *mut CallbackState)?;
        configure_safety_limits(terminal.raw(), limits.images)?;
        unsafe { DisplayTerminal::assemble(terminal, callbacks, std::ptr::null()) }
    }
}

impl DisplayTerminal {
    pub fn sleep_refusal(&self) -> Option<SleepRefusal> {
        if self.callbacks.has_events() {
            return Some(SleepRefusal::UndrainedEvents);
        }
        if self.clipboard_watch.transfer_under_way() {
            return Some(SleepRefusal::ClipboardTransferUnderWay);
        }
        if self.callbacks.render_hold().is_some() {
            return Some(SleepRefusal::RenderHold);
        }
        if self.gesture.is_some() || self.search.is_some() {
            return Some(SleepRefusal::Selection);
        }
        None
    }

    pub fn copy_to_sleep(&self) -> std::result::Result<SleepingState, SleepRefusal> {
        if let Some(refusal) = self.sleep_refusal() {
            return Err(refusal);
        }
        let cannot = |_| SleepRefusal::CannotBeCopied;
        let copy = self.encode_with_history_limit(None).map_err(cannot)?;
        SleepingState::from_bytes(copy).map_err(cannot)
    }

    pub fn wake_settings(&self, limits: EngineLimits, scrollback_max_bytes: usize) -> WakeSettings {
        WakeSettings {
            size: self.callbacks.size(),
            color_scheme: self.callbacks.color_scheme(),
            limits,
            scrollback_max_bytes,
            has_history_room: self.history_room.is_some(),
            most_bytes_once_woken: self.most_bytes_once_woken(scrollback_max_bytes),
        }
    }

    fn encode_with_history_limit(&self, bytes: Option<usize>) -> Result<Vec<u8>> {
        let mut copy = self.encode_snapshot()?;
        announce_history_limit(&mut copy, bytes)
            .ok_or_else(|| GhosttyError::InvalidSnapshot("it has no terminal record".into()))?;
        Ok(copy)
    }

    pub fn into_kept_facts(self) -> KeptFacts {
        self.callbacks
            .keep_facts(self.history_clear_pending, self.key_encoder_overrides)
    }

    pub fn adopt_facts(&mut self, facts: KeptFacts) {
        self.history_clear_pending = facts.history_clear_pending;
        self.key_encoder_overrides = facts.key_encoder_overrides;
        self.callbacks.restore_facts(facts);
    }

    fn write_continuation(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            unsafe {
                sys::ghostty_terminal_vt_write(self.terminal.raw(), bytes.as_ptr(), bytes.len());
            }
        }
        self.clipboard_watch.note(bytes);
    }
}

#[cfg(test)]
#[path = "hibernation_tests.rs"]
mod tests;
