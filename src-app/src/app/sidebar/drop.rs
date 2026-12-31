use super::tab_drag::{Glide, Home, clamp_card_top, crossed_drag_threshold};
use super::*;
use crate::app::layout_bridge::sync::RemoteChange;
use std::collections::HashMap;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SidebarDropSlot {
    tab: Option<(usize, usize)>,
    workspace: Option<usize>,
}

pub(super) const SIDEBAR_DROP_GROUP: &str = "sidebar-drop-zone";
const SIDEBAR_DROP_PLACEHOLDER_MARGIN: f32 = 6.0;
const SIDEBAR_DROP_PLACEHOLDER_RADIUS: f32 = 8.0;
const SIDEBAR_DROP_PLACEHOLDER_FILL_ALPHA: f32 = 0.10;
const SIDEBAR_DROP_PLACEHOLDER_BORDER_ALPHA: f32 = 0.22;
const SIDEBAR_DROP_LINE_PX: f32 = 2.0;
const SIDEBAR_DROP_LINE_RADIUS: f32 = 1.0;
const SIDEBAR_DROP_LINE_INSET: f32 = 4.0;
const SIDEBAR_DROP_BAND_REACH: f32 = SIDEBAR_ROW_LINE_HEIGHT / 2.0 + SIDEBAR_ROW_PADDING_Y;

struct WorkspaceGrip {
    id: u64,
    target: u64,
    offset: f32,
}

struct WorkspaceSlide {
    target: f32,
    glide: Glide,
}

#[derive(Default)]
pub(super) struct SidebarDrops {
    groups: Vec<Group>,
    press: Option<(u64, gpui::Point<gpui::Pixels>)>,
    moving: Option<WorkspaceGrip>,
    slides: HashMap<u64, WorkspaceSlide>,
    settling: Option<u64>,
    first_change: Option<(u64, u64, Instant)>,
    landing: Option<Landing>,
    gap: Option<TabGap>,
}

#[derive(Clone, Copy)]
struct Landing {
    id: u64,
    place: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct GroupKey {
    pub(super) machine: u64,
    pub(super) workspace: u64,
}

struct Group {
    id: u64,
    machine: u64,
    heading_height: f32,
    bounds: gpui::Bounds<gpui::Pixels>,
    tabs: Vec<(u64, gpui::Pixels)>,
}

struct TabGap {
    workspace: u64,
    before: Option<u64>,
    height: f32,
    above_source: bool,
}

impl SidebarDrops {
    pub(super) fn clear_groups(&mut self) {
        self.groups.clear();
    }

    pub(super) fn clear_machine(&mut self, machine: u64) {
        self.groups.retain(|group| group.machine != machine);
    }

    fn machine_of(&self, id: u64) -> Option<u64> {
        self.groups
            .iter()
            .find(|group| group.id == id)
            .map(|group| group.machine)
    }

    fn beside(&self, id: u64) -> Vec<(u64, gpui::Bounds<gpui::Pixels>)> {
        let machine = self.machine_of(id);
        self.groups
            .iter()
            .filter(|group| Some(group.machine) == machine)
            .map(|group| (group.id, group.bounds))
            .collect()
    }

    pub(super) fn gap_before(&self, workspace: u64, tab: Option<u64>) -> Option<f32> {
        self.gap
            .as_ref()
            .filter(|gap| gap.workspace == workspace && gap.before == tab)
            .map(|gap| gap.height)
    }

    pub(super) fn animating(&self, now: Instant) -> bool {
        !crate::ui_primitives::reduce_motion()
            && self.slides.values().any(|slide| !slide.glide.is_done(now))
    }

    pub(super) fn workspace_offset(&self, id: u64, now: Instant) -> (f32, bool) {
        if let Some(grip) = &self.moving
            && grip.id == id
        {
            return (grip.offset, true);
        }
        let Some(slide) = self.slides.get(&id) else {
            return (0., false);
        };
        if crate::ui_primitives::reduce_motion() || slide.glide.is_done(now) {
            return (slide.target, false);
        }
        (
            slide.target + slide.glide.offset_at(now),
            self.settling == Some(id),
        )
    }

    pub(super) fn heading_correction(&self, id: u64, now: Instant) -> f32 {
        let Some((old, new, started)) = self.first_change else {
            return 0.;
        };
        if crate::ui_primitives::reduce_motion() || (id != old && id != new) {
            return 0.;
        }
        let half = (SIDEBAR_HEADING_HEIGHT - SIDEBAR_HEADING_FIRST_HEIGHT) * 0.5;
        Glide {
            from: if id == old { half } else { -half },
            started,
        }
        .offset_at(now)
    }

    pub(super) fn extend_group(&mut self, id: u64, bounds: gpui::Bounds<gpui::Pixels>) {
        if let Some(group) = self.groups.last_mut().filter(|g| g.id == id) {
            group.bounds = group.bounds.union(&bounds);
        }
    }

    fn slide_to(&mut self, id: u64, target: f32, now: Instant) {
        let from = self.workspace_offset(id, now).0 - target;
        self.slides.insert(
            id,
            WorkspaceSlide {
                target,
                glide: Glide { from, started: now },
            },
        );
    }

    pub(super) fn record(
        &mut self,
        GroupKey { machine, workspace }: GroupKey,
        tab: Option<u64>,
        bounds: gpui::Bounds<gpui::Pixels>,
        last: bool,
    ) {
        if let Some(id) = tab {
            if let Some(group) = self.groups.last_mut().filter(|g| g.id == workspace) {
                group.tabs.push((id, bounds.center().y));
                group.bounds = group.bounds.union(&bounds);
            }
        } else {
            self.groups.push(Group {
                id: workspace,
                machine,
                heading_height: f32::from(bounds.size.height),
                bounds,
                tabs: Vec::new(),
            });
        }
        if last
            && let Some(gap) = &self.gap
            && gap.workspace == workspace
            && gap.before.is_none()
            && let Some(group) = self.groups.last_mut()
        {
            group.bounds.size.height += px(gap.height);
        }
    }

    pub(super) fn press(&mut self, id: u64, position: gpui::Point<gpui::Pixels>) {
        self.press = Some((id, position));
    }

    pub(super) fn reset(&mut self) {
        self.press = None;
        self.landing = None;
        self.finish_workspace(false);
        self.gap = None;
    }

    fn finish_workspace(&mut self, commit: bool) {
        let Some(grip) = self.moving.take() else {
            return;
        };
        let now = Instant::now();
        let mut travel = 0.;
        let extra = SIDEBAR_HEADING_HEIGHT - SIDEBAR_HEADING_FIRST_HEIGHT;
        let groups = self.beside(grip.id);
        let first = groups.first().map(|(id, _)| *id);
        let bounds_of = |id| {
            groups
                .iter()
                .find(|(group, _)| *group == id)
                .map(|(_, bounds)| *bounds)
        };
        self.first_change = None;
        for slide in self.slides.values_mut() {
            if commit {
                slide.target = 0.;
            } else {
                slide.glide = Glide {
                    from: slide.target + slide.glide.offset_at(now),
                    started: now,
                };
                slide.target = 0.;
            }
        }
        if commit
            && grip.target != grip.id
            && let Some(source) = bounds_of(grip.id)
            && let Some(target) = bounds_of(grip.target)
        {
            if first == Some(grip.id)
                && let Some((next, _)) = groups.get(1)
            {
                self.first_change = Some((grip.id, *next, now));
            } else if first == Some(grip.target) {
                self.first_change = Some((grip.target, grip.id, now));
                travel -= extra;
            }
            travel += f32::from(if source.top() < target.top() {
                target.bottom() - source.bottom()
            } else {
                target.top() - source.top()
            });
        }
        self.settling = Some(grip.id);
        self.slides.insert(
            grip.id,
            WorkspaceSlide {
                target: 0.,
                glide: Glide {
                    from: grip.offset - travel,
                    started: now,
                },
            },
        );
    }

    pub(super) fn move_workspace(&mut self, id: u64, p: gpui::Point<gpui::Pixels>) {
        let Some((pressed, start)) = self.press else {
            return;
        };
        if pressed != id || (self.moving.is_none() && !crossed_drag_threshold(start, p)) {
            return;
        }
        let groups = self.beside(id);
        let Some(from) = groups.iter().position(|(group, _)| *group == id) else {
            return;
        };
        let now = Instant::now();
        if self.moving.is_none() {
            self.slides.retain(|_, s| !s.glide.is_done(now));
            self.settling = None;
        }
        let source = groups[from].1;
        let height = f32::from(source.size.height);
        let limits = (
            f32::from(groups[0].1.top()),
            f32::from(groups[groups.len() - 1].1.bottom()),
        );
        let top = clamp_card_top(
            f32::from(p.y),
            f32::from(start.y - source.top()),
            limits,
            height,
        );
        let offset = top - f32::from(source.top());
        let mut target = from;
        for (i, &(other, bounds)) in groups.iter().enumerate() {
            if i == from {
                continue;
            }
            let center = f32::from(bounds.center().y);
            let shift = if i < from && top < center {
                target = target.min(i);
                height
            } else if i > from && top + height > center {
                target = i;
                -height
                    - if from == 0 {
                        SIDEBAR_HEADING_HEIGHT - SIDEBAR_HEADING_FIRST_HEIGHT
                    } else {
                        0.
                    }
            } else {
                0.
            };
            if self.slides.get(&other).map_or(0., |s| s.target) != shift {
                self.slide_to(other, shift, now);
            }
        }
        self.moving = Some(WorkspaceGrip {
            id,
            target: groups[target].0,
            offset,
        });
    }

    pub(super) fn target_tab(
        &mut self,
        source: u64,
        p: gpui::Point<gpui::Pixels>,
        height: f32,
    ) -> bool {
        let machine = self.machine_of(source);
        self.gap = self
            .groups
            .iter()
            .find(|g| {
                g.id != source
                    && Some(g.machine) == machine
                    && p.x >= g.bounds.left()
                    && p.x < g.bounds.right()
                    && p.y >= g.bounds.top()
                    && p.y < g.bounds.bottom()
            })
            .map(|g| TabGap {
                workspace: g.id,
                before: g
                    .tabs
                    .iter()
                    .find(|(_, center)| *center >= p.y)
                    .map(|(id, _)| *id),
                height,
                above_source: self
                    .groups
                    .iter()
                    .find(|s| s.id == source)
                    .is_some_and(|s| s.bounds.top() > g.bounds.top()),
            });
        self.gap.is_some()
    }

    pub(super) fn landing_top(
        &self,
        rects: &std::collections::HashMap<u64, RowRect>,
    ) -> Option<f32> {
        let gap = self.gap.as_ref()?;
        let group = self.groups.iter().find(|group| group.id == gap.workspace)?;
        let top = if let Some(before) = gap.before {
            rects.get(&before)?.top
        } else if let Some((id, _)) = group.tabs.last() {
            let last = rects.get(id)?;
            last.top + last.height + SIDEBAR_ROW_SPACING
        } else {
            f32::from(group.bounds.top()) + group.heading_height + SIDEBAR_ROW_SPACING
        };
        Some(if gap.above_source {
            top
        } else {
            top - gap.height - SIDEBAR_ROW_SPACING
        })
    }

    pub(super) fn clear_gap(&mut self) {
        self.gap = None;
    }

    pub(super) fn source_shift(&self) -> f32 {
        self.gap
            .as_ref()
            .filter(|g| g.above_source)
            .map_or(0., |g| g.height)
    }
}

impl PaneFlowApp {
    pub(super) fn release_workspace_drag(&mut self, cx: &mut Context<Self>) {
        let drops = &mut self.sidebar_tab_drag.drops;
        drops.press = None;
        if drops.landing.is_some() {
            return;
        }
        let Some((id, target)) = drops.moving.as_ref().map(|grip| (grip.id, grip.target)) else {
            return;
        };
        cx.notify();
        let place = (id != target)
            .then(|| self.home_of(target))
            .flatten()
            .and_then(|home| self.place_of(&home));
        let Some((home, place)) = self.home_of(id).zip(place) else {
            self.sidebar_tab_drag.drops.finish_workspace(id == target);
            return;
        };
        match home {
            Home::Here(_) => self.reorder_workspace(id, place, cx),
            Home::There(at) => {
                self.change_remote(&at, RemoteChange::MoveSession { to: place }, cx);
            }
        }
        self.sidebar_tab_drag.drops.landing = Some(Landing { id, place });
        self.sync_workspace_drop();
    }

    pub(super) fn sync_workspace_drop(&mut self) {
        let Some(Landing { id, place }) = self.sidebar_tab_drag.drops.landing else {
            return;
        };
        let home = self.home_of(id);
        let landed = home.as_ref().and_then(|home| self.place_of(home)) == Some(place);
        if landed || home.is_none_or(|home| !self.awaits_changes(&home)) {
            let drops = &mut self.sidebar_tab_drag.drops;
            drops.landing = None;
            drops.finish_workspace(landed);
        }
    }

    pub(super) fn gap_position(&self) -> Option<(u64, Home, usize)> {
        let gap = self.sidebar_tab_drag.drops.gap.as_ref()?;
        let home = self.home_of(gap.workspace)?;
        let tabs = self.tab_ids_in(&home);
        let at = match gap.before {
            Some(id) => tabs.iter().position(|tab| *tab == id)?,
            None => tabs.len(),
        };
        Some((gap.workspace, home, at))
    }
}

pub(super) fn sidebar_drop_slots(
    rows: &[SidebarRow],
    workspace_count: usize,
) -> Vec<SidebarDropSlot> {
    (0..=rows.len())
        .map(|k| SidebarDropSlot {
            tab: match k.checked_sub(1).map(|above| rows[above]) {
                Some(SidebarRow::Folder(ws)) => Some((ws, 0)),
                Some(SidebarRow::Tab(ws, tab)) => Some((ws, tab + 1)),
                None => None,
            },
            workspace: match rows.get(k) {
                Some(SidebarRow::Folder(ws)) => Some(*ws),
                None => Some(workspace_count),
                Some(SidebarRow::Tab(..)) => None,
            },
        })
        .collect()
}

impl PaneFlowApp {
    pub(super) fn render_drop_divider(
        &self,
        key: usize,
        slot: SidebarDropSlot,
        spacing: f32,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let color = ui.accent_color;
        let margin = sidebar_row_margin_x(self.sidebar_width());
        let group = SharedString::from(format!("drop-slot-{key}"));
        let mut band = div()
            .id(SharedString::from(format!("drop-band-{key}")))
            .debug_selector(move || format!("drop-band-{key}"))
            .group(group.clone())
            .absolute()
            .top(px(-SIDEBAR_DROP_BAND_REACH))
            .w_full()
            .px(px(margin + SIDEBAR_DROP_LINE_INSET))
            .h(px(spacing + SIDEBAR_DROP_BAND_REACH * 2.0))
            .flex()
            .flex_col()
            .justify_center();
        let mut line = div()
            .group(SharedString::from(format!("drop-line-{key}")))
            .h(px(SIDEBAR_DROP_LINE_PX))
            .w_full()
            .rounded(px(SIDEBAR_DROP_LINE_RADIUS));

        if let Some((ws_idx, tab_idx)) = slot.tab {
            band = band
                .on_drop(cx.listener(move |this, drag: &PaneDrag, window, cx| {
                    this.move_pane_to_new_tab(drag.pane_id, ws_idx, tab_idx, window, cx);
                }))
                .on_drop(cx.listener(move |this, drag: &SurfaceDrag, window, cx| {
                    this.move_surface_to_new_tab(drag, ws_idx, tab_idx, window, cx);
                }));
            line = line
                .group_drag_over::<PaneDrag>(group.clone(), move |style| style.bg(color))
                .group_drag_over::<SurfaceDrag>(group.clone(), move |style| style.bg(color));
        }

        let gap = self.sidebar_tab_drag.drops.gap.as_ref().filter(|gap| {
            slot.tab.is_some_and(|(ws, at)| {
                let workspace = &self.workspaces[ws];
                workspace.id == gap.workspace
                    && match gap.before {
                        Some(id) => workspace.tabs().get(at).is_some_and(|tab| tab.id == id),
                        None => slot.workspace.is_some(),
                    }
            })
        });
        div()
            .when(gap.is_some(), |row| {
                row.debug_selector(|| "sidebar-tab-gap".into())
            })
            .h(px(spacing + gap.map_or(0., |g| g.height)))
            .flex_none()
            .relative()
            .child(band.child(line))
    }

    pub(super) fn render_sidebar_drop_placeholder(cx: &mut Context<Self>) -> impl IntoElement {
        let tint = crate::theme::active_palette().text_color;
        div()
            .absolute()
            .top(px(SIDEBAR_DROP_PLACEHOLDER_MARGIN))
            .left(px(SIDEBAR_DROP_PLACEHOLDER_MARGIN))
            .right(px(SIDEBAR_DROP_PLACEHOLDER_MARGIN))
            .bottom(px(SIDEBAR_DROP_PLACEHOLDER_MARGIN))
            .rounded(px(SIDEBAR_DROP_PLACEHOLDER_RADIUS))
            .bg(tint.opacity(SIDEBAR_DROP_PLACEHOLDER_FILL_ALPHA))
            .border_2()
            .border_color(tint.opacity(SIDEBAR_DROP_PLACEHOLDER_BORDER_ALPHA))
            .invisible()
            .group_drag_over::<gpui::ExternalPaths>(SIDEBAR_DROP_GROUP, |style| style.visible())
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, _window, cx| {
                    this.open_checked_workspace_folders(paths.paths().to_vec(), cx);
                }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_threshold_and_tab_targets_use_the_measured_edges() {
        use gpui::{Bounds, point, size};
        let at = |x, y| point(px(x), px(y));
        let row = |top| Bounds::new(at(10., top), size(px(80.), px(20.)));
        let mut drops = SidebarDrops::default();
        let of = |machine, workspace| GroupKey { machine, workspace };
        drops.record(of(0, 1), None, row(0.), true);
        drops.record(of(0, 2), None, row(20.), false);
        drops.record(of(0, 2), Some(3), row(40.), true);
        drops.record(of(7, 8), None, row(60.), true);
        drops.press(1, at(20., 10.));
        drops.move_workspace(1, at(20., 21.));
        assert!(drops.moving.is_none());
        drops.move_workspace(1, at(20., 30.));
        assert_eq!(drops.moving.as_ref().unwrap().target, 1);
        drops.move_workspace(1, at(20., 31.));
        assert_eq!(drops.moving.as_ref().unwrap().target, 2);
        assert_eq!(drops.workspace_offset(1, Instant::now()), (21., true));
        assert_eq!(
            drops.workspace_offset(2, Instant::now() + SIDEBAR_MOTION).0,
            -20. - (SIDEBAR_HEADING_HEIGHT - SIDEBAR_HEADING_FIRST_HEIGHT)
        );
        drops.reset();
        assert!(drops.target_tab(1, at(10., 50.), 20.));
        assert_eq!(drops.gap.as_ref().unwrap().before, Some(3));
        assert!(drops.target_tab(1, at(10., 51.), 20.));
        assert_eq!(drops.gap.as_ref().unwrap().before, None);
        assert!(!drops.target_tab(1, at(90., 51.), 20.));
        assert!(!drops.target_tab(1, at(10., 60.), 20.));
        assert!(!drops.target_tab(8, at(10., 30.), 20.));
    }

    #[test]
    fn a_workspace_moves_among_those_of_its_own_machine() {
        use gpui::{Bounds, point, size};
        let at = |x, y| point(px(x), px(y));
        let row = |top| Bounds::new(at(10., top), size(px(80.), px(20.)));
        let mut drops = SidebarDrops::default();
        for (machine, workspace, top) in [(0, 1, 0.), (0, 2, 20.), (7, 8, 40.)] {
            drops.record(GroupKey { machine, workspace }, None, row(top), true);
        }
        drops.press(1, at(20., 10.));
        drops.move_workspace(1, at(20., 200.));
        let grip = drops.moving.as_ref().unwrap();
        assert_eq!((grip.target, grip.offset), (2, 20.));
        assert_eq!(drops.workspace_offset(8, Instant::now()), (0., false));

        drops.reset();
        drops.press(8, at(20., 50.));
        drops.move_workspace(8, at(20., 0.));
        let grip = drops.moving.as_ref().unwrap();
        assert_eq!((grip.target, grip.offset), (8, 0.));

        drops.clear_machine(0);
        assert_eq!(drops.beside(1), []);
        assert_eq!(drops.beside(8).len(), 1);
    }

    #[test]
    fn drop_slots_sit_between_the_rendered_rows() {
        let rows = [
            SidebarRow::Folder(0),
            SidebarRow::Tab(0, 0),
            SidebarRow::Tab(0, 1),
            SidebarRow::Folder(1),
        ];
        let slots = sidebar_drop_slots(&rows, 2);

        assert_eq!(slots.len(), rows.len() + 1);
        assert_eq!(
            slots[0],
            SidebarDropSlot {
                tab: None,
                workspace: Some(0)
            }
        );
        assert_eq!(
            slots[1],
            SidebarDropSlot {
                tab: Some((0, 0)),
                workspace: None
            }
        );
        assert_eq!(
            slots[2],
            SidebarDropSlot {
                tab: Some((0, 1)),
                workspace: None
            }
        );
        assert_eq!(
            slots[3],
            SidebarDropSlot {
                tab: Some((0, 2)),
                workspace: Some(1)
            }
        );
        assert_eq!(
            slots[4],
            SidebarDropSlot {
                tab: Some((1, 0)),
                workspace: Some(2)
            }
        );
    }
}
