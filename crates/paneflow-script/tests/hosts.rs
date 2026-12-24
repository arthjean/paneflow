#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use paneflow_api::methods::hosts::Host;
use paneflow_script::LoadReport;
use support::{FakeBackend, harness_with};

fn load(source: &str) -> LoadReport {
    let harness = harness_with(FakeBackend::new(), |options| options.serving = true);
    let chunk = harness
        .runtime
        .compile(source.as_bytes(), "@init.lua")
        .unwrap();
    harness.runtime.attach().unwrap();
    harness.runtime.load(chunk)
}

fn addresses(host: &Host) -> Vec<&str> {
    host.endpoints.iter().map(String::as_str).collect()
}

#[test]
fn a_declared_server_keeps_every_member_and_its_line() {
    let report = load(
        "paneflow.host{ id = 'lab', label = 'Lab', icon = 'flask', endpoint = 'ssh://dev@lab:22' }\n\
         assert(paneflow.host{\n\
           label = 'Studio', endpoints = { 'studio:8080', 'unix:///run/studio.sock', 'npipe://studio' } })",
    );
    assert!(report.ok, "{report:?}");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let [lab, studio] = report.hosts.hosts.as_slice() else {
        panic!("{:?}", report.hosts);
    };
    assert_eq!((lab.id.as_str(), lab.label.as_str()), ("lab", "Lab"));
    assert_eq!(lab.icon.as_deref(), Some("flask"));
    assert_eq!(addresses(lab), ["ssh://dev@lab:22"]);
    assert_eq!(lab.source.as_deref(), Some("init.lua:1"));
    assert_eq!(
        addresses(studio),
        [
            "ws://studio:8080",
            "unix:///run/studio.sock",
            "npipe://studio"
        ]
    );
    assert!(studio.source.as_deref().unwrap().starts_with("init.lua:"));
}

#[test]
fn an_id_made_from_the_label_stays_the_same_when_only_the_case_changes() {
    let id = |label: &str| {
        let report = load(&format!(
            "paneflow.host{{ label = '{label}', endpoint = 'ssh://lab' }}"
        ));
        report.hosts.hosts[0].id.clone()
    };
    assert_eq!(id("Étage"), id("étage"));
    assert_ne!(id("Étage"), id("Studio"));
    assert_eq!(
        id("studio"),
        "host:ec62899c-a477-59f4-bda2-d6839825b764",
        "a saved reference to a declared server outlives an update"
    );
}

#[test]
fn an_invalid_declaration_is_left_out_with_its_line_and_never_repeats_an_address() {
    let report = load(
        "paneflow.host('ssh://dev:hunter2@a')\n\
         paneflow.host{ endpoint = 'ssh://a' }\n\
         paneflow.host{ label = 'ssh://dev:hunter2@a', endpoint = 'ssh://a' }\n\
         paneflow.host{ label = 'a', endpoint = 'ssh://dev:hunter2@a' }\n\
         paneflow.host{ label = 'a', endpoints = { 'ssh://a', 'dev:hunter2@a' } }\n\
         paneflow.host{ label = 'a', endpoints = {} }\n\
         paneflow.host{ label = 'a', endpoints = { 'ssh://a', 7 } }\n\
         paneflow.host{ label = 'a', endpoint = 'ssh://a', endpoints = { 'ssh://a' } }\n\
         paneflow.host{ label = 'a' }\n\
         paneflow.host{ label = 'a', endpoint = 'ssh://a', port = 22 }\n\
         paneflow.host{ label = 'a', endpoint = 'ssh://a', ['dev:hunter2@a'] = 1 }\n\
         paneflow.host{ label = 'a', endpoint = 'ssh://a', icon = 7 }\n\
         paneflow.host{ label = 'a', endpoint = 'ssh://a', id = 'paired:x' }\n\
         paneflow.host{ label = 'Good', id = 'good', endpoint = 'ssh://good' }\n\
         paneflow.host{ label = 'good', endpoint = 'ssh://other' }\n\
         paneflow.host{ label = 'Other', id = 'good', endpoint = 'ssh://other' }\n\
         paneflow.host{ label = 'a', endpoints = { 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i' } }\n\
         paneflow.host{ label = 'a\\n', endpoint = 'ssh://a' }",
    );
    assert!(report.ok);
    let kept: Vec<&str> = report
        .hosts
        .hosts
        .iter()
        .map(|host| host.label.as_str())
        .collect();
    assert_eq!(kept, ["Good"]);
    let expected = [
        (1, "must be a table"),
        (2, "label is missing"),
        (3, "label: :// is reserved"),
        (4, "endpoint is not an address"),
        (5, "endpoints[2] is not an address"),
        (6, "endpoints needs at least one address"),
        (7, "endpoints[2] must be a string"),
        (8, "endpoint and endpoints cannot both be set"),
        (9, "endpoint is missing"),
        (10, "the member port is unknown"),
        (11, "a member is unknown"),
        (12, "icon must be a string"),
        (13, "id: paired: is reserved"),
        (
            15,
            "the label \"good\" is already used by the server declared at init.lua:14",
        ),
        (
            16,
            "the id of \"Other\" is already used by the server declared at init.lua:14",
        ),
        (17, "endpoints has more than 8 addresses"),
        (18, "label: control characters are not allowed"),
    ];
    assert_eq!(report.hosts.problems, report.problems);
    assert_eq!(
        report.problems.len(),
        expected.len(),
        "{:?}",
        report.problems
    );
    for (problem, (line, reason)) in report.problems.iter().zip(expected) {
        assert_eq!(problem.file.as_deref(), Some("init.lua"));
        assert_eq!(problem.line, Some(line), "{problem:?}");
        assert!(problem.message.contains(reason), "{problem:?}");
        assert!(!problem.message.contains("hunter2"), "{problem:?}");
    }
}
