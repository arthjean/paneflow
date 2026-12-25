use paneflow_api::methods::terminal::InputPart;
use paneflow_terminal_ghostty as ghostty;

#[derive(Debug)]
pub(crate) enum Part {
    Text(String),
    Paste(String),
    Key(ghostty::KeyInput),
}

pub(crate) fn read(asked: Vec<InputPart>) -> Result<Vec<Part>, String> {
    if asked.is_empty() {
        return Err("parts is empty, so there is nothing to send".into());
    }
    asked
        .into_iter()
        .enumerate()
        .map(|(index, part)| {
            let mut given = [
                part.text.map(|text| Ok(Part::Text(text))),
                part.paste.map(|text| Ok(Part::Paste(text))),
                part.key.map(|key| {
                    crate::keystroke::parse_either(&key)
                        .map(Part::Key)
                        .map_err(|error| format!("parts[{index}]: {error}"))
                }),
            ]
            .into_iter()
            .flatten();
            match (given.next(), given.next()) {
                (Some(part), None) => part,
                (None, _) => Err(format!(
                    "parts[{index}] has none of text, paste or key, so nothing was sent; the caller may be newer than this server"
                )),
                (Some(_), Some(_)) => Err(format!(
                    "parts[{index}] has more than one of text, paste and key, and each part holds exactly one"
                )),
            }
        })
        .collect()
}

fn without_controls(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            '\t' | '\n' | '\r' => character,
            _ if character.is_control() => ' ',
            _ => character,
        })
        .collect()
}

pub(crate) fn encode(
    parts: &[Part],
    terminal: &mut ghostty::DisplayTerminal,
    behind_conpty: bool,
) -> ghostty::Result<Vec<u8>> {
    let bracketed = terminal.modes()?.bracketed_paste;
    let mut bytes = Vec::new();
    for part in parts {
        match part {
            Part::Text(text) => bytes.extend_from_slice(text.as_bytes()),
            Part::Paste(text) => {
                bytes.extend(ghostty::encode_paste(&without_controls(text), bracketed)?)
            }
            Part::Key(press) => {
                let release = ghostty::KeyInput {
                    action: ghostty::KeyAction::Release,
                    text: String::new(),
                    ..press.clone()
                };
                for input in [press, &release] {
                    bytes.extend(crate::runtime::encode_client_key(
                        terminal,
                        input,
                        false,
                        behind_conpty,
                    )?);
                }
            }
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn parts(asked: Value) -> Result<Vec<Part>, String> {
        read(serde_json::from_value(asked).unwrap())
    }

    fn sent(modes: &[u8], asked: Value) -> Vec<u8> {
        let mut terminal = ghostty::DisplayTerminal::new(
            ghostty::WindowSize::new(80, 24, 8, 16).unwrap(),
            100,
            ghostty::TerminalAppearance::default(),
        )
        .unwrap();
        terminal.feed(modes).unwrap();
        encode(&parts(asked).unwrap(), &mut terminal, false).unwrap()
    }

    #[test]
    fn every_part_is_encoded_in_order_for_the_modes_of_the_terminal() {
        let asked = json!([{"text": "a\x1bb"}, {"paste": "x\r\ny\x03"}, {"key": "ctrl+c"},
            {"key": "up"}, {"paste": ""}, {"text": "", "future": 1}, {"key": "enter"}]);
        assert_eq!(sent(b"", asked.clone()), b"a\x1bbx\ry \x03\x1b[A\r");
        assert_eq!(
            sent(b"\x1b[?2004h\x1b[?1h", asked),
            b"a\x1bb\x1b[200~x\ny \x1b[201~\x03\x1bOA\r"
        );
        assert_eq!(
            sent(b"\x1b[>2u", json!([{"key": "ctrl+c"}])),
            b"\x1b[99;5u\x1b[99;5:3u",
            "a program that asks for releases gets the press and the release"
        );
        assert!(sent(b"", json!([{"text": ""}, {"paste": ""}])).is_empty());
    }

    #[test]
    fn a_paste_keeps_only_tabs_and_line_ends_of_the_control_characters() {
        let controls: String = ('\0'..='\u{9f}').filter(|c| c.is_control()).collect();
        let spaces = " ".repeat(controls.chars().count() - 3);
        let asked = json!([{"paste": format!("a{controls}b\t\r\nc")}]);
        let cleaned = |modes: &[u8]| {
            let sent = String::from_utf8(sent(modes, asked.clone())).unwrap();
            let sent = sent.replace("\x1b[200~", "").replace("\x1b[201~", "");
            let kept: String = sent.chars().filter(|c| c.is_control()).collect();
            assert_eq!(sent.matches(' ').count(), spaces.len(), "{sent:?}");
            kept
        };
        assert_eq!(cleaned(b""), "\t\r\r\t\r");
        assert_eq!(cleaned(b"\x1b[?2004h"), "\t\n\n\t\n");
    }

    #[test]
    fn one_bad_part_refuses_the_whole_list_and_is_named() {
        for (asked, wanted) in [
            (json!([]), "parts is empty"),
            (json!([{"text": "a"}, {}]), "parts[1] has none"),
            (json!([{"image": "a"}]), "parts[0] has none"),
            (
                json!([{"text": "a", "key": "b"}]),
                "parts[0] has more than one",
            ),
            (
                json!([{"text": "a", "key": "hyper+b"}]),
                "parts[0] has more than one",
            ),
            (
                json!([{"text": "a"}, {"text": "b"}, {"key": "hyper+b"}]),
                "parts[2]: invalid",
            ),
            (json!([{"key": ""}]), "parts[0]: invalid"),
        ] {
            let refusal = parts(asked.clone()).unwrap_err();
            assert!(refusal.starts_with(wanted), "{asked}: {refusal}");
        }
    }
}
