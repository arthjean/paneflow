use std::sync::{Arc, Weak};

use paneflow_api::Principal;
use paneflow_api::methods::prompt::{PromptAnswer, PromptStatus, RequestParams};
use paneflow_config::schema::SessionId;
use paneflow_host::ssh::{Answer, Asker, CUT, Question, QuestionKind, Secret, UNATTENDED};
use serde_json::{Value, json};

use crate::layout_authority::ConnectionId;
use crate::prompts::Caller;
use crate::registry::ServeError;
use crate::server::Worker;

pub(crate) fn reconnect(
    worker: &Arc<Worker>,
    connection: ConnectionId,
    session: &str,
) -> Result<Value, ServeError> {
    let session = SessionId::parse(session).map_err(|error| {
        ServeError::invalid_params(format!("invalid terminal session: {error}"))
    })?;
    let asking = || InWindow {
        worker: Arc::downgrade(worker),
        connection,
        session: session.clone(),
    };
    let retrying = worker
        .core
        .host()
        .reconnect_far_terminal(&session, asking())
        || worker.retry_saved_remote_with(&session, asking());
    Ok(json!({
        "retrying": retrying,
    }))
}

struct InWindow {
    worker: Weak<Worker>,
    connection: ConnectionId,
    session: SessionId,
}

impl Asker for InWindow {
    fn ask(&self, question: &Question, canceled: &dyn Fn() -> bool) -> Answer {
        self.ask_here(question, canceled)
            .unwrap_or_else(|| Answer::Unavailable(UNATTENDED.into()))
    }
}

impl InWindow {
    fn ask_here(&self, question: &Question, canceled: &dyn Fn() -> bool) -> Option<Answer> {
        let worker = self.worker.upgrade()?;
        let principal = &Principal::Window;
        let here = || {
            worker.control_client_of(self.connection).is_some()
                && worker
                    .layout
                    .terminal_address(self.session.as_str())
                    .is_some()
        };
        if canceled() || !here() {
            return None;
        }
        let params = question_params(question)?;
        let mut outcome = worker
            .request_prompt_for(Some(self.connection), params, principal, self.connection)
            .ok()?;
        let caller = Caller {
            principal,
            connection: self.connection,
        };
        while outcome.status == PromptStatus::Pending {
            let id = outcome.id?;
            if canceled() || !here() || worker.core.host().is_shutting_down() {
                worker.prompts.withdraw(id);
                return None;
            }
            outcome = worker.prompts.wait(id, Some(250), &caller).ok()?;
        }
        match (question.kind, outcome.status, outcome.answer) {
            (QuestionKind::Secret, PromptStatus::Answered, Some(PromptAnswer::Text(text))) => {
                Some(Answer::Given(Secret::new(text)))
            }
            (QuestionKind::Confirm, PromptStatus::Answered, Some(PromptAnswer::Text(text)))
                if text == "yes" =>
            {
                Some(Answer::Given(Secret::new(text)))
            }
            _ => Some(Answer::Refused),
        }
    }
}

fn question_params(question: &Question) -> Option<RequestParams> {
    let mut params = match question.kind {
        QuestionKind::Secret => json!({
            "kind": "secret", "title": question.text,
            "body": question.after_a_cut.then_some(CUT), "confirm": "Connect",
        }),
        QuestionKind::Confirm => json!({
            "kind": "pick",
            "title": format!("Continue connecting to {}?", question.destination),
            "body": question.text,
            "items": [{"id": "no", "title": "Cancel"}, {"id": "yes", "title": "Yes, continue"}],
        }),
    };
    params["origin"] =
        json!({"kind": "action", "title": format!("Connect to {}", question.destination)});
    params["private"] = json!(true);
    serde_json::from_value(params).ok()
}
