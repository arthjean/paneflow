use std::ops::Range;

use gpui::{
    Div, ElementId, FontWeight, HighlightStyle, InteractiveElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledText,
    accesskit::{Role, Toggled},
    div,
};

pub(crate) fn highlighted_label(label: &str, highlights: &[Range<usize>]) -> StyledText {
    StyledText::new(label.to_string()).with_highlights(highlights.iter().map(|range| {
        (
            range.clone(),
            HighlightStyle {
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            },
        )
    }))
}

pub(crate) struct PickOption {
    pub(crate) label: SharedString,
    pub(crate) description: Option<SharedString>,
    pub(crate) shortcut: Option<SharedString>,
    pub(crate) checked: Option<bool>,
    pub(crate) selected: bool,
    pub(crate) index: usize,
    pub(crate) count: usize,
}

impl PickOption {
    pub(crate) fn new(label: impl Into<SharedString>, index: usize, count: usize) -> Self {
        Self {
            label: label.into(),
            description: None,
            shortcut: None,
            checked: None,
            selected: false,
            index,
            count,
        }
    }

    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub(crate) fn description(mut self, description: Option<impl Into<SharedString>>) -> Self {
        self.description = description.map(Into::into);
        self
    }

    pub(crate) fn shortcut(mut self, shortcut: Option<impl Into<SharedString>>) -> Self {
        self.shortcut = shortcut.map(Into::into);
        self
    }

    pub(crate) fn checked(mut self, checked: Option<bool>) -> Self {
        self.checked = checked;
        self
    }
}

pub(crate) fn list_box(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::ListBox)
        .aria_label(label)
        .w_full()
        .flex()
        .flex_col()
}

pub(crate) fn expose_option<E: StatefulInteractiveElement>(row: E, option: PickOption) -> E {
    let mut row = row
        .role(Role::ListBoxOption)
        .aria_label(option.label)
        .aria_selected(option.selected)
        .aria_position_in_set(option.index + 1)
        .aria_size_of_set(option.count);
    if let Some(description) = option.description {
        row = row.aria_description(description);
    }
    if let Some(shortcut) = option.shortcut {
        row = row.aria_keyshortcuts(shortcut);
    }
    if let Some(checked) = option.checked {
        row = row.aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        });
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exposed<E: gpui::Element>(element: &E) -> gpui::accesskit::Node {
        let role = element
            .a11y_role()
            .expect("the element exposes an accessibility role");
        let mut node = gpui::accesskit::Node::new(role);
        element.write_a11y_info(&mut node);
        node
    }

    #[test]
    fn a_pick_option_reports_its_name_state_and_place_in_the_visible_list() {
        let plain = exposed(&expose_option(
            div().id("plain"),
            PickOption::new("Split right", 0, 3),
        ));
        assert_eq!(plain.role(), Role::ListBoxOption);
        assert_eq!(plain.label(), Some("Split right"));
        assert_eq!(plain.is_selected(), Some(false));
        assert_eq!(plain.position_in_set(), Some(1));
        assert_eq!(plain.size_of_set(), Some(3));
        assert_eq!(plain.description(), None);
        assert_eq!(plain.keyboard_shortcut(), None);
        assert_eq!(plain.toggled(), None);
        let full = exposed(&expose_option(
            div().id("full"),
            PickOption::new("Word wrap", 2, 3)
                .selected(true)
                .description(Some("Editor"))
                .shortcut(Some("⌥Z"))
                .checked(Some(false)),
        ));
        assert_eq!(full.is_selected(), Some(true));
        assert_eq!(full.position_in_set(), Some(3));
        assert_eq!(full.description(), Some("Editor"));
        assert_eq!(full.keyboard_shortcut(), Some("⌥Z"));
        assert_eq!(full.toggled(), Some(Toggled::False));
    }
}
