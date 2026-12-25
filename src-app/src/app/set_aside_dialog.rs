use std::collections::VecDeque;
use std::path::Path;

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, FocusHandle, InteractiveElement,
    KeyDownEvent, ParentElement, Pixels, SharedString, Styled, Window, accesskit::Role, div,
    prelude::*, px,
};

use crate::PaneFlowApp;
use crate::app::files_sidebar::open_with::{reveal_in_file_manager, reveal_label};
use crate::app::layout_bridge::client::LayoutNotice;
use crate::settings::components::{
    MODAL_PADDING, confirmation_list, confirmation_warning, menu_panel, modal_backdrop, modal_card,
    modal_footer, modal_header, modal_key, secondary_button, solid_button, switch_blue,
};
use crate::theme::ColorPalette;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::{BODY, LABEL_SM};

const DIALOG_WIDTH: Pixels = px(520.);
const CARD_RADIUS: Pixels = crate::app::constants::PANE_CARD_RADIUS;
const LABEL_WIDTH: Pixels = px(48.);
const ROW_LINE_HEIGHT: Pixels = px(18.);
const PROGRAMS_HEIGHT: Pixels = px(200.);
const VALUE_FONT: &str = "Geist Mono";

pub(crate) struct SetAsideDialog {
    notices: VecDeque<LayoutNotice>,
    focus: FocusHandle,
    focused: bool,
    return_focus: crate::FocusReturn,
}

impl SetAsideDialog {
    pub(crate) fn new(focus: FocusHandle) -> Self {
        Self {
            notices: VecDeque::new(),
            focus,
            focused: false,
            return_focus: crate::FocusReturn::default(),
        }
    }

    pub(crate) fn tell(&mut self, notice: LayoutNotice) {
        self.notices.push_back(notice);
    }

    pub(crate) fn shown(&self) -> Option<&LayoutNotice> {
        self.notices.front()
    }
}

impl PaneFlowApp {
    fn close_set_aside_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = &mut self.set_aside_dialog;
        dialog.notices.pop_front();
        if dialog.notices.is_empty() {
            dialog.focused = false;
            let return_focus = std::mem::take(&mut dialog.return_focus);
            self.return_focus(&return_focus, window, cx);
        }
        cx.notify();
    }

    fn copy_set_aside_paths(&mut self, cx: &mut Context<Self>) {
        let Some(notice) = self.set_aside_dialog.shown() else {
            return;
        };
        let paths: Vec<String> = notice
            .told
            .files
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        crate::user_clipboard::copy(cx, ClipboardItem::new_string(paths.join("\n")));
        self.show_toast("Path copied to the clipboard", cx);
    }

    fn reveal_set_aside_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self
            .set_aside_dialog
            .shown()
            .and_then(|notice| notice.told.files.first().cloned())
        else {
            return;
        };
        let revealed = cx.background_spawn(reveal_in_file_manager(path));
        cx.spawn(async move |this, cx| {
            if let Err(message) = revealed.await {
                let _ = this.update(cx, |app, cx| app.show_toast(message, cx));
            }
        })
        .detach();
    }

    fn handle_set_aside_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if modal_key(event).is_some() {
            self.close_set_aside_dialog(window, cx);
            cx.stop_propagation();
        }
    }

    pub(crate) fn render_set_aside_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = &mut self.set_aside_dialog;
        let notice = dialog.notices.front()?;
        if !dialog.focused {
            dialog.focused = true;
            dialog.return_focus.capture_once(window, cx);
            dialog.focus.focus(window, cx);
        }
        let ui = crate::theme::active_palette();
        let told = &notice.told;
        let title = notice.title();
        let folder = told.files.first().and_then(|file| file.parent());
        let place = menu_panel(div(), ui)
            .mx(MODAL_PADDING)
            .children(
                told.files
                    .iter()
                    .filter_map(|file| file.file_name())
                    .map(|name| place_row(ui, "File", Path::new(name))),
            )
            .children(folder.map(|folder| place_row(ui, "Folder", folder)));
        let programs = (!told.programs.is_empty()).then(|| {
            div()
                .debug_selector(|| "set-aside-programs".into())
                .pt(px(14.))
                .child(
                    div()
                        .px(MODAL_PADDING)
                        .pb(px(6.))
                        .text_size(LABEL_SM)
                        .text_color(ui.text_muted_color)
                        .child("Programs without a tab"),
                )
                .child(
                    div()
                        .id("set-aside-program-list")
                        .max_h(PROGRAMS_HEIGHT)
                        .overflow_y_scroll()
                        .child(confirmation_list(
                            ui,
                            told.programs.iter().map(|(name, state)| {
                                (name.clone().into(), SharedString::from(state.clone()))
                            }),
                            told.programs.len(),
                        )),
                )
        });
        let unnamed = (told.unnamed > 0).then(|| {
            let count = super::plural(told.unnamed, "program", "programs");
            confirmation_warning(ui, format!("{count} may be without a tab."))
        });
        let footer = modal_footer()
            .child(
                secondary_button(
                    "set-aside-copy",
                    "Copy path",
                    ui,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.copy_set_aside_paths(cx);
                        cx.stop_propagation();
                    }),
                )
                .debug_selector(|| "set-aside-copy".into()),
            )
            .child(secondary_button(
                "set-aside-reveal",
                reveal_label(),
                ui,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.reveal_set_aside_file(cx);
                    cx.stop_propagation();
                }),
            ))
            .child(
                solid_button("set-aside-close", "Close", switch_blue()).on_activate(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.close_set_aside_dialog(window, cx);
                        cx.stop_propagation();
                    },
                )),
            );
        let card = modal_card(
            "set-aside-dialog",
            DIALOG_WIDTH,
            CARD_RADIUS,
            ui,
            div()
                .child(modal_header(ui, title, told.text.clone()))
                .child(place)
                .children(programs)
                .children(unnamed)
                .children(
                    told.resume
                        .clone()
                        .map(|resume| confirmation_warning(ui, resume)),
                )
                .child(footer),
        )
        .debug_selector(|| "set-aside-dialog".into())
        .role(Role::Dialog)
        .aria_label(title)
        .track_focus(&dialog.focus)
        .on_key_down(cx.listener(Self::handle_set_aside_key_down));
        Some(modal_backdrop(
            "set-aside-backdrop",
            card,
            cx.listener(|this, _, window, cx| this.close_set_aside_dialog(window, cx)),
        ))
    }
}

fn place_row(ui: ColorPalette, label: &'static str, path: &Path) -> Div {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(12.))
        .px(px(10.))
        .py(px(7.))
        .text_size(BODY)
        .line_height(ROW_LINE_HEIGHT)
        .child(
            div()
                .flex_none()
                .w(LABEL_WIDTH)
                .text_color(ui.text_muted_color)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(VALUE_FONT)
                .text_color(ui.text_color)
                .child(path.display().to_string()),
        )
}
