use std::sync::atomic::AtomicUsize;

use super::*;

const LONGER_THAN_ANY_REFUSAL: Duration = Duration::from_secs(8);
const MANY: usize = 8 * 1024;
const LONG_PASTE: usize = 100_000;

#[derive(Debug, Default)]
struct Wire {
    offline: AtomicBool,
    keeps_requests: AtomicBool,
    keeps_answers: AtomicBool,
    kept: AtomicUsize,
    refused: AtomicUsize,
    links: Mutex<Vec<TcpStream>>,
}

impl Wire {
    fn to(far: String, newest: Option<u32>) -> (Arc<Self>, String) {
        let wire = Arc::new(Self::default());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (shared, named) = (Arc::clone(&wire), address.clone());
        std::thread::spawn(move || {
            for near in listener.incoming().flatten() {
                shared.carry(near, &far, &named, newest);
            }
        });
        (wire, address)
    }

    fn carry(self: &Arc<Self>, mut near: TcpStream, far: &str, named: &str, newest: Option<u32>) {
        let mut links = self.links.lock().unwrap();
        if self.offline.load(Ordering::Acquire) {
            self.refused.fetch_add(1, Ordering::AcqRel);
            return;
        }
        let Ok(mut to_far) = TcpStream::connect(far) else {
            return;
        };
        links.extend([near.try_clone().unwrap(), to_far.try_clone().unwrap()]);
        drop(links);
        let (back, to_near) = (to_far.try_clone().unwrap(), near.try_clone().unwrap());
        let (requests, answers) = (Arc::clone(self), Arc::clone(self));
        let names = (named.to_owned(), far.to_owned());
        std::thread::spawn(move || {
            name_the_far_address(&mut near, &mut to_far, (&names.0, &names.1));
            if let Some(newest) = newest {
                claim_an_older_server(&mut near, &mut to_far, newest);
            }
            requests.copy(near, to_far, &requests.keeps_requests);
        });
        std::thread::spawn(move || answers.copy(back, to_near, &answers.keeps_answers));
    }

    fn copy(&self, mut from: TcpStream, mut to: TcpStream, keeps: &AtomicBool) {
        let mut buffer = [0_u8; 4 * 1024];
        while let Ok(read @ 1..) = from.read(&mut buffer) {
            if keeps.load(Ordering::Acquire) {
                self.kept.fetch_add(read, Ordering::AcqRel);
                while keeps.load(Ordering::Acquire) {
                    if from.peek(&mut [0]).is_ok_and(|more| more > 0) {
                        let more = from.read(&mut [0; 4 * 1024]).unwrap_or_default();
                        self.kept.fetch_add(more, Ordering::AcqRel);
                    }
                }
                break;
            }
            if to.write_all(&buffer[..read]).is_err() {
                break;
            }
        }
        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);
    }

    fn keep_requests(&self) {
        self.kept.store(0, Ordering::Release);
        self.keeps_requests.store(true, Ordering::Release);
    }

    fn keep_answers(&self) {
        self.keeps_answers.store(true, Ordering::Release);
    }

    fn cut(&self) {
        let mut links = self.links.lock().unwrap();
        self.offline.store(true, Ordering::Release);
        for link in links.drain(..) {
            let _ = link.shutdown(Shutdown::Both);
        }
        self.keeps_requests.store(false, Ordering::Release);
        self.keeps_answers.store(false, Ordering::Release);
    }

    fn repair(&self) {
        self.offline.store(false, Ordering::Release);
    }
}

struct Recorded {
    near: Machine,
    far: Machine,
    wire: Arc<Wire>,
    client: Client,
    created: Value,
    log: std::path::PathBuf,
}

impl Recorded {
    fn start(newest: Option<u32>) -> Self {
        let (near, far) = (Machine::start(&[]), Machine::listening());
        let (wire, address) = Wire::to(far.address(), newest);
        let mut client = Client::of(&near);
        let created = client.open_a_terminal_there(&near, &address, far.home.path());
        let log = far.home.path().join("typed.bin");
        let mut recorded = Self {
            near,
            far,
            wire,
            client,
            created,
            log,
        };
        recorded.record();
        recorded
    }

    fn record(&mut self) {
        let session = self.created["session"].clone();
        let mut stream = self.client.follow(&session);
        let run = format!("\"{}\" record-input \"{}\"", fixture(), self.log.display());
        self.client.type_in(&session, &run);
        shows(&mut stream, "recording");
    }

    fn typed(&self) -> String {
        String::from_utf8_lossy(&std::fs::read(&self.log).unwrap_or_default()).into_owned()
    }

    fn sent(&self, what: &str) -> usize {
        self.typed().matches(what).count()
    }

    fn has_typed(&self, all: &str) {
        wait_for("the whole input", || {
            (self.typed().len() >= all.len()).then_some(())
        });
        assert!(self.typed() == all, "{}", self.typed());
    }

    fn are_on_their_way(&self) {
        wait_for("the keys to be on their way", || {
            (self.wire.kept.load(Ordering::Acquire) >= MANY / 2).then_some(())
        });
    }

    fn send(&self, part: &Value) -> std::thread::JoinHandle<Value> {
        let mut client = Client::of(&self.near);
        let params = json!({"session": self.created["session"], "parts": [part]});
        std::thread::spawn(move || client.try_call("terminal.input", params))
    }

    fn type_keys(&mut self, keys: &str) -> Value {
        let params =
            json!({"session": self.created["session"], "data": base64_of(keys.as_bytes())});
        self.client.try_call("session.input", params)
    }

    fn is_cut(&mut self) {
        let surface = json!({"surface_id": self.created["surface_id"]});
        wait_for("the near server to notice the cut", || {
            let shown = self.client.call("surface.describe", surface.clone());
            (shown["surface"]["availability"]["reason"] == "remote_connection_lost").then_some(())
        });
    }

    fn types_again(&mut self) {
        let session = self.created["session"].clone();
        self.client.type_until_taken(&session, "END");
        wait_for("the far program to take keys again", || {
            self.typed().contains("END\r").then_some(())
        });
    }
}

fn reason(answer: &Value) -> &str {
    answer["error"]["data"]["reason"].as_str().unwrap_or("none")
}

fn many() -> String {
    let mut seed = 1_u32;
    (0..MANY)
        .map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            char::from(b'f' + u8::try_from((seed >> 16) % 20).unwrap())
        })
        .collect()
}

#[test]
fn input_sent_during_a_cut_is_answered_once_it_arrived_and_arrives_once() {
    let mut there = Recorded::start(None);
    there.wire.cut();
    there.is_cut();
    let input = json!({"session": there.created["session"], "parts": [{"text": many()}]});
    let mut control = control(there.near.home.path());
    for (id, method, payload) in [
        ("input", "terminal.input", input),
        ("after", "server.status", json!({})),
    ] {
        let request = json!({"type": "request", "id": id, "method": method, "payload": payload});
        control.socket().send_json(&request, PATIENCE).unwrap();
    }
    let mut next_answer = || loop {
        match control.next_message() {
            Received::Json(message) if message["type"] == "response" => return message,
            Received::Json(_) | Received::Idle => {}
            _ => panic!("the server closed the connection"),
        }
    };
    assert_eq!(next_answer()["id"], "after");
    there.wire.repair();
    let answer = next_answer();
    assert_eq!(answer["payload"]["bytes_written"], MANY, "{answer}");
    there.types_again();
    assert_eq!(there.sent(&many()), 1);
}

#[test]
fn input_lost_on_its_way_is_told_and_never_sent_again() {
    let mut there = Recorded::start(None);
    there.wire.keep_requests();
    let sent = there.send(&json!({"text": many()}));
    there.are_on_their_way();
    there.wire.cut();
    let answer = sent.join().unwrap();
    assert_eq!(reason(&answer), "input_unconfirmed", "{answer}");
    there.wire.repair();
    there.types_again();
    assert_eq!(there.typed(), "END\r");
}

#[test]
fn input_that_arrived_without_an_answer_is_told_and_never_sent_again() {
    let mut there = Recorded::start(None);
    there.wire.keep_answers();
    let sent = there.send(&json!({"text": many()}));
    wait_for("the input to arrive", || {
        (there.sent(&many()) == 1).then_some(())
    });
    there.wire.cut();
    let answer = sent.join().unwrap();
    assert_eq!(reason(&answer), "input_unconfirmed", "{answer}");
    there.wire.repair();
    there.types_again();
    assert_eq!(there.sent(&many()), 1);
}

#[test]
fn a_long_paste_is_whole_when_the_link_is_cut_before_its_answer() {
    let mut there = Recorded::start(None);
    there.wire.keep_answers();
    let sent = there.send(&json!({"paste": "p".repeat(LONG_PASTE)}));
    wait_for("the paste to arrive", || {
        (there.sent("p") > 0).then_some(())
    });
    there.wire.cut();
    sent.join().unwrap();
    there.wire.repair();
    there.types_again();
    assert_eq!(there.sent("p"), LONG_PASTE);
}

#[test]
fn the_end_of_a_command_whose_beginning_was_lost_is_refused() {
    let mut there = Recorded::start(None);
    there.wire.keep_requests();
    let answer = there.type_keys(&many());
    assert!(answer.get("error").is_none(), "{answer}");
    there.are_on_their_way();
    there.wire.cut();
    there.wire.repair();
    let refused = wait_for("the end of the command to be refused", || {
        let answer = there.type_keys("e");
        let typed = there.typed();
        assert!(!typed.contains('e'), "the end arrived alone: {typed}");
        answer.get("error").is_some().then_some(answer)
    });
    assert_eq!(reason(&refused), "input_after_a_loss", "{refused}");
    there.types_again();
    assert_eq!(there.typed(), "END\r");
}

#[test]
fn a_key_typed_for_a_program_that_was_replaced_is_refused() {
    let mut there = Recorded::start(None);
    let session = there.created["session"].clone();
    let displayed = remote_generation(&mut there.client.follow(&session));
    let remote = there.far.sessions()[0]["session"].clone();
    let listen = format!("tcp://{}", there.far.address());
    Client::of(&there.far).call("server.stop", json!({}));
    let child = there.far.server.child.take().unwrap();
    assert!(stop_child(there.far.home.path(), child));
    std::fs::remove_file(&there.log).unwrap();
    there.far.server = serve(
        there.far.home.path(),
        &server_executable(),
        &["--restore", "--allow-anonymous", "--extra-listen", &listen],
    );
    wait_for("the program that follows", || {
        is_live(&there.far, &remote).then_some(())
    });
    let current = wait_for("the near terminal to show the program that follows", || {
        let shown = remote_generation(&mut there.client.follow(&session));
        (shown != displayed).then_some(shown)
    });
    let mut type_for = |program: u64, line: &str| {
        let data = base64_of(line.as_bytes());
        let params = json!({"session": session, "data": data, "remote_generation": program});
        there.client.try_call("session.input", params)
    };
    let refused = type_for(displayed, "secret");
    assert_eq!(reason(&refused), "program_replaced", "{refused}");
    let answer = type_for(current, "echo for-this-one\r");
    assert!(answer.get("error").is_none(), "{answer}");
    let shown = wait_for("the line meant for this program", || {
        let shown = there.client.typed_in(&there.created);
        shown.contains("for-this-one").then_some(shown)
    });
    assert!(!shown.contains("secret"), "{shown}");
}

#[test]
fn input_for_a_far_terminal_that_waits_for_its_disk_never_reaches_the_next_program() {
    let mut there = Recorded::start(None);
    let session = there.created["session"].clone();
    let displayed = remote_generation(&mut there.client.follow(&session));
    let remote = there.far.sessions()[0]["session"].clone();
    let listen = format!("tcp://{}", there.far.address());
    Client::of(&there.far).call("server.stop", json!({}));
    let child = there.far.server.child.take().unwrap();
    assert!(stop_child(there.far.home.path(), child));
    std::fs::remove_file(&there.log).unwrap();
    let held = there.far.home.path().join("the-disk-is-slow");
    std::fs::write(&held, "").unwrap();
    let slow = std::process::Command::new(server_executable())
        .arg("--home")
        .arg(there.far.home.path())
        .args(["serve", "--restore", "--allow-anonymous"])
        .args(["--extra-listen", &listen])
        .envs([
            ("PANEFLOW_TEST_HELD_WRITES", held.as_os_str()),
            ("PANEFLOW_TEST_RESTORE_WAIT_MS", "1000".as_ref()),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    there.far.server.child = Some(slow);
    wait_for("the far terminal to wait for its disk", || {
        let waiting = there.far.sessions();
        let waiting = waiting.iter().find(|row| row["session"] == remote)?;
        (waiting["lifecycle"]["state"] == "starting").then_some(())
    });
    let sent = there.send(&json!({"text": "secret"}));
    std::fs::remove_file(held).unwrap();
    let answer = sent.join().unwrap();
    assert_eq!(reason(&answer), "input_unconfirmed", "{answer}");
    wait_for("the near terminal to show the program that follows", || {
        let shown = remote_generation(&mut there.client.follow(&session));
        (shown != displayed).then_some(())
    });
    there.client.type_until_taken(&session, "echo the-next-one");
    let shown = wait_for("the line meant for this program", || {
        let shown = there.client.typed_in(&there.created);
        shown.contains("the-next-one").then_some(shown)
    });
    assert!(!shown.contains("secret"), "{shown}");
}

fn remote_generation(stream: &mut DataStream) -> u64 {
    let mut scanner = InbandScanner::new(stream.nonce());
    wait_for("the program the terminal shows", || {
        let StreamRead::Bytes(bytes) = stream.read(Duration::from_secs(1)) else {
            return None;
        };
        scanner
            .feed(&bytes)
            .into_iter()
            .find_map(|piece| match piece {
                Piece::Message(message) => message["remote_generation"].as_u64(),
                Piece::Bytes(_) => None,
            })
    })
}

fn counter_there(newest: Option<u32>) -> (Machine, Machine, Arc<Wire>, Client, u64, Value) {
    let (near, far) = (Machine::start(&[]), start_counter_server());
    let (wire, address) = Wire::to(far.address(), newest);
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (workspace, _) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "opaque.counter", "host": host}),
    );
    let increment = json!({"surface_id": created["surface_id"], "method": "increment"});
    assert_eq!(client.call("surface.call", increment.clone()), 1);
    (near, far, wire, client, workspace, increment)
}

fn restart_the_counter(far: &mut Machine) {
    let listen = format!("tcp://{}", far.address());
    Client::of(far).call("server.stop", json!({}));
    let child = far.server.child.take().unwrap();
    assert!(stop_child(far.home.path(), child));
    far.server = serve(
        far.home.path(),
        &server_executable(),
        &["--restore", "--allow-anonymous", "--extra-listen", &listen],
    );
}

fn first_answer_of_the_far_plugin(client: &mut Client, increment: &Value) -> Value {
    wait_for("an answer of the far plugin", || {
        let answer = client.try_call("surface.call", increment.clone());
        (answer.get("error").is_none() || reason(&answer) == "program_replaced").then_some(answer)
    })
}

#[test]
fn a_call_meant_for_a_plugin_that_was_replaced_is_refused_once() {
    let (_near, mut far, _wire, mut client, _, increment) = counter_there(None);
    restart_the_counter(&mut far);
    let refused = first_answer_of_the_far_plugin(&mut client, &increment);
    assert_eq!(reason(&refused), "program_replaced", "{refused}");
    assert_eq!(client.call("surface.call", increment), 2);
}

#[test]
fn each_client_is_told_once_that_a_plugin_was_replaced() {
    let (near, mut far, _wire, mut client, _, increment) = counter_there(None);
    let mut beside = Client::of(&near);
    restart_the_counter(&mut far);
    for client in [&mut client, &mut beside] {
        let refused = first_answer_of_the_far_plugin(client, &increment);
        assert_eq!(reason(&refused), "program_replaced", "{refused}");
    }
    assert_eq!(client.call("surface.call", increment.clone()), 2);
    assert_eq!(beside.call("surface.call", increment.clone()), 3);
    assert_eq!(Client::of(&near).call("surface.call", increment), 4);
}

#[test]
fn an_older_far_server_takes_calls_and_long_pastes_as_before() {
    let aimed = json!({"surface_id": 1, "method": "increment", "run": "r"});
    let aimed_since =
        paneflow_api::history::History::shipped().request_since("surface.call", &aimed);
    let older = Some(aimed_since - 1);
    let (_near, mut far, _wire, mut client, _, increment) = counter_there(older);
    restart_the_counter(&mut far);
    let answer = first_answer_of_the_far_plugin(&mut client, &increment);
    assert_eq!(answer["payload"], 2, "{answer}");
    let mut there = Recorded::start(older);
    let answer = there
        .send(&json!({"paste": "p".repeat(LONG_PASTE)}))
        .join()
        .unwrap();
    assert!(answer.get("error").is_none(), "{answer}");
    there.types_again();
    assert_eq!(there.sent("p"), LONG_PASTE);
}

#[test]
fn a_plugin_its_server_cannot_create_again_is_said_lost_and_not_tried_again() {
    let (mut near, mut far, wire, client, workspace, increment) = counter_there(None);
    let listen = format!("tcp://{}", far.address());
    wire.cut();
    Client::of(&far).call("server.stop", json!({}));
    let child = far.server.child.take().unwrap();
    assert!(stop_child(far.home.path(), child));
    let _without_the_plugin = Machine::start(&["--allow-anonymous", "--extra-listen", &listen]);
    let mut client = restarted_to_restore(&mut near, client, workspace);
    wire.repair();
    let surface = json!({"surface_id": increment["surface_id"]});
    let shown = wait_for("the near server to say that the surface is lost", || {
        let shown =
            client.call("surface.describe", surface.clone())["surface"]["availability"].to_string();
        shown.contains("lab no longer has").then_some(shown)
    });
    assert!(!shown.contains("retry_at"), "{shown}");
    let error = client.try_call("surface.call", increment)["error"].clone();
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("lab no longer has"), "{error}");
    assert!(!message.contains("Next try"), "{error}");
    client.call("surface.close", surface);
}

#[test]
fn input_reaches_a_link_that_had_given_itself_a_long_pause() {
    let there = Recorded::start(None);
    there.wire.cut();
    wait_for("the pause between two tries to outlast the input", || {
        (there.wire.refused.load(Ordering::Acquire) >= 5).then_some(())
    });
    there.wire.repair();
    let answer = there.send(&json!({"text": many()})).join().unwrap();
    assert_eq!(answer["payload"]["bytes_written"], MANY, "{answer}");
    there.has_typed(&many());
}

#[test]
fn a_loss_refuses_only_the_rest_of_the_command_it_broke() {
    let mut there = Recorded::start(None);
    let session = there.created["session"].clone();
    let mut beside = Client::of(&there.near);
    let whole = |line: &str| json!({"session": session, "parts": [{"text": line}]});
    there.wire.keep_requests();
    let mut stream = beside.follow(&session);
    let sent = there.type_keys(&many());
    assert!(sent.get("error").is_none(), "{sent}");
    there.are_on_their_way();
    there.wire.cut();
    shows(&mut stream, "input_lost");
    there.wire.repair();
    let accepted = beside.try_call("terminal.input", whole("beside\r"));
    assert!(accepted.get("error").is_none(), "{accepted}");
    let refused = there.client.try_call("terminal.input", whole("rest\r"));
    assert_eq!(reason(&refused), "input_after_a_loss", "{refused}");
    let accepted = there.client.try_call("terminal.input", whole("next\r"));
    assert!(accepted.get("error").is_none(), "{accepted}");
    there.has_typed("beside\rnext\r");
}

#[test]
fn a_new_connection_is_not_refused_for_an_old_loss() {
    let mut there = Recorded::start(None);
    let session = there.created["session"].clone();
    let line = |text: &str| json!({"session": session, "data": base64_of(text.as_bytes())});
    let mut beside = Client::of(&there.near);
    let mut stream = beside.follow(&session);
    there.wire.keep_requests();
    let sent = there.type_keys(&many());
    assert!(sent.get("error").is_none(), "{sent}");
    there.are_on_their_way();
    there.wire.cut();
    shows(&mut stream, "input_lost");
    there.wire.repair();
    let sent = beside.try_call(
        "terminal.input",
        json!({"session": session, "parts": [{"text": "beside\r"}]}),
    );
    assert!(sent.get("error").is_none(), "{sent}");
    std::thread::sleep(LONGER_THAN_ANY_REFUSAL);
    let accepted = Client::of(&there.near).try_call("session.input", line("new\r"));
    assert!(accepted.get("error").is_none(), "{accepted}");
    let refused = there.type_keys("rest\r");
    assert_eq!(reason(&refused), "input_after_a_loss", "{refused}");
    there.has_typed("beside\rnew\r");
}

#[test]
fn a_new_connection_right_after_a_loss_is_told_to_try_again() {
    let mut there = Recorded::start(None);
    let line = json!({"session": there.created["session"], "parts": [{"text": "new\r"}]});
    let mut stream = Client::of(&there.near).follow(&there.created["session"]);
    there.wire.keep_requests();
    there.type_keys(&many());
    there.are_on_their_way();
    there.wire.cut();
    shows(&mut stream, "input_lost");
    let mut newcomer = Client::of(&there.near);
    let refused = newcomer.try_call("terminal.input", line.clone());
    assert_eq!(reason(&refused), "input_after_a_loss", "{refused}");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("another command was cut"), "{message}");
    assert!(message.contains("trying again is safe"), "{message}");
    there.wire.repair();
    let accepted = newcomer.try_call("terminal.input", line);
    assert!(accepted.get("error").is_none(), "{accepted}");
    there.has_typed("new\r");
}

#[test]
fn a_script_sends_a_lost_command_again_without_a_refusal() {
    let there = Recorded::start(None);
    let session = there.created["session"].clone();
    for (method, command) in [
        (
            "terminal.input",
            json!({"session": session, "parts": [{"text": format!("{}\r", many())}]}),
        ),
        (
            "surface.send_text",
            json!({"session": session, "text": many(), "submit": true}),
        ),
    ] {
        std::fs::write(&there.log, "").unwrap();
        there.wire.keep_requests();
        let (mut script, again) = (Client::of(&there.near), command.clone());
        let sent = std::thread::spawn(move || {
            let lost = script.try_call(method, command);
            (script, lost)
        });
        there.are_on_their_way();
        there.wire.cut();
        let (mut script, lost) = sent.join().unwrap();
        assert_eq!(reason(&lost), "input_unconfirmed", "{method}: {lost}");
        there.wire.repair();
        let accepted = script.try_call(method, again);
        assert!(accepted.get("error").is_none(), "{method}: {accepted}");
        wait_for("the command to arrive", || {
            (there.sent(&many()) > 0).then_some(())
        });
        assert_eq!(there.sent(&many()), 1, "{method}");
    }
}
