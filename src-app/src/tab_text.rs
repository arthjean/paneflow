use gpui::{App, Entity, EntityId};

use crate::pane::Pane;
use crate::pane_group::PaneGroup;
use crate::workspace::Tab;

pub(crate) const EMPTY_TAB_TEXT: &str = crate::app::pane_palette::PALETTE_TAB_TITLE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TabText {
    pub(crate) raw: String,
    pub(crate) shown: String,
    pub(crate) directory_start: Option<usize>,
}

impl TabText {
    pub(crate) fn from_label(label: crate::pane_text::PaneText) -> Self {
        let raw = label.text;
        let shown = pretty(&raw);
        let directory_start = label.directory_start.filter(|&start| {
            shown == raw && start > 0 && start < shown.len() && shown.is_char_boundary(start)
        });
        Self {
            raw,
            shown,
            directory_start,
        }
    }

    pub(crate) fn window_title(&self) -> String {
        window_title(&self.shown)
    }
}

pub(crate) fn window_title(text: &str) -> String {
    format!("{text} - Paneflow")
}

pub(crate) fn shown_pane(tab: &Tab, focused: Option<EntityId>) -> Option<Entity<PaneGroup>> {
    let panes = tab.collect_panes();
    focused
        .and_then(|focused| {
            panes
                .iter()
                .find(|pane| pane.entity_id() == focused)
                .cloned()
        })
        .or_else(|| panes.into_iter().next())
}

pub(crate) fn of(tab: &Tab, focused: Option<EntityId>, cx: &App) -> TabText {
    let label = match tab.name() {
        Some(name) => crate::pane_text::PaneText::plain(name),
        None => shown_pane(tab, focused).map_or_else(
            || crate::pane_text::PaneText::plain(EMPTY_TAB_TEXT),
            |pane| pane.read(cx).active_pane().text(cx),
        ),
    };
    TabText::from_label(label)
}

pub(crate) fn surface_row_text(tab: &Tab, surface_id: u64, cx: &App) -> Option<String> {
    if let Some(name) = tab.name() {
        return Some(name.to_string());
    }
    tab.collect_panes().iter().find_map(|pane| {
        pane.read(cx)
            .terminals()
            .find(|terminal| terminal.read(cx).surface_id() == surface_id)
            .map(|terminal| Pane::terminal_surface_title(terminal, cx))
    })
}

const ADMINISTRATOR_PREFIX: &str = "Administrator: ";

pub(crate) fn pretty(text: &str) -> String {
    let (text, administrator) = match text.strip_prefix(ADMINISTRATOR_PREFIX) {
        Some(rest) => (rest, true),
        None => (text, false),
    };
    let text = console_title_text(text);
    let text = known_program_name(text).unwrap_or(text);
    if administrator {
        format!("{text} Administrator")
    } else {
        text.to_string()
    }
}

fn console_title_text(text: &str) -> &str {
    if let Some((head, rest)) = text.split_once(" - ")
        && ends_with_exe(head.trim())
    {
        return rest;
    }
    text
}

fn known_program_name(text: &str) -> Option<&'static str> {
    let base = text
        .rfind(['/', '\\'])
        .map_or(text, |separator| &text[separator + 1..]);
    let stem = if ends_with_exe(base) {
        &base[..base.len() - 4]
    } else if base.len() == text.len() {
        base
    } else {
        return None;
    };
    PRETTY_NAMES
        .iter()
        .find(|(program, _)| program.eq_ignore_ascii_case(stem))
        .map(|(_, pretty)| *pretty)
}

fn ends_with_exe(text: &str) -> bool {
    text.len() > 4
        && text
            .get(text.len() - 4..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(".exe"))
}

const PRETTY_NAMES: [(&str, &str); 5] = [
    ("pwsh", "PowerShell"),
    ("powershell", "PowerShell"),
    ("cmd", "Command Prompt"),
    ("wsl", "WSL"),
    ("bash", "Bash"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_generated_directory_in_an_unchanged_title_is_dimmed() {
        use crate::pane_text::{PaneText, program_with_directory};
        let tab = TabText::from_label(program_with_directory(
            "pwsh.exe",
            Some(r"C:\dev\café"),
            None,
        ));
        assert_eq!(&tab.shown[tab.directory_start.unwrap()..], r"C:\dev\café");
        assert_eq!(
            TabText::from_label(PaneText::plain(&tab.shown)).directory_start,
            None
        );
        let changed = TabText::from_label(program_with_directory(
            "pwsh",
            Some(r"C:\bin\cmd.exe"),
            None,
        ));
        assert_eq!(changed.shown, "Command Prompt");
        assert_eq!(changed.directory_start, None);
    }

    #[test]
    fn tab_labels_prettify_console_titles_and_shell_names() {
        assert_eq!(
            pretty("C:\\Program Files\\PowerShell\\7\\pwsh.exe"),
            "PowerShell"
        );
        assert_eq!(
            pretty("Administrator: cmd.exe - build"),
            "build Administrator"
        );
        assert_eq!(pretty("notes - draft"), "notes - draft");
        assert_eq!(pretty("powershell"), "PowerShell");
        assert_eq!(pretty("C:\\Windows\\System32\\cmd.exe"), "Command Prompt");
        assert_eq!(pretty("wsl.exe"), "WSL");
        assert_eq!(pretty("bash"), "Bash");
        assert_eq!(pretty("node.exe - server"), "server");
        assert_eq!(pretty("pwsh ~\\dev"), "pwsh ~\\dev");
        assert_eq!(
            pretty("Exploration du r\u{e9}sum\u{e9}"),
            "Exploration du r\u{e9}sum\u{e9}"
        );
    }
}
