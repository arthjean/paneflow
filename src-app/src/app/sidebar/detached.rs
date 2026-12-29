use std::path::Path;

use gpui::{Pixels, Point};
use paneflow_agents::host_row::HostAgentRow;
use paneflow_config::schema::SessionId;
use paneflow_layout::{Op, Place, Surface, SurfaceId};

use super::*;
use crate::agent_launcher::TerminalAgent;
use crate::app::layout_bridge::sync::RemoteWorkspace;
use crate::app::menu_icons as icon;
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::AnimatedHoverExt;
use crate::ui_primitives::action_menu::{ActionMenu, MenuItem};

const DETACHED_MARK_SIZE: Pixels = px(11.);
pub(super) const REMOTE_NOT_CONNECTED: &str = "That server is not connected.";
const DETACHED_BADGE_OPACITY: f32 = 0.6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DetachedAt {
    pub(crate) remote: Option<RemoteWorkspace>,
    pub(crate) surface: SurfaceId,
}

impl DetachedAt {
    pub(crate) fn here(surface: SurfaceId) -> Self {
        Self {
            remote: None,
            surface,
        }
    }

    fn key(&self) -> String {
        match &self.remote {
            Some(remote) => format!("{}-{}", remote.host, self.surface.0),
            None => self.surface.0.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DetachedTerminal {
    pub(crate) at: DetachedAt,
    pub(crate) session: Option<SessionId>,
    pub(crate) name: String,
    pub(crate) agent: Option<TerminalAgent>,
    pub(crate) ended: bool,
}

impl DetachedTerminal {
    fn of(
        at: DetachedAt,
        surface: &Surface,
        row: Option<&HostAgentRow>,
        prefer_generated_titles: bool,
    ) -> Self {
        let name = if surface.is_terminal() || surface.has_session() {
            crate::pane_text::of_session(
                row,
                surface.display_name(),
                surface.definition.cwd.as_deref(),
                prefer_generated_titles,
            )
        } else {
            surface
                .display_name()
                .unwrap_or_else(|| surface.type_name())
                .to_string()
        };
        Self {
            at,
            session: surface.session().cloned(),
            name: crate::tab_text::pretty(&name),
            agent: row.and_then(crate::pane_text::program_of_row),
            ended: row.is_some_and(|row| !row.live),
        }
    }

    pub(crate) fn state_word(&self) -> &'static str {
        if self.ended {
            "detached, ended"
        } else {
            "detached terminal"
        }
    }

    fn mark(&self) -> &'static str {
        if self.ended { "Ended" } else { "Detached" }
    }

    fn explanation(&self) -> String {
        let state = if self.ended {
            "Its program ended outside any tab. Click to show it in a new tab."
        } else {
            "Runs outside any tab. Click to show it in a new tab."
        };
        format!("{}\n{state}", self.name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DetachedMenu {
    pub(crate) at: DetachedAt,
    pub(crate) position: Point<Pixels>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DetachedAction {
    Show(DetachedAt),
    Close(DetachedAt),
}

fn detached_menu_items(at: DetachedAt) -> [MenuItem<DetachedAction>; 2] {
    [
        MenuItem::new("Show in New Tab", DetachedAction::Show(at.clone())).icon(icon::ADD),
        MenuItem::new("Close Terminal", DetachedAction::Close(at))
            .icon(icon::CLOSE)
            .describe("Close Terminal and end its program")
            .tooltip("Ends the program running in this terminal"),
    ]
}

impl PaneFlowApp {
    fn detached_surfaces(&self, ws_idx: usize) -> &[Surface] {
        self.workspaces
            .get(ws_idx)
            .and_then(|ws| self.layout.detached_in(ws.id))
            .unwrap_or_default()
    }

    pub(crate) fn detached_terminals(
        &self,
        ws_idx: usize,
        cx: &gpui::App,
    ) -> Vec<DetachedTerminal> {
        let prefer_generated_titles = crate::pane_text::prefer_generated_titles(cx);
        self.detached_surfaces(ws_idx)
            .iter()
            .map(|surface| {
                let row = surface
                    .session()
                    .and_then(|session| self.host_agent_row(session));
                DetachedTerminal::of(
                    DetachedAt::here(surface.id),
                    surface,
                    row,
                    prefer_generated_titles,
                )
            })
            .collect()
    }

    pub(crate) fn remote_detached_terminals(
        &self,
        remote: &RemoteWorkspace,
        cx: &gpui::App,
    ) -> Vec<DetachedTerminal> {
        let prefer_generated_titles = crate::pane_text::prefer_generated_titles(cx);
        self.remote_hosts
            .detached_at(remote)
            .into_iter()
            .map(|(surface, row)| {
                let at = DetachedAt {
                    remote: Some(remote.clone()),
                    surface: surface.id,
                };
                DetachedTerminal::of(at, &surface, row, prefer_generated_titles)
            })
            .collect()
    }

    pub(super) fn render_remote_detached(
        &self,
        host: &str,
        workspace: u64,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> Vec<gpui::Div> {
        let remote = RemoteWorkspace {
            host: host.to_owned(),
            workspace,
        };
        self.remote_detached_terminals(&remote, cx)
            .into_iter()
            .map(|held| self.render_detached_row(held, ui, cx))
            .collect()
    }

    pub(super) fn sidebar_detached_rows(
        &self,
        ws_idx: usize,
        query: &str,
        compact: bool,
        cx: &gpui::App,
    ) -> Vec<DetachedTerminal> {
        let Some(ws) = self.workspaces.get(ws_idx) else {
            return Vec::new();
        };
        let unfolded = compact || ws.sidebar_expanded || ws.is_empty_shell() || !query.is_empty();
        if !unfolded || self.detached_surfaces(ws_idx).is_empty() {
            return Vec::new();
        }
        let mut rows = self.detached_terminals(ws_idx, cx);
        if !workspace_matches(ws, query) {
            rows.retain(|row| row.name.to_lowercase().contains(query));
        }
        rows
    }

    pub(super) fn a_detached_terminal_matches(
        &self,
        ws_idx: usize,
        query: &str,
        cx: &gpui::App,
    ) -> bool {
        !query.is_empty()
            && !self
                .sidebar_detached_rows(ws_idx, query, false, cx)
                .is_empty()
    }

    pub(crate) fn run_detached_action(
        &mut self,
        action: DetachedAction,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.detached_menu = None;
        let (DetachedAction::Show(at) | DetachedAction::Close(at)) = &action;
        if let Some(remote) = &at.remote {
            let sent = match &action {
                DetachedAction::Show(_) => self.remote_hosts.show_detached(remote, at.surface),
                DetachedAction::Close(_) => self.remote_hosts.close_detached(remote, at.surface),
            };
            if !sent {
                self.show_toast(REMOTE_NOT_CONNECTED, cx);
            }
            cx.notify();
            return;
        }
        self.adopt_layout(cx);
        let surface = at.surface;
        let op = match action {
            DetachedAction::Show(_) => {
                let Some(workspace) = self.layout.workspace_detaching(surface) else {
                    return;
                };
                self.remote_hosts.local();
                let place = Place::NewTab {
                    workspace,
                    tab: paneflow_layout::TabId(self.reserve_layout_id()),
                    slot: paneflow_layout::SlotId(self.reserve_layout_id()),
                };
                Op::PlaceSurface {
                    surface,
                    place,
                    focus: true,
                }
            }
            DetachedAction::Close(_) => Op::CloseSurface {
                surface,
                keep_last: false,
                undoable_for_secs: self.undoable_at_the_server(),
            },
        };
        if self.layout.workspace_detaching(surface).is_none() {
            return;
        }
        self.note_layout_focus(window, cx);
        if let Err(error) = self.apply_layout_op(op, cx) {
            log::debug!("paneflow: a detached terminal was left as it is: {error}");
        }
        cx.notify();
    }

    pub(crate) fn detached_menu_shown(&self) -> Option<DetachedMenu> {
        self.detached_menu
            .clone()
            .filter(|menu| match &menu.at.remote {
                Some(remote) => self
                    .remote_hosts
                    .detached_at(remote)
                    .iter()
                    .any(|(surface, _)| surface.id == menu.at.surface),
                None => self.layout.workspace_detaching(menu.at.surface).is_some(),
            })
    }

    pub(crate) fn render_detached_menu(
        &self,
        menu: DetachedMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handlers = self.menu_handlers(
            cx,
            |this, action: &DetachedAction, window, cx| {
                this.run_detached_action(action.clone(), window, cx);
            },
            |this| this.detached_menu = None,
        );
        context_menu::render_context_menu(
            "detached-terminal-menu",
            ActionMenu::new().items(detached_menu_items(menu.at)),
            menu.position,
            handlers,
            window,
            cx,
        )
    }

    pub(super) fn detached_submenu(
        &self,
        ws_idx: usize,
        cx: &gpui::App,
    ) -> Option<ActionMenu<context_menu::WorkspaceMenuAction>> {
        let detached = self.detached_terminals(ws_idx, cx);
        (!detached.is_empty()).then(|| {
            detached.into_iter().fold(ActionMenu::new(), |menu, held| {
                let wrap = context_menu::WorkspaceMenuAction::Detached;
                let id = held.at.key();
                menu.separator()
                    .heading(held.name.clone())
                    .item(
                        MenuItem::new(
                            "Show in New Tab",
                            wrap(DetachedAction::Show(held.at.clone())),
                        )
                        .id(format!("detached-show-{id}"))
                        .describe(format!("Show {} in a new tab", held.name))
                        .icon(icon::ADD),
                    )
                    .item(
                        MenuItem::new("Close Terminal", wrap(DetachedAction::Close(held.at)))
                            .id(format!("detached-close-{id}"))
                            .describe(format!("Close {} and end its program", held.name))
                            .icon(icon::CLOSE),
                    )
            })
        })
    }

    pub(super) fn render_detached_row(
        &self,
        held: DetachedTerminal,
        ui: crate::theme::ColorPalette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let compact = sidebar_is_compact(self.sidebar_width());
        let id = held.at.key();
        let (shown, closed, pointed) = (held.at.clone(), held.at.clone(), held.at.clone());
        let indent_guide = self.cached_config.sidebar_show.indent_guide_enabled() && !compact;
        let row_inset = if indent_guide {
            SIDEBAR_FOLDER_SLOT_WIDTH + SIDEBAR_TITLE_ROW_GAP
        } else {
            0.
        };
        let content_width = sidebar_workspace_row_content_width(self.sidebar_width()) - row_inset;
        let group = SharedString::from(format!("detached-row-group-{id}"));
        let logo = self
            .cached_config
            .sidebar_show
            .agent_icons_enabled()
            .then(|| {
                div().flex_none().opacity(DETACHED_BADGE_OPACITY).child(
                    crate::pane_group::sized_badge(
                        held.agent,
                        ui.background.l > 0.5,
                        gpui::size(px(pane_fan::FAN_TILE_WIDTH), px(pane_fan::FAN_TILE_HEIGHT)),
                    ),
                )
            });
        let mark = held.mark();
        let title = div()
            .flex_initial()
            .max_w_full()
            .min_w_0()
            .overflow_x_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(SIDEBAR_TAB_TEXT_SIZE))
            .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
            .text_color(ui.text_muted_color)
            .group_hover(group.clone(), move |style| style.text_color(ui.text_color))
            .child(self.sidebar_filter_label(held.name.clone(), cx));
        let close = cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.run_detached_action(DetachedAction::Close(closed.clone()), window, cx);
        });
        let shell = sidebar_row_shell()
            .when(compact, |shell| shell.px_0())
            .ml(px(row_inset))
            .id(SharedString::from(format!("detached-row-{id}")))
            .debug_selector({
                let id = id.clone();
                move || format!("detached-row-{id}")
            })
            .role(Role::TreeItem)
            .aria_level(2)
            .aria_label(SharedString::from(format!(
                "{}, {}",
                held.name,
                held.state_word()
            )))
            .delayed_tooltip(crate::ui_primitives::text_tooltip(held.explanation()))
            .group(group.clone())
            .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.commit_rename(cx);
                this.dismiss_transient_surfaces();
                this.run_detached_action(DetachedAction::Show(shown.clone()), window, cx);
            }))
            .on_aux_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.is_right_click()
                    && let Some(position) = event.mouse_position()
                {
                    cx.stop_propagation();
                    this.commit_rename(cx);
                    this.dismiss_transient_surfaces();
                    this.detached_menu = Some(DetachedMenu {
                        at: pointed.clone(),
                        position,
                    });
                    cx.notify();
                }
            }));
        let tab_style = self.cached_config.sidebar_tab_style;
        let shape = SelectionShape::default();
        let (_, hovered) = sidebar_row_fills(false);
        let row = sidebar_row_skin(shell, group, shape, None, None)
            .animated_hover_element(move |row, reveal| {
                let content = if compact {
                    div()
                        .w_full()
                        .h(px(SIDEBAR_ROW_LINE_HEIGHT))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(logo.map_or_else(
                            || sidebar_compact_tile_icon(ui),
                            IntoElement::into_any_element,
                        ))
                } else {
                    let mark = div()
                        .flex_none()
                        .overflow_x_hidden()
                        .text_size(DETACHED_MARK_SIZE)
                        .text_color(ui.text_muted_color)
                        .opacity(1. - reveal)
                        .when(reveal > 0.5, gpui::Styled::hidden)
                        .child(mark);
                    let close_button = sidebar_hover_revealed_glyph_button(
                        SharedString::from(format!("detached-close-{id}")),
                        "icons/close.svg",
                        "Close terminal".into(),
                        reveal,
                        SIDEBAR_GLYPH_EDGE_SPACE,
                        ui,
                        close,
                    );
                    let title = sidebar_tab_title(title, None, logo.is_some());
                    sidebar_title_row(
                        content_width,
                        div().children(logo).child(title),
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .pl(px(SIDEBAR_TITLE_ROW_GAP))
                            .child(mark)
                            .child(close_button),
                    )
                };
                let hovered = hovered.filter(|_| reveal > 0.);
                row.extend(
                    hovered
                        .map(|fill| {
                            with_tab_style(tab_style, || {
                                sidebar_row_hover_fill(shape, fill, reveal)
                            })
                        })
                        .into_iter()
                        .chain([content.into_any_element()]),
                );
            })
            .with_motion(SIDEBAR_MOTION, crate::ui_primitives::ease_out_cubic);
        div()
            .flex_none()
            .w_full()
            .pt(px(SIDEBAR_ROW_SPACING))
            .child(
                div()
                    .mx(px(sidebar_row_margin_x(self.sidebar_width())))
                    .flex()
                    .flex_col()
                    .relative()
                    .when(indent_guide, |slot| {
                        slot.child(render_sidebar_indent_guide(ui))
                    })
                    .child(row),
            )
    }

    pub(crate) fn detached_sessions_of_root(
        &self,
        root: &Path,
        cx: &gpui::App,
    ) -> Vec<(SessionId, String)> {
        (0..self.workspaces.len())
            .filter(|idx| self.workspaces[*idx].worktree_root == root)
            .flat_map(|idx| self.detached_terminals(idx, cx))
            .filter(|held| !held.ended)
            .filter_map(|held| Some((held.session?, held.name)))
            .collect()
    }
}
