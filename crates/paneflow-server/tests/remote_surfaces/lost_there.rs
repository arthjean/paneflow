use paneflow_config::schema::SessionId;
use paneflow_host::manifest::{manifest_path, read_manifest, write_manifest};

use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Loss {
    ClosedThere,
    ProgramEnded,
    MachineReplaced,
}

#[derive(Clone, Copy, PartialEq)]
enum Return {
    AfterACut,
    AfterALocalRestart,
}

fn live_there(far: &Machine) -> Vec<Value> {
    let rows = far.sessions().into_iter();
    rows.filter(|row| row["live"] == true).collect()
}

fn saw_another_machine(near: &Machine, folder: &str, name: &str) {
    let folder = paneflow_home::host_dir_in(near.home.path()).join(folder);
    let record = folder.join(format!("{name}.json"));
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    assert!(saved["machine"].is_string(), "{saved}");
    saved["machine"] = json!("another-machine");
    std::fs::write(record, saved.to_string()).unwrap();
}

const PAINTED: &str = "\x1b[1;31mbold red\x1b[0m \x1b[48;2;1;2;3mon navy\x1b[0m\r\n";
const SHOW_PAINTED: &str = if cfg!(windows) {
    "type painted"
} else {
    "cat painted"
};
const NAME_THERE: &str = if cfg!(windows) {
    "title named there"
} else {
    r"printf '\033]2;named there\007'"
};

fn last_screen(client: &mut Client, session: &Value) -> Option<String> {
    let whole = json!({"session": session, "replay": true});
    let screen = client.try_call("terminal.format", whole);
    Some(screen["payload"]["content"].as_str()?.to_owned())
}

fn is_painted(screen: &str) -> bool {
    screen.contains("\x1b[1m\x1b[38;5;1mbold red") && screen.contains("\x1b[48;2;1;2;3mon navy")
}

fn show_painted(there: &Machine, session: &Value) {
    let mut client = Client::of(there);
    client.type_in(session, SHOW_PAINTED);
    wait_for("the painted line there", || {
        is_painted(&last_screen(&mut client, session)?).then_some(())
    });
}

fn cut(offline: &AtomicBool, open: &Cut) {
    let mut active = open.lock().unwrap();
    offline.store(true, Ordering::Release);
    for connection in active.drain(..) {
        let _ = connection.shutdown(Shutdown::Both);
    }
}

fn ask_uncompressed(near: &mut TcpStream, far: &mut TcpStream, names: (&str, &str)) {
    let head = String::from_utf8(read_head(near)).unwrap();
    let uncompressed: String = head
        .replace(names.0, names.1)
        .split_inclusive("\r\n")
        .filter(|line| !line.starts_with("Sec-WebSocket-Extensions"))
        .collect();
    let _ = far.write_all(uncompressed.as_bytes());
}

fn read_frame(from: &mut TcpStream) -> std::io::Result<(Vec<u8>, usize)> {
    let mut frame = vec![0_u8; 2];
    from.read_exact(&mut frame)?;
    let longer = match frame[1] {
        126 => 2,
        127 => 8,
        _ => 0,
    };
    frame.resize(2 + longer, 0);
    from.read_exact(&mut frame[2..])?;
    let size = if longer == 0 {
        usize::from(frame[1])
    } else {
        let size = frame[2..].iter();
        size.fold(0, |size, byte| size << 8 | usize::from(*byte))
    };
    let head = frame.len();
    frame.resize(head + size, 0);
    from.read_exact(&mut frame[head..])?;
    Ok((frame, head))
}

#[derive(Default)]
struct Hold {
    creations: Arc<AtomicBool>,
    refusals: Arc<AtomicBool>,
    held_refusals: AtomicUsize,
    other_answers: AtomicUsize,
}

fn holding_creations(address: String) -> (String, Arc<Hold>) {
    let hold = Arc::<Hold>::default();
    let held = Arc::clone(&hold);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let shown = listener.local_addr().unwrap().to_string();
    let named = shown.clone();
    std::thread::spawn(move || {
        for mut near in listener.incoming().flatten() {
            let Ok(mut far) = TcpStream::connect(&address) else {
                continue;
            };
            ask_uncompressed(&mut near, &mut far, (&named, &address));
            let (mut answers, to_near) = (far.try_clone().unwrap(), near.try_clone().unwrap());
            std::thread::spawn(move || copy(near, far, None));
            let hold = Arc::clone(&held);
            std::thread::spawn(move || {
                let head = read_head(&mut answers);
                let to_near = Arc::new(Mutex::new(to_near));
                let _ = to_near.lock().unwrap().write_all(&head);
                while let Ok((frame, head)) = read_frame(&mut answers) {
                    let text: Value = serde_json::from_slice(&frame[head..]).unwrap_or_default();
                    let creates = text["payload"]["surface_id"].is_u64() && !text["id"].is_null();
                    let refuses = !text["error"].is_null() && !text["id"].is_null();
                    let held = if refuses {
                        &hold.refusals
                    } else {
                        &hold.creations
                    };
                    if (creates || refuses) && held.load(Ordering::Acquire) {
                        if refuses {
                            hold.held_refusals.fetch_add(1, Ordering::AcqRel);
                        }
                        let (held, to_near) = (Arc::clone(held), Arc::clone(&to_near));
                        std::thread::spawn(move || {
                            wait_for("the end of the hold", || {
                                (!held.load(Ordering::Acquire)).then_some(())
                            });
                            let _ = to_near.lock().unwrap().write_all(&frame);
                        });
                    } else if to_near.lock().unwrap().write_all(&frame).is_err() {
                        break;
                    } else if !text["id"].is_null() {
                        hold.other_answers.fetch_add(1, Ordering::AcqRel);
                    }
                }
                let _ = to_near.lock().unwrap().shutdown(Shutdown::Both);
            });
        }
    });
    (shown, hold)
}

fn stopped(machine: &mut Machine) {
    Client::of(machine).call("server.stop", json!({}));
    let child = machine.server.child.take().unwrap();
    assert!(stop_child(machine.home.path(), child));
}

struct Local {
    near: Machine,
    client: Client,
    workspace: u64,
    host: String,
    offline: Arc<AtomicBool>,
    open: Cut,
}

impl Local {
    fn beside(far_address: &str) -> Self {
        let near = Machine::start(&[]);
        let offline = Arc::new(AtomicBool::new(false));
        let (address, _, open) = relayed_while(far_address.to_owned(), None, Arc::clone(&offline));
        Self::through(&address, near, offline, open)
    }

    fn through(address: &str, near: Machine, offline: Arc<AtomicBool>, open: Cut) -> Self {
        let mut client = Client::of(&near);
        let host = client.save_host("lab", &format!("ws://{address}"));
        let (workspace, _) = client.open_workspace(near.home.path());
        Self {
            near,
            client,
            workspace,
            host,
            offline,
            open,
        }
    }

    fn declaring(far_address: &str) -> Self {
        let near = Machine::start(&[]);
        let offline = Arc::new(AtomicBool::new(false));
        let (address, _, open) = relayed_while(far_address.to_owned(), None, Arc::clone(&offline));
        let declared = format!("paneflow.host{{label = 'lab', endpoints = {{'ws://{address}'}}}}");
        std::fs::write(near.home.path().join("init.lua"), declared).unwrap();
        let mut client = Client::of(&near);
        client.call("config.reload", json!({}));
        let listed = client.call("hosts.list", json!({}));
        let host = listed["hosts"][0]["id"].as_str();
        let host = host.unwrap_or_else(|| panic!("{listed}")).to_owned();
        let (workspace, _) = client.open_workspace(near.home.path());
        Self {
            near,
            client,
            workspace,
            host,
            offline,
            open,
        }
    }

    fn create(&mut self, variant: &str) -> Value {
        let asked = json!({"variant": variant, "host": self.host});
        self.client.call("surface.create", asked)
    }

    fn close(&mut self, created: &Value) {
        let asked = json!({"surface_id": created["surface_id"]});
        self.client.call("surface.close", asked);
    }

    fn cut(&self) {
        cut(&self.offline, &self.open);
    }

    fn connect_again(&self) {
        self.offline.store(false, Ordering::Release);
    }

    fn increment(&mut self, created: &Value) -> Value {
        let asked = json!({"surface_id": created["surface_id"], "method": "increment"});
        self.client.try_call("surface.call", asked)
    }

    fn records(&self, folder: &str) -> usize {
        let folder = paneflow_home::host_dir_in(self.near.home.path()).join(folder);
        let is_saved = |entry: &std::fs::DirEntry| {
            let path = entry.path();
            path.extension().is_some_and(|part| part == "json")
        };
        std::fs::read_dir(folder).map_or(0, |entries| entries.flatten().filter(is_saved).count())
    }

    fn saves_the_closing_of(&self, created: &Value, folder: &str) {
        let name = match &created["session"] {
            Value::String(session) => session.clone(),
            _ => created["surface_id"].to_string(),
        };
        let record = paneflow_home::host_dir_in(self.near.home.path())
            .join(folder)
            .join(format!("{name}.json"));
        wait_for("the closing to be saved", || {
            let saved: Value = serde_json::from_slice(&std::fs::read(&record).ok()?).ok()?;
            (saved["closing"] == true).then_some(())
        });
    }
}

fn close_the_only_surface(far: &Machine) {
    let mut there = Client::of(far);
    let workspaces = there.call("workspace.list", json!({}))["workspaces"].clone();
    let workspace = workspaces[0]["workspace_id"].as_u64().unwrap();
    there.call("workspace.attach", json!({"workspace_id": workspace}));
    let surface = there.surfaces(workspace)[0]["surface_id"].clone();
    there.call("surface.close", json!({"surface_id": surface}));
}

fn is_gone(one: &mut Local, created: &Value) -> bool {
    let asked = json!({"surface_id": created["surface_id"]});
    let shown = one.client.try_call("surface.describe", asked);
    shown["error"]["code"] == "not_found"
}

fn surfaces_there(far: &Machine) -> Vec<Value> {
    let mut there = Client::of(far);
    let listed = there.call("workspace.list", json!({}))["workspaces"].clone();
    let workspaces = listed.as_array().unwrap().iter();
    workspaces
        .flat_map(|workspace| {
            let asked = json!({"workspace_id": workspace["workspace_id"]});
            let answer = there.try_call("workspace.list_surfaces", asked);
            let listed = answer["payload"]["surfaces"].as_array();
            listed.cloned().unwrap_or_default()
        })
        .collect()
}

pub(super) fn running_there(far: &Machine) -> Vec<(Value, Value)> {
    let listed = surfaces_there(far).into_iter();
    let mut running: Vec<_> = listed
        .filter(|surface| surface["live"] == true)
        .map(|surface| (surface["surface_id"].clone(), surface["session"].clone()))
        .collect();
    running.sort_by_key(|(surface, _)| surface.as_u64());
    running
}

fn answers(one: &mut Local, created: &Value) -> bool {
    let (method, args) = match created["variant"].as_str().unwrap() {
        "opaque.counter" => ("increment", json!({})),
        "files.service" => ("list", json!({"path": ""})),
        _ => ("selected", json!({})),
    };
    let asked = json!({
        "surface_id": created["surface_id"], "method": method, "args": args,
    });
    let answer = one.client.try_call("surface.call", asked);
    answer.get("error").is_none()
}

fn create_as_asked(one: &mut Local, variant: &str) -> Value {
    let mut asked = json!({"variant": variant, "host": one.host});
    if variant == "files.service" {
        asked["detached"] = json!(true);
        asked["workspace_id"] = json!(one.workspace);
    }
    let mut created = one.client.call("surface.create", asked);
    created["variant"] = json!(variant);
    created
}

fn comes_back_when_the_link_does(variant: &str) {
    let far = start_counter_server();
    let address = far.address();
    let (mut one, mut other) = (Local::beside(&address), Local::beside(&address));
    let ours = create_as_asked(&mut one, variant);
    let lost = surfaces_there(&far)[0]["surface_id"].clone();
    let theirs = other.create("opaque.counter");
    assert_eq!(other.increment(&theirs)["payload"], 1);
    assert_eq!(surfaces_there(&far).len(), 2);
    one.cut();
    Client::of(&far).call("surface.close", json!({"surface_id": lost}));
    assert_eq!(surfaces_there(&far).len(), 1);
    one.connect_again();
    wait_for("a new surface there for the same pane", || {
        (surfaces_there(&far).len() == 2).then_some(())
    });
    wait_for("the pane to answer again", || {
        answers(&mut one, &ours).then_some(())
    });
    assert_eq!(surfaces_there(&far).len(), 2);
    assert_eq!(far_workspaces(&far), 2);
    assert_eq!(other.increment(&theirs)["payload"], 2);

    one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    wait_for("the new surface to be found after a restart", || {
        answers(&mut one, &ours).then_some(())
    });
    assert_eq!(surfaces_there(&far).len(), 2);
    one.close(&ours);
    wait_for("the new surface to close with its pane", || {
        (surfaces_there(&far).len() == 1 && far_workspaces(&far) == 1).then_some(())
    });
    assert_eq!(other.increment(&theirs)["payload"], 3);
}

#[test]
fn a_plugin_surface_closed_there_during_a_cut_comes_back_without_a_restart() {
    comes_back_when_the_link_does("opaque.counter");
}

#[test]
fn a_file_browser_closed_there_during_a_cut_comes_back_without_a_restart() {
    comes_back_when_the_link_does("files.browser");
}

#[test]
fn a_file_service_closed_there_during_a_cut_comes_back_without_a_restart() {
    comes_back_when_the_link_does("files.service");
}

#[test]
fn a_surface_closed_there_while_connected_closes_its_pane() {
    let far = start_counter_server();
    let mut one = Local::beside(&far.address());
    for variant in ["opaque.counter", "files.browser", "terminal.shell"] {
        let options = match variant {
            "terminal.shell" => json!({"exit": {"on_completion": false}}),
            _ => json!({}),
        };
        let asked = json!({"variant": variant, "host": one.host, "options": options});
        let created = one.client.call("surface.create", asked);
        assert!(!is_gone(&mut one, &created));
        let surface = surfaces_there(&far)[0]["surface_id"].clone();
        Client::of(&far).call("surface.close", json!({"surface_id": surface}));
        wait_for("the pane to close here too", || {
            is_gone(&mut one, &created).then_some(())
        });
        wait_for("nothing to be left there", || {
            (surfaces_there(&far).is_empty() && far_workspaces(&far) == 0).then_some(())
        });
    }
}

fn listening_without_files_at(address: &str) -> Machine {
    let listen = format!("tcp://{address}");
    Machine::start(&["--allow-anonymous", "--no-files", "--extra-listen", &listen])
}

fn closes_when_it_cannot_be_created_again(variant: &str, back: Return) {
    let mut far = start_counter_server();
    let address = far.address();
    let mut one = Local::beside(&address);
    let created = create_as_asked(&mut one, variant);
    one.cut();
    stopped(&mut far);
    far = listening_without_files_at(&address);
    if back == Return::AfterALocalRestart {
        one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    }
    one.connect_again();
    wait_for("the pane to close", || {
        is_gone(&mut one, &created).then_some(())
    });
    assert!(surfaces_there(&far).is_empty());
}

#[test]
fn a_plugin_surface_refused_after_a_cut_closes_its_pane() {
    closes_when_it_cannot_be_created_again("opaque.counter", Return::AfterACut);
}

#[test]
fn a_plugin_surface_refused_after_a_local_restart_closes_its_pane() {
    closes_when_it_cannot_be_created_again("opaque.counter", Return::AfterALocalRestart);
}

#[test]
fn a_file_browser_refused_after_a_cut_closes_its_pane() {
    closes_when_it_cannot_be_created_again("files.browser", Return::AfterACut);
}

#[test]
fn a_file_browser_refused_after_a_local_restart_closes_its_pane() {
    closes_when_it_cannot_be_created_again("files.browser", Return::AfterALocalRestart);
}

#[test]
fn a_file_service_refused_after_a_cut_closes_here() {
    closes_when_it_cannot_be_created_again("files.service", Return::AfterACut);
}

#[test]
fn a_file_service_refused_after_a_local_restart_closes_here() {
    closes_when_it_cannot_be_created_again("files.service", Return::AfterALocalRestart);
}

#[test]
fn a_cut_while_a_shell_is_created_again_leaves_one_shell_there() {
    let far = Machine::listening();
    let address = far.address();
    let folder = tempfile::tempdir().unwrap();
    let gate = folder.path().join("gate");
    let ran = folder.path().join("ran.txt");
    let mut there = Client::of(&far);
    there.open_workspace(far.home.path());
    let of_the_user = there.call("surface.create", json!({"variant": "terminal.shell"}));
    let mut other = Local::beside(&address);
    let theirs = other.create("terminal.shell");
    let untouched: Vec<Value> = live_there(&far)
        .iter()
        .map(|row| row["session"].clone())
        .collect();
    let mut one = Local::beside(&address);
    let asked = json!({"variant": "terminal.shell", "host": one.host, "options": {
        "command": "echo ran>>ran.txt",
        "cwd": folder.path(),
        "env": {"PANEFLOW_TEST_SPAWN_GATE": gate},
    }});
    let open_the_gate = || {
        if gate.exists() {
            let _ = std::fs::remove_file(&gate);
        }
    };
    let ours = std::thread::scope(|scope| {
        scope.spawn(|| {
            wait_for("the first shell to start", || {
                gate.exists().then(&open_the_gate)
            });
        });
        one.client.call("surface.create", asked)
    });
    let extra = |far: &Machine| -> Vec<Value> {
        let rows = live_there(far).into_iter();
        rows.map(|row| row["session"].clone())
            .filter(|session| !untouched.contains(session))
            .collect()
    };
    let first = extra(&far);
    assert_eq!(first.len(), 1);
    let lost = surfaces_there(&far)
        .into_iter()
        .find(|surface| surface["session"] == first[0])
        .unwrap();
    one.cut();
    there.call("surface.close", json!({"surface_id": lost["surface_id"]}));
    wait_for("the first shell to end", || {
        extra(&far).is_empty().then_some(())
    });
    one.connect_again();
    wait_for("the second shell to be asked for", || {
        gate.exists().then_some(())
    });
    one.cut();
    open_the_gate();
    wait_for("the second shell to run without its pane", || {
        (extra(&far).len() == 1).then_some(())
    });
    let orphan = extra(&far)[0].clone();
    std::thread::sleep(Duration::from_secs(25));
    one.connect_again();
    wait_for("one shell there for the pane, and not the orphan", || {
        open_the_gate();
        let extra = extra(&far);
        (extra.len() == 1 && extra[0] != orphan && is_live(&one.near, &ours["session"]))
            .then_some(())
    });
    wait_for("its command to run", || {
        let written = std::fs::read_to_string(&ran).unwrap_or_default();
        (written.matches("ran").count() >= 2).then_some(())
    });
    let live: Vec<Value> = live_there(&far)
        .iter()
        .map(|row| row["session"].clone())
        .collect();
    assert!(untouched.iter().all(|session| live.contains(session)));
    assert!(live.contains(&of_the_user["session"]));
    assert!(is_live(&other.near, &theirs["session"]));
    one.close(&ours);
    wait_for("nothing of the pane to be left there", || {
        (extra(&far).is_empty() && far_workspaces(&far) == 2).then_some(())
    });
}

fn cut_at_a_message(address: String) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let shown = listener.local_addr().unwrap().to_string();
    let (named, left) = (shown.clone(), Arc::new(AtomicUsize::new(0)));
    let counted = Arc::clone(&left);
    std::thread::spawn(move || {
        for mut near in listener.incoming().flatten() {
            let mut far = TcpStream::connect(&address).unwrap();
            let (back, to_near) = (far.try_clone().unwrap(), near.try_clone().unwrap());
            std::thread::spawn(move || copy(back, to_near, None));
            let (named, address, left) = (named.clone(), address.clone(), Arc::clone(&counted));
            std::thread::spawn(move || {
                name_the_far_address(&mut near, &mut far, (&named, &address));
                let mut buffer = [0_u8; 16 * 1024];
                while let Ok(read @ 1..) = near.read(&mut buffer) {
                    let one_less = |left: usize| left.checked_sub(1);
                    let is_cut = left.try_update(Ordering::AcqRel, Ordering::Acquire, one_less);
                    if is_cut == Ok(1) || far.write_all(&buffer[..read]).is_err() {
                        break;
                    }
                }
                let _ = near.shutdown(Shutdown::Both);
                let _ = far.shutdown(Shutdown::Both);
            });
        }
    });
    (shown, left)
}

fn refusal_of(one: &mut Local, variant: &str) -> String {
    let asked = json!({"variant": variant, "host": one.host});
    let answer = one.client.try_call("surface.create", asked);
    let error = &answer["error"];
    assert_eq!(error["data"]["reason"], "host_unreachable", "{answer}");
    error["message"].as_str().unwrap().to_owned()
}

fn wait_until(one: &mut Local, shell: &Value, reason: Option<&str>) {
    wait_for("the pane to know how its link is", || {
        let asked = json!({"surface_id": shell["surface_id"]});
        let shown = one.client.call("surface.describe", asked);
        (shown["surface"]["availability"]["reason"].as_str() == reason).then_some(())
    });
}

fn create_once_the_link_is_back(one: &mut Local, variant: &str) -> Value {
    wait_for("the link to be back", || {
        let asked = json!({"variant": variant, "host": one.host});
        let answer = one.client.try_call("surface.create", asked);
        if answer["error"]["message"] == LINK_IS_DOWN {
            return None;
        }
        assert!(answer.get("error").is_none(), "{answer}");
        Some(answer["payload"].clone())
    })
}

const LINK_IS_DOWN: &str = "the connection to the host is down";

#[test]
fn a_creation_cut_in_flight_is_refused_at_once_and_leaves_nothing_there() {
    let far = start_counter_server();
    let (address, left) = cut_at_a_message(far.address());
    let near = Machine::start(&[]);
    let mut one = Local::through(&address, near, Arc::default(), Cut::default());
    let counter = one.create("opaque.counter");
    let there = running_there(&far);
    for variant in ["opaque.counter", "terminal.shell"] {
        for message in 1..=3 {
            left.store(message, Ordering::Release);
            let refusal = refusal_of(&mut one, variant);
            assert_eq!(refusal, LINK_IS_DOWN, "{variant} cut at {message}");
            assert_eq!(left.load(Ordering::Acquire), 0, "nothing was cut");
            let created = create_once_the_link_is_back(&mut one, variant);
            let now = running_there(&far);
            assert_eq!(now.len(), 2, "{variant} cut at {message}: {now:?}");
            one.close(&created);
            wait_for("the new one to close there", || {
                (running_there(&far) == there).then_some(())
            });
        }
    }
    assert_eq!(one.increment(&counter)["payload"], 1);
}

#[test]
fn a_creation_on_a_lost_link_is_refused_while_a_pane_waits_for_it_and_dials_otherwise() {
    let far = start_counter_server();
    let mut one = Local::beside(&far.address());
    one.offline.store(true, Ordering::Release);
    assert_ne!(refusal_of(&mut one, "terminal.shell"), LINK_IS_DOWN);
    one.connect_again();
    let created = one.create("terminal.shell");
    one.cut();
    wait_until(&mut one, &created, Some("remote_connection_lost"));
    assert_eq!(refusal_of(&mut one, "opaque.counter"), LINK_IS_DOWN);

    one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    wait_until(&mut one, &created, Some("restore_failed"));
    assert_eq!(refusal_of(&mut one, "opaque.counter"), LINK_IS_DOWN);

    one.close(&created);
    assert_ne!(refusal_of(&mut one, "opaque.counter"), LINK_IS_DOWN);
    one.connect_again();
    let counter = one.create("opaque.counter");
    assert_eq!(one.increment(&counter)["payload"], 1);
}

#[test]
fn a_command_waits_for_its_terminal_to_start_slowly_when_created_again() {
    let far = Machine::listening();
    let folder = tempfile::tempdir().unwrap();
    let (gate, ran) = (folder.path().join("gate"), folder.path().join("ran.txt"));
    let runs = || {
        let written = std::fs::read_to_string(&ran).unwrap_or_default();
        written.matches("ran").count()
    };
    let mut one = Local::beside(&far.address());
    let asked = json!({"variant": "terminal.shell", "host": one.host, "options": {
        "command": "echo ran>>ran.txt",
        "cwd": folder.path(),
        "env": {"PANEFLOW_TEST_SPAWN_GATE": gate},
    }});
    let created = std::thread::scope(|scope| {
        scope.spawn(|| {
            wait_for("the first shell to start", || {
                (gate.exists() && std::fs::remove_file(&gate).is_ok()).then_some(())
            });
        });
        one.client.call("surface.create", asked)
    });
    wait_for("the command to run", || (runs() == 1).then_some(()));
    one.cut();
    close_the_only_surface(&far);
    one.connect_again();
    wait_for("the second shell to be asked for", || {
        gate.exists().then_some(())
    });
    std::thread::sleep(Duration::from_secs(16));
    std::fs::remove_file(&gate).unwrap();
    wait_for("the command to run again", || (runs() == 2).then_some(()));
    assert!(is_live(&one.near, &created["session"]));
    assert_eq!(running_there(&far).len(), 1);
}

#[test]
fn a_reconnection_closes_what_has_no_pane_here_in_its_own_workspace_only() {
    let far = Machine::listening();
    let address = far.address();
    let (mut one, mut other) = (Local::beside(&address), Local::beside(&address));
    let ours = one.create("terminal.shell");
    let first = running_there(&far);
    let mut there = Client::of(&far);
    let shared = there.call("workspace.list", json!({}))["workspaces"][0]["workspace_id"].clone();
    other.create("terminal.shell");
    there.open_workspace(far.home.path());
    wait_for(
        "the shell of the other user in a workspace of theirs",
        || (running_there(&far).len() == 3).then_some(()),
    );
    let kept = running_there(&far);
    there.call("workspace.attach", json!({"workspace_id": shared}));
    let tab = there.call("surface.create", json!({"variant": "terminal.shell"}));
    assert_eq!(tab["workspace_id"], shared, "{tab}");
    assert_eq!(running_there(&far).len(), kept.len() + 1);
    one.cut();
    one.connect_again();
    wait_for("the tab without a pane here to close", || {
        (running_there(&far) == kept).then_some(())
    });
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(running_there(&far), kept);
    assert!(kept.contains(&first[0]));
    assert!(is_live(&one.near, &ours["session"]));
}

fn greeting_site() -> u16 {
    let site = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = site.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut visitor in site.incoming().flatten() {
            let _ = visitor.write_all(b"welcome");
        }
    });
    port
}

fn visit(address: &str) -> String {
    let mut greeting = String::new();
    let mut site = TcpStream::connect(address).unwrap();
    site.set_read_timeout(Some(PATIENCE)).unwrap();
    let _ = site.read_to_string(&mut greeting);
    greeting
}

#[test]
fn a_forward_still_answers_after_a_reconnection_and_after_the_last_remote_pane_closes() {
    let far = Machine::listening();
    let mut one = Local::beside(&far.address());
    let shell = one.create("terminal.shell");
    let shell_there = running_there(&far).remove(0);
    let mut there = Client::of(&far);
    let shared = there.call("workspace.list", json!({}))["workspaces"][0]["workspace_id"].clone();
    let port = greeting_site();
    let mut dial = |access: Option<&str>| {
        let mut options = json!({"port": port});
        if let Some(access) = access {
            options["access"] = json!(access);
        }
        let asked = json!({"variant": "tunnel.dial", "options": options, "detached": true,
            "workspace_id": shared});
        there.call("surface.create", asked)["surface_id"].clone()
    };
    let access = "0123456789abcdef0123456789abcdef";
    let (end, unknown) = (dial(Some(access)), dial(None));
    let options = json!({"port": 0, "remote_host": one.host, "remote_surface": end,
        "access": access, "retire_remote": true});
    let listener = one.client.call(
        "surface.create",
        json!({"variant": "tunnel.listen", "options": options}),
    );
    let asked = json!({"surface_id": listener["surface_id"], "method": "info", "args": {}});
    let info = one.client.call("surface.call", asked);
    let address = info["address"].as_str().unwrap();
    assert_eq!(visit(address), "welcome");
    let is_there = |surface: &Value| {
        let listed = surfaces_there(&far);
        listed.iter().any(|row| row["surface_id"] == *surface)
    };

    one.cut();
    one.connect_again();
    wait_for("the surface without a pane here to close", || {
        (!is_there(&unknown)).then_some(())
    });
    assert_eq!(visit(address), "welcome");

    one.close(&shell);
    wait_for("the shell to end there", || {
        (!running_there(&far).contains(&shell_there)).then_some(())
    });
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(visit(address), "welcome");

    one.close(&listener);
    wait_for("the other end to close", || (!is_there(&end)).then_some(()));
}

fn comes_back_as_a_new_shell(loss: Loss, back: Return) {
    let (mut near, mut far) = (Machine::start(&[]), Machine::listening());
    let folder = tempfile::tempdir().unwrap();
    let far_address = far.address();
    let listen = format!("tcp://{far_address}");
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, open) = relayed_while(far_address, None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    let (workspace, _) = client.open_workspace(near.home.path());
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "options": {
            "cwd": folder.path(),
            "env": {"PF_KEPT": "kept"},
            "command": "echo ran>>ran.txt",
        }}),
    );
    let session = created["session"].clone();
    let ran = folder.path().join("ran.txt");
    let runs = || {
        let written = std::fs::read_to_string(&ran).unwrap_or_default();
        written.matches("ran").count()
    };
    wait_for("the command to run", || (runs() == 1).then_some(()));
    let lost = live_there(&far)[0]["session"].clone();
    cut(&offline, &open);

    match loss {
        Loss::ClosedThere => close_the_only_surface(&far),
        Loss::ProgramEnded => Client::of(&far).type_in(&lost, "exit"),
        Loss::MachineReplaced => {
            stopped(&mut far);
            far = Machine::start(&["--allow-anonymous", "--extra-listen", &listen]);
        }
    }
    wait_for("the terminal to be gone there", || {
        live_there(&far).is_empty().then_some(())
    });
    if back == Return::AfterALocalRestart {
        if loss == Loss::MachineReplaced {
            saw_another_machine(&near, "remote-terminals", session.as_str().unwrap());
        }
        client = restarted_to_restore(&mut near, client, workspace);
    }
    offline.store(false, Ordering::Release);

    wait_for("a new shell to answer in the same pane", || {
        let describe = json!({"surface_id": created["surface_id"]});
        let described = client.try_call("surface.describe", describe);
        assert!(described.get("error").is_none(), "{described}");
        (live_there(&far).len() == 1 && is_live(&near, &session)).then_some(())
    });
    let variable = if cfg!(windows) {
        "%PF_KEPT%"
    } else {
        "$PF_KEPT"
    };
    let line = base64_of(format!("echo {variable}>back.txt\r").as_bytes());
    wait_for("a line typed here to reach the new shell", || {
        client.try_call("session.input", json!({"session": session, "data": line}));
        let written = std::fs::read_to_string(folder.path().join("back.txt")).ok()?;
        (written.trim() == "kept").then_some(())
    });
    wait_for("the command to run again", || (runs() == 2).then_some(()));
    assert_ne!(live_there(&far)[0]["session"], lost);
    assert_eq!(far_workspaces(&far), 1);

    let mut client = restarted_to_restore(&mut near, client, workspace);
    let renewed = live_there(&far)[0]["session"].clone();
    wait_for("the new shell to be found again", || {
        is_live(&near, &session).then_some(())
    });
    assert_eq!(live_there(&far)[0]["session"], renewed);
    assert_eq!(runs(), 2);
    client.call(
        "surface.close",
        json!({"surface_id": created["surface_id"]}),
    );
    wait_for("the new shell to end with its pane", || {
        (live_there(&far).is_empty() && far_workspaces(&far) == 0).then_some(())
    });
}

#[test]
fn a_terminal_closed_there_during_a_cut_comes_back_as_a_new_shell() {
    comes_back_as_a_new_shell(Loss::ClosedThere, Return::AfterACut);
}

#[test]
fn a_terminal_closed_there_during_a_local_restart_comes_back_as_a_new_shell() {
    comes_back_as_a_new_shell(Loss::ClosedThere, Return::AfterALocalRestart);
}

#[test]
fn a_terminal_that_ended_there_during_a_cut_comes_back_as_a_new_shell() {
    comes_back_as_a_new_shell(Loss::ProgramEnded, Return::AfterACut);
}

#[test]
fn a_terminal_that_ended_there_during_a_local_restart_comes_back_as_a_new_shell() {
    comes_back_as_a_new_shell(Loss::ProgramEnded, Return::AfterALocalRestart);
}

#[test]
fn a_terminal_of_a_reinstalled_machine_comes_back_as_a_new_shell_after_a_cut() {
    comes_back_as_a_new_shell(Loss::MachineReplaced, Return::AfterACut);
}

#[test]
fn a_terminal_of_a_reinstalled_machine_comes_back_as_a_new_shell_after_a_local_restart() {
    comes_back_as_a_new_shell(Loss::MachineReplaced, Return::AfterALocalRestart);
}

fn title(machine: &Machine, session: &Value) -> Value {
    let mut rows = machine.sessions().into_iter();
    rows.find(|row| row["session"] == *session).unwrap()["title"].clone()
}

fn ends_there_during_a_cut_and_keeps_its_pane(restarts: bool, titled: bool) {
    let (near, mut far) = (Machine::start(&[]), Machine::listening());
    let far_address = Arc::new(Mutex::new(far.address()));
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, open) = relayed_to(Arc::clone(&far_address), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    client.open_workspace(near.home.path());
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("painted"), PAINTED).unwrap();
    let options = json!({"cwd": folder.path(), "exit": {"on_completion": false}});
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "options": options}),
    );
    client.type_in(&created["session"], "echo before the cut");
    let kept = live_there(&far)[0]["session"].clone();
    wait_for("the line typed here to run there", || {
        let screen = last_screen(&mut Client::of(&far), &kept)?;
        screen.contains("\nbefore the cut").then_some(())
    });
    cut(&offline, &open);
    show_painted(&far, &kept);
    if titled {
        Client::of(&far).type_in(&kept, NAME_THERE);
        let mut last = Value::Null;
        wait_for("the title there", || {
            let shown = title(&far, &kept);
            if shown != last {
                eprintln!("the title there is {shown}");
                last = shown;
            }
            last.as_str()?.ends_with("named there").then_some(())
        });
    }
    Client::of(&far).type_in(&kept, "exit");
    wait_for("the program to end there", || {
        live_there(&far).is_empty().then_some(())
    });
    if restarts {
        stopped(&mut far);
        if !titled {
            let session = SessionId::parse(kept.as_str().unwrap()).unwrap();
            let path = manifest_path(far.home.path(), &session);
            let mut ended = read_manifest(&path).unwrap();
            ended.title = None;
            write_manifest(far.home.path(), &ended).unwrap();
        }
        let flags = ["--allow-anonymous", "--extra-listen", "tcp://127.0.0.1:0"];
        far.server = serve(far.home.path(), &server_executable(), &flags);
        *far_address.lock().unwrap() = far.address();
    }
    offline.store(false, Ordering::Release);
    wait_for("the pane to show the end of its program", || {
        (!is_live(&near, &created["session"])).then_some(())
    });
    assert!(live_there(&far).is_empty());
    let shown = client.call(
        "surface.describe",
        json!({"surface_id": created["surface_id"]}),
    );
    assert_eq!(shown["surface"]["surface_id"], created["surface_id"]);
    let screen = wait_for("the last screen to be recorded", || {
        last_screen(&mut client, &created["session"])
    });
    assert_eq!(screen.matches("\nbefore the cut").count(), 1, "{screen:?}");
    assert!(is_painted(&screen), "{screen:?}");
    let title_there = title(&far, &kept);
    assert_eq!(title_there.is_string(), titled, "{title_there}");
    assert_eq!(title(&near, &created["session"]), title_there);
}

#[test]
fn a_program_that_ends_there_during_a_cut_keeps_its_pane_when_asked_to() {
    ends_there_during_a_cut_and_keeps_its_pane(false, true);
}

#[test]
fn a_program_that_ends_there_keeps_its_pane_after_a_restart_of_the_other_server() {
    ends_there_during_a_cut_and_keeps_its_pane(true, true);
}

#[test]
fn a_program_without_a_title_that_ends_there_has_none_here() {
    if cfg!(unix) {
        ends_there_during_a_cut_and_keeps_its_pane(false, false);
    }
    ends_there_during_a_cut_and_keeps_its_pane(true, false);
}

#[test]
fn a_surface_without_a_session_lost_there_is_created_again_after_a_local_restart() {
    for loss in [Loss::ClosedThere, Loss::MachineReplaced] {
        let far = start_counter_server();
        let mut one = Local::beside(&far.address());
        let created = one.create("opaque.counter");
        let surface = created["surface_id"].clone();
        assert_eq!(one.increment(&created)["payload"], 1);
        assert_eq!(one.increment(&created)["payload"], 2);
        one.cut();
        match loss {
            Loss::MachineReplaced => {
                saw_another_machine(&one.near, "remote-surfaces", &surface.to_string());
            }
            _ => close_the_only_surface(&far),
        }
        for expected in [1, 2] {
            one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
            one.connect_again();
            wait_for("the new surface to be live", || {
                let asked = json!({"surface_id": surface});
                let shown = one.client.call("surface.describe", asked);
                (shown["surface"]["live"] == true).then_some(())
            });
            assert_eq!(one.increment(&created)["payload"], expected);
        }
    }
}

#[test]
fn closing_a_pane_leaves_the_terminal_of_another_local_server_alone() {
    let mut far = Machine::listening();
    let address = far.address();
    let (mut one, mut other) = (Local::beside(&address), Local::beside(&address));
    let ours = one.create("terminal.shell");
    let theirs = other.create("terminal.shell");
    assert_eq!(far_workspaces(&far), 2);
    one.cut();
    other.cut();
    stopped(&mut far);
    let listen = format!("tcp://{address}");
    far = Machine::start(&["--allow-anonymous", "--extra-listen", &listen]);
    for (at, side) in [&other, &one].into_iter().enumerate() {
        side.connect_again();
        wait_for("one more shell there", || {
            (live_there(&far).len() == at + 1).then_some(())
        });
    }
    assert_eq!(far_workspaces(&far), 2);
    one.close(&ours);
    wait_for("the end of the shell that belonged to the pane", || {
        (live_there(&far).len() <= 1 && far_workspaces(&far) <= 1).then_some(())
    });
    assert_eq!(live_there(&far).len(), 1);
    assert_eq!(far_workspaces(&far), 1);
    assert!(is_live(&other.near, &theirs["session"]));
}

fn is_closed_while_its_terminal_is_created_again(loss: Loss) {
    let mut far = Machine::listening();
    let address = far.address();
    let (named, is_another) = answering_as_another(address.clone(), &Arc::default());
    let (through, hold) = holding_creations(named);
    let mut one = Local::beside(&through);
    let ours = one.create("terminal.shell");
    one.cut();
    if loss == Loss::MachineReplaced {
        stopped(&mut far);
        let listen = format!("tcp://{address}");
        far = Machine::start(&["--allow-anonymous", "--extra-listen", &listen]);
        is_another.store(true, Ordering::Release);
    } else {
        close_the_only_surface(&far);
    }
    wait_for("the terminal to be gone there", || {
        live_there(&far).is_empty().then_some(())
    });
    hold.creations.store(true, Ordering::Release);
    one.connect_again();
    wait_for("the new shell there", || {
        (live_there(&far).len() == 1).then_some(())
    });
    let answered = hold.other_answers.load(Ordering::Acquire);
    one.close(&ours);
    wait_for("the pane to close here", || {
        let asked = hold.other_answers.load(Ordering::Acquire) >= answered + 2;
        let is_asked_about = loss != Loss::MachineReplaced;
        (is_gone(&mut one, &ours) && (asked || !is_asked_about)).then_some(())
    });
    if loss == Loss::MachineReplaced {
        one.saves_the_closing_of(&ours, "remote-terminals");
    }
    assert_eq!(live_there(&far).len(), 1);
    hold.creations.store(false, Ordering::Release);
    wait_for("the end of the new shell and of its workspace", || {
        (live_there(&far).is_empty() && far_workspaces(&far) == 0).then_some(())
    });
    let still_to_close = usize::from(loss == Loss::MachineReplaced);
    wait_for(
        "only the closing meant for another machine to be kept",
        || (one.records("remote-terminals") == still_to_close).then_some(()),
    );
}

#[test]
fn a_pane_closed_while_its_terminal_is_created_again_leaves_nothing_there() {
    is_closed_while_its_terminal_is_created_again(Loss::ClosedThere);
}

#[test]
fn a_pane_closed_while_another_machine_creates_its_terminal_leaves_nothing_there() {
    is_closed_while_its_terminal_is_created_again(Loss::MachineReplaced);
}

#[test]
fn a_pane_closed_during_a_cut_closes_nothing_of_another_local_server() {
    let mut far = Machine::listening();
    let address = far.address();
    let (mut one, mut other) = (Local::beside(&address), Local::beside(&address));
    let ours = one.create("terminal.shell");
    one.cut();
    one.close(&ours);
    wait_for("the end of the pane here", || {
        (!is_live(&one.near, &ours["session"])).then_some(())
    });
    assert_eq!(one.records("remote-terminals"), 1);
    stopped(&mut far);
    let listen = format!("tcp://{address}");
    far = Machine::start(&["--allow-anonymous", "--extra-listen", &listen]);
    let theirs = other.create("terminal.shell");
    one.connect_again();
    wait_for("the closure to be settled", || {
        (one.records("remote-terminals") == 0).then_some(())
    });
    assert_eq!(live_there(&far).len(), 1);
    assert_eq!(far_workspaces(&far), 1);
    assert!(is_live(&other.near, &theirs["session"]));
}

#[test]
fn a_plugin_surface_lost_there_is_never_taken_for_the_one_of_another_local_server() {
    let mut far = start_counter_server();
    let address = far.address();
    let (mut one, mut other) = (Local::beside(&address), Local::beside(&address));
    let ours = [one.create("opaque.counter"), one.create("opaque.counter")];
    assert_eq!(one.increment(&ours[0])["payload"], 1);
    one.cut();
    stopped(&mut far);
    far = counter_server_at(&address);
    let theirs = [
        other.create("opaque.counter"),
        other.create("opaque.counter"),
    ];
    for created in &theirs {
        assert_eq!(other.increment(created)["payload"], 1);
    }
    one.connect_again();
    wait_for("a new surface in place of the lost one", || {
        (one.increment(&ours[0])["payload"] == 1).then_some(())
    });
    one.close(&ours[1]);
    wait_for("the closure to be settled", || {
        (one.records("remote-surfaces") == 1).then_some(())
    });
    for created in &theirs {
        assert_eq!(other.increment(created)["payload"], 2);
    }

    one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    wait_for("the new surface to be found again", || {
        let asked = json!({"surface_id": ours[0]["surface_id"]});
        let shown = one.client.call("surface.describe", asked);
        (shown["surface"]["live"] == true).then_some(())
    });
    assert_eq!(one.increment(&ours[0])["payload"], 2);
    assert_eq!(far_workspaces(&far), 2);
    one.close(&ours[0]);
    wait_for("the surface and its workspace to close there", || {
        (far_workspaces(&far) == 1).then_some(())
    });
    for created in &theirs {
        assert_eq!(other.increment(created)["payload"], 3);
    }
}

fn leaves_what_runs_there(back: Return) {
    let far = start_counter_server();
    let mut one = Local::declaring(&far.address());
    let kept = json!({"exit": {"on_completion": false}});
    let asked = json!({"variant": "terminal.shell", "host": one.host, "options": kept});
    let mut created = vec![one.client.call("surface.create", asked)];
    created.extend(["files.browser", "opaque.counter"].map(|variant| one.create(variant)));
    let there = running_there(&far);
    assert_eq!(there.len(), 3, "{there:?}");
    one.cut();
    wait_for("the pane to wait for its server", || {
        let asked = json!({"surface_id": created[0]["surface_id"]});
        let shown = one.client.call("surface.describe", asked);
        (shown["surface"]["availability"]["reason"] == "remote_connection_lost").then_some(())
    });
    let init = one.near.home.path().join("init.lua");
    let declared = std::fs::read(&init).unwrap();
    std::fs::remove_file(&init).unwrap();
    if back == Return::AfterALocalRestart {
        one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    }
    for created in &created {
        wait_for("the pane to close", || {
            is_gone(&mut one, created).then_some(())
        });
    }
    wait_for("nothing of them to be kept here", || {
        (one.records("remote-terminals") + one.records("remote-surfaces") == 0).then_some(())
    });
    assert_eq!(running_there(&far), there);

    std::fs::write(&init, declared).unwrap();
    one.client.call("config.reload", json!({}));
    one.connect_again();
    let [browser, shell] = ["files.browser", "terminal.shell"].map(|variant| one.create(variant));
    assert_eq!(running_there(&far).len(), 5);
    one.close(&browser);
    one.close(&shell);
    wait_for("only the new ones to close there", || {
        (running_there(&far) == there && one.records("remote-surfaces") == 0).then_some(())
    });
    let shell = one.create("terminal.shell");
    one.cut();
    wait_until(&mut one, &shell, Some("remote_connection_lost"));
    one.connect_again();
    wait_until(&mut one, &shell, None);
    one.create("opaque.counter");
    let left: Vec<_> = running_there(&far);
    assert!(
        there.iter().all(|surface| left.contains(surface)),
        "{left:?}"
    );
}

#[test]
fn a_server_that_leaves_the_list_during_a_cut_keeps_what_runs_there() {
    leaves_what_runs_there(Return::AfterACut);
}

#[test]
fn a_server_that_leaves_the_list_before_a_local_restart_keeps_what_runs_there() {
    leaves_what_runs_there(Return::AfterALocalRestart);
}

fn saves_by_renaming(home: &Path, away: Duration) {
    let (init, aside) = (home.join("init.lua"), home.join("init.lua~"));
    std::fs::rename(&init, &aside).unwrap();
    std::thread::sleep(away);
    std::fs::rename(&aside, &init).unwrap();
}

#[test]
fn a_list_missing_for_a_moment_during_a_cut_closes_and_forgets_nothing() {
    let far = start_counter_server();
    let mut one = Local::declaring(&far.address());
    let kept = ["terminal.shell", "opaque.counter"].map(|variant| one.create(variant));
    let there = running_there(&far);
    let closed = ["terminal.shell", "opaque.counter"].map(|variant| one.create(variant));
    assert_eq!(running_there(&far).len(), 4);
    one.cut();
    for created in &closed {
        one.close(created);
    }
    let waiting = |one: &Local| {
        (
            one.records("remote-terminals"),
            one.records("remote-surfaces"),
        )
    };
    let before = waiting(&one);
    for away in [50, 700, 50, 700, 50, 700, 50, 700] {
        saves_by_renaming(one.near.home.path(), Duration::from_millis(away));
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(waiting(&one), before);
        for created in &kept {
            assert!(!is_gone(&mut one, created));
        }
    }
    one.connect_again();
    wait_for("only the asked closings to be done there", || {
        (running_there(&far) == there).then_some(())
    });
    wait_for("the kept surfaces to answer again", || {
        let shell = is_live(&one.near, &kept[0]["session"]);
        (shell && one.increment(&kept[1])["payload"].is_u64()).then_some(())
    });
}

#[test]
fn a_list_missing_for_a_moment_at_a_local_restart_closes_nothing() {
    let far = start_counter_server();
    let mut one = Local::declaring(&far.address());
    let created = ["terminal.shell", "opaque.counter"].map(|variant| one.create(variant));
    let there = running_there(&far);
    let home = one.near.home.path().to_owned();
    let (init, aside) = (home.join("init.lua"), home.join("init.lua~"));
    for is_empty_at_first in [false, true] {
        std::fs::rename(&init, &aside).unwrap();
        one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
        if is_empty_at_first {
            std::fs::write(&init, "").unwrap();
            std::thread::sleep(Duration::from_millis(500));
        }
        std::fs::rename(&aside, &init).unwrap();
        wait_for("the same surfaces to answer again", || {
            for created in &created {
                assert!(!is_gone(&mut one, created));
            }
            let shell = is_live(&one.near, &created[0]["session"]);
            (shell && one.increment(&created[1])["payload"].is_u64()).then_some(())
        });
        assert_eq!(running_there(&far), there);
    }
}

fn answering_as_another(address: String, times: &Arc<AtomicUsize>) -> (String, Arc<AtomicBool>) {
    const ANOTHER: &[u8] = b"00000000000000000000000000000000";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let shown = listener.local_addr().unwrap().to_string();
    let (named, times) = (shown.clone(), Arc::clone(times));
    let is_another = Arc::new(AtomicBool::new(false));
    let disguised = Arc::clone(&is_another);
    std::thread::spawn(move || {
        for mut near in listener.incoming().flatten() {
            let mut far = TcpStream::connect(&address).unwrap();
            let (mut back, mut to_near) = (far.try_clone().unwrap(), near.try_clone().unwrap());
            let (named, address) = (named.clone(), address.clone());
            std::thread::spawn(move || {
                ask_uncompressed(&mut near, &mut far, (&named, &address));
                copy(near, far, None);
            });
            let (times, disguised) = (Arc::clone(&times), Arc::clone(&disguised));
            std::thread::spawn(move || {
                let own = paneflow_host::machine::host_id().unwrap().as_bytes();
                assert_eq!(own.len(), ANOTHER.len());
                let (mut buffer, mut told) = ([0_u8; 16 * 1024], Vec::new());
                while let Ok(read @ 1..) = back.read(&mut buffer) {
                    told.extend(&buffer[..read]);
                    while disguised.load(Ordering::Acquire)
                        && let Some(at) = told.windows(own.len()).position(|part| part == own)
                    {
                        told[at..at + own.len()].copy_from_slice(ANOTHER);
                        times.fetch_add(1, Ordering::AcqRel);
                    }
                    let begun = (1..own.len())
                        .rev()
                        .find(|len| told.ends_with(&own[..*len]));
                    let whole = told.len() - begun.unwrap_or(0);
                    if to_near.write_all(&told[..whole]).is_err() {
                        break;
                    }
                    told.drain(..whole);
                }
                let _ = to_near.shutdown(Shutdown::Both);
            });
        }
    });
    (shown, is_another)
}

fn a_closing_waits_for_its_own_machine(variant: &str, folder: &str) {
    let far = start_counter_server();
    let times = Arc::new(AtomicUsize::new(0));
    let (address, is_another) = answering_as_another(far.address(), &times);
    let mut one = Local::beside(&address);
    let created = one.create(variant);
    let there = running_there(&far);
    assert_eq!(there.len(), 1);
    one.cut();
    one.close(&created);
    one.saves_the_closing_of(&created, folder);
    is_another.store(true, Ordering::Release);
    one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    one.connect_again();
    wait_for("the name to lead to another machine", || {
        (times.load(Ordering::Acquire) > 0).then_some(())
    });
    assert_eq!(one.records(folder), 1);
    assert_eq!(running_there(&far), there);

    is_another.store(false, Ordering::Release);
    wait_for("the closing to reach its own machine", || {
        (running_there(&far).is_empty() && one.records(folder) == 0).then_some(())
    });
}

#[test]
fn a_terminal_closing_goes_out_when_the_name_leads_to_its_machine_again() {
    a_closing_waits_for_its_own_machine("terminal.shell", "remote-terminals");
}

#[test]
fn a_surface_closing_goes_out_when_the_name_leads_to_its_machine_again() {
    a_closing_waits_for_its_own_machine("opaque.counter", "remote-surfaces");
}

fn an_unreadable_list_closes_nothing(back: Return) {
    let far = start_counter_server();
    let mut one = Local::declaring(&far.address());
    let created = ["terminal.shell", "opaque.counter"].map(|variant| one.create(variant));
    assert_eq!(one.increment(&created[1])["payload"], 1);
    let there = running_there(&far);
    one.cut();
    let home = one.near.home.path().to_owned();
    let (init, list) = (home.join("init.lua"), home.join("init-hosts.json"));
    let (declared, listed) = (std::fs::read(&init).unwrap(), std::fs::read(&list).unwrap());
    std::fs::write(&init, "paneflow.host{").unwrap();
    std::fs::write(&list, "{").unwrap();
    if back == Return::AfterALocalRestart {
        one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    }
    std::thread::sleep(Duration::from_secs(6));
    assert!(std::fs::read(&list).unwrap() != listed);
    for created in &created {
        assert!(!is_gone(&mut one, created));
    }
    std::fs::write(&list, listed).unwrap();
    std::fs::write(&init, declared).unwrap();
    one.connect_again();
    wait_for("the same surfaces to answer again", || {
        let shell = is_live(&one.near, &created[0]["session"]);
        (shell && one.increment(&created[1])["payload"].as_u64()? > 1).then_some(())
    });
    assert_eq!(running_there(&far), there);
}

#[test]
fn an_unreadable_list_of_servers_closes_nothing_during_a_cut() {
    an_unreadable_list_closes_nothing(Return::AfterACut);
}

#[test]
fn an_unreadable_list_of_servers_closes_nothing_after_a_local_restart() {
    an_unreadable_list_closes_nothing(Return::AfterALocalRestart);
}

#[test]
fn a_program_that_ends_there_closes_its_pane_with_no_window_open() {
    let far = Machine::listening();
    let mut one = Local::beside(&far.address());
    let created = one.create("terminal.shell");
    one.client.type_in(&created["session"], "exit");
    wait_for("the pane to close", || {
        is_gone(&mut one, &created).then_some(())
    });
    wait_for("nothing to be left there", || {
        (surfaces_there(&far).is_empty() && far_workspaces(&far) == 0).then_some(())
    });
}

#[test]
fn a_detached_terminal_keeps_the_end_of_its_program_after_a_local_restart() {
    let far = Machine::listening();
    let folder = tempfile::tempdir().unwrap();
    let mut one = Local::beside(&far.address());
    let asked = json!({
        "variant": "terminal.shell", "host": one.host,
        "detached": true, "workspace_id": one.workspace,
        "options": {"cwd": folder.path(), "command": "echo ran>>ran.txt"},
    });
    let created = one.client.call("surface.create", asked);
    let ran = folder.path().join("ran.txt");
    let runs = || {
        let written = std::fs::read_to_string(&ran).unwrap_or_default();
        written.matches("ran").count()
    };
    wait_for("the command to run", || (runs() == 1).then_some(()));
    one.client.type_in(&created["session"], "exit");
    wait_for("the program to end", || {
        (!is_live(&one.near, &created["session"])).then_some(())
    });
    one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    one.connect_again();
    let asked = json!({"surface_id": created["surface_id"]});
    wait_for("the terminal to be shown again", || {
        let shown = one.client.call("surface.describe", asked.clone());
        let row = one.near.sessions().into_iter();
        let mut row = row.filter(|row| row["session"] == created["session"]);
        (shown["surface"]["availability"].is_null() && row.next()?["generation"].as_u64()? > 1)
            .then_some(())
    });
    assert!(!is_live(&one.near, &created["session"]));
    assert_eq!(runs(), 1);
    one.close(&created);
    wait_for("the terminal to close there", || {
        (surfaces_there(&far).is_empty() && far_workspaces(&far) == 0).then_some(())
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Ends {
    WhileConnected,
    WhileStopped,
}

fn keeps_its_last_screen(ends: Ends) {
    let mut far = Machine::listening();
    let folder = tempfile::tempdir().unwrap();
    let mut one = Local::beside(&far.address());
    let asked = json!({"variant": "terminal.shell", "host": one.host, "options": {
        "cwd": folder.path(),
        "command": "echo ran>>ran.txt",
        "exit": {"on_completion": false},
    }});
    let created = one.client.call("surface.create", asked);
    let ran = folder.path().join("ran.txt");
    let runs = || {
        let written = std::fs::read_to_string(&ran).unwrap_or_default();
        written.matches("ran").count()
    };
    wait_for("the command to run", || (runs() == 1).then_some(()));
    let kept = live_there(&far)[0]["session"].clone();
    std::fs::write(folder.path().join("painted"), PAINTED).unwrap();
    if ends == Ends::WhileStopped {
        one.cut();
    }
    show_painted(&far, &kept);
    Client::of(&far).type_in(&kept, "echo the last words");
    Client::of(&far).type_in(&kept, "exit 3");
    wait_for("the program to end there", || {
        live_there(&far).is_empty().then_some(())
    });
    if ends == Ends::WhileConnected {
        wait_for("the pane to show the end", || {
            (!is_live(&one.near, &created["session"])).then_some(())
        });
    }
    let data = paneflow_home::host_session_data_dir_in(far.home.path(), kept.as_str().unwrap());
    for drawn in [true, true, false] {
        if !drawn {
            std::fs::remove_file(data.join("last-screen.vt")).unwrap();
        }
        one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
        one.connect_again();
        wait_for("the last screen to be shown here", || {
            let rows = one.near.sessions();
            let row = rows
                .iter()
                .find(|row| row["session"] == created["session"])?;
            let text = one
                .client
                .try_call("session.text", json!({"session": created["session"]}));
            let text = text["payload"]["text"].as_str().unwrap_or_default();
            (row["lifecycle"]["code"] == 3 && text.contains("the last words")).then_some(())
        });
        let screen = last_screen(&mut one.client, &created["session"]).unwrap();
        assert!(screen.contains("bold red"), "{screen:?}");
        assert_eq!(is_painted(&screen), drawn, "{screen:?}");
        let asked = json!({"surface_id": created["surface_id"]});
        let shown = one.client.call("surface.describe", asked);
        assert!(shown["surface"]["availability"].is_null(), "{shown}");
        assert!(live_there(&far).is_empty());
        assert_eq!(surfaces_there(&far).len(), 1);
        assert_eq!(runs(), 1);
    }
    one.close(&created);
    wait_for("the kept terminal to close there with its pane", || {
        (surfaces_there(&far).is_empty() && far_workspaces(&far) == 0).then_some(())
    });
    stopped(&mut far);
}

#[test]
fn a_kept_pane_shows_its_last_screen_when_its_program_ended_during_a_local_restart() {
    keeps_its_last_screen(Ends::WhileStopped);
}

#[test]
fn a_kept_pane_shows_its_last_screen_after_a_local_restart() {
    keeps_its_last_screen(Ends::WhileConnected);
}

#[test]
fn a_kept_pane_lost_there_during_a_cut_runs_its_command_again() {
    let far = Machine::listening();
    let folder = tempfile::tempdir().unwrap();
    let mut one = Local::beside(&far.address());
    let asked = json!({"variant": "terminal.shell", "host": one.host, "options": {
        "cwd": folder.path(),
        "command": "echo ran>>ran.txt",
        "exit": {"on_completion": false},
    }});
    let created = one.client.call("surface.create", asked);
    let ran = folder.path().join("ran.txt");
    let runs = || {
        let written = std::fs::read_to_string(&ran).unwrap_or_default();
        written.matches("ran").count()
    };
    wait_for("the command to run", || (runs() == 1).then_some(()));
    let kept = live_there(&far)[0]["session"].clone();
    Client::of(&far).type_in(&kept, "exit");
    wait_for("the pane to show the end", || {
        (!is_live(&one.near, &created["session"])).then_some(())
    });
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(surfaces_there(&far).len(), 1);
    one.cut();
    close_the_only_surface(&far);
    one.connect_again();
    wait_for("the command to run again in the same pane", || {
        (runs() == 2 && is_live(&one.near, &created["session"])).then_some(())
    });
    assert_eq!(live_there(&far).len(), 1);
}

fn slow_to_answer(address: String, wait: Duration) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let shown = listener.local_addr().unwrap().to_string();
    let named = shown.clone();
    std::thread::spawn(move || {
        for near in listener.incoming().flatten() {
            let names = (named.clone(), address.clone());
            std::thread::spawn(move || {
                std::thread::sleep(wait);
                let far = TcpStream::connect(&names.1).unwrap();
                relay(near, far, names, None, None);
            });
        }
    });
    shown
}

fn says(one: &mut Local, created: &Value, word: &str) {
    let typed = format!("echo {word}-{word}");
    one.client.type_until_taken(&created["session"], &typed);
    wait_for("the terminal to answer", || {
        let asked = json!({"session": created["session"]});
        let read = one.client.call("surface.read", asked)["text"].clone();
        let mut lines = read.as_str().unwrap().lines();
        lines
            .any(|line| line.trim() == &typed["echo ".len()..])
            .then_some(())
    });
}

fn leads_to(one: &mut Local, address: &str) {
    let edited = json!({"id": one.host, "endpoints": [format!("ws://{address}")]});
    one.client.call("hosts.patch", edited);
}

#[test]
fn a_first_address_that_returns_before_the_new_one_answers_leaves_no_pane_between_the_two() {
    let (far, next) = (Machine::listening(), Machine::listening());
    let mut one = Local::beside(&far.address());
    let created = one.create("terminal.shell");
    says(&mut one, &created, "before");
    let slow = slow_to_answer(next.address(), Duration::from_secs(3));
    leads_to(&mut one, &slow);
    one.cut();
    one.connect_again();

    let beside = wait_for("a pane is created beside the first", || {
        let asked = json!({"variant": "terminal.shell", "host": one.host});
        let answer = one.client.try_call("surface.create", asked);
        answer
            .get("error")
            .is_none()
            .then(|| answer["payload"].clone())
    });
    says(&mut one, &created, "after");
    says(&mut one, &beside, "beside");
    assert_eq!(live_there(&next).len(), 2);
}

#[test]
fn a_new_address_is_asked_for_what_the_first_one_was_too_old_for() {
    let (far, next) = (Machine::listening(), Machine::listening());
    let mut one = Local::beside(&far.address());
    let older = paneflow_api::history::TERMINAL_FILES_REVISION - 1;
    let (address, _, open) = relayed_while(far.address(), Some(older), Arc::clone(&one.offline));
    one.open = open;
    leads_to(&mut one, &address);
    let created = one.create("terminal.shell");
    let listed = json!({"session": created["session"]});
    let refused = one.client.try_call("terminal.list_dir", listed.clone());
    assert!(refused.to_string().contains("older Paneflow"), "{refused}");

    leads_to(&mut one, &next.address());
    one.cut();
    wait_for("the pane has the files of its new address", || {
        let answer = one.client.try_call("terminal.list_dir", listed.clone());
        answer.get("error").is_none().then_some(())
    });
    assert_eq!(live_there(&next).len(), 1);
}

#[test]
fn panes_closed_while_their_server_moves_close_nothing_of_others_at_its_new_address() {
    let (far, next) = (start_counter_server(), start_counter_server());
    let mut one = Local::beside(&far.address());
    let mut theirs = Client::of(&next);
    theirs.open_workspace(next.home.path());
    let variants = ["terminal.shell", "opaque.counter"].repeat(3);
    for variant in &variants {
        theirs.call("surface.create", json!({"variant": variant}));
    }
    let before = running_there(&next);
    let created: Vec<_> = variants.iter().map(|variant| one.create(variant)).collect();
    leads_to(&mut one, &next.address());
    one.cut();
    for pane in &created {
        one.close(pane);
    }
    let last = create_once_the_link_is_back(&mut one, "terminal.shell");
    says(&mut one, &last, "last");
    let after = running_there(&next);
    assert!(before.iter().all(|row| after.contains(row)), "{after:?}");
}

#[test]
fn a_creation_is_refused_at_once_while_panes_wait_for_a_new_address_to_answer() {
    let (far, next) = (Machine::listening(), Machine::listening());
    let mut one = Local::beside(&far.address());
    let created = one.create("terminal.shell");
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    leads_to(&mut one, &silent.local_addr().unwrap().to_string());
    one.cut();
    let dialed = silent.accept().unwrap();
    assert_eq!(refusal_of(&mut one, "terminal.shell"), LINK_IS_DOWN);
    wait_until(&mut one, &created, Some("remote_connection_lost"));

    leads_to(&mut one, &next.address());
    drop((dialed, silent));
    wait_until(&mut one, &created, None);
    says(&mut one, &created, "after");
    let beside = create_once_the_link_is_back(&mut one, "terminal.shell");
    says(&mut one, &beside, "beside");
    assert_eq!(live_there(&next).len(), 2);
}

fn silent_once_known(address: String, times: &Arc<AtomicUsize>) -> (String, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let shown = listener.local_addr().unwrap().to_string();
    let (named, times) = (shown.clone(), Arc::clone(times));
    let is_silent = Arc::new(AtomicBool::new(true));
    let holds = Arc::clone(&is_silent);
    std::thread::spawn(move || {
        for mut near in listener.incoming().flatten() {
            let mut far = TcpStream::connect(&address).unwrap();
            let (back, to_near) = (far.try_clone().unwrap(), near.try_clone().unwrap());
            std::thread::spawn(move || copy(back, to_near, None));
            let (named, address) = (named.clone(), address.clone());
            let (times, holds) = (Arc::clone(&times), Arc::clone(&holds));
            std::thread::spawn(move || {
                name_the_far_address(&mut near, &mut far, (&named, &address));
                let mut buffer = [0_u8; 16 * 1024];
                while let Ok(read @ 1..) = near.read(&mut buffer) {
                    while holds.load(Ordering::Acquire) && times.load(Ordering::Acquire) > 0 {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if far.write_all(&buffer[..read]).is_err() {
                        break;
                    }
                }
                let _ = far.shutdown(Shutdown::Both);
            });
        }
    });
    (shown, is_silent)
}

fn closes_on_its_own_machine_once_its_address_leads_to_another(variant: &str) {
    let (far, next) = (start_counter_server(), start_counter_server());
    let mut one = Local::beside(&far.address());
    let created = one.create(variant);
    let times = Arc::new(AtomicUsize::new(0));
    let (another, is_another) = answering_as_another(next.address(), &times);
    is_another.store(true, Ordering::Release);
    let (address, is_silent) = silent_once_known(another, &times);
    let own = one.client.call("hosts.list", json!({}))["hosts"][0]["host_id"].clone();
    assert!(own.is_string());
    leads_to(&mut one, &address);
    one.cut();
    wait_for("the pane to be looked for on the other machine", || {
        let listed = one.client.call("hosts.list", json!({}));
        let answers = &listed["hosts"][0]["host_id"];
        (answers.is_string() && *answers != own).then_some(())
    });
    one.close(&created);
    is_silent.store(false, Ordering::Release);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(running_there(&far).len(), 1);

    leads_to(&mut one, &far.address());
    wait_for("the closing to reach its own machine", || {
        let waiting = one.records("remote-terminals") + one.records("remote-surfaces");
        let left = running_there(&far).len() + running_there(&next).len();
        (waiting + left == 0).then_some(())
    });
}

#[test]
fn a_pane_closed_while_another_machine_creates_its_terminal_still_closes_on_its_own() {
    let (far, next) = (Machine::listening(), Machine::listening());
    let mut one = Local::beside(&far.address());
    let created = one.create("terminal.shell");
    let (another, is_another) = answering_as_another(next.address(), &Arc::default());
    is_another.store(true, Ordering::Release);
    let (address, hold) = holding_creations(another);
    hold.creations.store(true, Ordering::Release);
    leads_to(&mut one, &address);
    one.cut();
    wait_for("the new shell on the other machine", || {
        (live_there(&next).len() == 1).then_some(())
    });
    hold.refusals.store(true, Ordering::Release);
    let cleared = json!({"session": created["session"]});
    one.client.call("session.clear_history", cleared);
    wait_for("the last request before the closing to wait", || {
        (hold.held_refusals.load(Ordering::Acquire) > 0).then_some(())
    });
    one.close(&created);
    one.saves_the_closing_of(&created, "remote-terminals");
    hold.creations.store(false, Ordering::Release);
    wait_for("the end of the new shell", || {
        live_there(&next).is_empty().then_some(())
    });
    hold.refusals.store(false, Ordering::Release);
    wait_for("the end of its workspace", || {
        (far_workspaces(&next) == 0).then_some(())
    });
    assert_eq!(live_there(&far).len(), 1);

    leads_to(&mut one, &far.address());
    one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    wait_for("the closing to reach its own machine", || {
        (live_there(&far).is_empty() && one.records("remote-terminals") == 0).then_some(())
    });
}

#[test]
fn a_terminal_closed_once_its_address_leads_to_another_machine_closes_on_its_own() {
    closes_on_its_own_machine_once_its_address_leads_to_another("terminal.shell");
}

#[test]
fn a_surface_closed_once_its_address_leads_to_another_machine_closes_on_its_own() {
    closes_on_its_own_machine_once_its_address_leads_to_another("opaque.counter");
}
