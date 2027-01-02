use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::file_watch::{RecommendedWatcher, recommended_watcher};
use futures::StreamExt;
use futures::channel::mpsc;
use futures::future::Either;
use gpui::{
    AnyElement, App, ClipboardItem, Context, FocusHandle, Focusable, Font, FontFeatures, FontStyle,
    FontWeight, Hsla, InteractiveElement, IntoElement, KeyContext, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Point, Render, ScrollHandle, SharedString, StrikethroughStyle,
    Styled, StyledText, TextRun, UnderlineStyle, Window, div, point, prelude::*, px,
};
use notify::{RecursiveMode, Watcher};
use pulldown_cmark::{Alignment, HeadingLevel};

use super::parser::{MAX_INPUT_BYTES, MdNode, ParseError, Span, parse_with_limit};
use super::state;
use super::theme::MarkdownPalette;

const RELOAD_DEBOUNCE: Duration = Duration::from_millis(200);

const PAGE_SCROLL_PX: f32 = 480.0;

const SCROLL_PERSIST_THROTTLE: Duration = Duration::from_millis(750);

const SCROLL_POLL_CADENCE: Duration = Duration::from_millis(250);

const COPY_MAX_BYTES: usize = 64 * 1024;

const MATCH_REVEAL_LINE_PX: f32 = 20.0;

const MATCH_REVEAL_MARGIN_PX: f32 = 40.0;

const RENDER_PATH_ROOT: u64 = 14_695_981_039_346_656_037;
const MAX_RENDERED_TABLE_COLUMNS: u16 = 64;

const BODY_TEXT_SIZE: gpui::Pixels = px(14.);

pub(crate) const RENDER_TOO_LARGE: &str = "File too large to render";

static MARKDOWN_VIEW_ID: AtomicU64 = AtomicU64::new(1);

pub struct MarkdownView {
    pub path: PathBuf,
    pub(crate) declared_type: Option<crate::surface_ui::DeclaredType>,
    ast: Option<Vec<MdNode>>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    element_id: SharedString,
    _watcher: Option<RecommendedWatcher>,
    scroll_handle: ScrollHandle,
    smooth: crate::widgets::smooth_scroll::SmoothScroll,
    pending_restore_y: Option<f32>,
    search_active: bool,
    search_query: String,
    search_input: gpui::Entity<crate::widgets::text_input::TextInput>,
    search_corpus: String,
    search_corpus_lower: String,
    search_lower_to_source: Vec<usize>,
    search_block_starts: Vec<usize>,
    search_matches: Vec<usize>,
    search_current: usize,
    scroll_drag: Option<crate::widgets::scrollbar::ScrollDragState>,
    source_generation: u64,
}

impl MarkdownView {
    #[cfg(debug_assertions)]
    pub(crate) fn replay_scroll(
        &self,
    ) -> (ScrollHandle, crate::widgets::smooth_scroll::SmoothScroll) {
        (self.scroll_handle.clone(), self.smooth.clone())
    }

    pub(crate) fn search_active(&self) -> bool {
        self.search_active
    }

    pub fn open(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let view = Self::blank(path, cx);
        view.start_initial_load(cx);
        view.start_scroll_persistence(cx);
        view
    }

    pub(crate) fn embedded(path: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::blank(path, cx)
    }

    pub(crate) fn set_source(&mut self, text: String, cx: &mut Context<Self>) {
        self.source_generation = self.source_generation.wrapping_add(1);
        let generation = self.source_generation;
        let parse = cx.background_spawn(async move { parse_with_limit(&text) });
        cx.spawn(async move |this, cx| {
            let parsed = parse.await;
            let _ = this.update(cx, |view: &mut Self, cx| {
                if view.source_generation != generation {
                    return;
                }
                match parsed {
                    Ok(ast) => view.apply_loaded(Some(ast), None),
                    Err(ParseError::TooLarge { .. }) => {
                        view.apply_loaded(None, Some(RENDER_TOO_LARGE.into()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn rendered_text(&self) -> Option<String> {
        self.ast.as_deref().map(harvest_text)
    }

    fn blank(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let element_id = make_element_id(&path);
        let search_input =
            cx.new(|cx| crate::widgets::text_input::TextInput::new("", "Search", cx));
        cx.observe(&search_input, |this, input, cx| {
            let query = input.read(cx).value();
            this.on_search_input_changed(query, cx);
        })
        .detach();
        Self {
            path,
            declared_type: None,
            ast: None,
            error: Some("Loading...".into()),
            focus_handle: cx.focus_handle(),
            element_id,
            _watcher: None,
            scroll_handle: ScrollHandle::new(),
            smooth: crate::widgets::smooth_scroll::SmoothScroll::named("markdown")
                .with_layout_line(),
            pending_restore_y: None,
            search_active: false,
            search_query: String::new(),
            search_input,
            search_corpus: String::new(),
            search_corpus_lower: String::new(),
            search_lower_to_source: Vec::new(),
            search_block_starts: Vec::new(),
            search_matches: Vec::new(),
            search_current: 0,
            scroll_drag: None,
            source_generation: 0,
        }
    }

    fn start_initial_load(&self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let opened = path.clone();
                let (watch, (ast, error), restore_y) = smol::unblock(move || {
                    (
                        watch_file(&opened),
                        load_from_disk(&opened),
                        state::lookup_offset_for(&opened),
                    )
                })
                .await;
                cx.update(|cx| {
                    let _ = this.update(cx, |view: &mut Self, cx: &mut Context<Self>| {
                        view.apply_loaded(ast, error);
                        if let Some((watcher, name, events)) = watch {
                            view._watcher = Some(watcher);
                            Self::reload_when_changed(path, name, events, cx);
                        }
                        view.pending_restore_y = restore_y;
                        view.maybe_apply_pending_restore(cx);
                        cx.notify();
                    });
                });
            },
        )
        .detach();
    }

    fn apply_loaded(&mut self, ast: Option<Vec<MdNode>>, error: Option<SharedString>) {
        self.smooth.content_replaced();
        self.ast = ast;
        self.error = error;
        if self.search_active {
            self.harvest_search_corpus();
            self.recompute_matches();
        } else {
            self.clear_search_corpus();
            self.search_matches.clear();
            self.search_current = 0;
        }
    }

    fn harvest_search_corpus(&mut self) {
        let (corpus, starts) = self
            .ast
            .as_deref()
            .map(harvest_text_with_block_starts)
            .unwrap_or_default();
        let (lower, map) = lowercase_with_byte_map(&corpus);
        self.search_corpus = corpus;
        self.search_corpus_lower = lower;
        self.search_lower_to_source = map;
        self.search_block_starts = starts;
    }

    fn clear_search_corpus(&mut self) {
        self.search_corpus.clear();
        self.search_corpus_lower.clear();
        self.search_lower_to_source.clear();
        self.search_block_starts.clear();
    }

    fn recompute_matches(&mut self) {
        self.search_matches.clear();
        if self.search_query.is_empty() {
            self.search_current = 0;
            return;
        }
        let needle = self.search_query.to_lowercase();
        let haystack = &self.search_corpus_lower;
        let mut start = 0;
        while let Some(pos) = haystack[start..].find(&needle) {
            let abs = start + pos;
            if let Some(&source_abs) = self.search_lower_to_source.get(abs) {
                self.search_matches.push(source_abs);
            }
            start = abs + needle.len().max(1);
        }
        if !self.search_matches.is_empty() {
            self.search_current = self.search_current.min(self.search_matches.len() - 1);
        } else {
            self.search_current = 0;
        }
    }

    fn scroll_to_current_match(&self) {
        let Some(byte_offset) = self.search_matches.get(self.search_current).copied() else {
            return;
        };
        let block = self
            .search_block_starts
            .partition_point(|&start| start <= byte_offset)
            .saturating_sub(1);
        let Some(block_bounds) = self.scroll_handle.bounds_for_item(block) else {
            return;
        };
        let block_start = self.search_block_starts.get(block).copied().unwrap_or(0);
        let block_end = self
            .search_block_starts
            .get(block + 1)
            .copied()
            .unwrap_or(self.search_corpus.len());
        let within = if block_end > block_start {
            (byte_offset - block_start) as f32 / (block_end - block_start) as f32
        } else {
            0.0
        };
        let viewport = self.scroll_handle.bounds();
        let block_height = f32::from(block_bounds.size.height);
        let block_top = f32::from(block_bounds.top() - viewport.top());
        let match_y = within * block_height;
        let match_top = block_top + (match_y - MATCH_REVEAL_LINE_PX).max(0.0);
        let match_bottom = block_top + (match_y + MATCH_REVEAL_LINE_PX).min(block_height);
        let current = self.scroll_handle.offset();
        let top = reveal_top(
            match_top,
            match_bottom,
            f32::from(viewport.size.height),
            -f32::from(current.y),
            f32::from(self.scroll_handle.max_offset().y),
        );
        self.scroll_handle.set_offset(point(current.x, px(-top)));
    }

    fn maybe_apply_pending_restore(&self, cx: &mut Context<Self>) {
        if self.pending_restore_y.is_none() {
            return;
        }
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(80)).await;
            cx.update(|cx| {
                let _ = this.update(cx, |view: &mut Self, _cx| {
                    if let Some(y) = view.pending_restore_y.take()
                        && y.is_finite()
                    {
                        view.scroll_handle.set_offset(point(px(0.0), px(-y)));
                    }
                });
            });
        })
        .detach();
    }

    fn start_scroll_persistence(&self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let handle = self.scroll_handle.clone();
        cx.spawn(async move |this: gpui::WeakEntity<Self>, _cx| {
            let mut last_persisted: f32 = f32::from(handle.offset().y);
            let mut last_write = Instant::now();
            loop {
                smol::Timer::after(SCROLL_POLL_CADENCE).await;
                if this.upgrade().is_none() {
                    let current: f32 = f32::from(handle.offset().y);
                    if (current - last_persisted).abs() >= 1.0 {
                        let path = path.clone();
                        if let Err(e) =
                            smol::unblock(move || state::save_offset_for(&path, -current)).await
                        {
                            log::warn!("markdown_state.json final save failed: {}", e);
                        }
                    }
                    break;
                }
                let current: f32 = f32::from(handle.offset().y);
                if (current - last_persisted).abs() < 1.0 {
                    continue;
                }
                if last_write.elapsed() < SCROLL_PERSIST_THROTTLE {
                    continue;
                }
                let save_path = path.clone();
                if let Err(e) =
                    smol::unblock(move || state::save_offset_for(&save_path, -current)).await
                {
                    log::warn!("markdown_state.json save failed: {}", e);
                }
                last_persisted = current;
                last_write = Instant::now();
            }
        })
        .detach();
    }

    fn handle_scroll_page_up(
        &mut self,
        _: &crate::MarkdownScrollPageUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = self.scroll_handle.offset();
        self.scroll_handle
            .set_offset(point(cur.x, (cur.y + px(PAGE_SCROLL_PX)).min(px(0.0))));
        cx.notify();
    }

    fn handle_scroll_page_down(
        &mut self,
        _: &crate::MarkdownScrollPageDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = self.scroll_handle.offset();
        let max = self.scroll_handle.max_offset();
        let target_y = (cur.y - px(PAGE_SCROLL_PX)).max(-max.y);
        self.scroll_handle.set_offset(point(cur.x, target_y));
        cx.notify();
    }

    fn handle_find_open(
        &mut self,
        _: &crate::MarkdownFindOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_active = true;
        let input_focus = self.search_input.read(cx).focus_handle(cx);
        input_focus.focus(window, cx);
        self.harvest_search_corpus();
        self.recompute_matches();
        cx.notify();
    }

    fn handle_find_dismiss(
        &mut self,
        _: &crate::MarkdownFindDismiss,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_active = false;
        self.search_query.clear();
        self.search_input.update(cx, |input, cx| input.clear(cx));
        self.focus_handle.clone().focus(window, cx);
        self.clear_search_corpus();
        self.search_matches.clear();
        self.search_current = 0;
        cx.notify();
    }

    fn handle_find_next(
        &mut self,
        _: &crate::MarkdownFindNext,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_current = (self.search_current + 1) % self.search_matches.len();
        self.scroll_to_current_match();
        cx.notify();
    }

    fn handle_find_prev(
        &mut self,
        _: &crate::MarkdownFindPrev,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_matches.is_empty() {
            return;
        }
        let len = self.search_matches.len();
        self.search_current = (self.search_current + len - 1) % len;
        self.scroll_to_current_match();
        cx.notify();
    }

    fn handle_copy(&mut self, _: &crate::MarkdownCopy, _: &mut Window, cx: &mut Context<Self>) {
        let payload = if self.search_active && !self.search_matches.is_empty() {
            self.context_around_match()
        } else if let Some(ast) = self.ast.as_deref() {
            harvest_text(ast)
        } else {
            return;
        };
        if payload.is_empty() {
            return;
        }
        let bounded = truncate_for_clipboard(&payload);
        crate::user_clipboard::copy(cx, ClipboardItem::new_string(bounded));
    }

    fn context_around_match(&self) -> String {
        let Some(&offset) = self.search_matches.get(self.search_current) else {
            return String::new();
        };
        let bytes = self.search_corpus.as_bytes();
        let mut start = offset;
        while start > 0 && bytes[start - 1] != b'\n' {
            start -= 1;
        }
        let mut end = offset;
        while end < bytes.len() && bytes[end] != b'\n' {
            end += 1;
        }
        self.search_corpus[start..end].to_string()
    }

    fn on_search_input_changed(&mut self, query: String, cx: &mut Context<Self>) {
        if !self.search_active || query == self.search_query {
            return;
        }
        self.search_query = query;
        self.recompute_matches();
        self.scroll_to_current_match();
        cx.notify();
    }

    fn reload_when_changed(
        path: PathBuf,
        target_filename: std::ffi::OsString,
        mut rx: MarkdownWatchEvents,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                while let Some(first) = rx.next().await {
                    if !event_is_relevant(&first, &target_filename) {
                        continue;
                    }
                    let deadline = Instant::now() + RELOAD_DEBOUNCE;
                    loop {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        let timer = smol::Timer::after(remaining);
                        match futures::future::select(rx.next(), timer).await {
                            Either::Left((Some(res), _)) => {
                                let _ = res;
                            }
                            Either::Left((None, _)) => return,
                            Either::Right(_) => break,
                        }
                    }
                    let path = path.clone();
                    let (ast, error) = smol::unblock(move || load_from_disk(&path)).await;

                    if cx
                        .update(|cx| {
                            this.update(cx, |view: &mut Self, cx: &mut Context<Self>| {
                                view.apply_loaded(ast, error);
                                view.maybe_apply_pending_restore(cx);
                                cx.notify();
                            })
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            },
        )
        .detach();
    }

    pub fn title(&self) -> SharedString {
        let owned: String = match self.path.file_name().and_then(|s| s.to_str()) {
            Some(name) => name.to_string(),
            None => self.path.to_string_lossy().into_owned(),
        };
        SharedString::from(owned)
    }
}

impl Focusable for MarkdownView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

type MarkdownWatchEvents = mpsc::UnboundedReceiver<notify::Result<notify::Event>>;

fn watch_file(
    path: &std::path::Path,
) -> Option<(RecommendedWatcher, std::ffi::OsString, MarkdownWatchEvents)> {
    let parent = path.parent()?;
    let name = path.file_name()?.to_os_string();
    let (tx, rx) = mpsc::unbounded::<notify::Result<notify::Event>>();
    let mut watcher = recommended_watcher(move |result| {
        let _ = tx.unbounded_send(result);
    })
    .inspect_err(|error| log::warn!("markdown watcher: failed to create watcher: {error}"))
    .ok()?;
    watcher
        .watch(parent, RecursiveMode::NonRecursive)
        .inspect_err(|error| {
            log::warn!(
                "markdown watcher: failed to watch {}: {error}",
                parent.display()
            );
        })
        .ok()?;
    Some((watcher, name, rx))
}

impl Render for MarkdownView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.smooth.settle(&self.scroll_handle, window);
        let palette = MarkdownPalette::from_active();

        let blocks: Vec<AnyElement> = if let Some(msg) = &self.error {
            vec![
                div()
                    .text_color(palette.body)
                    .child(msg.clone())
                    .into_any_element(),
            ]
        } else if let Some(ast) = &self.ast {
            ast.iter()
                .enumerate()
                .map(|(idx, node)| {
                    div()
                        .flex_none()
                        .w_full()
                        .child(render_node(RENDER_PATH_ROOT, idx, node, palette))
                        .into_any_element()
                })
                .collect()
        } else {
            vec![div().child("(empty)").into_any_element()]
        };

        let mut key_ctx = KeyContext::default();
        key_ctx.add("Markdown");
        if self.search_active {
            key_ctx.add("MarkdownSearch");
        }

        let scroll_root = div()
            .id(self.element_id.clone())
            .size_full()
            .bg(palette.background)
            .text_color(palette.body)
            .text_size(BODY_TEXT_SIZE)
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .children(blocks);

        let bar = crate::widgets::scrollbar::render(
            &self.scroll_handle,
            crate::theme::active_palette(),
            None,
            "markdown-scrollbar-track",
            "markdown-scrollbar-thumb",
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                if let Some(off) = crate::widgets::scrollbar::track_click_offset(
                    &this.scroll_handle,
                    ev.position.y,
                ) {
                    this.scroll_handle.set_offset(Point::new(px(0.), px(off)));
                    cx.notify();
                }
            }),
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.scroll_drag = Some(crate::widgets::scrollbar::begin_drag(
                    &this.scroll_handle,
                    ev.position.y,
                ));
                cx.stop_propagation();
            }),
        );

        let mut root = div()
            .key_context(key_ctx)
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .on_action(cx.listener(Self::handle_scroll_page_up))
            .on_action(cx.listener(Self::handle_scroll_page_down))
            .on_action(cx.listener(Self::handle_find_open))
            .on_action(cx.listener(Self::handle_find_next))
            .on_action(cx.listener(Self::handle_find_prev))
            .on_action(cx.listener(Self::handle_find_dismiss))
            .on_action(cx.listener(Self::handle_copy))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if let Some(drag) = this.scroll_drag
                    && let Some(off) = crate::widgets::scrollbar::drag_offset(
                        &this.scroll_handle,
                        &drag,
                        ev.position.y,
                    )
                {
                    this.scroll_handle.set_offset(Point::new(px(0.), px(off)));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.scroll_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            );
        root = root.child(scroll_root).child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .text_size(BODY_TEXT_SIZE)
                .child(self.smooth.wheel_layer(self.scroll_handle.clone())),
        );
        if let Some(bar) = bar {
            root = root.child(bar);
        }

        if self.search_active {
            root = root.child(self.render_search_overlay(palette));
        }
        root
    }
}

impl MarkdownView {
    fn render_search_overlay(&self, palette: MarkdownPalette) -> impl IntoElement {
        let total = self.search_matches.len();
        let position = if total == 0 {
            "0 of 0".to_string()
        } else {
            format!("{} of {}", self.search_current + 1, total)
        };
        let position: SharedString = position.into();
        div()
            .absolute()
            .top(px(8.0))
            .right(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .bg(palette.code_bg)
            .border_1()
            .border_color(palette.rule)
            .text_color(palette.body)
            .text_size(px(12.0))
            .child(div().child("Find:"))
            .child(
                div()
                    .min_w(px(120.0))
                    .text_color(palette.heading)
                    .child(self.search_input.clone()),
            )
            .child(div().text_color(palette.blockquote_text).child(position))
    }
}

fn truncate_for_clipboard(text: &str) -> String {
    if text.len() <= COPY_MAX_BYTES {
        return text.to_string();
    }
    let mut end = COPY_MAX_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_string();
    out.push_str("\n…[truncated]");
    out
}

fn harvest_text(nodes: &[MdNode]) -> String {
    let mut buf = String::new();
    walk_text(nodes, &mut buf);
    buf
}

fn harvest_text_with_block_starts(nodes: &[MdNode]) -> (String, Vec<usize>) {
    let mut buf = String::new();
    let mut starts = Vec::with_capacity(nodes.len());
    for node in nodes {
        starts.push(buf.len());
        walk_text(std::slice::from_ref(node), &mut buf);
    }
    (buf, starts)
}

fn reveal_top(
    target_top: f32,
    target_bottom: f32,
    viewport_height: f32,
    current_top: f32,
    max_top: f32,
) -> f32 {
    if viewport_height <= 0.0 {
        return current_top;
    }
    let slack = (viewport_height - (target_bottom - target_top)).max(0.0);
    let margin = MATCH_REVEAL_MARGIN_PX.min(slack / 2.0);
    let mut top = current_top;
    if target_top - margin < top {
        top = target_top - margin;
    } else if target_bottom + margin > top + viewport_height {
        top = target_bottom + margin - viewport_height;
    }
    top.clamp(0.0, max_top.max(0.0))
}

fn lowercase_with_byte_map(input: &str) -> (String, Vec<usize>) {
    let mut lower = String::with_capacity(input.len());
    let mut map = Vec::with_capacity(input.len());
    for (source_idx, ch) in input.char_indices() {
        for lower_ch in ch.to_lowercase() {
            let mut encoded = [0_u8; 4];
            let encoded = lower_ch.encode_utf8(&mut encoded);
            lower.push_str(encoded);
            map.extend(std::iter::repeat_n(source_idx, encoded.len()));
        }
    }
    (lower, map)
}

fn walk_text(nodes: &[MdNode], buf: &mut String) {
    for node in nodes {
        match node {
            MdNode::Heading { spans, .. } | MdNode::Paragraph { spans } => {
                for span in spans {
                    buf.push_str(&span.text);
                }
                buf.push('\n');
            }
            MdNode::CodeBlock { text, .. } => {
                buf.push_str(text);
                if !text.ends_with('\n') {
                    buf.push('\n');
                }
            }
            MdNode::BlockQuote { children } => walk_text(children, buf),
            MdNode::List { items, .. } => {
                for item in items {
                    walk_text(item, buf);
                }
            }
            MdNode::Table { header, rows, .. } => {
                for cell in header {
                    for span in cell {
                        buf.push_str(&span.text);
                    }
                    buf.push('\t');
                }
                buf.push('\n');
                for row in rows {
                    for cell in row {
                        for span in cell {
                            buf.push_str(&span.text);
                        }
                        buf.push('\t');
                    }
                    buf.push('\n');
                }
            }
            MdNode::Rule => buf.push_str("---\n"),
            MdNode::Footnote { label, children } => {
                buf.push_str("[^");
                buf.push_str(label);
                buf.push_str("]: ");
                walk_text(children, buf);
            }
        }
    }
}

fn make_element_id(path: &std::path::Path) -> SharedString {
    let id = MARKDOWN_VIEW_ID.fetch_add(1, Ordering::Relaxed);
    SharedString::from(format!("markdown-{id}-{}", path.display()))
}

fn render_path_child(parent: u64, idx: usize) -> u64 {
    parent
        .wrapping_mul(1_099_511_628_211)
        .wrapping_add(idx as u64 + 1)
}

fn event_is_relevant(
    result: &notify::Result<notify::Event>,
    target_filename: &std::ffi::OsStr,
) -> bool {
    let Ok(event) = result else {
        return false;
    };
    event
        .paths
        .iter()
        .any(|p| p.file_name() == Some(target_filename))
}

enum ReadOutcome {
    Bytes(Vec<u8>),
    TooLarge(usize),
    Symlink,
    #[cfg(windows)]
    Refused(String),
    NotFound,
    Other(std::io::Error),
}

fn read_no_follow(path: &std::path::Path) -> ReadOutcome {
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(f) => f,
            Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return ReadOutcome::Symlink,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ReadOutcome::NotFound,
            Err(e) => return ReadOutcome::Other(e),
        };
        match file.metadata() {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return ReadOutcome::Other(paneflow_home::not_regular_file(path)),
            Err(e) => return ReadOutcome::Other(e),
        }
        let mut bytes = Vec::with_capacity(MAX_INPUT_BYTES.min(64 * 1024));
        let mut limited = file.take((MAX_INPUT_BYTES + 1) as u64);
        match limited.read_to_end(&mut bytes) {
            Ok(_) if bytes.len() > MAX_INPUT_BYTES => ReadOutcome::TooLarge(bytes.len()),
            Ok(_) => ReadOutcome::Bytes(bytes),
            Err(e) => ReadOutcome::Other(e),
        }
    }
    #[cfg(windows)]
    {
        use std::io::Read;
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        };

        let _shares = match paneflow_git::user_open::refuse_a_hidden_share(path) {
            Ok(shares) => shares,
            Err(error) => return ReadOutcome::Refused(error.to_string()),
        };
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ReadOutcome::NotFound,
            Err(e) => return ReadOutcome::Other(e),
        };
        match file.metadata() {
            Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                return ReadOutcome::Symlink;
            }
            Ok(_) => {}
            Err(e) => return ReadOutcome::Other(e),
        }
        let mut bytes = Vec::with_capacity(MAX_INPUT_BYTES.min(64 * 1024));
        let mut limited = file.take((MAX_INPUT_BYTES + 1) as u64);
        match limited.read_to_end(&mut bytes) {
            Ok(_) if bytes.len() > MAX_INPUT_BYTES => ReadOutcome::TooLarge(bytes.len()),
            Ok(_) => ReadOutcome::Bytes(bytes),
            Err(e) => ReadOutcome::Other(e),
        }
    }
}

fn load_from_disk(path: &std::path::Path) -> (Option<Vec<MdNode>>, Option<SharedString>) {
    let bytes = match read_no_follow(path) {
        ReadOutcome::Bytes(bytes) => bytes,
        ReadOutcome::TooLarge(bytes) => {
            return (
                None,
                Some(
                    format!(
                        "Markdown file too large ({} KB) - max {} KB.",
                        bytes / 1024,
                        MAX_INPUT_BYTES / 1024
                    )
                    .into(),
                ),
            );
        }
        ReadOutcome::Symlink => {
            return (
                None,
                Some("File path was replaced by a symlink - refusing to read.".into()),
            );
        }
        #[cfg(windows)]
        ReadOutcome::Refused(reason) => return (None, Some(reason.into())),
        ReadOutcome::NotFound => return (None, Some("File deleted".into())),
        ReadOutcome::Other(e) => return (None, Some(format!("Could not read file: {}", e).into())),
    };
    match String::from_utf8(bytes) {
        Ok(text) => match parse_with_limit(&text) {
            Ok(nodes) => (Some(nodes), None),
            Err(ParseError::TooLarge { bytes, limit }) => (
                None,
                Some(
                    format!(
                        "Markdown file too large ({} KB) - max {} KB. Open externally to view.",
                        bytes / 1024,
                        limit / 1024
                    )
                    .into(),
                ),
            ),
        },
        Err(_) => (
            None,
            Some("File is not valid UTF-8 - cannot render as markdown.".into()),
        ),
    }
}

fn render_node(
    parent_path: u64,
    idx: usize,
    node: &MdNode,
    palette: MarkdownPalette,
) -> AnyElement {
    let path = render_path_child(parent_path, idx);
    match node {
        MdNode::Heading { level, spans } => render_heading(*level, spans, palette),
        MdNode::Paragraph { spans } => render_paragraph(spans, palette).into_any_element(),
        MdNode::CodeBlock { lang: _, text } => render_code_block(path, text, palette),
        MdNode::BlockQuote { children } => render_blockquote(path, children, palette),
        MdNode::List {
            ordered_start,
            items,
        } => render_list(path, *ordered_start, items, palette),
        MdNode::Table {
            alignments,
            header,
            rows,
        } => render_table(alignments, header, rows, palette),
        MdNode::Rule => render_rule(palette),
        MdNode::Footnote { label, children } => render_footnote(path, label, children, palette),
    }
}

fn build_styled_text(
    spans: &[Span],
    palette: MarkdownPalette,
    base_color: Hsla,
    base_weight: FontWeight,
) -> Option<StyledText> {
    let mut text = String::new();
    let mut runs: Vec<TextRun> = Vec::with_capacity(spans.len());
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let len = span.text.len();
        let is_code = span.style.code;
        let family: SharedString = if is_code {
            "monospace".into()
        } else {
            "Geist".into()
        };
        let weight = if span.style.strong {
            FontWeight::BOLD
        } else {
            base_weight
        };
        let style = if span.style.emphasis {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };
        let mut color = if is_code { palette.code_fg } else { base_color };
        let bg = if is_code { Some(palette.code_bg) } else { None };
        let mut underline: Option<UnderlineStyle> = None;
        if span.link_url.is_some() {
            color = palette.link;
            underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            });
        }
        let strikethrough = if span.style.strikethrough {
            Some(StrikethroughStyle {
                thickness: px(1.),
                color: Some(color),
            })
        } else {
            None
        };
        runs.push(TextRun {
            len,
            font: Font {
                family,
                features: FontFeatures::default(),
                fallbacks: None,
                weight,
                style,
            },
            color,
            background_color: bg,
            underline,
            strikethrough,
        });
        text.push_str(&span.text);
    }
    if text.is_empty() {
        None
    } else {
        Some(StyledText::new(text).with_runs(runs))
    }
}

fn render_heading(level: HeadingLevel, spans: &[Span], palette: MarkdownPalette) -> AnyElement {
    let (size, weight, top_gap) = match level {
        HeadingLevel::H1 => (px(28.), FontWeight::BOLD, px(8.)),
        HeadingLevel::H2 => (px(22.), FontWeight::BOLD, px(6.)),
        HeadingLevel::H3 => (px(18.), FontWeight::SEMIBOLD, px(4.)),
        HeadingLevel::H4 => (px(16.), FontWeight::SEMIBOLD, px(2.)),
        HeadingLevel::H5 | HeadingLevel::H6 => (px(14.), FontWeight::SEMIBOLD, px(2.)),
    };
    let mut row = div().w_full().text_size(size).pt(top_gap);
    if let Some(styled) = build_styled_text(spans, palette, palette.heading, weight) {
        row = row.child(styled);
    }
    row.into_any_element()
}

fn paragraph_row() -> gpui::Div {
    div().w_full()
}

fn render_paragraph(spans: &[Span], palette: MarkdownPalette) -> impl IntoElement {
    let mut row = paragraph_row();
    if let Some(styled) = build_styled_text(spans, palette, palette.body, FontWeight::NORMAL) {
        row = row.child(styled);
    }
    row
}

fn render_code_block(path: u64, text: &str, palette: MarkdownPalette) -> AnyElement {
    div()
        .id(("md-code-block", path))
        .bg(palette.code_bg)
        .text_color(palette.code_fg)
        .font_family("monospace")
        .text_size(px(13.))
        .px(px(12.))
        .py(px(8.))
        .rounded(px(4.))
        .w_full()
        .overflow_x_scroll()
        .child(SharedString::from(text.to_string()))
        .into_any_element()
}

fn render_blockquote(path: u64, children: &[MdNode], palette: MarkdownPalette) -> AnyElement {
    let mut col = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .border_l_2()
        .border_color(palette.blockquote_border)
        .pl(px(12.))
        .w_full()
        .text_color(palette.blockquote_text);
    for (idx, child) in children.iter().enumerate() {
        col = col.child(render_node(path, idx, child, palette));
    }
    col.into_any_element()
}

fn render_list(
    path: u64,
    ordered_start: Option<u64>,
    items: &[Vec<MdNode>],
    palette: MarkdownPalette,
) -> AnyElement {
    let mut col = div().flex().flex_col().gap(px(4.)).pl(px(20.)).w_full();
    for (idx, item) in items.iter().enumerate() {
        let item_path = render_path_child(path, idx);
        let marker: SharedString = match ordered_start {
            Some(start) => format!("{}.", start.saturating_add(idx as u64)).into(),
            None => "•".into(),
        };
        let mut item_row = div().flex().flex_row().gap(px(8.)).w_full();
        item_row = item_row.child(
            div()
                .w(px(20.))
                .flex_shrink_0()
                .text_color(palette.body)
                .child(marker),
        );
        let mut item_body = div().flex().flex_col().gap(px(4.)).flex_1().min_w(px(0.));
        for (cidx, child) in item.iter().enumerate() {
            item_body = item_body.child(render_node(item_path, cidx, child, palette));
        }
        item_row = item_row.child(item_body);
        col = col.child(item_row);
    }
    col.into_any_element()
}

fn table_col_count(header: &[Vec<Span>], rows: &[Vec<Vec<Span>>]) -> u16 {
    let cols = header
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
    u16::try_from(cols)
        .unwrap_or(MAX_RENDERED_TABLE_COLUMNS)
        .min(MAX_RENDERED_TABLE_COLUMNS)
}

fn render_table(
    _alignments: &[Alignment],
    header: &[Vec<Span>],
    rows: &[Vec<Vec<Span>>],
    palette: MarkdownPalette,
) -> AnyElement {
    let cols = table_col_count(header, rows);
    if cols == 0 {
        return div().into_any_element();
    }

    let mut table = div()
        .grid()
        .grid_cols(cols)
        .w_full()
        .overflow_hidden()
        .border_1()
        .border_color(palette.rule)
        .rounded(px(4.));

    if !header.is_empty() {
        for cell in header.iter().take(cols as usize) {
            table = table.child(render_table_cell(cell, palette, true));
        }
    }
    for row in rows {
        for cell in row.iter().take(cols as usize) {
            table = table.child(render_table_cell(cell, palette, false));
        }
    }
    table.into_any_element()
}

fn render_table_cell(
    spans: &[Span],
    palette: MarkdownPalette,
    is_header: bool,
) -> impl IntoElement {
    let weight = if is_header {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::NORMAL
    };
    let mut cell = div()
        .px(px(8.))
        .py(px(4.))
        .border_b_1()
        .border_r_1()
        .border_color(palette.rule)
        .text_color(palette.body);
    if is_header {
        cell = cell.bg(palette.code_bg);
    }
    if let Some(styled) = build_styled_text(spans, palette, palette.body, weight) {
        cell = cell.child(styled);
    }
    cell
}

fn render_rule(palette: MarkdownPalette) -> AnyElement {
    div()
        .h(px(1.))
        .my(px(4.))
        .bg(palette.rule)
        .into_any_element()
}

fn render_footnote(
    path: u64,
    label: &str,
    children: &[MdNode],
    palette: MarkdownPalette,
) -> AnyElement {
    let mut col = div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .w_full()
        .text_color(palette.blockquote_text)
        .text_size(px(12.));
    col = col.child(
        div()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(SharedString::from(format!("[^{}]", label))),
    );
    for (idx, child) in children.iter().enumerate() {
        col = col.child(render_node(path, idx, child, palette));
    }
    col.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    #[cfg(windows)]
    #[gpui::test]
    fn opening_markdown_through_a_local_parent_opens_no_indirect_share(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let planted = paneflow_git::fixture::LinkToAShare::planted();
        for path in [
            planted.at("notes.md"),
            planted.at("parent").join("notes.md"),
        ] {
            opens_no_indirect_share(&planted, path, cx);
        }
    }

    #[cfg(windows)]
    fn opens_no_indirect_share(
        planted: &paneflow_git::fixture::LinkToAShare,
        path: std::path::PathBuf,
        cx: &mut gpui::TestAppContext,
    ) {
        let visits = planted.share.visits_during(|| {
            let (view, mut cx) = cx.add_window_view(|_window, cx| MarkdownView::open(path, cx));
            let cx = &mut cx;
            let deadline = Instant::now() + Duration::from_secs(30);
            while view.read_with(cx, |view, _| view.error.as_deref() == Some("Loading...")) {
                assert!(Instant::now() < deadline, "the preview never settled");
                cx.run_until_parked_with_frame();
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(
                view.read_with(cx, |view, _| view.error.clone()).as_deref(),
                Some(
                    "This path is on your computer but leads to a network share, so Paneflow \
                     didn't open it."
                )
            );
        });
        assert_eq!(visits, 0, "opening Markdown contacted an indirect share");
    }

    #[gpui::test]
    fn a_markdown_view_shows_an_edit_made_after_opening(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.md");
        fs::write(&path, "First version").unwrap();
        let (view, mut cx) = cx.add_window_view(|_window, cx| MarkdownView::open(path.clone(), cx));
        let cx = &mut cx;

        for expected in ["First version", "Second version"] {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !view.read_with(cx, |view, _| {
                view.rendered_text()
                    .is_some_and(|text| text.trim_end() == expected)
            }) {
                assert!(
                    Instant::now() < deadline,
                    "the preview never showed {expected}"
                );
                cx.run_until_parked_with_frame();
                std::thread::sleep(Duration::from_millis(10));
            }
            if expected == "First version" {
                fs::write(&path, "Second version").unwrap();
            }
        }
    }

    #[gpui::test]
    fn markdown_search_types_into_the_shared_text_input(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("notes.md");
        fs::write(&path, "alpha beta\n\nbeta gamma\n").expect("markdown file");
        let (view, mut cx) = cx.add_window_view(|_window, cx| MarkdownView::open(path, cx));
        let cx = &mut cx;
        let deadline = Instant::now() + Duration::from_secs(10);
        while view.read_with(cx, |view, _| view.ast.is_none()) {
            assert!(Instant::now() < deadline, "the markdown never loaded");
            cx.run_until_parked_with_frame();
            std::thread::sleep(Duration::from_millis(10));
        }
        let focus = view.read_with(cx, |view, _| view.focus_handle.clone());
        cx.update(|window, cx| focus.focus(window, cx));

        cx.dispatch_action(crate::MarkdownFindOpen);
        cx.update(|window, cx| {
            window.draw(cx);
        });
        let input_focused = cx.update(|window, cx| {
            view.read(cx)
                .search_input
                .read(cx)
                .focus_handle
                .is_focused(window)
        });
        assert!(input_focused, "opening the search focuses its text input");
        cx.simulate_input("BETA");
        cx.run_until_parked_with_frame();

        let (query, matches, field) = view.read_with(cx, |view, cx| {
            (
                view.search_query.clone(),
                view.search_matches.len(),
                view.search_input.read(cx).value(),
            )
        });
        assert_eq!(field, "BETA");
        assert_eq!(query, "BETA");
        assert_eq!(matches, 2);
    }

    fn block_index_of(view: &MarkdownView, prefix: &str) -> usize {
        view.ast
            .as_deref()
            .and_then(|nodes| {
                nodes.iter().position(|node| match node {
                    MdNode::Paragraph { spans } => spans
                        .iter()
                        .map(|span| span.text.as_str())
                        .collect::<String>()
                        .starts_with(prefix),
                    _ => false,
                })
            })
            .expect("the paragraph is rendered")
    }

    fn block_is_in_viewport(view: &MarkdownView, block: usize) -> bool {
        let handle = &view.scroll_handle;
        let Some(item) = handle.bounds_for_item(block) else {
            return false;
        };
        let viewport = handle.bounds();
        let offset = handle.offset().y;
        item.top() + offset >= viewport.top() && item.bottom() + offset <= viewport.bottom()
    }

    #[gpui::test]
    fn find_next_scrolls_each_match_into_the_viewport(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("notes.md");
        let mut source = String::from("# Notes\n\n");
        for n in 1..=120 {
            source.push_str(&format!("Paragraph {n} mentions alpha and beta.\n\n"));
        }
        source.push_str("```\n");
        source.push_str(&"wide-log-line ".repeat(2_000));
        source.push_str("\n```\n");
        fs::write(&path, source).expect("markdown file");
        let (view, mut cx) = cx.add_window_view(|_window, cx| MarkdownView::open(path, cx));
        let cx = &mut cx;
        cx.simulate_resize(gpui::size(px(600.), px(400.)));
        let deadline = Instant::now() + Duration::from_secs(10);
        while view.read_with(cx, |view, _| view.ast.is_none()) {
            assert!(Instant::now() < deadline, "the markdown never loaded");
            cx.run_until_parked_with_frame();
            std::thread::sleep(Duration::from_millis(10));
        }
        let focus = view.read_with(cx, |view, _| view.focus_handle.clone());
        cx.update(|window, cx| focus.focus(window, cx));
        cx.update(|window, cx| {
            window.draw(cx);
        });

        cx.dispatch_action(crate::MarkdownFindOpen);
        cx.simulate_input("Paragraph 7");
        cx.run_until_parked_with_frame();
        cx.update(|window, cx| {
            window.draw(cx);
        });
        let (matches, first) = view.read_with(cx, |view, _| {
            (
                view.search_matches.len(),
                block_index_of(view, "Paragraph 7 "),
            )
        });
        assert_eq!(matches, 11);
        assert!(
            view.read_with(cx, |view, _| block_is_in_viewport(view, first)),
            "match 1 of 11 is on screen"
        );

        cx.dispatch_action(crate::MarkdownFindNext);
        cx.update(|window, cx| {
            window.draw(cx);
        });
        let (current, second, visible) = view.read_with(cx, |view, _| {
            let second = block_index_of(view, "Paragraph 70 ");
            (
                view.search_current,
                second,
                block_is_in_viewport(view, second),
            )
        });
        assert_eq!(current, 1);
        assert!(
            visible,
            "match 2 of 11 (block {second}) is scrolled into view"
        );

        for _ in 0..9 {
            cx.dispatch_action(crate::MarkdownFindNext);
            cx.update(|window, cx| {
                window.draw(cx);
            });
        }
        let (current, last, visible) = view.read_with(cx, |view, _| {
            let last = block_index_of(view, "Paragraph 79 ");
            (view.search_current, last, block_is_in_viewport(view, last))
        });
        assert_eq!(current, 10);
        assert!(
            visible,
            "match 11 of 11 (block {last}) is scrolled into view"
        );

        cx.dispatch_action(crate::MarkdownFindNext);
        cx.update(|window, cx| {
            window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| block_is_in_viewport(view, first)),
            "wrapping to match 1 brings it back into view"
        );
    }

    #[cfg(unix)]
    fn mkfifo(path: &std::path::Path) {
        let made = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .is_ok_and(|status| status.success());
        assert!(made, "mkfifo {}", path.display());
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_markdown_file_is_refused_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        mkfifo(&path);
        assert!(matches!(read_no_follow(&path), ReadOutcome::Other(_)));
    }

    #[test]
    fn table_col_count_caps_pathological_tables() {
        let huge: Vec<Vec<Span>> = vec![Vec::new(); u16::MAX as usize + 2];
        assert_eq!(
            table_col_count(&[], std::slice::from_ref(&huge)),
            MAX_RENDERED_TABLE_COLUMNS
        );
        assert_eq!(table_col_count(&[], &[]), 0);
        let header: Vec<Vec<Span>> = vec![Vec::new(); 3];
        assert_eq!(table_col_count(&header, &[]), 3);
    }

    #[test]
    fn lowercase_map_preserves_source_offsets_for_unicode_search() {
        let corpus = "Cafe İSTANBUL";
        let (lower, map) = lowercase_with_byte_map(corpus);
        let pos = lower.find("i").expect("lowercase dotted I should match i");
        assert_eq!(&corpus[map[pos]..map[pos] + "İ".len()], "İ");
    }

    fn write(path: &Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, contents).expect("write");
    }

    #[test]
    fn loads_existing_file_into_ast() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("doc.md");
        write(&path, b"# Hello\n");
        let (ast, error) = load_from_disk(&path);
        assert!(error.is_none(), "unexpected error: {:?}", error);
        let ast = ast.expect("ast");
        assert!(matches!(ast.first(), Some(MdNode::Heading { .. })));
    }

    #[test]
    fn reload_picks_up_modified_content() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("live.md");
        write(&path, b"# v1\n");
        let (ast_v1, _) = load_from_disk(&path);
        let v1_text = match ast_v1.as_deref().and_then(|nodes| nodes.first()) {
            Some(MdNode::Heading { spans, .. }) => {
                spans.iter().map(|s| s.text.as_str()).collect::<String>()
            }
            _ => panic!("expected heading"),
        };
        assert_eq!(v1_text, "v1");

        write(&path, b"# v2\n");
        let (ast_v2, _) = load_from_disk(&path);
        let v2_text = match ast_v2.as_deref().and_then(|nodes| nodes.first()) {
            Some(MdNode::Heading { spans, .. }) => {
                spans.iter().map(|s| s.text.as_str()).collect::<String>()
            }
            _ => panic!("expected heading"),
        };
        assert_eq!(v2_text, "v2", "reload must reflect new content");
    }

    #[test]
    fn deleted_file_surfaces_file_deleted_message() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("doomed.md");
        write(&path, b"# alive\n");
        fs::remove_file(&path).expect("rm");
        let (ast, error) = load_from_disk(&path);
        assert!(ast.is_none());
        let msg: &str = error.as_ref().expect("error message").as_ref();
        assert_eq!(msg, "File deleted");
    }

    #[test]
    fn oversized_file_shows_size_warning() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("huge.md");
        let bytes = vec![b'a'; MAX_INPUT_BYTES + 1];
        write(&path, &bytes);
        let (ast, error) = load_from_disk(&path);
        assert!(ast.is_none());
        let msg: &str = error.as_ref().expect("error message").as_ref();
        assert!(msg.contains("too large"), "expected size warning: {}", msg);
    }

    #[test]
    fn invalid_utf8_shows_message() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("not_utf8.md");
        write(&path, &[0xFF, 0xFE, 0xFD]);
        let (ast, error) = load_from_disk(&path);
        assert!(ast.is_none());
        let msg: &str = error.as_ref().expect("error message").as_ref();
        assert!(msg.contains("UTF-8"), "expected utf-8 warning: {}", msg);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_replacement_is_rejected() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().expect("tempdir");
        let real_target = tmp.path().join("secret.txt");
        write(&real_target, b"sensitive\n");
        let view_path = tmp.path().join("README.md");
        symlink(&real_target, &view_path).expect("symlink");

        let (ast, error) = load_from_disk(&view_path);
        assert!(ast.is_none(), "must not parse a symlinked target");
        let msg: &str = error.as_ref().expect("error message").as_ref();
        assert!(
            msg.contains("symlink"),
            "expected symlink rejection message, got: {}",
            msg
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_swapped_in_after_check_is_still_rejected() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().expect("tempdir");
        let secret = tmp.path().join("secret.txt");
        write(&secret, b"# TOP SECRET\n");
        let view_path = tmp.path().join("README.md");
        symlink(&secret, &view_path).expect("symlink");

        let (ast, error) = load_from_disk(&view_path);
        assert!(ast.is_none(), "must not read through a symlink");
        let msg: &str = error.as_ref().expect("error message").as_ref();
        assert!(
            msg.contains("symlink"),
            "expected symlink rejection, got: {}",
            msg
        );
    }

    #[test]
    fn event_is_relevant_filters_siblings() {
        use std::ffi::OsString;
        let target = OsString::from("README.md");
        let make = |path: &str| -> notify::Result<notify::Event> {
            Ok(notify::Event {
                kind: notify::EventKind::Modify(notify::event::ModifyKind::Any),
                paths: vec![PathBuf::from(path)],
                attrs: Default::default(),
            })
        };
        assert!(event_is_relevant(&make("/x/README.md"), &target));
        assert!(!event_is_relevant(&make("/x/other.md"), &target));
        assert!(!event_is_relevant(
            &Err(notify::Error::generic("boom")),
            &target
        ));
    }

    #[test]
    fn harvest_text_concatenates_paragraph_spans_with_inline_styles() {
        let nodes = parse_with_limit("this is **bold** text\n").expect("parse");
        let corpus = harvest_text(&nodes);
        assert!(
            corpus.contains("this is bold text"),
            "corpus missing space-joined text: {:?}",
            corpus
        );
    }

    #[test]
    fn harvest_text_includes_code_block_content() {
        let nodes = parse_with_limit("```rust\nfn main() {}\n```\n").expect("parse");
        let corpus = harvest_text(&nodes);
        assert!(corpus.contains("fn main() {}"));
    }

    #[test]
    fn harvest_text_walks_nested_lists() {
        let src = "- top1\n  - nested-a\n- top2\n";
        let nodes = parse_with_limit(src).expect("parse");
        let corpus = harvest_text(&nodes);
        for needle in &["top1", "nested-a", "top2"] {
            assert!(
                corpus.contains(needle),
                "missing {} in {:?}",
                needle,
                corpus
            );
        }
    }

    #[test]
    fn block_starts_index_the_same_corpus_the_search_reads() {
        let nodes = parse_with_limit("# Title\n\nfirst para\n\n- a\n- b\n\n```\ncode\n```\n")
            .expect("parse");
        let (corpus, starts) = harvest_text_with_block_starts(&nodes);
        assert_eq!(corpus, harvest_text(&nodes));
        assert_eq!(starts.len(), nodes.len());
        assert_eq!(starts[0], 0);
        assert_eq!(&corpus[starts[1]..starts[2]], "first para\n");
        assert!(corpus[starts[3]..].starts_with("code"));
    }

    #[test]
    fn reveal_top_moves_only_when_the_match_leaves_the_viewport() {
        assert_eq!(reveal_top(100.0, 120.0, 400.0, 0.0, 2_000.0), 0.0);
        assert_eq!(
            reveal_top(900.0, 920.0, 400.0, 0.0, 2_000.0),
            920.0 + MATCH_REVEAL_MARGIN_PX - 400.0
        );
        assert_eq!(
            reveal_top(100.0, 120.0, 400.0, 600.0, 2_000.0),
            100.0 - MATCH_REVEAL_MARGIN_PX
        );
        assert_eq!(reveal_top(10.0, 30.0, 400.0, 600.0, 2_000.0), 0.0);
        assert_eq!(reveal_top(2_390.0, 2_400.0, 400.0, 0.0, 2_000.0), 2_000.0);
        assert_eq!(reveal_top(900.0, 920.0, 0.0, 50.0, 2_000.0), 50.0);
    }

    #[test]
    fn truncate_for_clipboard_short_input_unchanged() {
        let small = "small";
        assert_eq!(truncate_for_clipboard(small), "small");
    }

    #[test]
    fn truncate_for_clipboard_caps_large_payload() {
        let huge: String = std::iter::repeat_n('a', COPY_MAX_BYTES + 100).collect();
        let bounded = truncate_for_clipboard(&huge);
        assert!(bounded.len() <= COPY_MAX_BYTES + "\n…[truncated]".len());
        assert!(bounded.ends_with("[truncated]"));
    }

    #[test]
    fn truncate_for_clipboard_respects_utf8_boundaries() {
        let mut s = String::with_capacity(COPY_MAX_BYTES + 8);
        while s.len() < COPY_MAX_BYTES - 2 {
            s.push('a');
        }
        s.push('日');
        while s.len() < COPY_MAX_BYTES + 32 {
            s.push('a');
        }
        let _ = truncate_for_clipboard(&s);
    }

    #[gpui::test]
    fn a_markdown_paragraph_breaks_paths_branches_and_urls_after_their_separators(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut cx = cx.add_empty_window();
        let cx = &mut cx;
        let palette = MarkdownPalette::from_active();
        crate::text_wrap_probe::assert_wrap_cases(
            cx,
            BODY_TEXT_SIZE,
            px(0.),
            |text| {
                let spans = [Span {
                    text: text.to_string(),
                    style: Default::default(),
                    link_url: None,
                }];
                build_styled_text(&spans, palette, palette.body, FontWeight::NORMAL)
                    .expect("a non-empty paragraph")
            },
            |text| {
                div()
                    .text_size(BODY_TEXT_SIZE)
                    .child(paragraph_row().child(text))
                    .into_any_element()
            },
        );
    }

    fn loaded_long_markdown(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::Entity<MarkdownView>,
        gpui::VisualTestContext,
        tempfile::TempDir,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("long.md");
        let source: String = (1..=300)
            .map(|n| format!("Paragraph {n} of a long document.\n\n"))
            .collect();
        fs::write(&path, source).expect("markdown file");
        let (view, mut cx) = cx.add_window_view(|_window, cx| MarkdownView::open(path, cx));
        cx.simulate_resize(gpui::size(px(600.), px(400.)));
        let deadline = Instant::now() + Duration::from_secs(10);
        while view.read_with(&cx, |view, _| view.ast.is_none()) {
            assert!(Instant::now() < deadline, "the markdown never loaded");
            cx.run_until_parked_with_frame();
            std::thread::sleep(Duration::from_millis(10));
        }
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
        });
        view.read_with(&cx, |view, _| {
            view.smooth
                .clone()
                .on_platform(paneflow_scroll::Platform::LinuxX11);
            view.smooth.force_reduce_motion(false);
        });
        (view, cx, dir)
    }

    fn three_body_lines(cx: &mut gpui::VisualTestContext) -> f32 {
        cx.update(|window, _| {
            let body = gpui::TextStyle {
                font_size: BODY_TEXT_SIZE.into(),
                ..Default::default()
            };
            let lines = 3. * f32::from(body.line_height_in_pixels(window.rem_size()));
            let scale = window.scale_factor();
            (lines * scale).round() / scale
        })
    }

    fn markdown_offset(view: &gpui::Entity<MarkdownView>, cx: &mut gpui::VisualTestContext) -> f32 {
        view.read_with(cx, |view, _| -f32::from(view.scroll_handle.offset().y))
    }

    fn wheel_over_markdown(cx: &mut gpui::VisualTestContext, lines: f32) {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(300.), px(200.)),
            delta: gpui::ScrollDelta::Lines(gpui::point(0., lines)),
            ..Default::default()
        });
    }

    #[gpui::test]
    fn a_notch_glides_the_markdown_view_and_rests_on_a_device_pixel(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _dir) = loaded_long_markdown(cx);
        let cx = &mut cx;
        let notch = three_body_lines(cx);
        assert!(notch > 60., "a notch moves three body lines: {notch}");
        wheel_over_markdown(cx, -3.);
        let first = markdown_offset(&view, cx);
        assert!(first < notch, "a notch glides instead of jumping: {first}");
        assert!(view.read_with(cx, |view, _| view.smooth.is_moving()));
        cx.update(|window, cx| {
            let view = view.read(cx);
            view.smooth.advance_at(
                &view.scroll_handle,
                std::time::Instant::now() + Duration::from_secs(5),
                window.scale_factor(),
            );
        });
        let rest = markdown_offset(&view, cx);
        assert_eq!(rest, notch);
    }

    #[gpui::test]
    fn a_reload_during_a_glide_jumps_instead_of_gliding(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _dir) = loaded_long_markdown(cx);
        let cx = &mut cx;
        wheel_over_markdown(cx, -30.);
        cx.update(|window, cx| {
            let view = view.read(cx);
            view.smooth.advance_at(
                &view.scroll_handle,
                std::time::Instant::now() + Duration::from_millis(16),
                window.scale_factor(),
            );
        });
        assert!(view.read_with(cx, |view, _| view.smooth.is_moving()));
        let before = markdown_offset(&view, cx);
        view.update(cx, |view, cx| {
            let ast = view.ast.clone();
            view.apply_loaded(ast, None);
            cx.notify();
        });
        assert!(!view.read_with(cx, |view, _| view.smooth.is_moving()));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
        });
        cx.update(|window, cx| {
            let view = view.read(cx);
            view.smooth.advance_at(
                &view.scroll_handle,
                std::time::Instant::now() + Duration::from_secs(5),
                window.scale_factor(),
            );
        });
        assert_eq!(markdown_offset(&view, cx), before);
    }

    #[gpui::test]
    fn reduce_motion_makes_the_markdown_view_jump(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _dir) = loaded_long_markdown(cx);
        let cx = &mut cx;
        view.read_with(cx, |view, _| view.smooth.force_reduce_motion(true));
        let notch = three_body_lines(cx);
        wheel_over_markdown(cx, -3.);
        assert_eq!(markdown_offset(&view, cx), notch);
        assert!(!view.read_with(cx, |view, _| view.smooth.is_moving()));
    }
}
