#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_api::methods::events::{CLIENT_EVENTS, LOGGED_EVENTS, logged_descriptions};
use serde_json::Value;

const STUBS_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../protocol/paneflow.d.lua");

fn descriptions() -> Vec<Value> {
    paneflow_api::published_descriptions(&paneflow_api::catalog().unwrap())
}

fn published() -> Vec<paneflow_api::Descriptor> {
    paneflow_api::catalog()
        .unwrap()
        .iter()
        .filter(|descriptor| descriptor.is_published())
        .cloned()
        .collect()
}

#[test]
fn the_checked_in_lua_stubs_match_the_registry() {
    let generated = paneflow_script::stubs::lua_stubs(
        &descriptions(),
        &logged_descriptions(),
        &paneflow_api::published_events(),
    );
    if std::env::var("PANEFLOW_API_SNAPSHOT").as_deref() == Ok("write") {
        std::fs::write(STUBS_PATH, &generated).expect("protocol/paneflow.d.lua is writable");
    }
    let checked_in = std::fs::read_to_string(STUBS_PATH).unwrap_or_default();
    assert!(
        checked_in == generated,
        "protocol/paneflow.d.lua differs from the method registry. Regenerate it with \
         `PANEFLOW_API_SNAPSHOT=write cargo test -p paneflow-script --test integration stubs` and review its diff."
    );
}

#[test]
fn the_stub_file_is_valid_lua_that_loads() {
    let stubs = paneflow_script::stubs::lua_stubs(
        &descriptions(),
        &logged_descriptions(),
        &paneflow_api::published_events(),
    );
    let lua = paneflow_script::stdlib::new_state(false).unwrap();
    lua.load(stubs.as_str())
        .set_name("@paneflow.d.lua")
        .exec()
        .expect("the stub file runs as Lua");
    let defined: bool = lua
        .load("return type(paneflow.surface.read) == 'function' and type(paneflow.layout.pane) == 'function'")
        .eval()
        .unwrap();
    assert!(defined);
}

#[test]
fn the_markdown_reference_has_a_section_per_method() {
    let reference = paneflow_script::stubs::markdown_reference(
        &descriptions(),
        &logged_descriptions(),
        &paneflow_api::published_events(),
    );
    for descriptor in &published() {
        assert!(
            reference.contains(&format!("\n## `{}`\n", descriptor.name())),
            "{}",
            descriptor.name()
        );
    }
    assert!(reference.contains("### Parameters"));
    assert!(reference.contains("### Result"));
    assert!(
        reference.contains("local result = paneflow.surface.read{"),
        "{reference}"
    );
}

#[test]
fn every_event_has_a_class_with_an_example_and_a_script_hears_the_logged_ones_typed() {
    let stubs = paneflow_script::stubs::lua_stubs(
        &descriptions(),
        &logged_descriptions(),
        &paneflow_api::published_events(),
    );
    let documented = |class: &str| {
        let at = stubs
            .find(&format!("---@class {class}\n"))
            .unwrap_or_else(|| panic!("no class {class}"));
        assert!(
            stubs[..at]
                .lines()
                .next_back()
                .is_some_and(|line| line.starts_with("---Example: `{ ")),
            "{class} has no example"
        );
    };
    for event in LOGGED_EVENTS {
        documented(&format!("paneflow.event.{}: paneflow.event", event.kind));
        assert!(stubs.contains(&format!("---@overload fun(event: \"{}\", ", event.kind)));
    }
    for event in CLIENT_EVENTS.iter() {
        documented(&format!("paneflow.sent.{}", event.name));
    }
    assert!(stubs.contains("---@field cwd string\n---@field owner? table The process in the foreground when the folder was reported\n---@field type \"terminal.cwd_changed\"\n"));
}

#[test]
fn a_script_is_never_told_to_name_a_surface_by_a_number_of_the_host() {
    let stubs = paneflow_script::stubs::lua_stubs(
        &descriptions(),
        &logged_descriptions(),
        &paneflow_api::published_events(),
    );
    let told: Vec<&str> = stubs
        .lines()
        .filter(|line| line.contains("alias"))
        .collect();
    assert!(told.is_empty(), "{told:#?}");
    assert!(stubs.contains("sessions the layout does not hold are left out"));
    let direct = paneflow_api::snapshot().unwrap().to_string();
    assert!(direct.contains("connection-local alias from surface.list"));
}
