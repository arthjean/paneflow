use gpui::{Context, Window};

const MENU_SHORTCUTS: [&str; 10] = [
    "check_for_updates",
    "open_settings",
    "quit",
    "terminal_copy",
    "terminal_paste",
    "terminal_select_all",
    "new_session",
    "new_workspace",
    "close_workspace",
    "next_workspace",
];

#[derive(Default)]
struct InstalledMenu(Vec<Option<String>>);

impl gpui::Global for InstalledMenu {}

impl crate::PaneFlowApp {
    pub(crate) fn sync_native_menu(&self, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        let installed = cx.try_global::<InstalledMenu>().is_some_and(|menu| {
            menu.0.len() == MENU_SHORTCUTS.len()
                && MENU_SHORTCUTS
                    .iter()
                    .zip(&menu.0)
                    .all(|(action, shown)| self.shortcut_for_action(action) == shown.as_deref())
        });
        if installed {
            return;
        }
        let labels: Vec<Option<String>> = MENU_SHORTCUTS
            .iter()
            .map(|action| self.shortcut_for_action(action).map(str::to_owned))
            .collect();
        cx.set_global(InstalledMenu(labels.clone()));
        cx.defer(move |cx| install_macos_menu_bar(&labels, cx));
    }
}

pub(crate) fn install_macos_menu_bar(labels: &[Option<String>], cx: &mut gpui::App) {
    use gpui::{Menu, MenuItem, OsAction};

    use crate::{
        About, CheckForUpdates, CloseWorkspace, Copy, NewSession, NewWorkspace, NextWorkspace,
        OpenHelp, OpenSettings, Paste, Quit, SelectAll, ShowSystemInfo,
    };

    let label = |title: &str, action: &str| {
        let key = MENU_SHORTCUTS
            .iter()
            .position(|name| *name == action)
            .and_then(|index| labels.get(index))
            .and_then(Option::as_deref);
        match key {
            Some(key) => format!("{title}    {key}"),
            None => title.to_owned(),
        }
    };
    cx.set_menus(vec![
        Menu::new("PaneFlow").items(vec![
            MenuItem::action("About PaneFlow", About),
            MenuItem::action(
                label("Check for Updates…", "check_for_updates"),
                CheckForUpdates,
            ),
            MenuItem::separator(),
            MenuItem::action(label("Settings…", "open_settings"), OpenSettings),
            MenuItem::separator(),
            MenuItem::action(label("Quit PaneFlow", "quit"), Quit),
        ]),
        Menu::new("Edit").items(vec![
            MenuItem::os_action(label("Copy", "terminal_copy"), Copy, OsAction::Copy),
            MenuItem::os_action(label("Paste", "terminal_paste"), Paste, OsAction::Paste),
            MenuItem::separator(),
            MenuItem::os_action(
                label("Select All", "terminal_select_all"),
                SelectAll,
                OsAction::SelectAll,
            ),
        ]),
        Menu::new("Window").items(vec![
            MenuItem::action(label("New Session", "new_session"), NewSession),
            MenuItem::action(label("Open Folder…", "new_workspace"), NewWorkspace),
            MenuItem::action(label("Close Workspace", "close_workspace"), CloseWorkspace),
            MenuItem::separator(),
            MenuItem::action(label("Next Workspace", "next_workspace"), NextWorkspace),
        ]),
        Menu::new("Help").items(vec![
            MenuItem::action("PaneFlow Help", OpenHelp),
            MenuItem::separator(),
            MenuItem::action("System Info…", ShowSystemInfo),
        ]),
    ]);
}

pub(crate) fn install_macos_menu_action_fallbacks(cx: &mut gpui::App) {
    use crate::{
        About, CheckForUpdates, CloseWorkspace, Copy, NewSession, NewWorkspace, NextWorkspace,
        OpenHelp, OpenSettings, PaneFlowApp, Paste, Quit, SelectAll, ShowSystemInfo, TerminalCopy,
        TerminalPaste, TerminalSelectAll,
    };

    fn paneflow_menu_window(cx: &gpui::App) -> Option<gpui::WindowHandle<PaneFlowApp>> {
        menu_target_window(cx.active_window(), cx.windows(), |window| {
            window.downcast::<PaneFlowApp>()
        })
    }

    fn shown_workspace_window(cx: &gpui::App) -> Option<gpui::WindowHandle<PaneFlowApp>> {
        workspace_target_window(cx.active_window(), cx.windows(), |window| {
            window.downcast::<PaneFlowApp>()
        })
    }

    fn with_active_paneflow_window(
        cx: &mut gpui::App,
        f: impl FnOnce(&mut PaneFlowApp, &mut gpui::Window, &mut Context<PaneFlowApp>),
    ) {
        if let Some(window) = paneflow_menu_window(cx) {
            update_paneflow_window(window, cx, f);
        }
    }

    fn with_shown_workspace_window(
        cx: &mut gpui::App,
        f: impl FnOnce(&mut PaneFlowApp, &mut gpui::Window, &mut Context<PaneFlowApp>),
    ) {
        if let Some(window) = shown_workspace_window(cx) {
            update_paneflow_window(window, cx, f);
        }
    }

    fn update_paneflow_window(
        window: gpui::WindowHandle<PaneFlowApp>,
        cx: &mut gpui::App,
        f: impl FnOnce(&mut PaneFlowApp, &mut gpui::Window, &mut Context<PaneFlowApp>),
    ) {
        if let Err(err) = window.update(cx, |app, window, cx| {
            window.activate_window();
            f(app, window, cx)
        }) {
            log::debug!("macOS menu fallback: PaneFlow window unavailable: {err}");
        }
    }

    cx.on_action(|_: &Quit, cx| {
        if paneflow_menu_window(cx).is_none() {
            cx.quit();
            return;
        }
        with_active_paneflow_window(cx, |app, _window, cx| {
            app.request_quit(cx);
        });
    });

    cx.on_action(|_: &About, cx| {
        with_active_paneflow_window(cx, |app, window, cx| {
            app.open_about_dialog(window, cx);
        });
    });

    cx.on_action(|_: &Copy, cx| cx.dispatch_action(&TerminalCopy));
    cx.on_action(|_: &Paste, cx| cx.dispatch_action(&TerminalPaste));
    cx.on_action(|_: &SelectAll, cx| cx.dispatch_action(&TerminalSelectAll));

    cx.on_action(|_: &NewSession, cx| {
        with_shown_workspace_window(cx, |app, window, cx| {
            app.start_session(window, cx);
        });
    });
    cx.on_action(|_: &NewWorkspace, cx| {
        with_shown_workspace_window(cx, |app, window, cx| {
            app.create_workspace_with_picker(window, cx);
        });
    });
    cx.on_action(|_: &CloseWorkspace, cx| {
        with_shown_workspace_window(cx, |app, window, cx| {
            app.close_shown_workspace(window, cx);
        });
    });
    cx.on_action(|_: &NextWorkspace, cx| {
        with_shown_workspace_window(cx, |app, window, cx| {
            app.handle_next_workspace(&NextWorkspace, window, cx);
        });
    });

    cx.on_action(|_: &ShowSystemInfo, cx| {
        with_active_paneflow_window(cx, |app, window, cx| {
            app.open_system_info_dialog(window, cx);
        });
    });

    cx.on_action(|_: &OpenHelp, cx| {
        with_active_paneflow_window(cx, |app, _window, cx| {
            app.open_documentation(cx);
        });
    });
    cx.on_action(|_: &OpenSettings, cx| {
        with_active_paneflow_window(cx, |app, window, cx| {
            app.open_settings_window(window, cx);
        });
    });
    cx.on_action(|_: &CheckForUpdates, cx| {
        with_active_paneflow_window(cx, |app, _window, cx| {
            app.request_update_check(cx);
        });
    });
}

fn menu_target_window<W, T>(
    active: Option<W>,
    windows: impl IntoIterator<Item = W>,
    downcast: impl Fn(W) -> Option<T>,
) -> Option<T> {
    active
        .and_then(&downcast)
        .or_else(|| windows.into_iter().find_map(downcast))
}

fn workspace_target_window<W, T>(
    active: Option<W>,
    windows: impl IntoIterator<Item = W>,
    downcast: impl Fn(W) -> Option<T>,
) -> Option<T> {
    match active {
        Some(window) => downcast(window),
        None => windows.into_iter().find_map(downcast),
    }
}

#[cfg(test)]
mod tests {
    use super::{menu_target_window, workspace_target_window};

    fn paneflow_only(window: u32) -> Option<u32> {
        window.is_multiple_of(2).then_some(window)
    }

    #[gpui::test]
    fn every_menu_shortcut_labels_exactly_one_item(cx: &mut gpui::TestAppContext) {
        let labels: Vec<_> = (0..super::MENU_SHORTCUTS.len())
            .map(|index| Some(format!("K{index}")))
            .collect();
        cx.update(|cx| super::install_macos_menu_bar(&labels, cx));
        let names: Vec<gpui::SharedString> = cx
            .update(|cx| cx.get_menus())
            .unwrap()
            .into_iter()
            .flat_map(|menu| menu.items)
            .filter_map(|item| match item {
                gpui::MenuItem::Action { name, .. } => Some(name),
                _ => None,
            })
            .collect();
        for (index, action) in super::MENU_SHORTCUTS.iter().enumerate() {
            let suffix = format!("    K{index}");
            assert_eq!(
                names.iter().filter(|name| name.ends_with(&suffix)).count(),
                1,
                "{action}"
            );
        }
    }

    #[test]
    fn menu_actions_use_the_active_paneflow_window() {
        assert_eq!(
            menu_target_window(Some(4), [2, 4, 6], paneflow_only),
            Some(4)
        );
    }

    #[test]
    fn a_minimized_window_falls_back_to_the_first_paneflow_window() {
        assert_eq!(
            menu_target_window(None, [1, 3, 6, 8], paneflow_only),
            Some(6)
        );
        assert_eq!(menu_target_window(Some(5), [1, 8], paneflow_only), Some(8));
        assert_eq!(menu_target_window(None, [1, 3], paneflow_only), None);
    }

    #[test]
    fn workspace_actions_never_leave_another_active_window() {
        assert_eq!(
            workspace_target_window(Some(4), [2, 4, 6], paneflow_only),
            Some(4)
        );
        assert_eq!(
            workspace_target_window(Some(5), [2, 5], paneflow_only),
            None
        );
        assert_eq!(
            workspace_target_window(None, [1, 6, 8], paneflow_only),
            Some(6)
        );
    }
}
