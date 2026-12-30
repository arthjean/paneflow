use gpui::{
    AnyElement, ClickEvent, Context, Entity, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, SharedString, Styled, Window, deferred, div, prelude::*, px,
};

use gpui::accesskit::Role;

use crate::PaneFlowApp;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::widgets::text_input::TextInput;

pub(crate) struct BranchPromptState {
    pub(crate) workspace_id: u64,
    pub(crate) path: std::path::PathBuf,
    pub(crate) input: Entity<TextInput>,
    pub(crate) running: bool,
    pub(crate) error: Option<String>,
}

const BRANCH_PROMPT_TITLE: &str = "Create branch here";

fn branch_prompt_explanation(checkout: &str) -> String {
    format!("Names the detached checkout {checkout}. Uncommitted changes stay.")
}

fn branch_prompt_card(checkout: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id("branch-prompt")
        .role(Role::Dialog)
        .aria_label(BRANCH_PROMPT_TITLE)
        .aria_description(SharedString::from(branch_prompt_explanation(checkout)))
}

fn branch_prompt_refusal(
    message: String,
    ui: crate::theme::ColorPalette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id("branch-prompt-refusal")
        .role(Role::Status)
        .aria_label(SharedString::from(message.clone()))
        .text_size(px(11.))
        .text_color(ui.deleted_color)
        .child(message)
}

fn branch_prompt_confirm_button(running: bool) -> gpui::Stateful<gpui::Div> {
    let label = if running {
        "Creating…"
    } else {
        "Create branch"
    };
    div()
        .id("branch-prompt-confirm")
        .accessible_control(Role::Button, label)
        .when(!running, |button| {
            button.child(crate::ui_primitives::button_hover_on_fill())
        })
        .child(label)
}

impl PaneFlowApp {
    pub(crate) fn open_branch_prompt(
        &mut self,
        ws_idx: usize,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace_id) = self.workspaces.get(ws_idx).map(|ws| ws.id) else {
            return;
        };
        self.dismiss_transient_surfaces();
        let input =
            cx.new(|cx| TextInput::new("", "feat/topic", cx).with_accessible_name("Branch name"));
        let focus = input.read(cx).focus_handle.clone();
        self.branch_prompt = Some(BranchPromptState {
            workspace_id,
            path,
            input,
            running: false,
            error: None,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn branch_prompt_cancel(&mut self, cx: &mut Context<Self>) {
        if self.branch_prompt.as_ref().is_some_and(|p| p.running) {
            return;
        }
        self.branch_prompt = None;
        cx.notify();
    }

    fn branch_prompt_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.branch_prompt.as_ref() else {
            return;
        };
        if prompt.running {
            return;
        }
        let branch = prompt.input.read(cx).value().trim().to_string();
        if branch.is_empty() {
            self.branch_prompt_set_error("Branch name is empty", cx);
            return;
        }
        let path = prompt.path.clone();
        let Some(ws_idx) = self
            .workspaces
            .iter()
            .position(|ws| ws.id == prompt.workspace_id)
        else {
            self.branch_prompt_set_error("This project was closed", cx);
            return;
        };
        if let Some(prompt) = self.branch_prompt.as_mut() {
            prompt.running = true;
            prompt.error = None;
        }
        cx.notify();
        self.create_branch_here(ws_idx, path, branch, cx);
    }

    fn branch_prompt_set_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        if let Some(prompt) = self.branch_prompt.as_mut() {
            prompt.running = false;
            prompt.error = Some(message.into());
            cx.notify();
        }
    }

    pub(crate) fn branch_prompt_finished(
        &mut self,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => {
                self.branch_prompt = None;
                cx.notify();
            }
            Err(message) => self.branch_prompt_set_error(message, cx),
        }
    }

    fn handle_branch_prompt_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.branch_prompt_cancel(cx),
            "enter" => self.branch_prompt_confirm(cx),
            _ => {}
        }
    }

    pub(crate) fn render_branch_prompt(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(prompt) = self.branch_prompt.as_ref() else {
            return div().into_any_element();
        };
        let ui = crate::theme::active_palette();
        let running = prompt.running;
        let checkout = prompt
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(16.))
            .py(px(10.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(ui.text_muted_color)
                    .child(SharedString::from(branch_prompt_explanation(&checkout))),
            )
            .child(
                crate::settings::components::input_frame(
                    div().h(px(28.)).flex().items_center().px(px(10.)),
                    &prompt.input,
                    prompt.error.is_some(),
                    ui,
                )
                .child(prompt.input.clone()),
            );
        if let Some(err) = &prompt.error {
            body = body.child(branch_prompt_refusal(err.clone(), ui));
        }

        let footer = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(16.))
            .py(px(10.))
            .border_t_1()
            .border_color(ui.divider_color)
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(ui.text_muted_color)
                    .child("Enter creates · Esc cancels"),
            )
            .child(
                branch_prompt_confirm_button(running)
                    .px(px(12.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .bg(if running {
                        ui.surface_hover_color
                    } else {
                        ui.accent_color.opacity(0.15)
                    })
                    .text_color(if running {
                        ui.text_muted_color
                    } else {
                        ui.accent_color
                    })
                    .when(!running, |d| d.cursor_default())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_activate(cx.listener(|this, _: &ClickEvent, _w, cx| {
                        this.branch_prompt_confirm(cx);
                        cx.stop_propagation();
                    })),
            );

        let card = branch_prompt_card(&checkout)
            .occlude()
            .track_focus(&self.branch_prompt_focus)
            .on_key_down(cx.listener(Self::handle_branch_prompt_key_down))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.branch_prompt_cancel(cx);
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .w(px(420.))
            .flex()
            .flex_col()
            .bg(ui.chrome_color)
            .border_1()
            .border_color(ui.divider_color)
            .rounded(px(10.))
            .overflow_hidden()
            .child(
                div()
                    .px(px(16.))
                    .pt(px(14.))
                    .pb(px(6.))
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(ui.text_color)
                    .child(BRANCH_PROMPT_TITLE),
            )
            .child(body)
            .child(footer);

        deferred(
            div()
                .id("branch-prompt-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(72.))
                .bg(gpui::hsla(0., 0., 0., 0.4))
                .child(card),
        )
        .with_priority(8)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::accesskit::{Action, Node};

    fn exposed<E: gpui::Element>(element: &E) -> (Role, Node) {
        let role = element
            .a11y_role()
            .expect("the element exposes an accessibility role");
        let mut node = Node::new(role);
        element.write_a11y_info(&mut node);
        (role, node)
    }

    #[test]
    fn the_create_branch_prompt_is_a_dialog_that_reads_what_it_does() {
        let (role, node) = exposed(&branch_prompt_card("repo"));
        assert_eq!(
            (role, node.label()),
            (Role::Dialog, Some("Create branch here"))
        );
        assert_eq!(
            node.description(),
            Some("Names the detached checkout repo. Uncommitted changes stay.")
        );
    }

    #[test]
    fn a_refused_branch_is_a_status_that_reads_its_reason() {
        let ui = crate::theme::active_palette();
        let reason = "An agent is working in this checkout; create a worktree instead";
        let (role, node) = exposed(&branch_prompt_refusal(reason.to_string(), ui));
        assert_eq!((role, node.label()), (Role::Status, Some(reason)));
    }

    #[test]
    fn the_confirm_button_names_its_state_and_answers_a_press() {
        for (running, label) in [(false, "Create branch"), (true, "Creating…")] {
            let (role, node) =
                exposed(&branch_prompt_confirm_button(running).on_activate(|_, _, _| {}));
            assert_eq!((role, node.label()), (Role::Button, Some(label)));
            assert!(node.supports_action(Action::Click), "{label}");
        }
    }
}
