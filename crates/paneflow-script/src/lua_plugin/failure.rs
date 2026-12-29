use std::io::Write as _;

use super::vm::Failure;

const MAX_MESSAGE: usize = 4096;

pub(super) struct Report {
    pub title: String,
    pub message: String,
    pub trace: Vec<String>,
}

impl Report {
    pub fn new(callback: &str, failure: Failure) -> Self {
        let outcome = if failure.timed_out {
            "was stopped"
        } else {
            "failed"
        };
        let mut message = failure.message;
        if message.len() > MAX_MESSAGE {
            message.truncate(message.floor_char_boundary(MAX_MESSAGE));
            message.push('\u{2026}');
        }
        Self {
            title: format!(" {callback} {outcome} "),
            message,
            trace: failure.trace,
        }
    }

    pub fn log(&self, creator: &str, block: &str) {
        let mut text = format!(
            "{creator} {block}: {}: {}\n",
            self.title.trim(),
            self.message
        );
        for line in &self.trace {
            text.push_str("  ");
            text.push_str(line);
            text.push('\n');
        }
        let _ = std::io::stderr().write_all(text.as_bytes());
    }
}
