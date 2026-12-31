use gpui::{
    AnyElement, Context, ElementId, InteractiveElement, IntoElement, Pixels, Point, Styled, Window,
    deferred, px,
};

use crate::PaneFlowApp;
use crate::app::menu_icons as icon;
use crate::app::sidebar::space_switcher::{SPACE_TRIGGER_ICON, SpaceMenuAction};
use crate::app::sidebar::{COMMAND_PALETTE_ICON, SHOW_ACTIVITY_ICON, SidebarHeaderAction};
use crate::ui_primitives::action_menu::{ActionMenu, MenuHandlers, MenuItem};

pub(crate) const DOCUMENTATION_URL: &str = "https://paneflow.dev/docs";
pub(crate) const RELEASES_URL: &str = "https://paneflow.dev/releases";
pub(crate) const AUTOMATIONS_URL: &str = "https://paneflow.dev/docs/scripting";
pub(crate) const TROUBLESHOOTING_URL: &str = "https://paneflow.dev/docs/troubleshooting";

#[derive(Clone)]
enum MainMenuAction {
    SwitchActivity,
    CommandPalette,
    Space(SpaceMenuAction),
    CustomizeSidebar,
    NewTab,
    NewSession,
    NewWorkspace,
    AddRemoteHost,
    Settings,
    Documentation,
    WhatsNew,
    Automations,
    Troubleshooting,
    SystemInfo,
    CheckForUpdates,
    About,
}

fn anchored_menu<A: Clone + 'static>(
    id: &'static str,
    menu: ActionMenu<A>,
    anchor: Point<Pixels>,
    handlers: MenuHandlers<A>,
    window: &mut Window,
    cx: &mut gpui::App,
) -> AnyElement {
    let ui = crate::theme::active_palette();
    let gpui::Size { width, height } = menu.size(window);
    let win_size = window.window_bounds().get_bounds().size;
    let desired_left = anchor.x - px(12.);
    let max_left = (win_size.width - width - px(4.)).max(px(4.));
    let left = desired_left.clamp(px(4.), max_left);
    let below = anchor.y + px(4.);
    let above = anchor.y - px(4.) - height;
    let top = if below + height > win_size.height && above >= px(4.) {
        above
    } else {
        below
    };
    let panel = menu
        .render(id, handlers, ui, window, cx)
        .occlude()
        .absolute()
        .left(left)
        .top(top);
    deferred(crate::ui_primitives::menu_reveal(
        (ElementId::Name(id.into()), "reveal"),
        panel,
    ))
    .with_priority(4)
    .into_any_element()
}

impl PaneFlowApp {
    pub(crate) fn open_documentation(&mut self, cx: &mut Context<Self>) {
        self.open_help_url(DOCUMENTATION_URL, cx);
    }

    pub(crate) fn open_help_url(&mut self, url: &str, cx: &mut Context<Self>) {
        self.open_external_url(url.to_string(), cx);
    }

    pub(crate) fn render_title_bar_menu(
        &self,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handlers = self.menu_handlers(
            cx,
            move |this, action: &MainMenuAction, window, cx| {
                this.title_bar_menu_open = None;
                match action {
                    MainMenuAction::SwitchActivity => this.switch_activity_from_the_main_menu(cx),
                    MainMenuAction::CommandPalette => this.open_command_palette(window, cx),
                    MainMenuAction::Space(action) => this.run_space_action(action, window, cx),
                    MainMenuAction::CustomizeSidebar => {
                        this.title_bar_customize_menu = Some(anchor);
                        cx.notify();
                    }
                    MainMenuAction::NewTab => this.handle_new_tab(&crate::NewTab, window, cx),
                    MainMenuAction::NewSession => this.start_session(window, cx),
                    MainMenuAction::NewWorkspace => this.create_workspace_with_picker(window, cx),
                    MainMenuAction::AddRemoteHost => this.open_add_remote_host(window, cx),
                    MainMenuAction::Settings => this.open_settings_window(window, cx),
                    MainMenuAction::Documentation => this.open_help_url(DOCUMENTATION_URL, cx),
                    MainMenuAction::WhatsNew => this.open_help_url(RELEASES_URL, cx),
                    MainMenuAction::Automations => this.open_help_url(AUTOMATIONS_URL, cx),
                    MainMenuAction::Troubleshooting => {
                        this.open_help_url(TROUBLESHOOTING_URL, cx);
                    }
                    MainMenuAction::SystemInfo => this.open_system_info_dialog(window, cx),
                    MainMenuAction::CheckForUpdates => this.request_update_check(cx),
                    MainMenuAction::About => this.open_about_dialog(window, cx),
                }
            },
            |this| this.title_bar_menu_open = None,
        );
        anchored_menu(
            "title-bar-main-menu",
            main_menu(self.sidebar_menu_items(cx)),
            anchor,
            handlers,
            window,
            cx,
        )
    }

    pub(crate) fn render_title_bar_customize_menu(
        &self,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handlers = Self::customize_handlers(cx, |this| this.title_bar_customize_menu = None);
        anchored_menu(
            "title-bar-customize-menu",
            self.customize_sidebar_menu(),
            anchor,
            handlers,
            window,
            cx,
        )
    }

    fn sidebar_menu_items(&self, cx: &mut Context<Self>) -> Vec<MenuItem<MainMenuAction>> {
        self.sidebar_header_actions_out_of_view(cx)
            .into_iter()
            .filter_map(|action| {
                Some(match action {
                    SidebarHeaderAction::Activity => {
                        let (label, key) = if self.activity_toggle_shows_activity() {
                            ("Show Activity", 'v')
                        } else {
                            ("Show Projects", 'p')
                        };
                        MenuItem::new(label, MainMenuAction::SwitchActivity)
                            .icon(SHOW_ACTIVITY_ICON)
                            .mnemonic(key)
                    }
                    SidebarHeaderAction::CommandPalette => {
                        MenuItem::new("Command Palette", MainMenuAction::CommandPalette)
                            .icon(COMMAND_PALETTE_ICON)
                            .mnemonic('c')
                            .shortcut(
                                self.shortcut_for_action("open_command_palette")
                                    .map(Into::into),
                            )
                    }
                    SidebarHeaderAction::Spaces => MenuItem::submenu(
                        "Switch Space",
                        self.main_menu_spaces(MainMenuAction::Space, cx),
                    )
                    .icon(SPACE_TRIGGER_ICON)
                    .mnemonic('w'),
                    SidebarHeaderAction::Customize => {
                        MenuItem::new("Customize Sidebar…", MainMenuAction::CustomizeSidebar)
                            .icon(icon::PREFERENCES)
                            .mnemonic('t')
                    }
                    SidebarHeaderAction::NewTab => MenuItem::new("New Tab", MainMenuAction::NewTab)
                        .icon("icons/plus.svg")
                        .shortcut(self.shortcut_for_action("new_tab").map(Into::into)),
                    SidebarHeaderAction::NewWorkspace => return None,
                })
            })
            .collect()
    }
}

fn main_menu(sidebar_items: Vec<MenuItem<MainMenuAction>>) -> ActionMenu<MainMenuAction> {
    ActionMenu::new()
        .item(
            MenuItem::new("New Session", MainMenuAction::NewSession)
                .icon(crate::app::sidebar::NEW_SESSION_ICON)
                .mnemonic('n'),
        )
        .item(
            MenuItem::new("Open Folder…", MainMenuAction::NewWorkspace)
                .icon(icon::NEW_WORKSPACE)
                .mnemonic('o'),
        )
        .item(
            MenuItem::new("Add Remote Host…", MainMenuAction::AddRemoteHost)
                .icon(icon::SERVER)
                .mnemonic('r'),
        )
        .item(
            MenuItem::new("Settings", MainMenuAction::Settings)
                .icon(icon::SETTINGS)
                .mnemonic('s'),
        )
        .separator()
        .items(sidebar_items)
        .separator()
        .item(
            MenuItem::submenu("Help", help_menu())
                .icon(icon::DOCUMENTATION)
                .mnemonic('h'),
        )
        .separator()
        .item(
            MenuItem::new("Check for Updates…", MainMenuAction::CheckForUpdates)
                .icon(icon::UPDATE)
                .mnemonic('u'),
        )
        .item(
            MenuItem::new("About Paneflow", MainMenuAction::About)
                .icon(icon::ABOUT)
                .mnemonic('a'),
        )
}

fn help_menu() -> ActionMenu<MainMenuAction> {
    ActionMenu::new()
        .item(
            MenuItem::new("Paneflow Documentation", MainMenuAction::Documentation)
                .icon(icon::DOCUMENTATION)
                .mnemonic('d'),
        )
        .item(
            MenuItem::new("What's New", MainMenuAction::WhatsNew)
                .icon(icon::WHATS_NEW)
                .mnemonic('w'),
        )
        .item(
            MenuItem::new("Automations", MainMenuAction::Automations)
                .icon(icon::AUTOMATIONS)
                .mnemonic('a'),
        )
        .item(
            MenuItem::new("Troubleshooting", MainMenuAction::Troubleshooting)
                .icon(icon::TROUBLESHOOTING)
                .mnemonic('t'),
        )
        .item(
            MenuItem::new("System Info…", MainMenuAction::SystemInfo)
                .icon(icon::SYSTEM_INFO)
                .mnemonic('i'),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(menu: &ActionMenu<MainMenuAction>) -> Vec<String> {
        use crate::ui_primitives::action_menu::MenuEntry;
        menu.entries()
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label_for_test().to_string(),
                MenuEntry::Separator => "---".to_string(),
                MenuEntry::Heading(label) => format!("# {label}"),
            })
            .collect()
    }

    #[test]
    fn the_main_menu_holds_what_files_and_help_held() {
        assert_eq!(
            outline(&main_menu(Vec::new())),
            [
                "New Session",
                "Open Folder…",
                "Add Remote Host…",
                "Settings",
                "---",
                "Help",
                "---",
                "Check for Updates…",
                "About Paneflow",
            ]
        );
        assert_eq!(
            outline(&help_menu()),
            [
                "Paneflow Documentation",
                "What's New",
                "Automations",
                "Troubleshooting",
                "System Info…",
            ]
        );
    }
}
