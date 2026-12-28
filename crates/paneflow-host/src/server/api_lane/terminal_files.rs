use paneflow_api::methods::terminal::DEFAULT_CHUNK_BYTES;
use paneflow_api::methods::terminal_files::{
    self as api, ClipboardReadParams, DownloadParams, DropParams, ListDirParams, UploadParams,
};

use super::ownership::{self, host_error, invalid};
use super::terminal_reads::{answer, chunk_limit, part_of};
use super::*;
use crate::host::Take;
use crate::protocol::InputOrigin;
use crate::transfers::{self, Asker, Target};

pub(super) const METHODS: &[&str] = &[
    api::ListDir::SPEC.name,
    api::ClipboardRead::SPEC.name,
    api::Upload::SPEC.name,
    api::Download::SPEC.name,
    api::Drop::SPEC.name,
];
const TARGET_FIELDS: [&str; 4] = ["workspace_id", "surface_id", "session", "generation"];

impl HostApi {
    pub(super) fn files_of_terminal(
        &self,
        call: &Call<'_, Caller>,
        mut params: Value,
    ) -> Result<Value, ApiError> {
        let method = call.method;
        let host = &self.host;
        let (session, generation) = self.terminal_named_by(call, &mut params)?;
        if self.is_sandboxed(&call.principal.principal) {
            return Err(ApiError::new(
                ErrorCode::Refused,
                format!("a pane in a sandbox cannot call {method}"),
            ));
        }
        if let Some(fields) = params.as_object_mut() {
            for field in TARGET_FIELDS {
                fields.remove(field);
            }
        }
        if method == api::ClipboardRead::SPEC.name {
            let asked: ClipboardReadParams = serde_json::from_value(params).map_err(invalid)?;
            return self.copy_of_program(&session, generation, &asked);
        }
        let far = host.far_terminal(&session);
        if method == api::ListDir::SPEC.name {
            let asked: ListDirParams = serde_json::from_value(params.clone()).map_err(invalid)?;
            return match far {
                Some(far) => transfers::far::list_dir(&far, params),
                None => answer(transfers::list_dir(host, &session, generation, &asked)?),
            };
        }
        let (_, surface) = ownership::terminal_address(host, &session).ok_or_else(|| {
            invalid("this terminal has no surface, and the bytes of a file go through one")
        })?;
        let (generation, _, _) = host.data_source(&session, generation).map_err(host_error)?;
        let principal = &call.principal.principal;
        let asker = Asker {
            client_id: call.client_id.to_owned(),
            name: call.principal.client.clone(),
            origin: InputOrigin::of_principal(principal),
        };
        let target = Target {
            session,
            generation,
            surface,
        };
        if method == api::Drop::SPEC.name {
            let mut items = serde_json::from_value::<DropParams>(params)
                .map_err(invalid)?
                .items;
            if !self.origin.is_local() {
                items = items
                    .into_iter()
                    .map(transfers::far::without_its_path)
                    .collect::<Result<_, _>>()?;
            }
            return answer(match far {
                Some(far) => transfers::far::drop_items(host, &far, &asker, &target, items)?,
                None => transfers::drop_items(host, asker, target, items)?,
            });
        }
        if method == api::Upload::SPEC.name {
            let asked: UploadParams = serde_json::from_value(params.clone()).map_err(invalid)?;
            return match far {
                Some(far) => transfers::far::reserve(host, &far, &asker, &target, method, params),
                None => answer(transfers::upload_begin(host, asker, target, asked)?),
            };
        }
        let asked: DownloadParams = serde_json::from_value(params.clone()).map_err(invalid)?;
        match far {
            Some(far) => transfers::far::reserve(host, &far, &asker, &target, method, params),
            None => answer(transfers::download_begin(host, &asker, &target, asked)?),
        }
    }

    fn copy_of_program(
        &self,
        session: &SessionId,
        generation: Option<SessionGeneration>,
        asked: &ClipboardReadParams,
    ) -> Result<Value, ApiError> {
        self.host
            .data_source(session, generation)
            .map_err(host_error)?;
        let max_bytes = chunk_limit(asked.max_bytes)?.unwrap_or(DEFAULT_CHUNK_BYTES);
        let copy = self
            .host
            .announcements(session, &Take::Nothing.into())
            .map_err(host_error)?
            .copy
            .filter(|copy| asked.id.is_none_or(|id| id == 0 || id == copy.id))
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    "the server has no such copy: no program made it here, a newer one replaced it, or a minute passed",
                )
            })?;
        answer(part_of(copy.id, &copy.text, asked.offset, max_bytes)?)
    }
}
