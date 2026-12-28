use paneflow_api::methods::terminal::{InputParams, InputResult};

use super::ownership::{host_error, invalid};
use super::*;
use crate::protocol::InputOrigin;

pub(super) const METHOD: &str = "terminal.input";

impl HostApi {
    pub(super) fn input_to_terminal(
        &self,
        call: &Call<'_, Caller>,
        mut params: Value,
    ) -> Result<Value, ApiError> {
        let (session, generation) = self.terminal_named_by(call, &mut params)?;
        let asked: InputParams = serde_json::from_value(params).map_err(invalid)?;
        let parts = crate::input_parts::read(asked.parts).map_err(invalid)?;
        let origin = InputOrigin::of_principal(&call.principal.principal);
        let target = WriteTarget {
            session: &session,
            generation,
            remote_generation: None,
        };
        let written = self
            .host
            .input_parts(target, parts, origin)
            .map_err(host_error)? as u64;
        if origin == InputOrigin::Program && written != 0 {
            log::info!(
                "paneflow-host: {}",
                crate::control::control_input_audit(&call.principal.client, &session, written)
            );
        }
        serde_json::to_value(InputResult {
            bytes_written: written,
        })
        .map_err(|error| ApiError::new(ErrorCode::Internal, error.to_string()))
    }
}
