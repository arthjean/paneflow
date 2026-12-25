use std::ffi::{OsStr, OsString};
use std::io;

pub type Room<'a> = &'a dyn Fn(usize) -> bool;

const SPAN: usize = size_of::<Span>();

#[derive(Debug, Clone, Copy)]
struct Span {
    start: u32,
    length: u32,
}

#[derive(Debug, Default)]
pub struct Names {
    text: Vec<u8>,
    spans: Vec<Span>,
}

fn make_room<T>(items: &mut Vec<T>, more: usize) {
    if items.capacity() - items.len() < more {
        items.reserve_exact(items.len() / 4 + more);
    }
}

impl Names {
    pub const fn most_memory_for(name: usize) -> usize {
        ((SPAN + name) * 9).div_ceil(4)
    }

    pub(super) fn push(&mut self, name: &OsStr, room: Room) -> io::Result<()> {
        if !room(Self::most_memory_for(name.len())) {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        let bytes = name.as_encoded_bytes();
        let end = u32::try_from(self.text.len() + bytes.len());
        let (Ok(start), Ok(length), Ok(_)) = (
            u32::try_from(self.text.len()),
            u32::try_from(bytes.len()),
            end,
        ) else {
            return Err(io::ErrorKind::OutOfMemory.into());
        };
        make_room(&mut self.text, bytes.len());
        make_room(&mut self.spans, 1);
        self.text.extend_from_slice(bytes);
        self.spans.push(Span { start, length });
        Ok(())
    }

    fn at(&self, span: Span) -> &OsStr {
        let start = span.start as usize;
        let bytes = &self.text[start..start + span.length as usize];
        unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &OsStr> {
        self.spans.iter().map(|span| self.at(*span))
    }

    pub fn len(&self) -> usize {
        self.spans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    pub fn pop(&mut self) -> Option<OsString> {
        let last = self.spans.pop()?;
        Some(self.at(last).to_owned())
    }

    pub fn sort_to_pop_in_order(&mut self) {
        let mut spans = std::mem::take(&mut self.spans);
        spans.sort_unstable_by(|one, other| self.at(*other).cmp(self.at(*one)));
        self.spans = spans;
    }

    pub(super) fn put_first(&mut self, is_the_one: impl Fn(&OsStr) -> bool) {
        let at = self.iter().position(is_the_one);
        if let Some(at) = at {
            self.spans.swap(0, at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_leave_in_order_and_take_no_more_memory_than_told() {
        let mut names = Names::default();
        let mut told = 0;
        for number in 0..1000 {
            let name = format!("{}{}", number * 7 % 1000, "é".repeat(number % 9));
            told += Names::most_memory_for(name.len());
            let before = (names.text.capacity(), names.spans.capacity());
            names.push(OsStr::new(&name), &|_| true).unwrap();
            let after = (names.text.capacity(), names.spans.capacity());
            let while_growing = |before, after| {
                if before == after {
                    after
                } else {
                    before + after
                }
            };
            let held = while_growing(before.0, after.0) + while_growing(before.1, after.1) * SPAN;
            assert!(held <= told, "{held} {told}");
        }
        names.sort_to_pop_in_order();
        assert_eq!(names.len(), 1000);
        let left: Vec<_> = std::iter::from_fn(|| names.pop()).collect();
        assert!(left.is_sorted() && left.len() == 1000);
    }
}
