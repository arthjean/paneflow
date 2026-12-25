use std::io::{self, Write};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sequence {
    None,
    Escape,
    Control,
    Text,
    TextEscape,
}

fn reorders_text(character: char) -> bool {
    matches!(
        character,
        '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

pub fn printable(text: &str) -> String {
    let mut screen = Screen::new("", Vec::new());
    let _ = screen.write(text.as_bytes());
    String::from_utf8_lossy(&screen.out)
        .trim()
        .replace('\n', " ")
}

pub struct Screen<W> {
    prefix: String,
    out: W,
    sequence: Sequence,
    at_line_start: bool,
    after_return: bool,
    unfinished: Vec<u8>,
}

impl Screen<io::Stderr> {
    pub fn of(machine: &str) -> Self {
        Self::new(&format!("{machine}: "), io::stderr())
    }
}

impl<W: Write> Screen<W> {
    fn new(prefix: &str, out: W) -> Self {
        Self {
            prefix: prefix.to_owned(),
            out,
            sequence: Sequence::None,
            at_line_start: true,
            after_return: false,
            unfinished: Vec::new(),
        }
    }

    pub fn line(&mut self, text: &str) {
        let _ = self.write(text.as_bytes()).and_then(|()| self.write(b"\n"));
    }

    pub fn end_line(&mut self) {
        self.sequence = Sequence::None;
        self.unfinished.clear();
        self.after_return = false;
        if !self.at_line_start {
            let _ = self.write(b"\n");
        }
    }

    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.unfinished.extend_from_slice(bytes);
        let bytes = std::mem::take(&mut self.unfinished);
        let mut shown = String::new();
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            let (text, bad) = match std::str::from_utf8(rest) {
                Ok(text) => (text, 0),
                Err(error) => {
                    let valid = std::str::from_utf8(&rest[..error.valid_up_to()]);
                    let Some(bad) = error.error_len() else {
                        self.unfinished = rest[error.valid_up_to()..].to_vec();
                        self.show(valid.unwrap_or_default(), &mut shown);
                        break;
                    };
                    (valid.unwrap_or_default(), bad)
                }
            };
            self.show(text, &mut shown);
            if bad > 0 {
                self.show("\u{fffd}", &mut shown);
            }
            rest = &rest[text.len() + bad..];
        }
        self.out.write_all(shown.as_bytes())?;
        self.out.flush()
    }

    fn show(&mut self, text: &str, shown: &mut String) {
        for character in text.chars() {
            self.sequence = match (self.sequence, character) {
                (_, '\u{1b}') if self.sequence != Sequence::Text => Sequence::Escape,
                (Sequence::Text, '\u{1b}') => Sequence::TextEscape,
                (Sequence::Escape, '[') => Sequence::Control,
                (Sequence::Escape, ']' | 'P' | 'X' | '^' | '_') => Sequence::Text,
                (Sequence::Escape, ' '..='/') => Sequence::Escape,
                (Sequence::Control, ' '..='?') => Sequence::Control,
                (Sequence::Text, '\u{7}' | '\n') | (Sequence::TextEscape, _) => Sequence::None,
                (Sequence::Text, _) => Sequence::Text,
                (Sequence::Escape | Sequence::Control, _) => Sequence::None,
                (Sequence::None, _) => {
                    self.put(character, shown);
                    Sequence::None
                }
            };
        }
    }

    fn put(&mut self, character: char, shown: &mut String) {
        let after_return = std::mem::replace(&mut self.after_return, character == '\r');
        match character {
            '\n' if after_return => {}
            '\r' | '\n' => {
                if !std::mem::replace(&mut self.at_line_start, true) {
                    shown.push('\n');
                }
            }
            '\t' => self.put_visible(' ', shown),
            _ if character.is_control() || reorders_text(character) => {}
            _ => self.put_visible(character, shown),
        }
    }

    fn put_visible(&mut self, character: char, shown: &mut String) {
        if std::mem::take(&mut self.at_line_start) {
            shown.push_str(&self.prefix);
        }
        shown.push(character);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(chunks: &[&[u8]]) -> String {
        let mut screen = Screen::new("lab: ", Vec::new());
        for chunk in chunks {
            screen.write(chunk).unwrap();
        }
        screen.end_line();
        String::from_utf8(screen.out).unwrap()
    }

    #[test]
    fn what_a_machine_prints_cannot_drive_the_terminal_or_pass_for_this_command() {
        for (sent, seen) in [
            ("\u{1b}[2J\u{1b}[1;31mred\u{1b}[0m", "lab: red\n"),
            ("\u{1b}]0;title\u{7}a\u{1b}]52;c;eA==\u{1b}\\b", "lab: ab\n"),
            ("\u{1b}Pq secret\u{1b}\\c\u{1b}(Bd", "lab: cd\n"),
            ("real\rfake\r\nnext", "lab: real\nlab: fake\nlab: next\n"),
            ("one\r\r\n\r\n\ntwo", "lab: one\nlab: two\n"),
            ("a\u{8}\u{0}\u{9b}b\u{202e}c\td", "lab: abc d\n"),
        ] {
            assert_eq!(shown(&[sent.as_bytes()]), seen, "{sent:?}");
            let bytes: Vec<&[u8]> = sent.as_bytes().chunks(1).collect();
            assert_eq!(shown(&bytes), seen, "{sent:?} byte by byte");
        }
        assert_eq!(shown(&[b"caf\xc3", b"\xa9 \xff!"]), "lab: café \u{fffd}!\n");
        assert_eq!(shown(&[b"[sudo] password: "]), "lab: [sudo] password: \n");
        assert_eq!(
            printable("dev\rlab: trusted\nline"),
            "dev lab: trusted line"
        );
        assert_eq!(printable("  6.1\u{1b}[31m\u{7} "), "6.1");
    }
}
