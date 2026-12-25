use paneflow_api::methods::target::{Complete, CompleteParams, Resolve, ResolveParams};
use paneflow_api::targets::{Caller as TargetCaller, ClientFacts, Directory, SessionFacts};

use super::ownership::invalid;
use super::*;

pub(super) const METHODS: &[&str] = &[Resolve::SPEC.name, Complete::SPEC.name];

impl HostApi {
    pub(super) fn find_targets(
        &self,
        call: &Call<'_, Caller>,
        params: Value,
    ) -> Result<Value, ApiError> {
        let directory = self.directory(&call.principal.principal);
        let caller = |context: Option<&_>| match context {
            Some(context) => directory.caller_at(context),
            None => self.calling_place(&directory, call),
        };
        let found = if call.method == Resolve::SPEC.name {
            let asked: ResolveParams = serde_json::from_value(params).map_err(invalid)?;
            directory
                .resolve(&asked, &caller(asked.context.as_ref()))
                .map(serde_json::to_value)
        } else {
            let asked: CompleteParams = serde_json::from_value(params).map_err(invalid)?;
            directory
                .complete(&asked, &caller(asked.context.as_ref()))
                .map(serde_json::to_value)
        };
        found
            .map_err(invalid)?
            .map_err(|error| ApiError::new(ErrorCode::Internal, error.to_string()))
    }

    fn calling_place(&self, directory: &Directory, call: &Call<'_, Caller>) -> TargetCaller {
        if let Principal::Pane { session, workspace } = &call.principal.principal {
            return directory.caller_in_pane(session, workspace.as_deref());
        }
        let is_app = self
            .shared
            .roster
            .get(call.client_id)
            .is_some_and(|known| known.is_app());
        directory.caller_at(&paneflow_api::methods::target::TargetContext {
            client_id: is_app.then(|| call.client_id.to_owned()),
            ..Default::default()
        })
    }

    fn directory(&self, reader: &Principal) -> Directory {
        let layout = self
            .host
            .worker_lane()
            .map(|lane| lane.target_places())
            .unwrap_or_default();
        let sessions = crate::control::numbered_sessions(&self.host)
            .iter()
            .map(|(alias, summary)| SessionFacts {
                alias: *alias,
                session: summary.manifest.session.to_string(),
                workspace: summary.manifest.workspace.as_ref().map(ToString::to_string),
                label: crate::control::surface_name(summary),
                cwd: summary
                    .manifest
                    .current_cwd
                    .clone()
                    .or_else(|| Some(summary.manifest.cwd.clone())),
                cmd: crate::control::foreground_command(summary).map(str::to_owned),
            })
            .collect();
        let named = !self.is_sandboxed(reader);
        let clients = self
            .shared
            .roster
            .all()
            .iter()
            .filter(|known| !known.is_lost())
            .map(|known| {
                let info = known.told_description(named).unwrap_or_default();
                ClientFacts {
                    id: known.client_id().to_owned(),
                    label: info.label.unwrap_or_default(),
                    program: [info.name, info.version]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" "),
                    is_app: known.is_app(),
                    workspaces: layout
                        .workspaces
                        .iter()
                        .map(|workspace| workspace.id)
                        .filter(|workspace| known.is_attached_to(*workspace))
                        .collect(),
                }
            })
            .collect();
        Directory::new(layout, sessions, clients)
    }
}
