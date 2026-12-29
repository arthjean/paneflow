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

fn cut(offline: &AtomicBool, open: &Cut) {
    let mut active = open.lock().unwrap();
    offline.store(true, Ordering::Release);
    for connection in active.drain(..) {
        let _ = connection.shutdown(Shutdown::Both);
    }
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
        std::fs::read_dir(folder).map_or(0, |entries| entries.flatten().count())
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

#[test]
fn a_program_that_ends_there_during_a_cut_keeps_its_pane_when_asked_to() {
    let (near, far) = (Machine::start(&[]), Machine::listening());
    let offline = Arc::new(AtomicBool::new(false));
    let (address, _, open) = relayed_while(far.address(), None, Arc::clone(&offline));
    let mut client = Client::of(&near);
    let host = client.save_host("lab", &format!("ws://{address}"));
    client.open_workspace(near.home.path());
    let options = json!({"exit": {"on_completion": false}});
    let created = client.call(
        "surface.create",
        json!({"variant": "terminal.shell", "host": host, "options": options}),
    );
    let kept = live_there(&far)[0]["session"].clone();
    cut(&offline, &open);
    Client::of(&far).type_in(&kept, "exit");
    wait_for("the program to end there", || {
        live_there(&far).is_empty().then_some(())
    });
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
}

#[test]
fn a_surface_without_a_session_lost_there_is_created_again_after_a_local_restart() {
    for loss in [Loss::ClosedThere, Loss::MachineReplaced] {
        let (mut near, far) = (Machine::start(&[]), start_counter_server());
        let mut client = Client::of(&near);
        let host = client.save_host("lab", &format!("ws://{}", far.address()));
        let (workspace, _) = client.open_workspace(near.home.path());
        let created = client.call(
            "surface.create",
            json!({"variant": "opaque.counter", "host": host}),
        );
        let surface = &created["surface_id"];
        let count = json!({"surface_id": surface, "method": "increment"});
        assert_eq!(client.call("surface.call", count.clone()), 1);
        assert_eq!(client.call("surface.call", count.clone()), 2);
        match loss {
            Loss::MachineReplaced => {
                saw_another_machine(&near, "remote-surfaces", &surface.to_string());
            }
            _ => close_the_only_surface(&far),
        }
        let mut client = restarted_to_restore(&mut near, client, workspace);
        wait_for("the surface to be created again", || {
            let shown = client.call("surface.describe", json!({"surface_id": surface}));
            (shown["surface"]["live"] == true).then_some(())
        });
        assert_eq!(client.call("surface.call", count.clone()), 1);
        let mut client = restarted_to_restore(&mut near, client, workspace);
        wait_for("the new surface to be found again", || {
            let shown = client.call("surface.describe", json!({"surface_id": surface}));
            (shown["surface"]["live"] == true).then_some(())
        });
        assert_eq!(client.call("surface.call", count), 2);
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
    wait_for("the lost surface to be refused", || {
        let answer = one.increment(&ours[0]);
        let message = answer["error"]["message"].as_str();
        assert!(message.is_some(), "{answer}");
        message?.contains("no longer has").then_some(())
    });
    one.close(&ours[1]);
    wait_for("the closure to be settled", || {
        (one.records("remote-surfaces") == 1).then_some(())
    });
    for created in &theirs {
        assert_eq!(other.increment(created)["payload"], 2);
    }

    one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    wait_for("the surface to be created again", || {
        let asked = json!({"surface_id": ours[0]["surface_id"]});
        let shown = one.client.call("surface.describe", asked);
        (shown["surface"]["live"] == true).then_some(())
    });
    assert_eq!(one.increment(&ours[0])["payload"], 1);
    assert_eq!(far_workspaces(&far), 2);
    one.close(&ours[0]);
    wait_for("the surface and its workspace to close there", || {
        (far_workspaces(&far) == 1).then_some(())
    });
    for created in &theirs {
        assert_eq!(other.increment(created)["payload"], 3);
    }
}

#[test]
fn a_pane_ends_when_its_server_leaves_the_list_during_a_cut() {
    let far = Machine::listening();
    let mut one = Local::beside(&far.address());
    let created = one.create("terminal.shell");
    one.cut();
    wait_for("the pane to wait for its server", || {
        let asked = json!({"surface_id": created["surface_id"]});
        let shown = one.client.call("surface.describe", asked);
        (shown["surface"]["availability"]["reason"] == "remote_connection_lost").then_some(())
    });
    assert!(is_live(&one.near, &created["session"]));
    one.client.call("hosts.remove", json!({"id": one.host}));
    wait_for("the pane to end", || {
        (!is_live(&one.near, &created["session"])).then_some(())
    });
}

#[test]
fn a_command_that_ends_there_during_a_local_restart_in_a_kept_pane_does_not_run_again() {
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
    one.cut();
    Client::of(&far).type_in(&kept, "exit");
    wait_for("the program to end there", || {
        live_there(&far).is_empty().then_some(())
    });
    one.client = restarted_to_restore(&mut one.near, one.client, one.workspace);
    one.connect_again();
    let shown = wait_for("the pane to say what became of its program", || {
        let asked = json!({"surface_id": created["surface_id"]});
        let shown = one.client.call("surface.describe", asked)["surface"].clone();
        let message = shown["availability"]["message"]
            .as_str()
            .unwrap_or_default();
        let is_told = message.contains("Restart it to try once more");
        (is_told || !live_there(&far).is_empty()).then_some(shown)
    });
    assert!(live_there(&far).is_empty(), "{shown}");
    assert_eq!(runs(), 1);
    let message = shown["availability"]["message"].as_str().unwrap();
    assert!(message.contains("its program ended on lab"), "{message}");

    one.close(&created);
    wait_for("the kept terminal to close there with its pane", || {
        (far_workspaces(&far) == 0).then_some(())
    });
    stopped(&mut far);
}
