use std::sync::LazyLock;

use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Window, div, px,
};
use smol::channel::{Receiver, Sender};

use crate::settings::components::{
    ModalKey, destructive_button, modal_backdrop, modal_card, modal_footer, modal_header,
    modal_key, secondary_button, solid_button, switch_blue,
};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::{FocusReturn, PaneFlowApp};

const NOTICE: &str = "The running Paneflow server is out of date.";
const WARNING: &str = "Restarting the server ends everything running in your workspaces. Programs that report Program Resume come back.";

enum RevisionEvent {
    Connected,
    Outdated { blocked: bool },
}

static NOTICES: LazyLock<(Sender<RevisionEvent>, Receiver<RevisionEvent>)> =
    LazyLock::new(smol::channel::unbounded);

pub(crate) fn notify(blocked: bool) {
    let _ = NOTICES.0.try_send(RevisionEvent::Outdated { blocked });
}

pub(crate) fn connected() {
    let _ = NOTICES.0.try_send(RevisionEvent::Connected);
}

#[derive(Default, PartialEq, Debug)]
enum Step {
    #[default]
    Notice,
    Confirm,
    Restarting,
}

#[derive(Default)]
pub(crate) struct Dialog {
    blocked: bool,
    step: Step,
    origin: Option<FocusReturn>,
    error: Option<String>,
}

impl Dialog {
    fn dismiss(&mut self) -> bool {
        match self.step {
            Step::Notice => !self.blocked,
            Step::Confirm => {
                self.step = Step::Notice;
                false
            }
            Step::Restarting => false,
        }
    }

    fn advance(&mut self) -> bool {
        match self.step {
            Step::Notice => {
                self.step = Step::Confirm;
                false
            }
            Step::Confirm => {
                self.step = Step::Restarting;
                true
            }
            Step::Restarting => false,
        }
    }
}

fn restart() -> Result<(), String> {
    let home = paneflow_home::paneflow_home().ok_or("Cannot locate the Paneflow home.")?;
    let controller = std::env::current_exe().map_err(|error| error.to_string())?;
    paneflow_host::bootstrap::restart_host_with(
        &home,
        crate::terminal::host_link::CLIENT_NAME,
        || crate::host_bootstrap::prepare(&controller, &home),
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}

impl PaneFlowApp {
    pub(crate) fn watch_server_revision(window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this: gpui::WeakEntity<Self>, cx| {
            while let Ok(event) = NOTICES.1.recv().await {
                if this
                    .update_in(cx, |app, window, cx| {
                        match event {
                            RevisionEvent::Connected => {
                                if app
                                    .server_restart
                                    .as_ref()
                                    .is_none_or(|dialog| dialog.step == Step::Restarting)
                                {
                                    return;
                                }
                                app.close_server_restart(window, cx);
                            }
                            RevisionEvent::Outdated { blocked } => {
                                app.server_restart.get_or_insert_default().blocked |= blocked
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn close_server_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(origin) = self.server_restart.take().and_then(|dialog| dialog.origin) {
            self.return_focus(&origin, window, cx);
        }
    }

    fn dismiss_server_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.server_restart
            && dialog.dismiss()
        {
            self.close_server_restart(window, cx);
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn advance_server_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.notify();
        if !self.server_restart.as_mut().is_some_and(Dialog::advance) {
            return;
        }
        cx.spawn_in(window, async move |this: gpui::WeakEntity<Self>, cx| {
            let result = smol::unblock(restart).await;
            let _ = this.update_in(cx, |app, window, cx| {
                match result {
                    Ok(()) => app.close_server_restart(window, cx),
                    Err(error) => {
                        if let Some(dialog) = &mut app.server_restart {
                            dialog.step = Step::Notice;
                            dialog.error = Some(format!("Could not restart the server. {error}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn render_server_restart(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(dialog) = &mut self.server_restart else {
            return div().into_any_element();
        };
        if dialog.origin.is_none() {
            dialog.origin = Some(FocusReturn::capture(window, cx));
            self.server_restart_focus.focus(window, cx);
        }
        let ui = crate::theme::active_palette();
        let (title, body) = match dialog.step {
            Step::Notice => (
                NOTICE,
                dialog.error.as_deref().unwrap_or(if dialog.blocked {
                    "Restart the server to connect to your workspaces."
                } else {
                    "This action needs a newer server. You can keep using your workspaces."
                }),
            ),
            Step::Confirm => ("Restart server?", WARNING),
            Step::Restarting => ("Restarting server…", "Restoring your workspaces."),
        };
        let mut content = div().child(modal_header(ui, title, body.to_owned()));
        if dialog.step != Step::Restarting {
            let confirm = dialog.step == Step::Confirm;
            let action = if confirm {
                destructive_button("server-restart-confirm", "Restart server")
            } else {
                solid_button("server-restart-request", "Restart server", switch_blue())
            };
            content = content.child(
                modal_footer()
                    .child(secondary_button(
                        "server-restart-dismiss",
                        if confirm { "Cancel" } else { "Not now" },
                        ui,
                        cx.listener(|app, _: &ClickEvent, window, cx| {
                            app.dismiss_server_restart(window, cx)
                        }),
                    ))
                    .child(
                        action.on_activate(cx.listener(|app, _: &ClickEvent, window, cx| {
                            app.advance_server_restart(window, cx)
                        })),
                    ),
            );
        }
        let card =
            modal_card(
                "server-restart",
                px(460.),
                crate::app::constants::PANE_CARD_RADIUS,
                ui,
                content,
            )
            .track_focus(&self.server_restart_focus)
            .on_key_down(cx.listener(|app, event: &KeyDownEvent, window, cx| {
                match modal_key(event) {
                    Some(ModalKey::Dismiss) => app.dismiss_server_restart(window, cx),
                    Some(ModalKey::Confirm) if !event.is_held => {
                        app.advance_server_restart(window, cx)
                    }
                    _ => cx.stop_propagation(),
                }
            }));
        modal_backdrop(
            "server-restart-backdrop",
            card,
            cx.listener(|app, _, window, cx| app.dismiss_server_restart(window, cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_confirmation_restarts_once_and_declining_keeps_an_unusable_connection_blocked() {
        for blocked in [false, true] {
            let mut dialog = Dialog {
                blocked,
                ..Default::default()
            };
            assert_eq!(dialog.dismiss(), !blocked);
            assert!(!dialog.advance());
            assert_eq!(dialog.step, Step::Confirm);
            assert!(!dialog.dismiss());
            assert_eq!(dialog.step, Step::Notice);
            assert!(!dialog.advance());
            assert!(dialog.advance());
            assert!(!dialog.advance());
            assert!(!dialog.dismiss());
        }
    }
}
