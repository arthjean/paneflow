use super::super::{direct_key, ghostty_key_input, ghostty_text_key_input};
use gpui::{Keystroke, Modifiers};
use paneflow_host::client_key::{from_wire, to_wire};
use paneflow_terminal_ghostty::{
    DisplayTerminal, Key, KeyAction, KeyInput, TerminalAppearance, WindowSize,
};

fn corpus() -> Vec<(String, KeyInput)> {
    let mut cases = Vec::new();
    let mut add = |key: &str, mods: &str, text: Option<&str>| {
        let stroke = Keystroke {
            key: key.into(),
            key_char: text.map(String::from),
            modifiers: Modifiers {
                shift: mods.contains("shift"),
                control: mods.contains("ctrl"),
                alt: mods.contains("alt"),
                platform: mods.contains("super"),
                ..Default::default()
            },
        };
        let name = format!("{mods}+{key} {text:?}");
        let mut input = match text {
            Some(text) => ghostty_text_key_input(&stroke, KeyAction::Press, true, text),
            None => ghostty_key_input(&stroke, KeyAction::Press)
                .unwrap_or_else(|| panic!("no replica input for {name}")),
        };
        if key == "dead" {
            input.composing = true;
        }
        cases.push((name, input));
    };
    for c in ('a'..='z').chain('0'..='9').chain("-=[]\\;',./`".chars()) {
        let key = c.to_string();
        add(&key, "", Some(&key));
    }
    for n in 1..=25 {
        add(&format!("f{n}"), "", None);
    }
    for key in ["up", "down", "left", "right", "a", "v"] {
        for mods in [
            "",
            "shift",
            "ctrl",
            "alt",
            "super",
            "ctrl+alt",
            "shift+alt",
            "shift+ctrl+alt+super",
        ] {
            add(key, mods, None);
        }
    }
    for key in [
        "enter",
        "tab",
        "backspace",
        "delete",
        "escape",
        "home",
        "end",
        "pageup",
        "pagedown",
        "insert",
        "space",
    ] {
        add(key, "", None);
    }
    add("a", "shift", Some("A"));
    add("e", "ctrl+alt", Some("€"));
    add("dead", "", Some(""));
    add("e", "", Some("é"));
    add("ime", "", Some("日本語"));
    cases
}

fn terminal(cursor: bool, keypad: bool, kitty: u8) -> DisplayTerminal {
    let mut terminal = DisplayTerminal::new(
        WindowSize::new(80, 24, 8, 16).unwrap(),
        100,
        TerminalAppearance::default(),
    )
    .unwrap();
    if cursor {
        terminal.feed(b"\x1b[?1h").unwrap();
    }
    if keypad {
        terminal.feed(b"\x1b=").unwrap();
    }
    if kitty != 0 {
        terminal.feed(format!("\x1b[>{kitty}u").as_bytes()).unwrap();
    }
    let modes = terminal.modes().unwrap();
    assert_eq!(modes.application_cursor, cursor);
    assert_eq!(modes.application_keypad, keypad);
    assert_eq!(modes.kitty_keyboard, kitty != 0);
    terminal
}

#[test]
fn client_key_matches_replica_bytes() {
    let cases = corpus();
    for (cursor, keypad, kitty) in [
        (false, false, 0),
        (true, false, 0),
        (false, true, 0),
        (true, true, 0),
    ]
    .into_iter()
    .chain([1, 2, 4, 8, 16, 31].map(|flags| (false, false, flags)))
    {
        let mut replica = terminal(cursor, keypad, kitty);
        let mut server = terminal(cursor, keypad, kitty);
        for (name, original) in &cases {
            let mut input = original.clone();
            for action in [KeyAction::Press, KeyAction::Repeat, KeyAction::Release] {
                input.action = action;
                if action == KeyAction::Release {
                    input.text.clear();
                    input.composing = false;
                }
                let context =
                    format!("{name} {action:?} cursor={cursor} keypad={keypad} kitty={kitty}");
                let event = to_wire(&input).unwrap_or_else(|e| panic!("{context}: {e}"));
                let json = serde_json::to_vec(&event).unwrap();
                let decoded = from_wire(serde_json::from_slice(&json).unwrap())
                    .unwrap_or_else(|e| panic!("{context}: {e}"));
                assert_eq!(decoded, input, "{context}");
                assert_eq!(
                    server.encode_key(&decoded).unwrap(),
                    replica.encode_key(&input).unwrap(),
                    "{context}"
                );
            }
        }
    }
}

#[test]
fn client_key_matches_protocol_fields_for_altgr() {
    let stroke = Keystroke {
        key: "e".into(),
        key_char: Some("€".into()),
        modifiers: Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        },
    };
    let input = ghostty_text_key_input(&stroke, KeyAction::Press, true, "€");
    assert_eq!(
        serde_json::to_value(to_wire(&input).unwrap()).unwrap(),
        serde_json::json!({
            "key": "key_e", "mods": "ctrl+alt", "consumed_mods": "ctrl+alt", "text": "€",
            "unshifted_codepoint": 101, "composing": false, "action": "press"
        })
    );
}

#[test]
fn a_shifted_symbol_shortcut_names_a_key_every_server_parses() {
    for (symbol, wire, kitty) in [
        (
            "+",
            serde_json::json!({
                "key": "equal", "mods": "shift+ctrl", "consumed_mods": "", "text": "",
                "unshifted_codepoint": 61, "composing": false, "action": "press"
            }),
            "\x1b[61;6u",
        ),
        (
            "_",
            serde_json::json!({
                "key": "minus", "mods": "shift+ctrl", "consumed_mods": "shift", "text": "_",
                "unshifted_codepoint": 45, "composing": false, "action": "press"
            }),
            "\x1b[45;6u",
        ),
    ] {
        let stroke = Keystroke {
            key: symbol.into(),
            key_char: None,
            modifiers: Modifiers::control(),
        };
        let input = direct_key(&stroke, false, false, KeyAction::Press).unwrap();
        assert_eq!(
            serde_json::to_value(to_wire(&input).unwrap()).unwrap(),
            wire,
            "{symbol}"
        );
        assert_eq!(
            terminal(false, false, 1).encode_key(&input).unwrap(),
            kitty.as_bytes(),
            "{symbol} under the Kitty keyboard protocol"
        );
    }
}

#[test]
fn an_alt_symbol_without_a_control_byte_leaves_its_encoding_to_the_server() {
    for (modifiers, mods) in [
        (
            Modifiers {
                control: true,
                alt: true,
                ..Default::default()
            },
            "shift+ctrl+alt",
        ),
        (
            Modifiers {
                platform: true,
                alt: true,
                ..Default::default()
            },
            "shift+alt+super",
        ),
    ] {
        let stroke = Keystroke {
            key: "&".into(),
            key_char: None,
            modifiers,
        };
        let input = direct_key(&stroke, true, false, KeyAction::Press).unwrap();
        assert_eq!(
            serde_json::to_value(to_wire(&input).unwrap()).unwrap(),
            serde_json::json!({
                "key": "digit_7", "mods": mods, "consumed_mods": "", "text": "",
                "unshifted_codepoint": 0, "composing": false, "action": "press"
            })
        );
    }
}

#[test]
fn client_key_reports_an_unrepresentable_logical_key() {
    let stroke = Keystroke {
        key: "é".into(),
        key_char: None,
        modifiers: Modifiers::default(),
    };
    let input = ghostty_key_input(&stroke, KeyAction::Press).unwrap();
    assert_eq!(input.key, Key::Character('é'));
    assert!(input.text.is_empty());
    assert_eq!(
        to_wire(&input).unwrap_err(),
        "unsupported key Character('é')"
    );
}

#[test]
fn client_key_preserves_committed_text_without_a_physical_code() {
    let stroke = Keystroke {
        key: "é".into(),
        key_char: Some("é".into()),
        modifiers: Modifiers::default(),
    };
    let input = ghostty_text_key_input(&stroke, KeyAction::Press, true, "é");
    assert_eq!(input.key, Key::Character('é'));
    let wire = to_wire(&input).unwrap();
    assert_eq!(wire.key, "unidentified");
    let decoded =
        from_wire(serde_json::from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap()).unwrap();
    assert_eq!(decoded.text, "é");
    assert_eq!(decoded.unshifted_codepoint, Some('é'));

    for (cursor, keypad, kitty) in [(false, false, 0), (true, false, 0), (false, true, 0)]
        .into_iter()
        .chain([1, 2, 4, 8, 16, 31].map(|flags| (false, false, flags)))
    {
        let mut replica = terminal(cursor, keypad, kitty);
        let mut server = terminal(cursor, keypad, kitty);
        let expected = replica.encode_key(&input).unwrap();
        if !cursor && !keypad && kitty == 0 {
            assert_eq!(expected, "é".as_bytes());
        }
        assert_eq!(
            server.encode_key(&decoded).unwrap(),
            expected,
            "cursor={cursor} keypad={keypad} kitty={kitty}"
        );
    }
}
