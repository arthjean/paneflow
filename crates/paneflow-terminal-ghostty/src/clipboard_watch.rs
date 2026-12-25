const ESCAPE: u8 = 0x1b;
const OPERATING_SYSTEM_COMMAND_C1: u8 = 0x9d;
const STRING_TERMINATOR_C1: u8 = 0x9c;
const BELL: u8 = 0x07;
const CANCEL: u8 = 0x18;
const SUBSTITUTE: u8 = 0x1a;
const TRANSFER: &[u8] = b"5522;";
const MAX_METADATA_BYTES: usize = 4096;

#[derive(Debug, Default)]
pub(crate) struct ClipboardWatch {
    place: Place,
    under_way: bool,
}

#[derive(Debug, Default)]
enum Place {
    #[default]
    Outside,
    Escape,
    Number(usize),
    Metadata(Vec<u8>),
    Payload {
        closes: bool,
    },
    PayloadEscape {
        closes: bool,
    },
}

impl ClipboardWatch {
    pub(crate) fn transfer_under_way(&self) -> bool {
        self.under_way
    }

    pub(crate) fn note(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        loop {
            if matches!(self.place, Place::Outside) {
                let Some(at) = rest
                    .iter()
                    .position(|byte| matches!(*byte, ESCAPE | OPERATING_SYSTEM_COMMAND_C1))
                else {
                    return;
                };
                rest = &rest[at..];
            }
            let Some((byte, after)) = rest.split_first() else {
                return;
            };
            self.step(*byte);
            rest = after;
        }
    }

    fn step(&mut self, byte: u8) {
        self.place = match (std::mem::take(&mut self.place), byte) {
            (Place::PayloadEscape { closes }, _) => {
                self.finish(closes);
                if byte == b']' {
                    Place::Number(0)
                } else {
                    start_of(byte)
                }
            }
            (Place::Escape, b']') => Place::Number(0),
            (Place::Outside | Place::Escape, _) => start_of(byte),
            (Place::Number(matched), _) if TRANSFER.get(matched) == Some(&byte) => {
                if matched + 1 == TRANSFER.len() {
                    Place::Metadata(Vec::new())
                } else {
                    Place::Number(matched + 1)
                }
            }
            (Place::Number(_), _) => start_of(byte),
            (Place::Metadata(_) | Place::Payload { .. }, CANCEL | SUBSTITUTE) => Place::Outside,
            (Place::Metadata(metadata), b';' | ESCAPE | BELL | STRING_TERMINATOR_C1) => {
                let closes = self.read_metadata(&metadata);
                self.continue_payload(closes, byte)
            }
            (Place::Metadata(mut metadata), _) => {
                if metadata.len() < MAX_METADATA_BYTES {
                    metadata.push(byte);
                }
                Place::Metadata(metadata)
            }
            (Place::Payload { closes }, _) => self.continue_payload(closes, byte),
        };
    }

    fn continue_payload(&mut self, closes: bool, byte: u8) -> Place {
        match byte {
            ESCAPE => Place::PayloadEscape { closes },
            BELL | STRING_TERMINATOR_C1 => {
                self.finish(closes);
                Place::Outside
            }
            _ => Place::Payload { closes },
        }
    }

    fn finish(&mut self, closes: bool) {
        if closes {
            self.under_way = false;
        }
    }

    fn read_metadata(&mut self, metadata: &[u8]) -> bool {
        let field = |name: &[u8]| {
            metadata
                .split(|byte| *byte == b':')
                .find_map(|field| field.strip_prefix(name))
        };
        match field(b"type=") {
            Some(b"write") => {
                self.under_way = true;
                false
            }
            Some(b"wdata") => field(b"mime=").is_none_or(<[u8]>::is_empty),
            _ => false,
        }
    }
}

fn start_of(byte: u8) -> Place {
    match byte {
        ESCAPE => Place::Escape,
        OPERATING_SYSTEM_COMMAND_C1 => Place::Number(0),
        _ => Place::Outside,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transfer_is_under_way_from_its_first_packet_to_the_end_of_its_last() {
        let whole = b"text \xc2\x9d\x1b[1m\x1b]5522;type=write:id=a\x07\x1b]5522;type=wdata:mime=dGV4dA==;aGk=\x1b\\\x1b]5522;type=wdata\x1b\\after";
        let opened = whole.windows(6).position(|w| w == b":id=a\x07").unwrap() + 6;
        let closed = whole.windows(5).position(|w| w == b"after").unwrap();
        for chunk in 1..whole.len() {
            let mut watch = ClipboardWatch::default();
            let mut fed = 0;
            for bytes in whole.chunks(chunk) {
                watch.note(bytes);
                fed += bytes.len();
                if fed >= opened && fed < closed {
                    assert!(watch.transfer_under_way(), "{chunk} bytes at a time, {fed} fed");
                }
            }
            assert!(!watch.transfer_under_way(), "{chunk} bytes at a time");
        }
    }

    #[test]
    fn a_cancelled_last_packet_leaves_the_transfer_under_way() {
        let mut watch = ClipboardWatch::default();
        watch.note(b"\x1b]5522;type=write\x07\x1b]5522;type=wdata\x18");
        assert!(watch.transfer_under_way());
    }
}
