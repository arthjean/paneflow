use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ListHorizontalSizingBehavior, ObjectFit, ParentElement, Pixels, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, Window, accesskit::Role, div, img, prelude::*,
    px, size, svg, uniform_list,
};

use super::load::{Content, Loaded, Text};
use super::{QuickLookView, State};
use crate::app::diff_dock::code::element::{CODE_FONT_SIZE, CODE_ROW_HEIGHT, code_font};
use crate::settings::components::{
    MODAL_PADDING, modal_backdrop, modal_card, modal_footer, secondary_button, solid_button,
    switch_blue, with_alpha,
};
use crate::terminal::LinkedFile;
use crate::theme::ColorPalette;
use crate::ui_primitives::{
    AccessibleControlExt as _, BODY, LABEL_SM, TITLE, dismiss_button, icon_button_frame,
};

const CARD_WIDTH: Pixels = px(780.);
const CARD_HEIGHT: Pixels = px(560.);
const CARD_MARGIN: Pixels = px(48.);
const CARD_RADIUS: Pixels = crate::app::constants::SETTINGS_CARD_RADIUS;
const ICON_SIZE: Pixels = px(28.);
const TURN_BUTTON: Pixels = px(32.);
const PROGRESS_WIDTH: Pixels = px(220.);
const PROGRESS_HEIGHT: Pixels = px(4.);
const DIGIT_WIDTH: f32 = 7.5;
const CUT_TEXT: &str = "Showing the start of the file. Use Open to see all of it.";

fn message(ui: ColorPalette, said: impl Into<SharedString>) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .p(MODAL_PADDING)
        .text_size(BODY)
        .text_center()
        .text_color(ui.text_muted_color)
        .child(div().max_w(px(480.)).child(said.into()))
}

fn progress_bar(ui: ColorPalette, share: f32) -> Div {
    div()
        .w(PROGRESS_WIDTH)
        .h(PROGRESS_HEIGHT)
        .rounded_full()
        .overflow_hidden()
        .bg(with_alpha(ui.text_color, 0.1))
        .child(
            div()
                .h_full()
                .w(gpui::relative(share.clamp(0., 1.)))
                .rounded_full()
                .bg(ui.accent_color),
        )
}

impl QuickLookView {
    fn render_text(&self, ui: ColorPalette, text: &Text) -> Div {
        let lines = text.lines.clone();
        let digits = lines.len().to_string().len() as f32;
        let gutter = px(digits * DIGIT_WIDTH + 28.);
        let rows = uniform_list(
            "quick-look-lines",
            lines.len(),
            move |shown: Range<usize>, _, _| {
                shown
                    .map(|index| {
                        div()
                            .flex()
                            .h(px(CODE_ROW_HEIGHT))
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .flex_none()
                                    .w(gutter)
                                    .pr(px(14.))
                                    .text_right()
                                    .text_color(with_alpha(ui.text_muted_color, 0.6))
                                    .child((index + 1).to_string()),
                            )
                            .child(div().flex_none().pr(px(16.)).child(lines[index].clone()))
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            },
        )
        .with_width_from_item(Some(text.widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&self.list)
        .flex_1()
        .min_h_0()
        .w_full();
        let cut = text.is_cut.then(|| {
            div()
                .flex_none()
                .px(MODAL_PADDING)
                .py(px(6.))
                .border_t_1()
                .border_color(ui.divider_color)
                .text_size(LABEL_SM)
                .text_color(ui.text_muted_color)
                .child(CUT_TEXT)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .py(px(8.))
                    .font(code_font())
                    .text_size(px(CODE_FONT_SIZE))
                    .line_height(px(CODE_ROW_HEIGHT))
                    .text_color(ui.text_color)
                    .child(rows),
            )
            .children(cut)
    }

    fn render_loaded(&self, ui: ColorPalette, loaded: &Loaded) -> Div {
        match &loaded.content {
            Content::Text(text) if text.lines.is_empty() => message(ui, "This file is empty."),
            Content::Text(text) => self.render_text(ui, text),
            Content::Folder => message(ui, "This is a folder. Use Open to see what's in it."),
            Content::Refused(reason) => message(ui, reason.clone()),
            Content::Image(image) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .child(
                    img(image.image.clone())
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::ScaleDown),
                ),
        }
    }

    fn render_turn(&self, ui: ColorPalette, forward: bool, cx: &Context<Self>) -> Stateful<Div> {
        let (id, label, icon) = if forward {
            ("quick-look-next", "Next file", "icons/chevron-right.svg")
        } else {
            (
                "quick-look-previous",
                "Previous file",
                "icons/chevron-left.svg",
            )
        };
        icon_button_frame(div().id(id), size(TURN_BUTTON, TURN_BUTTON), false)
            .absolute()
            .top_1_2()
            .mt(TURN_BUTTON / -2.)
            .map(|button| {
                if forward {
                    button.right(px(10.))
                } else {
                    button.left(px(10.))
                }
            })
            .bg(ui.surface_color)
            .border_1()
            .border_color(ui.divider_color)
            .accessible_control(Role::Button, label)
            .child(
                svg()
                    .path(icon)
                    .size(px(14.))
                    .flex_none()
                    .text_color(ui.text_color),
            )
            .on_activate(cx.listener(move |view, _, _, cx| view.turn(forward, cx)))
    }

    fn facts(&self) -> Vec<String> {
        let previewed = &self.files[self.shown];
        let mut facts = Vec::new();
        if self.files.len() > 1 {
            facts.push(format!("{} of {}", self.shown + 1, self.files.len()));
        }
        if let State::Shown(loaded) = &previewed.state {
            facts.extend(loaded.facts(&previewed.name));
        }
        if matches!(previewed.file, LinkedFile::OnItsHost(_)) {
            facts.push("Remote".to_owned());
        }
        facts
    }

    #[cfg(test)]
    pub(crate) fn told(&self) -> Vec<String> {
        let name = self.files[self.shown].name.to_string();
        std::iter::once(name).chain(self.facts()).collect()
    }

    #[cfg(test)]
    pub(crate) fn refusal(&self) -> Option<SharedString> {
        match &self.files[self.shown].state {
            State::Shown(loaded) => match &loaded.content {
                Content::Refused(reason) => Some(reason.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    fn render_header(&self, ui: ColorPalette, cx: &Context<Self>) -> Div {
        let previewed = &self.files[self.shown];
        let is_a_folder = matches!(&previewed.state, State::Shown(loaded)
            if matches!(loaded.content, Content::Folder));
        let icon = if is_a_folder {
            svg()
                .path("icons/folder.svg")
                .size(ICON_SIZE)
                .flex_none()
                .text_color(ui.text_muted_color)
                .into_any_element()
        } else {
            img(crate::file_icons::icon_path_for(
                crate::file_icons::file_icon_token(&previewed.name),
                crate::file_icons::IconVariant::for_ui(ui),
            ))
            .size(ICON_SIZE)
            .flex_none()
            .into_any_element()
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(MODAL_PADDING)
            .py(px(14.))
            .border_b_1()
            .border_color(ui.divider_color)
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(TITLE)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui.text_color)
                            .child(previewed.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(LABEL_SM)
                            .text_color(ui.text_muted_color)
                            .child(self.facts().join("  ·  ")),
                    ),
            )
            .child(
                dismiss_button(
                    "quick-look-close",
                    "Close",
                    ui.text_muted_color,
                    ui.text_color,
                )
                .on_activate(cx.listener(|view, _, window, cx| view.close(window, cx))),
            )
    }

    fn render_body(&self, ui: ColorPalette, cx: &Context<Self>) -> AnyElement {
        let content = match &self.files[self.shown].state {
            State::Waiting | State::Loading => message(ui, "Loading…"),
            State::Downloading(progress) => {
                message(ui, "Downloading…").child(progress_bar(ui, progress.share()))
            }
            State::Shown(loaded) => self.render_loaded(ui, loaded),
        };
        let turns = self.files.len() > 1 && self.pointer_moved;
        div()
            .id("quick-look-body")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(content)
            .when(turns, |body| {
                body.child(self.render_turn(ui, false, cx))
                    .child(self.render_turn(ui, true, cx))
            })
            .into_any_element()
    }
}

impl Render for QuickLookView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = crate::theme::active_palette();
        let room = window.viewport_size();
        let width = CARD_WIDTH.min(room.width - CARD_MARGIN);
        let height = CARD_HEIGHT.min(room.height - CARD_MARGIN);
        let footer = modal_footer()
            .flex_none()
            .pt(px(12.))
            .pb(px(12.))
            .border_t_1()
            .border_color(ui.divider_color)
            .child(secondary_button(
                "quick-look-done",
                "Close",
                ui,
                cx.listener(|view, _, window, cx| view.close(window, cx)),
            ))
            .child(
                solid_button("quick-look-open", "Open", switch_blue())
                    .on_activate(cx.listener(|view, _, window, cx| view.open(window, cx))),
            );
        let card = modal_card(
            "quick-look",
            width,
            CARD_RADIUS,
            ui,
            div()
                .h(height)
                .child(self.render_header(ui, cx))
                .child(self.render_body(ui, cx))
                .child(footer),
        )
        .role(Role::Dialog)
        .aria_label(self.files[self.shown].name.clone())
        .track_focus(&self.focus)
        .on_key_down(cx.listener(Self::handle_key_down))
        .on_mouse_move(cx.listener(|view, _, _, cx| {
            if !view.pointer_moved {
                view.pointer_moved = true;
                cx.notify();
            }
        }));
        modal_backdrop(
            "quick-look-backdrop",
            card,
            cx.listener(|view, _, window, cx| view.close(window, cx)),
        )
    }
}
