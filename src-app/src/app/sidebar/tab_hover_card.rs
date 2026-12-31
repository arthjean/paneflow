use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Anchor, AnimationExt as _, Bounds, Entity, HighlightStyle, Hsla, Pixels, Point, Render, Size,
    Stateful, StyledText, Task, WeakEntity, anchored, canvas, deferred, point,
};
use paneflow_config::schema::{NotificationsConfig, TabPlacement};
use paneflow_host::pane_facts::ProgramRecord;
use paneflow_layout::{SlotId, SurfaceId};

use super::*;
use crate::agent_launcher::TerminalAgent;
use crate::app::layout_bridge::sync::{RemoteChange, RemoteTabKey, RemoteWorkspace};
use crate::app::workspace_ops::WorkspaceFocusTarget;
use crate::pane::PaneSurface;
use crate::pane_group::PaneGroup;
use crate::pane_state::{PaneState, SeenRecords};
use crate::ui_primitives::{
    AnimatedHoverExt as _, BODY, BODY_EMPHASIS, LABEL_SM, MENU_REVEAL_MS, TOOLTIP_BORDER,
    TOOLTIP_GAP, TOOLTIP_SHOW_DELAY, TOOLTIP_WINDOW_MARGIN, ease_out_cubic, hold_tooltips,
    reduce_motion,
};

const REOPEN_WINDOW: Duration = Duration::from_millis(500);
const SWITCH_DELAY: Duration = Duration::from_millis(100);
const CLOSE_DELAY: Duration = Duration::from_millis(300);
const MAX_PANES: usize = 8;
const MAX_WIDTH: f32 = 280.;
const WINDOW_SHARE: f32 = 0.6;
const SIDE_CLEARANCE: f32 = 24.;
const REVEAL_TRAVEL: f32 = 4.;
const CARD_LAYER: usize = 2;

const LIST_PADDING: f32 = 5.;
const ROW_PADDING_X: f32 = 7.;
const ROW_PADDING_Y: f32 = 5.;
const ROW_RADIUS: f32 = 5.;
const CARD_RADIUS: f32 = ROW_RADIUS + LIST_PADDING + 1.;
const TEXT_INSET: f32 = LIST_PADDING + ROW_PADDING_X;
const ICON_WIDTH: f32 = 20.;
const ICON_HEIGHT: f32 = 16.;
const ICON_GAP: f32 = 8.;
const DOCUMENT_ICON: f32 = 14.;
const STATUS_DOT: f32 = 6.;
const NAME_LINE: f32 = 16.;
const DETAIL_LINE: f32 = 15.;
const TITLE_LINE: f32 = 18.;
const ROW_HOVER_ALPHA: f32 = 0.06;
const ROW_PRESS_ALPHA: f32 = 0.12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardKey {
    Row(TabKey),
    Strip(TabKey),
    Activity(u64),
    Remote(RemoteTabKey),
    RemoteStrip(RemoteTabKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardSide {
    Right,
    Left,
    Below,
    Above,
}

impl CardSide {
    fn of(key: CardKey, placement: TabPlacement) -> Self {
        match (key, placement) {
            (CardKey::Strip(_) | CardKey::RemoteStrip(_), TabPlacement::Below) => Self::Above,
            (CardKey::Strip(_) | CardKey::RemoteStrip(_), _) => Self::Below,
            (_, TabPlacement::Right) => Self::Left,
            _ => Self::Right,
        }
    }

    fn anchors(self) -> (Anchor, Anchor) {
        match self {
            Self::Right => (Anchor::RightCenter, Anchor::LeftCenter),
            Self::Left => (Anchor::LeftCenter, Anchor::RightCenter),
            Self::Below => (Anchor::BottomCenter, Anchor::TopCenter),
            Self::Above => (Anchor::TopCenter, Anchor::BottomCenter),
        }
    }

    fn away(self, distance: Pixels) -> Point<Pixels> {
        match self {
            Self::Right => point(distance, px(0.)),
            Self::Left => point(-distance, px(0.)),
            Self::Below => point(px(0.), distance),
            Self::Above => point(px(0.), -distance),
        }
    }

    fn max_width(self, tab: Size<Pixels>, window: Size<Pixels>) -> Pixels {
        let share = window.width * WINDOW_SHARE;
        let room = match self {
            Self::Right | Self::Left => share.min(window.width - tab.width - px(SIDE_CLEARANCE)),
            Self::Below | Self::Above => share,
        };
        px(MAX_WIDTH).min(room).max(px(0.))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct CardPane {
    opens: CardTarget,
    agent: Option<TerminalAgent>,
    document_icon: Option<&'static str>,
    text: PaneLines,
}

#[derive(Clone, Debug, PartialEq)]
enum CardTarget {
    Local(Entity<PaneGroup>, usize),
    Remote(RemoteWorkspace, SlotId, SurfaceId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PaneLines {
    name: String,
    status: Option<PaneState>,
    message: Option<String>,
    directory: Option<String>,
}

pub(super) struct CardContent {
    title: String,
    directory_start: Option<usize>,
    details: Vec<SharedString>,
    panes: Vec<CardPane>,
    hidden: usize,
}

impl CardContent {
    fn of(
        text: crate::tab_text::TabText,
        details: Vec<SharedString>,
        mut panes: Vec<CardPane>,
    ) -> Self {
        if panes.len() <= 1 && panes.iter().all(|pane| pane.text.status.is_none()) {
            panes.clear();
        }
        let hidden = panes.len().saturating_sub(MAX_PANES);
        panes.truncate(MAX_PANES);
        Self {
            title: text.shown,
            directory_start: text.directory_start,
            details,
            panes,
            hidden,
        }
    }
}

fn status_rank(state: PaneState, seen: bool, idle_shown: bool) -> u8 {
    match (state, seen) {
        (PaneState::Blocked, _) => 7,
        (PaneState::Error, false) => 6,
        (PaneState::Done, false) => 5,
        (PaneState::Working, _) => 4,
        (PaneState::Idle | PaneState::Done, _) if idle_shown => 3,
        (PaneState::Error, true) => 2,
        (PaneState::Done, true) => 1,
        (PaneState::Idle, _) => 0,
    }
}

fn reported_status(
    records: &[ProgramRecord],
    progress: bool,
    notifications: &NotificationsConfig,
    seen: impl Fn(&ProgramRecord) -> bool,
) -> (Option<PaneState>, Option<String>) {
    if !notifications.tab_activity_enabled() {
        return (None, None);
    }
    let shown = |state| crate::app::status_alerts::status_shown(notifications, state);
    let idle_shown = notifications.idle_in_activity_enabled();
    let leading = records
        .iter()
        .map(|record| (record, PaneState::of_record(&record.state)))
        .filter(|(_, state)| shown(*state))
        .map(|(record, state)| {
            let rank = status_rank(state, seen(record), idle_shown);
            (rank, record.updated_at_ms, record, state)
        })
        .filter(|(rank, ..)| *rank > 0)
        .max_by_key(|(rank, updated_at_ms, ..)| (*rank, *updated_at_ms));
    let working = progress && shown(PaneState::Working);
    let working_rank = status_rank(PaneState::Working, false, idle_shown);
    let own_message = records
        .iter()
        .filter(|record| record.id.is_empty() && shown(PaneState::of_record(&record.state)))
        .find_map(|record| paneflow_host::program_status::one_line(&record.message));
    match leading {
        Some((rank, _, record, state)) if !working || rank >= working_rank => {
            let message = own_message.or_else(|| {
                (state != PaneState::Done)
                    .then(|| paneflow_host::program_status::one_line(&record.message))
                    .flatten()
            });
            (Some(state), message)
        }
        _ => (working.then_some(PaneState::Working), own_message),
    }
}

fn pane_lines(
    label: &str,
    directory: Option<String>,
    (status, message): (Option<PaneState>, Option<String>),
) -> PaneLines {
    let name = directory
        .as_deref()
        .and_then(|directory| label.strip_suffix(directory)?.strip_suffix(' '))
        .unwrap_or(label);
    let name = if name.trim().is_empty() {
        crate::pane_text::NO_PROGRAM_TEXT.to_string()
    } else {
        crate::tab_text::pretty(name)
    };
    let message = message.filter(|message| message.to_lowercase() != name.to_lowercase());
    PaneLines {
        name,
        status,
        message,
        directory,
    }
}

fn status_color(state: PaneState, ui: crate::theme::ColorPalette) -> Hsla {
    match state {
        PaneState::Blocked => crate::app::constants::status_blocked_color(),
        PaneState::Error => ui.danger_color,
        PaneState::Working => crate::app::constants::status_working_color(),
        PaneState::Done => crate::app::constants::status_done_color(),
        PaneState::Idle => ui.tooltip_alt_text_color,
    }
}

impl PaneFlowApp {
    fn card_can_show(&self, key: CardKey) -> bool {
        let on_screen = self.settings_section.is_none()
            && match key {
                CardKey::Strip(_) | CardKey::RemoteStrip(_) => {
                    self.tab_strip_shown() && !self.tab_strip.sidebar_open()
                }
                CardKey::Row(_) | CardKey::Remote(_) => {
                    self.primary_sidebar_visible() && !self.activity_rows_shown()
                }
                CardKey::Activity(_) => {
                    self.primary_sidebar_visible() && self.activity_rows_shown()
                }
            };
        let covered = self.command_palette_open
            || self.tab_menu_open.is_some()
            || self.workspace_menu_open.is_some()
            || self.remote_rows.menu.is_some();
        on_screen && !covered
    }

    fn hovered_tab(&self, key: CardKey, cx: &gpui::App) -> Option<(&Workspace, &Tab)> {
        match key {
            CardKey::Row(tab) | CardKey::Strip(tab) => {
                if self.renaming_tab == Some(tab) {
                    return None;
                }
                let (ws_idx, tab_idx) = tab.resolve(&self.workspaces)?;
                let ws = &self.workspaces[ws_idx];
                Some((ws, &ws.tabs()[tab_idx]))
            }
            CardKey::Remote(_) | CardKey::RemoteStrip(_) => None,
            CardKey::Activity(surface_id) => self.workspaces.iter().find_map(|ws| {
                ws.tabs()
                    .iter()
                    .find(|tab| {
                        tab.collect_panes().iter().any(|pane| {
                            pane.read(cx)
                                .terminals()
                                .any(|terminal| terminal.read(cx).surface_id() == surface_id)
                        })
                    })
                    .map(|tab| (ws, tab))
            }),
        }
    }

    fn card_panes(&self, tab: &Tab, cx: &gpui::App) -> Vec<CardPane> {
        let notifications = &self.cached_config.notifications;
        let records_seen = cx.try_global::<SeenRecords>();
        tab.collect_panes()
            .into_iter()
            .flat_map(|group| {
                let read = group.read(cx);
                read.panes()
                    .iter()
                    .enumerate()
                    .map(|(surface_idx, pane)| {
                        let label = pane.text(cx).text;
                        let PaneSurface::Terminal(terminal) = pane.surface() else {
                            return CardPane {
                                opens: CardTarget::Local(group.clone(), surface_idx),
                                agent: None,
                                document_icon: Some(pane.surface().kind_icon()),
                                text: pane_lines(&label, None, (None, None)),
                            };
                        };
                        let terminal = &terminal.read(cx).terminal;
                        let session = terminal.session_id.as_str();
                        let status = reported_status(
                            &terminal.pane_facts.program_records,
                            terminal.progress.is_some(),
                            notifications,
                            |record| records_seen.is_some_and(|seen| seen.is_seen(session, record)),
                        );
                        CardPane {
                            opens: CardTarget::Local(group.clone(), surface_idx),
                            agent: crate::pane_text::program_of_terminal(terminal),
                            document_icon: None,
                            text: pane_lines(
                                &label,
                                crate::pane_text::directory_of_terminal(terminal),
                                status,
                            ),
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn remote_card_content(&self, key: RemoteTabKey, cx: &gpui::App) -> Option<CardContent> {
        let (at, tab_id) = self.remote_hosts.resolve(key)?;
        if self.remote_rows.renames_tab(&at, tab_id) {
            return None;
        }
        let (item, tab) = self.remote_hosts.tab_at(&at, tab_id)?;
        let prefer_generated_titles = crate::pane_text::prefer_generated_titles(cx);
        let notifications = &self.cached_config.notifications;
        let records_seen = cx.try_global::<SeenRecords>();
        let panes = tab
            .slots()
            .flat_map(|slot| slot.surfaces().map(move |surface| (slot.id, surface)))
            .map(|(slot, surface)| {
                let row = item.program_of(surface);
                let label =
                    crate::pane_text::of_surface(surface, row, prefer_generated_titles).text;
                let records = row.map_or(&[][..], |row| &row.pane_facts.program_records);
                let status = reported_status(records, false, notifications, |record| {
                    row.zip(records_seen)
                        .is_some_and(|(row, seen)| seen.is_seen(row.session.as_str(), record))
                });
                CardPane {
                    opens: CardTarget::Remote(at.clone(), slot, surface.id),
                    agent: row.and_then(crate::pane_text::program_of_row),
                    document_icon: None,
                    text: pane_lines(
                        &label,
                        row.and_then(crate::pane_text::directory_of_row),
                        status,
                    ),
                }
            })
            .collect();
        let text =
            crate::app::sidebar::remote_rows::remote_tab_text(item, tab, prefer_generated_titles);
        Some(CardContent::of(text, Vec::new(), panes))
    }

    fn tab_card_content(&self, key: CardKey, cx: &gpui::App) -> Option<CardContent> {
        if !self.card_can_show(key) {
            return None;
        }
        if let CardKey::Remote(key) | CardKey::RemoteStrip(key) = key {
            return self.remote_card_content(key, cx);
        }
        let (ws, tab) = self.hovered_tab(key, cx)?;
        let text = if ws.is_empty_shell() {
            crate::tab_text::TabText {
                raw: ws.title.clone(),
                shown: ws.title.clone(),
                directory_start: None,
            }
        } else {
            self.tab_text(tab, cx)
        };
        let details = self.tab_checkout_details(ws, tab);
        Some(CardContent::of(text, details, self.card_panes(tab, cx)))
    }

    pub(super) fn with_tab_card(
        &self,
        row: Stateful<gpui::Div>,
        key: CardKey,
    ) -> Stateful<gpui::Div> {
        let card = self.tab_hover_card.clone();
        let anchor = card.anchor.clone();
        let view = card.view.clone();
        let measured: Rc<Cell<Bounds<Pixels>>> = Rc::default();
        let bounds_of_row = measured.clone();
        row.child(
            canvas(
                move |bounds, _, cx| {
                    measured.set(bounds);
                    if let Some((shown, at)) = anchor.get()
                        && shown == key
                        && at != bounds
                    {
                        anchor.set(Some((key, bounds)));
                        let view = view.clone();
                        cx.defer(move |cx| view.update(cx, |_, cx| cx.notify()));
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .on_hover(move |hovered, window, cx| {
            let bounds = bounds_of_row.get();
            let inside = bounds.contains(&window.mouse_position());
            card.view.update(cx, |card, cx| {
                if *hovered {
                    card.enter(key, bounds, cx);
                } else {
                    card.leave(key, inside, cx);
                }
            });
        })
    }

    fn open_card_pane(&mut self, target: &CardTarget, window: &mut Window, cx: &mut Context<Self>) {
        let (pane, surface_idx) = match target {
            CardTarget::Local(pane, surface_idx) => (pane, *surface_idx),
            CardTarget::Remote(at, slot, surface) => {
                self.change_remote(at, RemoteChange::ShowPane(*slot, *surface), cx);
                return;
            }
        };
        let Some(ws_idx) = self
            .workspaces
            .iter()
            .position(|ws| ws.collect_panes().contains(pane))
        else {
            return;
        };
        pane.update(cx, |pane, cx| pane.activate_surface(surface_idx, cx));
        let pane = pane.clone();
        self.activate_workspace_at(ws_idx, WorkspaceFocusTarget::Pane { pane }, window, cx);
    }
}

type CardAnchor = Rc<Cell<Option<(CardKey, Bounds<Pixels>)>>>;

#[derive(Clone)]
pub(crate) struct TabHoverCard {
    view: Entity<TabHoverCardView>,
    anchor: CardAnchor,
}

impl TabHoverCard {
    pub(crate) fn new(cx: &mut Context<PaneFlowApp>) -> Self {
        let app = cx.weak_entity();
        let anchor = CardAnchor::default();
        let view = cx.new(|_| TabHoverCardView {
            app,
            clock: SpinnerClock::default(),
            anchor: anchor.clone(),
            hovered: None,
            held: None,
            opening: None,
            closing: None,
            pointer_on_card: false,
            left_at: None,
            opened: 0,
        });
        Self { view, anchor }
    }

    pub(crate) fn view(&self) -> Entity<TabHoverCardView> {
        self.view.clone()
    }

    pub(crate) fn press(&self, cx: &mut gpui::App) {
        self.view.update(cx, |card, cx| card.press(cx));
    }
}

pub(crate) struct TabHoverCardView {
    app: WeakEntity<PaneFlowApp>,
    clock: SpinnerClock,
    anchor: CardAnchor,
    hovered: Option<CardKey>,
    held: Option<CardKey>,
    opening: Option<Task<()>>,
    closing: Option<Task<()>>,
    pointer_on_card: bool,
    left_at: Option<Instant>,
    opened: usize,
}

impl TabHoverCardView {
    fn shown(&self) -> Option<CardKey> {
        self.anchor.get().map(|(key, _)| key)
    }

    fn enter(&mut self, key: CardKey, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        self.hovered = Some(key);
        if self.held == Some(key) {
            return;
        }
        self.held = None;
        if self.shown() == Some(key) {
            self.opening = None;
            self.closing = None;
            return;
        }
        let now = cx.background_executor().now();
        let delay = if self.shown().is_some() {
            SWITCH_DELAY
        } else if self
            .left_at
            .is_some_and(|left| now.saturating_duration_since(left) < REOPEN_WINDOW)
        {
            Duration::ZERO
        } else {
            TOOLTIP_SHOW_DELAY
        };
        if delay.is_zero() {
            self.show(key, bounds, cx);
            return;
        }
        self.opening = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| this.show(key, bounds, cx));
        }));
    }

    fn leave(&mut self, key: CardKey, inside: bool, cx: &mut Context<Self>) {
        if self.held == Some(key) && !inside {
            self.held = None;
        }
        if self.hovered == Some(key) {
            self.hovered = None;
            self.opening = None;
        }
        self.close_when_left(cx);
    }

    fn point_at_card(&mut self, over: bool, cx: &mut Context<Self>) {
        self.pointer_on_card = over;
        if over {
            self.opening = None;
            self.closing = None;
        } else {
            self.close_when_left(cx);
        }
    }

    fn close_when_left(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown();
        if shown.is_none() || self.pointer_on_card || self.hovered == shown {
            return;
        }
        self.closing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLOSE_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                this.left_at = Some(cx.background_executor().now());
                this.hide(cx);
            });
        }));
    }

    fn show(&mut self, key: CardKey, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        if self.shown().is_none() {
            self.opened += 1;
        }
        self.opening = None;
        self.closing = None;
        self.anchor.set(Some((key, bounds)));
        hold_tooltips(true);
        cx.notify();
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.opening = None;
        self.closing = None;
        self.pointer_on_card = false;
        if self.anchor.take().is_some() {
            hold_tooltips(false);
            cx.notify();
        }
    }

    fn press(&mut self, cx: &mut Context<Self>) {
        if self.pointer_on_card {
            return;
        }
        self.held = self.hovered;
        self.left_at = None;
        self.hide(cx);
    }
}

fn line(size: Pixels, height: f32, color: Hsla) -> gpui::Div {
    div()
        .min_w_0()
        .text_size(size)
        .line_height(px(height))
        .text_color(color)
}

fn render_header(content: &CardContent, ui: crate::theme::ColorPalette) -> gpui::Div {
    let dim = content.directory_start.map(|start| {
        (
            start..content.title.len(),
            HighlightStyle {
                color: Some(ui.tooltip_alt_text_color),
                ..Default::default()
            },
        )
    });
    div()
        .px(px(TEXT_INSET))
        .pb(px(LIST_PADDING))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            line(BODY_EMPHASIS, TITLE_LINE, ui.tooltip_text_color)
                .font_weight(FontWeight::MEDIUM)
                .line_clamp(3)
                .debug_selector(|| "tab-hover-card-title".into())
                .child(StyledText::new(content.title.clone()).with_highlights(dim)),
        )
        .children(content.details.iter().map(|detail| {
            line(LABEL_SM, DETAIL_LINE, ui.tooltip_alt_text_color)
                .truncate()
                .child(detail.clone())
        }))
}

fn render_icon(pane: &CardPane, light: bool, ui: crate::theme::ColorPalette) -> AnyElement {
    let slot = div()
        .flex_none()
        .w(px(ICON_WIDTH))
        .h(px(NAME_LINE))
        .flex()
        .items_center()
        .justify_center();
    match pane.document_icon {
        Some(path) => slot.child(
            svg()
                .flex_none()
                .path(path)
                .size(px(DOCUMENT_ICON))
                .text_color(ui.tooltip_alt_text_color),
        ),
        None => slot.child(crate::pane_group::sized_badge(
            pane.agent,
            light,
            gpui::size(px(ICON_WIDTH), px(ICON_HEIGHT)),
        )),
    }
    .into_any_element()
}

fn render_status(
    state: PaneState,
    look: loader::LoaderLook,
    ui: crate::theme::ColorPalette,
) -> gpui::Div {
    let color = status_color(state, ui);
    let mark = if state == PaneState::Working {
        loader::render_loader(look.style, color)
    } else {
        div()
            .flex_none()
            .size(px(STATUS_DOT))
            .rounded_full()
            .bg(color)
            .into_any_element()
    };
    div()
        .flex_none()
        .ml_auto()
        .h(px(NAME_LINE))
        .flex()
        .items_center()
        .gap(px(4.))
        .text_size(LABEL_SM)
        .line_height(px(NAME_LINE))
        .font_weight(FontWeight::MEDIUM)
        .text_color(crate::terminal::element::legible_on(
            color,
            ui.tooltip_background_color,
        ))
        .child(mark)
        .child(crate::app::activity::heading(state))
}

fn render_pane_row(
    index: usize,
    pane: &CardPane,
    look: loader::LoaderLook,
    ui: crate::theme::ColorPalette,
    cx: &mut Context<TabHoverCardView>,
) -> AnyElement {
    let PaneLines {
        name,
        status,
        message,
        directory,
    } = &pane.text;
    let label = [
        Some(name.as_str()),
        status.map(crate::app::activity::heading),
        message.as_deref(),
        directory.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    let light = ui.tooltip_background_color.l > 0.5;
    let fill = ui.tooltip_text_color;
    let target = pane.opens.clone();
    div()
        .id(("tab-hover-card-pane", index))
        .debug_selector(move || format!("tab-hover-card-pane-{index}"))
        .role(Role::Button)
        .aria_label(SharedString::from(label))
        .px(px(ROW_PADDING_X))
        .py(px(ROW_PADDING_Y))
        .rounded(px(ROW_RADIUS))
        .flex()
        .items_start()
        .gap(px(ICON_GAP))
        .active(move |row| row.bg(fill.opacity(ROW_PRESS_ALPHA)))
        .on_activate(cx.listener(move |card, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            card.left_at = None;
            card.hide(cx);
            let _ = card.app.update(cx, |app, cx| {
                app.open_card_pane(&target, window, cx);
            });
        }))
        .child(render_icon(pane, light, ui))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            line(BODY, NAME_LINE, ui.tooltip_text_color)
                                .truncate()
                                .child(name.clone()),
                        )
                        .children(status.map(|state| {
                            render_status(state, look, ui)
                                .debug_selector(move || format!("tab-hover-card-status-{index}"))
                        })),
                )
                .children(message.as_ref().map(|message| {
                    line(LABEL_SM, DETAIL_LINE, ui.tooltip_alt_text_color)
                        .line_clamp(2)
                        .child(message.clone())
                }))
                .children(directory.as_ref().map(|directory| {
                    line(LABEL_SM, DETAIL_LINE, ui.tooltip_alt_text_color)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_start()
                        .child(directory.clone())
                })),
        )
        .animated_hover_bg(fill.opacity(0.), fill.opacity(ROW_HOVER_ALPHA))
        .into_any_element()
}

impl Render for TabHoverCardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.anchor.get().and_then(|(key, bounds)| {
            self.app
                .read_with(cx, |app, cx| {
                    let content = app.tab_card_content(key, cx)?;
                    let side = CardSide::of(key, app.tab_placement());
                    let look = loader::LoaderLook::of(&app.cached_config);
                    Some((content, side, look, bounds))
                })
                .ok()
                .flatten()
        });
        let Some((content, side, look, bounds)) = shown else {
            if self.anchor.take().is_some() {
                self.pointer_on_card = false;
                self.closing = None;
                hold_tooltips(false);
            }
            self.clock.sync(cx);
            return gpui::Empty.into_any_element();
        };
        let ui = crate::theme::active_palette();
        let header = render_header(&content, ui);
        let rows: Vec<AnyElement> = content
            .panes
            .iter()
            .enumerate()
            .map(|(index, pane)| render_pane_row(index, pane, look, ui, cx))
            .collect();
        self.clock.sync(cx);
        let card = div()
            .id("tab-hover-card")
            .debug_selector(|| "tab-hover-card".into())
            .role(Role::Tooltip)
            .aria_label(SharedString::from(content.title.clone()))
            .occlude()
            .on_hover(cx.listener(|card, over: &bool, _, cx| card.point_at_card(*over, cx)))
            .max_w(side.max_width(bounds.size, window.viewport_size()))
            .pt(px(8.))
            .pb(px(if rows.is_empty() { 3. } else { LIST_PADDING }))
            .flex()
            .flex_col()
            .rounded(px(CARD_RADIUS))
            .border(TOOLTIP_BORDER)
            .border_color(ui.tooltip_border_color)
            .bg(ui.tooltip_background_color)
            .shadow(crate::settings::components::floating_shadow())
            .font_family(crate::ui_primitives::action_menu::FONT_FAMILY)
            .font_weight(FontWeight::NORMAL)
            .child(header)
            .when(!rows.is_empty(), |card| {
                card.child(div().px(px(LIST_PADDING)).flex().flex_col().children(rows))
            })
            .when(content.hidden > 0, |card| {
                card.child(
                    line(LABEL_SM, DETAIL_LINE, ui.tooltip_alt_text_color)
                        .pl(px(TEXT_INSET + ICON_WIDTH + ICON_GAP))
                        .pr(px(TEXT_INSET))
                        .py(px(3.))
                        .debug_selector(|| "tab-hover-card-more".into())
                        .child(format!("+{} more", content.hidden)),
                )
            });
        let card = if reduce_motion() {
            card.into_any_element()
        } else {
            card.with_animation(
                ("tab-hover-card-reveal", self.opened),
                gpui::Animation::new(Duration::from_millis(MENU_REVEAL_MS))
                    .with_easing(ease_out_cubic),
                move |card, shown| {
                    let start = side.away(px(REVEAL_TRAVEL * (shown - 1.)));
                    card.opacity(shown).relative().left(start.x).top(start.y)
                },
            )
            .into_any_element()
        };
        let (tab_edge, card_edge) = side.anchors();
        deferred(
            anchored()
                .attach(bounds, tab_edge)
                .anchor(card_edge)
                .offset(side.away(TOOLTIP_GAP))
                .snap_to_window_with_margin(TOOLTIP_WINDOW_MARGIN)
                .child(card),
        )
        .priority(CARD_LAYER)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, state: &str, updated_at_ms: u64, message: &str) -> ProgramRecord {
        ProgramRecord {
            id: id.to_string(),
            state: state.to_string(),
            kind: None,
            progress: None,
            app: String::new(),
            title: String::new(),
            message: message.to_string(),
            updated_at_ms,
            owner_pid: None,
        }
    }

    fn quiet() -> NotificationsConfig {
        NotificationsConfig {
            idle_in_activity: Some(false),
            ..Default::default()
        }
    }

    #[test]
    fn an_unseen_result_leads_a_running_program_and_a_seen_one_follows_it() {
        let records = [record("a", "done", 1, ""), record("b", "working", 2, "")];
        let state = |seen: bool| reported_status(&records, false, &quiet(), |_| seen).0;
        assert_eq!(state(false), Some(PaneState::Done));
        assert_eq!(state(true), Some(PaneState::Working));
        let seen_only =
            |state| reported_status(&[record("a", state, 1, "")], false, &quiet(), |_| true).0;
        assert_eq!(seen_only("done"), Some(PaneState::Done));
        assert_eq!(seen_only("error"), Some(PaneState::Error));
        assert_eq!(seen_only("idle"), None);
    }

    #[test]
    fn progress_reads_as_working_and_tab_activity_off_hides_every_status() {
        assert_eq!(
            reported_status(&[], true, &quiet(), |_| false).0,
            Some(PaneState::Working)
        );
        let off = NotificationsConfig {
            tab_activity: Some(false),
            ..Default::default()
        };
        let records = [record("", "blocked", 1, "Run it?")];
        assert_eq!(
            reported_status(&records, true, &off, |_| false),
            (None, None)
        );
    }

    #[test]
    fn the_message_of_the_pane_itself_wins_over_the_one_of_a_task() {
        let message =
            |records: &[ProgramRecord]| reported_status(records, false, &quiet(), |_| false).1;
        let task = record("task", "blocked", 2, "Allow git push?");
        assert_eq!(
            message(std::slice::from_ref(&task)).as_deref(),
            Some("Allow git push?")
        );
        assert_eq!(
            message(&[record("", "working", 1, "Fixing the build"), task]).as_deref(),
            Some("Fixing the build")
        );
        assert_eq!(message(&[record("task", "done", 1, "All good")]), None);
    }

    #[test]
    fn a_name_drops_its_directory_and_a_message_never_repeats_it() {
        let lines = |label: &str, directory: Option<&str>, message: Option<&str>| {
            pane_lines(
                label,
                directory.map(str::to_string),
                (None, message.map(str::to_string)),
            )
        };
        let shell = lines("pwsh ~\\dev", Some("~\\dev"), None);
        assert_eq!(shell.name, "PowerShell");
        assert_eq!(shell.directory.as_deref(), Some("~\\dev"));
        assert_eq!(lines("  ", None, None).name, "Shell");
        assert_eq!(lines("Fix tests", None, Some("fix TESTS")).message, None);
        assert!(lines("Fix tests", None, Some("Reading")).message.is_some());
    }

    #[test]
    fn a_card_never_covers_more_than_the_room_its_tab_leaves() {
        let tab = gpui::size(px(240.), px(32.));
        let width = |side: CardSide, window: f32| {
            f32::from(side.max_width(tab, gpui::size(px(window), px(600.)))).round()
        };
        assert_eq!(width(CardSide::Right, 1400.), 280.);
        assert_eq!(width(CardSide::Right, 400.), 136.);
        assert_eq!(width(CardSide::Below, 400.), 240.);
    }
}
