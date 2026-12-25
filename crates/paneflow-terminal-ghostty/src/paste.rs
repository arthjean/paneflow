use paneflow_libghostty_sys as sys;

use crate::Result;
use crate::handles::check;

fn normalized(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|character| !('\u{0080}'..='\u{009f}').contains(character))
        .collect::<String>()
        .into_bytes()
}

pub fn encode_paste(text: &str, bracketed: bool) -> Result<Vec<u8>> {
    let mut text = normalized(text);
    if text.is_empty() {
        return Ok(text);
    }
    let mut encoded = vec![0_u8; text.len() + 32];
    let mut written = 0;
    let result = unsafe {
        sys::ghostty_paste_encode(
            text.as_mut_ptr().cast(),
            text.len(),
            bracketed,
            encoded.as_mut_ptr(),
            encoded.len(),
            &raw mut written,
        )
    };
    check("paste_encode", result)?;
    encoded.truncate(written);
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_is_framed_or_typed_and_carries_no_escape() {
        let hostile = "a\r\nb\x1b[201~\x03c\u{9b}d\te";
        assert_eq!(
            encode_paste(hostile, true).unwrap(),
            b"\x1b[200~a\nb [201~ cd\te\x1b[201~"
        );
        assert_eq!(
            encode_paste(hostile, false).unwrap(),
            b"a\rb [201~ cd\te"
        );
        assert!(encode_paste("", true).unwrap().is_empty());
    }
}
