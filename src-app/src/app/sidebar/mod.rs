mod activity_view;
pub(crate) mod agents;
mod agents_section;
pub(crate) mod context_menu;
pub(crate) mod customize_menu;
mod drop;
mod folder_glyph;
pub(crate) mod keyboard;
mod lane;
mod meta;
mod pane_fan;
mod pull_request;
mod resize;
mod selection;
mod space_switcher;
mod style;
mod tab_drag;
mod tab_row;
pub(crate) mod view;
mod workspace_row;

use crate::ui_primitives::TooltipDelayExt;
use gpui::{
    AnyElement, AppContext, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Role, SharedString, Styled, Window, div, prelude::*,
    px, svg,
};

use crate::ui_primitives::scroll_edge_fade::{
    EdgeFadeLine, EdgeFadeSurface, edge_faded, scroll_edge_fades,
};
use crate::ui_primitives::squircle_skin;
pub(crate) use agents_section::AgentsSection;
use drop::*;
pub(crate) use folder_glyph::{FolderGlyphs, folder_glyphs};
use keyboard::{SIDEBAR_ROW_MENU_HINT, SIDEBAR_ROW_MENU_SHORTCUT};
pub(crate) use lane::SpinnerClock;
use lane::{Lane, infer_lane, render_lane_slot};
use meta::*;
pub(crate) use resize::SidebarResize;
pub(crate) use selection::*;
pub(crate) use space_switcher::{default_space_mark, space_mark};
pub(crate) use style::*;
use tab_drag::RowRect;
pub(crate) use tab_drag::SidebarTabDrag;
use tab_row::{checkout_diffstat_visible, tab_has_own_checkout, workspace_checkout};

use crate::ui_primitives::AccessibleControlExt as _;
use crate::{
    PaneFlowApp, SIDEBAR_WIDTH, TabDrag, TabKey, WorkspaceDrag, WorkspaceDragPreview, ai_types,
    app::pull_request::PullRequest,
    pane_drag::PaneDrag,
    settings::components::with_alpha,
    workspace::{Tab, Workspace},
};

const SIDEBAR_EMPTY_STATE_WIDTH: f32 = 192.0;
const SIDEBAR_EMPTY_OPEN_FOLDER: &str = "Open folder";
const SIDEBAR_EMPTY_CLONE_REPO: &str = "Clone repository";
const COMMAND_PALETTE_ICON: &str = "icons/command-key.svg";
const SHOW_ACTIVITY_ICON: &str = "icons/menu/show.svg";
const SHOW_ACTIVITY_LABEL: &str = "Show activity";
const SHOW_PROJECTS_LABEL: &str = "Show projects";

fn sidebar_empty_state_button(
    id: &'static str,
    label: &'static str,
    shortcut: Option<&str>,
    ui: crate::theme::ColorPalette,
) -> gpui::Stateful<gpui::Div> {
    let button = crate::settings::components::select_item(SharedString::from(id), false, ui)
        .role(gpui::Role::Button)
        .aria_label(label);
    let button = match shortcut {
        Some(key) => button.aria_keyshortcuts(SharedString::from(key.to_string())),
        None => button,
    };
    button
        .w_full()
        .justify_center()
        .child(div().text_color(ui.text_color).child(label))
}

fn sidebar_motion_topology(workspaces: &[Workspace], shown: &[usize]) -> Vec<(u64, Vec<u64>)> {
    shown
        .iter()
        .map(|&i| {
            let ws = &workspaces[i];
            (ws.id, ws.tabs().iter().map(|tab| tab.id).collect())
        })
        .collect()
}

fn sidebar_matching_tabs(
    workspace: &Workspace,
    query: &str,
    tab_text: impl Fn(&Tab) -> String,
) -> Option<Vec<usize>> {
    let workspace_matches = query.is_empty()
        || [&workspace.title, &workspace.cwd, &workspace.git_branch]
            .iter()
            .any(|value| value.to_lowercase().contains(query));
    let tabs: Vec<_> = workspace
        .tabs()
        .iter()
        .enumerate()
        .filter(|(_, tab)| workspace_matches || tab_text(tab).to_lowercase().contains(query))
        .map(|(index, _)| index)
        .collect();
    (workspace_matches || !tabs.is_empty()).then_some(tabs)
}

const SIDEBAR_SCROLLBAR_TINT: f32 = 0.25;

pub(crate) fn sidebar_title_action_slots(sidebar_width: f32, brand_extent: f32) -> usize {
    if sidebar_is_compact(sidebar_width) {
        return 0;
    }
    let room = sidebar_width
        - brand_extent.max(crate::app::constants::SIDEBAR_TITLE_LEADING_EXTENT)
        - crate::app::constants::SIDEBAR_TITLE_ACTIONS_INSET;
    (room / SIDEBAR_HEADER_BUTTON_WIDTH).floor().max(0.) as usize
}

fn worker_notice_shell(fill: gpui::Hsla) -> gpui::Div {
    div()
        .flex_none()
        .mx(px(SIDEBAR_ROW_MARGIN_X))
        .mb(px(4.))
        .pl(px(SIDEBAR_ROW_PADDING_LEFT))
        .pr(px(SIDEBAR_ROW_PADDING_RIGHT))
        .py(px(SIDEBAR_ROW_PADDING_Y))
        .rounded(rail_row_radius())
        .bg(fill)
        .flex()
        .flex_col()
        .gap(px(4.))
}

fn sidebar_no_match_message(query: &str, ui: crate::theme::ColorPalette) -> gpui::Div {
    div()
        .px(px(SIDEBAR_ROW_MARGIN_X + SIDEBAR_ROW_PADDING_LEFT))
        .py(px(8.))
        .text_color(ui.text_muted_color)
        .text_size(crate::ui_primitives::BODY_EMPHASIS)
        .child(format!("No workspaces or tabs match \"{query}\""))
}

fn sidebar_empty_state_message(
    config: &paneflow_config::schema::PaneFlowConfig,
    active_space: Option<&paneflow_config::schema::SpaceId>,
) -> String {
    if config.spaces.is_empty() {
        "Open a folder to start a workspace".to_string()
    } else {
        format!(
            "No workspaces in {}",
            crate::app::spaces::space_label(config, active_space)
        )
    }
}

#[derive(Default)]
pub(crate) struct SidebarOrderCache {
    signature: Option<u64>,
    order: Vec<usize>,
}

struct SidebarRenderTimeCanary {
    start: std::time::Instant,
    workspace_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SidebarRow {
    Folder(usize),
    Tab(usize, usize),
}

#[derive(Default)]
pub(crate) struct SidebarRowMotion {
    topology: Vec<(u64, Vec<u64>)>,
    query: String,
    initialized: bool,
    compact: bool,
    rows: Vec<(SidebarRow, f32)>,
    from: Vec<(SidebarRow, f32)>,
    target: Vec<SidebarRow>,
    started: Option<std::time::Instant>,
    heights: std::collections::HashMap<SidebarRow, f32>,
    folds: std::collections::HashMap<u64, FolderFold>,
}

#[derive(Clone, Copy)]
struct FolderFold {
    expanded: bool,
    from: f32,
    started: Option<std::time::Instant>,
}

impl FolderFold {
    fn openness_at(&self, now: std::time::Instant) -> f32 {
        let to = if self.expanded { 1. } else { 0. };
        let Some(started) = self.started else {
            return to;
        };
        let progress =
            (now.duration_since(started).as_secs_f32() / SIDEBAR_MOTION.as_secs_f32()).min(1.);
        let eased = 1. - (1. - progress).powi(3);
        self.from + (to - self.from) * eased
    }

    fn is_animating(&self, now: std::time::Instant) -> bool {
        self.started
            .is_some_and(|started| now.duration_since(started) < SIDEBAR_MOTION)
    }
}

impl SidebarRowMotion {
    fn folder_openness(&mut self, ws_id: u64, expanded: bool, now: std::time::Instant) -> f32 {
        let fold = self.folds.entry(ws_id).or_insert(FolderFold {
            expanded,
            from: 0.,
            started: None,
        });
        if fold.expanded != expanded {
            fold.from = fold.openness_at(now);
            fold.expanded = expanded;
            fold.started = (!crate::ui_primitives::reduce_motion()).then_some(now);
        }
        if !fold.is_animating(now) {
            fold.started = None;
        }
        fold.openness_at(now)
    }

    fn folds_animating(&self, now: std::time::Instant) -> bool {
        self.folds.values().any(|fold| fold.is_animating(now))
    }

    fn lay_out(&mut self, compact: bool) {
        if self.compact != compact {
            self.compact = compact;
            self.initialized = false;
            self.heights.clear();
        }
    }

    fn sample(&mut self, now: std::time::Instant) {
        let Some(started) = self.started else { return };
        let progress =
            (now.duration_since(started).as_secs_f32() / SIDEBAR_MOTION.as_secs_f32()).min(1.);
        let eased = 1. - (1. - progress).powi(3);
        for (row, amount) in &mut self.rows {
            let from = self
                .from
                .iter()
                .find(|(key, _)| key == row)
                .map_or(0., |(_, value)| *value);
            let to = if self.target.contains(row) { 1. } else { 0. };
            *amount = from + (to - from) * eased;
        }
        if progress >= 1. {
            self.rows.retain(|(_, amount)| *amount > 0.);
            self.started = None;
        }
    }

    fn update(
        &mut self,
        topology: Vec<(u64, Vec<u64>)>,
        query: &str,
        target: &[SidebarRow],
        order: &[SidebarRow],
        now: std::time::Instant,
    ) {
        self.sample(now);
        if !self.initialized || self.topology != topology || crate::ui_primitives::reduce_motion() {
            if self.topology != topology {
                self.heights.clear();
                self.folds.clear();
            }
            self.rows = target.iter().map(|row| (*row, 1.)).collect();
            self.started = None;
        } else if self.query != query || self.target != target {
            self.from = self.rows.clone();
            self.rows = order
                .iter()
                .filter_map(|row| {
                    let amount = self
                        .from
                        .iter()
                        .find(|(key, _)| key == row)
                        .map_or(0., |(_, value)| *value);
                    (amount > 0. || target.contains(row)).then_some((*row, amount))
                })
                .collect();
            self.started = Some(now);
        }
        self.initialized = true;
        self.topology = topology;
        self.query = query.to_string();
        self.target = target.to_vec();
    }
}

impl SidebarRenderTimeCanary {
    fn new(workspace_count: usize) -> Self {
        Self {
            start: std::time::Instant::now(),
            workspace_count,
        }
    }
}

impl Drop for SidebarRenderTimeCanary {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        if elapsed > std::time::Duration::from_millis(16) {
            tracing::debug!(
                target: "paneflow_app::sidebar",
                "render_sidebar exceeded 16ms frame budget: {:.2}ms across {} workspaces",
                elapsed.as_secs_f64() * 1000.0,
                self.workspace_count
            );
        }
    }
}

impl PaneFlowApp {
    fn sidebar_filter_query(&self, cx: &gpui::App) -> String {
        if sidebar_is_compact(self.sidebar_width()) {
            return String::new();
        }
        self.sidebar_filter_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase()
    }

    fn sidebar_filter_label(&self, label: String, cx: &gpui::App) -> gpui::StyledText {
        let query = self.sidebar_filter_query(cx);
        crate::ui_primitives::highlight_matches(label, &query)
    }

    fn sidebar_order_signature(
        workspaces: &[Workspace],
        active_space: Option<&paneflow_config::schema::SpaceId>,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        workspaces.len().hash(&mut hasher);
        active_space.hash(&mut hasher);
        for workspace in workspaces {
            workspace.id.hash(&mut hasher);
            workspace.space.hash(&mut hasher);
            match &workspace.repo_root {
                Some(root) => root.hash(&mut hasher),
                None => 0u8.hash(&mut hasher),
            }
        }
        hasher.finish()
    }

    pub(crate) fn compute_display_order(
        workspaces: &[Workspace],
        space: Option<&paneflow_config::schema::SpaceId>,
    ) -> Vec<usize> {
        let mut repo_members: std::collections::HashMap<&std::path::Path, Vec<usize>> =
            std::collections::HashMap::new();
        let mut placed: Vec<bool> = workspaces
            .iter()
            .map(|workspace| !crate::app::spaces::in_space(workspace, space))
            .collect();
        for (index, workspace) in workspaces.iter().enumerate() {
            if placed[index] {
                continue;
            }
            if let Some(root) = &workspace.repo_root {
                repo_members.entry(root.as_path()).or_default().push(index);
            }
        }

        let mut order = Vec::with_capacity(workspaces.len());
        for (index, workspace) in workspaces.iter().enumerate() {
            if placed[index] {
                continue;
            }
            if let Some(root) = &workspace.repo_root
                && let Some(members) = repo_members.get(root.as_path())
                && members.len() >= 2
            {
                for &member in members {
                    order.push(member);
                    placed[member] = true;
                }
                continue;
            }
            order.push(index);
            placed[index] = true;
        }
        order
    }

    fn render_sidebar_activity_button(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let showing_activity = self.activity_view_open();
        let label = if showing_activity {
            SHOW_PROJECTS_LABEL
        } else {
            SHOW_ACTIVITY_LABEL
        };
        sidebar_header_button(
            "sidebar-activity",
            "sidebar-activity-group",
            showing_activity,
        )
        .role(Role::Button)
        .aria_label(label)
        .delayed_tooltip(crate::ui_primitives::text_tooltip(label))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.toggle_activity_view(cx);
        }))
        .child(
            gpui::svg()
                .path(SHOW_ACTIVITY_ICON)
                .size(px(SIDEBAR_HEADER_ICON_WIDTH))
                .flex_none()
                .text_color(if showing_activity {
                    ui.text_color
                } else {
                    ui.text_muted_color
                })
                .group_hover("sidebar-activity-group", move |style| {
                    style.text_color(ui.text_color)
                }),
        )
        .into_any_element()
    }

    fn render_sidebar_command_palette_button(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tooltip = self
            .shortcut_for_action("open_command_palette")
            .map_or_else(
                || "Command palette".to_string(),
                |key| format!("Command palette  {key}"),
            );
        let open = self.command_palette_open;
        sidebar_header_button(
            "sidebar-command-palette",
            "sidebar-command-palette-group",
            open,
        )
        .role(Role::Button)
        .aria_label("Command palette")
        .aria_expanded(open)
        .delayed_tooltip(crate::ui_primitives::text_tooltip(tooltip))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.open_command_palette(window, cx);
        }))
        .child(
            gpui::svg()
                .path(COMMAND_PALETTE_ICON)
                .size(px(SIDEBAR_HEADER_ICON_WIDTH))
                .flex_none()
                .text_color(if open {
                    ui.text_color
                } else {
                    ui.text_muted_color
                })
                .group_hover("sidebar-command-palette-group", move |style| {
                    style.text_color(ui.text_color)
                }),
        )
        .into_any_element()
    }

    pub(crate) fn render_sidebar_title_actions(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let new_workspace_tooltip = self.shortcut_for_action("new_workspace").map_or_else(
            || "New workspace".to_string(),
            |key| format!("New workspace  {key}"),
        );
        let slots = sidebar_title_action_slots(
            self.sidebar_width(),
            self.title_bar.read(cx).brand_extent.get(),
        );
        let buttons: Vec<AnyElement> = [
            Some(
                self.render_sidebar_activity_button(ui, cx)
                    .into_any_element(),
            ),
            Some(
                self.render_sidebar_command_palette_button(ui, cx)
                    .into_any_element(),
            ),
            self.render_space_header(ui, cx)
                .map(IntoElement::into_any_element),
            Some(
                customize_menu::render_customize_sidebar_button(
                    customize_menu::CustomizeMenuState {
                        open: self.sidebar_customize_menu_open,
                        show: self.cached_config.sidebar_show,
                        all_expanded: self.all_workspaces_expanded(),
                        spaces_declared: !self.cached_config.spaces.is_empty(),
                    },
                    SIDEBAR_HEADER_ICON_WIDTH,
                    ui,
                    cx,
                )
                .into_any_element(),
            ),
            Some(
                sidebar_header_button(
                    "sidebar-new-workspace",
                    "sidebar-new-workspace-group",
                    false,
                )
                .role(Role::Button)
                .aria_label("New workspace")
                .delayed_tooltip(crate::ui_primitives::text_tooltip(new_workspace_tooltip))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.create_workspace_with_picker(window, cx);
                }))
                .child(
                    gpui::svg()
                        .path("icons/folder-plus.svg")
                        .size(px(SIDEBAR_HEADER_ICON_WIDTH))
                        .flex_none()
                        .text_color(ui.text_muted_color)
                        .group_hover("sidebar-new-workspace-group", move |style| {
                            style.text_color(ui.text_color)
                        }),
                )
                .into_any_element(),
            ),
        ]
        .into_iter()
        .flatten()
        .take(slots)
        .collect();
        div()
            .id("sidebar-title-actions")
            .occlude()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .children(buttons)
            .into_any_element()
    }

    pub(crate) fn render_sidebar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        crate::work_counters::count(&crate::work_counters::SIDEBAR_RENDERS);
        pane_fan::begin_sidebar_frame(window.is_window_active());
        let _render_canary = SidebarRenderTimeCanary::new(self.workspaces.len());
        let ui = crate::theme::active_palette();
        let compact = sidebar_is_compact(self.sidebar_width());
        let mut sidebar = div()
            .font_family("Geist")
            .text_size(px(13.))
            .font_weight(FontWeight::NORMAL)
            .relative()
            .w(px(self.sidebar_width()))
            .flex_shrink_0()
            .h_full()
            .bg(self.sidebar_chrome_background())
            .flex()
            .flex_col();

        if let Some(banner) = self.render_worker_notice(ui, cx) {
            sidebar = sidebar.child(banner);
        }

        let mut list = div()
            .id("workspace-list")
            .role(Role::Tree)
            .aria_label("Workspaces")
            .track_focus(&self.sidebar_focus)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .key_context("WorkspacesSidebar")
            .on_key_down(cx.listener(Self::handle_sidebar_key_down))
            .flex_1()
            .min_w_0()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            .flex()
            .flex_col()
            .when(compact, |list| {
                list.pt(px(SIDEBAR_COMPACT_LIST_PADDING_TOP))
            })
            .pb(px(4.))
            .child(pane_fan::fan_stage());

        if !self
            .workspaces
            .iter()
            .any(|ws| crate::app::spaces::in_space(ws, self.active_space.as_ref()))
        {
            list = list.child(if compact {
                self.render_compact_empty_state(ui, cx)
            } else {
                self.render_sidebar_empty_state(ui, cx).into_any_element()
            });
        }

        let edge_fade = EdgeFadeLine::default();
        list = self.render_workspace_rows(list, &edge_fade, ui, window, cx);
        list = list.children(self.remote_hosts.iter().map(|item| {
            if compact {
                return self.render_compact_remote_host(item, ui, cx);
            }
            let id = item.host.id.clone();
            let action = item.action();
            let label = &item.host.label;
            let toggle = div()
                .id(SharedString::from(format!("remote-{id}")))
                .role(Role::Button)
                .aria_label(SharedString::from(format!("{action} {label}")))
                .flex_none()
                .rounded(rail_row_radius())
                .px(px(6.))
                .py(px(3.))
                .text_color(ui.text_muted_color)
                .hover(|style| {
                    style
                        .bg(crate::app::constants::sidebar_tab_hover_background())
                        .text_color(ui.text_color)
                })
                .cursor_pointer()
                .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.remote_hosts.toggle(&id, this.app_wake.clone());
                    cx.notify();
                }))
                .child(action);
            div()
                .flex_none()
                .flex()
                .flex_col()
                .mx(px(SIDEBAR_ROW_MARGIN_X))
                .pl(px(SIDEBAR_ROW_PADDING_LEFT))
                .pr(px(SIDEBAR_ROW_PADDING_RIGHT))
                .mt(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(12.))
                        .text_color(ui.text_muted_color)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(label.clone()),
                        )
                        .child(toggle),
                )
                .when(item.reconnecting(), |list| {
                    list.child(
                        div()
                            .id(SharedString::from(format!("reconnecting-{}", item.host.id)))
                            .role(Role::Status)
                            .aria_label("Reconnecting")
                            .text_size(px(11.))
                            .text_color(ui.text_muted_color)
                            .child("Reconnecting"),
                    )
                })
                .children(item.error.iter().map(|message| {
                    div()
                        .id(SharedString::from(format!("remote-error-{}", item.host.id)))
                        .role(Role::Status)
                        .aria_label(SharedString::from(format!("{label}: {message}")))
                        .text_size(px(11.))
                        .text_color(ui.danger_color)
                        .child(message.clone())
                }))
                .children(item.rows().iter().map(|row| {
                    let server = item.host.id.clone();
                    let workspace = row.workspace_id;
                    let selected = self.remote_hosts.selected(&server, workspace);
                    div()
                        .id(SharedString::from(format!(
                            "remote-{}-{}",
                            item.host.id, row.workspace_id
                        )))
                        .role(Role::TreeItem)
                        .aria_level(1)
                        .aria_selected(selected)
                        .cursor_pointer()
                        .rounded(rail_row_radius())
                        .when(selected, |row| {
                            row.bg(crate::app::constants::sidebar_tab_hover_background())
                        })
                        .hover(|style| {
                            style.bg(crate::app::constants::sidebar_tab_hover_background())
                        })
                        .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.remote_hosts.select(&server, workspace);
                            cx.notify();
                        }))
                        .aria_label(SharedString::from(format!("{label}: {}", row.title)))
                        .py(px(SIDEBAR_ROW_PADDING_Y))
                        .truncate()
                        .text_color(ui.text_color)
                        .child(row.title.clone())
                }))
        }));
        let fade = scroll_edge_fades(
            self.sidebar_scroll.clone(),
            self.sidebar_edge_fade_surface(window),
            edge_fade,
        );
        let agents_shown = self.agents_section_shown() && !compact;
        let bubble_top = self.usage.bubble_top();
        sidebar = sidebar.child(crate::ui_primitives::clip_below_line(
            self.sidebar_list_wrapper(list, fade, cx)
                .when(agents_shown, |tree| {
                    tree.min_h(px(agents_section::AGENTS_TREE_MIN_HEIGHT))
                }),
            bubble_top.clone(),
        ));
        self.advance_sidebar_selection_motion(window);
        if agents_shown {
            sidebar = sidebar.child(crate::ui_primitives::clip_below_line(
                self.render_sidebar_agents(window, cx),
                bubble_top,
            ));
        }
        sidebar = sidebar.child(self.render_sidebar_settings_footer(window, cx));
        sidebar
    }

    fn render_worker_notice(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(match crate::worker_bootstrap::notice()? {
            crate::worker_bootstrap::Notice::Waiting(step) => self.render_server_wait(step, ui),
            crate::worker_bootstrap::Notice::Failed(message) => {
                self.render_worker_failure(message, ui, cx)
            }
        })
    }

    fn render_server_wait(&self, step: &'static str, ui: crate::theme::ColorPalette) -> AnyElement {
        let name = SharedString::from(crate::app::server_wait::message(step));
        if sidebar_is_compact(self.sidebar_width()) {
            return sidebar_compact_status("server-wait", "icons/clock.svg", name, ui)
                .into_any_element();
        }
        worker_notice_shell(crate::app::constants::sidebar_tab_hover_background())
            .id("server-wait")
            .role(Role::Status)
            .aria_label(name)
            .text_size(px(11.))
            .child(
                div()
                    .text_color(ui.text_color)
                    .child(crate::worker_bootstrap::WAITING_FOR_THE_SERVER),
            )
            .child(
                div()
                    .debug_selector(|| step.to_string())
                    .text_color(ui.text_muted_color)
                    .child(step),
            )
            .into_any_element()
    }

    fn render_worker_failure(
        &self,
        message: String,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = SharedString::from(message.clone());
        if sidebar_is_compact(self.sidebar_width()) {
            let retry = sidebar_compact_tile(
                "worker-retry",
                ("icons/triangle-alert.svg", ui.danger_color),
                SharedString::from(format!("{message}. Retry")),
                false,
                cx.listener(|_this, _: &ClickEvent, _window, cx| {
                    crate::worker_bootstrap::retry();
                    cx.notify();
                }),
            );
            return retry.into_any_element();
        }
        let mut banner = worker_notice_shell(with_alpha(ui.danger_color, 0.08)).child(
            div()
                .text_size(px(11.))
                .text_color(ui.danger_color)
                .child(label),
        );
        let hover_bg = crate::app::constants::sidebar_tab_hover_background();
        banner = banner.child(
            squircle_skin(
                div()
                    .id("worker-retry")
                    .self_start()
                    .px(px(6.))
                    .py(px(2.))
                    .flex()
                    .items_center()
                    .justify_center(),
                "worker-retry-group",
                px(6.),
                None,
                Some(hover_bg),
            )
            .cursor_pointer()
            .on_activate(cx.listener(|_this, _: &ClickEvent, _window, cx| {
                crate::worker_bootstrap::retry();
                cx.notify();
            }))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(ui.text_muted_color)
                    .child("Retry"),
            ),
        );
        banner.into_any_element()
    }

    fn render_compact_empty_state(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        sidebar_compact_tile(
            "sidebar-empty-open-folder",
            ("icons/folder-plus.svg", ui.text_muted_color),
            SIDEBAR_EMPTY_OPEN_FOLDER.into(),
            false,
            cx.listener(|this, _: &ClickEvent, window, cx| {
                this.create_workspace_with_picker(window, cx);
            }),
        )
        .into_any_element()
    }

    fn render_compact_remote_host(
        &self,
        item: &crate::app::layout_bridge::sync::RemoteHost,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let label = &item.host.label;
        let name = SharedString::from(match &item.error {
            Some(message) => format!("{label}: {message}"),
            None if item.reconnecting() => format!("{label}: Reconnecting"),
            None => label.clone(),
        });
        let divider = sidebar_compact_divider(ui, false)
            .id(SharedString::from(format!(
                "remote-divider-{}",
                item.host.id
            )))
            .mx(px(sidebar_row_margin_x(self.sidebar_width())))
            .aria_label(name.clone())
            .delayed_tooltip(crate::ui_primitives::text_tooltip(name));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(SIDEBAR_ROW_SPACING))
            .child(divider)
            .children(item.rows().iter().map(|row| {
                let server = item.host.id.clone();
                let workspace = row.workspace_id;
                let selected = self.remote_hosts.selected(&server, workspace);
                sidebar_compact_tile(
                    format!("remote-{server}-{workspace}"),
                    ("icons/terminal.svg", ui.text_muted_color),
                    SharedString::from(format!("{label}: {}", row.title)),
                    selected,
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.remote_hosts.select(&server, workspace);
                        cx.notify();
                    }),
                )
                .role(Role::TreeItem)
                .aria_level(1)
                .aria_selected(selected)
            }))
    }

    fn render_sidebar_empty_state(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let open_key = self
            .shortcut_for_action("new_workspace")
            .map(str::to_string);
        let divider = || div().flex_1().h(px(1.)).bg(ui.divider_color);

        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(16.))
            .child(
                div()
                    .w(px(SIDEBAR_EMPTY_STATE_WIDTH))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .pb(px(8.))
                            .text_center()
                            .text_size(px(11.))
                            .text_color(ui.text_muted_color)
                            .child(self.sidebar_empty_state_message()),
                    )
                    .child(
                        sidebar_empty_state_button(
                            "sidebar-empty-open-folder",
                            SIDEBAR_EMPTY_OPEN_FOLDER,
                            open_key.as_deref(),
                            ui,
                        )
                        .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.create_workspace_with_picker(window, cx);
                        }))
                        .when_some(open_key, |button, key| {
                            button.child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(ui.text_muted_color)
                                    .child(key),
                            )
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .py(px(2.))
                            .child(divider())
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(10.))
                                    .text_color(ui.text_muted_color)
                                    .child("or"),
                            )
                            .child(divider()),
                    )
                    .child(
                        sidebar_empty_state_button(
                            "sidebar-empty-clone-repo",
                            SIDEBAR_EMPTY_CLONE_REPO,
                            None,
                            ui,
                        )
                        .on_activate(cx.listener(
                            |this, _: &ClickEvent, window, cx| {
                                this.open_clone_repo(window, cx);
                            },
                        )),
                    ),
            )
    }

    fn sidebar_empty_state_message(&self) -> String {
        sidebar_empty_state_message(&self.cached_config, self.active_space.as_ref())
    }

    fn sidebar_display_order(&self) -> Vec<usize> {
        let signature = Self::sidebar_order_signature(&self.workspaces, self.active_space.as_ref());
        if self.sidebar_order_cache.borrow().signature != Some(signature) {
            let order = Self::compute_display_order(&self.workspaces, self.active_space.as_ref());
            let mut cache = self.sidebar_order_cache.borrow_mut();
            cache.order = order;
            cache.signature = Some(signature);
        }
        self.sidebar_order_cache.borrow().order.clone()
    }

    fn sidebar_rows(&self, query: &str, cx: &gpui::App) -> Vec<SidebarRow> {
        if self.activity_rows_shown() {
            return Vec::new();
        }
        let compact = sidebar_is_compact(self.sidebar_width());
        let order = self.sidebar_display_order();
        let mut rows = Vec::with_capacity(order.len());
        for i in order {
            let ws = &self.workspaces[i];
            let Some(tabs) = sidebar_matching_tabs(ws, query, |tab| self.tab_text(tab, cx).shown)
            else {
                continue;
            };
            if self.sidebar_row_leaving(SidebarRow::Folder(i)) {
                continue;
            }
            rows.push(SidebarRow::Folder(i));
            let unfolded = ws.sidebar_expanded || !query.is_empty();
            if compact || unfolded && !ws.is_empty_shell() {
                for tab_idx in tabs {
                    let row = SidebarRow::Tab(i, tab_idx);
                    if !self.sidebar_row_leaving(row) {
                        rows.push(row);
                    }
                }
            }
        }
        rows
    }

    fn all_workspaces_expanded(&self) -> Option<bool> {
        if self.activity_view_open() {
            return None;
        }
        let mut rows_somewhere = false;
        let mut all = true;
        for ws in self
            .workspaces
            .iter()
            .filter(|ws| crate::app::spaces::in_space(ws, self.active_space.as_ref()))
        {
            if ws.is_empty_shell() {
                continue;
            }
            rows_somewhere = true;
            all &= ws.sidebar_expanded;
        }
        rows_somewhere.then_some(all)
    }

    fn render_workspace_rows(
        &self,
        mut list: gpui::Stateful<gpui::Div>,
        edge_fade: &EdgeFadeLine,
        ui: crate::theme::ColorPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let query = self.sidebar_filter_query(cx);
        if self.activity_rows_shown() {
            return self.render_activity_rows(list, edge_fade, ui, cx);
        }
        let compact = sidebar_is_compact(self.sidebar_width());
        let rows = self.sidebar_rows(&query, cx);
        let keyboard_focused = self.sidebar_focus.is_focused(window);
        let shown_order = Self::compute_display_order(&self.workspaces, self.active_space.as_ref());
        let topology = sidebar_motion_topology(&self.workspaces, &shown_order);
        let order: Vec<_> = shown_order
            .into_iter()
            .flat_map(|i| {
                std::iter::once(SidebarRow::Folder(i)).chain(
                    (0..self.workspaces[i].tab_count()).map(move |tab| SidebarRow::Tab(i, tab)),
                )
            })
            .collect();
        let (animated_rows, animating) = {
            let mut motion = self.sidebar_row_motion.borrow_mut();
            motion.lay_out(compact);
            motion.update(topology, &query, &rows, &order, std::time::Instant::now());
            (motion.rows.clone(), motion.started.is_some())
        };
        if animating {
            window.request_animation_frame();
        }
        if rows.is_empty() && !query.is_empty() && !animating {
            list = list.child(sidebar_no_match_message(&query, ui));
        }
        let slots = sidebar_drop_slots(&rows, self.workspaces.len());
        let folder = folder_glyphs(
            self.cached_config.resolved_workspace_icon(),
            window.scale_factor(),
        );
        let indent_guide = self.cached_config.sidebar_show.indent_guide_enabled() && !compact;
        let seams: Vec<_> = (0..animated_rows.len())
            .map(|k| {
                let (above, _) = *animated_rows.get(k.checked_sub(1)?)?;
                let (below, _) = animated_rows[k];
                self.sidebar_selection_seam(
                    above,
                    below,
                    sidebar_seam_inset(above, below, indent_guide),
                )
            })
            .collect();
        self.join_sidebar_selection(&seams);
        let now = std::time::Instant::now();
        let dragging = cx.has_active_drag();
        for (k, (row, amount)) in animated_rows.iter().enumerate() {
            let spacing = match row {
                SidebarRow::Folder(_) if !compact || k == 0 => 0.,
                SidebarRow::Folder(_) | SidebarRow::Tab(..) => SIDEBAR_ROW_SPACING,
            };
            let bridge = self.render_sidebar_seam(seams[k], ui);
            if query.is_empty() && !animating {
                let divider = self.render_drop_divider(k, slots[k], spacing, ui, cx);
                list = match bridge {
                    Some(bridge) => list.child(edge_faded(
                        div()
                            .relative()
                            .flex_none()
                            .w_full()
                            .child(bridge)
                            .child(divider),
                        edge_fade,
                    )),
                    None => list.child(divider),
                };
            } else {
                list = list.child(edge_faded(
                    div()
                        .relative()
                        .flex_none()
                        .h(px(spacing * amount))
                        .children(bridge),
                    edge_fade,
                ));
            }
            let content = match *row {
                SidebarRow::Folder(i) => self
                    .render_workspace_row(
                        i,
                        k == 0,
                        keyboard_focused && self.sidebar_cursor_matches(*row),
                        folder,
                        ui,
                        cx,
                    )
                    .into_any_element(),
                SidebarRow::Tab(i, tab_idx) => self
                    .render_tab_row(
                        i,
                        tab_idx,
                        keyboard_focused && self.sidebar_cursor_matches(*row),
                        ui,
                        cx,
                    )
                    .into_any_element(),
            };
            let key = *row;
            let app = cx.weak_entity();
            let tab_id = match *row {
                SidebarRow::Tab(i, tab_idx) => self
                    .workspaces
                    .get(i)
                    .and_then(|ws| ws.tabs().get(tab_idx))
                    .map(|tab| tab.id),
                SidebarRow::Folder(_) => None,
            };
            let (offset, lifted) = tab_id.map_or((0., false), |id| {
                self.sidebar_tab_drag.row_offset(id, dragging, now)
            });
            let content = if lifted {
                gpui::deferred(content)
                    .with_priority(tab_drag::LIFTED_ROW_LAYER)
                    .into_any_element()
            } else {
                content
            };
            let natural = div()
                .relative()
                .top(px(offset))
                .flex_none()
                .w_full()
                .child(content)
                .child(
                    gpui::canvas(
                        move |bounds, _, cx| {
                            let _ = app.update(cx, |this, _| {
                                this.sidebar_row_motion
                                    .borrow_mut()
                                    .heights
                                    .insert(key, f32::from(bounds.size.height));
                                if let Some(id) = tab_id {
                                    this.sidebar_tab_drag.record_rect(
                                        id,
                                        RowRect {
                                            top: f32::from(bounds.origin.y) - offset,
                                            height: f32::from(bounds.size.height),
                                        },
                                    );
                                }
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                );
            let height = self
                .sidebar_row_motion
                .borrow()
                .heights
                .get(row)
                .copied()
                .unwrap_or(SIDEBAR_ROW_PADDING_Y * 2. + SIDEBAR_ROW_LINE_HEIGHT);
            list = list.child(edge_faded(
                sidebar_list_row(natural, *amount, height),
                edge_fade,
            ));
        }
        if self
            .sidebar_row_motion
            .borrow()
            .folds_animating(std::time::Instant::now())
            || self.sidebar_tab_drag.is_animating(now)
        {
            window.request_animation_frame();
        }
        if query.is_empty()
            && !animating
            && let Some(&trailing) = slots.last()
        {
            list = list.child(self.render_drop_divider(
                rows.len(),
                trailing,
                SIDEBAR_ROW_SPACING,
                ui,
                cx,
            ));
        }
        list
    }

    fn sidebar_chrome_background(&self) -> gpui::Hsla {
        crate::app::constants::cockpit_chrome_background(
            crate::theme::active_palette().title_bar_color,
            self.backdrop.is_blended(),
        )
    }

    pub(super) fn sidebar_edge_fade_surface(&self, window: &Window) -> EdgeFadeSurface {
        let theme = crate::theme::active_palette();
        let chrome_background = self.sidebar_chrome_background();
        let shell = if window.is_window_active() {
            theme.title_bar_color
        } else {
            theme.title_bar_inactive_color
        };
        let backdrop = crate::app::constants::cockpit_shell_background(shell, self.backdrop);
        EdgeFadeSurface::behind([chrome_background, backdrop])
    }

    pub(crate) fn sidebar_list_wrapper(
        &self,
        list: gpui::Stateful<gpui::Div>,
        fade: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id("sidebar-list-wrapper")
            .relative()
            .group(SIDEBAR_DROP_GROUP)
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .on_drag_move(
                cx.listener(|this, e: &gpui::DragMoveEvent<TabDrag>, _window, cx| {
                    let drag = e.drag(cx).clone();
                    if this.drag_sidebar_tab(&drag, e.event.position, cx) {
                        cx.notify();
                    }
                }),
            )
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, _window, cx| {
                    this.open_workspace_folders(paths.paths(), cx);
                }),
            )
            .child(list)
            .child(fade)
            .child(
                crate::ui_primitives::floating_scrollbar::floating_scrollbar(
                    self.sidebar_scroll.clone(),
                    crate::theme::active_palette()
                        .overlay_tint_color
                        .opacity(SIDEBAR_SCROLLBAR_TINT),
                ),
            )
            .child(Self::render_sidebar_drop_placeholder(cx))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_empty_sidebar_offers_open_folder_and_clone_repository_as_named_buttons() {
        use crate::ui_primitives::AccessibleControlExt as _;
        use gpui::accesskit::{Action, Node, Role};
        let ui = crate::theme::active_palette();
        for (id, label, shortcut) in [
            (
                "sidebar-empty-open-folder",
                super::SIDEBAR_EMPTY_OPEN_FOLDER,
                Some("⌘⇧N"),
            ),
            (
                "sidebar-empty-clone-repo",
                super::SIDEBAR_EMPTY_CLONE_REPO,
                None,
            ),
        ] {
            let button = super::sidebar_empty_state_button(id, label, shortcut, ui)
                .on_activate(|_, _, _| {});
            let role = gpui::Element::a11y_role(&button).expect("a role");
            let mut node = Node::new(role);
            gpui::Element::write_a11y_info(&button, &mut node);
            assert_eq!(role, Role::Button, "{label}");
            assert_eq!(node.label(), Some(label));
            assert_eq!(node.keyboard_shortcut(), shortcut);
            assert!(node.supports_action(Action::Click), "{label}");
        }
    }

    fn space(n: u8) -> paneflow_config::schema::SpaceId {
        paneflow_config::schema::SpaceId::parse(&format!(
            "550e8400-e29b-41d4-a716-4466554400{n:02}"
        ))
        .unwrap()
    }

    fn workspace(id: u64, space: Option<paneflow_config::schema::SpaceId>) -> super::Workspace {
        let mut workspace = super::Workspace::empty_with_cwd_and_id(
            id,
            format!("ws{id}"),
            std::path::PathBuf::new(),
        );
        workspace.space = space;
        workspace
    }

    #[test]
    fn switching_spaces_replaces_the_rows_without_animation() {
        let workspaces = vec![
            workspace(1, None),
            workspace(2, Some(space(1))),
            workspace(3, None),
        ];
        let now = std::time::Instant::now();
        let mut motion = super::SidebarRowMotion::default();

        let default_order = super::PaneFlowApp::compute_display_order(&workspaces, None);
        let default_rows: Vec<_> = default_order
            .iter()
            .map(|&i| super::SidebarRow::Folder(i))
            .collect();
        motion.update(
            super::sidebar_motion_topology(&workspaces, &default_order),
            "",
            &default_rows,
            &default_rows,
            now,
        );

        let work_order = super::PaneFlowApp::compute_display_order(&workspaces, Some(&space(1)));
        assert_eq!(work_order, vec![1]);
        let work_rows = vec![super::SidebarRow::Folder(1)];
        motion.update(
            super::sidebar_motion_topology(&workspaces, &work_order),
            "",
            &work_rows,
            &work_rows,
            now + std::time::Duration::from_millis(10),
        );
        assert!(motion.started.is_none(), "a space switch must not animate");
        assert_eq!(motion.rows, vec![(super::SidebarRow::Folder(1), 1.)]);
    }

    #[test]
    fn the_motion_topology_only_lists_the_shown_workspaces() {
        let workspaces = vec![
            workspace(1, None),
            workspace(2, Some(space(1))),
            workspace(3, None),
        ];
        let order = super::PaneFlowApp::compute_display_order(&workspaces, None);
        let topology = super::sidebar_motion_topology(&workspaces, &order);
        let ids: Vec<u64> = topology.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, vec![1, 3]);
    }

    #[test]
    fn an_empty_space_names_itself_in_the_sidebar_empty_state() {
        let mut config = paneflow_config::schema::PaneFlowConfig::default();
        assert_eq!(
            super::sidebar_empty_state_message(&config, None),
            "Open a folder to start a workspace"
        );
        config.spaces.push(paneflow_config::schema::SpaceConfig {
            id: space(1),
            name: "Work".to_string(),
            color: None,
            avatar: None,
            env: Default::default(),
        });
        assert_eq!(
            super::sidebar_empty_state_message(&config, Some(&space(1))),
            "No workspaces in Work"
        );
        assert_eq!(
            super::sidebar_empty_state_message(&config, None),
            "No workspaces in Default"
        );
    }

    #[test]
    fn sidebar_row_motion_animates_a_folder_that_folds_and_unfolds() {
        let now = std::time::Instant::now();
        let folder = super::SidebarRow::Folder(0);
        let tab = super::SidebarRow::Tab(0, 0);
        let topology = vec![(1, vec![10])];
        let order = [folder, tab];
        let mut motion = super::SidebarRowMotion::default();
        motion.update(topology.clone(), "", &[folder, tab], &order, now);
        assert_eq!(motion.rows, vec![(folder, 1.), (tab, 1.)]);

        let folded = now + std::time::Duration::from_millis(10);
        motion.update(topology.clone(), "", &[folder], &order, folded);
        assert!(motion.started.is_some());
        motion.sample(folded + std::time::Duration::from_millis(90));
        let (_, fading) = motion.rows[1];
        assert!(fading > 0. && fading < 1.);
        motion.sample(folded + std::time::Duration::from_millis(180));
        assert_eq!(motion.rows, vec![(folder, 1.)]);

        let unfolded = folded + std::time::Duration::from_millis(200);
        motion.update(topology, "", &[folder, tab], &order, unfolded);
        assert_eq!(motion.rows, vec![(folder, 1.), (tab, 0.)]);
        motion.sample(unfolded + std::time::Duration::from_millis(180));
        assert_eq!(motion.rows, vec![(folder, 1.), (tab, 1.)]);
    }

    #[test]
    fn folder_icon_crossfades_on_toggle_and_rests_on_first_sight() {
        let now = std::time::Instant::now();
        let mut motion = super::SidebarRowMotion::default();
        assert_eq!(motion.folder_openness(7, true, now), 1.);
        assert!(!motion.folds_animating(now));

        let folded = now + std::time::Duration::from_millis(10);
        assert_eq!(motion.folder_openness(7, false, folded), 1.);
        assert!(motion.folds_animating(folded));
        let midway = folded + std::time::Duration::from_millis(90);
        let fading = motion.folder_openness(7, false, midway);
        assert!(fading > 0. && fading < 1.);

        let reopened = motion.folder_openness(7, true, midway);
        assert_eq!(reopened, fading);
        let settled = midway + std::time::Duration::from_millis(180);
        assert_eq!(motion.folder_openness(7, true, settled), 1.);
        assert!(!motion.folds_animating(settled));
    }

    #[test]
    fn sidebar_row_motion_fades_out_and_removes_rows_at_completion() {
        let now = std::time::Instant::now();
        let row = super::SidebarRow::Folder(0);
        let mut motion = super::SidebarRowMotion {
            rows: vec![(row, 1.)],
            from: vec![(row, 1.)],
            started: Some(now),
            ..Default::default()
        };
        motion.sample(now + super::SIDEBAR_MOTION / 2);
        assert!((motion.rows[0].1 - 0.125).abs() < 0.001);
        motion.sample(now + super::SIDEBAR_MOTION);
        assert!(motion.rows.is_empty());
        assert!(motion.started.is_none());
    }

    #[test]
    fn sidebar_row_motion_reverses_from_current_visibility() {
        let now = std::time::Instant::now();
        let row = super::SidebarRow::Folder(0);
        let mut motion = super::SidebarRowMotion {
            rows: vec![(row, 1.)],
            from: vec![(row, 1.)],
            started: Some(now),
            ..Default::default()
        };
        let retarget = now + std::time::Duration::from_millis(60);
        motion.sample(retarget);
        let current = motion.rows[0].1;
        motion.from = motion.rows.clone();
        motion.target = vec![row];
        motion.started = Some(retarget);
        motion.sample(retarget);
        assert_eq!(motion.rows[0].1, current);
        motion.sample(retarget + std::time::Duration::from_millis(90));
        assert!(motion.rows[0].1 > current);
        motion.sample(retarget + std::time::Duration::from_millis(180));
        assert_eq!(motion.rows, vec![(row, 1.)]);
        assert!(motion.started.is_none());
    }
}
