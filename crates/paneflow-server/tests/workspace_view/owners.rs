use super::*;

struct Shared {
    server: Server,
    setup: Link,
    workspace: u64,
    surfaces: Vec<u64>,
    sessions: Vec<String>,
    _home: tempfile::TempDir,
}

impl Shared {
    fn with_terminals(count: usize) -> Self {
        let home = configured_home();
        let server = start_server(home.path());
        let (setup, _) = open_link(&server, "cli");
        let workspace = create_workspace(&setup, "shared", None);
        bound_session(&setup, workspace);
        for _ in 1..count {
            let beside = first_surface(&view(&setup, workspace));
            call(
                &setup,
                "surface.create",
                json!({"variant": "terminal", "surface_id": beside}),
            );
        }
        let listed = call(
            &setup,
            "workspace.list_surfaces",
            json!({"workspace_id": workspace}),
        );
        let mut terminals: Vec<(u64, String)> = listed["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["surface_id"].as_u64().unwrap(),
                    row["session"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        terminals.sort();
        assert_eq!(terminals.len(), count, "{listed}");
        let (surfaces, sessions) = terminals.into_iter().unzip();
        Self {
            server,
            setup,
            workspace,
            surfaces,
            sessions,
            _home: home,
        }
    }

    fn client(&self) -> (Link, Receiver<LinkEvent>) {
        let (link, received) = open_link(&self.server, "app");
        let own_view = json!({"workspace_id": self.workspace});
        call(&link, "workspace.attach", own_view);
        (link, received)
    }

    fn owners(&self) -> Vec<Option<String>> {
        let view = view(&self.setup, self.workspace);
        self.surfaces
            .iter()
            .map(|surface| {
                let shown = view["tabs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|tab| tab["panes"].as_array().unwrap())
                    .map(|pane| &pane["surface"])
                    .find(|shown| shown["surface_id"] == *surface)
                    .unwrap();
                shown["owner"].as_str().map(str::to_string)
            })
            .collect()
    }

    fn wait_for_owner(&self, at: usize, owner: Option<&str>) {
        let deadline = Instant::now() + PATIENCE;
        while self.owners()[at].as_deref() != owner {
            assert!(Instant::now() < deadline, "{:?}", self.owners());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn some(&self, picked: &[usize]) -> Value {
        let ids: Vec<u64> = picked.iter().map(|at| self.surfaces[*at]).collect();
        json!({"workspace_id": self.workspace, "surface_ids": ids})
    }

    fn all(&self) -> Value {
        json!({"workspace_id": self.workspace})
    }
}

fn requesting(mut params: Value) -> Value {
    params["mode"] = json!("request");
    params
}

fn answered(answer: &Value) -> Vec<(u64, Option<String>)> {
    answer["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["surface_id"].as_u64().unwrap(),
                row["owner"].as_str().map(str::to_string),
            )
        })
        .collect()
}

#[test]
fn one_request_takes_or_gives_back_one_several_or_all_terminals() {
    let shared = Shared::with_terminals(3);
    let (a, a_events) = shared.client();
    let (b, _b_events) = shared.client();
    let a_id = Some(a.client_id());
    let b_id = Some(b.client_id());

    let before = revision(&shared.setup, shared.workspace);
    let taken = call(&a, "surface.own", shared.some(&[2, 0, 2]));
    assert_eq!(
        answered(&taken),
        [
            (shared.surfaces[2], a_id.clone()),
            (shared.surfaces[0], a_id.clone())
        ]
    );
    assert_eq!(taken["surfaces"][0]["session"], shared.sessions[2]);
    assert_eq!(shared.owners(), [a_id.clone(), None, a_id.clone()]);
    let named = revision(&shared.setup, shared.workspace);
    assert!(named > before, "an owner change raises the revision");
    let changed = next_event(&a_events, |kind, payload| {
        kind == "workspace_view_changed" && payload["data"]["revision"].as_u64() >= Some(named)
    });
    assert_eq!(changed["workspace_id"], shared.workspace);

    let unknown = json!({"workspace_id": shared.workspace,
        "surface_ids": [shared.surfaces[1], 987_654_321]});
    for method in ["surface.own", "surface.disown"] {
        assert_eq!(refusal(&a, method, unknown.clone()).code, "not_found");
    }
    let mut sized = shared.all();
    sized["preferred_size"] = json!({"cols": 90, "rows": 30});
    assert_eq!(refusal(&b, "surface.own", sized).code, "bad_request");
    let mut odd = shared.all();
    odd["mode"] = json!("grab");
    assert_eq!(refusal(&b, "surface.own", odd).code, "bad_request");
    assert_eq!(shared.owners(), [a_id.clone(), None, a_id.clone()]);
    assert_eq!(revision(&shared.setup, shared.workspace), named);

    let taken = call(&b, "surface.own", shared.all());
    let ids: Vec<u64> = answered(&taken).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, shared.surfaces);
    assert_eq!(shared.owners(), vec![b_id.clone(); 3]);

    let one = json!({"workspace_id": shared.workspace, "surface_id": shared.surfaces[1]});
    let given = call(&b, "surface.disown", one);
    assert_eq!(answered(&given), [(shared.surfaces[1], None)]);
    assert_eq!(shared.owners(), [b_id.clone(), None, b_id.clone()]);
    let handed = json!({"workspace_id": shared.workspace, "surface_id": shared.surfaces[0]});
    call(&b, "surface.disown", handed);
    assert_eq!(shared.owners(), [a_id, None, b_id]);
    call(&a, "surface.disown", shared.all());
    call(&b, "surface.disown", shared.all());
    assert_eq!(shared.owners(), [None, None, None]);
    a.close();
    b.close();
}

#[test]
fn a_given_back_terminal_goes_to_the_client_that_waits_for_it() {
    let shared = Shared::with_terminals(1);
    let (owner, _) = shared.client();
    let (waiting, events) = shared.client();
    let (other, _) = shared.client();
    let waiting_id = waiting.client_id();

    call(&owner, "surface.own", shared.all());
    let asked = call(&waiting, "surface.own", requesting(shared.all()));
    assert_eq!(asked["owner"], owner.client_id());

    let named = revision(&shared.setup, shared.workspace);
    let untouched = call(&other, "surface.disown", shared.all());
    assert_eq!(untouched["owner"], owner.client_id(), "{untouched}");
    assert_eq!(revision(&shared.setup, shared.workspace), named);

    let given = call(&owner, "surface.disown", shared.all());
    assert_eq!(given["owner"], waiting_id, "{given}");
    let told = next_event(&events, |kind, payload| {
        kind == "surface_owner_changed" && payload["owner"] == waiting_id
    });
    assert_eq!(told["reason"], "disown", "{told}");
    assert_eq!(told["previous_owner"], owner.client_id(), "{told}");
    assert_eq!(shared.owners(), [Some(waiting_id.clone())]);

    call(&owner, "surface.own", requesting(shared.all()));
    let cancelled = call(&owner, "surface.disown", shared.all());
    assert_eq!(cancelled["owner"], waiting_id, "{cancelled}");
    let given = call(&waiting, "surface.disown", shared.all());
    assert!(given["owner"].is_null(), "{given}");
    assert_eq!(shared.owners(), [None]);
    let taken = call(&other, "surface.own", requesting(shared.all()));
    assert_eq!(taken["owner"], other.client_id(), "{taken}");
    for link in [owner, waiting, other] {
        link.close();
    }
}

#[test]
fn clients_that_take_give_back_and_request_together_leave_one_owner_everyone_reads() {
    let shared = Shared::with_terminals(3);
    let clients: Vec<_> = (0..4).map(|_| shared.client()).collect();
    std::thread::scope(|scope| {
        for (at, (link, _)) in clients.iter().enumerate() {
            let shared = &shared;
            scope.spawn(move || {
                for round in 0..15 {
                    let picked = if (round + at) % 2 == 0 {
                        shared.all()
                    } else {
                        shared.some(&[(round + at) % 3])
                    };
                    match (round * 3 + at) % 3 {
                        0 => call(link, "surface.own", picked),
                        1 => call(link, "surface.own", requesting(picked)),
                        _ => call(link, "surface.disown", picked),
                    };
                }
            });
        }
    });
    for (link, _) in &clients {
        call(link, "surface.own", requesting(shared.all()));
    }
    let owners = shared.owners();
    assert!(owners.iter().all(Option::is_some), "{owners:?}");
    let sees = call(&clients[0].0, "surface.own", requesting(shared.all()));
    let answered: Vec<_> = answered(&sees)
        .into_iter()
        .map(|(_, owner)| owner)
        .collect();
    assert_eq!(answered, owners);
    for (link, _) in &clients {
        call(link, "surface.disown", shared.all());
    }
    assert_eq!(shared.owners(), [None, None, None]);
}

#[test]
fn a_terminal_changes_hands_when_its_owner_leaves_or_is_cut_off() {
    let shared = Shared::with_terminals(1);
    let (gone, _) = shared.client();
    let (next, _) = shared.client();
    call(&gone, "surface.own", shared.all());
    call(&next, "surface.own", requesting(shared.all()));
    gone.close();
    shared.wait_for_owner(0, Some(&next.client_id()));
    let named = revision(&shared.setup, shared.workspace);

    let Opened::Welcome(mut cut) = Control::open(
        shared.server.endpoint().as_path(),
        &paneflow_wire::client::hello(paneflow_api::history::API_REVISION, 1, None),
        PATIENCE,
    )
    .unwrap() else {
        panic!("no welcome")
    };
    for (method, params) in [
        ("workspace.attach", shared.all()),
        ("surface.own", shared.all()),
    ] {
        let answer = cut.call(method, params).unwrap();
        assert!(answer["error"].is_null(), "{answer}");
    }
    assert_eq!(shared.owners(), [Some(cut.client_id().to_string())]);
    cut.into_socket().drop_without_close();
    shared.wait_for_owner(0, Some(&next.client_id()));
    assert!(revision(&shared.setup, shared.workspace) > named);
    next.close();
    shared.wait_for_owner(0, None);
}

#[test]
fn the_client_that_creates_a_terminal_owns_it() {
    let shared = Shared::with_terminals(1);
    let (link, received) = shared.client();
    let created = call(
        &link,
        "surface.create",
        json!({"variant": "terminal", "detached": true, "workspace_id": shared.workspace}),
    );
    let told = next_event(&received, |kind, _| kind == "surface_owner_changed");
    assert_eq!(told["session"], created["session"], "{told}");
    assert_eq!(told["surface_id"], created["surface_id"], "{told}");
    assert_eq!(told["owner"], link.client_id(), "{told}");
    assert_eq!(told["reason"], "create", "{told}");
    assert!(told["previous_owner"].is_null(), "{told}");
    let owner_of = |surface: &Value| {
        let listed = call(&shared.setup, "workspace.list_surfaces", shared.all());
        listed["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["surface_id"] == *surface)
            .unwrap()["owner"]
            .clone()
    };
    assert_eq!(owner_of(&created["surface_id"]), link.client_id());
    let placed = json!({"surface_id": created["surface_id"]});
    call(&link, "surface.place", placed);
    assert_eq!(owner_of(&created["surface_id"]), link.client_id());

    let unattached = call(
        &shared.setup,
        "surface.create",
        json!({"variant": "terminal", "surface_id": shared.surfaces[0]}),
    );
    assert!(owner_of(&unattached["surface_id"]).is_null());
    link.close();
}

#[test]
fn a_paired_device_owns_a_terminal_until_it_leaves() {
    use paneflow_host::pairing::Device;
    let home = configured_home();
    let device_home = tempfile::tempdir().unwrap();
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let shell = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    std::fs::write(
        home.path().join("paneflow.json"),
        json!({"default_shell": shell, "shell_integration": false,
            "server": {"pairing": {"listen": [addr.to_string()]}}})
        .to_string(),
    )
    .unwrap();
    let server = start_server(home.path());
    let (local, _) = open_link(&server, "app");
    let workspace = create_workspace(&local, "remote", None);
    let session = bound_session(&local, workspace);
    let opened = call(&local, "server.pairing.open", json!({"name": "Studio"}));
    let device = Device::generate().unwrap();
    let pending = device
        .begin(opened["link"].as_str().unwrap(), "Laptop")
        .unwrap();
    call(
        &local,
        "server.pairing.confirm",
        json!({"device_id": pending.request.device_id}),
    );
    let entry = pending.wait(device_home.path()).unwrap();
    let Opened::Welcome(mut remote) = Control::open(
        entry.endpoint().unwrap(),
        &paneflow_wire::client::hello(paneflow_api::history::API_REVISION, 1, None),
        PATIENCE,
    )
    .unwrap() else {
        panic!("expected a paired client")
    };
    let id = remote.client_id().to_string();
    let whole = json!({"workspace_id": workspace});
    let shown_owner = || view(&local, workspace)["tabs"][0]["panes"][0]["surface"]["owner"].clone();
    for (method, params) in [
        ("workspace.attach", whole.clone()),
        ("surface.own", whole.clone()),
    ] {
        let answer = remote.call(method, params).unwrap();
        assert!(answer["error"].is_null(), "{answer}");
    }
    assert_eq!(shown_owner(), id);
    let resize = json!({"session": session, "cols": 97, "rows": 28});
    let sized = remote.call("terminal.resize", resize).unwrap();
    assert_eq!(sized["payload"]["cols"], 97, "{sized}");
    let given = remote.call("surface.disown", whole.clone()).unwrap();
    assert!(given["payload"]["owner"].is_null(), "{given}");
    assert!(shown_owner().is_null());
    remote.call("surface.own", whole).unwrap();
    drop(remote);
    let deadline = Instant::now() + PATIENCE;
    while !shown_owner().is_null() {
        assert!(Instant::now() < deadline, "{}", shown_owner());
        std::thread::sleep(Duration::from_millis(50));
    }
    local.close();
}

fn apply(link: &Link, op: Value) {
    call(link, "layout.apply", json!({"ops": [op]}));
}

struct Moving {
    shared: Shared,
    owner: (Link, Receiver<LinkEvent>),
    waiting: (Link, Receiver<LinkEvent>),
    elsewhere: u64,
}

impl Moving {
    fn start(waits: bool) -> Self {
        let shared = Shared::with_terminals(2);
        let elsewhere = create_workspace(&shared.setup, "elsewhere", None);
        bound_session(&shared.setup, elsewhere);
        let owner = shared.client();
        let waiting = shared.client();
        call(
            &waiting.0,
            "workspace.attach",
            json!({"workspace_id": elsewhere}),
        );
        call(&owner.0, "surface.own", shared.some(&[0]));
        if waits {
            call(&waiting.0, "surface.own", requesting(shared.some(&[0])));
        }
        Self {
            shared,
            owner,
            waiting,
            elsewhere,
        }
    }

    fn listed_owner(&self, workspace: u64) -> Option<String> {
        let listed = call(
            &self.shared.setup,
            "workspace.list_surfaces",
            json!({"workspace_id": workspace}),
        );
        let row = listed["surfaces"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["surface_id"] == self.shared.surfaces[0])
            .unwrap_or_else(|| panic!("not in {workspace}: {listed}"));
        row["owner"].as_str().map(str::to_string)
    }

    fn told(&self, received: &Receiver<LinkEvent>, now: Option<&str>) -> Value {
        let session = &self.shared.sessions[0];
        let previous = self.owner.0.client_id();
        next_event(received, |kind, told| {
            kind == "surface_owner_changed"
                && told["session"] == *session
                && told["previous_owner"] == previous
                && told["owner"].as_str() == now
        })
    }

    fn slot(&self) -> (u64, u64) {
        let view = view(&self.shared.setup, self.shared.workspace);
        let tab = &view["tabs"][0];
        let pane = tab["panes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|pane| pane["surface"]["surface_id"] == self.shared.surfaces[0])
            .unwrap();
        (
            tab["tab_id"].as_u64().unwrap(),
            pane["pane_id"].as_u64().unwrap(),
        )
    }

    fn move_elsewhere(&self, how: &str) {
        let (setup, elsewhere) = (&self.shared.setup, self.elsewhere);
        let surface = self.shared.surfaces[0];
        let (tab, pane) = self.slot();
        match how {
            "move_tab" => apply(
                setup,
                json!({"op": "move_tab", "tab": tab, "workspace": elsewhere}),
            ),
            "move_pane" => {
                let target = first_pane(&view(setup, elsewhere));
                apply(
                    setup,
                    json!({"op": "move_pane", "pane": pane, "target": target,
                        "direction": "vertical", "edge": "after"}),
                );
            }
            "place" => {
                call(setup, "surface.detach", json!({"surface_id": surface}));
                let owner = self.listed_owner(self.shared.workspace);
                assert_eq!(owner, Some(self.owner.0.client_id()), "still followed");
                call(
                    setup,
                    "surface.place",
                    json!({"surface_id": surface, "workspace_id": elsewhere}),
                );
            }
            other => panic!("{other}"),
        }
    }
}

#[test]
fn an_owner_that_does_not_follow_the_new_workspace_loses_the_terminal_as_it_moves() {
    for how in ["move_tab", "move_pane", "place"] {
        for waits in [false, true] {
            let moving = Moving::start(waits);
            let next = waits.then(|| moving.waiting.0.client_id());
            moving.move_elsewhere(how);
            let listed = moving.listed_owner(moving.elsewhere);
            assert_eq!(listed, next, "{how}, waits {waits}");
            let told = moving.told(&moving.owner.1, next.as_deref());
            assert_eq!(told["reason"], "detach", "{how}: {told}");
            assert_eq!(told["workspace_id"], moving.elsewhere, "{how}: {told}");
            let seen = view(&moving.shared.setup, moving.elsewhere);
            let text = seen.to_string();
            assert!(!text.contains(&moving.owner.0.client_id()), "{how}: {seen}");
            next_event(&moving.waiting.1, |kind, payload| {
                kind == "workspace_view_changed"
                    && payload["workspace_id"] == moving.elsewhere
                    && payload["data"]["revision"] == seen["revision"]
            });
            moving.owner.0.close();
            moving.waiting.0.close();
        }
    }
}

#[test]
fn a_closed_terminal_leaves_its_owner_and_comes_back_without_one() {
    for closes_tab in [false, true] {
        let moving = Moving::start(false);
        let (tab, pane) = moving.slot();
        let setup = &moving.shared.setup;
        if closes_tab {
            open_another_tab(setup, moving.shared.workspace);
            apply(
                setup,
                json!({"op": "close_tab", "tab": tab, "undoable_for_secs": 60}),
            );
        } else {
            apply(
                setup,
                json!({"op": "close_pane", "pane": pane, "undoable_for_secs": 60}),
            );
        }
        let told = moving.told(&moving.owner.1, None);
        assert!(told["workspace_id"].is_null(), "{told}");
        apply(setup, json!({"op": "undo_close"}));
        assert_eq!(moving.listed_owner(moving.shared.workspace), None);
        let seen = view(setup, moving.shared.workspace);
        let old = moving.owner.0.client_id();
        assert!(!seen.to_string().contains(&old), "{seen}");
        moving.owner.0.close();
        moving.waiting.0.close();
    }
}

fn open_another_tab(link: &Link, workspace: u64) {
    call(
        link,
        "surface.create",
        json!({"variant": "terminal", "detached": true, "workspace_id": workspace}),
    );
    let listed = call(
        link,
        "workspace.list_surfaces",
        json!({"workspace_id": workspace}),
    );
    let aside = listed["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["placement"] == "detached")
        .unwrap();
    call(
        link,
        "surface.place",
        json!({"surface_id": aside["surface_id"]}),
    );
}
