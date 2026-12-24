use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseMoveEvent, ParentElement, Pixels, Point, Role, ScrollStrategy,
    SharedString, Stateful, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window,
    deferred, div, px, svg, uniform_list,
};
use paneflow_api::methods::prompt::{OtherAnswer, PickItem, PromptAnswer, PromptKind, PromptSpec};

use super::{PendingPrompt, send_reply};
use crate::PaneFlowApp;
use crate::app::command_palette::matcher;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::compact_pick::{
    self, FIELD_MARGIN, GLYPH_SIZE, LINE_HEIGHT, LIST_PADDING, PAGE, ROW_HEIGHT, ROW_INSET,
};
use crate::ui_primitives::filter_field;
use crate::ui_primitives::interface_style::with_rounded_shape;
use crate::ui_primitives::quick_pick;

const PROMPT_WIDTH: f32 = 560.;
const PROMPT_TOP_MARGIN: f32 = 96.;
const PROMPT_MARGIN: f32 = 12.;
const PROMPT_MAX_ROWS: usize = 14;
const PROMPT_HEADER: f32 = HEADER_TOP + 3. * LINE_HEIGHT + HEADER_GAP;
const QUESTION_MAX_HEIGHT: f32 = 120.;
const BODY_MAX_HEIGHT: f32 = 160.;
const DETAIL_MAX_WIDTH: f32 = 200.;
const HEADER_GAP: f32 = 2.;
const HEADER_TOP: f32 = 10.;
const PICK_PLACEHOLDER: &str = "Filter…";
const SECRET_PLACEHOLDER: &str = "Password or passphrase";
const DEFAULT_CONFIRM: &str = "Confirm";
const NO_ITEMS: &str = "No items";
const NO_MATCHING_ITEM: &str = "No matching item";
const PROMPT_LIST_LABEL: &str = "Choices";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RowKind {
    Item(usize),
    Other(String),
    Confirm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptRow {
    pub(crate) kind: RowKind,
    pub(crate) label: String,
    pub(crate) highlights: Vec<Range<usize>>,
    pub(crate) subtitle: Option<String>,
    pub(crate) detail: Option<String>,
    pub(crate) icon: Option<String>,
}

impl PromptRow {
    fn plain(kind: RowKind, label: String) -> Self {
        Self {
            kind,
            label,
            highlights: Vec::new(),
            subtitle: None,
            detail: None,
            icon: None,
        }
    }
}

pub(crate) fn icon_path(name: &str) -> Option<&'static str> {
    Some(match name {
        "document" => "icons/file-text.svg",
        "folder" => "icons/folder.svg",
        "branch" => "icons/git-branch.svg",
        "terminal" => "icons/terminal.svg",
        "code" => "icons/code.svg",
        "server" => "icons/server.svg",
        "database" => "icons/database.svg",
        "package" => "icons/package.svg",
        "globe" => "icons/world.svg",
        "link" => "icons/palette/link-square-02.svg",
        "person" => "icons/prompt/person.svg",
        "tag" => "icons/prompt/tag.svg",
        "clock" => "icons/clock.svg",
        "star" => "icons/prompt/star.svg",
        "gear" => "icons/settings.svg",
        "plus" => "icons/plus.svg",
        _ => return None,
    })
}

fn quoted_use(text: &str) -> String {
    format!("Use \u{201c}{text}\u{201d}")
}

pub(crate) fn input_rows(spec: &PromptSpec, typed: &str) -> Vec<PromptRow> {
    let label = spec.confirm.clone().unwrap_or_else(|| quoted_use(typed));
    vec![PromptRow::plain(RowKind::Confirm, label)]
}

pub(crate) fn secret_rows(spec: &PromptSpec) -> Vec<PromptRow> {
    let label = spec
        .confirm
        .clone()
        .unwrap_or_else(|| DEFAULT_CONFIRM.to_string());
    vec![PromptRow::plain(RowKind::Confirm, label)]
}

fn one_line(text: &str) -> String {
    super::plain_text(text).replace('\n', " ")
}

fn item_row(index: usize, item: &PickItem, highlights: Vec<Range<usize>>) -> PromptRow {
    PromptRow {
        kind: RowKind::Item(index),
        label: one_line(item.title()),
        highlights,
        subtitle: item.subtitle().map(one_line),
        detail: item.detail().map(one_line),
        icon: item.icon().map(str::to_string),
    }
}

pub(crate) fn pick_rows(spec: &PromptSpec, query: &str) -> Vec<PromptRow> {
    let query = query.trim();
    let items = spec.items();
    let mut ranked: Vec<(matcher::Rank, PromptRow)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let keywords = [Some(item.id()), item.detail()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        let title = one_line(item.title());
        let subtitle = item.subtitle().map(one_line);
        let Some(matched) = matcher::match_entry(&title, subtitle.as_deref(), &keywords, query)
        else {
            continue;
        };
        ranked.push((matched.rank, item_row(index, item, matched.highlights)));
    }
    if !query.is_empty()
        && let Some(best) = ranked
            .iter()
            .enumerate()
            .min_by_key(|(position, (rank, _))| (*rank, *position))
            .map(|(position, _)| position)
    {
        let promoted = ranked.remove(best);
        ranked.insert(0, promoted);
    }
    let mut rows: Vec<PromptRow> = ranked.into_iter().map(|(_, row)| row).collect();
    if spec.allow_other()
        && !query.is_empty()
        && !items
            .iter()
            .any(|item| item.id() == query || item.title() == query)
    {
        rows.push(PromptRow::plain(
            RowKind::Other(query.to_string()),
            quoted_use(query),
        ));
    }
    if spec.multiple() {
        rows.push(PromptRow::plain(
            RowKind::Confirm,
            spec.confirm
                .clone()
                .unwrap_or_else(|| DEFAULT_CONFIRM.to_string()),
        ));
    }
    rows
}

pub(crate) fn answer_for(
    spec: &PromptSpec,
    row: &RowKind,
    typed: &str,
    ticked: &[bool],
) -> Option<PromptAnswer> {
    match (spec.kind, row) {
        (PromptKind::Input | PromptKind::Secret, RowKind::Confirm) => {
            Some(PromptAnswer::Text(typed.to_string()))
        }
        (PromptKind::Pick, RowKind::Item(index)) if !spec.multiple() => spec
            .items()
            .get(*index)
            .map(|item| PromptAnswer::Text(item.id().to_string())),
        (PromptKind::Pick, RowKind::Other(text)) => {
            Some(PromptAnswer::Other(OtherAnswer { text: text.clone() }))
        }
        (PromptKind::Pick, RowKind::Confirm) if spec.multiple() => Some(PromptAnswer::Ids(
            spec.items()
                .iter()
                .zip(ticked)
                .filter(|(_, ticked)| **ticked)
                .map(|(item, _)| item.id().to_string())
                .collect(),
        )),
        _ => None,
    }
}

pub(crate) struct ShownPrompt {
    pub(crate) prompt: PendingPrompt,
    pub(crate) selected: usize,
    pub(crate) ticked: Vec<bool>,
    pub(crate) rows: Rc<Vec<PromptRow>>,
    pub(crate) query: String,
    pub(crate) generation: u64,
    pub(crate) filtering: bool,
    pub(crate) scroll: UniformListScrollHandle,
    pub(crate) pointer: Point<Pixels>,
    pub(crate) return_focus: crate::FocusReturn,
}

impl ShownPrompt {
    fn ticked_count(&self) -> usize {
        self.ticked.iter().filter(|ticked| **ticked).count()
    }

    fn has_items_shown(&self) -> bool {
        self.rows
            .iter()
            .any(|row| matches!(row.kind, RowKind::Item(_) | RowKind::Other(_)))
    }

    fn row_state(&self, index: usize, row: &PromptRow) -> RowState {
        let multiple = self.prompt.spec.multiple();
        RowState {
            selected: index == self.selected,
            count: self.rows.len(),
            ticked: match row.kind {
                RowKind::Item(item) => {
                    let ticked = self.ticked.get(item).copied().unwrap_or(false);
                    (multiple || ticked).then_some(ticked)
                }
                RowKind::Other(_) | RowKind::Confirm => None,
            },
            trailing: match row.kind {
                RowKind::Confirm if multiple => Some(format!("{} selected", self.ticked_count())),
                _ => row.detail.clone(),
            },
        }
    }
}

pub(crate) struct RowState {
    pub(crate) selected: bool,
    pub(crate) count: usize,
    pub(crate) ticked: Option<bool>,
    pub(crate) trailing: Option<String>,
}

fn row_description(row: &PromptRow, trailing: Option<&str>) -> Option<String> {
    let parts: Vec<&str> = [row.subtitle.as_deref(), trailing]
        .into_iter()
        .flatten()
        .filter(|part| !part.trim().is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

pub(crate) fn prompt_option(
    index: usize,
    row: &PromptRow,
    state: RowState,
    ui: crate::theme::ColorPalette,
    on_press: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let ticked = state.ticked;
    let option = quick_pick::PickOption::new(row.label.clone(), index, state.count)
        .selected(state.selected)
        .description(row_description(row, state.trailing.as_deref()))
        .checked(ticked);
    let label = compact_pick::label(row.label.clone(), &row.highlights, ui);
    compact_pick::row(
        SharedString::from(format!("prompt-row-{index}")),
        option,
        ui,
    )
    .on_activate(on_press)
    .when_some(row.icon.as_deref().and_then(icon_path), |element, icon| {
        element.child(
            svg()
                .relative()
                .flex_none()
                .size(px(GLYPH_SIZE))
                .path(icon)
                .text_color(ui.text_muted_color),
        )
    })
    .map(|element| match &row.subtitle {
        None => element.child(label),
        Some(subtitle) => element.child(label.flex_initial()).child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .overflow_x_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(ui.text_muted_color)
                .child(SharedString::from(subtitle.clone())),
        ),
    })
    .when_some(state.trailing, |row, value| {
        row.child(
            div()
                .relative()
                .flex_none()
                .max_w(px(DETAIL_MAX_WIDTH))
                .overflow_x_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(ui.text_muted_color)
                .child(SharedString::from(value)),
        )
    })
    .when(ticked == Some(true), |row| {
        row.child(
            svg()
                .relative()
                .flex_none()
                .size(px(13.))
                .path("icons/check.svg")
                .text_color(ui.text_color),
        )
    })
}

fn body_room(has_body: bool) -> f32 {
    if has_body {
        BODY_MAX_HEIGHT + HEADER_GAP
    } else {
        0.
    }
}

pub(crate) fn list_height(rows: usize, viewport_height: f32, has_body: bool) -> Pixels {
    let room =
        viewport_height - PROMPT_TOP_MARGIN - PROMPT_MARGIN - PROMPT_HEADER - body_room(has_body);
    px(ROW_HEIGHT) * rows.min(compact_pick::whole_rows(px(room), PROMPT_MAX_ROWS)) as f32
}

impl PaneFlowApp {
    pub(crate) fn prompt_may_show(&self) -> bool {
        !self.command_palette_open && self.file_finder.is_none()
    }

    pub(crate) fn show_next_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompts.shown.is_some() || !self.prompt_may_show() {
            return;
        }
        let Some(prompt) =
            super::next_prompt(&self.prompts.pending, self.prompts.activated, None).cloned()
        else {
            if let Some(origin) = self.prompts.return_focus.take() {
                self.return_focus(&origin, window, cx);
            }
            return;
        };
        if self.prompts.activated == Some(prompt.id) {
            self.prompts.activated = None;
        }
        let return_focus = self
            .prompts
            .return_focus
            .take()
            .unwrap_or_else(|| crate::FocusReturn::capture(window, cx));
        let spec = prompt.spec.clone();
        let value = spec.value.clone().unwrap_or_default();
        let placeholder = match spec.kind {
            PromptKind::Input => spec.placeholder.clone().unwrap_or_default(),
            PromptKind::Secret => spec
                .placeholder
                .clone()
                .unwrap_or_else(|| SECRET_PLACEHOLDER.to_string()),
            PromptKind::Pick => spec
                .placeholder
                .clone()
                .unwrap_or_else(|| PICK_PLACEHOLDER.to_string()),
        };
        for item in spec.items() {
            if let Some(icon) = item.icon()
                && icon_path(icon).is_none()
            {
                self.prompts.warn_unknown_icon(icon);
            }
        }
        let rows = match spec.kind {
            PromptKind::Input => input_rows(&spec, &value),
            PromptKind::Pick => pick_rows(&spec, ""),
            PromptKind::Secret => secret_rows(&spec),
        };
        self.prompts.shown = Some(ShownPrompt {
            ticked: spec.items().iter().map(PickItem::selected).collect(),
            prompt,
            selected: 0,
            rows: Rc::new(rows),
            query: String::new(),
            generation: 0,
            filtering: false,
            scroll: UniformListScrollHandle::new(),
            pointer: window.mouse_position(),
            return_focus,
        });
        self.prompt_input.update(cx, |input, cx| {
            input.set_masked(spec.kind == PromptKind::Secret, cx);
            input.set_placeholder(placeholder, cx);
            input.set_value(value, cx);
            input.settle_caret_trail();
        });
        self.suggest_prompt_row(cx);
        let focus = self.prompt_input.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn prompt_query_changed(&mut self, cx: &mut Context<Self>) {
        if self.prompt_input.read(cx).is_masked() {
            cx.notify();
            return;
        }
        let typed = self.prompt_input.read(cx).value();
        let Some(shown) = self.prompts.shown.as_mut() else {
            return;
        };
        if shown.query == typed {
            return;
        }
        shown.query = typed.clone();
        shown.selected = 0;
        shown.scroll.scroll_to_item(0, ScrollStrategy::Top);
        let spec = shown.prompt.spec.clone();
        if spec.kind == PromptKind::Input {
            shown.rows = Rc::new(input_rows(&spec, &typed));
            self.suggest_prompt_row(cx);
            cx.notify();
            return;
        }
        shown.generation = shown.generation.wrapping_add(1);
        shown.filtering = true;
        let generation = shown.generation;
        let id = shown.prompt.id;
        cx.notify();
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let rows = smol::unblock(move || filter_off_thread(&spec, &typed)).await;
                let _ = this.update(cx, |app, cx| {
                    let Some(shown) = app.prompts.shown.as_mut() else {
                        return;
                    };
                    if shown.prompt.id != id || shown.generation != generation {
                        return;
                    }
                    shown.filtering = false;
                    shown.rows = Rc::new(rows);
                    app.suggest_prompt_row(cx);
                    cx.notify();
                });
            },
        )
        .detach();
    }

    fn finish_prompt(&mut self, answer: Option<PromptAnswer>, cx: &mut Context<Self>) {
        let Some(prompt) = self.prompts.close_shown() else {
            return;
        };
        self.prompts
            .pending
            .retain(|pending| pending.id != prompt.id);
        send_reply(prompt.id, prompt.token, answer);
        self.forget_typed_secret(cx);
        cx.notify();
    }

    pub(crate) fn forget_typed_secret(&mut self, cx: &mut Context<Self>) {
        if self.prompts.shown.is_none() && self.prompt_input.read(cx).is_masked() {
            self.prompt_input
                .update(cx, |input, cx| input.set_masked(false, cx));
        }
    }

    pub(crate) fn cancel_prompt(&mut self, cx: &mut Context<Self>) {
        self.finish_prompt(None, cx);
    }

    fn select_prompt_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(shown) = self.prompts.shown.as_mut() {
            shown.selected = index;
            shown.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            self.suggest_prompt_row(cx);
            cx.notify();
        }
    }

    fn selected_prompt_item(&self) -> Option<SharedString> {
        let shown = self.prompts.shown.as_ref()?;
        let row = shown.rows.get(shown.selected)?;
        matches!(row.kind, RowKind::Item(_)).then(|| row.label.clone().into())
    }

    fn suggest_prompt_row(&mut self, cx: &mut Context<Self>) {
        let completion = self.selected_prompt_item();
        self.prompt_input
            .update(cx, |input, cx| input.set_completion(completion, cx));
    }

    fn complete_prompt_row(&mut self, cx: &mut Context<Self>) {
        if let Some(label) = self.selected_prompt_item() {
            self.prompt_input
                .update(cx, |input, cx| input.set_value(label, cx));
        }
    }

    fn point_at_prompt_row(
        &mut self,
        index: usize,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(shown) = self.prompts.shown.as_mut() else {
            return;
        };
        let moved = std::mem::replace(&mut shown.pointer, pointer) != pointer;
        if moved && shown.selected != index {
            self.select_prompt_row(index, cx);
        }
    }

    pub(crate) fn activate_prompt_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let typed = self.prompt_input.read(cx).value();
        let Some(shown) = self.prompts.shown.as_mut() else {
            return;
        };
        let Some(row) = shown.rows.get(index).map(|row| row.kind.clone()) else {
            return;
        };
        shown.selected = index;
        let spec = shown.prompt.spec.clone();
        if let RowKind::Item(item) = row
            && spec.multiple()
        {
            if let Some(ticked) = shown.ticked.get_mut(item) {
                *ticked = !*ticked;
            }
            cx.notify();
            return;
        }
        let answer = answer_for(&spec, &row, &typed, &shown.ticked);
        if answer.is_some() {
            self.finish_prompt(answer, cx);
        }
    }

    pub(crate) fn confirm_prompt(&mut self, cx: &mut Context<Self>) {
        let typed = self.prompt_input.read(cx).value();
        let Some(shown) = self.prompts.shown.as_ref() else {
            return;
        };
        let answer = answer_for(&shown.prompt.spec, &RowKind::Confirm, &typed, &shown.ticked);
        if answer.is_some() {
            self.finish_prompt(answer, cx);
        }
    }

    pub(crate) fn handle_prompt_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((len, selected)) = self
            .prompts
            .shown
            .as_ref()
            .map(|shown| (shown.rows.len(), shown.selected))
        else {
            return;
        };
        let last = len.saturating_sub(1);
        match event.keystroke.key.as_str() {
            "escape" => self.cancel_prompt(cx),
            "enter" if event.keystroke.modifiers.secondary(cx) => self.confirm_prompt(cx),
            "enter" if selected < len => self.activate_prompt_row(selected, cx),
            "enter" => {}
            "tab" => self.complete_prompt_row(cx),
            "up" => self.select_prompt_row(selected.saturating_sub(1), cx),
            "down" => self.select_prompt_row((selected + 1).min(last), cx),
            "pageup" => self.select_prompt_row(selected.saturating_sub(PAGE), cx),
            "pagedown" => self.select_prompt_row((selected + PAGE).min(last), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_prompt_row(
        &self,
        index: usize,
        row: &PromptRow,
        shown: &ShownPrompt,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        prompt_option(
            index,
            row,
            shown.row_state(index, row),
            ui,
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.activate_prompt_row(index, cx);
                cx.stop_propagation();
            }),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            this.point_at_prompt_row(index, event.position, cx);
        }))
        .into_any_element()
    }

    fn render_prompt_header(
        &self,
        shown: &ShownPrompt,
        ui: crate::theme::ColorPalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self.prompt_input.read(cx).focus_handle.clone();
        let focused = focus.is_focused(window);
        let has_query = !self.prompt_input.read(cx).value().is_empty();
        let title = shown.prompt.spec.title.clone();
        let field = filter_field(
            "prompt-field",
            "prompt-field-clear",
            SharedString::from(title.replace('\n', " ")),
            ui,
            compact_pick::field_style(),
            focused,
            has_query,
            true,
            None,
            self.prompt_input.clone(),
            cx.listener(|this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.prompt_input.update(cx, |input, cx| input.clear(cx));
                let focus = this.prompt_input.read(cx).focus_handle.clone();
                window.focus(&focus, cx);
            }),
        )
        .flex_none()
        .m(px(FIELD_MARGIN))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
            cx.stop_propagation();
        });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(HEADER_GAP))
                    .px(px(FIELD_MARGIN + ROW_INSET))
                    .pt(px(HEADER_TOP))
                    .child(
                        div()
                            .id("prompt-question")
                            .max_h(px(QUESTION_MAX_HEIGHT))
                            .overflow_y_scroll()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui.text_color)
                            .child(SharedString::from(title)),
                    )
                    .when_some(shown.prompt.spec.body.clone(), |header, body| {
                        header.child(
                            div()
                                .id("prompt-body")
                                .max_h(px(BODY_MAX_HEIGHT))
                                .overflow_y_scroll()
                                .text_color(ui.text_color)
                                .child(SharedString::from(body)),
                        )
                    })
                    .child(
                        div()
                            .text_color(ui.text_muted_color)
                            .overflow_x_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(SharedString::from(
                                self.prompt_origin_line(&shown.prompt, cx),
                            )),
                    ),
            )
            .child(field)
            .into_any_element()
    }

    pub(crate) fn render_prompt(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        with_rounded_shape(|| self.build_prompt(window, cx))
    }

    fn build_prompt(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let Some(shown) = self.prompts.shown.as_ref() else {
            return div().into_any_element();
        };
        let header = self.render_prompt_header(shown, ui, window, cx);
        let rows = shown.rows.clone();
        let empty =
            (shown.prompt.spec.kind == PromptKind::Pick && !shown.has_items_shown()).then(|| {
                if shown.prompt.spec.items().is_empty() {
                    NO_ITEMS
                } else {
                    NO_MATCHING_ITEM
                }
            });
        let list = div()
            .flex()
            .flex_col()
            .children(empty.map(|message| compact_pick::notice("prompt-empty", message, ui)))
            .when(!rows.is_empty(), |list| {
                let items = rows.clone();
                list.child(
                    quick_pick::list_box("prompt-options", PROMPT_LIST_LABEL).child(
                        uniform_list(
                            "prompt-list",
                            rows.len(),
                            cx.processor(move |this, range: Range<usize>, _, cx| {
                                let Some(shown) = this.prompts.shown.as_ref() else {
                                    return Vec::new();
                                };
                                range
                                    .filter_map(|index| {
                                        let row = items.get(index)?;
                                        Some(with_rounded_shape(|| {
                                            this.render_prompt_row(index, row, shown, ui, cx)
                                        }))
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .w_full()
                        .h(list_height(
                            rows.len(),
                            f32::from(window.viewport_size().height),
                            shown.prompt.spec.body.is_some(),
                        ))
                        .track_scroll(&shown.scroll),
                    ),
                )
            })
            .into_any_element();
        let panel = prompt_group(
            compact_pick::panel(
                "prompt",
                compact_pick::width_within(PROMPT_WIDTH, window.viewport_size(), PROMPT_MARGIN),
                ui,
            ),
            &shown.prompt.spec,
            self.prompt_origin_line(&shown.prompt, cx),
        )
        .on_key_down(cx.listener(Self::handle_prompt_key_down))
        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.cancel_prompt(cx)))
        .child(header)
        .child(
            div()
                .flex_none()
                .px(px(LIST_PADDING))
                .pb(px(LIST_PADDING))
                .child(list),
        );
        deferred(
            div()
                .id("prompt-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(PROMPT_TOP_MARGIN))
                .child(panel),
        )
        .with_priority(7)
        .into_any_element()
    }
}

pub(crate) fn prompt_group(
    panel: Stateful<Div>,
    spec: &PromptSpec,
    origin: String,
) -> Stateful<Div> {
    let description = spec
        .body
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(origin.as_str()))
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    panel
        .role(Role::Group)
        .aria_label(SharedString::from(one_line(&spec.title)))
        .aria_description(SharedString::from(description))
}

fn filter_off_thread(spec: &Arc<PromptSpec>, typed: &str) -> Vec<PromptRow> {
    pick_rows(spec, typed)
}

#[cfg(test)]
impl PaneFlowApp {
    pub(crate) fn shown_prompt_rows(&self) -> Vec<String> {
        self.prompts
            .shown
            .as_ref()
            .map(|shown| shown.rows.iter().map(|row| row.label.clone()).collect())
            .unwrap_or_default()
    }

    pub(crate) fn shown_prompt_title(&self, cx: &gpui::App) -> Option<(String, String)> {
        self.prompts.shown.as_ref().map(|shown| {
            (
                shown.prompt.spec.title.clone(),
                self.prompt_origin_line(&shown.prompt, cx),
            )
        })
    }

    pub(crate) fn shown_prompt_filtering(&self) -> bool {
        self.prompts
            .shown
            .as_ref()
            .is_some_and(|shown| shown.filtering)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(items: serde_json::Value, extra: serde_json::Value) -> PromptSpec {
        let mut spec = serde_json::json!({"kind": "pick", "title": "Project", "items": items});
        if let (Some(spec), Some(extra)) = (spec.as_object_mut(), extra.as_object()) {
            spec.extend(extra.clone());
        }
        serde_json::from_value(spec).unwrap()
    }

    fn exposed<E: gpui::Element>(element: &E) -> gpui::accesskit::Node {
        let role = element
            .a11y_role()
            .expect("the element exposes an accessibility role");
        let mut node = gpui::accesskit::Node::new(role);
        element.write_a11y_info(&mut node);
        node
    }

    fn exposed_rows(
        spec: &PromptSpec,
        query: &str,
        selected: usize,
        ticked: &[bool],
    ) -> Vec<gpui::accesskit::Node> {
        let shown = ShownPrompt {
            prompt: PendingPrompt {
                id: 1,
                spec: Arc::new(spec.clone()),
                origin: None,
                asked_at: std::time::Instant::now(),
                token: None,
            },
            selected,
            ticked: ticked.to_vec(),
            rows: Rc::new(pick_rows(spec, query)),
            query: query.to_string(),
            generation: 0,
            filtering: false,
            scroll: UniformListScrollHandle::new(),
            pointer: Point::default(),
            return_focus: crate::FocusReturn::default(),
        };
        shown
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                exposed(&prompt_option(
                    index,
                    row,
                    shown.row_state(index, row),
                    crate::theme::active_palette(),
                    |_, _, _| {},
                ))
            })
            .collect()
    }

    fn allow_or_deny_prompt() -> PromptSpec {
        serde_json::from_value(serde_json::json!({
            "kind": "pick",
            "title": "Publish the release now?",
            "body": "Tag: v1\nTarget: main",
            "items": [{"id": "allow", "title": "Allow"}, {"id": "deny", "title": "Deny"}],
        }))
        .unwrap()
    }

    #[test]
    fn a_two_option_prompt_exposes_allow_and_deny_as_options_a_press_answers() {
        use gpui::accesskit::{Action, Role};
        let spec = allow_or_deny_prompt();
        let rows = pick_rows(&spec, "");
        for selected in [0, 1] {
            let nodes = exposed_rows(&spec, "", selected, &[false, false]);
            let seen: Vec<_> = nodes
                .iter()
                .map(|node| {
                    (
                        node.role(),
                        node.label(),
                        node.is_selected(),
                        node.position_in_set(),
                        node.size_of_set(),
                    )
                })
                .collect();
            assert_eq!(
                seen,
                [
                    (
                        Role::ListBoxOption,
                        Some("Allow"),
                        Some(selected == 0),
                        Some(1),
                        Some(2)
                    ),
                    (
                        Role::ListBoxOption,
                        Some("Deny"),
                        Some(selected == 1),
                        Some(2),
                        Some(2)
                    ),
                ]
            );
            assert!(
                nodes.iter().all(|node| node.supports_action(Action::Click)),
                "an accessibility press answers like Return"
            );
            assert!(nodes.iter().all(|node| node.toggled().is_none()));
        }
        assert_eq!(
            answer_for(&spec, &rows[1].kind, "", &[false, false]),
            Some(PromptAnswer::Text("deny".into()))
        );
        let group = exposed(&prompt_group(
            div().id("prompt"),
            &spec,
            "Asked by an agent in gsh".into(),
        ));
        assert_eq!(group.role(), Role::Group);
        assert_eq!(group.label(), Some(spec.title.as_str()));
        assert_eq!(
            group.description(),
            Some("Tag: v1\nTarget: main\nAsked by an agent in gsh")
        );
        let list = exposed(&quick_pick::list_box("prompt-options", PROMPT_LIST_LABEL));
        assert_eq!(list.role(), Role::ListBox);
        assert_eq!(list.label(), Some(PROMPT_LIST_LABEL));
    }

    #[test]
    fn a_filtered_prompt_numbers_its_options_among_the_rows_it_keeps() {
        let spec = pick(
            serde_json::json!(["api", {"id": "web", "title": "Website", "subtitle": "Next.js", "detail": "3 days"}, "docs"]),
            serde_json::json!({"multiple": true, "confirm": "Open"}),
        );
        let nodes = exposed_rows(&spec, "web", 0, &[true, true, false]);
        let seen: Vec<_> = nodes
            .iter()
            .map(|node| {
                (
                    node.label(),
                    node.position_in_set(),
                    node.size_of_set(),
                    node.is_selected(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                (Some("Website"), Some(1), Some(2), Some(true)),
                (Some("Open"), Some(2), Some(2), Some(false)),
            ]
        );
        assert_eq!(nodes[0].description(), Some("Next.js, 3 days"));
        assert_eq!(nodes[0].toggled(), Some(gpui::accesskit::Toggled::True));
        assert_eq!(nodes[1].description(), Some("2 selected"));
        assert_eq!(nodes[1].toggled(), None);
        let empty = exposed(&compact_pick::notice(
            "prompt-empty",
            NO_MATCHING_ITEM,
            crate::theme::active_palette(),
        ));
        assert_eq!(empty.role(), gpui::accesskit::Role::Label);
        assert_eq!(empty.label(), Some(NO_MATCHING_ITEM));
    }

    #[test]
    fn items_keep_their_order_show_their_fields_and_filter_with_the_palette_matcher() {
        let spec = pick(
            serde_json::json!(["api", {"id": "web", "title": "Website", "subtitle": "Next.js", "icon": "globe", "detail": "3 days"}]),
            serde_json::json!({}),
        );
        let rows = pick_rows(&spec, "");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, "api");
        assert_eq!(rows[1].label, "Website");
        assert_eq!(rows[1].subtitle.as_deref(), Some("Next.js"));
        assert_eq!(rows[1].detail.as_deref(), Some("3 days"));
        assert_eq!(rows[1].icon.as_deref(), Some("globe"));
        let filtered = pick_rows(&spec, "web");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].kind, RowKind::Item(1));
        assert_eq!(filtered[0].highlights, vec![0..3]);
        assert!(pick_rows(&spec, "zzz").is_empty());
    }

    #[test]
    fn a_single_pick_answers_the_id_and_typed_text_only_with_allow_other() {
        let spec = pick(
            serde_json::json!(["api", "web"]),
            serde_json::json!({"allow_other": true}),
        );
        assert_eq!(
            answer_for(&spec, &RowKind::Item(1), "", &[false, false]),
            Some(PromptAnswer::Text("web".into()))
        );
        let rows = pick_rows(&spec, "cli");
        assert_eq!(
            rows.last().map(|row| row.label.as_str()),
            Some("Use \u{201c}cli\u{201d}")
        );
        assert_eq!(
            answer_for(&spec, &rows[0].kind, "cli", &[false, false]),
            Some(PromptAnswer::Other(OtherAnswer { text: "cli".into() }))
        );
        assert!(
            !pick_rows(&spec, "api")
                .iter()
                .any(|row| matches!(row.kind, RowKind::Other(_))),
            "typed text that names an item is that item"
        );
        let closed = pick(serde_json::json!(["api"]), serde_json::json!({}));
        assert!(pick_rows(&closed, "cli").is_empty());
    }

    #[test]
    fn a_multiple_pick_sends_the_ticked_ids_in_item_order_and_an_empty_list_when_none() {
        let spec = pick(
            serde_json::json!(["a", {"id": "b", "selected": true}, "c"]),
            serde_json::json!({"multiple": true, "confirm": "Open"}),
        );
        let rows = pick_rows(&spec, "");
        assert_eq!(
            rows.last()
                .map(|row| (row.kind.clone(), row.label.as_str())),
            Some((RowKind::Confirm, "Open"))
        );
        assert_eq!(
            answer_for(&spec, &RowKind::Confirm, "", &[true, false, true]),
            Some(PromptAnswer::Ids(vec!["a".into(), "c".into()]))
        );
        assert_eq!(
            answer_for(&spec, &RowKind::Confirm, "", &[false, false, false]),
            Some(PromptAnswer::Ids(Vec::new()))
        );
        assert_eq!(answer_for(&spec, &RowKind::Item(0), "", &[false; 3]), None);
        assert!(spec.items()[1].selected());
    }

    #[test]
    fn an_input_sends_the_typed_text_unchanged_and_labels_its_row_with_it() {
        let spec: PromptSpec =
            serde_json::from_value(serde_json::json!({"kind": "input", "title": "Name"})).unwrap();
        assert_eq!(
            input_rows(&spec, " a b ")[0].label,
            "Use \u{201c} a b \u{201d}"
        );
        assert_eq!(
            answer_for(&spec, &RowKind::Confirm, " a b ", &[]),
            Some(PromptAnswer::Text(" a b ".into()))
        );
        assert_eq!(
            answer_for(&spec, &RowKind::Confirm, "", &[]),
            Some(PromptAnswer::Text(String::new()))
        );
        let labelled: PromptSpec = serde_json::from_value(
            serde_json::json!({"kind": "input", "title": "Name", "confirm": "Create branch"}),
        )
        .unwrap();
        assert_eq!(input_rows(&labelled, "x")[0].label, "Create branch");
    }

    #[test]
    fn every_documented_icon_has_an_asset_and_others_have_none() {
        for name in paneflow_api::methods::prompt::ICONS {
            let path = icon_path(name).unwrap_or_else(|| panic!("{name} has no icon"));
            assert!(
                crate::assets::Assets::get(path).is_some(),
                "{path} is embedded"
            );
        }
        assert_eq!(icon_path("rocket-ship"), None);
    }

    #[test]
    fn the_list_never_runs_past_the_bottom_of_the_smallest_window() {
        let chrome = PROMPT_TOP_MARGIN + PROMPT_HEADER + compact_pick::CHROME_HEIGHT;
        assert_eq!(list_height(3, 1000., false), px(3. * ROW_HEIGHT));
        assert_eq!(
            list_height(2_000, 1000., false),
            px(PROMPT_MAX_ROWS as f32 * ROW_HEIGHT)
        );
        let short = f32::from(list_height(2_000, 500., false));
        assert!(short + chrome <= 500.);
        assert_eq!(
            list_height(2_000, 100., false),
            px(ROW_HEIGHT),
            "one row stays reachable"
        );
        let with_body = f32::from(list_height(3, 500., true));
        assert!(with_body + chrome + body_room(true) <= 500.);
        assert_eq!(
            list_height(3, 500., true),
            px(3. * ROW_HEIGHT),
            "a permission's three choices still fit the smallest window under its input"
        );
    }

    #[test]
    fn two_thousand_items_filter_to_their_matches() {
        let items: Vec<String> = (0..2_000).map(|index| format!("item-{index}")).collect();
        let spec = pick(serde_json::json!(items), serde_json::json!({}));
        assert_eq!(pick_rows(&spec, "").len(), 2_000);
        let rows = pick_rows(&spec, "item-1999");
        assert_eq!(rows[0].label, "item-1999");
    }
}
