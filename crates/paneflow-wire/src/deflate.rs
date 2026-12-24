use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

use crate::ws::WsError;

pub const EXTENSION: &str =
    "permessage-deflate; client_no_context_takeover; server_no_context_takeover";
pub const COMPRESSION_THRESHOLD: usize = 512;
const NAME: &str = "permessage-deflate";
const TAIL: [u8; 4] = [0x00, 0x00, 0xff, 0xff];
const FULL_WINDOW: u8 = 15;
const LARGEST_INFLATED: usize = 64 * 1024 * 1024;
const FIRST_INFLATED: usize = 4 * 1024;

fn window(value: Option<&str>) -> Option<u8> {
    value?
        .trim_matches('"')
        .parse()
        .ok()
        .filter(|bits| (8..=FULL_WINDOW).contains(bits))
}

fn parameters(extension: &str) -> Option<Vec<(&str, Option<&str>)>> {
    let mut parts = extension.split(';').map(str::trim);
    if !parts.next()?.eq_ignore_ascii_case(NAME) {
        return None;
    }
    let mut found: Vec<(&str, Option<&str>)> = Vec::new();
    for part in parts {
        let (name, value) = match part.split_once('=') {
            Some((name, value)) => (name.trim(), Some(value.trim())),
            None => (part, None),
        };
        if found.iter().any(|(known, _)| *known == name) {
            return None;
        }
        found.push((name, value));
    }
    Some(found)
}

fn can_serve(offer: &str) -> bool {
    parameters(offer).is_some_and(|parameters| {
        parameters.into_iter().all(|(name, value)| match name {
            "client_no_context_takeover" | "server_no_context_takeover" => value.is_none(),
            "client_max_window_bits" => value.is_none() || window(value).is_some(),
            "server_max_window_bits" => window(value) == Some(FULL_WINDOW),
            _ => false,
        })
    })
}

pub(crate) fn serves_an_offer<'a>(mut offers: impl Iterator<Item = &'a str>) -> bool {
    offers.any(can_serve)
}

pub(crate) fn granted<'a>(answers: impl Iterator<Item = &'a str>) -> Result<bool, String> {
    let answers: Vec<&str> = answers.collect();
    let answer = match answers.as_slice() {
        [] => return Ok(false),
        [answer] => *answer,
        _ => return Err("the server answered with several WebSocket extensions".into()),
    };
    let accepted = parameters(answer).is_some_and(|parameters| {
        parameters
            .iter()
            .any(|(name, _)| *name == "server_no_context_takeover")
            && parameters.into_iter().all(|(name, value)| match name {
                "client_no_context_takeover" | "server_no_context_takeover" => value.is_none(),
                "client_max_window_bits" => window(value) == Some(FULL_WINDOW),
                "server_max_window_bits" => window(value).is_some(),
                _ => false,
            })
    });
    if accepted {
        Ok(true)
    } else {
        Err(format!(
            "the server answered with an extension the client did not offer: {answer}"
        ))
    }
}

pub(crate) struct Deflater(Compress);

impl Deflater {
    pub(crate) fn new() -> Self {
        Self(Compress::new(Compression::fast(), false))
    }

    pub(crate) fn shrink(&mut self, message: &[u8]) -> Option<Vec<u8>> {
        if message.len() < COMPRESSION_THRESHOLD {
            return None;
        }
        self.0.reset();
        let mut out = Vec::with_capacity(message.len() / 2 + TAIL.len());
        loop {
            let consumed = usize::try_from(self.0.total_in()).ok()?;
            let status = self
                .0
                .compress_vec(message.get(consumed..)?, &mut out, FlushCompress::Sync)
                .ok()?;
            let all_read = self.0.total_in() == message.len() as u64;
            if all_read && (out.len() < out.capacity() || status == Status::BufError) {
                break;
            }
            if out.len() >= message.len() {
                return None;
            }
            out.reserve(out.capacity().max(TAIL.len()));
        }
        if !out.ends_with(&TAIL) {
            return None;
        }
        out.truncate(out.len() - TAIL.len());
        (out.len() < message.len()).then_some(out)
    }
}

pub(crate) fn inflate(mut message: Vec<u8>, max: usize) -> Result<Vec<u8>, WsError> {
    let max = max.min(LARGEST_INFLATED);
    let malformed = || WsError::Protocol("a compressed message is malformed".into());
    message.extend_from_slice(&TAIL);
    let mut decompress = Decompress::new(false);
    let mut out = Vec::with_capacity(FIRST_INFLATED.min(max + 1));
    loop {
        let consumed = usize::try_from(decompress.total_in()).map_err(|_| malformed())?;
        let written = out.len();
        let rest = message.get(consumed..).ok_or_else(malformed)?;
        let status = decompress
            .decompress_vec(rest, &mut out, FlushDecompress::Sync)
            .map_err(|_| malformed())?;
        if out.len() > max {
            return Err(WsError::TooLarge {
                size: out.len(),
                limit: max,
            });
        }
        if status == Status::StreamEnd {
            return Ok(out);
        }
        if out.len() < out.capacity() {
            if decompress.total_in() == message.len() as u64 {
                return Ok(out);
            }
            if out.len() == written && decompress.total_in() == consumed as u64 {
                return Err(malformed());
            }
            continue;
        }
        let larger = out.capacity().saturating_mul(2).min(max + 1);
        out.reserve_exact(larger - out.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(length: usize) -> Vec<u8> {
        let mut state = 0x9e37_79b9_u32;
        (0..length)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect()
    }

    #[test]
    fn a_message_comes_back_whole_and_the_next_one_never_leans_on_it() {
        let mut deflater = Deflater::new();
        let repeated = "paneflow ".repeat(20_000).into_bytes();
        let mixed = [
            noise(3_000),
            repeated.clone(),
            noise(70_000),
            repeated.clone(),
        ]
        .concat();
        for message in [&repeated, &mixed, &repeated] {
            let small = deflater.shrink(message).expect("it shrinks");
            assert!(small.len() < message.len());
            assert_eq!(&inflate(small, message.len()).unwrap(), message);
        }
        let alone = Deflater::new().shrink(&repeated);
        assert_eq!(deflater.shrink(&repeated), alone);
    }

    #[test]
    fn a_short_or_incompressible_message_stays_as_it_is() {
        let mut deflater = Deflater::new();
        assert_eq!(
            deflater.shrink(&vec![b'a'; COMPRESSION_THRESHOLD - 1]),
            None
        );
        assert!(
            deflater
                .shrink(&vec![b'a'; COMPRESSION_THRESHOLD])
                .is_some()
        );
        assert_eq!(deflater.shrink(&noise(100_000)), None);
    }

    #[test]
    fn inflating_stops_at_the_limit_and_refuses_garbage() {
        let bomb = Deflater::new().shrink(&vec![0; 8 * 1024 * 1024]).unwrap();
        assert!(bomb.len() < 100_000);
        assert!(matches!(
            inflate(bomb.clone(), 1_000),
            Err(WsError::TooLarge {
                size: 1_001,
                limit: 1_000
            })
        ));
        assert_eq!(inflate(bomb, 8 * 1024 * 1024).unwrap().len(), 8 << 20);
        for garbage in [vec![0xff; 40], vec![0x06, 0x01, 0x02]] {
            assert!(matches!(inflate(garbage, 1_000), Err(WsError::Protocol(_))));
        }
    }

    #[test]
    fn an_offer_is_served_only_when_every_parameter_can_be_kept() {
        for (offer, served) in [
            (EXTENSION, true),
            ("permessage-deflate", true),
            ("permessage-deflate; client_max_window_bits", true),
            ("Permessage-Deflate; client_max_window_bits=\"10\"", true),
            ("permessage-deflate; server_max_window_bits=15", true),
            ("permessage-deflate; server_max_window_bits=10", false),
            ("permessage-deflate; client_max_window_bits=99", false),
            ("permessage-deflate; server_no_context_takeover=1", false),
            (
                "permessage-deflate; client_max_window_bits; client_max_window_bits",
                false,
            ),
            ("permessage-deflate; mystery", false),
            ("x-webkit-deflate-frame", false),
        ] {
            assert_eq!(serves_an_offer([offer].into_iter()), served, "{offer}");
        }
        assert!(serves_an_offer(
            [
                "permessage-deflate; server_max_window_bits=9",
                "permessage-deflate"
            ]
            .into_iter()
        ));
    }

    #[test]
    fn a_client_takes_no_answer_it_cannot_read() {
        assert_eq!(granted([].into_iter()), Ok(false));
        assert_eq!(granted([EXTENSION].into_iter()), Ok(true));
        for unreadable in [
            "permessage-deflate",
            "permessage-deflate; server_no_context_takeover; client_max_window_bits=9",
            "x-other",
        ] {
            assert!(granted([unreadable].into_iter()).is_err(), "{unreadable}");
        }
        assert!(granted([EXTENSION, EXTENSION].into_iter()).is_err());
    }
}
