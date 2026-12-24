use std::path::{Path, PathBuf};
use std::time::Duration;

use paneflow_host::ssh::{Answer, Asker, CUT, Question, QuestionKind, Secret};
use paneflow_wire::link::Link;
use serde_json::{Value, json};

const TRUST: &str = "yes";
const REFUSE: &str = "no";
const POLL_MS: u64 = 250;
const CALL_DEADLINE: Duration = Duration::from_secs(30);
const LONGEST_PROMPT_SECONDS: u64 = 3600;
const UNSHOWN: &str = "ssh: the window could not show the question. Connect again to answer it.";

pub(crate) struct InTheWindow {
    endpoint: Option<PathBuf>,
}

impl InTheWindow {
    pub(crate) fn new() -> Self {
        Self {
            endpoint: crate::control_link::current_endpoint(),
        }
    }

    #[cfg(test)]
    pub(crate) fn at(endpoint: PathBuf) -> Self {
        Self {
            endpoint: Some(endpoint),
        }
    }
}

impl Asker for InTheWindow {
    fn ask(&self, question: &Question, canceled: &dyn Fn() -> bool) -> Answer {
        let Some(endpoint) = &self.endpoint else {
            return Answer::Unavailable(UNSHOWN.into());
        };
        loop {
            if canceled() {
                return Answer::Refused;
            }
            match ask_once(endpoint, question, canceled) {
                Ok(Some(answer)) => return answer,
                Ok(None) => {}
                Err(error) => return Answer::Unavailable(error),
            }
        }
    }
}

fn request_params(question: &Question) -> Value {
    let mut params = json!({
        "origin": {"kind": "action", "title": format!("Connect to {}", question.destination)},
        "private": true,
        "timeout": LONGEST_PROMPT_SECONDS,
        "wait_ms": 0,
    });
    let asked = match question.kind {
        QuestionKind::Secret => json!({
            "kind": "secret",
            "title": question.text,
            "body": question.after_a_cut.then_some(CUT),
            "confirm": "Connect",
        }),
        QuestionKind::Confirm => json!({
            "kind": "pick",
            "title": format!("Continue connecting to {}?", question.destination),
            "body": question.text,
            "items": [
                {"id": REFUSE, "title": "Cancel"},
                {"id": TRUST, "title": "Yes, continue"},
            ],
        }),
    };
    if let (Some(params), Value::Object(asked)) = (params.as_object_mut(), asked) {
        params.extend(asked);
    }
    params
}

fn call(link: &Link, method: &str, params: Value) -> Result<Value, String> {
    link.call(method, params, CALL_DEADLINE)
        .map_err(|error| error.message)
}

fn ask_once(
    endpoint: &Path,
    question: &Question,
    canceled: &dyn Fn() -> bool,
) -> Result<Option<Answer>, String> {
    let link = crate::control_link::link(endpoint).map_err(|error| error.to_string())?;
    let mut outcome = call(&link, "prompt.request", request_params(question))?;
    loop {
        match outcome["status"].as_str() {
            Some("pending") => {}
            Some("answered") => return Ok(Some(answered(question.kind, outcome["answer"].take()))),
            Some("cancelled") => return Ok(Some(Answer::Refused)),
            Some("timeout") => return Ok(None),
            _ => return Err(UNSHOWN.into()),
        }
        let id = outcome["id"].clone();
        if canceled() {
            let _ = call(&link, "prompt.reply", json!({"id": id, "cancel": true}));
            return Ok(Some(Answer::Refused));
        }
        outcome = call(&link, "prompt.wait", json!({"id": id, "wait_ms": POLL_MS}))?;
    }
}

fn answered(kind: QuestionKind, answer: Value) -> Answer {
    match (kind, answer) {
        (QuestionKind::Secret, Value::String(text)) => Answer::Given(Secret::new(text)),
        (QuestionKind::Confirm, Value::String(text)) if text == TRUST => {
            Answer::Given(Secret::new(text))
        }
        _ => Answer::Refused,
    }
}
