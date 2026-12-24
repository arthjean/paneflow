use crate::default_bindings::{FIND_BAR, FIND_FIELD, MARKDOWN_FIND_FIELD};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Place {
    Terminal = 1,
    SearchedTerminal = 1 << 1,
    TerminalSearchField = 1 << 2,
    Markdown = 1 << 3,
    SearchedMarkdown = 1 << 4,
    MarkdownSearchField = 1 << 5,
    CodeEditor = 1 << 6,
    TextField = 1 << 7,
    Elsewhere = 1 << 8,
}

use Place::{
    CodeEditor, Elsewhere, Markdown, MarkdownSearchField, SearchedMarkdown, SearchedTerminal,
    Terminal, TerminalSearchField, TextField,
};

pub const PLACES: [Place; 9] = [
    Terminal,
    SearchedTerminal,
    TerminalSearchField,
    Markdown,
    SearchedMarkdown,
    MarkdownSearchField,
    CodeEditor,
    TextField,
    Elsewhere,
];

const NAMES: &[(Places, &str)] = &[
    (Places::of(&[Terminal, SearchedTerminal]), "terminals"),
    (
        Places::of(&[SearchedTerminal, TerminalSearchField]),
        "terminal search",
    ),
    (
        Places::of(&[Markdown, SearchedMarkdown]),
        "Markdown previews",
    ),
    (
        Places::of(&[SearchedMarkdown, MarkdownSearchField]),
        "Markdown search",
    ),
    (Places::of(&[Terminal]), "terminals without a search"),
    (Places::of(&[SearchedTerminal]), "terminals being searched"),
    (
        Places::of(&[TerminalSearchField]),
        "the terminal search field",
    ),
    (
        Places::of(&[Markdown]),
        "Markdown previews without a search",
    ),
    (
        Places::of(&[SearchedMarkdown]),
        "Markdown previews being searched",
    ),
    (
        Places::of(&[MarkdownSearchField]),
        "the Markdown search field",
    ),
    (Places::of(&[CodeEditor]), "the code editor"),
    (Places::of(&[TextField]), "text fields"),
    (Places::of(&[Elsewhere]), "the rest of the window"),
];

impl Place {
    pub const fn contexts(self) -> &'static [&'static str] {
        match self {
            Terminal => &["Paneflow", "Terminal"],
            SearchedTerminal => &["Paneflow", "Terminal Search"],
            TerminalSearchField => &["Paneflow", "Terminal Search", "SearchField", "TextInput"],
            Markdown => &["Paneflow", "Markdown"],
            SearchedMarkdown => &["Paneflow", "Markdown MarkdownSearch"],
            MarkdownSearchField => &["Paneflow", "Markdown MarkdownSearch", "TextInput"],
            CodeEditor => &["Paneflow", "CodeEditor"],
            TextField => &["Paneflow", "TextInput"],
            Elsewhere => &["Paneflow"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Places(u16);

impl Places {
    pub const EVERYWHERE: Self = Self::of(&PLACES);

    pub const fn of(places: &[Place]) -> Self {
        let mut held = 0;
        let mut index = 0;
        while index < places.len() {
            held |= places[index] as u16;
            index += 1;
        }
        Self(held)
    }

    pub fn of_context(context: Option<&str>) -> Self {
        match context {
            Some("Terminal") => Self::of(&[Terminal, SearchedTerminal]),
            Some(FIND_BAR) => Self::of(&[SearchedTerminal, TerminalSearchField]),
            Some(FIND_FIELD) => Self::of(&[TerminalSearchField]),
            Some("Markdown") => Self::of(&[Markdown, SearchedMarkdown]),
            Some(MARKDOWN_FIND_FIELD) => Self::of(&[SearchedMarkdown, MarkdownSearchField]),
            Some("!Terminal && !TextInput") => {
                Self::of(&[Markdown, SearchedMarkdown, CodeEditor, Elsewhere])
            }
            Some("!Terminal && !TextInput && !CodeEditor") => {
                Self::of(&[Markdown, SearchedMarkdown, Elsewhere])
            }
            _ => Self::EVERYWHERE,
        }
    }

    pub const fn has(self, place: Place) -> bool {
        self.0 & place as u16 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn and(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub fn names(self) -> String {
        let mut left = self;
        let mut names = Vec::new();
        for (places, name) in NAMES {
            if places.without(self).is_empty() && !places.and(left).is_empty() {
                names.push(*name);
                left = left.without(*places);
            }
        }
        match names.split_last() {
            Some((last, [])) => (*last).to_owned(),
            Some((last, before)) => format!("{} and {last}", before.join(", ")),
            None => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_set_of_places_is_named_without_adding_or_dropping_one() {
        for held in 1..=Places::EVERYWHERE.0 {
            let names = Places(held).names();
            let named = NAMES
                .iter()
                .filter(|(_, name)| {
                    names
                        .replace(" and ", ", ")
                        .split(", ")
                        .any(|given| given == *name)
                })
                .fold(0, |all, (places, _)| all | places.0);
            assert_eq!(named, held, "{names}");
        }
        let terminals = Places::of_context(Some("Terminal"));
        assert_eq!(terminals.names(), "terminals");
        assert_eq!(
            Places::EVERYWHERE.without(terminals).names(),
            "Markdown previews, Markdown search, the terminal search field, the code editor, \
             text fields and the rest of the window"
        );
    }
}
