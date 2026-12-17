use std::io::ErrorKind;
use std::path::Path;
use std::sync::PoisonError;

use paneflow_api::methods::hosts::{Host, HostList, PutParams, RemoveParams, labels_match};
use paneflow_wire::{ApiError, ErrorCode};
use serde_json::{Value, json};
use uuid::Uuid;

use super::ControlShared;

const MAX_BYTES: u64 = 1024 * 1024 - 4096;

fn invalid(field: &str, message: impl std::fmt::Display) -> ApiError {
    ApiError::new(ErrorCode::BadRequest, format!("{field}: {message}"))
        .with_data(Some(json!({"field":field})))
}

fn storage_error(error: impl std::fmt::Display) -> ApiError {
    ApiError::new(ErrorCode::Internal, format!("host list: {error}"))
}

fn remote_endpoint(address: &str) -> bool {
    let Some((scheme, authority)) = address.split_once("://") else {
        return false;
    };
    if authority.contains(['/', '\\', '?', '#'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let target = match authority.split_once('@') {
        Some((user, target))
            if scheme == "ssh"
                && !user.is_empty()
                && !user.contains(':')
                && !user.starts_with('-') =>
        {
            target
        }
        Some(_) => return false,
        None => authority,
    };
    let (host, port) = if target.ends_with(']') {
        (target, None)
    } else {
        target
            .rsplit_once(':')
            .map_or((target, None), |(host, port)| (host, Some(port)))
    };
    if host.starts_with('[') {
        if host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .is_none_or(|ip| ip.parse::<std::net::Ipv6Addr>().is_err())
        {
            return false;
        }
    } else if host.is_empty() || host.starts_with('-') || host.contains([':', '@', '[', ']']) {
        return false;
    }
    match (scheme, port) {
        ("ws" | "ssh", Some(port)) => port.parse::<std::num::NonZeroU16>().is_ok(),
        ("wss" | "ssh", None) => true,
        _ => false,
    }
}

fn put(list: &mut HostList, params: Value) -> Result<(Value, bool), ApiError> {
    let PutParams { host } = serde_json::from_value(params).map_err(|e| invalid("host", e))?;
    if host.label.is_empty() || host.label.trim() != host.label || host.label.chars().count() > 64 {
        return Err(invalid(
            "host.label",
            "expected 1 to 64 characters without surrounding whitespace",
        ));
    }
    if host.endpoints.is_empty()
        || !host
            .endpoints
            .iter()
            .all(|address| remote_endpoint(address))
    {
        return Err(invalid(
            "host.endpoints",
            "expected one or more ssh://, ws:// or wss:// remote addresses",
        ));
    }
    let id = host
        .id
        .unwrap_or_else(|| format!("host:{}", Uuid::new_v4()));
    if id.trim().is_empty() {
        return Err(invalid("host.id", "expected a nonempty ID"));
    }
    if let Some(other) = list
        .hosts
        .iter()
        .find(|h| h.id != id && labels_match(&h.label, &host.label))
    {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!(
                "host.label already belongs to {} ({})",
                other.label, other.id
            ),
        )
        .with_data(Some(json!({"field":"host.label","id":other.id}))));
    }
    let host = Host {
        id,
        label: host.label,
        endpoints: host.endpoints,
    };
    let answer = json!({"host":host});
    if let Some(previous) = list.hosts.iter_mut().find(|h| h.id == host.id) {
        if *previous == host {
            return Ok((answer, false));
        }
        *previous = host;
    } else {
        list.hosts.push(host);
    }
    Ok((answer, true))
}

impl ControlShared {
    pub(super) fn hosts(
        &self,
        home: &Path,
        method: &str,
        params: Value,
    ) -> Result<Value, ApiError> {
        let _guard = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        let path = paneflow_home::hosts_path_in(home);
        let mut list: HostList = match paneflow_home::read_regular_capped(&path, MAX_BYTES) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(storage_error)?,
            Err(error) if error.kind() == ErrorKind::NotFound => HostList::default(),
            Err(error) => return Err(storage_error(error)),
        };
        let (mut result, changed) = match method {
            "hosts.list" => return serde_json::to_value(list).map_err(storage_error),
            "hosts.put" => put(&mut list, params)?,
            "hosts.remove" => {
                let RemoveParams { id } =
                    serde_json::from_value(params).map_err(|e| invalid("id", e))?;
                let before = list.hosts.len();
                list.hosts.retain(|host| host.id != id);
                let removed = before != list.hosts.len();
                (json!({"removed":removed}), removed)
            }
            _ => return Err(ApiError::new(ErrorCode::MethodNotFound, method)),
        };
        if changed {
            list.hash = Uuid::new_v4().to_string();
            let bytes = serde_json::to_vec(&list).map_err(storage_error)?;
            if bytes.len() as u64 > MAX_BYTES {
                return Err(ApiError::new(
                    ErrorCode::TooLarge,
                    "host list exceeds the control message budget",
                ));
            }
            paneflow_home::write_atomically(&path, &bytes).map_err(storage_error)?;
            self.hub
                .broadcast("hosts_changed", &json!({"hash":list.hash}));
        }
        result["hash"] = Value::String(list.hash);
        Ok(result)
    }
}
