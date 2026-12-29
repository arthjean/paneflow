#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::Duration;

use crate::support::Client as HostControl;
use paneflow_api::Owner;
use paneflow_wire::client::{Received, Upgraded};
use serde_json::json;
const WAIT: Duration = Duration::from_secs(5);
#[test]
fn a_connection_that_skips_the_hello_is_refused_and_closed() {
    let home = tempfile::tempdir().unwrap();
    let worker = support::open(home.path()).expect("the worker takes the home");
    let endpoint = paneflow_home::host_endpoint_path(home.path());

    let mut wire = match paneflow_wire::client::upgrade(
        &*endpoint,
        paneflow_wire::CONTROL_PATH,
        paneflow_wire::CONTROL_SUBPROTOCOL,
        WAIT,
    )
    .unwrap()
    {
        Upgraded::Open(socket) => socket,
        Upgraded::Refused(_) => panic!("the server refused the upgrade"),
    };
    wire.send_json(
        &json!({"type":"request","id":"1","method":"worker.status","payload":{}}),
        WAIT,
    )
    .unwrap();
    assert!(matches!(
        wire.receive(WAIT, true),
        Received::Closed(Some((1002, _)))
    ));
    worker.stop();
}

#[test]
fn system_describe_on_the_worker_lists_exactly_the_worker_methods() {
    let home = tempfile::tempdir().unwrap();
    let worker = support::open(home.path()).expect("the worker takes the home");
    let endpoint = paneflow_home::host_endpoint_path(home.path());
    let mut control = HostControl::connect(&endpoint, "worker-registry-test").expect("connects");

    let lane = support::LaneClient::historical(&worker);
    let described = lane
        .request("system.describe", json!({}))
        .expect("the worker describes its methods");
    let mut listed: Vec<String> = described["methods"]
        .as_array()
        .expect("methods")
        .iter()
        .map(|method| {
            assert_eq!(method["owner"], "worker", "{method}");
            assert_eq!(method["callable"], true, "{method}");
            assert!(method["params"].is_object() && method["result"].is_object());
            method["name"].as_str().unwrap().to_owned()
        })
        .collect();
    let catalog = paneflow_api::catalog().unwrap();
    let mut expected: Vec<String> = catalog
        .owned_by(Owner::Worker)
        .map(|descriptor| descriptor.name().to_owned())
        .collect();
    listed.sort();
    expected.sort();
    assert_eq!(listed, expected);
    let described = control.request("system.describe", json!({})).unwrap();
    let mut public: Vec<_> = described["methods"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["owner"] == "worker")
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    public.sort();
    assert_eq!(public, expected);
    assert!(expected.contains(&"events.follow".to_owned()));

    let window_method = lane
        .request("system.describe", json!({"method": "surface.read"}))
        .expect("any declared method is described");
    assert_eq!(window_method["callable"], false);
    worker.stop();
}

#[test]
fn a_mistyped_parameter_and_an_unknown_method_are_refused_with_their_codes() {
    let home = tempfile::tempdir().unwrap();
    let worker = support::open(home.path()).expect("the worker takes the home");
    let endpoint = paneflow_home::host_endpoint_path(home.path());

    let mut control = HostControl::connect(&endpoint, "worker-registry-test").unwrap();
    assert_eq!(
        control.request("worker.status", json!({})).unwrap()["pid"],
        std::process::id()
    );
    let mistyped = control
        .call("agent.activity_log", json!({"limit":"ten"}), WAIT)
        .unwrap_err();
    assert_eq!(mistyped["code"], "bad_request");
    assert!(
        mistyped["message"].as_str().unwrap().contains("limit"),
        "{mistyped}"
    );
    let unknown = control
        .call("worker.teleport", json!({}), WAIT)
        .unwrap_err();
    assert_eq!(unknown["code"], "method_not_found", "{unknown}");
    assert!(
        unknown["message"]
            .as_str()
            .unwrap()
            .contains("worker.teleport"),
        "{unknown}"
    );
    let lane = support::LaneClient::historical(&worker);
    let unknown = lane.call("worker.teleport", json!({})).unwrap_err();
    assert_eq!(
        unknown["code"],
        paneflow_serve::protocol::ERR_METHOD_NOT_FOUND
    );
    assert_eq!(
        unknown["message"],
        "method not handled by the worker: worker.teleport"
    );
    for method in ["layout.lease_ids", "layout.adopt"] {
        let refused = control.call(method, json!({}), WAIT).unwrap_err();
        assert_eq!(refused["code"], "method_not_found", "{refused}");
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .contains("placeholder ids")
        );
    }
    assert_eq!(
        control.request("worker.status", json!({})).unwrap()["pid"],
        std::process::id()
    );
    worker.stop();
}

#[test]
fn only_a_verified_app_connection_is_the_window() {
    let home = tempfile::tempdir().unwrap();
    let core_endpoint = paneflow_home::host_endpoint_path(home.path());
    let core = paneflow_host::SessionHost::open(
        home.path(),
        &core_endpoint,
        paneflow_host::HostTimings::default(),
    )
    .expect("a host opens");
    let core_server =
        paneflow_host::ServerHandle::spawn(std::sync::Arc::clone(&core), core_endpoint)
            .expect("the host serves");
    let worker = support::install(&core, Default::default()).expect("the worker takes the home");
    let endpoint = paneflow_home::host_endpoint_path(home.path());

    let mut other = HostControl::connect(&endpoint, "worker-identity-test").expect("connects");
    other
        .request("layout.attach", json!({"client": "dashboard"}))
        .expect("attaches");
    assert_eq!(
        other.request("system.whoami", json!({})).unwrap()["principal"],
        "external"
    );

    let mut window = HostControl::connect(&endpoint, "worker-identity-test").expect("connects");
    assert_eq!(
        window.request("system.whoami", json!({})).unwrap()["principal"],
        "external"
    );
    window
        .request("layout.attach", json!({"client":"window"}))
        .unwrap();
    assert_eq!(
        window.request("system.whoami", json!({})).unwrap()["principal"],
        "external"
    );
    drop(window);
    let mut window = HostControl::window(&endpoint, "worker-identity-test").unwrap();
    window
        .request("layout.attach", json!({"client": "window"}))
        .expect("attaches");
    assert_eq!(
        window.request("system.whoami", json!({})).unwrap()["principal"],
        "window"
    );
    worker.stop();
    core_server.stop().unwrap();
}

#[test]
fn no_worker_method_reads_params_that_name_no_field() {
    let home = tempfile::tempdir().unwrap();
    let worker = support::open(home.path()).expect("the worker takes the home");
    let window = support::LaneClient::window(&worker);
    let catalog = paneflow_api::catalog().unwrap();
    let methods: Vec<&str> = catalog
        .owned_by(Owner::Worker)
        .map(paneflow_api::Descriptor::name)
        .collect();
    assert!(methods.contains(&"workspace.create") && methods.contains(&"action.invoke"));
    for method in methods {
        let refused = window.request(method, json!([])).unwrap_err();
        assert!(
            refused.contains("params must be an object"),
            "{method}: {refused}"
        );
    }
    drop(window);
    worker.stop();
}
