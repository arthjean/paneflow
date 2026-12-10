use std::ffi::OsStr;

pub const AGENT_ARGV_ENV: &str = "PANEFLOW_AGENT_ARGV";

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[must_use]
pub fn encode_agent_argv<S: AsRef<OsStr>>(argv: &[S]) -> Option<String> {
    let mut joined = Vec::new();
    for (index, element) in argv.iter().enumerate() {
        let element = element.as_ref().to_str()?;
        if element.contains('\0') {
            return None;
        }
        if index > 0 {
            joined.push(0);
        }
        joined.extend_from_slice(element.as_bytes());
    }
    (!argv.is_empty()).then(|| encode(&joined))
}

#[must_use]
pub fn decode_agent_argv(value: &str) -> Option<Vec<String>> {
    let bytes = decode(value)?;
    let text = String::from_utf8(bytes).ok()?;
    let argv: Vec<String> = text.split('\0').map(str::to_owned).collect();
    argv.first()
        .is_some_and(|program| !program.is_empty())
        .then_some(argv)
}

fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk.iter().enumerate().fold(0u32, |group, (index, byte)| {
            group | (u32::from(*byte) << (16 - 8 * index))
        });
        for index in 0..=chunk.len() {
            let sextet = (group >> (18 - 6 * index)) & 0x3f;
            out.push(char::from(ALPHABET[sextet as usize]));
        }
    }
    out
}

fn decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 2);
    for chunk in text.as_bytes().chunks(4) {
        let mut group = 0u32;
        for (index, byte) in chunk.iter().enumerate() {
            let value = ALPHABET.iter().position(|letter| letter == byte)?;
            group |= (value as u32) << (18 - 6 * index);
        }
        let produced = chunk.len() - 1;
        for index in 0..produced {
            out.push(((group >> (16 - 8 * index)) & 0xff) as u8);
        }
        let trailing = group & ((1u32 << (24 - 8 * produced)) - 1);
        if chunk.len() < 4 && trailing != 0 {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_argv_round_trips_as_unpadded_base64url_of_its_nul_joined_elements() {
        let argv = ["claude", "--model", "opus", "fix it"];
        let encoded = encode_agent_argv(&argv).unwrap();
        assert_eq!(encoded, "Y2xhdWRlAC0tbW9kZWwAb3B1cwBmaXggaXQ");
        assert!(!encoded.contains('='));
        assert_eq!(decode_agent_argv(&encoded).unwrap(), argv);
    }

    #[test]
    fn every_length_round_trips_and_uses_the_url_alphabet() {
        for length in 0..40 {
            let element: String = (0..length)
                .map(|index| char::from(b'>' + (index % 3) as u8))
                .collect();
            let argv = ["p".to_owned(), element, "?~".to_owned()];
            let encoded = encode_agent_argv(&argv).unwrap();
            assert!(
                encoded
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
                "{encoded}"
            );
            assert_eq!(decode_agent_argv(&encoded).unwrap(), argv, "{length}");
        }
    }

    #[test]
    fn malformed_values_decode_to_nothing() {
        for value in ["", "Y", "Y2xh=", "Y2x+", "Y2x/", "Y2xhd", "AA", "Yh"] {
            assert_eq!(decode_agent_argv(value), None, "{value:?}");
        }
        assert_eq!(
            decode_agent_argv(&encode(b"claude\0\xff")),
            None,
            "invalid UTF-8"
        );
    }

    #[test]
    fn an_empty_argv_or_an_element_holding_nul_is_never_encoded() {
        assert_eq!(encode_agent_argv::<&str>(&[]), None);
        assert_eq!(encode_agent_argv(&["claude", "a\0b"]), None);
    }
}
