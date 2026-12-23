use paneflow_terminal_ghostty::{ProgramStatusKind, ProgramStatusReport, ProgramStatusState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredStatus {
    #[serde(default)]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turns: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub finished: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub errors: u64,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReportCounts {
    pub turns: u64,
    pub finished: u64,
    pub errors: u64,
}

impl DeclaredStatus {
    pub fn of(report: &ProgramStatusReport) -> Self {
        Self {
            state: state_wire(report.state).to_string(),
            kind: report.kind.map(|kind| kind_wire(kind).to_string()),
            progress: report.progress,
            app: report.app.clone(),
            title: report.title.clone(),
            message: report.message.clone(),
            ..Self::default()
        }
    }

    pub fn with_counts(mut self, counts: ReportCounts) -> Self {
        self.turns = counts.turns;
        self.finished = counts.finished;
        self.errors = counts.errors;
        self
    }

    pub fn is(&self, state: ProgramStatusState) -> bool {
        self.state == state_wire(state)
    }

    pub fn is_in_progress(&self) -> bool {
        self.is(ProgramStatusState::Working) || self.is(ProgramStatusState::Blocked)
    }
}

const FORMAT_CHARACTERS: &[(char, char)] = &[
    ('\u{00AD}', '\u{00AD}'),
    ('\u{0600}', '\u{0605}'),
    ('\u{061C}', '\u{061C}'),
    ('\u{06DD}', '\u{06DD}'),
    ('\u{070F}', '\u{070F}'),
    ('\u{0890}', '\u{0891}'),
    ('\u{08E2}', '\u{08E2}'),
    ('\u{180E}', '\u{180E}'),
    ('\u{200B}', '\u{200F}'),
    ('\u{202A}', '\u{202E}'),
    ('\u{2060}', '\u{2064}'),
    ('\u{2066}', '\u{206F}'),
    ('\u{FEFF}', '\u{FEFF}'),
    ('\u{FFF9}', '\u{FFFB}'),
    ('\u{110BD}', '\u{110BD}'),
    ('\u{110CD}', '\u{110CD}'),
    ('\u{13430}', '\u{1343F}'),
    ('\u{1BCA0}', '\u{1BCA3}'),
    ('\u{1D173}', '\u{1D17A}'),
    ('\u{E0001}', '\u{E0001}'),
    ('\u{E0020}', '\u{E007F}'),
];

pub fn is_format_character(c: char) -> bool {
    FORMAT_CHARACTERS
        .iter()
        .any(|(first, last)| (*first..=*last).contains(&c))
}

pub fn without_format_characters(text: &str) -> String {
    text.chars().filter(|c| !is_format_character(*c)).collect()
}

const LINE_MAX_CHARS: usize = 512;

fn is_hidden_control(c: char) -> bool {
    is_format_character(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

pub fn one_line(raw: &str) -> Option<String> {
    let visible: String = raw.chars().filter(|c| !is_hidden_control(*c)).collect();
    let line: String = visible
        .split(['\n', '\r'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(LINE_MAX_CHARS)
        .collect();
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_string())
}

pub fn state_wire(state: ProgramStatusState) -> &'static str {
    match state {
        ProgramStatusState::Idle => "idle",
        ProgramStatusState::Working => "working",
        ProgramStatusState::Done => "done",
        ProgramStatusState::Blocked => "blocked",
        ProgramStatusState::Error => "error",
        ProgramStatusState::Clear => "clear",
    }
}

fn kind_wire(kind: ProgramStatusKind) -> &'static str {
    match kind {
        ProgramStatusKind::Permission => "permission",
        ProgramStatusKind::Question => "question",
        ProgramStatusKind::Auth => "auth",
    }
}

pub fn to_json(report: Option<&ProgramStatusReport>) -> Value {
    let Some(report) = report else {
        return Value::Null;
    };
    json!({
        "state": state_wire(report.state),
        "kind": report.kind.map(kind_wire),
        "progress": report.progress,
        "id": report.id,
        "app": report.app,
        "title": report.title,
        "message": report.message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(id: &str, state: ProgramStatusState) -> ProgramStatusReport {
        ProgramStatusReport {
            state,
            kind: None,
            progress: None,
            id: id.to_string(),
            app: String::new(),
            title: String::new(),
            message: String::new(),
        }
    }

    #[test]
    fn a_declared_status_keeps_every_field_whole() {
        let mut blocked = report("tf", ProgramStatusState::Blocked);
        blocked.kind = Some(ProgramStatusKind::Question);
        blocked.progress = Some(40);
        blocked.message = "é".repeat(1024);
        blocked.title = "t".repeat(192);
        blocked.app = "a".repeat(32);

        let declared = DeclaredStatus::of(&blocked).with_counts(ReportCounts {
            turns: 3,
            finished: 2,
            errors: 1,
        });

        assert_eq!(declared.state, "blocked");
        assert_eq!(declared.kind.as_deref(), Some("question"));
        assert_eq!(declared.progress, Some(40));
        assert_eq!(declared.message, blocked.message);
        assert_eq!(declared.title, blocked.title);
        assert_eq!(declared.app, blocked.app);
        assert_eq!(
            (declared.turns, declared.finished, declared.errors),
            (3, 2, 1)
        );
        assert!(declared.is_in_progress());
    }

    #[test]
    fn every_format_character_of_the_r1_cases_is_stripped() {
        let text = "a\u{061C}b\u{FEFF}c\u{2060}d\u{2064}e\u{202E}f\u{200D}g\u{E0041}h";

        assert_eq!(without_format_characters(text), "abcdefgh");
        assert!(
            !is_format_character('\u{2065}'),
            "U+2065 is unassigned, not Cf"
        );
        assert!(!is_format_character('é'));
    }

    #[test]
    fn the_json_capture_names_state_and_kind_on_the_wire() {
        let mut blocked = report("tf", ProgramStatusState::Blocked);
        blocked.kind = Some(ProgramStatusKind::Permission);
        blocked.message = "Apply?".into();

        assert_eq!(
            to_json(Some(&blocked)),
            json!({
                "state": "blocked",
                "kind": "permission",
                "progress": null,
                "id": "tf",
                "app": "",
                "title": "",
                "message": "Apply?",
            })
        );
        assert_eq!(to_json(None), Value::Null);
    }

    #[test]
    fn displayed_text_drops_every_hidden_control_range_then_keeps_one_line() {
        let ranges: &[(u32, u32)] = &[
            (0x202A, 0x202E),
            (0x2066, 0x2069),
            (0x200B, 0x200F),
            (0x2028, 0x2028),
            (0x2029, 0x2029),
            (0x206A, 0x206F),
        ];
        for (start, end) in ranges {
            for code in *start..=*end {
                let hidden = char::from_u32(code).unwrap();
                assert_eq!(
                    one_line(&format!("Ap{hidden}ply")).as_deref(),
                    Some("Apply"),
                    "U+{code:04X}"
                );
            }
        }
        assert_eq!(
            one_line("first line\nsecond line").as_deref(),
            Some("first line")
        );
        assert_eq!(one_line("first\r\nsecond").as_deref(), Some("first"));
        assert_eq!(one_line("\u{1b}[31mred").as_deref(), Some("[31mred"));
        assert_eq!(one_line("  \u{202E}  "), None);
        assert_eq!(
            one_line(&"é".repeat(LINE_MAX_CHARS + 10)).map(|line| line.chars().count()),
            Some(LINE_MAX_CHARS)
        );
    }
}
