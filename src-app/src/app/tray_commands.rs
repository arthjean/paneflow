use gpui::{Context, Window};

use crate::PaneFlowApp;
use crate::app::quit_dialog::TrayQuit;
use crate::tray::window_link::{self, WindowCommand};

impl PaneFlowApp {
    pub(crate) fn obey_the_tray(cx: &mut Context<Self>) {
        let Some(home) = paneflow_home::paneflow_home() else {
            return;
        };
        let (sender, commands) = window_link::requests();
        if let Some(asked) = crate::tray::command_asked_at_launch() {
            let _ = sender.try_send(asked);
        }
        if let Err(error) = window_link::serve(&home, sender) {
            log::warn!("paneflow: the tray icon cannot reach this window: {error}");
        }
        cx.spawn(async move |_, cx: &mut gpui::AsyncApp| {
            while let Ok(command) = commands.recv().await {
                cx.update(|cx| {
                    let main = cx
                        .windows()
                        .into_iter()
                        .find_map(|window| window.downcast::<PaneFlowApp>());
                    if let Some(main) = main {
                        let _ = main.update(cx, |app, window, cx| app.obey(command, window, cx));
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn obey(
        &mut self,
        command: WindowCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let comes_forward = match command {
            WindowCommand::Show => true,
            WindowCommand::CheckForUpdates => {
                self.request_update_check(cx);
                true
            }
            WindowCommand::OpenLink(link) => {
                self.open_workspace_link(&link, cx);
                true
            }
            WindowCommand::Settings => {
                self.open_settings_window(window, cx);
                true
            }
            WindowCommand::Quit => {
                self.request_quit_from_the_tray(TrayQuit::StopsTheServer, cx);
                self.asks_before_it_quits()
            }
            WindowCommand::QuitBesideTheServer => {
                self.request_quit_from_the_tray(TrayQuit::LeavesTheServer, cx);
                self.asks_before_it_quits()
            }
            WindowCommand::ConfirmQuit => {
                self.confirm_stopping_everything(cx);
                true
            }
        };
        if comes_forward {
            cx.activate(true);
            window.activate_window();
        }
    }
}
