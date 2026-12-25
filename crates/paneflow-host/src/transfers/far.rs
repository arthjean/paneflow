use std::collections::HashSet;
use std::sync::Arc;

use paneflow_api::Method as _;
use paneflow_api::methods::terminal_files::{
    self as api, DOWNLOAD, DROP, Dropped, DroppedItem, UPLOAD,
};
use paneflow_wire::{ApiError, ErrorCode};
use serde_json::{Value, json};

use super::{Asker, Target, Transfers, bad, last_part};
use crate::far::Far;
use crate::host::SessionHost;

fn wrong_answer(method: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Internal,
        format!("the other server answered {method} with something else"),
    )
}

fn call(far: &Far, method: &str, params: Value) -> Result<Value, ApiError> {
    far.about_its_files(method, params).map_err(|error| {
        crate::server::api_lane::api_failure(error.code, error.message, error.data)
    })
}

pub(crate) fn list_dir(far: &Far, params: Value) -> Result<Value, ApiError> {
    call(far, api::ListDir::SPEC.name, params)
}

pub(crate) fn reserve(
    host: &Arc<SessionHost>,
    far: &Arc<Far>,
    asker: &Asker,
    target: &Target,
    method: &str,
    params: Value,
) -> Result<Value, ApiError> {
    let kind = if method == api::Upload::SPEC.name {
        UPLOAD
    } else {
        DOWNLOAD
    };
    let reference = params["ref"].as_str().unwrap_or_default().to_owned();
    host.transfers()
        .table()
        .check_ref(&reference, kind, &asker.client_id)?;
    let share = super::share_for(host.transfers(), super::KEPT_BESIDE_A_NAME)?;
    let answer = call(far, method, params)?;
    if answer["not_modified"] != true {
        Transfers::reserve_far(host, &asker.client_id, target, reference, far, &share)?;
    }
    Ok(answer)
}

pub(crate) fn drop_items(
    host: &Arc<SessionHost>,
    far: &Arc<Far>,
    asker: &Asker,
    target: &Target,
    items: Vec<DroppedItem>,
) -> Result<Dropped, ApiError> {
    let count = items.len();
    let items = items
        .into_iter()
        .map(without_its_path)
        .collect::<Result<Vec<_>, _>>()?;
    let method = api::Drop::SPEC.name;
    let share = super::share_for(host.transfers(), count * super::KEPT_BESIDE_A_NAME)?;
    let answer = call(far, method, json!({"items": items}))?;
    let dropped: Dropped = serde_json::from_value(answer).map_err(|_| wrong_answer(method))?;
    let mut asked = HashSet::new();
    let known = dropped.send.iter().all(|wanted| {
        (wanted.item as usize) < count
            && asked.insert(wanted.item)
            && super::is_a_ref(&wanted.reference, DROP)
    });
    if !known {
        return Err(wrong_answer(method));
    }
    for wanted in &dropped.send {
        Transfers::reserve_far(
            host,
            &asker.client_id,
            target,
            wanted.reference.clone(),
            far,
            &share,
        )?;
    }
    Ok(dropped)
}

pub(crate) fn without_its_path(item: DroppedItem) -> Result<DroppedItem, ApiError> {
    let name = item
        .name
        .or_else(|| item.path.as_deref().and_then(last_part))
        .ok_or_else(|| bad("an item has no name"))?;
    super::names::check_shown("the name", &name).map_err(bad)?;
    Ok(DroppedItem {
        name: Some(name),
        path: None,
        ..item
    })
}
