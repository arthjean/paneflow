use std::sync::LazyLock;

use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Window, div, px,
};
use smol::channel::{Receiver, Sender};

use crate::app::constants::UPDATE_TOAST_HOLD_MS;
use crate::settings::components::{
    ModalKey, destructive_button, modal_backdrop, modal_card, modal_footer, modal_header,
    modal_key, secondary_button, solid_button, switch_blue,
};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::{FocusReturn, PaneFlowApp};

pub(crate) const NOTICE: &str = "The running Paneflow server is out of date.";
const WARNING: &str = "Restarting the server ends everything running in your workspaces. Programs that report Program Resume come back.";
const UPDATE_WARNING: &str =
    "Updating restarts the server and ends everything running in your workspaces.";

#[derive(Clone, Copy)]
pub(crate) enum Outdated {
    NoCommonRevision,
    RevisionTooLow { required: u32 },
    IncompatibleHost,
}

enum RevisionEvent {
    Connected { revision: u32, resumed: bool },
    Outdated(Outdated),
    Updated { version: String },
    OutOfDate(bool),
}

static NOTICES: LazyLock<(Sender<RevisionEvent>, Receiver<RevisionEvent>)> =
    LazyLock::new(smol::channel::unbounded);

pub(crate) fn notify(cause: Outdated) {
    let _ = NOTICES.0.try_send(RevisionEvent::Outdated(cause));
}

pub(crate) fn server_updated(version: String) {
    let _ = NOTICES.0.try_send(RevisionEvent::Updated { version });
}

pub(crate) fn server_out_of_date(outdated: bool) {
    let _ = NOTICES.0.try_send(RevisionEvent::OutOfDate(outdated));
}

pub(crate) fn connected(revision: u32, resumed: bool) {
    if !resumed {
        crate::server_update::tell_whether_the_server_is_out_of_date();
    }
    let _ = NOTICES
        .0
        .try_send(RevisionEvent::Connected { revision, resumed });
}

#[derive(Default, PartialEq, Debug)]
enum Step {
    #[default]
    Notice,
    Confirm,
    ConfirmUpdate,
    Restarting,
}

#[derive(Default)]
pub(crate) struct Dialog {
    no_common_revision: bool,
    incompatible_host: bool,
    required_revision: Option<u32>,
    step: Step,
    origin: Option<FocusReturn>,
    error: Option<String>,
}

impl Dialog {
    fn raise(&mut self, cause: Outdated) {
        match cause {
            Outdated::NoCommonRevision => self.no_common_revision = true,
            Outdated::IncompatibleHost => self.incompatible_host = true,
            Outdated::RevisionTooLow { required } => {
                self.required_revision = self.required_revision.max(Some(required));
            }
        }
    }

    fn settled_by_connection(&mut self, revision: u32, resumed: bool) -> bool {
        self.no_common_revision = false;
        self.incompatible_host &= resumed;
        self.required_revision = self
            .required_revision
            .filter(|required| *required > revision);
        !self.keeps_from_workspaces()
            && self.required_revision.is_none()
            && !matches!(self.step, Step::ConfirmUpdate | Step::Restarting)
    }

    fn ask_to_update(&mut self) {
        if self.step != Step::Restarting {
            self.step = Step::ConfirmUpdate;
        }
    }

    fn keeps_from_workspaces(&self) -> bool {
        self.no_common_revision || self.incompatible_host
    }

    fn dismiss(&mut self) -> bool {
        match self.step {
            Step::Notice => !self.no_common_revision,
            Step::Confirm => {
                self.step = Step::Notice;
                false
            }
            Step::ConfirmUpdate => {
                self.step = Step::Notice;
                !self.keeps_from_workspaces() && self.required_revision.is_none()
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
            Step::Confirm | Step::ConfirmUpdate => {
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
    .map_err(|error| error.to_string())?;
    crate::server_update::tell_whether_the_server_is_out_of_date();
    Ok(())
}

impl PaneFlowApp {
    pub(crate) fn watch_server_revision(window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this: gpui::WeakEntity<Self>, cx| {
            while let Ok(event) = NOTICES.1.recv().await {
                if this
                    .update_in(cx, |app, window, cx| {
                        match event {
                            RevisionEvent::Connected { revision, resumed } => {
                                let Some(dialog) = &mut app.server_restart else {
                                    return;
                                };
                                if dialog.settled_by_connection(revision, resumed) {
                                    app.close_server_restart(window, cx);
                                }
                            }
                            RevisionEvent::Outdated(cause) => {
                                app.server_restart.get_or_insert_default().raise(cause)
                            }
                            RevisionEvent::Updated { version } => app.push_toast(
                                format!("Updated the Paneflow server to {version}"),
                                Vec::new(),
                                UPDATE_TOAST_HOLD_MS,
                                cx,
                            ),
                            RevisionEvent::OutOfDate(outdated) => {
                                app.server_out_of_date = outdated;
                                if !outdated
                                    && let Some(dialog) = &mut app.server_restart
                                    && dialog.step == Step::ConfirmUpdate
                                    && dialog.dismiss()
                                {
                                    app.close_server_restart(window, cx);
                                }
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

    pub(crate) fn ask_to_update_server(&mut self, cx: &mut Context<Self>) {
        self.server_restart.get_or_insert_default().ask_to_update();
        cx.notify();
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
                dialog
                    .error
                    .as_deref()
                    .unwrap_or(if dialog.keeps_from_workspaces() {
                        "Restart the server to connect to your workspaces."
                    } else {
                        "This action needs a newer server. You can keep using your workspaces."
                    }),
            ),
            Step::Confirm => ("Restart server?", WARNING),
            Step::ConfirmUpdate => ("Update the Paneflow server?", UPDATE_WARNING),
            Step::Restarting => ("Restarting server…", "Restoring your workspaces."),
        };
        let mut content = div().child(modal_header(ui, title, body.to_owned()));
        if dialog.step != Step::Restarting {
            let confirm = dialog.step != Step::Notice;
            let action = match dialog.step {
                Step::Confirm => destructive_button("server-restart-confirm", "Restart server"),
                Step::ConfirmUpdate => destructive_button("server-update-confirm", "Update"),
                _ => solid_button("server-restart-request", "Restart server", switch_blue()),
            };
            content = content.child(
                modal_footer()
                    .child(
                        secondary_button(
                            "server-restart-dismiss",
                            if confirm { "Cancel" } else { "Not now" },
                            ui,
                            cx.listener(|app, _: &ClickEvent, window, cx| {
                                app.dismiss_server_restart(window, cx)
                            }),
                        )
                        .debug_selector(|| "server-restart-dismiss".into()),
                    )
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
                no_common_revision: blocked,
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

    #[test]
    fn declining_an_update_leaves_only_what_was_raised_before_it() {
        let mut asked = Dialog::default();
        asked.ask_to_update();
        assert!(!asked.settled_by_connection(1, true));
        assert!(asked.dismiss());

        let mut blocked = Dialog::default();
        blocked.raise(Outdated::NoCommonRevision);
        blocked.ask_to_update();
        assert!(!blocked.dismiss());
        assert_eq!(blocked.step, Step::Notice);

        let mut accepted = Dialog::default();
        accepted.ask_to_update();
        assert!(accepted.advance());
        accepted.ask_to_update();
        assert_eq!(accepted.step, Step::Restarting);
    }

    #[test]
    fn a_connection_settles_only_the_causes_it_disproves() {
        let raised = |causes: &[Outdated]| {
            let mut dialog = Dialog::default();
            causes.iter().for_each(|cause| dialog.raise(*cause));
            dialog
        };
        let no_common = Outdated::NoCommonRevision;
        let too_low = Outdated::RevisionTooLow { required: 3 };
        let incompatible = Outdated::IncompatibleHost;

        assert!(raised(&[no_common]).settled_by_connection(1, true));
        assert!(!raised(&[too_low]).settled_by_connection(2, true));
        assert!(!raised(&[too_low]).settled_by_connection(2, false));
        assert!(raised(&[too_low]).settled_by_connection(3, false));
        assert!(!raised(&[incompatible]).settled_by_connection(3, true));
        assert!(raised(&[incompatible]).settled_by_connection(3, false));

        let mut both = raised(&[no_common, too_low]);
        assert!(!both.dismiss());
        assert!(!both.settled_by_connection(2, false));
        assert!(both.dismiss(), "the workspaces are connected again");
    }

    #[test]
    fn a_connection_during_a_failed_restart_leaves_a_notice_the_user_can_dismiss() {
        let mut dialog = Dialog::default();
        dialog.raise(Outdated::NoCommonRevision);
        dialog.step = Step::Restarting;
        assert!(!dialog.settled_by_connection(1, false));
        dialog.step = Step::Notice;
        assert!(dialog.dismiss());
    }
}
