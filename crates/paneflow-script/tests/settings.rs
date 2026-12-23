#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use paneflow_api::methods::config::Severity;
use paneflow_script::LoadReport;
use paneflow_script::settings::resume_rules;
use serde_json::json;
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

#[test]
fn set_declares_resume_rules_with_their_matchers() {
    let report = load(
        "local m = paneflow.match\n\
         paneflow.set('terminal.program_resume.rules.ssh', { command = { 'ssh', m.any, m.under('~/notes') } })\n\
         paneflow.set('terminal.program_resume.rules', {\n\
           tail = { command = { 'tail', m.id, m.name{ prefix = 'log-' }, m.uuid, m.any{} } }, top = false })\n\
         paneflow.set('terminal.program_resume.rules.ssh.dir', '~/work')",
    );
    assert!(report.ok, "{report:?}");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(report.settings[0].source, "init.lua:2");
    assert_eq!(
        resume_rules(&report.settings),
        Some(json!({
            "ssh": {
                "command": ["ssh", {"match": "any"}, {"match": "under", "dir": "~/notes"}],
                "dir": "~/work"
            },
            "tail": {"command": [
                "tail", {"match": "id"}, {"match": "name", "prefix": "log-"},
                {"match": "uuid"}, {"match": "any"}
            ]},
            "top": false
        }))
    );
}

#[test]
fn a_setting_that_cannot_change_is_reported_with_its_line_and_the_rest_loads() {
    let report = load(
        "paneflow.set('terminal.font_size', 14)\n\
         paneflow.set('terminal.program_resume.rules.ssh', nil)\n\
         paneflow.set('terminal.program_resume.rules', { 'ssh' })\n\
         paneflow.set('terminal.program_resume.rules.ssh', { run = print })\n\
         paneflow.set(1, 2)\n\
         paneflow.set('terminal.program_resume.rules.htop', { command = { 'htop' } })",
    );
    assert!(report.ok);
    let problems: Vec<(Option<u32>, Severity)> = report
        .problems
        .iter()
        .map(|problem| (problem.line, problem.severity))
        .collect();
    assert_eq!(
        problems,
        [
            (Some(1), Severity::Warning),
            (Some(2), Severity::Error),
            (Some(3), Severity::Error),
            (Some(4), Severity::Error),
            (Some(5), Severity::Error),
        ]
    );
    assert!(
        report.problems[1]
            .message
            .contains("Set an item to false to remove it")
    );
    assert_eq!(report.settings.len(), 1);
}

#[test]
fn set_works_only_while_init_lua_loads() {
    let harness = harness_with(FakeBackend::new(), |options| options.serving = true);
    let chunk = harness
        .runtime
        .compile(
            b"paneflow.after(0, function() paneflow.set('terminal.program_resume.rules', {}) end) paneflow.sleep(1)",
            "@init.lua",
        )
        .unwrap();
    harness.runtime.attach().unwrap();
    assert!(harness.runtime.load(chunk).ok);
    let reports = harness.sink.reports();
    assert!(
        reports[0].contains("init.lua:1: paneflow.set can only be called while init.lua loads"),
        "{reports:?}"
    );
}
