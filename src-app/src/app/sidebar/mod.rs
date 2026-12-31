mod activity_view;
pub(crate) mod agents;
mod agents_section;
pub(crate) mod context_menu;
pub(crate) mod customize_menu;
pub(crate) mod detached;
mod drop;
pub(crate) mod keyboard;
mod lane;
pub(crate) mod loader;
mod meta;
mod pane_fan;
mod pull_request;
mod resize;
mod selection;
pub(crate) mod space_switcher;
mod style;
mod tab_drag;
pub(crate) mod tab_hover_card;
mod tab_row;
pub(crate) mod tab_strip;
pub(crate) mod view;
mod workspace_row;

use crate::app::constants::SIDEBAR_TAB_CORNER_RADIUS;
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

use crate::ui_primitives::{AccessibleControlExt as _, AnimatedHoverExt as _};
use crate::{
    PaneFlowApp, SIDEBAR_WIDTH, TabDrag, TabKey, WorkspaceDrag, ai_types,
    app::pull_request::PullRequest,
    pane_drag::{PaneDrag, SurfaceDrag},
    settings::components::with_alpha,
    workspace::{Tab, Workspace},
};

fn remote_inset(row: gpui::Div) -> gpui::Div {
    row.mx(px(SIDEBAR_ROW_MARGIN_X))
        .pl(px(SIDEBAR_ROW_PADDING_LEFT))
        .pr(px(SIDEBAR_ROW_PADDING_RIGHT))
}

struct Machine {
    name: SharedString,
    id: String,
    glyph: &'static str,
    label: SharedString,
    first: bool,
    state: MachineState,
    notes: Vec<AnyElement>,
    opens: Option<(SharedString, SharedString)>,
}

#[derive(Default)]
struct MachineState {
    is_trying: bool,
    is_left_disconnected: bool,
    failure: Option<SharedString>,
}

impl MachineState {
    fn of(item: &crate::app::layout_bridge::sync::RemoteHost) -> Self {
        Self {
            is_trying: item.is_trying(),
            is_left_disconnected: item.is_left_disconnected(),
            failure: item.failure().map(SharedString::from),
        }
    }

    fn spoken(&self, label: &SharedString) -> SharedString {
        match self {
            Self {
                failure: Some(_), ..
            } => format!("{label}, not connected").into(),
            Self {
                is_trying: true, ..
            } => format!("{label}, connecting").into(),
            Self {
                is_left_disconnected: true,
                ..
            } => format!("{label}, disconnected").into(),
            _ => label.clone(),
        }
    }
}

fn machine_mark(
    id: &str,
    glyph: &'static str,
    state: MachineState,
    ink: gpui::Hsla,
    cx: &Context<PaneFlowApp>,
) -> gpui::Stateful<gpui::Div> {
    let (glyph, size, color) = match state.failure {
        Some(_) => (
            "icons/triangle-alert.svg",
            MACHINE_WARNING_SIZE,
            crate::app::constants::host_warning_color(),
        ),
        None => (glyph, SIDEBAR_TAB_TEXT_SIZE, ink),
    };
    let pulse = if state.is_trying {
        lane::working_pulse()
    } else {
        1.
    };
    let name = SharedString::from(format!("machine-mark-{id}"));
    let selector = name.to_string();
    div()
        .id(name)
        .debug_selector(|| selector)
        .flex_none()
        .w(px(MACHINE_MARK_WIDTH))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .opacity(pulse)
        .child(
            svg()
                .flex_none()
                .size(px(size))
                .path(glyph)
                .text_color(color),
        )
        .when_some(state.failure, |mark, failure| {
            let id = id.to_owned();
            mark.role(Role::Button)
                .aria_label(format!("{failure}. Retry"))
                .delayed_tooltip(crate::ui_primitives::text_tooltip_within(
                    failure,
                    px(MACHINE_FAILURE_WIDTH),
                ))
                .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.retry_host(&id, cx);
                }))
        })
}

fn machine_header(
    machine: Machine,
    ui: crate::theme::ColorPalette,
    cx: &Context<PaneFlowApp>,
) -> AnyElement {
    let Machine {
        name,
        id,
        glyph,
        label,
        first,
        state,
        notes,
        opens,
    } = machine;
    let ink = ui.text_color.opacity(if state.is_left_disconnected {
        MACHINE_DISCONNECTED_OPACITY
    } else {
        MACHINE_OPACITY
    });
    let spoken = state.spoken(&label);
    let mark = machine_mark(&id, glyph, state, ink, cx);
    let folded = crate::window_state::host_is_collapsed(&id);
    let (arrow, arrow_label) = if folded {
        ("icons/chevron-right.svg", "Expand Host")
    } else {
        ("icons/chevron-down.svg", "Collapse Host")
    };
    let arrow_name = SharedString::from(format!("{name}-arrow"));
    let selector = name.to_string();
    let fold = |id: &str| {
        let id = id.to_owned();
        cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.toggle_the_fold_of(&id, cx);
        })
    };
    let (fold_from_the_header, fold_from_the_arrow) = (fold(&id), fold(&id));
    let opens_on = id.clone();
    let open = cx.listener(move |this, _: &ClickEvent, window, cx| {
        cx.stop_propagation();
        this.new_session_on(&opens_on, window, cx);
    });
    let header = div()
        .mx(px(SIDEBAR_ROW_MARGIN_X))
        .mt(px(if first {
            MACHINE_FIRST_MARGIN
        } else {
            MACHINE_MARGIN
        }))
        .px(px(MACHINE_PADDING_X))
        .id(name)
        .debug_selector(|| selector)
        .role(Role::TreeItem)
        .aria_label(spoken)
        .aria_expanded(!folded)
        .cursor_default()
        .h(px(MACHINE_HEADER_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(MACHINE_GAP))
        .text_size(px(SIDEBAR_TAB_TEXT_SIZE))
        .text_color(ink)
        .on_activate(fold_from_the_header);
    let dragging = cx.has_active_drag();
    machine_menu(header, &id, cx)
        .animated_hover_element(move |row, reveal| {
            let hover = if dragging { 0. } else { reveal };
            let title = div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(label);
            let actions = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(MACHINE_GAP))
                .children(notes)
                .children(opens.map(|(name, label)| {
                    sidebar_heading_button(
                        name,
                        "icons/plus.svg",
                        label,
                        MACHINE_NEW_SESSION_OPACITY * hover,
                        ui,
                        open,
                    )
                }))
                .child(sidebar_heading_button(
                    arrow_name,
                    arrow,
                    arrow_label.into(),
                    SIDEBAR_HEADING_BUTTON_OPACITY * hover,
                    ui,
                    fold_from_the_arrow,
                ));
            row.extend([
                mark.into_any_element(),
                title.into_any_element(),
                actions.into_any_element(),
            ]);
        })
        .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic)
        .into_any_element()
}

fn foldable_machine_body(
    item: &crate::app::layout_bridge::sync::RemoteHost,
    rows: Vec<AnyElement>,
) -> AnyElement {
    let folded = crate::window_state::host_is_collapsed(&item.host.id);
    let height = item.body_height().clone();
    div()
        .id(SharedString::from(format!("remote-body-{}", item.host.id)))
        .flex_none()
        .animated_toggle(!folded, move |body, shown| {
            if shown <= 0. {
                return;
            }
            let natural = height.get();
            let measured = gpui::canvas(
                move |painted, _, _| height.set(f32::from(painted.size.height)),
                |_, _, _, _| {},
            );
            let content = div()
                .relative()
                .flex_none()
                .flex()
                .flex_col()
                .child(measured.absolute().inset_0())
                .children(rows);
            let clip = div().flex().flex_col().when(shown < 1., |clip| {
                clip.overflow_hidden().h(px((natural * shown).round()))
            });
            body.extend([clip.child(content).into_any_element()]);
        })
        .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic)
        .into_any_element()
}

fn machine_menu(
    machine: gpui::Stateful<gpui::Div>,
    id: &str,
    cx: &Context<PaneFlowApp>,
) -> gpui::Stateful<gpui::Div> {
    let id = id.to_owned();
    machine.on_aux_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
        if event.is_right_click()
            && let Some(position) = event.mouse_position()
        {
            this.open_host_menu(&id, position, cx);
            cx.stop_propagation();
        }
    }))
}

fn compact_machine_mark(
    id: SharedString,
    glyph: &'static str,
    name: SharedString,
    ui: crate::theme::ColorPalette,
) -> gpui::Stateful<gpui::Div> {
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(|| selector)
        .w_full()
        .h(px(MACHINE_COMPACT_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .flex_none()
                .size(px(SIDEBAR_TAB_TEXT_SIZE))
                .path(glyph)
                .text_color(ui.text_muted_color),
        )
        .aria_label(name.clone())
        .delayed_tooltip(crate::ui_primitives::text_tooltip(name))
}

const MACHINE_HEADER_HEIGHT: f32 = 32.0;
const MACHINE_COMPACT_HEIGHT: f32 = 28.0;
const MACHINE_MARK_WIDTH: f32 = 20.0;
const MACHINE_WARNING_SIZE: f32 = 44. / 3.;
const MACHINE_FAILURE_WIDTH: f32 = 280.0;
const MACHINE_PADDING_X: f32 = 4.0;
const MACHINE_GAP: f32 = 6.0;
const MACHINE_FIRST_MARGIN: f32 = 4.0;
const MACHINE_MARGIN: f32 = 12.0;
const MACHINE_OPACITY: f32 = 0.7;
const MACHINE_DISCONNECTED_OPACITY: f32 = 0.35;
const MACHINE_NEW_SESSION_OPACITY: f32 = 0.5;
const SIDEBAR_EMPTY_STATE_WIDTH: f32 = 192.0;
pub(super) const SIDEBAR_NEW_SESSION: &str = "New session";
pub(super) const NEW_SESSION_ICON: &str = "icons/new-session.svg";
const SIDEBAR_EMPTY_OPEN_FOLDER: &str = "Open folder";
const SIDEBAR_EMPTY_CLONE_REPO: &str = "Clone repository";
pub(crate) const COMMAND_PALETTE_ICON: &str = "icons/command-key.svg";
pub(crate) const SHOW_ACTIVITY_ICON: &str = "icons/menu/show.svg";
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
        .aria_label(label)
        .w_full()
        .justify_center()
        .child(div().text_color(ui.text_color).child(label));
    button.when_some(shortcut, |button, key| {
        let key = SharedString::from(key.to_owned());
        button.aria_keyshortcuts(key.clone()).child(
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(ui.text_muted_color)
                .child(key),
        )
    })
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

fn workspace_matches(workspace: &Workspace, query: &str) -> bool {
    query.is_empty()
        || [
            workspace.sidebar_title(),
            &workspace.cwd,
            &workspace.git_branch,
        ]
        .iter()
        .any(|value| value.to_lowercase().contains(query))
        || workspace
            .session_checkout()
            .is_some_and(|(_, branch)| branch.to_lowercase().contains(query))
}

fn sidebar_matching_tabs(
    workspace: &Workspace,
    query: &str,
    tab_text: impl Fn(&Tab) -> String,
) -> Option<Vec<usize>> {
    let workspace_matches = workspace_matches(workspace, query);
    let tabs: Vec<_> = workspace
        .tabs()
        .iter()
        .enumerate()
        .filter(|(_, tab)| workspace_matches || tab_text(tab).to_lowercase().contains(query))
        .map(|(index, _)| index)
        .collect();
    (workspace_matches || !tabs.is_empty()).then_some(tabs)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SidebarHeaderAction {
    Activity,
    CommandPalette,
    Spaces,
    Customize,
    NewWorkspace,
    NewTab,
}

pub(crate) fn sidebar_title_action_slots(
    sidebar_width: f32,
    brand_extent: f32,
    trailing: f32,
) -> usize {
    if sidebar_is_compact(sidebar_width) {
        return 0;
    }
    let room = sidebar_width
        - trailing
        - brand_extent.max(crate::app::constants::SIDEBAR_TITLE_LEADING_EXTENT)
        - crate::app::constants::SIDEBAR_TITLE_ACTIONS_INSET;
    (room / SIDEBAR_HEADER_BUTTON_WIDTH).floor().max(0.) as usize
}

const WORKER_FAILURE_WIDTH: f32 = 300.;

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
        "Get started".to_string()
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
}

impl SidebarRowMotion {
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
        .child(sidebar_header_glyph(
            SHOW_ACTIVITY_ICON,
            "sidebar-activity-group",
            if showing_activity {
                ui.text_color
            } else {
                sidebar_header_soft_ink(ui)
            },
            ui.text_color,
        ))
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
        sidebar_palette_button(
            "sidebar-command-palette",
            "sidebar-command-palette-group",
            COMMAND_PALETTE_ICON,
            open,
            ui,
        )
        .role(Role::Button)
        .aria_label("Command palette")
        .aria_expanded(open)
        .delayed_tooltip(crate::ui_primitives::text_tooltip(tooltip))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_activate(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.open_command_palette(window, cx);
        }))
        .into_any_element()
    }

    fn sidebar_header_actions(&self, slots: usize) -> Vec<SidebarHeaderAction> {
        if self.remote_hosts.active() {
            return vec![SidebarHeaderAction::NewTab];
        }
        let mut actions = vec![
            SidebarHeaderAction::Activity,
            SidebarHeaderAction::CommandPalette,
        ];
        if !self.cached_config.spaces.is_empty() {
            actions.push(SidebarHeaderAction::Spaces);
        }
        actions.extend([
            SidebarHeaderAction::Customize,
            SidebarHeaderAction::NewWorkspace,
        ]);
        let tab_slot = slots
            .checked_sub(1)
            .unwrap_or(actions.len())
            .min(actions.len());
        actions.insert(tab_slot, SidebarHeaderAction::NewTab);
        actions
    }

    fn sidebar_header_slots(&self, cx: &gpui::App) -> usize {
        match self.tab_strip.right_header {
            Some(header) if !header.holds_brand => 0,
            Some(header) => sidebar_title_action_slots(
                self.sidebar_width(),
                header.brand_extent,
                header.trailing,
            ),
            None => sidebar_title_action_slots(
                self.sidebar_width(),
                self.title_bar.read(cx).brand_extent.get(),
                0.,
            ),
        }
    }

    pub(crate) fn sidebar_header_actions_out_of_view(
        &self,
        cx: &gpui::App,
    ) -> Vec<SidebarHeaderAction> {
        if self.settings_section.is_some() {
            return Vec::new();
        }
        if self.tab_strip_shown() {
            return self
                .sidebar_header_actions(0)
                .into_iter()
                .filter(|action| {
                    !matches!(
                        action,
                        SidebarHeaderAction::Activity
                            | SidebarHeaderAction::CommandPalette
                            | SidebarHeaderAction::NewTab
                    )
                })
                .collect();
        }
        let shown = if self.primary_sidebar_visible() {
            self.sidebar_header_slots(cx)
        } else {
            0
        };
        self.sidebar_header_actions(shown)
            .into_iter()
            .skip(shown)
            .collect()
    }

    pub(crate) fn render_sidebar_title_actions(
        &self,
        ui: crate::theme::ColorPalette,
        left: f32,
        width: f32,
        height: gpui::Pixels,
        opacity: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slots = self.sidebar_header_slots(cx);
        let buttons: Vec<AnyElement> = self
            .sidebar_header_actions(slots)
            .into_iter()
            .take(slots)
            .filter_map(|action| match action {
                SidebarHeaderAction::Activity => self
                    .cached_config
                    .notifications
                    .tab_activity_enabled()
                    .then(|| self.render_sidebar_activity_button(ui, cx)),
                SidebarHeaderAction::CommandPalette => {
                    Some(self.render_sidebar_command_palette_button(ui, cx))
                }
                SidebarHeaderAction::Spaces => self.render_space_header(ui, cx),
                SidebarHeaderAction::Customize => {
                    Some(customize_menu::render_customize_sidebar_button(
                        self.customize_menu_state(),
                        ui,
                        cx,
                    ))
                }
                SidebarHeaderAction::NewWorkspace | SidebarHeaderAction::NewTab => {
                    let tab = action == SidebarHeaderAction::NewTab;
                    let (id, group, label, name, icon, ink) = if tab {
                        (
                            "sidebar-new-tab",
                            "sidebar-new-tab-group",
                            "New tab",
                            "new_tab",
                            "icons/plus.svg",
                            ui.text_muted_color,
                        )
                    } else {
                        (
                            "sidebar-new-workspace",
                            "sidebar-new-workspace-group",
                            SIDEBAR_EMPTY_OPEN_FOLDER,
                            "new_workspace",
                            "icons/folder-open.svg",
                            sidebar_header_soft_ink(ui),
                        )
                    };
                    let tooltip = self
                        .shortcut_for_action(name)
                        .map_or_else(|| label.to_owned(), |key| format!("{label}  {key}"));
                    let inactive =
                        tab && !self.remote_hosts.active() && self.shown_workspace_idx().is_none();
                    Some(
                        sidebar_header_button(id, group, false)
                            .when(inactive, |button| button.opacity(0.4))
                            .role(Role::Button)
                            .aria_label(label)
                            .delayed_tooltip(crate::ui_primitives::text_tooltip(tooltip))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                if tab {
                                    this.handle_new_tab(&crate::NewTab, window, cx);
                                } else {
                                    this.create_workspace_with_picker(window, cx);
                                }
                            }))
                            .child(sidebar_header_glyph(icon, group, ink, ui.text_color))
                            .into_any_element(),
                    )
                }
            })
            .collect();
        div()
            .absolute()
            .top_0()
            .left(px(left))
            .w(px(width))
            .h(height)
            .pr(px(crate::app::constants::SIDEBAR_TITLE_ACTIONS_INSET))
            .flex()
            .items_center()
            .justify_end()
            .opacity(opacity)
            .child(
                div()
                    .id("sidebar-title-actions")
                    .occlude()
                    .flex_none()
                    .flex()
                    .items_center()
                    .children(buttons),
            )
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

        let (before, after) = self.remote_hosts.around_this_computer();
        let grouped = self.machines_have_headers();
        if grouped {
            list = list.children(self.render_remote_hosts(before, compact, ui, cx));
        }
        if !self.activity_rows_shown()
            && !self.local_rows_are_folded("")
            && !self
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
        if grouped {
            list = list.child(self.render_this_computer(compact, ui, cx));
        }
        list = self.render_workspace_rows(list, &edge_fade, ui, window, cx);
        if grouped {
            list = list.children(self.render_remote_hosts(after, compact, ui, cx));
        }
        let fade = scroll_edge_fades(
            self.sidebar_scroll.clone(),
            self.sidebar_edge_fade_surface(window),
            edge_fade,
        );
        let agents = if self.agents_section_shown() && !compact {
            self.render_sidebar_agents(window, cx)
        } else {
            self.reset_agents_presence();
            None
        };
        let bubble_top = self.usage.bubble_top();
        sidebar = sidebar.child(crate::ui_primitives::clip_below_line(
            self.sidebar_list_wrapper(list, fade, cx).when_some(
                agents.as_ref().map(|(_, presence)| *presence),
                |tree, presence| tree.min_h(px(agents_section::AGENTS_TREE_MIN_HEIGHT * presence)),
            ),
            bubble_top.clone(),
        ));
        self.advance_sidebar_selection_motion(window);
        if let Some((agents, _)) = agents {
            sidebar = sidebar.child(crate::ui_primitives::clip_below_line(agents, bubble_top));
        }
        sidebar = sidebar.child(self.render_sidebar_footer(window, cx));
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
                let compact = sidebar_is_compact(self.sidebar_width());
                self.render_worker_failure(message, compact, ui, cx)
            }
        })
    }

    pub(crate) fn render_worker_failure_over_the_panes(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let crate::worker_bootstrap::Notice::Failed(message) = crate::worker_bootstrap::notice()?
        else {
            return None;
        };
        let fill = gpui::Hsla {
            a: 1.,
            ..ui.title_bar_color
        };
        Some(
            div()
                .absolute()
                .right(px(18.))
                .bottom(px(18.))
                .w(px(WORKER_FAILURE_WIDTH))
                .occlude()
                .debug_selector(|| "worker-failure".into())
                .child(
                    crate::settings::components::menu_surface_filled(div(), fill, ui)
                        .w_full()
                        .pt(px(SIDEBAR_ROW_MARGIN_X))
                        .pb(px(SIDEBAR_ROW_MARGIN_X - 4.))
                        .child(self.render_worker_failure(message, false, ui, cx)),
                )
                .into_any_element(),
        )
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
        compact: bool,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = SharedString::from(message.clone());
        if compact {
            let retry = sidebar_compact_tile(
                "worker-retry",
                sidebar_row_radius(),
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
                None,
            )
            .child(crate::ui_primitives::button_hover())
            .cursor_default()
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
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(SIDEBAR_ROW_SPACING))
            .child(sidebar_compact_tile(
                "sidebar-empty-new-session",
                sidebar_row_radius(),
                (NEW_SESSION_ICON, ui.text_muted_color),
                SIDEBAR_NEW_SESSION.into(),
                false,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.start_session(window, cx);
                }),
            ))
            .child(sidebar_compact_tile(
                "sidebar-empty-open-folder",
                sidebar_row_radius(),
                ("icons/folder-plus.svg", ui.text_muted_color),
                SIDEBAR_EMPTY_OPEN_FOLDER.into(),
                false,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.create_workspace_with_picker(window, cx);
                }),
            ))
            .into_any_element()
    }

    fn render_remote_hosts(
        &self,
        hosts: &[crate::app::layout_bridge::sync::RemoteHost],
        compact: bool,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        hosts
            .iter()
            .map(|item| {
                if compact {
                    self.render_compact_remote_host(item, ui, cx)
                } else {
                    self.render_remote_host(item, ui, cx)
                }
            })
            .collect()
    }

    fn render_this_computer(
        &self,
        compact: bool,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> AnyElement {
        use crate::app::layout_bridge::sync::THIS_COMPUTER;
        use crate::app::remote_hosts::{THIS_COMPUTER_LABEL, this_computer_glyph};
        if compact {
            return machine_menu(
                div()
                    .id("this-computer")
                    .flex_none()
                    .child(compact_machine_mark(
                        "this-computer-mark".into(),
                        this_computer_glyph(),
                        THIS_COMPUTER_LABEL.into(),
                        ui,
                    )),
                THIS_COMPUTER,
                cx,
            )
            .into_any_element();
        }
        let machine = Machine {
            name: "this-computer".into(),
            id: THIS_COMPUTER.to_owned(),
            glyph: this_computer_glyph(),
            label: THIS_COMPUTER_LABEL.into(),
            first: self.remote_hosts.around_this_computer().0.is_empty(),
            state: MachineState::default(),
            notes: Vec::new(),
            opens: Some((
                "this-computer-new-session".into(),
                "New Local Session".into(),
            )),
        };
        machine_header(machine, ui, cx)
    }

    fn render_remote_host(
        &self,
        item: &crate::app::layout_bridge::sync::RemoteHost,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = item.host.id.clone();
        let label = &item.host.label;
        let button = |name: String, spoken: String| {
            div()
                .id(SharedString::from(name))
                .role(Role::Button)
                .aria_label(SharedString::from(spoken))
                .flex_none()
                .rounded(rail_row_radius())
                .px(px(6.))
                .py(px(3.))
                .text_color(ui.text_muted_color)
                .child(crate::ui_primitives::button_hover())
                .hover(|style| style.text_color(ui.text_color))
                .cursor_default()
        };
        let install = item.install_address().map(|address| {
            button(
                format!("remote-install-{id}"),
                format!("Install Paneflow on {label}"),
            )
            .debug_selector(|| "remote-install".into())
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.install_on_a_remote_host(&address, window, cx);
            }))
            .child("Install")
        });
        let machine = Machine {
            name: SharedString::from(format!("remote-host-{id}")),
            id: id.clone(),
            glyph: crate::app::remote_hosts::host_glyph(item.host.icon.as_deref()),
            label: label.clone().into(),
            first: self.remote_hosts.at_the_ends(&id).0,
            state: MachineState::of(item),
            notes: install
                .into_iter()
                .map(IntoElement::into_any_element)
                .collect(),
            opens: item.is_live().then(|| {
                (
                    SharedString::from(format!("remote-new-session-{id}")),
                    SharedString::from(format!("New Session on {label}")),
                )
            }),
        };
        let rows = self.render_remote_rows(item, ui, cx);
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(machine_header(machine, ui, cx))
            .child(foldable_machine_body(item, rows))
            .into_any_element()
    }

    fn render_remote_rows(
        &self,
        item: &crate::app::layout_bridge::sync::RemoteHost,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let label = &item.host.label;
        item.rows()
            .iter()
            .flat_map(|row| {
                let server = item.host.id.clone();
                let workspace = row.workspace_id;
                let detached = self.render_remote_detached(&server, workspace, ui, cx);
                let selected = self.remote_hosts.selected(&server, workspace);
                let ports = item.ports_line(workspace);
                let named = match &ports {
                    Some(ports) => {
                        format!("{label}: {}, listening: {ports}", row.title)
                    }
                    None => format!("{label}: {}", row.title),
                };
                let name = format!("remote-{server}-{workspace}");
                let title = div()
                    .id(SharedString::from(name.clone()))
                    .debug_selector(|| name)
                    .role(Role::TreeItem)
                    .aria_level(1)
                    .aria_selected(selected)
                    .cursor_default()
                    .rounded(SIDEBAR_TAB_CORNER_RADIUS)
                    .when(selected, |row| {
                        row.bg(crate::app::constants::sidebar_tab_hover_background())
                    })
                    .hover(|style| style.bg(crate::app::constants::sidebar_tab_hover_background()))
                    .on_activate(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.remote_hosts.select(&server, workspace);
                        cx.notify();
                    }))
                    .aria_label(SharedString::from(named))
                    .py(px(SIDEBAR_ROW_PADDING_Y))
                    .truncate()
                    .text_color(ui.text_color)
                    .child(row.title.clone())
                    .children(ports.map(|ports| {
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(ui.text_muted_color)
                            .child(ports)
                    }));
                std::iter::once(remote_inset(div()).child(title).into_any_element())
                    .chain(detached.into_iter().map(IntoElement::into_any_element))
            })
            .collect()
    }

    fn render_compact_remote_host(
        &self,
        item: &crate::app::layout_bridge::sync::RemoteHost,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let label = &item.host.label;
        let name = SharedString::from(item.failure().unwrap_or_else(|| label.clone()));
        let mark = compact_machine_mark(
            SharedString::from(format!("remote-mark-{}", item.host.id)),
            crate::app::remote_hosts::host_glyph(item.host.icon.as_deref()),
            name,
            ui,
        );
        let group = div().id(SharedString::from(format!("remote-host-{}", item.host.id)));
        machine_menu(group, &item.host.id, cx)
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(SIDEBAR_ROW_SPACING))
            .child(mark)
            .children(item.rows().iter().flat_map(|row| {
                let server = item.host.id.clone();
                let workspace = row.workspace_id;
                let detached = self.render_remote_detached(&server, workspace, ui, cx);
                let selected = self.remote_hosts.selected(&server, workspace);
                let tile = sidebar_compact_tile(
                    format!("remote-{server}-{workspace}"),
                    SIDEBAR_TAB_CORNER_RADIUS,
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
                .into_any_element();
                std::iter::once(tile).chain(detached.into_iter().map(IntoElement::into_any_element))
            }))
            .into_any_element()
    }

    fn render_sidebar_empty_state(
        &self,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
                            "sidebar-empty-new-session",
                            SIDEBAR_NEW_SESSION,
                            self.shortcut_for_action("new_session"),
                            ui,
                        )
                        .on_activate(cx.listener(
                            |this, _: &ClickEvent, window, cx| {
                                this.start_session(window, cx);
                            },
                        )),
                    )
                    .child(
                        sidebar_empty_state_button(
                            "sidebar-empty-open-folder",
                            SIDEBAR_EMPTY_OPEN_FOLDER,
                            self.shortcut_for_action("new_workspace"),
                            ui,
                        )
                        .on_activate(cx.listener(
                            |this, _: &ClickEvent, window, cx| {
                                this.create_workspace_with_picker(window, cx);
                            },
                        )),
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

    fn machines_have_headers(&self) -> bool {
        !self.activity_rows_shown() && self.remote_hosts.iter().next().is_some()
    }

    fn local_rows_are_folded(&self, query: &str) -> bool {
        self.machines_have_headers()
            && query.is_empty()
            && !sidebar_is_compact(self.sidebar_width())
            && crate::window_state::host_is_collapsed(
                crate::app::layout_bridge::sync::THIS_COMPUTER,
            )
    }

    #[cfg(test)]
    pub(crate) fn sidebar_rows_for_test(&self, cx: &gpui::App) -> usize {
        self.sidebar_rows("", cx).len()
    }

    pub(crate) fn sidebar_child_of_row(&self, index: usize) -> usize {
        let headers = if self.machines_have_headers() {
            self.remote_hosts.around_this_computer().0.len() + 1
        } else {
            0
        };
        headers + index * 2 + 2
    }

    fn sidebar_rows(&self, query: &str, cx: &gpui::App) -> Vec<SidebarRow> {
        if self.activity_rows_shown() || self.local_rows_are_folded(query) {
            return Vec::new();
        }
        let compact = sidebar_is_compact(self.sidebar_width());
        let order = self.sidebar_display_order();
        let mut rows = Vec::with_capacity(order.len());
        for i in order {
            let ws = &self.workspaces[i];
            let Some(tabs) = sidebar_matching_tabs(ws, query, |tab| self.tab_text(tab, cx).shown)
                .or_else(|| {
                    self.a_detached_terminal_matches(i, query, cx)
                        .then(Vec::new)
                })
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
                        ui,
                        cx,
                    )
                    .into_any_element(),
                SidebarRow::Tab(i, tab_idx) => {
                    with_tab_style(self.cached_config.sidebar_tab_style, || {
                        self.render_tab_row(
                            i,
                            tab_idx,
                            keyboard_focused && self.sidebar_cursor_matches(*row),
                            ui,
                            cx,
                        )
                        .into_any_element()
                    })
                }
            };
            let key = *row;
            let (SidebarRow::Folder(ws_idx) | SidebarRow::Tab(ws_idx, _)) = *row;
            let ends_its_workspace = !matches!(
                animated_rows.get(k + 1),
                Some((SidebarRow::Tab(next, _), _)) if *next == ws_idx
            );
            let workspace = (query.is_empty() && !animating).then(|| self.workspaces[ws_idx].id);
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
            let (shift, moving) = self
                .sidebar_tab_drag
                .drops
                .workspace_offset(self.workspaces[ws_idx].id, now);
            let heading = if tab_id.is_none() {
                self.sidebar_tab_drag
                    .drops
                    .heading_correction(self.workspaces[ws_idx].id, now)
            } else {
                0.
            };
            let offset = offset + shift + heading;
            let content = if lifted || moving {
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
                                let drops = &mut this.sidebar_tab_drag.drops;
                                if k == 0 {
                                    drops.clear_groups();
                                }
                                if let Some(workspace) = workspace {
                                    let mut resting = bounds;
                                    resting.origin.y -= px(offset);
                                    drops.record(workspace, tab_id, resting, ends_its_workspace);
                                }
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
                    .top_0()
                    .left_0()
                    .size_full(),
                );
            let height = self
                .sidebar_row_motion
                .borrow()
                .heights
                .get(row)
                .copied()
                .unwrap_or(SIDEBAR_ROW_PADDING_Y * 2. + SIDEBAR_ROW_LINE_HEIGHT);
            let row_slot = edge_faded(sidebar_list_row(natural, *amount, height), edge_fade);
            let detached = if ends_its_workspace {
                self.sidebar_detached_rows(ws_idx, &query, compact, cx)
            } else {
                Vec::new()
            };
            list = if detached.is_empty() {
                list.child(row_slot)
            } else {
                let app = cx.weak_entity();
                let measure = gpui::canvas(
                    move |bounds, _, cx| {
                        if let Some(id) = workspace {
                            let _ = app.update(cx, |this, _| {
                                this.sidebar_tab_drag.drops.extend_group(id, bounds)
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full();
                list.child(
                    div()
                        .relative()
                        .flex_none()
                        .w_full()
                        .child(row_slot)
                        .children(detached.into_iter().map(|held| {
                            let row = self.render_detached_row(held, ui, cx);
                            let row = if moving {
                                gpui::deferred(row)
                                    .with_priority(tab_drag::LIFTED_ROW_LAYER)
                                    .into_any_element()
                            } else {
                                row.into_any_element()
                            };
                            edge_faded(div().relative().top(px(shift)).child(row), edge_fade)
                        }))
                        .child(measure),
                )
            };
        }
        if self.sidebar_tab_drag.is_animating(now) {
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
                cx.listener(|this, e: &gpui::DragMoveEvent<WorkspaceDrag>, _, cx| {
                    this.sidebar_tab_drag
                        .drops
                        .move_workspace(e.drag(cx).id, e.event.position);
                    cx.notify();
                }),
            )
            .on_drag_move(
                cx.listener(|this, e: &gpui::DragMoveEvent<TabDrag>, _window, cx| {
                    let drag = e.drag(cx).clone();
                    if this.drag_sidebar_tab(&drag, e.event.position) {
                        cx.notify();
                    }
                }),
            )
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, _window, cx| {
                    this.open_checked_workspace_folders(paths.paths().to_vec(), cx);
                }),
            )
            .child(list)
            .child(fade)
            .child(
                crate::ui_primitives::floating_scrollbar::floating_scrollbar(
                    self.sidebar_scroll.clone(),
                    crate::theme::active_palette().scrollbar_bar_color,
                ),
            )
            .child(Self::render_sidebar_drop_placeholder(cx))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_empty_sidebar_offers_a_session_a_folder_and_a_clone_as_named_buttons() {
        use crate::ui_primitives::AccessibleControlExt as _;
        use gpui::accesskit::{Action, Node, Role};
        let ui = crate::theme::active_palette();
        for (id, label, shortcut) in [
            (
                "sidebar-empty-new-session",
                super::SIDEBAR_NEW_SESSION,
                None,
            ),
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
            "Get started"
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
