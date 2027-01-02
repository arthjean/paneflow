use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};
use serde_json::json;

use super::{Rig, attach, call, pump};
use crate::PaneFlowApp;
use crate::app::layout_bridge::sync::THIS_COMPUTER;
use crate::test_server::{Network, TestServer, pair_through, pairing_address};

fn labels(app: &PaneFlowApp) -> Vec<String> {
    app.remote_hosts
        .iter()
        .map(|item| item.host.label.clone())
        .collect()
}

fn click(rig: &mut Rig, name: &'static str) {
    rig.act(|_, window, _| window.refresh());
    let at = rig
        .cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is not painted"))
        .center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked_with_frame();
}

fn open_menu(rig: &mut Rig, id: &str) {
    let name = if id == THIS_COMPUTER {
        "this-computer"
    } else {
        Box::leak(format!("remote-host-{id}").into_boxed_str())
    };
    rig.act(|_, window, _| window.refresh());
    let position = rig
        .cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is not painted"))
        .center();
    let button = MouseButton::Right;
    rig.cx.simulate_event(MouseDownEvent {
        button,
        position,
        click_count: 1,
        ..Default::default()
    });
    rig.cx.simulate_event(MouseUpEvent {
        button,
        position,
        click_count: 1,
        ..Default::default()
    });
    rig.cx.run_until_parked_with_frame();
}

fn type_in_the_editor(rig: &mut Rig, address: Option<&str>, name: Option<&str>) {
    rig.act(|app, _, cx| {
        let (address_input, name_input) = app.host_dialogs.editor_fields().expect("the editor");
        for (input, text) in [(address_input, address), (name_input, name)] {
            if let Some(text) = text {
                input.update(cx, |input, cx| input.set_value(text.to_owned(), cx));
            }
        }
    });
}

fn typed_name(rig: &mut Rig) -> String {
    rig.act(|app, _, cx| {
        let (_, name) = app.host_dialogs.editor_fields().expect("the editor");
        name.read(cx).value()
    })
}

fn error_is(rig: &mut Rig, message: &str) {
    pump(rig, message, |app| {
        app.host_dialogs.editor_error() == Some(message)
    });
}

#[gpui::test]
fn pin_a_remote_host_is_added_edited_moved_and_removed_from_the_window(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(
        pin_a_remote_host_is_added_edited_moved_and_removed_from_the_window,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let _server = TestServer::start(&home);
    let saved = |home: &std::path::Path| call(home, "hosts.list", json!({}))["hosts"].clone();
    for (id, label) in [("host:lab", "Lab"), ("host:studio", "Studio")] {
        let host = json!({"id": id, "label": label, "endpoints": [format!("ws://127.0.0.1:{}", id.len())]});
        call(&home, "hosts.put", json!({"host": host}));
    }
    call(
        &home,
        "workspace.create",
        json!({"name": "alpha", "cwd": home}),
    );
    attach(&mut rig);
    rig.cx
        .simulate_resize(gpui::size(gpui::px(1600.), gpui::px(900.)));
    rig.act(|app, _, cx| {
        if !app.primary_sidebar_visible() {
            app.toggle_primary_sidebar(cx);
        }
    });
    pump(&mut rig, "the saved hosts in the sidebar", |app| {
        labels(app) == ["Lab", "Studio"]
    });

    open_menu(&mut rig, "host:lab");
    click(&mut rig, "host-menu-down");
    assert_eq!(rig.act(|app, _, _| labels(app)), ["Studio", "Lab"]);

    open_menu(&mut rig, "host:lab");
    click(&mut rig, "host-menu-edit");
    type_in_the_editor(&mut rig, None, Some("studio"));
    click(&mut rig, "host-editor-save");
    error_is(&mut rig, "Another host is already named Studio.");
    type_in_the_editor(&mut rig, Some("ws://127.0.0.1:11"), Some("Bench"));
    click(&mut rig, "host-editor-save");
    error_is(&mut rig, "That remote host is already saved.");
    type_in_the_editor(&mut rig, Some("not an address"), None);
    click(&mut rig, "host-editor-save");
    error_is(&mut rig, "The address can't contain spaces.");
    type_in_the_editor(&mut rig, Some("bench.local:7297"), None);
    click(&mut rig, "host-editor-icon");
    click(&mut rig, "host-editor-icon-macmini");
    click(&mut rig, "host-editor-save");
    pump(&mut rig, "the edited host in the sidebar", |app| {
        app.host_dialogs.is_closed() && labels(app) == ["Studio", "Bench"]
    });
    let hosts = saved(&home);
    let bench = &hosts[0];
    assert_eq!(bench["id"], "host:lab", "{hosts}");
    assert_eq!(bench["endpoints"], json!(["ws://bench.local:7297"]));
    assert_eq!(bench["icon"], "macmini");

    call(
        &home,
        "hosts.patch",
        json!({"id": "host:studio", "label": "Workshop"}),
    );
    pump(
        &mut rig,
        "another client's change keeping the order",
        |app| labels(app) == ["Workshop", "Bench"],
    );
    assert_eq!(
        crate::window_state::host_order(),
        [THIS_COMPUTER, "host:studio", "host:lab"]
    );

    let top = |rig: &mut Rig, name: &'static str| {
        rig.act(|_, window, _| window.refresh());
        rig.cx.debug_bounds(name).expect(name).top()
    };
    let (local, studio) = ("this-computer", "remote-host-host:studio");
    assert!(top(&mut rig, local) < top(&mut rig, studio));
    open_menu(&mut rig, THIS_COMPUTER);
    assert!(is_painted(&mut rig, "host-menu-new-session"));
    assert!(!is_painted(&mut rig, "host-menu-edit"));
    click(&mut rig, "host-menu-down");
    assert!(top(&mut rig, studio) < top(&mut rig, local));
    assert!(top(&mut rig, local) < top(&mut rig, "remote-host-host:lab"));
    assert_eq!(
        crate::window_state::host_order(),
        ["host:studio", THIS_COMPUTER, "host:lab"]
    );

    open_menu(&mut rig, "host:studio");
    click(&mut rig, "host-menu-remove");
    assert_eq!(saved(&home).as_array().unwrap().len(), 2);
    click(&mut rig, "host-removal-confirm");
    pump(&mut rig, "the removed host leaving the sidebar", |app| {
        app.host_dialogs.is_closed() && labels(app) == ["Bench"]
    });

    rig.act(|app, window, cx| {
        app.open_add_remote_host(window, cx);
        app.command_palette_filter("two words", cx);
        app.command_palette_choose("two words", window, cx);
        assert!(app.command_palette_is_open());
        app.command_palette_filter("127.0.0.1:1", cx);
        app.command_palette_choose("127.0.0.1:1", window, cx);
        assert!(!app.command_palette_is_open());
    });
    pump(&mut rig, "the new host being dialed", |app| {
        app.remote_hosts
            .iter()
            .any(|item| item.host.label == "127.0.0.1" && item.error.is_some())
    });
    assert_eq!(saved(&home)[0]["endpoints"], json!(["ws://127.0.0.1:1"]));

    rig.act(|app, _, cx| app.add_remote_host("ws://127.0.0.1:2".into(), cx));
    pump(
        &mut rig,
        "a second host at the same name taking its address",
        |app| labels(app).contains(&"ws-127.0.0.1:2".to_owned()),
    );
}

fn far_titles(server: &TestServer) -> Vec<String> {
    let list = crate::test_server::call(
        &server.endpoint,
        "workspace.list",
        json!({}),
        super::PATIENCE,
    );
    list["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["title"].as_str().unwrap().to_owned())
        .collect()
}

fn is_live(app: &PaneFlowApp) -> bool {
    app.remote_hosts.iter().any(|item| item.is_live())
}

type SavedMachine = (
    TestServer,
    TestServer,
    Network,
    paneflow_host::pairing::Entry,
    tempfile::TempDir,
);

fn a_saved_machine(rig: &mut Rig, home: &std::path::Path) -> SavedMachine {
    a_machine_saved_then(rig, home, |_| {})
}

fn a_machine_saved_then(
    rig: &mut Rig,
    home: &std::path::Path,
    before_the_window: impl FnOnce(&Network),
) -> SavedMachine {
    let far_home = tempfile::tempdir().unwrap();
    let address = pairing_address();
    let config = |listen: Vec<String>| {
        json!({
            "default_shell": if cfg!(windows) { "cmd.exe" } else { "/bin/sh" },
            "shell_integration": false,
            "server": {"pairing": {"listen": listen}},
        })
        .to_string()
    };
    let far_config = paneflow_home::config_path_in(far_home.path());
    std::fs::write(far_config, config(vec![address.to_string()])).unwrap();
    std::fs::write(paneflow_home::config_path_in(home), config(vec![])).unwrap();
    let far = TestServer::start(far_home.path());
    let near = TestServer::start(home);
    let network = Network::to(address);
    let (entry, _) = pair_through(&network, &far, home);
    let own = crate::control_link::link(&near.endpoint).unwrap();
    entry.register(&own, "Studio").unwrap();
    call(
        home,
        "workspace.create",
        json!({"name": "alpha", "cwd": home}),
    );
    before_the_window(&network);
    attach(rig);
    rig.cx
        .simulate_resize(gpui::size(gpui::px(1600.), gpui::px(900.)));
    rig.act(|app, _, cx| {
        if !app.primary_sidebar_visible() {
            app.toggle_primary_sidebar(cx);
        }
    });
    (far, near, network, entry, far_home)
}

#[gpui::test]
fn pin_a_saved_host_connects_by_itself_until_it_is_disconnected(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(
        pin_a_saved_host_connects_by_itself_until_it_is_disconnected,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let (far, near, network, entry, _far_home) = a_saved_machine(&mut rig, &home);
    let own = crate::control_link::link(&near.endpoint).unwrap();
    let id = network.saved_as_a_host(&entry).id;
    pump(&mut rig, "the saved host connecting by itself", is_live);

    let before = far_titles(&far).len();
    open_menu(&mut rig, &id);
    click(&mut rig, "host-menu-new-session");
    pump(&mut rig, "the new session of the host being shown", |app| {
        app.remote_hosts
            .title()
            .is_some_and(|title| title.contains("Session 1"))
    });
    assert_eq!(far_titles(&far).len(), before + 1);
    let near_list = call(&home, "workspace.list", json!({}));
    assert_eq!(near_list["workspaces"].as_array().unwrap().len(), 1);

    open_menu(&mut rig, &id);
    click(&mut rig, "host-menu-toggle");
    assert_eq!(crate::window_state::disconnected_hosts(), [id.as_str()]);
    let dials = network.dials();
    call(&home, "hosts.patch", json!({"id": id, "label": "Workshop"}));
    pump(&mut rig, "the renamed host", |app| {
        labels(app) == ["Workshop"]
    });
    assert!(!rig.act(|app, _, _| app.remote_hosts.host(&id).unwrap().is_dialed()));
    assert_eq!(network.dials(), dials, "a disconnected host is not dialed");

    open_menu(&mut rig, &id);
    click(&mut rig, "host-menu-toggle");
    assert!(crate::window_state::disconnected_hosts().is_empty());
    pump(&mut rig, "the host connecting again", is_live);

    let moved = network.another_way();
    let moved_to = moved.saved_as_a_host(&entry).endpoints[0].clone();
    network.cut();
    open_menu(&mut rig, &id);
    click(&mut rig, "host-menu-edit");
    let typed = moved_to.trim_start_matches("wss://").to_owned();
    type_in_the_editor(&mut rig, Some(&typed), None);
    click(&mut rig, "host-editor-save");
    pump(&mut rig, "the paired host at its new address", |app| {
        app.host_dialogs.is_closed() && is_live(app)
    });
    assert!(moved.dials() > 0);
    let unpinned = json!({"id": id, "endpoints": ["ws://127.0.0.1:9"]});
    let refused = own.call("hosts.patch", unpinned, super::PATIENCE);
    assert!(refused.is_err(), "a pairing goes through TLS only");
    let saved = call(&home, "hosts.list", json!({}))["hosts"][0].clone();
    assert_eq!(saved["endpoints"], json!([moved_to]));
    assert_eq!(saved["id"], json!(id));

    open_menu(&mut rig, &id);
    click(&mut rig, "host-menu-edit");
    type_in_the_editor(&mut rig, Some("ws://127.0.0.1:9"), None);
    click(&mut rig, "host-editor-save");
    pump(&mut rig, "the host reached without its pairing", |app| {
        app.host_dialogs.is_closed()
            && app
                .remote_hosts
                .iter()
                .any(|item| item.host.endpoints == ["ws://127.0.0.1:9"])
    });
    let hosts = call(&home, "hosts.list", json!({}))["hosts"].clone();
    assert_eq!(hosts.as_array().unwrap().len(), 1, "{hosts}");
    assert_eq!(hosts[0]["label"], "Workshop");
    rig.act(|app, _, _| app.session_exit_pending = true);
}

#[gpui::test]
fn pin_a_host_that_fails_shows_a_warning_that_retries(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(pin_a_host_that_fails_shows_a_warning_that_retries) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let (_far, _near, network, entry, _far_home) =
        a_machine_saved_then(&mut rig, &home, Network::cut);
    let id = network.saved_as_a_host(&entry).id;
    let label = call(&home, "hosts.list", json!({}))["hosts"][0]["label"].clone();
    let failure = |app: &PaneFlowApp| app.remote_hosts.host(&id).and_then(|item| item.failure());
    pump(&mut rig, "the failure of the host", |app| {
        failure(app).is_some_and(|said| {
            said.starts_with(&format!(
                "Could not connect to {} (reason: ",
                label.as_str().unwrap()
            ))
        })
    });
    rig.act(|app, _, _| {
        let wake = app.app_wake.clone();
        app.remote_hosts.sleep_before_the_next_try(&id, wake);
        assert!(!crate::window_state::host_is_collapsed(&id));
    });
    network.restore();
    let mark: &'static str = Box::leak(format!("machine-mark-{id}").into_boxed_str());
    click(&mut rig, mark);
    pump(&mut rig, "the host after a click on its warning", |app| {
        is_live(app) && failure(app).is_none()
    });
    assert!(
        !crate::window_state::host_is_collapsed(&id),
        "the click on the warning does not fold the host"
    );
    rig.act(|app, _, _| app.session_exit_pending = true);
}

#[gpui::test]
fn pin_the_ssh_agent_socket_is_kept_in_the_settings(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(pin_the_ssh_agent_socket_is_kept_in_the_settings) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    rig.cx
        .simulate_resize(gpui::size(gpui::px(1600.), gpui::px(1800.)));
    rig.act(|app, window, cx| {
        app.open_settings_at(crate::SettingsSection::Devices, window, cx);
        app.type_the_agent_socket(" /run/agent ", cx);
    });
    click(&mut rig, "ssh-agent-socket-save");
    let until = std::time::Instant::now() + super::PATIENCE;
    let kept = || paneflow_config::loader::load_config().ssh.agent_socket;
    while kept().as_deref() != Some("/run/agent") {
        assert!(std::time::Instant::now() < until, "kept: {:?}", kept());
        rig.cx.run_until_parked_with_frame();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[gpui::test]
fn pin_a_host_folds_and_the_last_one_shown_is_reopened(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(pin_a_host_folds_and_the_last_one_shown_is_reopened) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    let (far, _near, network, entry, _far_home) = a_saved_machine(&mut rig, &home);
    let id = network.saved_as_a_host(&entry).id;
    let create = |name: &str| {
        let params = json!({"name": name, "cwd": home});
        let far =
            crate::test_server::call(&far.endpoint, "workspace.create", params, super::PATIENCE);
        far["workspace_id"].as_u64().unwrap()
    };
    let (first, second) = (create("first"), create("second"));
    pump(&mut rig, "both sessions of the host", |app| {
        app.remote_hosts
            .iter()
            .any(|item| item.is_live() && item.rows().len() >= 2)
    });
    let header: &'static str = Box::leak(format!("remote-host-{id}").into_boxed_str());
    let arrow: &'static str = Box::leak(format!("remote-host-{id}-arrow").into_boxed_str());
    let row: &'static str = Box::leak(format!("remote-{id}-{second}").into_boxed_str());

    wait_until_painted(&mut rig, row, true);
    click(&mut rig, arrow);
    wait_until_painted(&mut rig, row, false);
    assert!(is_painted(&mut rig, header));
    click(&mut rig, header);
    wait_until_painted(&mut rig, row, true);

    let folders = |rig: &mut Rig| rig.act(|app, _, cx| app.sidebar_rows_for_test(cx));
    let shown = folders(&mut rig);
    assert!(shown > 0);
    let (painted, workspace) = rig.act(|app, _, _| {
        let children = (0..6).map(|child| app.sidebar_scroll.bounds_for_item(child));
        (children.collect::<Vec<_>>(), app.workspaces[0].id)
    });
    let child = rig.act(|app, _, _| app.sidebar_child_of_row(0));
    let heading: &'static str = Box::leak(format!("ws-new-tab-{workspace}").into_boxed_str());
    let inside = rig.cx.debug_bounds(heading).expect(heading).center();
    assert!(
        painted[child].is_some_and(|row| row.contains(&inside)),
        "row {child} of {painted:?} does not hold {inside:?}"
    );
    click(&mut rig, "this-computer-arrow");
    assert_eq!(folders(&mut rig), 0);
    rig.act(|app, window, cx| app.select_workspace(0, window, cx));
    assert_eq!(folders(&mut rig), shown, "showing {workspace} unfolds it");

    click(&mut rig, header);
    wait_until_painted(&mut rig, row, false);
    rig.act(|app, _, _| app.remote_hosts.select(&id, second));
    wait_until_painted(&mut rig, row, true);
    let last = |workspace| {
        Some(crate::window_state::LastHost {
            host: id.clone(),
            workspace,
        })
    };
    assert_eq!(crate::window_state::last_host(), last(second));

    let start_again = |rig: &mut Rig, label: &str| {
        rig.act(|app, _, _| {
            crate::window_state::start_again_from_what_was_kept();
            app.remote_hosts = Default::default();
        });
        call(&home, "hosts.patch", json!({"id": id, "label": label}));
    };
    start_again(&mut rig, "Again");
    pump(&mut rig, "the last session of the last host", |app| {
        app.remote_hosts.selected(&id, second)
    });

    rig.act(|app, _, _| app.remote_hosts.select(&id, first));
    crate::window_state::record_disconnected_host(&id, true);
    start_again(&mut rig, "Away");
    pump(&mut rig, "the disconnected host", |app| {
        labels(app) == ["Away"]
    });
    assert!(!rig.act(|app, _, _| app.remote_hosts.host(&id).unwrap().is_dialed()));
    rig.act(|app, _, _| {
        assert_eq!(app.remote_hosts.title(), None);
        app.session_exit_pending = true;
    });
}

#[gpui::test]
fn pin_the_name_of_a_host_follows_its_address_until_it_is_typed(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(
        pin_the_name_of_a_host_follows_its_address_until_it_is_typed,
    ) {
        return;
    }
    let mut rig = Rig::mount_rendered(cx);
    let host = |label: &str| paneflow_api::methods::hosts::Host {
        id: "host:lab".into(),
        label: label.into(),
        endpoints: vec!["ws://lab:80".into()],
        ..Default::default()
    };
    for (label, followed) in [("lab", "studio"), ("My lab", "My lab")] {
        rig.act(|app, window, cx| {
            app.remote_hosts.adopt(host(label));
            app.open_host_editor("host:lab", window, cx);
        });
        type_in_the_editor(&mut rig, Some("ssh://studio.local"), None);
        assert_eq!(typed_name(&mut rig), followed);
        rig.cx.simulate_keystrokes("escape");
        assert!(rig.act(|app, _, _| app.host_dialogs.is_closed()));
    }
}

fn is_painted(rig: &mut Rig, name: &'static str) -> bool {
    rig.act(|_, window, _| window.refresh());
    rig.cx.debug_bounds(name).is_some()
}

fn wait_until_painted(rig: &mut Rig, name: &'static str, painted: bool) {
    let deadline = std::time::Instant::now() + super::PATIENCE;
    while is_painted(rig, name) != painted {
        assert!(
            std::time::Instant::now() < deadline,
            "{name} painted: expected {painted}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[gpui::test]
fn pin_the_pairing_link_comes_back_after_a_device_is_rejected(cx: &mut TestAppContext) {
    if super::super::ran_in_its_own_home(pin_the_pairing_link_comes_back_after_a_device_is_rejected)
    {
        return;
    }
    let home = paneflow_home::paneflow_home().expect("the isolated home");
    std::fs::write(
        paneflow_home::config_path_in(&home),
        r#"{"server":{"pairing":{"listen":["127.0.0.1:0"]}}}"#,
    )
    .expect("the config");
    let mut rig = Rig::mount_rendered(cx);
    let _server = TestServer::start(&home);
    rig.cx
        .simulate_resize(gpui::size(gpui::px(1600.), gpui::px(1800.)));
    rig.act(|app, window, cx| {
        app.open_settings_at(crate::SettingsSection::Devices, window, cx);
        app.open_devices(cx);
    });
    let can_pair = std::time::Instant::now() + super::PATIENCE;
    while !is_painted(&mut rig, "copy-pairing") {
        assert!(std::time::Instant::now() < can_pair, "no link was created");
        click(&mut rig, "open-pairing");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    click(&mut rig, "copy-pairing");
    let link = rig
        .cx
        .update(|_, cx| cx.read_clipboard(gpui::ClipboardKind::Standard))
        .and_then(|item| item.text())
        .expect("the copied link");

    let device = paneflow_host::pairing::ask(&link, "Laptop").expect("the request");
    wait_until_painted(&mut rig, "copy-pairing", false);
    call(
        &home,
        "server.pairing.reject",
        json!({"device_id": device.request.device_id}),
    );
    wait_until_painted(&mut rig, "copy-pairing", true);
}
