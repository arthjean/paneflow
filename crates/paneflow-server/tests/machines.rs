#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::Duration;

use paneflow_api::history::MACHINES_REVISION;
use paneflow_api::methods::hosts::DECLARED_MAX;
use paneflow_wire::client::{Control, Opened};
use serde_json::{Value, json};

use crate::public_api::{Server, start_server_with};

fn connect(server: &Server, revision: u32) -> Box<Control> {
    match Control::open(
        &server.endpoint(),
        &paneflow_wire::client::hello(revision, 1, None),
        Duration::from_secs(10),
    )
    .expect("the server answers")
    {
        Opened::Welcome(control) => control,
        _ => panic!("the server refused the control connection"),
    }
}

fn declare(home: &Path, source: &str) {
    std::fs::write(paneflow_home::init_lua_path_in(home), source).unwrap();
}

fn call(control: &mut Control, method: &str, params: Value) -> Value {
    let response = control.call(method, params).unwrap();
    assert!(response.get("error").is_none(), "{method}: {response}");
    response["payload"].clone()
}

fn reload(control: &mut Control) -> Value {
    call(control, "config.reload", json!({}))
}

fn list(control: &mut Control) -> Value {
    call(control, "hosts.list", json!({}))
}

fn labels(list: &Value) -> Vec<&str> {
    list["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|host| host["label"].as_str().unwrap())
        .collect()
}

fn assert_date(value: &Value) {
    let date = value.as_str().unwrap_or_default();
    assert!(date.len() == 20 && date.ends_with('Z'), "{value}");
}

fn files_holding(folder: &Path, secret: &str) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_holding(&path, secret));
        } else if std::fs::read(&path).is_ok_and(|bytes| {
            bytes
                .windows(secret.len())
                .any(|at| at == secret.as_bytes())
        }) {
            found.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    found
}

#[test]
fn a_saved_and_a_declared_server_keep_their_details_after_a_restart() {
    let home = tempfile::tempdir().unwrap();
    declare(
        home.path(),
        "paneflow.host{ label = 'lab', icon = 'flask', endpoint = 'lab:8080' }",
    );
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    reload(&mut control);
    let put = |control: &mut Control, host: Value| {
        call(control, "hosts.put", json!({"host": host}))["host"].clone()
    };
    let studio = put(
        &mut control,
        json!({"label": "Studio", "endpoints": ["studio"], "icon": "server", "added_from": "laptop",
            "updated_at": "1999-01-01T00:00:00Z", "source": "init.lua:99"}),
    );
    assert_eq!(studio["endpoints"], json!(["ws://studio:80"]));
    assert_eq!(studio["icon"], "server");
    assert_eq!(studio["added_from"], "laptop");
    assert_date(&studio["updated_at"]);
    assert_ne!(studio["updated_at"], "1999-01-01T00:00:00Z");
    assert!(studio.get("source").is_none(), "{studio}");
    let attic = put(
        &mut control,
        json!({"label": "attic", "endpoints": ["ssh://attic"]}),
    );
    assert_eq!(attic["added_from"], "paneflow-wire-test");
    let before = list(&mut control);
    assert_eq!(labels(&before), ["attic", "lab", "Studio"]);
    let lab = &before["hosts"][1];
    assert_eq!(lab["icon"], "flask");
    assert_eq!(lab["endpoints"], json!(["ws://lab:8080"]));
    assert_eq!(lab["source"], "init.lua:1");
    assert_date(&lab["updated_at"]);
    assert!(before.get("diagnostics").is_none(), "{before}");
    drop((control, server));

    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    assert_eq!(list(&mut control), before);
    reload(&mut control);
    assert_eq!(list(&mut control), before);
    drop((control, server));

    declare(home.path(), "this is not Lua");
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    assert_eq!(reload(&mut control)["ok"], false);
    assert_eq!(list(&mut control), before);
}

#[test]
fn an_invalid_declaration_is_diagnosed_with_its_line_and_hides_no_other_server() {
    let home = tempfile::tempdir().unwrap();
    declare(
        home.path(),
        "paneflow.host{ label = 'first', endpoint = 'ssh://first' }\n\
         paneflow.host{ label = 'broken', endpoint = 'ssh://dev:hunter2@broken' }\n\
         paneflow.host{ label = 'last', endpoint = 'ssh://last' }",
    );
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    let status = reload(&mut control);
    let listed = list(&mut control);
    assert_eq!(labels(&listed), ["first", "last"]);
    let problems = listed["diagnostics"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{listed}");
    assert_eq!(problems[0]["file"], "init.lua");
    assert_eq!(problems[0]["line"], 2);
    assert_eq!(problems[0]["severity"], "warning");
    assert!(
        problems[0]["message"]
            .as_str()
            .unwrap()
            .contains("endpoint is not an address"),
        "{listed}"
    );
    assert_eq!(status["problems"], listed["diagnostics"]);
    drop((control, server));
    assert_eq!(files_holding(home.path(), "hunter2"), ["init.lua"]);
}

#[test]
fn a_list_saved_before_the_details_opens_and_older_clients_read_what_they_knew() {
    let home = tempfile::tempdir().unwrap();
    let old = json!({"hosts": [
        {"id": "host:b", "label": "zoo", "endpoints": ["ssh://dev@zoo:22"]},
        {"id": "host:a", "label": "Ark", "endpoints": ["ws://[::1]:8000", "wss://ark"]},
    ], "hash": "3f1c0e9a-2b7d-4c3e-8f5a-1b2c3d4e5f60"});
    std::fs::write(
        paneflow_home::hosts_path_in(home.path()),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();
    declare(
        home.path(),
        "paneflow.host{ label = 'lab', icon = 'flask', endpoint = 'ssh://lab' }\n\
         paneflow.host{ label = 'none' }",
    );
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    let mut older = connect(&server, MACHINES_REVISION - 1);
    reload(&mut control);
    let listed = list(&mut control);
    assert_eq!(labels(&listed), ["Ark", "lab", "zoo"]);
    assert_eq!(listed["hosts"][0], old["hosts"][1]);
    assert_eq!(listed["hosts"][2], old["hosts"][0]);
    let known = list(&mut older);
    let lab = json!({"id": listed["hosts"][1]["id"], "label": "lab", "endpoints": ["ssh://lab"]});
    assert_eq!(
        known,
        json!({"hosts": [old["hosts"][0], old["hosts"][1], lab], "hash": listed["hash"]})
    );
    let dressed = json!({"id": "host:b", "label": "zoo", "endpoints": ["ssh://zoo"], "icon": "tree", "added_from": "laptop"});
    call(&mut control, "hosts.put", json!({"host": dressed}));
    let renamed = json!({"id": "host:b", "label": "park", "endpoints": ["ssh://zoo"]});
    let answer = call(&mut older, "hosts.put", json!({"host": renamed}));
    assert_eq!(answer["host"], renamed);
    let kept = list(&mut control)["hosts"][2].clone();
    assert_eq!(kept["label"], "park");
    assert_eq!(kept["icon"], "tree");
    assert_eq!(kept["added_from"], "laptop");
}

#[test]
fn a_saved_server_wins_over_a_declared_one_until_it_leaves() {
    let home = tempfile::tempdir().unwrap();
    declare(
        home.path(),
        "paneflow.host{ id = 'lab', label = 'lab', endpoint = 'ssh://lab' }",
    );
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    let mut observer = connect(&server, MACHINES_REVISION);
    reload(&mut control);
    let declared = list(&mut control);
    let conflict = control
        .call(
            "hosts.put",
            json!({"host": {"label": "LAB", "endpoints": ["ssh://other"]}}),
        )
        .unwrap();
    assert_eq!(conflict["error"]["code"], "conflict", "{conflict}");
    let message = conflict["error"]["message"].as_str().unwrap();
    assert!(message.contains("init.lua:1"), "{message}");

    let same = json!({"host": {"id": "lab", "label": "lab", "endpoints": ["ssh://lab"]}});
    call(&mut control, "hosts.put", same.clone());
    assert_eq!(list(&mut control), declared);

    let edited = json!({"host": {"id": "lab", "label": "lab", "endpoints": ["ssh://moved"]}});
    call(&mut control, "hosts.put", edited);
    let replaced = list(&mut control);
    assert_eq!(replaced["hosts"][0]["endpoints"], json!(["ssh://moved"]));
    assert!(replaced["hosts"][0].get("source").is_none(), "{replaced}");
    assert_eq!(replaced["diagnostics"][0]["line"], 1);

    let removed = call(&mut control, "hosts.remove", json!({"id": "lab"}));
    assert_eq!(removed["removed"], true);
    reload(&mut control);
    let hidden = list(&mut control);
    assert_eq!(hidden["hosts"], json!([]));
    assert!(
        hidden["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("hosts.remove removed it"),
        "{hidden}"
    );
    call(&mut control, "hosts.put", same);
    assert_eq!(list(&mut control), declared);
    let own = json!({"host": {"id": "own", "label": "Lab", "endpoints": ["ssh://own"]}});
    call(&mut control, "hosts.remove", json!({"id": "lab"}));
    call(&mut control, "hosts.put", own);

    declare(
        home.path(),
        "paneflow.host{ label = 'lab', endpoint = 'ssh://third' }\n\
         paneflow.host{ label = 'new', endpoint = 'ssh://new' }",
    );
    reload(&mut control);
    let shared = list(&mut control);
    assert_eq!(labels(&shared), ["Lab", "new"]);
    assert_eq!(shared["diagnostics"][0]["line"], 1);
    assert!(
        shared["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("same label"),
        "{shared}"
    );
    std::fs::remove_file(paneflow_home::init_lua_path_in(home.path())).unwrap();
    reload(&mut control);
    let last = list(&mut control);
    assert_eq!(labels(&last), ["Lab"]);
    loop {
        let event = observer.event().expect("the last change is announced");
        if event["payload"]["type"] == "hosts_changed"
            && event["payload"]["payload"]["hash"] == last["hash"]
        {
            break;
        }
    }
}

#[test]
fn a_removed_declaration_comes_back_when_it_is_saved_as_declared_or_edited_or_written_again() {
    let home = tempfile::tempdir().unwrap();
    let declared = "paneflow.host{ label = 'pipe', endpoint = 'npipe://lab' }\n\
                    paneflow.host{ label = 'socket', endpoint = 'unix:///run/lab.sock' }\n\
                    paneflow.host{ label = 'studio', icon = 'server', endpoint = 'studio' }";
    declare(home.path(), declared);
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    reload(&mut control);
    let before = list(&mut control);
    assert_eq!(labels(&before), ["pipe", "socket", "studio"]);
    let remove_all = |control: &mut Control| {
        for host in before["hosts"].as_array().unwrap() {
            let removed = call(control, "hosts.remove", json!({"id": host["id"]}));
            assert_eq!(removed["removed"], true);
        }
        let hidden = list(control);
        assert_eq!(hidden["hosts"], json!([]), "{hidden}");
        hidden
    };

    let hidden = remove_all(&mut control);
    for (index, problem) in hidden["diagnostics"].as_array().unwrap().iter().enumerate() {
        assert_eq!(problem["line"], index + 1);
        let message = problem["message"].as_str().unwrap();
        assert!(message.contains("same label and addresses"), "{message}");
    }
    reload(&mut control);
    assert_eq!(
        list(&mut control),
        hidden,
        "a reload alone restores nothing"
    );
    let other = json!({"label": "socket", "endpoints": ["unix:///run/other.sock"]});
    let refused = control.call("hosts.put", json!({"host": other})).unwrap();
    assert_eq!(refused["error"]["data"]["field"], "host.endpoints");
    for (label, address) in [
        ("pipe", "npipe://lab"),
        ("socket", "unix:///run/lab.sock"),
        ("studio", "studio"),
    ] {
        call(
            &mut control,
            "hosts.put",
            json!({"host": {"label": label, "endpoints": [address]}}),
        );
    }
    assert_eq!(list(&mut control), before);

    remove_all(&mut control);
    declare(
        home.path(),
        &declared.replace("label = 'pipe',", "label = 'pipe', icon = 'plug',"),
    );
    reload(&mut control);
    assert_eq!(labels(&list(&mut control)), ["pipe"]);

    declare(home.path(), "");
    reload(&mut control);
    declare(home.path(), declared);
    reload(&mut control);
    assert_eq!(labels(&list(&mut control)), ["pipe", "socket", "studio"]);

    remove_all(&mut control);
    std::fs::remove_file(paneflow_home::init_lua_path_in(home.path())).unwrap();
    drop((control, server));
    drop(start_server_with(home.path(), &[]));
    declare(home.path(), declared);
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    reload(&mut control);
    assert_eq!(labels(&list(&mut control)), ["pipe", "socket", "studio"]);
}

#[test]
fn declarations_that_are_too_long_or_too_many_are_left_out_and_every_other_server_is_listed() {
    let home = tempfile::tempdir().unwrap();
    let mut source = format!(
        "paneflow.host{{ label = 'kept', endpoint = 'ssh://kept' }}\n\
         paneflow.host{{ label = 'long', endpoint = 'ssh://{}' }}\n",
        "a".repeat(1_100_000)
    );
    for index in 0..8_000 {
        source.push_str(&format!(
            "paneflow.host{{ label = 'm{index:04}', endpoint = 'ssh://m{index}' }}\n"
        ));
    }
    declare(home.path(), &source);
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    call(
        &mut control,
        "hosts.put",
        json!({"host": {"label": "saved", "endpoints": ["ssh://saved"]}}),
    );
    assert_eq!(reload(&mut control)["ok"], true);
    let listed = list(&mut control);
    let shown = labels(&listed);
    assert_eq!(shown.len(), DECLARED_MAX + 1);
    for label in ["kept", "saved", "m0000"] {
        assert!(shown.contains(&label), "{label}");
    }
    let problems = listed["diagnostics"].as_array().unwrap();
    assert_eq!(problems[0]["line"], 2);
    assert!(problems[0]["message"].as_str().unwrap().contains("512"));
    assert_eq!(problems[1]["line"], DECLARED_MAX + 2);
    let last = problems.last().unwrap();
    assert_eq!(last["line"], 8_002);
    assert!(
        last["message"]
            .as_str()
            .unwrap()
            .contains("more declarations are left out"),
        "{last}"
    );
}

#[test]
fn a_full_saved_list_stays_readable_beside_the_declared_servers() {
    let home = tempfile::tempdir().unwrap();
    let saved: Vec<Value> = (0..4_000)
        .map(|index| {
            json!({"id": format!("host:{index:04}"), "label": format!("s{index:04}"),
                "endpoints": [format!("ssh://{}", "s".repeat(200))]})
        })
        .collect();
    let bytes = serde_json::to_vec(&json!({"hosts": saved, "hash": "old"})).unwrap();
    assert!(bytes.len() > 1_000_000 && bytes.len() < 1_040_000);
    std::fs::write(paneflow_home::hosts_path_in(home.path()), bytes).unwrap();
    let source: String = (0..DECLARED_MAX)
        .map(|index| {
            format!(
                "paneflow.host{{ label = 'd{index}', endpoint = 'ssh://{}' }}\n",
                "d".repeat(400)
            )
        })
        .collect();
    declare(home.path(), &source);
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    reload(&mut control);
    let listed = list(&mut control);
    let shown = labels(&listed);
    assert!(shown.contains(&"s0000") && shown.contains(&"s3999"));
    let removed = call(&mut control, "hosts.remove", json!({"id": "host:0000"}));
    assert_eq!(removed["removed"], true);
}

#[test]
fn control_characters_are_refused_in_a_label_and_escaped_in_an_older_list() {
    let home = tempfile::tempdir().unwrap();
    let old = json!({"hosts": [
        {"id": "host:a", "label": "lab\u{1b}[2J", "endpoints": ["ssh://lab"]},
    ], "hash": "old"});
    std::fs::write(
        paneflow_home::hosts_path_in(home.path()),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();
    declare(
        home.path(),
        "paneflow.host{ label = 'good', endpoint = 'ssh://good' }\n\
         paneflow.host{ label = 'bad\\27[2J', endpoint = 'ssh://bad' }",
    );
    let server = start_server_with(home.path(), &[]);
    let mut control = connect(&server, MACHINES_REVISION);
    reload(&mut control);
    let listed = list(&mut control);
    assert_eq!(labels(&listed), ["good", r"lab\u{1b}[2J"]);
    assert_eq!(listed["diagnostics"][0]["line"], 2);
    for host in [
        json!({"label": "bad\u{1b}[2J", "endpoints": ["ssh://bad"]}),
        json!({"label": "bad\u{9b}2J", "endpoints": ["ssh://bad"]}),
    ] {
        let refused = control.call("hosts.put", json!({"host": host})).unwrap();
        assert_eq!(refused["error"]["data"]["field"], "host.label", "{refused}");
    }
    let moved = json!({"id": "host:a", "label": r"lab\u{1b}[2J", "endpoints": ["ssh://moved"]});
    let answer = call(&mut control, "hosts.put", json!({"host": moved}));
    assert_eq!(answer["host"]["endpoints"], json!(["ssh://moved"]));
}
