use std::io::ErrorKind;
use std::path::Path;
use std::sync::PoisonError;

use paneflow_api::methods::events::{HOSTS_CHANGED, HostsChanged};
use paneflow_api::methods::hosts::{
    ADDRESS_MARK, Host, HostList, LABEL_MAX_CHARS, PAIRED_PREFIX, PutParams, RemoveParams,
    labels_match, paired_endpoint, remote_endpoint,
};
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

fn put(
    list: &mut HostList,
    params: Value,
    home: &Path,
    local_owner: bool,
) -> Result<(Value, bool), ApiError> {
    let PutParams { host } = serde_json::from_value(params).map_err(|e| invalid("host", e))?;
    if host.label.contains(ADDRESS_MARK) {
        return Err(invalid(
            "host.label",
            format!("{ADDRESS_MARK} is reserved for server addresses"),
        ));
    }
    if host.label.is_empty()
        || host.label.trim() != host.label
        || host.label.chars().count() > LABEL_MAX_CHARS
    {
        return Err(invalid(
            "host.label",
            format!("expected 1 to {LABEL_MAX_CHARS} characters without surrounding whitespace"),
        ));
    }
    if let Some(pin) = host
        .id
        .as_deref()
        .and_then(|id| id.strip_prefix(PAIRED_PREFIX))
    {
        if !local_owner {
            return Err(ApiError::new(ErrorCode::Refused, "Local control required."));
        }
        let entry = crate::pairing::Entry::load(home, pin)
            .map_err(|_| invalid("host.id", "unknown pairing"))?;
        if entry.addresses() != host.endpoints
            || !host
                .endpoints
                .iter()
                .all(|address| paired_endpoint(address))
        {
            return Err(invalid(
                "host.endpoints",
                "expected the confirmed TLS addresses",
            ));
        }
    } else if host.endpoints.is_empty()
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
        local_owner: bool,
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
            "hosts.put" => put(&mut list, params, home, local_owner)?,
            "hosts.remove" => {
                let RemoveParams { id } =
                    serde_json::from_value(params).map_err(|e| invalid("id", e))?;
                if id.starts_with(PAIRED_PREFIX) && !local_owner {
                    return Err(ApiError::new(ErrorCode::Refused, "Local control required."));
                }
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
            self.hub.broadcast(
                HOSTS_CHANGED,
                &json!(HostsChanged {
                    hash: list.hash.clone()
                }),
            );
        }
        result["hash"] = Value::String(list.hash);
        Ok(result)
    }
}
