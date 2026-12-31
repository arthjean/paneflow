use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseMoveEvent, ParentElement, Pixels, Point, ScrollStrategy, SharedString, Styled,
    UniformListScrollHandle, Window, deferred, div, img, prelude::FluentBuilder, px, svg,
    uniform_list,
};

use crate::PaneFlowApp;
use crate::terminal::project_files::{
    PROJECT_FILES_CAP, ProjectFiles, rank_project_files, walk_project_files,
};
use crate::ui_primitives::AccessibleControlExt as _;
use crate::ui_primitives::compact_pick::{
    self, FIELD_MARGIN, GLYPH_SIZE, LIST_PADDING, PAGE, ROW_HEIGHT,
};
use crate::ui_primitives::filter_field;
use crate::ui_primitives::interface_style::with_rounded_shape;
use crate::ui_primitives::quick_pick;

pub(crate) const FILE_FINDER_LIMIT: usize = 200;
const FINDER_WIDTH: f32 = 560.;
const FINDER_TOP_MARGIN: f32 = 96.;
const FINDER_MARGIN: f32 = 12.;
const FINDER_MAX_ROWS: usize = 14;
const NO_MATCHES: &str = "No matching files.";
const FINDER_LIST_LABEL: &str = "Files";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OpenRecord {
    count: u32,
    last: Instant,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FileOpenHistory(HashMap<PathBuf, OpenRecord>);

impl FileOpenHistory {
    pub(crate) fn record(&mut self, path: &Path, at: Instant) {
        let record = self
            .0
            .entry(path.to_path_buf())
            .or_insert(OpenRecord { count: 0, last: at });
        record.count = record.count.saturating_add(1);
        record.last = at;
    }

    pub(crate) fn ranked(&self, root: &Path, now: Instant, limit: usize) -> Vec<PathBuf> {
        let mut entries: Vec<(&PathBuf, &OpenRecord)> = self
            .0
            .iter()
            .filter(|(path, _)| path.starts_with(root))
            .collect();
        entries.sort_by(|(left_path, left), (right_path, right)| {
            frecency(right, now)
                .cmp(&frecency(left, now))
                .then_with(|| right.last.cmp(&left.last))
                .then_with(|| left_path.cmp(right_path))
        });
        entries
            .into_iter()
            .take(limit)
            .map(|(path, _)| path.clone())
            .collect()
    }
}

fn frecency(record: &OpenRecord, now: Instant) -> u64 {
    let age = now.saturating_duration_since(record.last);
    let weight = if age < Duration::from_secs(60 * 60) {
        8
    } else if age < Duration::from_secs(24 * 60 * 60) {
        4
    } else if age < Duration::from_secs(7 * 24 * 60 * 60) {
        2
    } else {
        1
    };
    u64::from(record.count) * weight
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FinderHit {
    pub(crate) path: PathBuf,
    pub(crate) label: String,
    pub(crate) highlights: Vec<Range<usize>>,
}

pub(crate) struct FileFinderState {
    root: PathBuf,
    files: Option<Arc<ProjectFiles>>,
    hits: Rc<Vec<FinderHit>>,
    selected: usize,
    query: String,
    generation: u64,
    searching: bool,
    return_focus: crate::FocusReturn,
    scroll: UniformListScrollHandle,
    pointer: Point<Pixels>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for FileFinderState {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn finder_label(root: &Path, path: &Path) -> String {
    crate::app::files_tree::workspace_relative_path(root, path)
}

pub(crate) fn finder_status(
    query: &str,
    files: Option<&ProjectFiles>,
    searching: bool,
    hits: usize,
) -> Option<String> {
    if !query.is_empty() && hits == 0 && !searching && files.is_some() {
        return Some(NO_MATCHES.to_string());
    }
    if files.is_some_and(|files| !files.complete) {
        return Some(format!(
            "Showing the first {} files.",
            group_thousands(PROJECT_FILES_CAP)
        ));
    }
    if !query.is_empty() && files.is_none() {
        return Some("Indexing files…".to_string());
    }
    None
}

pub(crate) fn finder_list_height(rows: usize, viewport_height: f32, status: bool) -> f32 {
    let status_height = if status { ROW_HEIGHT } else { 0. };
    let room = viewport_height - FINDER_TOP_MARGIN - FINDER_MARGIN - status_height;
    rows.min(compact_pick::whole_rows(px(room), FINDER_MAX_ROWS)) as f32 * ROW_HEIGHT
}

fn group_thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

impl PaneFlowApp {
    pub(crate) fn record_dock_file_open(&mut self, path: &Path) {
        self.dock_file_opens.record(path, Instant::now());
    }

    pub(crate) fn handle_open_file_finder(
        &mut self,
        _: &crate::OpenFileFinder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_finder(window, cx);
    }

    pub(crate) fn open_file_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.says_it_is_local_only(cx) {
            return;
        }
        if self.file_finder.is_some() {
            self.dismiss_file_finder(window, cx);
            return;
        }
        let Some(root) = self
            .active_workspace()
            .map(|ws| PathBuf::from(&ws.cwd))
            .filter(|root| !root.as_os_str().is_empty())
        else {
            return;
        };
        self.dismiss_transient_surfaces();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.file_finder = Some(FileFinderState {
            root: root.clone(),
            files: None,
            hits: Rc::new(Vec::new()),
            selected: 0,
            query: String::new(),
            generation: 0,
            searching: false,
            return_focus: crate::FocusReturn::capture(window, cx),
            scroll: UniformListScrollHandle::new(),
            pointer: window.mouse_position(),
            cancelled: cancelled.clone(),
        });
        self.file_finder_input.update(cx, |input, cx| {
            input.clear(cx);
            input.settle_caret_trail();
        });
        let focus = self.file_finder_input.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        self.refresh_file_finder_hits(cx);
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let walked = {
                    let root = root.clone();
                    smol::unblock(move || walk_project_files(&root, &cancelled)).await
                };
                let _ = this.update(cx, |app, cx| {
                    let Some(state) = app.file_finder.as_mut() else {
                        return;
                    };
                    if state.root != root {
                        return;
                    }
                    state.files = walked.map(Arc::new);
                    app.refresh_file_finder_hits(cx);
                });
            },
        )
        .detach();
        cx.notify();
    }

    pub(crate) fn open_file_finder_with(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_finder.is_none() {
            self.open_file_finder(window, cx);
        }
        if self.file_finder.is_none() {
            return;
        }
        let query = query.to_owned();
        self.file_finder_input
            .update(cx, |input, cx| input.set_value(query.clone(), cx));
        self.file_finder_query_changed(query, cx);
    }

    pub(crate) fn file_finder_query_changed(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(state) = self.file_finder.as_mut() else {
            return;
        };
        if state.query == query {
            return;
        }
        state.query = query;
        state.selected = 0;
        state.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.refresh_file_finder_hits(cx);
    }

    fn refresh_file_finder_hits(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.file_finder.as_mut() else {
            return;
        };
        let history = self
            .dock_file_opens
            .ranked(&state.root, Instant::now(), FILE_FINDER_LIMIT);
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        if state.query.is_empty() {
            state.searching = false;
            state.hits = Rc::new(
                history
                    .into_iter()
                    .map(|path| FinderHit {
                        label: finder_label(&state.root, &path),
                        path,
                        highlights: Vec::new(),
                    })
                    .collect(),
            );
            self.suggest_file_finder_hit(cx);
            cx.notify();
            return;
        }
        let Some(files) = state.files.clone() else {
            state.searching = true;
            cx.notify();
            return;
        };
        state.searching = true;
        let query = state.query.clone();
        cx.notify();
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let hits = smol::unblock(move || {
                    rank_project_files(&files.paths, &query, FILE_FINDER_LIMIT)
                        .into_iter()
                        .map(|found| FinderHit {
                            path: files.root.join(&files.paths[found.index]),
                            label: files.paths[found.index].clone(),
                            highlights: found.highlights,
                        })
                        .collect::<Vec<_>>()
                })
                .await;
                let _ = this.update(cx, |app, cx| {
                    let Some(state) = app.file_finder.as_mut() else {
                        return;
                    };
                    if state.generation != generation {
                        return;
                    }
                    state.searching = false;
                    state.hits = Rc::new(hits);
                    app.suggest_file_finder_hit(cx);
                    cx.notify();
                });
            },
        )
        .detach();
    }

    pub(crate) fn dismiss_file_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.file_finder.take() else {
            return;
        };
        self.file_finder_input
            .update(cx, |input, cx| input.clear(cx));
        self.return_focus(&state.return_focus, window, cx);
        cx.notify();
    }

    fn activate_file_finder_hit(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((path, root)) = self.file_finder.as_ref().and_then(|state| {
            state
                .hits
                .get(index)
                .map(|hit| (hit.path.clone(), state.root.clone()))
        }) else {
            return;
        };
        self.file_finder = None;
        self.file_finder_input
            .update(cx, |input, cx| input.clear(cx));
        self.open_file_in_diff_dock(path, root, window, cx);
        cx.notify();
    }

    fn select_file_finder_hit(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(state) = self.file_finder.as_mut() {
            state.selected = index;
            state.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            self.suggest_file_finder_hit(cx);
            cx.notify();
        }
    }

    fn suggest_file_finder_hit(&mut self, cx: &mut Context<Self>) {
        let completion = self.file_finder.as_ref().and_then(|state| {
            let hit = state.hits.get(state.selected)?;
            Some(SharedString::from(hit.label.clone()))
        });
        self.file_finder_input
            .update(cx, |input, cx| input.set_completion(completion, cx));
    }

    fn complete_file_finder_hit(&mut self, cx: &mut Context<Self>) {
        let Some(label) = self
            .file_finder
            .as_ref()
            .and_then(|state| state.hits.get(state.selected))
            .map(|hit| hit.label.clone())
        else {
            return;
        };
        self.file_finder_input
            .update(cx, |input, cx| input.set_value(label, cx));
    }

    fn point_at_file_finder_hit(
        &mut self,
        index: usize,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.file_finder.as_mut() else {
            return;
        };
        let moved = std::mem::replace(&mut state.pointer, pointer) != pointer;
        if moved && state.selected != index {
            self.select_file_finder_hit(index, cx);
        }
    }

    pub(crate) fn handle_file_finder_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((len, selected)) = self
            .file_finder
            .as_ref()
            .map(|state| (state.hits.len(), state.selected))
        else {
            return;
        };
        let last = len.saturating_sub(1);
        match event.keystroke.key.as_str() {
            "escape" => self.dismiss_file_finder(window, cx),
            "enter" if selected < len => self.activate_file_finder_hit(selected, window, cx),
            "tab" => self.complete_file_finder_hit(cx),
            "up" => self.select_file_finder_hit(selected.saturating_sub(1), cx),
            "down" => self.select_file_finder_hit((selected + 1).min(last), cx),
            "pageup" => self.select_file_finder_hit(selected.saturating_sub(PAGE), cx),
            "pagedown" => self.select_file_finder_hit((selected + PAGE).min(last), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_file_finder_row(
        &self,
        index: usize,
        hit: &FinderHit,
        option: quick_pick::PickOption,
        ui: crate::theme::ColorPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = hit
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let icon = crate::file_icons::file_icon_path(&name);
        let glyph = if crate::file_icons::is_file_icon_path(icon) {
            img(icon)
                .relative()
                .flex_none()
                .size(px(GLYPH_SIZE))
                .into_any_element()
        } else {
            svg()
                .relative()
                .flex_none()
                .size(px(GLYPH_SIZE))
                .path(icon)
                .text_color(ui.text_muted_color)
                .into_any_element()
        };
        compact_pick::row(
            SharedString::from(format!("file-finder-row-{index}")),
            option,
            ui,
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            this.point_at_file_finder_hit(index, event.position, cx);
        }))
        .on_activate(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.activate_file_finder_hit(index, window, cx);
            cx.stop_propagation();
        }))
        .child(glyph)
        .child(compact_pick::label(hit.label.clone(), &hit.highlights, ui).text_ellipsis_start())
        .into_any_element()
    }

    pub(crate) fn render_file_finder(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        with_rounded_shape(|| self.build_file_finder(window, cx))
    }

    fn build_file_finder(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let ui = crate::theme::active_palette();
        let Some(state) = self.file_finder.as_ref() else {
            return div().into_any_element();
        };
        let focus = self.file_finder_input.read(cx).focus_handle.clone();
        let field = filter_field(
            "file-finder-field",
            "file-finder-field-clear",
            "Search files",
            ui,
            compact_pick::field_style(),
            focus.is_focused(window),
            !state.query.is_empty(),
            true,
            None,
            self.file_finder_input.clone(),
            cx.listener(|this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.file_finder_input
                    .update(cx, |input, cx| input.clear(cx));
                let focus = this.file_finder_input.read(cx).focus_handle.clone();
                window.focus(&focus, cx);
            }),
        )
        .flex_none()
        .m(px(FIELD_MARGIN))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
            cx.stop_propagation();
        })
        .into_any_element();

        let hits = state.hits.clone();
        let selected = state.selected.min(hits.len().saturating_sub(1));
        let status = finder_status(
            &state.query,
            state.files.as_deref(),
            state.searching,
            hits.len(),
        );
        let list = div()
            .flex()
            .flex_col()
            .when(!hits.is_empty(), |list| {
                let rows = hits.clone();
                let count = rows.len();
                list.child(
                    quick_pick::list_box("file-finder-options", FINDER_LIST_LABEL).child(
                        uniform_list(
                            "file-finder-list",
                            rows.len(),
                            cx.processor(move |this, range: Range<usize>, _, cx| {
                                range
                                    .filter_map(|index| {
                                        let hit = rows.get(index)?;
                                        let option = quick_pick::PickOption::new(
                                            hit.label.clone(),
                                            index,
                                            count,
                                        )
                                        .selected(index == selected);
                                        Some(with_rounded_shape(|| {
                                            this.render_file_finder_row(index, hit, option, ui, cx)
                                        }))
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .w_full()
                        .h(px(finder_list_height(
                            hits.len(),
                            f32::from(window.viewport_size().height),
                            status.is_some(),
                        )))
                        .track_scroll(&state.scroll),
                    ),
                )
            })
            .children(status.map(|status| compact_pick::notice("file-finder-status", status, ui)))
            .into_any_element();

        let panel = compact_pick::panel(
            "file-finder",
            compact_pick::width_within(FINDER_WIDTH, window.viewport_size(), FINDER_MARGIN),
            ui,
        )
        .on_key_down(cx.listener(Self::handle_file_finder_key_down))
        .on_mouse_down_out(cx.listener(|this, _, window, cx| {
            this.dismiss_file_finder(window, cx);
        }))
        .child(field)
        .child(
            div()
                .flex_none()
                .px(px(LIST_PADDING))
                .pb(px(LIST_PADDING))
                .child(list),
        );

        deferred(
            div()
                .id("file-finder-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(FINDER_TOP_MARGIN))
                .child(panel),
        )
        .with_priority(7)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opened_files_rank_by_how_often_and_how_lately_they_were_opened() {
        let start = Instant::now();
        let later = |hours: u64| start + Duration::from_secs(hours * 60 * 60);
        let mut history = FileOpenHistory::default();
        for _ in 0..3 {
            history.record(Path::new("/repo/old.rs"), start);
        }
        history.record(Path::new("/repo/fresh.rs"), later(48));
        history.record(Path::new("/repo/fresh.rs"), later(48));
        history.record(
            Path::new("/repo/once.rs"),
            later(48) - Duration::from_secs(30 * 60),
        );

        history.record(Path::new("/elsewhere/other.rs"), later(48));
        let root = Path::new("/repo");
        let ranked = history.ranked(root, later(48), FILE_FINDER_LIMIT);
        assert_eq!(
            ranked,
            [
                PathBuf::from("/repo/fresh.rs"),
                PathBuf::from("/repo/once.rs"),
                PathBuf::from("/repo/old.rs"),
            ],
            "only the active workspace's files are offered"
        );
        assert_eq!(history.ranked(root, later(48), 1).len(), 1);
    }

    #[test]
    fn the_list_never_runs_past_the_bottom_of_a_short_window() {
        assert_eq!(finder_list_height(3, 1000., false), 3. * ROW_HEIGHT);
        assert_eq!(
            finder_list_height(200, 1000., false),
            FINDER_MAX_ROWS as f32 * ROW_HEIGHT,
            "a tall window keeps the palette's maximum"
        );
        let short = finder_list_height(200, 400., false);
        assert!(short + FINDER_TOP_MARGIN + compact_pick::CHROME_HEIGHT <= 400.);
        assert_eq!(
            finder_list_height(200, 400., true),
            short - ROW_HEIGHT,
            "the status row takes the place of one file"
        );
        assert_eq!(
            finder_list_height(200, 100., false),
            ROW_HEIGHT,
            "one row stays reachable"
        );
    }

    fn files(complete: bool) -> ProjectFiles {
        ProjectFiles {
            root: PathBuf::from("/repo"),
            paths: vec!["src/main.rs".into()],
            complete,
        }
    }

    #[test]
    fn the_finder_says_when_nothing_matches_and_when_the_walk_was_capped() {
        assert_eq!(
            finder_status("zzz", Some(&files(true)), false, 0).as_deref(),
            Some("No matching files.")
        );
        assert_eq!(finder_status("zzz", Some(&files(true)), true, 0), None);
        assert_eq!(finder_status("main", Some(&files(true)), false, 1), None);
        assert_eq!(
            finder_status("main", Some(&files(false)), false, 1).as_deref(),
            Some("Showing the first 100,000 files.")
        );
        assert_eq!(
            finder_status("main", None, true, 0).as_deref(),
            Some("Indexing files…")
        );
        assert_eq!(finder_status("", None, false, 0), None);
    }
}
