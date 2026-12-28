use super::*;
use crate::settings::components::{
    destructive_button, modal_card, modal_footer, modal_header, secondary_button,
};
use crate::ui_primitives::AccessibleControlExt as _;
use paneflow_host::protocol::HostIdentity;
use std::path::PathBuf;

pub(super) struct Migration {
    pending: Option<(PathBuf, HostIdentity)>,
    focus: FocusHandle,
    error: Option<String>,
}

pub(super) fn confirm(
    home: PathBuf,
    host: HostIdentity,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Migration> {
    let focus = cx.focus_handle();
    focus.focus(window, cx);
    let view = cx.new(|_| Migration {
        pending: Some((home, host)),
        focus,
        error: None,
    });
    let weak = view.downgrade();
    window.on_window_should_close(cx, move |_, cx| {
        if weak
            .upgrade()
            .is_some_and(|view| view.read(cx).restarting())
        {
            return false;
        }
        cx.quit();
        true
    });
    view
}

impl Migration {
    fn restarting(&self) -> bool {
        self.pending.is_none() && self.error.is_none()
    }

    fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((home, host)) = self.pending.take() else {
            return;
        };
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = smol::unblock(move || {
                let controller = std::env::current_exe().map_err(|error| error.to_string())?;
                paneflow_host::bootstrap::migrate_legacy_host(
                    &home,
                    &host,
                    crate::terminal::host_link::CLIENT_NAME,
                    || host_bootstrap::prepare(&controller, &home),
                )
                .map_err(|error| error.to_string())?;
                let mut desktop = std::process::Command::new(controller);
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    use windows_sys::Win32::System::Threading::{
                        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
                    };
                    desktop.creation_flags(
                        CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS,
                    );
                }
                desktop
                    .env(paneflow_home::HOME_ENV, home)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map_err(|error| format!("The server restarted. Open Paneflow again. {error}"))
            })
            .await;
            match result {
                Ok(_) => {
                    let _ = cx.update(restored);
                }
                Err(error) => {
                    let _ = this.update(cx, |migration, cx| {
                        migration.error = Some(error);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}

fn restored(window: &mut Window, cx: &mut App) {
    window.remove_window();
    cx.quit();
}

pub(super) fn centered(ui: crate::theme::ColorPalette) -> gpui::Div {
    div()
        .size_full()
        .bg(ui.background)
        .flex()
        .items_center()
        .justify_center()
}

pub(super) fn card(
    id: &'static str,
    ui: crate::theme::ColorPalette,
    content: gpui::Div,
) -> gpui::Stateful<gpui::Div> {
    modal_card(
        id,
        px(460.),
        crate::app::constants::PANE_CARD_RADIUS,
        ui,
        content,
    )
}

impl Render for Migration {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = crate::theme::active_palette();
        let mut footer = modal_footer().child(secondary_button(
            "quit-migration",
            "Quit",
            ui,
            |_, _, cx| cx.quit(),
        ));
        let content = if self.pending.is_some() {
            footer = footer.child(
                destructive_button("confirm-migration", "Restart server")
                    .on_activate(cx.listener(|this, _, window, cx| this.restart(window, cx))),
            );
            div().child(modal_header(ui, "Restart server?", "This update requires a one-time restart. Restarting the server ends everything running in your workspaces. Programs that report Program Resume come back.")).child(footer)
        } else if let Some(error) = &self.error {
            div()
                .child(modal_header(
                    ui,
                    "Could not finish the update",
                    error.clone(),
                ))
                .child(footer)
        } else {
            div().child(modal_header(
                ui,
                "Restarting server…",
                "Restoring your workspaces.",
            ))
        };
        centered(ui).child(
            card("legacy-migration", ui, content)
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" && !this.restarting() {
                        cx.quit();
                    }
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    #[gpui::test]
    fn migration_relaunches_the_desktop_after_the_confirmation_frame(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.add_empty_window().update(super::restored);
        assert!(
            cx.windows().is_empty(),
            "the confirmation window mounted the desktop after its first frame"
        );
    }
}
