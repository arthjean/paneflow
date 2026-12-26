use paneflow_api::history::{API_MIN_REVISION, API_REVISION};
use paneflow_api::methods::hosts::without_controls;
use serde_json::json;

use super::{CliError, EXIT_OK, print_json, server::Server};

pub(super) fn version(json_output: bool) -> Result<i32, CliError> {
    let version = env!("CARGO_PKG_VERSION");
    if json_output {
        print_json(&json!({
            "version": version,
            "api_revision": API_REVISION,
            "api_min_revision": API_MIN_REVISION,
        }))?;
    } else {
        println!("paneflow {version}");
        println!("API revisions: {API_MIN_REVISION} to {API_REVISION}");
    }
    Ok(EXIT_OK)
}

pub(super) fn whoami(client: &Server, json_output: bool) -> Result<i32, CliError> {
    let mut identity = client.call("system.whoami", json!({}))?;
    let status = client.call("server.status", json!({}))?;
    let endpoint = client.endpoint().to_string();
    if json_output {
        let fields = identity
            .as_object_mut()
            .ok_or_else(|| CliError::runtime("system.whoami did not return an identity object"))?;
        fields.insert("endpoint".into(), json!(endpoint));
        for field in [
            "pid",
            "instance_id",
            "host_id",
            "started_at",
            "version",
            "api_revision",
            "api_min_revision",
            "exit_empty",
            "session_count",
        ] {
            if let Some(value) = status.get(field) {
                fields.insert(field.into(), value.clone());
            }
        }
        print_json(&identity)?;
    } else {
        let principal = without_controls(identity["principal"].as_str().unwrap_or("unknown"));
        if super::server::color_stdout() {
            println!("Principal: \x1b[36m{principal}\x1b[0m");
        } else {
            println!("Principal: {principal}");
        }
        for (label, value) in [
            ("Caller", &identity["identity"]["display"]),
            ("Account", &identity["account"]),
            ("Workspace", &identity["workspace"]),
            ("Session", &identity["session"]),
            ("Reason", &identity["reason"]),
        ] {
            if let Some(value) = value.as_str() {
                println!("{label}: {}", without_controls(value));
            }
        }
        println!("Server: {}", without_controls(&endpoint));
        if let Some(version) = status["version"].as_str() {
            println!("Server version: {}", without_controls(version));
        }
        if let (Some(min), Some(max)) = (
            status["api_min_revision"].as_u64(),
            status["api_revision"].as_u64(),
        ) {
            println!("Server API revisions: {min} to {max}");
        }
    }
    Ok(EXIT_OK)
}
