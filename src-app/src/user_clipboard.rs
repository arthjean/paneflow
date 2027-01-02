use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use gpui::{App, ClipboardItem};

#[derive(Clone, Copy)]
struct Sighting {
    change: u64,
    first_seen: Instant,
}

struct Record {
    last_user_copy: Option<Instant>,
    sighting: Option<Sighting>,
}

static RECORD: Mutex<Record> = Mutex::new(Record {
    last_user_copy: None,
    sighting: None,
});

fn record() -> MutexGuard<'static, Record> {
    RECORD.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Record {
    fn look(&mut self, change: Option<u64>, now: Instant) {
        self.sighting = change.map(|change| {
            self.sighting
                .filter(|seen| seen.change == change)
                .unwrap_or(Sighting {
                    change,
                    first_seen: now,
                })
        });
    }

    fn replaced_by_a_program(&mut self, change: Option<u64>) {
        if let (Some(seen), Some(change)) = (&mut self.sighting, change) {
            seen.change = change;
        }
    }
}

#[expect(clippy::disallowed_methods)]
fn write(cx: &App, item: ClipboardItem) {
    cx.write_clipboard(gpui::ClipboardKind::Standard, item);
    #[cfg(test)]
    CHANGES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

#[cfg(target_os = "linux")]
#[expect(clippy::disallowed_methods)]
pub(crate) fn copy_to_primary(cx: &App, item: ClipboardItem) {
    cx.write_clipboard(gpui::ClipboardKind::Primary, item);
}

pub(crate) fn copy(cx: &App, item: ClipboardItem) {
    write(cx, item);
    let mut record = record();
    record.last_user_copy = Some(Instant::now());
    record.look(change_count(), Instant::now());
}

pub(crate) fn copy_for_a_program(cx: &App, item: ClipboardItem) {
    look();
    write(cx, item);
    record().replaced_by_a_program(change_count());
}

pub(crate) fn look() {
    record().look(change_count(), Instant::now());
}

pub(crate) fn untouched_since(moment: Instant) -> bool {
    record().last_user_copy.is_none_or(|last| last <= moment)
}

pub(crate) fn surely_unchanged_since(moment: Instant) -> bool {
    look();
    record()
        .sighting
        .is_some_and(|seen| seen.first_seen <= moment)
}

#[cfg(test)]
pub(crate) fn copied_in_another_app(cx: &App, text: &str) {
    write(cx, ClipboardItem::new_string(text.into()));
}

#[cfg(test)]
static CHANGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[cfg(test)]
fn change_count() -> Option<u64> {
    Some(CHANGES.load(std::sync::atomic::Ordering::Acquire))
}

#[cfg(not(test))]
fn change_count() -> Option<u64> {
    system_change_count()
}

#[cfg(all(not(test), windows))]
fn system_change_count() -> Option<u64> {
    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;

    let number = unsafe { GetClipboardSequenceNumber() };
    (number != 0).then_some(u64::from(number))
}

#[cfg(all(not(test), target_os = "macos"))]
fn system_change_count() -> Option<u64> {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};

    let count: isize = unsafe {
        let pasteboard: *mut Object = msg_send![class!(NSPasteboard), generalPasteboard];
        if pasteboard.is_null() {
            return None;
        }
        msg_send![pasteboard, changeCount]
    };
    u64::try_from(count).ok()
}

#[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
fn system_change_count() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_clipboard_is_surely_unchanged_only_while_its_count_stays_the_same() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut record = Record {
            last_user_copy: None,
            sighting: None,
        };
        let mut first_seen = |change, now| {
            record.look(change, now);
            record.sighting.map(|seen| seen.first_seen)
        };
        assert_eq!(first_seen(Some(7), after(1)), Some(after(1)));
        assert_eq!(first_seen(Some(7), after(2)), Some(after(1)));
        assert_eq!(first_seen(Some(8), after(3)), Some(after(3)));
        assert_eq!(first_seen(None, after(4)), None);
        assert_eq!(first_seen(Some(8), after(5)), Some(after(5)));
        record.replaced_by_a_program(Some(9));
        record.look(Some(9), after(6));
        assert_eq!(record.sighting.unwrap().first_seen, after(5));
    }
}
