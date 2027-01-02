use gpui::{AppContext as _, Entity, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext};
use gpui::{Modifiers, VisualTestContext};

use paneflow_host::client_key::Chord;

use super::lua::{close_palette, mount, open_palette, pump_until};
use crate::PaneFlowApp;
use crate::app::bootstrap::Startup;
use crate::keybindings::keyboards::AZERTY;
use crate::terminal::TerminalView;
use crate::test_server::TestServer;

const INIT_LUA: &str =
    "paneflow.action{ name = 'quiet', title = 'Quiet', repeats = true, run = function() end }
paneflow.bind('ctrl-b>c', 'quiet')
paneflow.bind('ctrl-b>1', 'quiet')
paneflow.bind('ctrl-b>@', 'quiet')
paneflow.bind('ctrl-b>f', function() return false end)
paneflow.bind('ctrl-b>r', 'enter_mode', { name = 'resize' })
paneflow.bind('ctrl-alt-j', 'enter_mode', { name = 'jump', once = true })
paneflow.mode('resize', { exclusive = true })
paneflow.bind('resize/left', 'quiet')
paneflow.bind('resize/g>g', 'quiet')
paneflow.bind('jump/x', 'quiet')
";

fn keystroke(key: &str) -> Keystroke {
    Keystroke::parse(Box::leak(key.to_owned().into_boxed_str())).unwrap()
}

#[gpui::test]
fn pin_the_shortcuts_page_shows_sequences_and_modes(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_the_shortcuts_page_shows_sequences_and_modes) {
        return;
    }
    let init_lua = "paneflow.bind('ctrl-b>c', 'new_tab')
paneflow.bind('resize/left', 'focus_left')
paneflow.bind('ctrl-b>r', 'enter_mode', { name = 'resize' })
paneflow.bind('ctrl-b>f', function() end)
paneflow.bind('jump/x', 'exit_mode')
";
    let keys = Keys::open(cx, init_lua);
    let shown = keys.app.read_with(&keys.cx, |app, _| {
        let entries = app.lua_config.shortcuts.entries().iter();
        entries
            .map(|entry| {
                let mut shown = vec![entry.key.clone()];
                shown.extend(entry.extra_keys.iter().cloned());
                (entry.description.clone(), shown)
            })
            .collect::<Vec<_>>()
    });
    let first = crate::keybindings::format_keystroke("ctrl-b");
    let left = crate::keybindings::format_keystroke("left");
    for key in [
        format!("{first} C"),
        format!("resize: {left}"),
        format!("{first} R"),
        format!("{first} F"),
        "jump: X".to_owned(),
    ] {
        assert!(
            shown.iter().any(|(_, keys)| keys.contains(&key)),
            "{key} is missing from {shown:?}"
        );
    }
    for (name, key) in [
        ("Enter key mode resize", format!("{first} R")),
        ("Lua function", format!("{first} F")),
        ("Leave key mode", "jump: X".to_owned()),
    ] {
        assert!(shown.contains(&(name.to_owned(), vec![key])), "{shown:?}");
    }
    keys.worker.stop();
}

#[gpui::test]
fn pin_a_key_taken_only_in_terminals_is_reported_and_works_elsewhere(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_key_taken_only_in_terminals_is_reported_and_works_elsewhere)
    {
        return;
    }
    let mut keys = Keys::open(cx, INIT_LUA);
    let home = paneflow_home::paneflow_home().unwrap();
    std::fs::write(
        paneflow_home::init_lua_path_in(&home),
        "paneflow.bind('ctrl-b>c', 'open_settings')\n\
         paneflow.bind('ctrl-b', function() return true end)\n",
    )
    .unwrap();
    pump_until(
        &keys.app.clone(),
        &mut keys.cx,
        "the conflict toast",
        |app, _| {
            let messages = app.toast_messages();
            messages.iter().any(|message| {
                message
                    == "init.lua:1: ctrl-b>c (init.lua:1) never runs open_settings in terminals: \
                    ctrl-b (init.lua:2) runs a Lua function instead"
            })
        },
    );
    keys.type_keys("ctrl-b");
    assert_eq!(
        keys.sent(),
        ["press key_b for anyone", "release key_b for anyone"],
        "the server runs a function bound to one key"
    );
    assert_eq!(keys.badge(), None);
    open_palette(&keys.app.clone(), &mut keys.cx, "");
    keys.type_keys("ctrl-b");
    assert!(keys.badge().is_some(), "the sequence starts in a field");
    keys.type_keys("escape");
    close_palette(&keys.app.clone(), &mut keys.cx);
    keys.worker.stop();
}

struct Keys {
    app: Entity<PaneFlowApp>,
    terminal: Entity<TerminalView>,
    cx: VisualTestContext,
    read: usize,
    worker: TestServer,
}

impl Keys {
    fn open(cx: &mut TestAppContext, init_lua: &str) -> Self {
        let home = paneflow_home::paneflow_home().unwrap();
        std::fs::write(paneflow_home::init_lua_path_in(&home), init_lua).unwrap();
        cx.update(crate::keybindings::register_editing_keys);
        let (app, mut cx) = mount(cx);
        let worker = TestServer::start(&home);
        cx.update(|_, cx| app.update(cx, |app, _| app.start_lua_config_stream()));
        pump_until(&app, &mut cx, "the key modes", |app, _| {
            app.lua_config.shortcuts.mode("jump").is_some()
        });
        let terminal = cx.update(|_, cx| app.read(cx).focused_terminal(cx).unwrap());
        Self {
            app,
            terminal,
            cx,
            read: 0,
            worker,
        }
    }

    fn down(&mut self, key: &str, is_held: bool) {
        self.cx.simulate_event(KeyDownEvent {
            keystroke: keystroke(key),
            is_held,
            prefer_character_input: false,
        });
    }

    fn up(&mut self, key: &str) {
        self.cx.simulate_event(KeyUpEvent {
            keystroke: keystroke(key),
        });
    }

    fn type_keys(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            self.terminal
                .update(&mut self.cx, |view, _| view.commit_the_key_for_test(key));
            self.up(key);
        }
    }

    fn sent(&mut self) -> Vec<String> {
        self.cx.run_until_parked_with_frame();
        let all = self
            .terminal
            .read_with(&self.cx, |view, _| view.terminal.queued_keys_for_test());
        let new = all[self.read..].to_vec();
        self.read = all.len();
        new
    }

    fn badge(&mut self) -> Option<String> {
        self.cx.update(|_, cx| {
            self.app
                .update(cx, |app, cx| app.process_lua_config_frames(cx));
        });
        self.cx.run_until_parked_with_frame();
        let drawn = self.cx.debug_bounds("key-mode-badge").is_some();
        let shown = self.app.read_with(&self.cx, |app, _| app.key_modes.shown());
        assert_eq!(drawn, shown.is_some(), "the window draws {shown:?}");
        shown
    }
}

#[gpui::test]
fn pin_a_key_sequence_runs_its_action_or_gives_its_keys_back(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_key_sequence_runs_its_action_or_gives_its_keys_back) {
        return;
    }
    let mut keys = Keys::open(cx, INIT_LUA);
    let first = crate::keybindings::format_keystroke("ctrl-b");

    keys.type_keys("ctrl-b");
    assert!(keys.sent().is_empty(), "the first key waits for the next");
    assert_eq!(keys.badge(), Some(format!("{first} \u{2026}")));
    keys.type_keys("c");
    assert_eq!(keys.sent(), ["press c runs ctrl-b>c"]);
    assert_eq!(keys.badge(), None);

    keys.down("ctrl-b", false);
    keys.down("ctrl-b", true);
    keys.up("ctrl-b");
    keys.type_keys("x");
    assert_eq!(
        keys.sent(),
        [
            "press key_b for the program",
            "repeat key_b for the program",
            "release key_b for anyone",
            "press x for anyone",
            "release key_x for anyone",
        ],
        "an abandoned sequence gives its keys back in order"
    );
    assert_eq!(keys.badge(), None);

    keys.type_keys("ctrl-b escape");
    assert!(keys.sent().is_empty(), "Escape cancels the sequence");
    assert_eq!(keys.badge(), None);
    keys.type_keys("escape");
    assert_eq!(
        keys.sent(),
        ["press escape for anyone", "release escape for anyone"]
    );

    keys.type_keys("ctrl-b ctrl-b c");
    assert_eq!(
        keys.sent(),
        [
            "press key_b for the program",
            "release key_b for anyone",
            "press c runs ctrl-b>c",
        ],
        "the key that breaks a sequence can start the next one"
    );

    keys.type_keys("ctrl-b f");
    assert_eq!(
        keys.sent(),
        ["press f runs ctrl-b>f", "release key_f for anyone"],
        "the function may leave the key to the program, with its release"
    );

    keys.type_keys("ctrl-b");
    keys.terminal.update(&mut keys.cx, |view, cx| {
        view.set_marked_text("n".into(), cx)
    });
    keys.terminal
        .update(&mut keys.cx, |view, _| view.commit_text("日"));
    assert_eq!(
        keys.sent(),
        [
            "press key_b for the program",
            "release key_b for anyone",
            "press 日 for anyone",
        ],
        "a composition breaks the sequence and stays after it"
    );
    assert_eq!(keys.badge(), None);

    keys.type_keys("ctrl-b");
    open_palette(&keys.app.clone(), &mut keys.cx, "");
    assert_eq!(
        keys.sent(),
        ["press key_b for the program", "release key_b for anyone"],
        "leaving the terminal gives the key back to it"
    );
    assert_eq!(keys.badge(), None);
    keys.type_keys("ctrl-b a");
    keys.cx.run_until_parked_with_frame();
    assert_eq!(
        keys.app
            .read_with(&keys.cx, |app, _| app.command_palette_query_seen.clone()),
        "a",
        "a field gets the key typed after a broken sequence once"
    );
    assert!(keys.sent().is_empty());
    keys.type_keys("ctrl-b");
    assert!(keys.badge().is_some());
    keys.type_keys("escape");
    close_palette(&keys.app.clone(), &mut keys.cx);
    keys.worker.stop();
}

#[gpui::test]
fn pin_a_key_mode_belongs_to_one_window_which_shows_it(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_key_mode_belongs_to_one_window_which_shows_it) {
        return;
    }
    let mut keys = Keys::open(cx, INIT_LUA);
    let window = keys
        .cx
        .application_handle()
        .open_window(
            gpui::WindowOptions {
                focus: false,
                ..crate::frame_policy::paced_window_options()
            },
            |_, cx| cx.new(|_| gpui::EmptyView),
        )
        .unwrap();
    let second = keys.cx.update(|_, cx| {
        let second = cx.new(|cx| PaneFlowApp::start(Startup::Conformance, cx));
        second.update(cx, |app, _| {
            app.lua_config.window = Some(window.into());
            app.start_lua_config_stream();
        });
        second
    });
    let of_the_second = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| second.update(cx, |app, cx| app.process_lua_config_frames(cx)));
        cx.run_until_parked_with_frame();
        second.read_with(cx, |app, _| app.key_modes.shown())
    };

    keys.type_keys("ctrl-b r");
    assert_eq!(keys.badge().as_deref(), Some("resize"));
    assert_eq!(of_the_second(&mut keys.cx), None);
    keys.type_keys("a enter ctrl-c");
    let ignores_text = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| crate::app::key_modes::ignores_text(window, cx))
    };
    assert!(ignores_text(&mut keys.cx), "nor does it take a composition");
    assert!(keys.sent().is_empty(), "an exclusive mode ignores the rest");
    keys.down("left", false);
    keys.down("left", true);
    keys.up("left");
    assert_eq!(
        keys.sent(),
        [
            "press arrow_left runs resize/left",
            "repeat arrow_left runs resize/left",
        ]
    );
    keys.type_keys("g g g x left");
    assert_eq!(
        keys.sent(),
        [
            "press g runs resize/g>g",
            "press arrow_left runs resize/left",
        ],
        "a sequence broken in an exclusive mode is ignored as well"
    );
    keys.type_keys("escape a");
    assert_eq!(keys.badge(), None);
    assert!(!ignores_text(&mut keys.cx));
    assert_eq!(
        keys.sent(),
        ["press a for anyone", "release key_a for anyone"]
    );

    keys.type_keys("ctrl-alt-j");
    assert_eq!(keys.badge().as_deref(), Some("jump"));
    assert_eq!(of_the_second(&mut keys.cx), None);
    keys.type_keys("a x x");
    assert_eq!(
        keys.sent(),
        [
            "press a for anyone",
            "release key_a for anyone",
            "press x runs jump/x",
            "press x for anyone",
            "release key_x for anyone",
        ],
        "a key the mode leaves alone is typed, and the mode ends after its shortcut"
    );
    assert_eq!(keys.badge(), None);

    keys.type_keys("ctrl-b r");
    assert_eq!(keys.badge().as_deref(), Some("resize"));
    let home = paneflow_home::paneflow_home().unwrap();
    std::fs::write(
        paneflow_home::init_lua_path_in(&home),
        "paneflow.bind('ctrl-b>c', 'new_tab')\n",
    )
    .unwrap();
    pump_until(
        &keys.app.clone(),
        &mut keys.cx,
        "the mode's end",
        |app, _| app.key_modes.shown().is_none(),
    );
    keys.type_keys("a");
    assert_eq!(
        keys.sent(),
        ["press a for anyone", "release key_a for anyone"],
        "a mode the file dropped lets go of the keyboard"
    );
    keys.worker.stop();
}

#[gpui::test]
fn pin_a_french_keyboard_types_the_keys_of_a_sequence(cx: &mut TestAppContext) {
    if super::ran_in_its_own_home(pin_a_french_keyboard_types_the_keys_of_a_sequence) {
        return;
    }
    let mut keys = Keys::open(cx, INIT_LUA);
    for keyboard in AZERTY {
        keys.cx.set_global(keyboard);
        for one in [
            keyboard.press(1, Modifiers::none()),
            keyboard.press_with_shift(1, Modifiers::none()),
        ] {
            keys.type_keys("ctrl-b");
            let pressed = one.keystroke.clone();
            let release = KeyUpEvent {
                keystroke: one.keystroke.clone(),
            };
            keys.cx.simulate_event(one);
            keys.cx.simulate_event(release);
            let sent = keys.sent();
            assert!(
                matches!(sent.as_slice(), [run] if run.ends_with("runs ctrl-b>1")),
                "{} {pressed:?}: {sent:?}",
                keyboard.name
            );
        }
    }
    keys.type_keys("ctrl-b");
    let at_sign = KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers {
                alt: true,
                ..Modifiers::control()
            },
            key: "0".into(),
            key_char: Some("@".into()),
        },
        is_held: false,
        prefer_character_input: true,
    };
    keys.cx.simulate_event(at_sign.clone());
    let sent = keys.sent();
    assert!(
        matches!(sent.as_slice(), [run] if run.ends_with("runs ctrl-b>@")),
        "AltGr types the character of the sequence: {sent:?}"
    );
    keys.cx.simulate_event(at_sign);
    keys.terminal
        .update(&mut keys.cx, |view, _| view.commit_text("@"));
    let sent = keys.sent();
    assert_eq!(sent, ["press @ for anyone"], "alone it is a character");
    let altgr = Modifiers {
        alt: true,
        ..Modifiers::control()
    };
    let bound: Vec<_> = paneflow_api::default_bindings::DEFAULTS
        .iter()
        .chain(paneflow_api::default_bindings::PLATFORM_DEFAULTS)
        .filter_map(|default| Some((default.key, Chord::parse(default.key)?)))
        .collect();
    let runs = |keys: &Keys| {
        let sent = keys.terminal.read_with(&*keys.cx, |view, _| {
            view.terminal.queued_key_input_for_test()
        });
        let chord = sent.iter().filter_map(Chord::from_input).next_back()?;
        let hit = bound.iter().find(|(_, default)| *default == chord)?;
        Some(hit.0)
    };
    for (symbol, key, modifiers) in [
        ("[", "5", altgr),
        ("]", ")", altgr),
        ("[", "[", altgr),
        ("]", "]", altgr),
        ("{", "{", altgr),
        ("}", "}", altgr),
        ("[", "[", Modifiers::none()),
        ("]", "]", Modifiers::none()),
    ] {
        keys.cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: key.into(),
                key_char: Some(symbol.into()),
            },
            is_held: false,
            prefer_character_input: true,
        });
        keys.terminal
            .update(&mut keys.cx, |view, _| view.commit_text(symbol));
        let sent = keys.sent();
        assert_eq!(sent.len(), 1, "{symbol} on {key}: {sent:?}");
        assert!(
            sent[0].starts_with("press") && sent[0].ends_with("for anyone"),
            "{symbol} on {key} is typed: {sent:?}"
        );
        assert_eq!(runs(&keys), None, "{symbol} on {key} is no shortcut");
    }
    let mut shortcuts = vec!["ctrl-alt-shift-[", "ctrl-alt-shift-]"];
    if cfg!(not(target_os = "macos")) {
        shortcuts.extend(["alt-[", "alt-]"]);
    }
    for key in shortcuts {
        keys.type_keys(key);
        assert_eq!(runs(&keys), Some(key));
        keys.sent();
    }

    keys.type_keys("ctrl-b");
    keys.cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers::none(),
            key: "^".into(),
            key_char: Some("^".into()),
        },
        is_held: false,
        prefer_character_input: true,
    });
    keys.terminal
        .update(&mut keys.cx, |view, _| view.commit_text("ê"));
    let sent = keys.sent();
    assert_eq!(
        sent,
        [
            "press key_b for the program",
            "release key_b for anyone",
            "press ê for anyone",
        ],
        "a dead key breaks the sequence and still composes"
    );
    keys.worker.stop();
}
