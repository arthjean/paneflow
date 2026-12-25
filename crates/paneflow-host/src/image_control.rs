const KEYS: &[u8; 52] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
const VALUE_BYTES: usize = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Control {
    values: [u32; KEYS.len()],
    present: u64,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            values: [0; KEYS.len()],
            present: 0,
        }
    }
}

fn index(key: u8) -> Option<usize> {
    match key {
        b'a'..=b'z' => Some(usize::from(key - b'a')),
        b'A'..=b'Z' => Some(usize::from(key - b'A') + 26),
        _ => None,
    }
}

fn is_signed(key: u8) -> bool {
    matches!(key, b'z' | b'H' | b'V')
}

impl Control {
    pub(crate) fn get(&self, key: u8) -> Option<u32> {
        index(key)
            .filter(|index| self.present & (1 << index) != 0)
            .map(|index| self.values[index])
    }

    pub(crate) fn number(&self, key: u8) -> u32 {
        self.get(key).unwrap_or(0)
    }

    pub(crate) fn set(&mut self, key: u8, value: u32) {
        if let Some(index) = index(key) {
            self.values[index] = value;
            self.present |= 1 << index;
        }
    }

    pub(crate) fn remove(&mut self, key: u8) {
        if let Some(index) = index(key) {
            self.values[index] = 0;
            self.present &= !(1 << index);
        }
    }

    fn letter(&self, key: u8, otherwise: u8) -> u8 {
        self.get(key)
            .map_or(otherwise, |value| u8::try_from(value).unwrap_or(0))
    }

    pub(crate) fn action(&self) -> u8 {
        self.letter(b'a', b't')
    }

    pub(crate) fn medium(&self) -> u8 {
        self.letter(b't', b'd')
    }

    pub(crate) fn transmits(&self) -> bool {
        matches!(self.action(), b't' | b'T' | b'f')
    }

    pub(crate) fn is_direct(&self) -> bool {
        self.medium() == b'd'
    }

    pub(crate) fn continues(&self) -> bool {
        self.is_direct() && self.number(b'm') > 0
    }

    pub(crate) fn selection(&self) -> u8 {
        self.letter(b'd', b'a')
    }

    pub(crate) fn only_continues(&self) -> bool {
        let of_a_chunk = b"amq"
            .iter()
            .filter_map(|key| index(*key))
            .fold(0, |keys, index| keys | 1 << index);
        self.present & !of_a_chunk == 0
    }

    pub(crate) fn names_an_image_twice(&self) -> bool {
        self.number(b'i') > 0 && self.number(b'I') > 0
    }

    pub(crate) fn is_accepted(&self) -> bool {
        match self.action() {
            b'q' | b't' | b'T' | b'f' => {
                matches!(self.medium(), b'd' | b'f' | b't' | b's')
                    && self.letter(b'o', b'z') == b'z'
            }
            b'd' => b"aicnfpqrxyz".contains(&self.selection().to_ascii_lowercase()),
            b'p' | b'a' | b'c' => true,
            _ => false,
        }
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut encoded = b"G".to_vec();
        for key in KEYS {
            let Some(value) = self.get(*key) else {
                continue;
            };
            if encoded.len() > 1 {
                encoded.push(b',');
            }
            encoded.extend_from_slice(&[*key, b'=']);
            let letter = u8::try_from(value).ok().filter(u8::is_ascii_alphabetic);
            match letter {
                Some(letter) if b"atod".contains(key) => encoded.push(letter),
                _ if is_signed(*key) => {
                    encoded.extend_from_slice(value.cast_signed().to_string().as_bytes());
                }
                _ => encoded.extend_from_slice(value.to_string().as_bytes()),
            }
        }
        encoded
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Place {
    #[default]
    Key,
    IgnoredKey,
    Value,
    IgnoredValue,
    Payload,
}

#[derive(Clone, Default)]
pub(crate) struct ControlParser {
    control: Control,
    place: Place,
    key: u8,
    held: [u8; VALUE_BYTES],
    length: usize,
    is_broken: bool,
}

impl ControlParser {
    pub(crate) fn feed(&mut self, byte: u8) {
        match (self.place, byte) {
            (Place::Key, b'=') if self.length == 1 => {
                self.key = self.held[0];
                self.length = 0;
                self.place = Place::Value;
            }
            (Place::Key, b'=') => {
                self.length = 0;
                self.place = Place::IgnoredValue;
            }
            (Place::IgnoredKey, b'=') => self.place = Place::IgnoredValue,
            (Place::Key | Place::IgnoredValue, b';') => self.place = Place::Payload,
            (Place::Key, _) => self.hold(byte, Place::IgnoredKey),
            (Place::Value, b',') => self.finish_value(Place::Key),
            (Place::Value, b';') => self.finish_value(Place::Payload),
            (Place::Value, _) => self.hold(byte, Place::IgnoredValue),
            (Place::IgnoredValue, b',') => self.place = Place::IgnoredKey,
            (Place::IgnoredKey | Place::IgnoredValue | Place::Payload, _) => {}
        }
    }

    pub(crate) fn reached_the_payload(&self) -> bool {
        self.place == Place::Payload
    }

    pub(crate) fn finish(mut self) -> Option<Control> {
        match self.place {
            Place::Key | Place::IgnoredKey => return None,
            Place::Value => self.finish_value(Place::Payload),
            Place::IgnoredValue | Place::Payload => {}
        }
        (!self.is_broken && self.control.is_accepted()).then_some(self.control)
    }

    fn hold(&mut self, byte: u8, when_too_long: Place) {
        if let Some(held) = self.held.get_mut(self.length) {
            *held = byte;
            self.length += 1;
        } else {
            self.length = 0;
            self.place = when_too_long;
        }
    }

    fn finish_value(&mut self, next: Place) {
        self.place = next;
        let value = match &self.held[..self.length] {
            [letter] if !letter.is_ascii_digit() => Some(u32::from(*letter)),
            digits => integer(digits, is_signed(self.key)),
        };
        self.length = 0;
        match value {
            Some(value) => self.control.set(self.key, value),
            None => self.is_broken = true,
        }
    }
}

fn integer(text: &[u8], signed: bool) -> Option<u32> {
    let (sign, digits) = match text {
        [b'-', digits @ ..] => (-1, digits),
        [b'+', digits @ ..] => (1, digits),
        digits => (1, digits),
    };
    if digits.first().is_none_or(|first| *first == b'_') || digits.last() == Some(&b'_') {
        return None;
    }
    let mut value = 0_i64;
    for digit in digits.iter().filter(|digit| **digit != b'_') {
        if !digit.is_ascii_digit() {
            return None;
        }
        value = value * 10 + sign * i64::from(digit - b'0');
    }
    if signed {
        i32::try_from(value).ok().map(i32::cast_unsigned)
    } else {
        u32::try_from(value).ok()
    }
}
