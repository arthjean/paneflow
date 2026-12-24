use paneflow_libghostty_sys as sys;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grapheme {
    pub bytes: usize,
    pub width: u8,
}

pub fn first_grapheme(text: &str) -> Grapheme {
    let codepoints: Vec<u32> = text.chars().map(u32::from).collect();
    let mut width = 0;
    let taken = unsafe {
        sys::ghostty_unicode_grapheme_width(codepoints.as_ptr(), codepoints.len(), &mut width)
    };
    Grapheme {
        bytes: text.chars().take(taken).map(char::len_utf8).sum(),
        width,
    }
}
