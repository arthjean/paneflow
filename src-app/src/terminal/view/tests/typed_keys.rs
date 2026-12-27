use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{Entity, KeyDownEvent, KeyUpEvent, VisualTestContext};
use paneflow_wire::transport::{RecvHalf, RemoteStream, SendHalf};

use super::*;
use crate::test_server::first_frame;

const SHORTCUT: &str = "ctrl-alt-shift-k";
const FAILING_SHORTCUT: &str = "ctrl-alt-shift-j";
const LETTER_SHORTCUT: &str = "y";
const WITHOUT_EFFECT: &str = "cmd-shift-y";

const INIT_LUA: &str = "paneflow.action{ name = 'quiet', title = 'Quiet', run = function() end }
paneflow.action{ name = 'broken', title = 'Broken', run = function() error('broken') end }
paneflow.bind('ctrl-alt-shift-k', 'quiet')
paneflow.bind('ctrl-alt-shift-j', 'broken')
paneflow.bind('y', 'quiet')
";

const A_PAUSE: Duration = Duration::from_millis(1_200);
const NO_GAP: Duration = Duration::ZERO;

type HeldKey = (Arc<Mutex<SendHalf>>, Vec<u8>);

#[derive(Default)]
struct KeyLane {
    round_trip_ms: AtomicU64,
    unanswered: Mutex<Vec<String>>,
    held: AtomicBool,
    unreachable: AtomicBool,
    waiting: Mutex<Vec<HeldKey>>,
    sent: Mutex<Vec<String>>,
}

impl KeyLane {
    fn hold(&self) {
        self.held.store(true, Ordering::Release);
    }

    fn let_go(&self) {
        let mut waiting = self.waiting.lock().unwrap();
        self.held.store(false, Ordering::Release);
        for (writer, payload) in waiting.drain(..) {
            writer
                .lock()
                .unwrap()
                .send_all(&payload, Duration::from_secs(5))
                .expect("the held key leaves");
        }
    }

    fn lose(&self) {
        let mut waiting = self.waiting.lock().unwrap();
        self.held.store(false, Ordering::Release);
        waiting.clear();
        self.unanswered.lock().unwrap().clear();
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }

    fn endpoint(self: &Arc<Self>, server: std::path::PathBuf) -> paneflow_wire::Endpoint {
        let lane = Arc::clone(self);
        paneflow_wire::Endpoint::remote("lab", move |timeout| {
            if lane.unreachable.load(Ordering::Acquire) {
                return Err(std::io::ErrorKind::ConnectionRefused.into());
            }
            let duplex = paneflow_wire::Duplex::connect(&server, timeout)?;
            let peer = duplex.peer();
            let (reader, writer) = duplex.split();
            let writer = Arc::new(Mutex::new(writer));
            let (delayed, on_the_way) = std::sync::mpsc::channel::<(Instant, Vec<u8>)>();
            let far_end = Arc::clone(&writer);
            std::thread::spawn(move || {
                for (arrives_at, payload) in on_the_way {
                    std::thread::sleep(arrives_at.saturating_duration_since(Instant::now()));
                    let mut far_end = far_end.lock().unwrap();
                    if far_end.send_all(&payload, Duration::from_secs(5)).is_err() {
                        return;
                    }
                }
            });
            Ok(KeyTunnel {
                lane: Arc::clone(&lane),
                peer,
                reader: Mutex::new(reader),
                writer,
                delayed: Mutex::new(delayed),
                heard: Mutex::default(),
            })
        })
        .expect("a remote endpoint")
    }
}

struct KeyTunnel {
    lane: Arc<KeyLane>,
    peer: paneflow_wire::Peer,
    reader: Mutex<RecvHalf>,
    writer: Arc<Mutex<SendHalf>>,
    delayed: Mutex<std::sync::mpsc::Sender<(Instant, Vec<u8>)>>,
    heard: Mutex<Vec<u8>>,
}

impl RemoteStream for KeyTunnel {
    fn recv(&self, buffer: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        let count = self
            .reader
            .lock()
            .unwrap()
            .recv(buffer, Instant::now() + timeout)?;
        let mut unanswered = self.lane.unanswered.lock().unwrap();
        let mut heard = self.heard.lock().unwrap();
        heard.extend_from_slice(&buffer[..count]);
        if heard.starts_with(b"HTTP/") {
            let Some(end) = heard.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
                return Ok(count);
            };
            heard.drain(..end + 4);
        }
        while let Some(frame) = first_frame(&heard) {
            heard.drain(..frame.end);
            let answer = String::from_utf8_lossy(&frame.content);
            unanswered.retain(|id| !answer.contains(&format!("\"id\":\"{id}\"")));
        }
        Ok(count)
    }

    fn send_all(&self, payload: &[u8], timeout: Duration) -> std::io::Result<()> {
        let request: serde_json::Value = first_frame(payload)
            .filter(|frame| frame.is_text)
            .map(|frame| serde_json::from_slice(&frame.content).expect("a readable request"))
            .unwrap_or_default();
        let payload_of_one = [request["payload"].clone()];
        let keys = match request["method"].as_str() {
            Some("client.key") => payload_of_one.as_slice(),
            Some("client.keys") => request["payload"]["keys"].as_array().unwrap(),
            _ => &[],
        };
        let is_key = !keys.is_empty();
        if is_key {
            let id = request["id"].as_str().unwrap_or_default().to_owned();
            self.lane.unanswered.lock().unwrap().push(id);
        }
        for typed in keys {
            let key = &typed["key"];
            let shortcut_only = typed["shortcut_only"] == true;
            self.lane.sent.lock().unwrap().push(format!(
                "{}{} {}",
                if shortcut_only { "shortcut-only " } else { "" },
                key["action"].as_str().unwrap_or_default(),
                key["key"].as_str().unwrap_or_default()
            ));
        }
        if is_key || request["payload"]["event"]["type"] == "paste" {
            let mut waiting = self.lane.waiting.lock().unwrap();
            if self.lane.held.load(Ordering::Acquire) {
                waiting.push((Arc::clone(&self.writer), payload.to_vec()));
                return Ok(());
            }
        }
        let round_trip = Duration::from_millis(self.lane.round_trip_ms.load(Ordering::Acquire));
        if !round_trip.is_zero() {
            let arrives_at = Instant::now() + round_trip;
            let delayed = self.delayed.lock().unwrap();
            return delayed
                .send((arrives_at, payload.to_vec()))
                .map_err(std::io::Error::other);
        }
        self.writer.lock().unwrap().send_all(payload, timeout)
    }

    fn break_off(&self) {
        self.peer.break_off();
    }
}

struct TypedPane<'a> {
    terminal: Entity<TerminalView>,
    cx: &'a mut VisualTestContext,
    lane: Arc<KeyLane>,
    link: paneflow_wire::link::Link,
    shared: SharedTerminal,
    _home: tempfile::TempDir,
}

impl<'a> TypedPane<'a> {
    fn open(cx: &'a mut gpui::TestAppContext, init_lua: &str, bound: &str) -> Self {
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(paneflow_home::init_lua_path_in(home.path()), init_lua).unwrap();
        let shared = SharedTerminal::start_in(home.path());
        shared.wait_bound(bound);
        let lane = Arc::new(KeyLane::default());
        let endpoint = lane.endpoint(shared.server.as_ref().unwrap().endpoint.clone());
        let link = paneflow_wire::link::Link::open(
            endpoint,
            paneflow_wire::link::LinkHello::new(
                "app",
                crate::terminal::host_link::CLIENT_NAME,
                env!("CARGO_PKG_VERSION"),
            ),
            |_, _| {},
        )
        .unwrap();
        let (workspace, surface) = (shared.workspace, shared.surface);
        let (session, viewer) = (shared.session.clone(), link.clone());
        let (terminal, _host, cx) = hosted_terminal_built_by(cx, move |_, cx| {
            TerminalView::attach_existing(
                workspace,
                None,
                None,
                session,
                Some((surface, viewer)),
                cx,
            )
        });
        SharedTerminal::wait_attached(&terminal, cx);
        redraw(cx);
        focus_terminal(&terminal, cx);
        settle_until(cx, "the prompt", |cx| {
            terminal.read_with(cx, |view, _| {
                let text = view.terminal.session_backend().select_all_text();
                text.is_some_and(|text| text.trim_end().ends_with(['>', '$', '#']))
            })
        });
        let filler = "echo PF_FILLER\r".repeat(60).into_bytes();
        terminal.update(cx, |view, _| {
            let _ = view.terminal.write_to_pty(filler);
        });
        let gap = if cfg!(windows) { "^" } else { "''" };
        let last = format!("echo PF_{gap}BOTTOM\r").into_bytes();
        terminal.update(cx, |view, _| {
            let _ = view.terminal.write_to_pty(last);
        });
        settle_until(cx, "the last echo", |cx| {
            terminal.read_with(cx, |view, _| {
                let text = view.terminal.session_backend().select_all_text();
                text.is_some_and(|text| text.contains("PF_BOTTOM"))
            })
        });
        Self {
            terminal,
            cx,
            lane,
            link,
            shared,
            _home: home,
        }
    }

    fn run_a_program_without_bracketed_paste(&mut self) {
        let terminal = self.terminal.clone();
        if cfg!(unix) {
            terminal.read_with(self.cx, |view, _| {
                let _ = view.terminal.write_to_pty(b"cat\rPF_CAT\r".to_vec());
            });
            settle_until(self.cx, "a program without bracketed paste", |cx| {
                terminal.read_with(cx, |view, _| {
                    let text = view.terminal.session_backend().select_all_text();
                    !view.bracketed_paste_enabled()
                        && text.is_some_and(|text| text.matches("PF_CAT").count() == 2)
                })
            });
        }
    }

    fn rows_from_the_top(&mut self) -> usize {
        self.terminal
            .read_with(self.cx, |view, _| view.terminal.write_output(b""));
        published(&self.terminal, self.cx).rows_from_top()
    }

    fn scroll_to_the_top(&mut self) -> usize {
        self.terminal.update(self.cx, |view, _| {
            view.stop_scroll_motion();
            let _ = view.terminal.session_backend().scroll_to_viewport_row(0);
        });
        let terminal = self.terminal.clone();
        settle_until(self.cx, "the top of the history", |cx| {
            terminal.read_with(cx, |view, _| {
                let metrics = view.terminal.session_backend().grid_metrics();
                metrics.display_offset > 0
                    && metrics.topmost_line.0 == -(metrics.display_offset as i32)
            })
        });
        self.rows_from_the_top()
    }

    fn down(&mut self, key: &'static str, is_held: bool) {
        self.cx.simulate_event(KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).expect("a key"),
            is_held,
            prefer_character_input: false,
        });
    }

    fn up(&mut self, key: &'static str) {
        self.cx.simulate_event(KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).expect("a key"),
        });
    }

    fn typed_while_the_server_is_slow(&mut self, keys: &[&'static str]) -> Vec<String> {
        let sent = self.lane.sent().len();
        self.lane.hold();
        for key in keys {
            self.down(key, false);
            self.up(key);
        }
        self.wait_sent(sent + 1);
        self.lane.let_go();
        self.wait_at_the_bottom(&keys.join(" "));
        self.every_key_so_far_is_answered();
        let mut sent = self.lane.sent().split_off(sent);
        sent.retain(|key| !key.ends_with(" key_y"));
        sent
    }

    fn type_and_wait(&mut self, text: &str) {
        let sent = self.lane.sent().len();
        self.type_text(text, NO_GAP);
        self.wait_answered(sent + 2 * text.len());
    }

    fn wait_answered(&mut self, count: usize) {
        self.wait_sent(count);
        let lane = Arc::clone(&self.lane);
        settle_until(self.cx, "the answer to the last key", |_| {
            lane.unanswered.lock().unwrap().is_empty()
        });
    }

    fn screen(&mut self) -> String {
        self.terminal.read_with(self.cx, |view, _| {
            let text = view.terminal.session_backend().select_all_text();
            text.unwrap_or_default().replace(['\r', '\n'], "")
        })
    }

    fn type_text(&mut self, text: &str, gap: Duration) {
        for letter in text.chars() {
            let key: &'static str = match letter {
                ' ' => "space",
                '\r' => "enter",
                '_' => "shift-_",
                letter => Box::leak(letter.to_string().into_boxed_str()),
            };
            self.cx.simulate_keystrokes(key);
            self.up(key);
            std::thread::sleep(gap);
        }
    }

    fn wait_sent(&mut self, count: usize) {
        let lane = Arc::clone(&self.lane);
        settle_until(self.cx, "the keys leaving the window", |_| {
            lane.sent().len() >= count
        });
    }

    fn every_key_so_far_is_answered(&mut self) {
        let sent = self.lane.sent();
        let marks = |sent: &[String]| sent.iter().filter(|key| *key == "press key_y").count();
        let before = marks(&sent);
        let lane = Arc::clone(&self.lane);
        for expected in [before + 1, before + 2] {
            self.cx.simulate_keystrokes(WITHOUT_EFFECT);
            settle_until(self.cx, "the marker key", |_| {
                marks(&lane.sent()) >= expected
            });
        }
        let handled = format!("PF_HANDLED_{before}");
        let names_the_window = if cfg!(windows) {
            format!("title {handled}\r")
        } else {
            format!("\x15printf '\\033]2;{handled}\\007'\r")
        };
        let terminal = self.terminal.clone();
        terminal.read_with(self.cx, |view, _| {
            let _ = view.terminal.write_to_pty(names_the_window.into_bytes());
        });
        settle_until(self.cx, "the window handling every answer", |cx| {
            terminal.read_with(cx, |view, _| view.terminal.title.contains(&handled))
        });
    }

    fn wait_at_the_bottom(&mut self, after: &str) {
        let terminal = self.terminal.clone();
        settle_until(
            self.cx,
            &format!("{after} bringing the view to the bottom"),
            |cx| {
                terminal.read_with(cx, |view, _| {
                    let backend = view.terminal.session_backend();
                    backend.grid_metrics().display_offset == 0
                })
            },
        );
    }

    fn close(self) {
        drop(self.terminal);
        self.cx.run_until_parked();
        self.link.close();
        self.shared.stop();
    }
}

#[gpui::test]
fn a_shortcut_keeps_the_place_in_the_history(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let place = pane.scroll_to_the_top();
    for typed in [SHORTCUT, FAILING_SHORTCUT, LETTER_SHORTCUT, WITHOUT_EFFECT] {
        pane.cx.simulate_keystrokes(typed);
        pane.every_key_so_far_is_answered();
        assert_eq!(pane.rows_from_the_top(), place, "{typed}");
    }
    pane.cx.simulate_modifiers_change(gpui::Modifiers::shift());
    pane.down("shift", false);
    pane.up("shift");
    pane.cx
        .simulate_modifiers_change(gpui::Modifiers::default());
    pane.every_key_so_far_is_answered();
    assert_eq!(pane.rows_from_the_top(), place, "a bare modifier");
    pane.down(SHORTCUT, false);
    pane.down(SHORTCUT, true);
    pane.down(SHORTCUT, true);
    pane.up(SHORTCUT);
    pane.every_key_so_far_is_answered();
    assert_eq!(pane.rows_from_the_top(), place, "a held shortcut");
    pane.close();
}

#[gpui::test]
fn a_key_written_to_the_program_returns_to_the_bottom(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    for typed in ["x", "left", "ctrl-a", "enter"] {
        pane.scroll_to_the_top();
        pane.cx.simulate_keystrokes(typed);
        pane.wait_at_the_bottom(typed);
    }
    pane.scroll_to_the_top();
    pane.terminal.update(pane.cx, |view, cx| {
        view.set_marked_text("に".into(), cx);
        view.commit_text("日");
    });
    pane.wait_at_the_bottom("a composition");
    pane.scroll_to_the_top();
    pane.cx
        .write_to_clipboard(ClipboardItem::new_string("pasted".to_owned()));
    pane.cx.dispatch_action(crate::TerminalPaste);
    pane.wait_at_the_bottom("a paste");
    pane.close();
}

#[gpui::test]
fn a_paste_the_server_refuses_keeps_the_place(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    pane.run_a_program_without_bracketed_paste();
    let place = pane.scroll_to_the_top();
    terminal.update(pane.cx, |view, _| view.write_paste_text("one\ntwo"));
    settle_until(pane.cx, "the refusal of the paste", |_| {
        notices
            .lock()
            .unwrap()
            .iter()
            .any(|notice| notice.contains("turned off bracketed paste"))
    });
    assert_eq!(pane.rows_from_the_top(), place);
    pane.close();
}

#[gpui::test]
fn a_key_typed_before_a_paste_was_refused_does_not_run_what_is_left(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    pane.run_a_program_without_bracketed_paste();
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    pane.lane.hold();
    terminal.update(pane.cx, |view, _| view.write_paste_text("one\ntwo"));
    let lane = Arc::clone(&pane.lane);
    settle_until(pane.cx, "the paste leaving the window", |_| {
        !lane.waiting.lock().unwrap().is_empty()
    });
    pane.cx.simulate_keystrokes("x");
    pane.lane.let_go();
    settle_until(pane.cx, "the notices", |_| {
        notices.lock().unwrap().len() >= 2
    });
    let notices = notices.lock().unwrap().clone();
    assert!(
        notices[0].contains("turned off bracketed paste"),
        "{notices:?}"
    );
    assert!(
        notices[1].starts_with("Some of what you typed did not reach the terminal"),
        "{notices:?}"
    );
    assert!(!pane.lane.sent().contains(&"press key_x".to_owned()));
    pane.close();
}

#[gpui::test]
fn text_typed_before_a_key_was_lost_never_arrives_without_it(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    let sent = pane.lane.sent().len();
    pane.lane.hold();
    pane.cx.simulate_keystrokes("a");
    pane.wait_sent(sent + 1);
    pane.cx.simulate_keystrokes("b");
    pane.lane.lose();
    pane.link.drop_connection_for_test();
    settle_until(pane.cx, "the notices of the lost keys", |_| {
        let notices = notices.lock().unwrap();
        ["may not have reached", "did not reach"]
            .iter()
            .all(|loss| notices.iter().any(|notice| notice.contains(loss)))
    });
    let last_line = |cx: &mut VisualTestContext| {
        terminal.read_with(cx, |view, _| {
            let text = view.terminal.session_backend().select_all_text();
            let text = text.unwrap_or_default();
            text.trim_end()
                .lines()
                .last()
                .unwrap_or_default()
                .to_owned()
        })
    };
    settle_until(pane.cx, "a key typed after the notice", |cx| {
        cx.simulate_keystrokes("z");
        std::thread::sleep(A_PAUSE);
        last_line(cx).ends_with('z')
    });
    let line = last_line(pane.cx);
    let typed = line.trim_end_matches('z');
    assert!(typed.ends_with(['>', '$', '#', ' ']), "{line}");
    pane.close();
}

#[gpui::test]
fn a_paste_too_large_for_the_queue_is_shown_as_lost(cx: &mut gpui::TestAppContext) {
    let pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    terminal.update(pane.cx, |view, _| {
        view.write_paste_text(&"x".repeat(1024 * 1024));
    });
    settle_until(pane.cx, "the notice of the lost paste", |_| {
        notices
            .lock()
            .unwrap()
            .iter()
            .any(|notice| notice.starts_with("Your paste did not reach the terminal"))
    });
    pane.close();
}

#[gpui::test]
fn the_view_stays_still_until_a_slow_server_answers(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let place = pane.scroll_to_the_top();
    for (typed, written) in [(SHORTCUT, false), ("left", true)] {
        let sent = pane.lane.sent().len();
        pane.lane.hold();
        pane.cx.simulate_keystrokes(typed);
        pane.wait_sent(sent + 1);
        assert_eq!(
            pane.rows_from_the_top(),
            place,
            "{typed} is not answered yet"
        );
        pane.lane.let_go();
        if written {
            pane.wait_at_the_bottom(typed);
        } else {
            pane.every_key_so_far_is_answered();
            assert_eq!(pane.rows_from_the_top(), place, "{typed}");
        }
    }

    let sent = pane.lane.sent().len();
    pane.lane.hold();
    pane.cx.simulate_keystrokes("left");
    pane.wait_sent(sent + 1);
    let place = pane.scroll_to_the_top();
    pane.lane.let_go();
    pane.every_key_so_far_is_answered();
    assert_eq!(
        pane.rows_from_the_top(),
        place,
        "a key typed at the bottom leaves a scroll made after it"
    );
    pane.close();
}

#[gpui::test]
fn a_scroll_made_after_a_key_wins_over_its_answer(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    for typed in ["left", "end"] {
        let top = pane.scroll_to_the_top();
        let sent = pane.lane.sent().len();
        pane.lane.hold();
        pane.cx.simulate_keystrokes(typed);
        pane.wait_sent(sent + 1);
        pane.cx.dispatch_action(crate::ScrollPageDown);
        let place = pane.rows_from_the_top();
        assert_ne!(place, top, "{typed}: the page moved");
        pane.lane.let_go();
        pane.every_key_so_far_is_answered();
        assert_eq!(pane.rows_from_the_top(), place, "a page after {typed}");
        pane.cx.simulate_keystrokes(typed);
        pane.wait_at_the_bottom(typed);

        pane.scroll_to_the_top();
        terminal.update(pane.cx, |view, _| view.scroll_multiplier = 1.0);
        let sent = pane.lane.sent().len();
        pane.lane.hold();
        pane.cx.simulate_keystrokes(typed);
        pane.wait_sent(sent + 1);
        use_policy(&terminal, pane.cx, paneflow_scroll::Platform::LinuxX11);
        notch_at(&terminal, pane.cx, 0, -3.0);
        pane.lane.let_go();
        pane.every_key_so_far_is_answered();
        assert!(is_moving(&terminal, pane.cx), "a wheel turn after {typed}");
        pane.cx.simulate_keystrokes(typed);
        pane.wait_at_the_bottom(typed);
    }
    pane.close();
}

#[gpui::test]
fn a_glide_stops_at_the_bottom_when_a_key_is_written_and_goes_on_under_a_shortcut(
    cx: &mut gpui::TestAppContext,
) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    pane.terminal
        .update(pane.cx, |view, _| view.scroll_multiplier = 1.0);
    for motion in ["glide", "fling"] {
        for typed in ["left", "x"] {
            let terminal = pane.terminal.clone();
            let t_us = glide_then_fling(&terminal, pane.cx, motion);
            assert!(is_moving(&terminal, pane.cx), "{motion}: under way");
            pane.cx.simulate_keystrokes(SHORTCUT);
            pane.cx.simulate_keystrokes(SHORTCUT);
            assert!(is_moving(&terminal, pane.cx), "{motion}: goes on");
            pane.cx.simulate_keystrokes(typed);
            pane.wait_at_the_bottom(typed);
            assert!(!is_moving(&terminal, pane.cx), "{motion} {typed}: stopped");
            assert!(
                !requests_a_frame(&terminal, pane.cx, t_us + FRAME_US),
                "{motion} {typed}: no further glide frame"
            );
            assert!(frame_at(&terminal, pane.cx, t_us + 2 * FRAME_US).is_none());
            pane.wait_at_the_bottom(typed);
        }
    }
    pane.close();
}

#[gpui::test]
fn only_the_release_of_a_shortcut_stays_in_the_window(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let mut sent = 0;
    for typed in [SHORTCUT, FAILING_SHORTCUT, "left", WITHOUT_EFFECT] {
        pane.down(typed, false);
        sent += 1;
        pane.wait_answered(sent);
        pane.up(typed);
        if [SHORTCUT, FAILING_SHORTCUT].contains(&typed) {
            continue;
        }
        sent += 1;
    }
    pane.down(SHORTCUT, false);
    pane.down(SHORTCUT, true);
    pane.wait_answered(sent + 2);
    pane.up(SHORTCUT);
    pane.down("right", false);
    pane.down("right", true);
    pane.up("right");
    let expected = [
        "press key_k",
        "press key_j",
        "press arrow_left",
        "release arrow_left",
        "press key_y",
        "release key_y",
        "press key_k",
        "repeat key_k",
        "press arrow_right",
        "repeat arrow_right",
        "release arrow_right",
    ];
    let lane = Arc::clone(&pane.lane);
    settle_until(pane.cx, "the last release", |_| {
        lane.sent()
            .last()
            .is_some_and(|key| key == "release arrow_right")
    });
    assert_eq!(pane.lane.sent(), expected);
    pane.close();
}

#[gpui::test]
fn a_shortcut_on_a_key_whose_release_was_missed_is_released_in_the_program(
    cx: &mut gpui::TestAppContext,
) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    pane.cx.simulate_keystrokes("k");
    for sent in [2, 4] {
        pane.down(SHORTCUT, false);
        pane.wait_answered(sent);
        pane.up(SHORTCUT);
    }
    pane.cx.simulate_keystrokes("enter");
    pane.every_key_so_far_is_answered();
    let mut sent = pane.lane.sent();
    sent.retain(|key| key.ends_with(" key_k"));
    assert_eq!(
        sent,
        ["press key_k", "press key_k", "release key_k", "press key_k"]
    );
    pane.close();
}

#[gpui::test]
fn an_end_typed_on_the_way_to_the_bottom_reaches_the_program(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    pane.scroll_to_the_top();
    assert_eq!(
        pane.typed_while_the_server_is_slow(&["end", "end"]),
        ["shortcut-only press end", "press end", "release end"]
    );
    pane.scroll_to_the_top();
    assert_eq!(
        pane.typed_while_the_server_is_slow(&["left", "end"]),
        [
            "press arrow_left",
            "release arrow_left",
            "press end",
            "release end"
        ]
    );
    pane.scroll_to_the_top();
    let mut typed = pane.typed_while_the_server_is_slow(&[SHORTCUT, "end"]);
    typed.retain(|key| key != "release key_k");
    assert_eq!(typed, ["press key_k", "shortcut-only press end"]);
    pane.close();
}

#[gpui::test]
fn the_end_key_returns_to_the_bottom_of_the_history(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    pane.scroll_to_the_top();
    pane.cx.simulate_keystrokes("end");
    pane.wait_at_the_bottom("end");
    pane.close();
}

#[gpui::test]
fn a_bound_end_key_runs_its_action_and_keeps_the_place(cx: &mut gpui::TestAppContext) {
    let lua = "local runs = 0
paneflow.action{ name = 'count', title = 'Count', run = function() runs = runs + 1 end }
paneflow.action{ name = 'tell', title = 'Tell', run = function() error('runs ' .. runs) end }
paneflow.bind('end', 'count')
paneflow.bind('ctrl-alt-shift-j', 'tell')
";
    let mut pane = TypedPane::open(cx, lua, "end");
    let place = pane.scroll_to_the_top();
    pane.cx.simulate_keystrokes("end");
    pane.every_key_so_far_is_answered();
    assert_eq!(pane.rows_from_the_top(), place);
    let refused = pane.shared.owner_link.call(
        "client.key",
        serde_json::json!({
            "workspace_id": pane.shared.workspace, "surface_id": pane.shared.surface,
            "key": {"key":"key_j","mods":"shift+ctrl+alt","consumed_mods":"","text":"",
                    "unshifted_codepoint":0,"composing":false,"action":"press"}
        }),
        SharedTerminal::PATIENCE,
    );
    let message = refused
        .expect_err("the action fails with its count")
        .to_string();
    assert!(message.contains("runs 1"), "{message}");
    pane.close();
}

fn typing_fast_on_a_slow_link(cx: &mut gpui::TestAppContext, round_trip_ms: u64) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    let letters: Vec<char> = ('a'..='x').collect();
    let typed: String = (0..KEYS_TYPED_FAST)
        .map(|at| letters[(at * 7 + at / 24) % letters.len()])
        .collect();
    let sent = pane.lane.sent().len();
    pane.lane
        .round_trip_ms
        .store(round_trip_ms, Ordering::Release);
    pane.type_text(&typed, BETWEEN_FAST_KEYS);
    settle_until(pane.cx, "the last key typed", |_| {
        pane.lane.sent().len() >= sent + 2 * KEYS_TYPED_FAST || !notices.lock().unwrap().is_empty()
    });
    assert_eq!(*notices.lock().unwrap(), Vec::<String>::new());
    let expected: Vec<String> = typed
        .chars()
        .flat_map(|letter| {
            [
                format!("press key_{letter}"),
                format!("release key_{letter}"),
            ]
        })
        .collect();
    assert_eq!(pane.lane.sent()[sent..], expected);
    settle_until(pane.cx, "the whole line in the program", |cx| {
        terminal.read_with(cx, |view, _| {
            let text = view.terminal.session_backend().select_all_text();
            text.is_some_and(|text| text.replace(['\r', '\n'], "").contains(&typed))
        })
    });
    pane.close();
}

const KEYS_TYPED_FAST: usize = 240;
const BETWEEN_FAST_KEYS: Duration = Duration::from_millis(10);

#[gpui::test]
fn fast_typing_arrives_whole_at_100_ms_per_round_trip(cx: &mut gpui::TestAppContext) {
    typing_fast_on_a_slow_link(cx, 100);
}

#[gpui::test]
fn fast_typing_arrives_whole_at_300_ms_per_round_trip(cx: &mut gpui::TestAppContext) {
    typing_fast_on_a_slow_link(cx, 300);
}

#[gpui::test]
fn shortcuts_typed_among_fast_keys_on_a_slow_link_stay_out_of_the_line(
    cx: &mut gpui::TestAppContext,
) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    pane.lane.round_trip_ms.store(300, Ordering::Release);
    for text in ["echo pf-", "one", "two", "three"] {
        pane.type_text(text, NO_GAP);
        for shortcut in [SHORTCUT, LETTER_SHORTCUT, FAILING_SHORTCUT] {
            pane.cx.simulate_keystrokes(shortcut);
            pane.up(shortcut);
        }
    }
    pane.type_text("\r", NO_GAP);
    settle_until(pane.cx, "the output of the command", |cx| {
        terminal.read_with(cx, |view, _| {
            let text = view.terminal.session_backend().select_all_text();
            text.is_some_and(|text| text.lines().any(|line| line == "pf-onetwothree"))
        })
    });
    assert_eq!(*notices.lock().unwrap(), Vec::<String>::new());
    pane.close();
}

fn lose_a_key(pane: &mut TypedPane<'_>, notices: &Arc<Mutex<Vec<String>>>, key: &'static str) {
    let sent = pane.lane.sent().len();
    pane.lane.hold();
    pane.cx.simulate_keystrokes(key);
    pane.wait_sent(sent + 1);
    pane.lane.lose();
    pane.link.drop_connection_for_test();
    settle_until(pane.cx, "the notice of the lost key", |_| {
        let notices = notices.lock().unwrap();
        notices
            .iter()
            .any(|notice| notice.contains("may not have reached"))
    });
    let link = pane.link.clone();
    settle_until(pane.cx, "the connection", |_| link.is_connected());
}

fn ran(pane: &mut TypedPane<'_>, output: &str) -> bool {
    pane.terminal.read_with(pane.cx, |view, _| {
        let text = view.terminal.session_backend().select_all_text();
        text.is_some_and(|text| text.lines().any(|line| line.trim_end() == output))
    })
}

#[gpui::test]
fn after_a_loss_the_line_and_its_enter_stay_out_until_a_pause(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    pane.type_and_wait("echo pf-");
    lose_a_key(&mut pane, &notices, "a");
    pane.type_text("bc\r", Duration::from_millis(50));
    settle_until(pane.cx, "the notice of the refused keys", |_| {
        let notices = notices.lock().unwrap();
        notices.iter().any(|notice| {
            notice.contains("did not reach")
                && notice.contains("pause for a second")
                && notice.contains("Ctrl+C")
                && !notice.contains("the line")
        })
    });
    std::thread::sleep(A_PAUSE);
    pane.type_text("d\r", NO_GAP);
    settle_until(pane.cx, "the line finished after the pause", |cx| {
        terminal.read_with(cx, |view, _| {
            let text = view.terminal.session_backend().select_all_text();
            text.is_some_and(|text| text.lines().any(|line| line.trim_end() == "pf-d"))
        })
    });
    assert!(!ran(&mut pane, "pf-") && !ran(&mut pane, "pf-bc"));
    pane.close();
}

#[gpui::test]
fn ctrl_c_drops_the_incomplete_line_and_typing_goes_on_at_once(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    pane.type_and_wait("echo pf-");
    let over = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&over);
    pane.cx.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event: &TerminalEvent, _| {
            if let TerminalEvent::NoticeOver(notice) = event {
                seen.lock().unwrap().push((*notice).to_owned());
            }
        })
        .detach();
    });
    lose_a_key(&mut pane, &notices, "a");
    pane.type_text("b", NO_GAP);
    settle_until(pane.cx, "the notice of the refused key", |_| {
        let notices = notices.lock().unwrap();
        notices
            .iter()
            .any(|notice| notice.contains("did not reach"))
    });
    pane.cx.simulate_keystrokes("ctrl-c");
    pane.up("ctrl-c");
    pane.type_text("echo pf-new\r", NO_GAP);
    settle_until(pane.cx, "the command typed right after Ctrl+C", |cx| {
        terminal.read_with(cx, |view, _| {
            let text = view.terminal.session_backend().select_all_text();
            text.is_some_and(|text| text.lines().any(|line| line.trim_end() == "pf-new"))
        })
    });
    assert!(!pane.screen().contains("pf-b"));
    let mut notices = notices.lock().unwrap().clone();
    let last = notices.pop().unwrap();
    assert!(last.starts_with("You can type again"), "{last}");
    assert_eq!(*over.lock().unwrap(), notices);
    pane.close();
}

#[gpui::test]
fn a_shortcut_typed_right_after_a_loss_still_runs(cx: &mut gpui::TestAppContext) {
    let lua = "local runs = 0
paneflow.action{ name = 'count', title = 'Count', run = function() runs = runs + 1 end }
paneflow.action{ name = 'tell', title = 'Tell', run = function() error('runs ' .. runs) end }
paneflow.bind('ctrl-alt-shift-k', 'count')
paneflow.bind('ctrl-alt-shift-j', 'tell')
";
    let mut pane = TypedPane::open(cx, lua, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    lose_a_key(&mut pane, &notices, "a");
    let sent = pane.lane.sent().len();
    pane.cx.simulate_keystrokes("b");
    pane.cx.simulate_keystrokes(SHORTCUT);
    pane.up(SHORTCUT);
    pane.wait_answered(sent + 2);
    let refused = pane.shared.owner_link.call(
        "client.key",
        serde_json::json!({
            "workspace_id": pane.shared.workspace, "surface_id": pane.shared.surface,
            "key": {"key":"key_j","mods":"shift+ctrl+alt","consumed_mods":"","text":"",
                    "unshifted_codepoint":0,"composing":false,"action":"press"}
        }),
        SharedTerminal::PATIENCE,
    );
    let message = refused
        .expect_err("the action fails with its count")
        .to_string();
    assert!(message.contains("runs 1"), "{message}");
    pane.close();
}

fn times_sent(pane: &TypedPane<'_>, key: &str) -> usize {
    pane.lane.sent().iter().filter(|sent| *sent == key).count()
}

fn hold_what_follows(
    pane: &mut TypedPane<'_>,
    first: &'static str,
    then: impl FnOnce(&mut TypedPane<'_>),
) {
    pane.lane.round_trip_ms.store(1_000, Ordering::Release);
    let sent = pane.lane.sent().len();
    pane.cx.simulate_keystrokes(first);
    pane.wait_sent(sent + 1);
    then(pane);
    pane.lane.hold();
    pane.lane.round_trip_ms.store(0, Ordering::Release);
}

#[gpui::test]
fn a_release_lost_with_its_group_is_sent_again_and_its_presses_are_not(
    cx: &mut gpui::TestAppContext,
) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    pane.down("left", false);
    pane.wait_answered(1);
    hold_what_follows(&mut pane, "b", |pane| {
        pane.down("right", false);
        pane.up("left");
    });
    pane.wait_sent(4);
    assert_eq!(times_sent(&pane, "release arrow_left"), 1);
    pane.lane.lose();
    pane.link.drop_connection_for_test();
    let lane = Arc::clone(&pane.lane);
    settle_until(pane.cx, "the release sent again", |_| {
        lane.sent()
            .last()
            .is_some_and(|key| key == "release arrow_left")
            && lane.sent().len() == 5
    });
    assert_eq!(times_sent(&pane, "press arrow_right"), 1);
    pane.up("right");
    pane.wait_answered(6);
    assert_eq!(times_sent(&pane, "release arrow_right"), 1);
    pane.close();
}

#[gpui::test]
fn a_release_typed_while_the_server_is_out_of_reach_is_sent_once_it_is_back(
    cx: &mut gpui::TestAppContext,
) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    pane.down("left", false);
    pane.wait_answered(1);
    pane.lane.unreachable.store(true, Ordering::Release);
    pane.link.drop_connection_for_test();
    pane.up("left");
    pane.down("right", false);
    std::thread::sleep(Duration::from_secs(4));
    settle_until(pane.cx, "the notice of the key that never left", |_| {
        !notices.lock().unwrap().is_empty()
    });
    assert_eq!(pane.lane.sent(), ["press arrow_left"]);
    pane.lane.unreachable.store(false, Ordering::Release);
    pane.wait_answered(2);
    assert_eq!(pane.lane.sent(), ["press arrow_left", "release arrow_left"]);
    pane.close();
}

#[gpui::test]
fn a_line_that_reaches_the_server_after_it_was_given_up_never_runs(cx: &mut gpui::TestAppContext) {
    let mut pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let terminal = pane.terminal.clone();
    let notices = notices_of(&terminal, pane.cx);
    hold_what_follows(&mut pane, "e", |pane| {
        pane.type_text("cho pf-late\r", NO_GAP)
    });
    let lane = Arc::clone(&pane.lane);
    settle_until(pane.cx, "the line leaving the window", |_| {
        lane.sent().last().is_some_and(|key| key == "release enter")
    });
    std::thread::sleep(Duration::from_secs(6));
    settle_until(pane.cx, "the notice of the line given up", |_| {
        let notices = notices.lock().unwrap();
        notices
            .iter()
            .any(|notice| notice.contains("may not have reached"))
    });
    pane.lane.let_go();
    std::thread::sleep(A_PAUSE);
    pane.type_text("\recho pf-again\r", NO_GAP);
    settle_until(pane.cx, "the command typed again", |cx| {
        terminal.read_with(cx, |view, _| {
            let text = view.terminal.session_backend().select_all_text();
            text.is_some_and(|text| text.lines().any(|line| line.trim_end() == "pf-again"))
        })
    });
    assert!(!ran(&mut pane, "pf-late"));
    pane.close();
}

const SEQUENCES: &str = "paneflow.action{ name = 'quiet', title = 'Quiet', run = function() end }
paneflow.bind('ctrl-b>c', 'quiet')
paneflow.bind('ctrl-b>f', function() return false end)
";

#[gpui::test]
fn keys_typed_in_a_burst_around_a_sequence_arrive_in_order_over_a_slow_link(
    cx: &mut gpui::TestAppContext,
) {
    use crate::terminal::held_keys::{HeldBefore, HeldSequence, KeyOrder, KeyUse, order_next_key};

    let mut pane = TypedPane::open(cx, SEQUENCES, "ctrl-b>c");
    pane.lane.round_trip_ms.store(150, Ordering::Release);
    let (wake, _woken) = crate::app::wake::AppWake::channel();
    let sequence = HeldSequence::new(wake);
    let run = |binding: &str, may_be_refused| {
        order_next_key(Some(KeyOrder {
            before: HeldBefore::GiveBack,
            key: KeyUse::Run {
                binding: binding.to_owned(),
                may_be_refused,
            },
        }));
    };
    for key in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"] {
        match key {
            "a" => order_next_key(Some(KeyOrder {
                before: HeldBefore::GiveBack,
                key: KeyUse::Hold(std::rc::Rc::clone(&sequence)),
            })),
            "d" => run("ctrl-b>c", false),
            "f" => run("ctrl-b>f", true),
            _ => {}
        }
        pane.cx.simulate_keystrokes(key);
        pane.up(key);
    }
    assert!(!sequence.is_held(), "the next key gave the held one back");
    let terminal = pane.terminal.clone();
    settle_until(pane.cx, "the burst in the program", |cx| {
        terminal.read_with(cx, |view, _| {
            let text = view.terminal.session_backend().select_all_text();
            text.is_some_and(|text| text.trim_end().ends_with("abcefghij"))
        })
    });
    let mut sent = pane.lane.sent();
    sent.retain(|key| key.starts_with("press") || key.starts_with("shortcut-only"));
    assert_eq!(
        sent,
        [
            "press key_a",
            "press key_b",
            "press key_c",
            "shortcut-only press key_d",
            "press key_e",
            "shortcut-only press key_f",
            "press key_f",
            "press key_g",
            "press key_h",
            "press key_i",
            "press key_j",
        ],
        "only the key its function refused is sent again, before the keys after it"
    );
    pane.close();
}

#[gpui::test]
fn a_window_that_ignores_text_types_none_of_it(cx: &mut gpui::TestAppContext) {
    use crate::app::key_modes::ignore_text;

    let pane = TypedPane::open(cx, INIT_LUA, SHORTCUT);
    let window = pane
        .cx
        .update(|window, _| window.window_handle().window_id());
    pane.cx.update(|_, cx| ignore_text(window, true, cx));
    pane.cx.simulate_keystrokes("p");
    pane.cx.update(|_, cx| ignore_text(window, false, cx));
    pane.cx.simulate_keystrokes("q");
    let lane = Arc::clone(&pane.lane);
    settle_until(pane.cx, "the key after the mode", |_| {
        lane.sent().contains(&"press key_q".to_owned())
    });
    let mut sent = pane.lane.sent();
    sent.retain(|key| key.ends_with("key_p") || key.ends_with("key_q"));
    assert_eq!(sent, ["press key_q"]);
    pane.close();
}
