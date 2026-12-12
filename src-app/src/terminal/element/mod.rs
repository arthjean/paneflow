use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::{
    App, Bounds, ContentMask, DispatchPhase, Element, ElementId, Font, FontStyle, FontWeight,
    GlobalElementId, Hitbox, HitboxBehavior, HitboxId, Hsla, InspectorElementId, LayoutId,
    MouseButton, MouseMoveEvent, Pixels, Point, SharedString, Style, Window, px, relative,
};

use crate::terminal::TerminalSessionBackend;
use crate::terminal::types::{
    Cell, CellFlags, Color, Content, CursorShape, NamedColor, OverscanRow, Point as GridPoint,
    RenderableCursor, SearchHighlight, SelectionRange, TerminalWindowSize, terminal_metric_to_u16,
};

pub(super) mod color;
mod face_tables;
mod font;
mod geometry;
mod hyperlink;
mod oklab;
mod paint;
#[cfg(debug_assertions)]
pub(super) mod pixel_probe;
mod sprites;

use crate::theme::ThemePalette;
use color::{HarmonyTargets, convert_color, is_same_visible_color, rgb_to_hsla};
pub use font::{
    CellMetrics, MAX_FONT_SIZE, MIN_FONT_SIZE, global_font_size, resolve_font_family,
    resolve_frame_metrics, sanitize_font_override,
};
pub(crate) use font::{
    DEFAULT_CELL_WIDTH, DEFAULT_FONT_SIZE, DEFAULT_LINE_HEIGHT, apply_font_config,
    normalize_font_weight_key,
};
#[cfg(test)]
pub(crate) use font::{base_font, embedded_mono_cell_metrics};
use geometry::CellGeometry;
pub use hyperlink::{
    detect_code_paths_on_line_mapped, detect_file_paths_on_line_mapped, detect_urls_on_line_mapped,
    is_url_scheme_openable, loose_code_paths, loose_code_zone, match_loose_path,
};
use sprites::{Sprite, is_private_use, sprite_for};

use crate::terminal::scroll_motion::ScrollTarget;
use crate::terminal::scrollbar_reveal::ScrollbarPresence;
pub(crate) use color::apca_contrast;
pub(crate) use color::ensure_minimum_contrast;
pub(crate) use oklab::mix_in_oklab;
pub(crate) use paint::scrollbar::{ScrollbarMetrics, ScrollbarPage};
#[cfg(test)]
pub(crate) use paint::{PaintStep, take_paint_steps};

pub(crate) const SELECTION_MIN_APCA_CONTRAST: f32 = 45.0;

fn is_decorative_character(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2500..=0x257F
        | 0x2580..=0x259F
        | 0x25A0..=0x25FF
        | 0x2800..=0x28FF
        | 0xE0B0..=0xE0D7
        | 0x1CC00..=0x1CEBF
        | 0x1FB00..=0x1FBFF
    )
}

fn is_correctable_source(color: Color) -> bool {
    matches!(color, Color::Spec(_) | Color::Indexed(16..=255))
}

fn is_cell_in_selection(point: GridPoint, sel: &SelectionRange, display_offset: usize) -> bool {
    let start_line = sel.start.line.0 + display_offset as i32;
    let end_line = sel.end.line.0 + display_offset as i32;
    let start_col = sel.start.column.0;
    let end_col = sel.end.column.0;

    let cell_line = point.line.0;
    let cell_col = point.column.0;

    if sel.is_block {
        let (l_min, l_max) = if start_line <= end_line {
            (start_line, end_line)
        } else {
            (end_line, start_line)
        };
        let (c_min, c_max) = if start_col <= end_col {
            (start_col, end_col)
        } else {
            (end_col, start_col)
        };
        return cell_line >= l_min && cell_line <= l_max && cell_col >= c_min && cell_col <= c_max;
    }

    let ((s_line, s_col), (e_line, e_col)) =
        if start_line < end_line || (start_line == end_line && start_col <= end_col) {
            ((start_line, start_col), (end_line, end_col))
        } else {
            ((end_line, end_col), (start_line, start_col))
        };
    if cell_line < s_line || cell_line > e_line {
        false
    } else if s_line == e_line {
        cell_col >= s_col && cell_col <= e_col
    } else if cell_line == s_line {
        cell_col >= s_col
    } else if cell_line == e_line {
        cell_col <= e_col
    } else {
        true
    }
}

fn merge_background_regions(mut rects: Vec<LayoutRect>) -> Vec<LayoutRect> {
    if rects.len() <= 1 {
        return rects;
    }
    rects.sort_unstable_by(|a, b| {
        a.col
            .cmp(&b.col)
            .then(a.num_cols.cmp(&b.num_cols))
            .then(a.color.h.total_cmp(&b.color.h))
            .then(a.color.s.total_cmp(&b.color.s))
            .then(a.color.l.total_cmp(&b.color.l))
            .then(a.color.a.total_cmp(&b.color.a))
            .then(a.line.cmp(&b.line))
    });

    let mut merged: Vec<LayoutRect> = Vec::with_capacity(rects.len());
    let mut iter = rects.into_iter();
    let mut current = iter.next().expect(
        "merge_background_regions: rects.len() >= 2 guaranteed by the len() <= 1 early return",
    );

    for next in iter {
        if next.col == current.col
            && next.num_cols == current.num_cols
            && next.color == current.color
            && next.line == current.line + current.num_lines as i32
        {
            current.num_lines += next.num_lines;
        } else {
            merged.push(current);
            current = next;
        }
    }
    merged.push(current);
    merged
}

fn codex_panel_background_for_terminal(theme: &crate::theme::TerminalTheme) -> Hsla {
    if theme.background.l > 0.5 {
        crate::theme::ui_colors_with(theme).subtle
    } else {
        Hsla::from(gpui::rgb(0x383838))
    }
}

fn terminal_panel_background(
    raw_bg: Color,
    resolved_bg: Hsla,
    theme: &crate::theme::TerminalTheme,
) -> Hsla {
    let is_codex_surface_gray = match raw_bg {
        Color::Named(NamedColor::BrightBlack) | Color::Indexed(8 | 236 | 237) => true,
        Color::Spec(rgb) => rgb.r == rgb.g && rgb.g == rgb.b && (40..=56).contains(&rgb.r),
        _ => false,
    };

    if is_codex_surface_gray {
        codex_panel_background_for_terminal(theme)
    } else {
        resolved_bg
    }
}

#[derive(Clone, Copy)]
pub(super) struct RenderColors<'a> {
    pub theme: &'a crate::theme::TerminalTheme,
    pub palette: &'a ThemePalette,
}

fn resolved_cell_background(
    cell_fg: Color,
    cell_bg: Color,
    flags: CellFlags,
    colors: RenderColors<'_>,
) -> Hsla {
    let raw_bg = if flags.contains(CellFlags::INVERSE) {
        cell_fg
    } else {
        cell_bg
    };

    if matches!(raw_bg, Color::Named(NamedColor::Background)) {
        gpui::transparent_black()
    } else {
        terminal_panel_background(
            raw_bg,
            convert_color(raw_bg, colors.theme, colors.palette),
            colors.theme,
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct CellDimensions {
    pub cell_width: Pixels,
    pub line_height: Pixels,
}

#[derive(Clone)]
pub struct TerminalFrameMetrics {
    pub dimensions: CellDimensions,
    pub base_font: Font,
    pub font_size: Pixels,
    pub metrics: CellMetrics,
}

struct BatchedTextRun {
    text: SharedString,
    font: Font,
    color: Hsla,
    col_start: usize,
    cells: Box<[RunCell]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RunCell {
    pub byte: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnderlineKind {
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DecorationKind {
    Underline(UnderlineKind),
    Strikethrough,
}

pub(super) struct Decoration {
    col_start: usize,
    num_cols: usize,
    kind: DecorationKind,
    color: Hsla,
}

pub(super) struct SymbolGlyph {
    col: usize,
    span: usize,
    color: Hsla,
    ch: char,
    font: Font,
}

#[derive(Clone, Copy)]
struct LayoutRect {
    line: i32,
    num_lines: usize,
    col: usize,
    num_cols: usize,
    color: Hsla,
}

struct BlockQuad {
    col: usize,
    num_cols: usize,
    color: Hsla,
    coverage: (f32, f32, f32, f32),
}

struct SpriteGlyph {
    col: usize,
    num_cols: usize,
    color: Hsla,
    sprite: Sprite,
}

fn block_char_coverages(c: char) -> Option<&'static [(f32, f32, f32, f32)]> {
    match c {
        '▀' => Some(&[(0.0, 0.0, 1.0, 0.5)]),
        '▁' => Some(&[(0.0, 7.0 / 8.0, 1.0, 1.0 / 8.0)]),
        '▂' => Some(&[(0.0, 6.0 / 8.0, 1.0, 2.0 / 8.0)]),
        '▃' => Some(&[(0.0, 5.0 / 8.0, 1.0, 3.0 / 8.0)]),
        '▄' => Some(&[(0.0, 0.5, 1.0, 0.5)]),
        '▅' => Some(&[(0.0, 3.0 / 8.0, 1.0, 5.0 / 8.0)]),
        '▆' => Some(&[(0.0, 2.0 / 8.0, 1.0, 6.0 / 8.0)]),
        '▇' => Some(&[(0.0, 1.0 / 8.0, 1.0, 7.0 / 8.0)]),
        '█' => Some(&[(0.0, 0.0, 1.0, 1.0)]),
        '▉' => Some(&[(0.0, 0.0, 7.0 / 8.0, 1.0)]),
        '▊' => Some(&[(0.0, 0.0, 6.0 / 8.0, 1.0)]),
        '▋' => Some(&[(0.0, 0.0, 5.0 / 8.0, 1.0)]),
        '▌' => Some(&[(0.0, 0.0, 0.5, 1.0)]),
        '▍' => Some(&[(0.0, 0.0, 3.0 / 8.0, 1.0)]),
        '▎' => Some(&[(0.0, 0.0, 2.0 / 8.0, 1.0)]),
        '▏' => Some(&[(0.0, 0.0, 1.0 / 8.0, 1.0)]),
        '▐' => Some(&[(0.5, 0.0, 0.5, 1.0)]),
        '▕' => Some(&[(7.0 / 8.0, 0.0, 1.0 / 8.0, 1.0)]),

        '▔' => Some(&[(0.0, 0.0, 1.0, 1.0 / 8.0)]),

        '▖' => Some(&[(0.0, 0.5, 0.5, 0.5)]),
        '▗' => Some(&[(0.5, 0.5, 0.5, 0.5)]),
        '▘' => Some(&[(0.0, 0.0, 0.5, 0.5)]),
        '▝' => Some(&[(0.5, 0.0, 0.5, 0.5)]),

        '▙' => Some(&[(0.0, 0.0, 0.5, 0.5), (0.0, 0.5, 1.0, 0.5)]),
        '▚' => Some(&[(0.0, 0.0, 0.5, 0.5), (0.5, 0.5, 0.5, 0.5)]),
        '▛' => Some(&[(0.0, 0.0, 1.0, 0.5), (0.0, 0.5, 0.5, 0.5)]),
        '▜' => Some(&[(0.0, 0.0, 1.0, 0.5), (0.5, 0.5, 0.5, 0.5)]),
        '▞' => Some(&[(0.5, 0.0, 0.5, 0.5), (0.0, 0.5, 0.5, 0.5)]),
        '▟' => Some(&[(0.5, 0.0, 0.5, 0.5), (0.0, 0.5, 1.0, 0.5)]),
        _ => None,
    }
}

pub(crate) struct CursorInfo {
    line: i32,
    col: usize,
    shape: CursorShape,
    color: Hsla,
    text_color: Hsla,
    wide: bool,
    text: Option<char>,
    bold: bool,
    italic: bool,
}

pub(crate) const CURSOR_GLYPH_MIN_APCA_CONTRAST: f32 = 45.0;

fn cursor_glyph_color(
    cell_bg: Hsla,
    cursor_color: Hsla,
    theme: &crate::theme::TerminalTheme,
) -> Hsla {
    let glyph = if cell_bg.a > 0.01 {
        cell_bg
    } else {
        theme.ansi_background
    };
    ensure_minimum_contrast(glyph, cursor_color, CURSOR_GLYPH_MIN_APCA_CONTRAST, None)
}

fn cursor_from_content(
    cursor: RenderableCursor,
    focused: bool,
    cursor_color: Hsla,
    default_cursor_shape: CursorShape,
    colors: RenderColors<'_>,
) -> Option<CursorInfo> {
    if matches!(cursor.shape, CursorShape::Hidden) || !focused {
        return None;
    }

    let shape = match (default_cursor_shape, cursor.shape) {
        (CursorShape::Vintage, CursorShape::Block) => CursorShape::Vintage,
        (CursorShape::DoubleUnderline, CursorShape::Underline) => CursorShape::DoubleUnderline,
        _ => cursor.shape,
    };

    let text = if matches!(shape, CursorShape::Block) && cursor.text != ' ' && cursor.text != '\0' {
        Some(cursor.text)
    } else {
        None
    };

    let cell_bg = resolved_cell_background(cursor.fg, cursor.bg, cursor.flags, colors);
    Some(CursorInfo {
        line: cursor.point.line.0,
        col: cursor.point.column.0,
        shape,
        color: cursor_color,
        text_color: cursor_glyph_color(cell_bg, cursor_color, colors.theme),
        wide: cursor.wide,
        text,
        bold: cursor.bold,
        italic: cursor.italic,
    })
}

pub(crate) struct LayoutInputs<'a> {
    pub cells: Arc<[Cell]>,
    pub cursor: Option<CursorInfo>,
    pub selection_range: Option<SelectionRange>,
    pub search_highlights: &'a [SearchHighlight],
    pub display_offset: usize,
    pub history_size: usize,
    pub desired_cols: usize,
    pub desired_rows: usize,
    pub first_visible_row: i32,
    pub last_visible_row: i32,
    pub dims: CellDimensions,
    pub base_font: Font,
    pub theme: &'a crate::theme::TerminalTheme,
    pub palette: &'a ThemePalette,
    pub exited: Option<i32>,
    pub exit_signal: Option<String>,
    pub integrated_glyphs_enabled: bool,
    pub color_emoji_enabled: bool,
    pub minimum_contrast: f32,
}

struct RowLayout {
    batched_runs: Vec<BatchedTextRun>,
    decorations: Vec<Decoration>,
    symbols: Vec<SymbolGlyph>,
    rects: Vec<LayoutRect>,
    block_quads: Vec<BlockQuad>,
    sprites: Vec<SpriteGlyph>,
}

#[derive(Clone, PartialEq)]
struct RowLayoutKey {
    theme_generation: u64,
    dimensions: CellDimensions,
    base_font: Font,
    selection_range: Option<SelectionRange>,
    search_highlights: Vec<SearchHighlight>,
    display_offset: usize,
    desired_cols: usize,
    desired_rows: usize,
    first_visible_row: i32,
    last_visible_row: i32,
    integrated_glyphs_enabled: bool,
    minimum_contrast: f32,
}

#[derive(Default)]
pub(crate) struct RowLayoutCache {
    key: Option<RowLayoutKey>,
    rows: Vec<Option<(u64, Arc<RowLayout>)>>,
    scratch: Vec<Option<(u64, Arc<RowLayout>)>>,
}

pub(super) struct Placed<'a, T> {
    pub(super) line: i32,
    item: &'a T,
}

impl<T> std::ops::Deref for Placed<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.item
    }
}

pub struct LayoutState {
    rows: Vec<Arc<RowLayout>>,
    first_row: i32,
    rects: Vec<LayoutRect>,
    selection_rects: Vec<LayoutRect>,
    search_rects: Vec<LayoutRect>,
    cursor: Option<CursorInfo>,
    #[cfg(test)]
    dimensions: CellDimensions,
    background_color: Hsla,
    scrollbar_thumb: Hsla,
    scrollbar_track: Hsla,
    exited: Option<i32>,
    exit_signal: Option<String>,
    display_offset: usize,
    history_size: usize,
    desired_cols: usize,
    desired_rows: usize,
    link_text_color: Hsla,
    ime_text_color: Hsla,
    ime_background: Hsla,
    ime_cursor_bounds: Option<Bounds<Pixels>>,
    color_emoji_enabled: bool,
    overscan_above: Vec<LayoutState>,
    overscan_below: Vec<LayoutState>,
}

impl LayoutState {
    fn placed<'a, T: 'a>(
        &'a self,
        items: fn(&'a RowLayout) -> &'a [T],
    ) -> impl Iterator<Item = Placed<'a, T>> {
        self.rows
            .iter()
            .zip(self.first_row..)
            .flat_map(move |(row, line)| items(row).iter().map(move |item| Placed { line, item }))
    }

    fn batched_runs(&self) -> impl Iterator<Item = Placed<'_, BatchedTextRun>> {
        self.placed(|row| &row.batched_runs)
    }

    fn decorations(&self) -> impl Iterator<Item = Placed<'_, Decoration>> {
        self.placed(|row| &row.decorations)
    }

    fn symbols(&self) -> impl Iterator<Item = Placed<'_, SymbolGlyph>> {
        self.placed(|row| &row.symbols)
    }

    fn block_quads(&self) -> impl Iterator<Item = Placed<'_, BlockQuad>> {
        self.placed(|row| &row.block_quads)
    }

    fn sprites(&self) -> impl Iterator<Item = Placed<'_, SpriteGlyph>> {
        self.placed(|row| &row.sprites)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct CellStyle {
    bold: bool,
    italic: bool,
    fg: Hsla,
    bg: Hsla,
}

#[derive(Clone, PartialEq)]
pub(crate) struct LayoutCacheKey {
    content_generation: u64,
    theme_generation: u64,
    bounds: Bounds<Pixels>,
    first_visible_row: i32,
    last_visible_row: i32,
    dimensions: CellDimensions,
    base_font: Font,
    focused: bool,
    search_highlights: Vec<SearchHighlight>,
    exited: Option<i32>,
    exit_signal: Option<String>,
    default_cursor_shape: CursorShape,
    cursor_color_override: Option<Hsla>,
    integrated_glyphs_enabled: bool,
    color_emoji_enabled: bool,
    minimum_contrast: f32,
    lays_out_the_overscan_rows: bool,
}

#[derive(Default)]
pub(crate) struct TerminalRenderCache {
    layout: Option<(LayoutCacheKey, Arc<LayoutState>)>,
    match_ticks: paint::scrollbar::MatchTickCache,
    rows: RowLayoutCache,
}

#[cfg(test)]
impl LayoutCacheKey {
    pub(crate) fn for_bench(
        content_generation: u64,
        dimensions: CellDimensions,
        base_font: Font,
        lays_out_the_overscan_rows: bool,
    ) -> Self {
        Self {
            content_generation,
            theme_generation: 0,
            bounds: Bounds::default(),
            first_visible_row: 0,
            last_visible_row: i32::MAX,
            dimensions,
            base_font,
            focused: false,
            search_highlights: Vec::new(),
            exited: None,
            exit_signal: None,
            default_cursor_shape: CursorShape::Block,
            cursor_color_override: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: 0.0,
            lays_out_the_overscan_rows,
        }
    }
}

#[cfg(test)]
impl LayoutState {
    pub(crate) fn with_overscan(
        mut self,
        above: Vec<LayoutState>,
        below: Vec<LayoutState>,
    ) -> Self {
        self.overscan_above = above;
        self.overscan_below = below;
        self
    }
}

#[cfg(test)]
pub(crate) static ROW_LAYOUTS_BUILT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

impl TerminalRenderCache {
    pub(crate) fn current_layout(&self, key: &LayoutCacheKey) -> Option<Arc<LayoutState>> {
        self.layout
            .as_ref()
            .filter(|(cached, _)| cached == key)
            .map(|(_, layout)| layout.clone())
    }

    pub(crate) fn rebuild_layout(
        &mut self,
        key: LayoutCacheKey,
        build: impl FnOnce(&mut RowLayoutCache) -> LayoutState,
    ) -> Arc<LayoutState> {
        self.layout = None;
        let layout = Arc::new(build(&mut self.rows));
        self.layout = Some((key, layout.clone()));
        layout
    }

    #[cfg(test)]
    pub(crate) fn cached_overscan_rows(&self) -> Option<(usize, usize)> {
        self.layout
            .as_ref()
            .map(|(_, layout)| (layout.overscan_above.len(), layout.overscan_below.len()))
    }
}

fn contiguous_overscan_rows(
    rows: &[OverscanRow],
    first_viewport_y: i32,
    step: i32,
) -> Vec<&OverscanRow> {
    let mut picked = Vec::new();
    let mut wanted = first_viewport_y;
    while let Some(row) = rows.iter().find(|row| row.viewport_y == wanted) {
        picked.push(row);
        wanted += step;
    }
    picked
}

pub(crate) fn overscan_rows_to_lay_out(
    rows: &[OverscanRow],
    viewport_rows: usize,
    scrolling: bool,
) -> (Vec<&OverscanRow>, Vec<&OverscanRow>) {
    if !scrolling {
        return (Vec::new(), Vec::new());
    }
    let below_first = i32::try_from(viewport_rows).unwrap_or(i32::MAX);
    (
        contiguous_overscan_rows(rows, -1, -1),
        contiguous_overscan_rows(rows, below_first, 1),
    )
}

pub(crate) type SharedLayoutCache = Arc<Mutex<TerminalRenderCache>>;

pub(crate) type PointerHitbox = Rc<std::cell::Cell<Option<HitboxId>>>;

pub struct TerminalElement {
    backend: TerminalSessionBackend,
    cursor_visible: bool,
    focused: bool,
    exited: Option<i32>,
    exit_signal: Option<String>,
    element_origin: Arc<Mutex<Point<Pixels>>>,
    search_highlights: Vec<SearchHighlight>,
    hovered_link_range: Option<(i32, usize, usize)>,
    ime_marked_text: String,
    focus_handle: gpui::FocusHandle,
    terminal_view: gpui::Entity<crate::terminal::TerminalView>,
    default_cursor_shape: CursorShape,
    cursor_color_override: Option<Hsla>,
    needs_initial_clear: Arc<std::sync::atomic::AtomicBool>,
    terminal_window_size: Arc<Mutex<Option<TerminalWindowSize>>>,
    scrollbar_metrics: Arc<Mutex<Option<ScrollbarMetrics>>>,
    scrollbar_presence: ScrollbarPresence,
    search_rail_lines: Arc<[usize]>,
    integrated_glyphs_enabled: bool,
    color_emoji_enabled: bool,
    minimum_contrast: f32,
    frame_metrics: TerminalFrameMetrics,
    alt_screen: bool,
    #[cfg(debug_assertions)]
    last_keystroke_at: Option<std::time::Instant>,
    layout_cache: SharedLayoutCache,
    scroll_target: Option<ScrollTarget>,
    copy_flash: Option<f32>,
    pointer_hitbox: PointerHitbox,
}

impl TerminalElement {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        backend: TerminalSessionBackend,
        cursor_visible: bool,
        focused: bool,
        exited: Option<i32>,
        exit_signal: Option<String>,
        element_origin: Arc<Mutex<Point<Pixels>>>,
        search_highlights: Vec<SearchHighlight>,
        hovered_link_range: Option<(i32, usize, usize)>,
        ime_marked_text: String,
        focus_handle: gpui::FocusHandle,
        terminal_view: gpui::Entity<crate::terminal::TerminalView>,
        needs_initial_clear: Arc<std::sync::atomic::AtomicBool>,
        terminal_window_size: Arc<Mutex<Option<TerminalWindowSize>>>,
        scrollbar_metrics: Arc<Mutex<Option<ScrollbarMetrics>>>,
        scrollbar_presence: ScrollbarPresence,
        search_rail_lines: Arc<[usize]>,
        default_cursor_shape: CursorShape,
        cursor_color_override: Option<Hsla>,
        integrated_glyphs_enabled: bool,
        color_emoji_enabled: bool,
        minimum_contrast: f32,
        frame_metrics: TerminalFrameMetrics,
        alt_screen: bool,
        layout_cache: SharedLayoutCache,
        scroll_target: Option<ScrollTarget>,
        #[cfg(debug_assertions)] last_keystroke_at: Option<std::time::Instant>,
    ) -> Self {
        Self {
            backend,
            cursor_visible,
            focused,
            exited,
            exit_signal,
            element_origin,
            search_highlights,
            hovered_link_range,
            ime_marked_text,
            focus_handle,
            terminal_view,
            default_cursor_shape,
            needs_initial_clear,
            terminal_window_size,
            scrollbar_metrics,
            scrollbar_presence,
            search_rail_lines,
            cursor_color_override,
            integrated_glyphs_enabled,
            color_emoji_enabled,
            minimum_contrast,
            frame_metrics,
            alt_screen,
            layout_cache,
            scroll_target,
            copy_flash: None,
            pointer_hitbox: PointerHitbox::default(),
            #[cfg(debug_assertions)]
            last_keystroke_at,
        }
    }

    pub fn with_copy_flash(mut self, progress: Option<f32>) -> Self {
        self.copy_flash = progress;
        self
    }

    pub fn with_pointer_hitbox(mut self, pointer_hitbox: PointerHitbox) -> Self {
        self.pointer_hitbox = pointer_hitbox;
        self
    }

    fn build_layout(
        &self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut App,
    ) -> Arc<LayoutState> {
        let dims = self.frame_metrics.dimensions;
        let theme_generation = crate::theme::theme_generation();
        let theme = crate::theme::active_theme();

        let inset_x = px(crate::app::constants::PANE_CONTENT_INSET_X);
        let inset_y = px(crate::app::constants::PANE_CONTENT_INSET_Y);
        let available_width = (bounds.size.width - inset_x * 2.).max(px(0.0));
        let available_height = (bounds.size.height - inset_y * 2.).max(px(0.0));
        let desired_cols = (available_width / dims.cell_width)
            .next_up()
            .floor()
            .max(1.0) as usize;
        let desired_rows = (available_height / dims.line_height)
            .next_up()
            .floor()
            .max(1.0) as usize;

        let content_mask = window.content_mask();
        let visible_top = content_mask.bounds.origin.y;
        let visible_bottom = visible_top + content_mask.bounds.size.height;
        let grid_top = bounds.origin.y + inset_y;
        let first_visible_row = ((visible_top - grid_top) / dims.line_height)
            .floor()
            .max(0.0) as i32;
        let last_visible_row = ((visible_bottom - grid_top) / dims.line_height)
            .ceil()
            .max(0.0) as i32;

        let cursor_color = self.cursor_color_override.unwrap_or(theme.cursor);
        let window_size = TerminalWindowSize::new(
            desired_cols,
            desired_rows,
            terminal_metric_to_u16(dims.cell_width.as_f32()),
            terminal_metric_to_u16(dims.line_height.as_f32()),
        );

        let clear_on_resize = self
            .needs_initial_clear
            .load(std::sync::atomic::Ordering::Relaxed);
        let (content, initial_clear_consumed): (Content, bool) = self.backend.render_content(
            window_size,
            first_visible_row,
            last_visible_row,
            clear_on_resize,
        );
        if initial_clear_consumed {
            self.needs_initial_clear
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
        let notify_resize = {
            let mut last = self
                .terminal_window_size
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *last == Some(window_size) {
                false
            } else {
                *last = Some(window_size);
                true
            }
        };
        if notify_resize {
            self.backend.notify_window_size(window_size);
        }

        let render_cols = content.cols.max(1);
        let render_rows = content.rows.max(1);
        let display_offset = content.display_offset;
        let history_size = content.history_size;
        let selection_range = content.selection;

        let palette = crate::theme::active_palette();
        let cursor_snapshot = cursor_from_content(
            content.cursor,
            self.focused,
            cursor_color,
            self.default_cursor_shape,
            RenderColors {
                theme: &theme,
                palette: &palette,
            },
        );

        let key = LayoutCacheKey {
            content_generation: content.generation,
            theme_generation,
            bounds,
            first_visible_row,
            last_visible_row,
            dimensions: dims,
            base_font: self.frame_metrics.base_font.clone(),
            focused: self.focused,
            search_highlights: self.search_highlights.clone(),
            exited: self.exited,
            exit_signal: self.exit_signal.clone(),
            default_cursor_shape: self.default_cursor_shape,
            cursor_color_override: self.cursor_color_override,
            integrated_glyphs_enabled: self.integrated_glyphs_enabled,
            color_emoji_enabled: self.color_emoji_enabled,
            minimum_contrast: self.minimum_contrast,
            lays_out_the_overscan_rows: self.scroll_target.is_some(),
        };
        if let Some(current) = self
            .layout_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current_layout(&key)
        {
            return current;
        }

        let cells = content.cells;
        let (rows_above, rows_below) = overscan_rows_to_lay_out(
            &content.overscan_rows,
            render_rows,
            self.scroll_target.is_some(),
        );
        let lay_out_row = |row: &OverscanRow| {
            overscan_row_layout(
                &row.cells,
                render_cols,
                dims,
                self.frame_metrics.base_font.clone(),
                &theme,
                &palette,
                (
                    self.integrated_glyphs_enabled,
                    self.color_emoji_enabled,
                    self.minimum_contrast,
                ),
                key.theme_generation,
            )
        };
        let overscan_above: Vec<LayoutState> = rows_above.into_iter().map(&lay_out_row).collect();
        let overscan_below: Vec<LayoutState> = rows_below.into_iter().map(&lay_out_row).collect();

        let mut cache = self
            .layout_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let theme_generation = key.theme_generation;
        cache.rebuild_layout(key, |rows| {
            let mut layout = layout_from_snapshot_cached(
                LayoutInputs {
                    cells,
                    cursor: cursor_snapshot,
                    selection_range,
                    search_highlights: &self.search_highlights,
                    display_offset,
                    history_size,
                    desired_cols: render_cols,
                    desired_rows: render_rows,
                    first_visible_row,
                    last_visible_row,
                    dims,
                    base_font: self.frame_metrics.base_font.clone(),
                    theme: &theme,
                    palette: &palette,
                    exited: self.exited,
                    exit_signal: self.exit_signal.clone(),
                    integrated_glyphs_enabled: self.integrated_glyphs_enabled,
                    color_emoji_enabled: self.color_emoji_enabled,
                    minimum_contrast: self.minimum_contrast,
                },
                &content.row_versions,
                theme_generation,
                rows,
            );
            layout.overscan_above = overscan_above;
            layout.overscan_below = overscan_below;
            layout
        })
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the overscan row reuses the viewport's layout inputs one by one, without the cursor, selection and search state a struct would carry"
)]
pub(crate) fn overscan_row_layout(
    cells: &[Cell],
    cols: usize,
    dims: CellDimensions,
    base_font: Font,
    theme: &crate::theme::TerminalTheme,
    palette: &ThemePalette,
    (integrated_glyphs_enabled, color_emoji_enabled, minimum_contrast): (bool, bool, f32),
    theme_generation: u64,
) -> LayoutState {
    let cells: Arc<[Cell]> = cells
        .iter()
        .map(|cell| Cell {
            point: GridPoint::new(0, cell.point.column.0),
            ..cell.clone()
        })
        .collect();
    layout_from_snapshot_cached(
        LayoutInputs {
            cells,
            cursor: None,
            selection_range: None,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: cols,
            desired_rows: 1,
            first_visible_row: 0,
            last_visible_row: 1,
            dims,
            base_font,
            theme,
            palette,
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled,
            color_emoji_enabled,
            minimum_contrast,
        },
        &[],
        theme_generation,
        &mut RowLayoutCache::default(),
    )
}

#[cfg(test)]
pub(crate) fn layout_from_snapshot(inputs: LayoutInputs<'_>) -> LayoutState {
    layout_from_snapshot_cached(inputs, &[], 0, &mut RowLayoutCache::default())
}

#[cfg(test)]
pub(crate) fn decoration_and_sprite_counts(layout: &LayoutState) -> (usize, usize) {
    (layout.decorations().count(), layout.sprites().count())
}

#[cfg(test)]
pub(crate) fn paint_sprite_paths(
    layout: &LayoutState,
    metrics: CellMetrics,
    window: &mut Window,
    cx: &App,
) {
    paint::sprites::paint_sprites(
        layout,
        &CellGeometry::new(Point::default(), metrics),
        window,
        cx,
    );
}

#[cfg(test)]
pub(crate) fn paint_decoration_paths(
    layout: &LayoutState,
    metrics: CellMetrics,
    window: &mut Window,
    cx: &App,
) {
    paint::decorations::paint_decorations(
        layout,
        &CellGeometry::new(Point::default(), metrics),
        window,
        cx,
    );
}

pub(crate) fn layout_from_snapshot_cached(
    inputs: LayoutInputs<'_>,
    row_versions: &[u64],
    theme_generation: u64,
    cache: &mut RowLayoutCache,
) -> LayoutState {
    let key = RowLayoutKey {
        theme_generation,
        dimensions: inputs.dims,
        base_font: inputs.base_font.clone(),
        selection_range: inputs.selection_range,
        search_highlights: inputs.search_highlights.to_vec(),
        display_offset: inputs.display_offset,
        desired_cols: inputs.desired_cols,
        desired_rows: inputs.desired_rows,
        first_visible_row: inputs.first_visible_row,
        last_visible_row: inputs.last_visible_row,
        integrated_glyphs_enabled: inputs.integrated_glyphs_enabled,
        minimum_contrast: inputs.minimum_contrast,
    };
    if cache.key.as_ref() != Some(&key) {
        cache.rows.clear();
        cache.rows.resize_with(inputs.desired_rows, || None);
        cache.key = Some(key);
    }
    let LayoutInputs {
        cells,
        cursor: cursor_snapshot,
        selection_range,
        search_highlights,
        display_offset,
        history_size,
        desired_cols,
        desired_rows,
        first_visible_row,
        last_visible_row,
        dims,
        base_font,
        theme,
        palette,
        exited,
        exit_signal,
        integrated_glyphs_enabled,
        color_emoji_enabled,
        minimum_contrast,
    } = inputs;

    let colors = RenderColors { theme, palette };

    let background_color = gpui::transparent_black();
    let selection_color = theme.selection;

    let cursor_snapshot = cursor_snapshot.and_then(|mut cursor| {
        cursor.line += display_offset as i32;
        (cursor.line >= 0 && cursor.line < desired_rows as i32).then_some(cursor)
    });

    let cursor_snapshot = if selection_range.is_some() {
        None
    } else {
        cursor_snapshot
    };

    let search_match_color = Hsla {
        h: 0.14,
        s: 0.95,
        l: 0.55,
        a: 1.0,
    };
    let search_active_color = Hsla {
        h: 0.10,
        s: 1.0,
        l: 0.55,
        a: 1.0,
    };
    let search_foreground = Hsla {
        h: 0.0,
        s: 0.0,
        l: 0.1,
        a: 1.0,
    };

    let mut search_rects = Vec::new();
    let mut search_cover: Vec<Vec<(usize, usize)>> = vec![Vec::new(); desired_rows];
    for highlight in search_highlights {
        let start_line = highlight.start.line.0.saturating_add(display_offset as i32);
        let end_line = highlight.end.line.0.saturating_add(display_offset as i32);
        for display_line in start_line.max(0)..=end_line.min(desired_rows as i32 - 1) {
            let color = if highlight.is_active {
                search_active_color
            } else {
                search_match_color
            };

            let col_start = if display_line == start_line {
                highlight.start.column.0
            } else {
                0
            };
            let col_end = if display_line == end_line {
                highlight.end.column.0
            } else {
                desired_cols.saturating_sub(1)
            };
            search_rects.push(LayoutRect {
                line: display_line,
                num_lines: 1,
                col: col_start,
                num_cols: col_end.saturating_sub(col_start) + 1,
                color,
            });
            if let Some(spans) = search_cover.get_mut(display_line as usize) {
                spans.push((col_start, col_end));
            }
        }
    }

    let harmony = (minimum_contrast > 0.0).then(|| HarmonyTargets::from_theme(theme));

    let build_row = |cells: &[Cell]| {
        let mut batch = BatchAccumulator::new(base_font.clone());
        let mut decorations = DecorationRuns::default();
        let mut rects: Vec<LayoutRect> = Vec::new();
        let mut block_quads: Vec<BlockQuad> = Vec::new();
        let mut sprites: Vec<SpriteGlyph> = Vec::new();
        let mut symbols: Vec<SymbolGlyph> = Vec::new();
        let mut current_rect: Option<LayoutRect> = None;
        let mut last_line: i32 = i32::MIN;
        let mut previous_cell_had_extras = false;
        let mut last_symbol: Option<(i32, usize)> = None;
        let mut run_correction: Option<(Color, Color, Hsla)> = None;

        for (index, cell) in cells.iter().enumerate() {
            let Cell {
                point,
                c,
                fg: cell_fg,
                bg: cell_bg,
                flags,
                zerowidth: zw,
                hyperlink,
                underline_color,
            } = cell;
            let point = *point;
            let flags = *flags;

            if point.line.0 < first_visible_row || point.line.0 >= last_visible_row {
                continue;
            }

            if flags.contains(CellFlags::WIDE_CHAR_SPACER) {
                continue;
            }

            if point.line.0 != last_line {
                batch.flush();
                decorations.close();
                if let Some(rect) = current_rect.take() {
                    rects.push(rect);
                }
                last_line = point.line.0;
            }

            let (raw_fg, raw_bg) = if flags.contains(CellFlags::INVERSE) {
                (*cell_bg, *cell_fg)
            } else {
                (*cell_fg, *cell_bg)
            };
            let mut fg = convert_color(raw_fg, theme, palette);
            let bg =
                terminal_panel_background(raw_bg, convert_color(raw_bg, theme, palette), theme);

            let decorative = is_decorative_character(*c);
            let searched = !decorative
                && search_cover
                    .get(point.line.0 as usize)
                    .is_some_and(|spans| {
                        spans
                            .iter()
                            .any(|(start, end)| (*start..=*end).contains(&point.column.0))
                    });
            let selected = !decorative
                && selection_range
                    .as_ref()
                    .is_some_and(|sel| is_cell_in_selection(point, sel, display_offset));

            if searched {
                fg = search_foreground;
            } else if selected {
                fg = theme.selection_foreground;
            } else {
                if minimum_contrast > 0.0
                    && is_correctable_source(raw_fg)
                    && !decorative
                    && !is_same_visible_color(fg, bg)
                {
                    fg = match run_correction {
                        Some((run_fg, run_bg, corrected))
                            if run_fg == raw_fg && run_bg == raw_bg =>
                        {
                            corrected
                        }
                        _ => {
                            let corrected =
                                ensure_minimum_contrast(fg, bg, minimum_contrast, harmony.as_ref());
                            run_correction = Some((raw_fg, raw_bg, corrected));
                            corrected
                        }
                    };
                }

                if flags.contains(CellFlags::DIM) {
                    fg.a *= 0.5;
                }
            }

            let cell_cols = if flags.contains(CellFlags::WIDE_CHAR) {
                2
            } else {
                1
            };
            let cell_bg_color = resolved_cell_background(*cell_fg, *cell_bg, flags, colors);
            match &mut current_rect {
                Some(rect)
                    if rect.color == cell_bg_color
                        && rect.col + rect.num_cols == point.column.0 =>
                {
                    rect.num_cols += cell_cols;
                }
                _ => {
                    if let Some(rect) = current_rect.take() {
                        rects.push(rect);
                    }
                    current_rect = Some(LayoutRect {
                        line: 0,
                        num_lines: 1,
                        col: point.column.0,
                        num_cols: cell_cols,
                        color: cell_bg_color,
                    });
                }
            }

            if *hyperlink || flags.intersects(CellFlags::DECORATIONS) || decorations.is_open() {
                let underline = if flags.contains(CellFlags::UNDERCURL) {
                    UnderlineKind::Curly
                } else if flags.contains(CellFlags::DOUBLE_UNDERLINE) {
                    UnderlineKind::Double
                } else if flags.contains(CellFlags::DOTTED_UNDERLINE) {
                    UnderlineKind::Dotted
                } else if flags.contains(CellFlags::DASHED_UNDERLINE) {
                    UnderlineKind::Dashed
                } else if flags.contains(CellFlags::UNDERLINE) || *hyperlink {
                    UnderlineKind::Single
                } else {
                    UnderlineKind::None
                };
                let underline_fg = match underline_color {
                    Some(color) if underline != UnderlineKind::None => {
                        let mut color = convert_color(*color, theme, palette);
                        if flags.contains(CellFlags::DIM) {
                            color.a *= 0.5;
                        }
                        color
                    }
                    _ => fg,
                };
                decorations.add(
                    point.column.0,
                    cell_cols,
                    (underline, underline_fg),
                    flags.contains(CellFlags::STRIKEOUT),
                    fg,
                );
            }

            let c = *c;
            if c == ' ' && previous_cell_had_extras {
                previous_cell_had_extras = false;
                continue;
            }

            let has_extras = matches!(zw, Some(chars) if !chars.is_empty());

            if c == ' ' || c == '\0' {
                previous_cell_had_extras = has_extras;
                batch.flush();
                continue;
            }

            if integrated_glyphs_enabled && let Some(sprite) = sprite_for(c) {
                batch.flush();
                sprites.push(SpriteGlyph {
                    col: point.column.0,
                    num_cols: cell_cols,
                    color: fg,
                    sprite,
                });
                previous_cell_had_extras = false;
                continue;
            }

            if integrated_glyphs_enabled && let Some(coverages) = block_char_coverages(c) {
                batch.flush();
                for &coverage in coverages {
                    block_quads.push(BlockQuad {
                        col: point.column.0,
                        num_cols: cell_cols,
                        color: fg,
                        coverage,
                    });
                }
                previous_cell_had_extras = false;
                continue;
            }

            if integrated_glyphs_enabled && is_private_use(c) {
                batch.flush();
                let next_is_empty = cells.get(index + 1).is_some_and(|next| {
                    next.point.line.0 == point.line.0
                        && next.point.column.0 == point.column.0 + cell_cols
                        && (next.c == ' ' || next.c == '\0')
                });
                let after_symbol = last_symbol
                    .is_some_and(|(line, col)| line == point.line.0 && col + 1 == point.column.0);
                let at_line_end = point.column.0 + cell_cols >= desired_cols;
                let span = if cell_cols == 2 || (next_is_empty && !after_symbol && !at_line_end) {
                    2
                } else {
                    1
                };
                symbols.push(SymbolGlyph {
                    col: point.column.0,
                    span,
                    color: fg,
                    ch: c,
                    font: base_font.clone(),
                });
                last_symbol = Some((point.line.0, point.column.0));
                previous_cell_had_extras = false;
                continue;
            }

            let style = CellStyle {
                bold: flags.contains(CellFlags::BOLD) || flags.contains(CellFlags::BOLD_ITALIC),
                italic: flags.contains(CellFlags::ITALIC) || flags.contains(CellFlags::BOLD_ITALIC),
                fg,
                bg,
            };

            if batch.can_append(style, point.column.0) {
                batch.append(c, cell_cols);
            } else {
                batch.flush();
                batch.start(c, cell_cols, style, point.column.0);
            }

            if let Some(chars) = zw {
                batch.append_zerowidth(chars);
            }
            previous_cell_had_extras = has_extras;
        }

        batch.flush();
        if let Some(rect) = current_rect {
            rects.push(rect);
        }
        RowLayout {
            batched_runs: batch.runs,
            decorations: decorations.finish(),
            symbols,
            rects,
            block_quads,
            sprites,
        }
    };
    let visible_start = first_visible_row.max(0).min(desired_rows as i32) as usize;
    let visible_end = last_visible_row.max(0).min(desired_rows as i32) as usize;
    let mut rows = Vec::with_capacity(visible_end.saturating_sub(visible_start));
    let mut rects = Vec::new();
    let versions_valid = row_versions.len() == desired_rows;
    let movable = versions_valid && selection_range.is_none() && search_highlights.is_empty();
    let mut previous = std::mem::take(&mut cache.rows);
    let mut next = std::mem::take(&mut cache.scratch);
    next.clear();
    let mut offset = 0isize;
    for row in 0..desired_rows {
        let version = row_versions.get(row).copied().filter(|_| versions_valid);
        let mut take_at = |source: usize| {
            previous
                .get_mut(source)
                .filter(|cached| {
                    cached
                        .as_ref()
                        .is_some_and(|(cached, _)| Some(*cached) == version)
                })
                .and_then(Option::take)
                .map(|(_, layout)| layout)
        };
        let mut reused = take_at(row);
        if reused.is_none() && movable {
            reused = row
                .checked_add_signed(offset)
                .filter(|guess| *guess != row)
                .and_then(&mut take_at);
            if reused.is_none()
                && let Some(source) = previous.iter().position(|cached| {
                    cached
                        .as_ref()
                        .is_some_and(|(cached, _)| Some(*cached) == version)
                })
            {
                offset = source as isize - row as isize;
                reused = previous[source].take().map(|(_, layout)| layout);
            }
        }
        if !(visible_start..visible_end).contains(&row) {
            next.push(
                reused
                    .zip(version)
                    .map(|(layout, version)| (version, layout)),
            );
            continue;
        }
        let layout = reused.unwrap_or_else(|| {
            let start = cells.partition_point(|cell| cell.point.line.0 < row as i32);
            let end = cells.partition_point(|cell| cell.point.line.0 <= row as i32);
            #[cfg(test)]
            ROW_LAYOUTS_BUILT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Arc::new(build_row(&cells[start..end]))
        });
        let line = row as i32;
        rects.extend(layout.rects.iter().map(|rect| LayoutRect { line, ..*rect }));
        rows.push(Arc::clone(&layout));
        next.push(version.map(|version| (version, layout)));
    }
    previous.clear();
    cache.rows = next;
    cache.scratch = previous;
    let rects = merge_background_regions(rects);

    let mut selection_rects = Vec::new();
    if let Some(sel) = &selection_range {
        let start_line = sel.start.line.0 + display_offset as i32;
        let end_line = sel.end.line.0 + display_offset as i32;
        let start_col = sel.start.column.0;
        let end_col = sel.end.column.0;
        let num_cols = desired_cols.max(1);
        let visible_start = first_visible_row.max(0).min(desired_rows as i32);
        let visible_end = last_visible_row.max(0).min(desired_rows as i32);

        let push_selection_rect =
            |rects: &mut Vec<LayoutRect>, line: i32, col: usize, rect_cols: usize| {
                if line < visible_start || line >= visible_end || col >= num_cols || rect_cols == 0
                {
                    return;
                }
                rects.push(LayoutRect {
                    line,
                    num_lines: 1,
                    col,
                    num_cols: rect_cols.min(num_cols - col),
                    color: selection_color,
                });
            };

        if sel.is_block {
            let (l_min, l_max) = if start_line <= end_line {
                (start_line, end_line)
            } else {
                (end_line, start_line)
            };
            let (c_min, c_max) = if start_col <= end_col {
                (start_col, end_col)
            } else {
                (end_col, start_col)
            };
            let block_cols = c_max.saturating_sub(c_min).saturating_add(1);
            let line_start = l_min.max(visible_start);
            let line_end = l_max.saturating_add(1).min(visible_end);
            for line in line_start..line_end {
                push_selection_rect(&mut selection_rects, line, c_min, block_cols);
            }
        } else {
            let ((s_line, s_col), (e_line, e_col)) =
                if start_line < end_line || (start_line == end_line && start_col <= end_col) {
                    ((start_line, start_col), (end_line, end_col))
                } else {
                    ((end_line, end_col), (start_line, start_col))
                };
            if s_line == e_line {
                push_selection_rect(
                    &mut selection_rects,
                    s_line,
                    s_col,
                    e_col.saturating_sub(s_col).saturating_add(1),
                );
            } else {
                push_selection_rect(
                    &mut selection_rects,
                    s_line,
                    s_col,
                    num_cols.saturating_sub(s_col),
                );
                let middle_start = s_line.saturating_add(1).max(visible_start);
                let middle_end = e_line.min(visible_end);
                for line in middle_start..middle_end {
                    push_selection_rect(&mut selection_rects, line, 0, num_cols);
                }
                push_selection_rect(&mut selection_rects, e_line, 0, e_col.saturating_add(1));
            }
        }
    }

    let ime_cursor_bounds = cursor_snapshot.as_ref().map(|c| {
        let x = dims.cell_width * c.col as f32;
        let y = dims.line_height * c.line as f32;
        Bounds::new(
            Point { x, y },
            gpui::Size {
                width: dims.cell_width,
                height: dims.line_height,
            },
        )
    });

    LayoutState {
        rows,
        first_row: visible_start as i32,
        rects,
        selection_rects,
        search_rects,
        cursor: cursor_snapshot,
        #[cfg(test)]
        dimensions: dims,
        background_color,
        scrollbar_thumb: Hsla {
            a: 1.0,
            ..theme.background
        }
        .blend(theme.scrollbar_thumb),
        scrollbar_track: theme.scrollbar_track,
        exited,
        exit_signal,
        display_offset,
        history_size,
        desired_cols,
        desired_rows,
        link_text_color: theme.link_text,
        ime_text_color: theme.foreground,
        ime_background: Hsla {
            a: 1.0,
            ..theme.background
        },
        ime_cursor_bounds,
        color_emoji_enabled,
        overscan_above: Vec::new(),
        overscan_below: Vec::new(),
    }
}

#[derive(Default)]
struct DecorationRuns {
    finished: Vec<Decoration>,
    underline: Option<Decoration>,
    strikethrough: Option<Decoration>,
}

impl DecorationRuns {
    fn add(
        &mut self,
        col: usize,
        cell_cols: usize,
        (underline, underline_color): (UnderlineKind, Hsla),
        strikethrough: bool,
        color: Hsla,
    ) {
        let underline =
            (underline != UnderlineKind::None).then_some(DecorationKind::Underline(underline));
        Self::extend(
            &mut self.finished,
            &mut self.underline,
            underline,
            col,
            cell_cols,
            underline_color,
        );
        let strikethrough = strikethrough.then_some(DecorationKind::Strikethrough);
        Self::extend(
            &mut self.finished,
            &mut self.strikethrough,
            strikethrough,
            col,
            cell_cols,
            color,
        );
    }

    fn extend(
        finished: &mut Vec<Decoration>,
        open: &mut Option<Decoration>,
        kind: Option<DecorationKind>,
        col: usize,
        cell_cols: usize,
        color: Hsla,
    ) {
        if let (Some(run), Some(kind)) = (open.as_mut(), kind)
            && run.kind == kind
            && run.color == color
            && run.col_start + run.num_cols == col
        {
            run.num_cols += cell_cols;
            return;
        }
        finished.extend(open.take());
        *open = kind.map(|kind| Decoration {
            col_start: col,
            num_cols: cell_cols,
            kind,
            color,
        });
    }

    fn is_open(&self) -> bool {
        self.underline.is_some() || self.strikethrough.is_some()
    }

    fn close(&mut self) {
        self.finished.extend(self.underline.take());
        self.finished.extend(self.strikethrough.take());
    }

    fn finish(mut self) -> Vec<Decoration> {
        self.close();
        self.finished
    }
}

struct BatchAccumulator {
    runs: Vec<BatchedTextRun>,
    text: String,
    cells: Vec<RunCell>,
    uniform: bool,
    style: Option<CellStyle>,
    base_font: Font,
    font: Font,
    fg: Hsla,
    col_start: usize,
    col_end: usize,
}

impl BatchAccumulator {
    fn new(base_font: Font) -> Self {
        Self {
            runs: Vec::new(),
            text: String::new(),
            cells: Vec::new(),
            uniform: true,
            style: None,
            font: base_font.clone(),
            base_font,
            fg: Hsla::default(),
            col_start: 0,
            col_end: 0,
        }
    }

    fn can_append(&self, style: CellStyle, col: usize) -> bool {
        match &self.style {
            Some(cs) => *cs == style && col == self.col_end,
            None => false,
        }
    }

    fn append(&mut self, c: char, cell_cols: usize) {
        if cell_cols != 1 {
            self.record_cells();
        }
        if !self.uniform {
            self.cells.push(RunCell {
                byte: self.text.len(),
                col: self.col_end - self.col_start,
            });
        }
        self.text.push(c);
        self.col_end += cell_cols;
    }

    fn append_zerowidth(&mut self, chars: &[char]) {
        if self.text.is_empty() {
            return;
        }
        self.record_cells();
        for &c in chars {
            self.text.push(c);
        }
    }

    fn record_cells(&mut self) {
        if !self.uniform {
            return;
        }
        self.uniform = false;
        self.cells.clear();
        self.cells.extend(
            self.text
                .char_indices()
                .enumerate()
                .map(|(col, (byte, _))| RunCell { byte, col }),
        );
    }

    fn start(&mut self, c: char, cell_cols: usize, style: CellStyle, col_start: usize) {
        self.uniform = cell_cols == 1;
        self.cells.clear();
        if !self.uniform {
            self.cells.push(RunCell { byte: 0, col: 0 });
        }
        self.text.push(c);
        let mut font = self.base_font.clone();
        if style.bold {
            font.weight = FontWeight::BOLD;
        }
        if style.italic {
            font.style = FontStyle::Italic;
        }
        self.font = font;
        self.fg = style.fg;
        self.style = Some(style);
        self.col_start = col_start;
        self.col_end = col_start + cell_cols;
    }

    fn flush(&mut self) {
        if self.text.is_empty() {
            return;
        }
        self.runs.push(BatchedTextRun {
            text: SharedString::from(std::mem::take(&mut self.text)),
            font: self.font.clone(),
            color: self.fg,
            col_start: self.col_start,
            cells: if self.uniform {
                Box::default()
            } else {
                Box::from(self.cells.as_slice())
            },
        });
        self.style = None;
    }
}

impl TerminalElement {
    fn insert_pointer_hitbox(&self, bounds: Bounds<Pixels>, window: &mut Window) -> Hitbox {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let previous = self.pointer_hitbox.replace(Some(hitbox.id));
        if previous.is_some() && window.captured_hitbox() == previous {
            window.capture_pointer(hitbox.id);
        }
        hitbox
    }

    fn track_drag_beyond_the_pane(
        &self,
        hitbox: &Hitbox,
        origin: Point<Pixels>,
        cell_width: Pixels,
        line_height: Pixels,
        window: &mut Window,
    ) {
        let backend = self.backend.clone();
        let bounds = hitbox.bounds;
        let owner = hitbox.id;
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _cx| {
            if phase != DispatchPhase::Bubble
                || event.pressed_button != Some(MouseButton::Left)
                || window.captured_hitbox() != Some(owner)
                || bounds.contains(&event.position)
            {
                return;
            }
            let geometry = backend.selection_geometry(cell_width.into(), line_height.into());
            let position = (
                f32::from(event.position.x - origin.x),
                f32::from(event.position.y - origin.y),
            );
            backend.drag_selection(
                geometry.cell_at(position),
                position,
                geometry,
                event.modifiers.alt,
            );
        });
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<(Arc<LayoutState>, Hitbox)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        let layout_id = window.request_layout(style, [], cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = self.insert_pointer_hitbox(bounds, window);
        Some((self.build_layout(bounds, window, cx), hitbox))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        #[cfg(debug_assertions)]
        let _paint_start = if crate::terminal::probe_enabled() {
            Some(std::time::Instant::now())
        } else {
            None
        };

        let Some((layout, hitbox)) = prepaint.take() else {
            return;
        };

        let mut origin = Point {
            x: bounds.origin.x + px(crate::app::constants::PANE_CONTENT_INSET_X),
            y: bounds.origin.y + px(crate::app::constants::PANE_CONTENT_INSET_Y),
        };
        let scale_factor = window.scale_factor().max(1.0);
        let snap_px = |v: Pixels| px((f32::from(v) * scale_factor).floor() / scale_factor);
        let shift = painted_shift(
            self.scroll_target,
            &layout,
            self.frame_metrics.metrics.cell_height_px(),
        );
        let row_height = self.frame_metrics.metrics.cell_height_px();
        let scrollbar_track = paint::scrollbar::ScrollbarTrack {
            top: snap_px(origin.y),
            line_height: row_height,
            painted_offset_rows: layout.display_offset as f32 + shift.painted / row_height,
        };
        origin.x = snap_px(origin.x);
        origin.y = snap_px(origin.y + shift.painted);
        *self
            .element_origin
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = origin;
        let font_size = self.frame_metrics.font_size;

        let geom = CellGeometry::new(origin, self.frame_metrics.metrics);
        let cell_width = geom.cell_width;
        let line_height = geom.line_height;

        #[cfg(debug_assertions)]
        probe_scroll_frame(self, &layout, shift, line_height, scale_factor, cx);

        self.track_drag_beyond_the_pane(&hitbox, origin, cell_width, line_height, window);

        let kitty_placements = self.backend.kitty_placements();

        #[cfg(debug_assertions)]
        pixel_probe::record_origin(origin);

        let base_font = &self.frame_metrics.base_font;

        let (cell_x_bounds, cell_y_bounds) = if layout.desired_cols == 0 || layout.desired_rows == 0
        {
            (Vec::new(), Vec::new())
        } else {
            (
                geom.x_boundaries(layout.desired_cols),
                geom.y_boundaries(layout.desired_rows),
            )
        };

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_layer(|window| {
                paint::record_step(paint::PaintStep::BackgroundLayer);
                paint::background::paint_base_fill(&layout, bounds, window);

                let sides = paint::background::SideEdges::of(bounds);

                if shift.painted != px(0.0) {
                    for (row, offset) in overscan_row_offsets(&layout) {
                        let row_geom = CellGeometry::new(
                            Point {
                                x: origin.x,
                                y: origin.y + line_height * offset as f32,
                            },
                            self.frame_metrics.metrics,
                        );
                        paint_overscan_row(row, &row_geom, sides, base_font, font_size, window, cx);
                    }
                }

                paint::background::paint_cell_backgrounds(
                    &layout,
                    Some(paint::background::GridEdges::inset_within(bounds)),
                    sides,
                    &cell_x_bounds,
                    &cell_y_bounds,
                    window,
                );

                paint::selection::paint_selection(&layout, &geom, window);
                if let Some(progress) = self.copy_flash {
                    paint::selection::paint_copy_flash(&layout, &geom, progress, window);
                }

                paint::overlay::paint_search_highlights(&layout, &geom, window);

                paint::background::paint_block_quads(
                    &layout,
                    &cell_x_bounds,
                    &cell_y_bounds,
                    window,
                );
                paint::record_step(paint::PaintStep::Backgrounds);
                paint::record_step(paint::PaintStep::LayerEnd);
            });

            paint::record_step(paint::PaintStep::KittyBelowText);
            paint::kitty::paint_below_text(&kitty_placements, &geom, window);

            window.paint_layer(|window| {
                paint::record_step(paint::PaintStep::TextLayer);
                paint::sprites::paint_sprites(&layout, &geom, window, cx);
                paint::text::paint_text_runs(&layout, &geom, base_font, font_size, window, cx);
                paint::text::paint_symbols(&layout, &geom, font_size, window, cx);
                paint::record_step(paint::PaintStep::Glyphs);
                paint::record_step(paint::PaintStep::LayerEnd);
            });

            paint::record_step(paint::PaintStep::Decorations);
            paint::decorations::paint_decorations(&layout, &geom, window, cx);

            paint::record_step(paint::PaintStep::KittyAboveText);
            paint::kitty::paint_above_text(&kitty_placements, &geom, window);

            #[cfg(debug_assertions)]
            if pixel_probe::overlay_enabled() {
                paint::overlay::paint_pixel_probe_overlay(&layout, &geom, window);
            }

            paint::overlay::paint_hyperlink_underline(self, &layout, &geom, window);

            if self.cursor_visible {
                paint::record_step(paint::PaintStep::Cursor);
                paint::cursor::paint_cursor(&layout, &geom, base_font, font_size, window, cx);
            }

            let metrics = paint::scrollbar::scrollbar_metrics(
                layout.history_size,
                layout.display_offset,
                scrollbar_track,
                bounds,
            );

            paint::scrollbar::paint_scrollbar(&layout, self.scrollbar_presence, metrics, window);

            paint::scrollbar::paint_match_ticks(
                &self.search_rail_lines,
                &self.layout_cache,
                crate::theme::ui_colors().vc_modified,
                &layout,
                scrollbar_track,
                bounds,
                window,
            );

            *self
                .scrollbar_metrics
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = metrics;

            let view_for_ime = self.terminal_view.clone();
            paint::overlay::paint_ime_preedit(
                self,
                &layout,
                &geom,
                font_size,
                base_font,
                window,
                cx,
                |cursor_bounds| TerminalInputHandler {
                    terminal_view: view_for_ime,
                    cursor_bounds,
                    alt_screen: self.alt_screen,
                },
            );

            let exit_fg = rgb_to_hsla(0x6c, 0x70, 0x86);
            paint::overlay::paint_exit_overlay(
                &layout, &geom, bounds, font_size, base_font, exit_fg, window, cx,
            );
        });

        #[cfg(debug_assertions)]
        if let Some(paint_start) = _paint_start {
            let paint_elapsed = paint_start.elapsed();
            let paint_ms = paint_elapsed.as_secs_f64() * 1000.0;

            if paint_ms > 1.0 {
                log::warn!("[latency] paint: {paint_ms:.2}ms");
            }

            if let Some(keystroke_at) = self.last_keystroke_at {
                let total_elapsed = keystroke_at.elapsed();
                let total_ms = total_elapsed.as_secs_f64() * 1000.0;
                let handler_to_paint_ms = total_ms - paint_ms;
                if total_ms > 8.0 {
                    log::warn!(
                        "[latency] key-handler→paint-cpu: {total_ms:.2}ms \
                         (key-handler→paint-start: {handler_to_paint_ms:.2}ms, \
                         paint: {paint_ms:.2}ms)"
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PaintedShift {
    pub(crate) requested: Pixels,
    pub(crate) painted: Pixels,
}

impl PaintedShift {
    #[cfg(any(debug_assertions, test))]
    pub(crate) fn clamped(self) -> bool {
        self.requested != self.painted
    }
}

fn painted_shift(
    target: Option<ScrollTarget>,
    layout: &LayoutState,
    line_height: Pixels,
) -> PaintedShift {
    let Some(target) = target else {
        return PaintedShift {
            requested: px(0.0),
            painted: px(0.0),
        };
    };
    let rows = target.shift_rows(layout.history_size, layout.display_offset);
    let requested = line_height * rows as f32;
    let above = line_height * layout.overscan_above.len() as f32;
    let below = line_height * layout.overscan_below.len() as f32;
    PaintedShift {
        requested,
        painted: requested.clamp(-below, above),
    }
}

fn overscan_row_offsets(layout: &LayoutState) -> impl Iterator<Item = (&LayoutState, i32)> {
    let below_first = i32::try_from(layout.desired_rows).unwrap_or(i32::MAX);
    let above = layout
        .overscan_above
        .iter()
        .zip(1..)
        .map(|(row, k): (&LayoutState, i32)| (row, -k));
    let below = layout.overscan_below.iter().zip(below_first..);
    above.chain(below)
}

#[cfg(debug_assertions)]
fn probe_scroll_frame(
    element: &TerminalElement,
    layout: &LayoutState,
    shift: PaintedShift,
    line_height: Pixels,
    scale_factor: f32,
    cx: &App,
) {
    if !crate::scroll_probe::frames_enabled() {
        return;
    }
    let view = element.terminal_view.read(cx);
    let mut track = view.scroll_probe.get();
    if !track.armed() {
        return;
    }
    let row = f64::from(f32::from(line_height));
    let painted = layout.display_offset as f64 * row + f64::from(f32::from(shift.painted));
    let target = match element.scroll_target {
        Some(target) => (layout.history_size as f64 - target.rows_from_top) * row,
        None => layout.display_offset as f64 * row,
    };
    let at_us = crate::scroll_probe::since_epoch_us(std::time::Instant::now());
    crate::scroll_probe::record_frame(&paneflow_scroll::FrameRecord {
        t_us: at_us,
        surface: format!("terminal:{}", view.surface_id()),
        target,
        painted,
        quantum: row,
        overscan_above: u32::try_from(layout.overscan_above.len()).unwrap_or(u32::MAX),
        overscan_below: u32::try_from(layout.overscan_below.len()).unwrap_or(u32::MAX),
        clamped: shift.clamped(),
        requested: element.scroll_target.is_some_and(|target| target.requested),
        scale: scale_factor,
    });
    track.painted(
        painted,
        target,
        element.scroll_target.is_some_and(|target| target.requested)
            || view.scroll_motion.is_active(),
        at_us,
    );
    view.scroll_probe.set(track);
}

fn paint_overscan_row(
    layout: &LayoutState,
    geom: &CellGeometry,
    sides: paint::background::SideEdges,
    base_font: &Font,
    font_size: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let cell_x_bounds = geom.x_boundaries(layout.desired_cols);
    let cell_y_bounds = geom.y_boundaries(layout.desired_rows);
    paint::background::paint_cell_backgrounds(
        layout,
        None,
        sides,
        &cell_x_bounds,
        &cell_y_bounds,
        window,
    );
    paint::background::paint_block_quads(layout, &cell_x_bounds, &cell_y_bounds, window);
    paint::sprites::paint_sprites(layout, geom, window, cx);
    paint::decorations::paint_decorations(layout, geom, window, cx);
    paint::text::paint_text_runs(layout, geom, base_font, font_size, window, cx);
    paint::text::paint_symbols(layout, geom, font_size, window, cx);
}

struct TerminalInputHandler {
    terminal_view: gpui::Entity<crate::terminal::TerminalView>,
    cursor_bounds: Option<Bounds<Pixels>>,
    alt_screen: bool,
}

fn ime_selected_text_range(alt_screen: bool) -> Option<gpui::UTF16Selection> {
    if alt_screen {
        None
    } else {
        Some(gpui::UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }
}

impl gpui::InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<gpui::UTF16Selection> {
        ime_selected_text_range(self.alt_screen)
    }

    fn marked_text_range(
        &mut self,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<std::ops::Range<usize>> {
        self.terminal_view.read(cx).marked_text_range()
    }

    fn text_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        _adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<String> {
        None
    }

    fn replace_text_in_range(
        &mut self,
        _replacement_range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut App,
    ) {
        self.terminal_view.update(cx, |view, cx| {
            view.clear_marked_text(cx);
            view.commit_text(text, cx);
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<std::ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut App,
    ) {
        self.terminal_view.update(cx, |view, cx| {
            view.set_marked_text(new_text.to_string(), cx);
        });
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut App) {
        self.terminal_view.update(cx, |view, cx| {
            view.clear_marked_text(cx);
        });
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.cursor_bounds
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
fn hsla_repr(c: Hsla) -> String {
    format!("hsla({:.4},{:.4},{:.4},{:.4})", c.h, c.s, c.l, c.a)
}

#[cfg(test)]
impl LayoutState {
    pub(crate) fn golden_repr(&self) -> String {
        use std::fmt::Write as _;
        let mut s = String::new();
        let d = &self.dimensions;
        let _ = writeln!(
            s,
            "dims {:.3}x{:.3} grid {}x{} off={} hist={} exited={:?} signal={:?}",
            d.cell_width.as_f32(),
            d.line_height.as_f32(),
            self.desired_cols,
            self.desired_rows,
            self.display_offset,
            self.history_size,
            self.exited,
            self.exit_signal,
        );
        let _ = writeln!(
            s,
            "bg={} thumb={} track={} link={}",
            hsla_repr(self.background_color),
            hsla_repr(self.scrollbar_thumb),
            hsla_repr(self.scrollbar_track),
            hsla_repr(self.link_text_color),
        );
        let _ = writeln!(s, "runs[{}]:", self.batched_runs().count());
        for r in self.batched_runs() {
            let bold = r.font.weight == FontWeight::BOLD;
            let italic = r.font.style == FontStyle::Italic;
            let style = match (bold, italic) {
                (true, true) => "bold-italic",
                (true, false) => "bold",
                (false, true) => "italic",
                (false, false) => "normal",
            };
            let _ = writeln!(
                s,
                "  L{} C{} {:?} fg={} {}",
                r.line,
                r.col_start,
                r.text,
                hsla_repr(r.color),
                style,
            );
        }
        let _ = writeln!(s, "decorations[{}]:", self.decorations().count());
        for d in self.decorations() {
            let _ = writeln!(
                s,
                "  L{} C{}+{}c {:?} {}",
                d.line,
                d.col_start,
                d.num_cols,
                d.kind,
                hsla_repr(d.color),
            );
        }
        let _ = writeln!(s, "symbols[{}]:", self.symbols().count());
        for g in self.symbols() {
            let _ = writeln!(
                s,
                "  L{} C{} span={} U+{:04X} {}",
                g.line,
                g.col,
                g.span,
                g.ch as u32,
                hsla_repr(g.color),
            );
        }
        let _ = writeln!(s, "sprites[{}]:", self.sprites().count());
        for g in self.sprites() {
            let _ = writeln!(
                s,
                "  L{} C{}+{}c {:?} {}",
                g.line,
                g.col,
                g.num_cols,
                g.sprite,
                hsla_repr(g.color),
            );
        }
        let rect_line = |s: &mut String, label: &str, rects: &[LayoutRect]| {
            use std::fmt::Write as _;
            let _ = writeln!(s, "{label}[{}]:", rects.len());
            for r in rects {
                let _ = writeln!(
                    s,
                    "  L{}+{}ln C{}+{}c {}",
                    r.line,
                    r.num_lines,
                    r.col,
                    r.num_cols,
                    hsla_repr(r.color),
                );
            }
        };
        rect_line(&mut s, "rects", &self.rects);
        let _ = writeln!(s, "blocks[{}]:", self.block_quads().count());
        for q in self.block_quads() {
            let _ = writeln!(
                s,
                "  L{} C{}+{}c cov=({:.3},{:.3},{:.3},{:.3}) {}",
                q.line,
                q.col,
                q.num_cols,
                q.coverage.0,
                q.coverage.1,
                q.coverage.2,
                q.coverage.3,
                hsla_repr(q.color),
            );
        }
        rect_line(&mut s, "selection_rects", &self.selection_rects);
        rect_line(&mut s, "search_rects", &self.search_rects);
        let cur_repr = |c: &Option<CursorInfo>| -> String {
            match c {
                None => "None".to_string(),
                Some(c) => format!(
                    "L{} C{} {:?} {} wide={} text={:?} bold={} italic={}",
                    c.line,
                    c.col,
                    c.shape,
                    hsla_repr(c.color),
                    c.wide,
                    c.text,
                    c.bold,
                    c.italic,
                ),
            }
        };
        let _ = writeln!(s, "cursor: {}", cur_repr(&self.cursor));
        match &self.ime_cursor_bounds {
            None => {
                let _ = writeln!(s, "ime: None");
            }
            Some(b) => {
                let _ = writeln!(
                    s,
                    "ime: x={:.3} y={:.3} w={:.3} h={:.3}",
                    b.origin.x.as_f32(),
                    b.origin.y.as_f32(),
                    b.size.width.as_f32(),
                    b.size.height.as_f32(),
                );
            }
        }
        s
    }
}

#[cfg(test)]
mod ime_input_handler_tests {
    use super::ime_selected_text_range;

    #[test]
    fn ime_selection_is_disabled_in_alt_screen() {
        assert!(ime_selected_text_range(true).is_none());

        let selection = ime_selected_text_range(false).expect("normal screen accepts IME");
        assert_eq!(selection.range, 0..0);
        assert!(!selection.reversed);
    }
}

#[cfg(test)]
mod block_char_coverage_tests {
    use super::*;

    #[test]
    fn original_block_chars_are_single_rect() {
        for c in [
            '▀', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█', '▉', '▊', '▋', '▌', '▍', '▎', '▏', '▐',
        ] {
            let rects = block_char_coverages(c)
                .unwrap_or_else(|| panic!("U+{:04X} '{c}' must be covered", c as u32));
            assert_eq!(
                rects.len(),
                1,
                "U+{:04X} '{c}' must emit exactly one rect (got {})",
                c as u32,
                rects.len(),
            );
        }
    }

    #[test]
    fn full_block_covers_entire_cell() {
        let rects = block_char_coverages('█').expect("█ covered");
        assert_eq!(rects, &[(0.0, 0.0, 1.0, 1.0)]);
    }

    #[test]
    fn upper_one_eighth_block_u2594() {
        let rects = block_char_coverages('▔').expect("▔ covered");
        assert_eq!(rects.len(), 1);
        let (x, y, w, h) = rects[0];
        assert_eq!((x, y), (0.0, 0.0));
        assert_eq!(w, 1.0);
        assert!((h - 1.0 / 8.0).abs() < 1e-6, "expected h=1/8, got {h}");
    }

    #[test]
    fn single_quadrants_are_one_rect_each() {
        let cases = [
            ('▖', (0.0, 0.5, 0.5, 0.5)),
            ('▗', (0.5, 0.5, 0.5, 0.5)),
            ('▘', (0.0, 0.0, 0.5, 0.5)),
            ('▝', (0.5, 0.0, 0.5, 0.5)),
        ];
        for (c, expected) in cases {
            let rects = block_char_coverages(c).unwrap();
            assert_eq!(rects, &[expected], "U+{:04X} '{c}'", c as u32);
        }
    }

    #[test]
    fn multi_quadrants_emit_two_rects() {
        for c in ['▙', '▚', '▛', '▜', '▞', '▟'] {
            let rects = block_char_coverages(c).unwrap();
            assert_eq!(
                rects.len(),
                2,
                "U+{:04X} '{c}' must emit 2 rects (got {})",
                c as u32,
                rects.len(),
            );
        }
    }

    #[test]
    fn multi_quadrant_diagonals_have_no_overlap_or_gap() {
        for c in ['▚', '▞'] {
            let rects = block_char_coverages(c).unwrap();
            let total_area: f32 = rects.iter().map(|(_, _, w, h)| w * h).sum();
            assert!(
                (total_area - 0.5).abs() < 1e-6,
                "U+{:04X} '{c}' total coverage area = {total_area}, expected 0.5",
                c as u32,
            );
        }
    }

    #[test]
    fn three_quadrant_chars_cover_three_quarters_of_cell() {
        for c in ['▙', '▛', '▜', '▟'] {
            let rects = block_char_coverages(c).unwrap();
            let total_area: f32 = rects.iter().map(|(_, _, w, h)| w * h).sum();
            assert!(
                (total_area - 0.75).abs() < 1e-6,
                "U+{:04X} '{c}' total coverage = {total_area}, expected 0.75",
                c as u32,
            );
        }
    }

    #[test]
    fn us005_claude_code_codepoints_all_covered() {
        for c in ['▔', '▖', '▗', '▘', '▝', '▙', '▚', '▛', '▜', '▞', '▟'] {
            assert!(
                block_char_coverages(c).is_some(),
                "U+{:04X} '{c}' must be covered to render Claude Code's banner gap-free",
                c as u32,
            );
        }
    }

    #[test]
    fn shaded_and_geometric_blocks_remain_uncovered() {
        for c in ['░', '▒', '▓', '■', '□', '●', '○'] {
            assert!(
                block_char_coverages(c).is_none(),
                "U+{:04X} '{c}' must NOT be covered (alpha or geometric path)",
                c as u32,
            );
        }
    }
}

#[cfg(test)]
mod golden_frame_tests {
    use super::*;
    use crate::terminal::types::{RenderableCursor, Rgb};
    use paneflow_terminal_ghostty as ghostty;

    const COLS: usize = 12;
    const ROWS: usize = 4;
    const TEST_MINIMUM_CONTRAST: f32 = 45.0;

    fn test_dims() -> CellDimensions {
        CellDimensions {
            cell_width: px(8.0),
            line_height: px(16.0),
        }
    }

    fn test_font() -> Font {
        Font {
            family: "test-mono".into(),
            features: gpui::FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        }
    }

    fn default_fg() -> Color {
        Color::Named(NamedColor::Foreground)
    }
    fn default_bg() -> Color {
        Color::Named(NamedColor::Background)
    }

    fn cell(line: i32, col: usize, c: char, fg: Color, bg: Color, flags: CellFlags) -> Cell {
        Cell {
            point: GridPoint::new(line, col),
            c,
            fg,
            bg,
            flags,
            zerowidth: None,
            hyperlink: false,
            underline_color: None,
        }
    }

    fn text_row(line: i32, text: &str, fg: Color, flags: CellFlags) -> Vec<Cell> {
        text.chars()
            .enumerate()
            .map(|(i, c)| cell(line, i, c, fg, default_bg(), flags))
            .collect()
    }

    fn white() -> Hsla {
        Hsla {
            h: 0.0,
            s: 0.0,
            l: 1.0,
            a: 1.0,
        }
    }

    fn cursor_at(col: usize, shape: CursorShape, text: Option<char>) -> CursorInfo {
        cursor_at_line(0, col, shape, text)
    }

    fn cursor_at_line(line: i32, col: usize, shape: CursorShape, text: Option<char>) -> CursorInfo {
        CursorInfo {
            line,
            col,
            shape,
            color: white(),
            text_color: crate::theme::paneflow_dark().ansi_background,
            wide: false,
            text,
            bold: false,
            italic: false,
        }
    }

    fn renderable_cursor_at(col: usize, shape: CursorShape, text: char) -> RenderableCursor {
        RenderableCursor {
            point: GridPoint::new(0, col),
            shape,
            fg: default_fg(),
            bg: default_bg(),
            flags: CellFlags::empty(),
            wide: false,
            text,
            bold: false,
            italic: false,
        }
    }

    fn run(
        cells: Vec<Cell>,
        cursor: Option<CursorInfo>,
        selection: Option<SelectionRange>,
    ) -> LayoutState {
        run_with_integrated_glyphs(cells, cursor, selection, true)
    }

    fn run_with_integrated_glyphs(
        cells: Vec<Cell>,
        cursor: Option<CursorInfo>,
        selection: Option<SelectionRange>,
        integrated_glyphs_enabled: bool,
    ) -> LayoutState {
        let theme = crate::theme::paneflow_dark();
        layout_from_snapshot(LayoutInputs {
            cells: cells.into(),
            cursor,
            selection_range: selection,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme: &theme,
            palette: &ThemePalette::from_theme(&theme),
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled,
            color_emoji_enabled: true,
            minimum_contrast: TEST_MINIMUM_CONTRAST,
        })
    }

    #[test]
    fn an_overscan_row_is_laid_out_alone() {
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let foreground = Color::Named(NamedColor::Foreground);
        let row = text_row(-1, "above the viewport", foreground, CellFlags::empty());
        let above = overscan_row_layout(
            &row,
            COLS,
            test_dims(),
            test_font(),
            &theme,
            &palette,
            (true, true, 0.0),
            0,
        );
        assert_eq!(above.desired_rows, 1);
        assert!(above.cursor.is_none());
        assert!(above.batched_runs().next().is_some());
    }

    fn scrolled_layout(above: usize, below: usize) -> LayoutState {
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let foreground = Color::Named(NamedColor::Foreground);
        let row = |y: i32| {
            overscan_row_layout(
                &text_row(y, "overscan", foreground, CellFlags::empty()),
                COLS,
                test_dims(),
                test_font(),
                &theme,
                &palette,
                (true, true, 0.0),
                0,
            )
        };
        let mut viewport = run(
            text_row(0, "viewport", foreground, CellFlags::empty()),
            None,
            None,
        );
        viewport.history_size = 100;
        viewport.display_offset = 40;
        viewport.overscan_above = (1..=above).map(|k| row(-(k as i32))).collect();
        viewport.overscan_below = (0..below).map(|k| row(k as i32)).collect();
        viewport
    }

    fn target(rows_from_top: f64) -> Option<ScrollTarget> {
        Some(ScrollTarget {
            rows_from_top,
            requested: true,
        })
    }

    #[test]
    fn the_painted_shift_is_the_target_minus_the_published_row_within_the_overscan() {
        let line = px(10.0);
        let layout = scrolled_layout(3, 3);
        let rest = painted_shift(None, &layout, line);
        assert_eq!(rest.painted, px(0.0));
        assert!(!rest.clamped());

        let up = painted_shift(target(58.25), &layout, line);
        assert_eq!(up.requested, px(17.5));
        assert_eq!(up.painted, px(17.5));
        assert!(!up.clamped());

        let down = painted_shift(target(61.5), &layout, line);
        assert_eq!(down.painted, px(-15.0));
        assert!(!down.clamped());

        let far = painted_shift(target(50.0), &layout, line);
        assert_eq!(far.requested, px(100.0));
        assert_eq!(
            far.painted,
            px(30.0),
            "clamped to the three rows captured above"
        );
        assert!(far.clamped());

        let far_down = painted_shift(target(70.0), &layout, line);
        assert_eq!(far_down.painted, px(-30.0));
        assert!(far_down.clamped());
    }

    #[test]
    fn the_same_row_target_paints_with_the_line_height_of_the_frame() {
        let layout = scrolled_layout(3, 3);
        let before = painted_shift(target(58.5), &layout, px(10.0));
        let after = painted_shift(target(58.5), &layout, px(15.0));
        assert_eq!(before.painted, px(15.0));
        assert_eq!(
            after.painted,
            px(22.5),
            "a font change keeps the rows, not the pixels"
        );
    }

    #[test]
    fn a_side_with_no_captured_row_never_shifts() {
        let line = px(10.0);
        let at_bottom = scrolled_layout(3, 0);
        let shift = painted_shift(target(60.5), &at_bottom, line);
        assert_eq!(shift.painted, px(0.0), "nothing below the live bottom");
        assert!(shift.clamped());
        let nothing_captured = scrolled_layout(0, 0);
        assert_eq!(
            painted_shift(target(59.5), &nothing_captured, line).painted,
            px(0.0)
        );
    }

    #[test]
    fn a_clamped_frame_still_covers_the_whole_grid_height() {
        let line = px(10.0);
        for (above, below, rows_from_top) in [(3, 3, 40.0), (3, 3, 80.0), (5, 2, 52.3)] {
            let layout = scrolled_layout(above, below);
            let shift = painted_shift(target(rows_from_top), &layout, line);
            let offsets: Vec<i32> = overscan_row_offsets(&layout).map(|(_, y)| y).collect();
            let top = offsets.iter().copied().min().unwrap_or(0).min(0);
            let bottom = offsets
                .iter()
                .copied()
                .max()
                .map_or(layout.desired_rows as i32, |y| {
                    (y + 1).max(layout.desired_rows as i32)
                });
            let painted_top = line * top as f32 + shift.painted;
            let painted_bottom = line * bottom as f32 + shift.painted;
            assert!(painted_top <= px(0.0), "{above} {below} {rows_from_top}");
            assert!(
                painted_bottom >= line * layout.desired_rows as f32,
                "{above} {below} {rows_from_top}"
            );
        }
    }

    #[test]
    fn only_a_scrolling_frame_picks_the_contiguous_overscan_rows_on_each_side() {
        let foreground = Color::Named(NamedColor::Foreground);
        let row = |y: i32| OverscanRow {
            viewport_y: y,
            cells: text_row(y, "row", foreground, CellFlags::empty()).into(),
        };
        let rows = [row(-1), row(-2), row(-3), row(-5), row(5), row(6), row(8)];
        let ids = |picked: &[&OverscanRow]| -> Vec<i32> {
            picked.iter().map(|row| row.viewport_y).collect()
        };
        let (above, below) = overscan_rows_to_lay_out(&rows, 5, false);
        assert!(above.is_empty() && below.is_empty());
        let (above, below) = overscan_rows_to_lay_out(&rows, 5, true);
        assert_eq!(ids(&above), vec![-1, -2, -3]);
        assert_eq!(ids(&below), vec![5, 6]);
    }

    fn cached_inputs<'a>(
        cells: Arc<[Cell]>,
        theme: &'a crate::theme::TerminalTheme,
        palette: &'a ThemePalette,
    ) -> LayoutInputs<'a> {
        LayoutInputs {
            cells,
            cursor: None,
            selection_range: None,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme,
            palette,
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: 0.0,
        }
    }

    fn test_colors<'a>(
        theme: &'a crate::theme::TerminalTheme,
        palette: &'a ThemePalette,
    ) -> RenderColors<'a> {
        RenderColors { theme, palette }
    }

    fn cached_test_cells() -> Arc<[Cell]> {
        [
            text_row(0, "first", default_fg(), CellFlags::empty()),
            text_row(1, "second", default_fg(), CellFlags::UNDERLINE),
            text_row(2, "third", default_fg(), CellFlags::empty()),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    #[test]
    fn row_cache_rebuilds_only_changed_rows_across_skipped_publications() {
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let cells = cached_test_cells();
        let mut cache = RowLayoutCache::default();
        let first = layout_from_snapshot_cached(
            cached_inputs(cells.clone(), &theme, &palette),
            &[1; ROWS],
            1,
            &mut cache,
        );
        let mut changed = cells.to_vec();
        changed
            .iter_mut()
            .find(|cell| cell.point.line.0 == 1)
            .unwrap()
            .c = 'X';
        let changed: Arc<[Cell]> = changed.into();
        let mut versions = [1; ROWS];
        versions[1] = 9;
        let second = layout_from_snapshot_cached(
            cached_inputs(changed.clone(), &theme, &palette),
            &versions,
            1,
            &mut cache,
        );
        for row in 0..ROWS {
            assert_eq!(Arc::ptr_eq(&first.rows[row], &second.rows[row]), row != 1);
        }
        let full = layout_from_snapshot(cached_inputs(changed.clone(), &theme, &palette));
        assert_eq!(second.golden_repr(), full.golden_repr());
        assert_eq!(Arc::strong_count(&cells), 1);
        assert_eq!(Arc::strong_count(&changed), 1);
    }

    fn shifted_rows(texts: [&str; ROWS]) -> Arc<[Cell]> {
        texts
            .iter()
            .enumerate()
            .flat_map(|(line, text)| {
                text_row(line as i32, text, default_fg(), CellFlags::UNDERLINE)
            })
            .collect()
    }

    #[test]
    fn row_cache_follows_rows_that_moved_up_a_line() {
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let mut cache = RowLayoutCache::default();
        let first = layout_from_snapshot_cached(
            cached_inputs(
                shifted_rows(["one", "two", "three", "four"]),
                &theme,
                &palette,
            ),
            &[11, 12, 13, 14],
            1,
            &mut cache,
        );
        let cells = shifted_rows(["two", "three", "four", "five"]);
        let second = layout_from_snapshot_cached(
            cached_inputs(cells.clone(), &theme, &palette),
            &[12, 13, 14, 15],
            1,
            &mut cache,
        );
        for row in 0..ROWS - 1 {
            assert!(
                Arc::ptr_eq(&first.rows[row + 1], &second.rows[row]),
                "row {row}"
            );
        }
        assert!(
            !first
                .rows
                .iter()
                .any(|row| Arc::ptr_eq(row, &second.rows[ROWS - 1]))
        );
        let full = layout_from_snapshot(cached_inputs(cells, &theme, &palette));
        assert_eq!(second.golden_repr(), full.golden_repr());
    }

    #[test]
    fn row_cache_keeps_rows_in_place_while_a_selection_is_shown() {
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let selection = Some(SelectionRange {
            start: GridPoint::new(0, 0),
            end: GridPoint::new(1, 2),
            is_block: false,
        });
        let mut cache = RowLayoutCache::default();
        let mut inputs = cached_inputs(
            shifted_rows(["one", "two", "three", "four"]),
            &theme,
            &palette,
        );
        inputs.selection_range = selection;
        let first = layout_from_snapshot_cached(inputs, &[11, 12, 13, 14], 1, &mut cache);
        let cells = shifted_rows(["two", "three", "four", "five"]);
        let mut inputs = cached_inputs(cells.clone(), &theme, &palette);
        inputs.selection_range = selection;
        let second = layout_from_snapshot_cached(inputs, &[12, 13, 14, 15], 1, &mut cache);
        assert!(
            second
                .rows
                .iter()
                .all(|row| !first.rows.iter().any(|old| Arc::ptr_eq(row, old)))
        );
        let mut inputs = cached_inputs(cells, &theme, &palette);
        inputs.selection_range = selection;
        assert_eq!(
            second.golden_repr(),
            layout_from_snapshot(inputs).golden_repr()
        );
    }

    #[test]
    fn row_cache_updates_cursor_and_metadata_without_rebuilding_cells() {
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let cells = cached_test_cells();
        let mut cache = RowLayoutCache::default();
        let first = layout_from_snapshot_cached(
            cached_inputs(cells.clone(), &theme, &palette),
            &[1; ROWS],
            1,
            &mut cache,
        );
        let mut inputs = cached_inputs(cells, &theme, &palette);
        inputs.cursor = Some(cursor_at(3, CursorShape::Beam, None));
        inputs.history_size = 100;
        inputs.exited = Some(0);
        let second = layout_from_snapshot_cached(inputs, &[1; ROWS], 1, &mut cache);
        assert!(
            first
                .rows
                .iter()
                .zip(&second.rows)
                .all(|(first, second)| Arc::ptr_eq(first, second))
        );
        assert_eq!(second.cursor.as_ref().unwrap().col, 3);
        assert_eq!(second.history_size, 100);
        assert_eq!(second.exited, Some(0));
        assert!(second.ime_cursor_bounds.is_some());
    }

    #[test]
    fn row_cache_invalidates_selection_search_geometry_theme_and_scroll() {
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let cells = cached_test_cells();
        let highlight = [SearchHighlight {
            start: GridPoint::new(0, 0),
            end: GridPoint::new(0, 2),
            is_active: true,
        }];
        for scenario in 0..7 {
            let mut cache = RowLayoutCache::default();
            let first = layout_from_snapshot_cached(
                cached_inputs(cells.clone(), &theme, &palette),
                &[1; ROWS],
                1,
                &mut cache,
            );
            let mut inputs = cached_inputs(cells.clone(), &theme, &palette);
            let mut generation = 1;
            match scenario {
                0 => {
                    inputs.selection_range = Some(SelectionRange {
                        start: GridPoint::new(0, 0),
                        end: GridPoint::new(0, 2),
                        is_block: false,
                    })
                }
                1 => inputs.search_highlights = &highlight,
                2 => inputs.dims.cell_width += px(1.0),
                3 => generation = 2,
                4 => inputs.display_offset = 1,
                5 => inputs.desired_cols += 1,
                _ => inputs.minimum_contrast = TEST_MINIMUM_CONTRAST,
            }
            let second = layout_from_snapshot_cached(inputs, &[1; ROWS], generation, &mut cache);
            assert!(
                first
                    .rows
                    .iter()
                    .zip(&second.rows)
                    .all(|(first, second)| !Arc::ptr_eq(first, second)),
                "scenario {scenario}"
            );
        }
    }

    #[test]
    fn row_cache_without_complete_versions_rebuilds_every_row() {
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let cells = cached_test_cells();
        let mut cache = RowLayoutCache::default();
        let first = layout_from_snapshot_cached(
            cached_inputs(cells.clone(), &theme, &palette),
            &[1; ROWS],
            1,
            &mut cache,
        );
        let second = layout_from_snapshot_cached(
            cached_inputs(cells, &theme, &palette),
            &[1],
            1,
            &mut cache,
        );
        assert!(
            first
                .rows
                .iter()
                .zip(&second.rows)
                .all(|(first, second)| !Arc::ptr_eq(first, second))
        );
    }

    fn run_selection_with_visible(
        selection: SelectionRange,
        first_visible_row: i32,
        last_visible_row: i32,
    ) -> LayoutState {
        let theme = crate::theme::paneflow_dark();
        layout_from_snapshot(LayoutInputs {
            cells: Vec::new().into(),
            cursor: None,
            selection_range: Some(selection),
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row,
            last_visible_row,
            dims: test_dims(),
            base_font: test_font(),
            theme: &theme,
            palette: &ThemePalette::from_theme(&theme),
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: TEST_MINIMUM_CONTRAST,
        })
    }

    #[test]
    fn search_highlights_wrapped_matches_with_start_above_viewport() {
        let theme = crate::theme::paneflow_dark();
        let highlights = [SearchHighlight {
            start: GridPoint::new(-3, 7),
            end: GridPoint::new(0, 2),
            is_active: true,
        }];
        let layout = layout_from_snapshot(LayoutInputs {
            cells: Vec::new().into(),
            cursor: None,
            selection_range: None,
            search_highlights: &highlights,
            display_offset: 1,
            history_size: 3,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme: &theme,
            palette: &ThemePalette::from_theme(&theme),
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: TEST_MINIMUM_CONTRAST,
        });
        assert_eq!(layout.search_rects.len(), 2);
        assert_eq!(layout.search_rects[0].line, 0);
        assert_eq!(layout.search_rects[0].col, 0);
        assert_eq!(layout.search_rects[0].num_cols, COLS);
        assert_eq!(layout.search_rects[1].line, 1);
        assert_eq!(layout.search_rects[1].col, 0);
        assert_eq!(layout.search_rects[1].num_cols, 3);
    }

    fn golden_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/terminal/element/golden")
    }

    fn assert_golden(name: &str, state: &LayoutState) {
        assert_golden_text(name, state.golden_repr());
    }

    fn assert_golden_text(name: &str, actual: String) {
        let path = golden_dir().join(format!("{name}.txt"));
        if std::env::var_os("PANEFLOW_BLESS_GOLDEN").is_some() {
            std::fs::create_dir_all(golden_dir()).unwrap();
            std::fs::write(&path, actual.as_bytes()).unwrap();
            return;
        }
        let expected = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "golden '{name}' missing ({e}); regenerate with \
                 PANEFLOW_BLESS_GOLDEN=1 cargo test -p paneflow-app golden_frame"
            )
        });
        let expected = normalize_golden_line_endings(&expected);
        assert_eq!(
            actual, expected,
            "golden '{name}' drifted; if intentional, regenerate with \
             PANEFLOW_BLESS_GOLDEN=1 cargo test -p paneflow-app golden_frame"
        );
    }

    fn normalize_golden_line_endings(text: &str) -> String {
        text.replace("\r\n", "\n")
    }

    #[test]
    fn golden_line_endings_are_checkout_agnostic() {
        assert_eq!(
            normalize_golden_line_endings("runs[1]:\r\n  L0 C0\r\n"),
            "runs[1]:\n  L0 C0\n"
        );
    }

    #[test]
    fn golden_frame_corpus() {
        assert_golden(
            "plain",
            &run(
                text_row(0, "hi", default_fg(), CellFlags::empty()),
                None,
                None,
            ),
        );

        let ansi16 = vec![
            cell(
                0,
                0,
                'R',
                Color::Named(NamedColor::Red),
                default_bg(),
                CellFlags::empty(),
            ),
            cell(
                0,
                1,
                'G',
                Color::Named(NamedColor::Green),
                default_bg(),
                CellFlags::empty(),
            ),
            cell(
                0,
                2,
                'B',
                Color::Named(NamedColor::Blue),
                default_bg(),
                CellFlags::empty(),
            ),
        ];
        assert_golden("ansi16", &run(ansi16, None, None));

        assert_golden(
            "dim",
            &run(text_row(0, "dim", default_fg(), CellFlags::DIM), None, None),
        );

        let inverse = vec![cell(
            0,
            0,
            'x',
            Color::Named(NamedColor::Red),
            Color::Named(NamedColor::Blue),
            CellFlags::INVERSE,
        )];
        assert_golden("inverse", &run(inverse, None, None));

        let indexed = vec![
            cell(
                0,
                0,
                'a',
                Color::Indexed(33),
                default_bg(),
                CellFlags::empty(),
            ),
            cell(
                0,
                1,
                'b',
                Color::Indexed(201),
                default_bg(),
                CellFlags::empty(),
            ),
            cell(
                0,
                2,
                'g',
                Color::Indexed(240),
                default_bg(),
                CellFlags::empty(),
            ),
        ];
        assert_golden("indexed256", &run(indexed, None, None));

        let truecolor = vec![cell(
            0,
            0,
            't',
            Color::Spec(Rgb {
                r: 200,
                g: 100,
                b: 50,
            }),
            default_bg(),
            CellFlags::empty(),
        )];
        assert_golden("truecolor", &run(truecolor, None, None));

        let blocks: Vec<Cell> = "█▀▄▌▙"
            .chars()
            .enumerate()
            .map(|(i, c)| cell(0, i, c, default_fg(), default_bg(), CellFlags::empty()))
            .collect();
        assert_golden("blocks", &run(blocks, None, None));

        let cjk = vec![
            cell(0, 0, '中', default_fg(), default_bg(), CellFlags::WIDE_CHAR),
            cell(
                0,
                1,
                ' ',
                default_fg(),
                default_bg(),
                CellFlags::WIDE_CHAR_SPACER,
            ),
        ];
        assert_golden("cjk_spacer", &run(cjk, None, None));

        let sel = SelectionRange {
            start: GridPoint::new(0, 1),
            end: GridPoint::new(0, 3),
            is_block: false,
        };
        assert_golden(
            "selection",
            &run(
                text_row(0, "selected", default_fg(), CellFlags::empty()),
                None,
                Some(sel),
            ),
        );

        let base = || text_row(0, "ab", default_fg(), CellFlags::empty());
        assert_golden(
            "cursor_block",
            &run(
                base(),
                Some(cursor_at(0, CursorShape::Block, Some('a'))),
                None,
            ),
        );
        assert_golden(
            "cursor_underline",
            &run(
                base(),
                Some(cursor_at(0, CursorShape::Underline, None)),
                None,
            ),
        );
        assert_golden(
            "cursor_beam",
            &run(base(), Some(cursor_at(0, CursorShape::Beam, None)), None),
        );
        assert_golden(
            "cursor_hollow",
            &run(
                base(),
                Some(cursor_at(0, CursorShape::HollowBlock, None)),
                None,
            ),
        );
        assert_golden("cursor_hidden", &run(base(), None, None));

        let apca = vec![cell(
            0,
            0,
            'z',
            Color::Named(NamedColor::Black),
            default_bg(),
            CellFlags::empty(),
        )];
        assert_golden("apca_contrast", &run(apca, None, None));

        let decorated: Vec<Cell> = [
            CellFlags::UNDERLINE,
            CellFlags::DOUBLE_UNDERLINE,
            CellFlags::UNDERCURL,
            CellFlags::DOTTED_UNDERLINE,
            CellFlags::DASHED_UNDERLINE,
            CellFlags::STRIKEOUT,
        ]
        .iter()
        .enumerate()
        .map(|(i, flag)| cell(0, i, 'u', default_fg(), default_bg(), *flag))
        .collect();
        assert_golden("decorations", &run(decorated, None, None));

        let icons: Vec<Cell> = "\u{f09b} a\u{e62b}b\u{ea61}\u{ea61} "
            .chars()
            .enumerate()
            .map(|(i, c)| cell(0, i, c, default_fg(), default_bg(), CellFlags::empty()))
            .collect();
        assert_golden("icons", &run(icons, None, None));

        let sprites: Vec<Cell> = "┣╪┄╭╳▒⣿\u{e0b0}"
            .chars()
            .enumerate()
            .map(|(i, c)| cell(0, i, c, default_fg(), default_bg(), CellFlags::empty()))
            .collect();
        assert_golden("sprites", &run(sprites, None, None));
    }

    #[test]
    fn block_chars_emit_quads_not_runs() {
        let blocks: Vec<Cell> = "█▀▄▌▙"
            .chars()
            .enumerate()
            .map(|(i, c)| cell(0, i, c, default_fg(), default_bg(), CellFlags::empty()))
            .collect();
        let state = run(blocks, None, None);
        assert_eq!(
            state.block_quads().count(),
            6,
            "block chars should map to filled quads"
        );
        assert!(
            state.batched_runs().next().is_none(),
            "block chars must not produce glyph text runs"
        );
    }

    #[test]
    fn block_chars_use_font_glyphs_when_integrated_glyphs_are_disabled() {
        let blocks: Vec<Cell> = "█▀▄▌▙"
            .chars()
            .enumerate()
            .map(|(i, c)| cell(0, i, c, default_fg(), default_bg(), CellFlags::empty()))
            .collect();
        let state = run_with_integrated_glyphs(blocks, None, None, false);

        assert!(
            state.block_quads().next().is_none(),
            "integrated glyphs off must not emit block quads"
        );
        assert_eq!(
            state.batched_runs().count(),
            1,
            "block chars should fall back to one normal glyph run"
        );
    }

    #[test]
    fn codex_box_drawing_chars_emit_paths_not_text_runs() {
        let boxes: Vec<Cell> = "╭──╮│┌┼┐╰──╯"
            .chars()
            .enumerate()
            .map(|(i, c)| cell(0, i, c, default_fg(), default_bg(), CellFlags::empty()))
            .collect();
        let state = run(boxes, None, None);

        assert_eq!(state.sprites().count(), 12);
        assert!(
            state.batched_runs().next().is_none(),
            "integrated box drawing must not use font glyphs"
        );
    }

    #[test]
    fn box_drawing_uses_font_glyphs_when_integrated_glyphs_are_disabled() {
        let boxes: Vec<Cell> = "╭─╮│╰─╯"
            .chars()
            .enumerate()
            .map(|(i, c)| cell(0, i, c, default_fg(), default_bg(), CellFlags::empty()))
            .collect();
        let state = run_with_integrated_glyphs(boxes, None, None, false);

        assert!(state.sprites().next().is_none());
        assert_eq!(state.batched_runs().count(), 1);
    }

    #[test]
    fn underline_styles_are_distinct_decorations() {
        let flags = [
            CellFlags::UNDERLINE,
            CellFlags::DOUBLE_UNDERLINE,
            CellFlags::UNDERCURL,
            CellFlags::DOTTED_UNDERLINE,
            CellFlags::DASHED_UNDERLINE,
            CellFlags::STRIKEOUT,
        ];
        let cells: Vec<Cell> = flags
            .iter()
            .enumerate()
            .map(|(i, flag)| cell(0, i, 'a', default_fg(), default_bg(), *flag))
            .collect();
        let state = run(cells, None, None);
        let kinds: Vec<DecorationKind> = state.decorations().map(|d| d.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DecorationKind::Underline(UnderlineKind::Single),
                DecorationKind::Underline(UnderlineKind::Double),
                DecorationKind::Underline(UnderlineKind::Curly),
                DecorationKind::Underline(UnderlineKind::Dotted),
                DecorationKind::Underline(UnderlineKind::Dashed),
                DecorationKind::Strikethrough,
            ]
        );
        for (i, d) in state.decorations().enumerate() {
            assert_eq!((d.line, d.col_start, d.num_cols), (0, i, 1));
        }
        assert_eq!(state.batched_runs().count(), 1);
    }

    #[test]
    fn an_underline_runs_unbroken_across_the_spaces_between_words() {
        let words = text_row(0, "ab  cd", default_fg(), CellFlags::UNDERCURL);
        let state = run(words, None, None);
        let spans: Vec<(DecorationKind, usize, usize)> = state
            .decorations()
            .map(|d| (d.kind, d.col_start, d.num_cols))
            .collect();
        assert_eq!(
            spans,
            vec![(DecorationKind::Underline(UnderlineKind::Curly), 0, 6)]
        );

        let struck = text_row(0, "a b", default_fg(), CellFlags::STRIKEOUT);
        let state = run(struck, None, None);
        let spans: Vec<(DecorationKind, usize, usize)> = state
            .decorations()
            .map(|d| (d.kind, d.col_start, d.num_cols))
            .collect();
        assert_eq!(spans, vec![(DecorationKind::Strikethrough, 0, 3)]);
    }

    #[test]
    fn hyperlink_cells_get_a_single_underline() {
        let mut link = cell(0, 0, 'x', default_fg(), default_bg(), CellFlags::empty());
        link.hyperlink = true;
        let state = run(vec![link], None, None);
        assert_eq!(state.decorations().count(), 1);
        assert_eq!(
            state.decorations().next().unwrap().kind,
            DecorationKind::Underline(UnderlineKind::Single)
        );
    }

    #[test]
    fn nerd_font_icon_spans_two_cells_only_before_an_empty_cell() {
        let icon = '\u{f09b}';
        let row = |text: &str| -> Vec<Cell> {
            text.chars()
                .enumerate()
                .map(|(i, c)| cell(0, i, c, default_fg(), default_bg(), CellFlags::empty()))
                .collect()
        };
        let state = run(row(&format!("{icon} ab")), None, None);
        assert_eq!(state.symbols().count(), 1);
        assert_eq!(
            (
                state.symbols().next().unwrap().col,
                state.symbols().next().unwrap().span
            ),
            (0, 2)
        );
        assert_eq!(
            state.batched_runs().count(),
            1,
            "text after the icon still shapes"
        );

        let state = run(row(&format!("{icon}ab")), None, None);
        assert_eq!(state.symbols().next().unwrap().span, 1);

        let state = run(row(&format!("{icon}{icon} ")), None, None);
        assert_eq!(state.symbols().count(), 2);
        assert_eq!(state.symbols().next().unwrap().span, 1);
        assert_eq!(state.symbols().nth(1).unwrap().span, 1);

        let mut last = row(&" ".repeat(COLS));
        last[COLS - 1].c = icon;
        let state = run(last, None, None);
        assert_eq!(state.symbols().next().unwrap().span, 1);

        let state = run_with_integrated_glyphs(row(&format!("{icon} ab")), None, None, false);
        assert!(state.symbols().next().is_none());
        assert_eq!(state.batched_runs().count(), 2);
    }

    #[test]
    fn sprites_cover_heavy_double_shade_braille_and_powerline() {
        let text = "━║╌╭╳░⣿\u{e0b0}";
        let cells: Vec<Cell> = text
            .chars()
            .enumerate()
            .map(|(i, c)| cell(0, i, c, default_fg(), default_bg(), CellFlags::empty()))
            .collect();
        let state = run(cells, None, None);
        assert_eq!(state.sprites().count(), 8);
        assert!(state.batched_runs().next().is_none());
        assert!(matches!(
            state.sprites().nth(5).unwrap().sprite,
            Sprite::Shade(_)
        ));
        assert!(matches!(
            state.sprites().nth(6).unwrap().sprite,
            Sprite::Braille(0xff)
        ));
    }

    #[test]
    fn dim_halves_the_foreground_alpha() {
        let state = run(text_row(0, "dim", default_fg(), CellFlags::DIM), None, None);
        let bright = run(
            text_row(0, "dim", default_fg(), CellFlags::empty()),
            None,
            None,
        );
        assert!(
            (state.batched_runs().next().unwrap().color.a
                - bright.batched_runs().next().unwrap().color.a * 0.5)
                .abs()
                < 1e-6
        );
    }

    #[test]
    fn contrast_floor_off_leaves_theme_colors_untouched() {
        let theme = crate::theme::paneflow_dark();
        let low = Color::Named(NamedColor::Black);
        let cells = vec![cell(0, 0, 'a', low, default_bg(), CellFlags::empty())];
        let state = layout_from_snapshot(LayoutInputs {
            cells: cells.into(),
            cursor: None,
            selection_range: None,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme: &theme,
            palette: &ThemePalette::from_theme(&theme),
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: 0.0,
        });
        assert_eq!(
            state.batched_runs().next().unwrap().color,
            convert_color(low, &theme, &ThemePalette::from_theme(&theme))
        );
    }

    #[test]
    fn shell_cursor_is_hidden_when_scrolled_away_from_live_edge() {
        let theme = crate::theme::paneflow_dark();
        let state = layout_from_snapshot(LayoutInputs {
            cells: text_row(0, "history", default_fg(), CellFlags::empty()).into(),
            cursor: Some(cursor_at_line(3, 0, CursorShape::Block, None)),
            selection_range: None,
            search_highlights: &[],
            display_offset: 2,
            history_size: 10,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme: &theme,
            palette: &ThemePalette::from_theme(&theme),
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: 0.0,
        });

        assert!(
            state.cursor.is_none(),
            "live cursor must not float over scrollback"
        );
        assert!(
            state.ime_cursor_bounds.is_none(),
            "IME bounds should disappear with the hidden live cursor"
        );
    }

    #[test]
    fn unfocused_terminal_hides_live_cursor() {
        let cursor = renderable_cursor_at(0, CursorShape::Block, 'a');
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);

        assert!(
            cursor_from_content(
                cursor,
                true,
                white(),
                CursorShape::Block,
                test_colors(&theme, &palette)
            )
            .is_some(),
            "focused terminals should keep the live cursor"
        );
        assert!(
            cursor_from_content(
                cursor,
                false,
                white(),
                CursorShape::Block,
                test_colors(&theme, &palette)
            )
            .is_none(),
            "unfocused terminals must not paint a hollow cursor outline"
        );
    }

    #[test]
    fn configured_custom_cursor_shapes_override_native_fallbacks() {
        let block_cursor = renderable_cursor_at(0, CursorShape::Block, 'a');
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let vintage = cursor_from_content(
            block_cursor,
            true,
            white(),
            CursorShape::Vintage,
            test_colors(&theme, &palette),
        )
        .unwrap();
        assert_eq!(vintage.shape, CursorShape::Vintage);
        assert!(
            vintage.text.is_none(),
            "vintage cursor should not use block inverse text"
        );

        let underline_cursor = renderable_cursor_at(0, CursorShape::Underline, 'a');
        let double = cursor_from_content(
            underline_cursor,
            true,
            white(),
            CursorShape::DoubleUnderline,
            test_colors(&theme, &palette),
        )
        .unwrap();
        assert_eq!(double.shape, CursorShape::DoubleUnderline);
    }

    #[test]
    fn block_cursor_carries_cell_background_for_inverse_text() {
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let explicit_bg = Color::Spec(Rgb {
            r: 12,
            g: 34,
            b: 56,
        });
        let mut cursor = renderable_cursor_at(0, CursorShape::Block, 'x');
        cursor.bg = explicit_bg;

        let info = cursor_from_content(
            cursor,
            true,
            white(),
            CursorShape::Block,
            test_colors(&theme, &palette),
        )
        .expect("cursor visible");
        assert_eq!(
            info.text_color,
            cursor_glyph_color(rgb_to_hsla(12, 34, 56), white(), &theme)
        );

        let mut inverse = renderable_cursor_at(0, CursorShape::Block, 'x');
        inverse.fg = Color::Spec(Rgb { r: 90, g: 8, b: 7 });
        inverse.flags = CellFlags::INVERSE;
        let info = cursor_from_content(
            inverse,
            true,
            white(),
            CursorShape::Block,
            test_colors(&theme, &palette),
        )
        .expect("cursor visible");
        assert_eq!(
            info.text_color,
            cursor_glyph_color(rgb_to_hsla(90, 8, 7), white(), &theme)
        );

        let transparent = renderable_cursor_at(0, CursorShape::Block, 'x');
        let info = cursor_from_content(
            transparent,
            true,
            white(),
            CursorShape::Block,
            test_colors(&theme, &palette),
        )
        .expect("cursor visible");
        assert_eq!(
            info.text_color,
            cursor_glyph_color(theme.ansi_background, white(), &theme)
        );
    }

    #[test]
    fn the_glyph_under_a_block_cursor_stays_legible_on_light_themes() {
        for (label, theme) in [
            ("Vercel Light", crate::theme::theme_by_name("Vercel Light")),
            (
                "Tailwind Light",
                crate::theme::theme_by_name("Tailwind Light"),
            ),
        ] {
            let theme = theme.expect("bundled light theme");
            let palette = ThemePalette::from_theme(&theme);
            for cursor in [
                renderable_cursor_at(0, CursorShape::Block, 'x'),
                RenderableCursor {
                    flags: CellFlags::INVERSE,
                    ..renderable_cursor_at(0, CursorShape::Block, 'x')
                },
            ] {
                let info = cursor_from_content(
                    cursor,
                    true,
                    theme.cursor,
                    CursorShape::Block,
                    test_colors(&theme, &palette),
                )
                .expect("cursor visible");
                let lc = color::apca_contrast(info.text_color, theme.cursor).abs();
                assert!(
                    lc >= CURSOR_GLYPH_MIN_APCA_CONTRAST,
                    "{label}: glyph Lc {lc} under the block cursor"
                );
            }
        }
    }

    #[test]
    fn the_placeholder_grid_paints_no_opaque_background() {
        let placeholder = crate::terminal::ghostty_session::blank_content(COLS, ROWS);
        let state = run(placeholder.cells.to_vec(), None, None);

        let covered: usize = state
            .rects
            .iter()
            .filter(|rect| rect.color.a > 0.0)
            .map(|rect| rect.num_lines * rect.num_cols)
            .sum();
        assert_eq!(
            covered, 0,
            "the grid shown before the first engine frame must let the pane background through"
        );
    }

    #[test]
    fn mouse_selection_renders_without_endpoint_markers() {
        let selection = SelectionRange {
            start: GridPoint::new(0, 1),
            end: GridPoint::new(0, 3),
            is_block: false,
        };
        let state = run(
            text_row(
                0,
                "abcdef",
                default_fg(),
                CellFlags::BOLD | CellFlags::ITALIC,
            ),
            None,
            Some(selection),
        );

        assert!(
            !state.selection_rects.is_empty(),
            "mouse selection should still paint the highlight"
        );
        assert!(
            state.cursor.is_none(),
            "mouse selection should hide the terminal cursor while dragging"
        );
    }

    #[test]
    fn wide_char_spacer_is_skipped() {
        let cjk = vec![
            cell(0, 0, '中', default_fg(), default_bg(), CellFlags::WIDE_CHAR),
            cell(
                0,
                1,
                ' ',
                default_fg(),
                default_bg(),
                CellFlags::WIDE_CHAR_SPACER,
            ),
        ];
        let state = run(cjk, None, None);
        assert_eq!(
            state.batched_runs().count(),
            1,
            "only the wide glyph produces a run"
        );
        assert_eq!(state.batched_runs().next().unwrap().text, "中");
    }

    #[test]
    fn a_run_records_the_column_of_every_character() {
        let row = vec![
            cell(0, 0, '中', default_fg(), default_bg(), CellFlags::WIDE_CHAR),
            cell(
                0,
                1,
                ' ',
                default_fg(),
                default_bg(),
                CellFlags::WIDE_CHAR_SPACER,
            ),
            cell(0, 2, 'a', default_fg(), default_bg(), CellFlags::empty()),
            cell(
                0,
                3,
                '\u{202F}',
                default_fg(),
                default_bg(),
                CellFlags::empty(),
            ),
            cell(0, 4, '0', default_fg(), default_bg(), CellFlags::empty()),
        ];
        let state = run(row, None, None);
        let runs: Vec<_> = state.batched_runs().collect();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "中a\u{202F}0");
        assert_eq!(
            *runs[0].cells,
            [
                RunCell { byte: 0, col: 0 },
                RunCell { byte: 3, col: 2 },
                RunCell { byte: 4, col: 3 },
                RunCell { byte: 7, col: 4 },
            ]
        );
    }

    #[test]
    fn a_wide_character_late_in_a_run_records_the_columns_before_it() {
        let row = vec![
            cell(0, 0, 'a', default_fg(), default_bg(), CellFlags::empty()),
            cell(
                0,
                1,
                '\u{e9}',
                default_fg(),
                default_bg(),
                CellFlags::empty(),
            ),
            cell(0, 2, '中', default_fg(), default_bg(), CellFlags::WIDE_CHAR),
            cell(
                0,
                3,
                ' ',
                default_fg(),
                default_bg(),
                CellFlags::WIDE_CHAR_SPACER,
            ),
            cell(0, 4, 'b', default_fg(), default_bg(), CellFlags::empty()),
        ];
        let state = run(row, None, None);
        let runs: Vec<_> = state.batched_runs().collect();
        assert_eq!(runs.len(), 1);
        assert_eq!(
            *runs[0].cells,
            [
                RunCell { byte: 0, col: 0 },
                RunCell { byte: 1, col: 1 },
                RunCell { byte: 3, col: 2 },
                RunCell { byte: 6, col: 4 },
            ]
        );
    }

    #[test]
    fn a_run_of_single_cell_characters_stores_no_columns() {
        let row = ['8', '\u{202F}', '0', '\u{e9}']
            .into_iter()
            .enumerate()
            .map(|(col, c)| cell(0, col, c, default_fg(), default_bg(), CellFlags::empty()))
            .collect();
        let state = run(row, None, None);
        let runs: Vec<_> = state.batched_runs().collect();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "8\u{202F}0\u{e9}");
        assert!(runs[0].cells.is_empty());
    }

    #[test]
    fn viewport_cull_drops_offscreen_rows() {
        let theme = crate::theme::paneflow_dark();
        let cells = vec![
            cell(0, 0, 'a', default_fg(), default_bg(), CellFlags::empty()),
            cell(2, 0, 'b', default_fg(), default_bg(), CellFlags::empty()),
        ];
        let state = layout_from_snapshot(LayoutInputs {
            cells: cells.into(),
            cursor: None,
            selection_range: None,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: 1,
            dims: test_dims(),
            base_font: test_font(),
            theme: &theme,
            palette: &ThemePalette::from_theme(&theme),
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: 0.0,
        });
        assert_eq!(state.batched_runs().count(), 1, "row 2 is culled");
        assert_eq!(state.batched_runs().next().unwrap().text, "a");
    }

    #[test]
    fn selection_rects_are_culled_to_visible_rows() {
        let selection = SelectionRange {
            start: GridPoint::new(0, 0),
            end: GridPoint::new(5, 2),
            is_block: false,
        };
        let state = run_selection_with_visible(selection, 2, 4);

        let lines: Vec<i32> = state.selection_rects.iter().map(|rect| rect.line).collect();
        assert_eq!(lines, vec![2, 3]);
    }

    #[test]
    fn reversed_linear_selection_rects_are_normalized() {
        let selection = SelectionRange {
            start: GridPoint::new(2, 3),
            end: GridPoint::new(0, 1),
            is_block: false,
        };
        let state = run_selection_with_visible(selection, 0, ROWS as i32);

        assert_eq!(state.selection_rects.len(), 3);
        assert_eq!(state.selection_rects[0].line, 0);
        assert_eq!(state.selection_rects[0].col, 1);
        assert_eq!(state.selection_rects[1].line, 1);
        assert_eq!(state.selection_rects[1].col, 0);
        assert_eq!(state.selection_rects[1].num_cols, COLS);
        assert_eq!(state.selection_rects[2].line, 2);
        assert_eq!(state.selection_rects[2].col, 0);
        assert_eq!(state.selection_rects[2].num_cols, 4);
    }

    #[test]
    fn terminal_material_makes_default_backgrounds_transparent_only() {
        let theme = crate::theme::paneflow_dark();
        let cells = vec![
            cell(0, 0, 'a', default_fg(), default_bg(), CellFlags::empty()),
            cell(
                0,
                1,
                'b',
                default_fg(),
                Color::Named(NamedColor::Blue),
                CellFlags::empty(),
            ),
        ];
        let state = layout_from_snapshot(LayoutInputs {
            cells: cells.into(),
            cursor: None,
            selection_range: None,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme: &theme,
            palette: &ThemePalette::from_theme(&theme),
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: 0.0,
        });

        assert_eq!(state.background_color.a, 0.0);
        assert!(
            state.rects.iter().any(|rect| rect.color.a == 0.0),
            "default background cells should be transparent"
        );
        assert_eq!(state.ime_text_color, theme.foreground);
        assert_eq!(state.ime_background.a, 1.0);
        assert_eq!(
            (
                state.ime_background.h,
                state.ime_background.s,
                state.ime_background.l
            ),
            (theme.background.h, theme.background.s, theme.background.l)
        );
        assert!(
            state.rects.iter().any(|rect| rect.color.a > 0.0),
            "explicit ANSI backgrounds must remain painted"
        );
    }

    #[test]
    fn terminal_panel_grays_match_sidebar_card_surface() {
        let theme = crate::theme::paneflow_dark();
        let card_bg = codex_panel_background_for_terminal(&theme);
        assert_ne!(
            card_bg,
            crate::theme::ui_colors_with(&theme).subtle,
            "dark terminal panels should not collapse back to Codex's #2a2a2a input fill"
        );
        let cells = vec![
            cell(
                0,
                0,
                'a',
                default_fg(),
                Color::Named(NamedColor::BrightBlack),
                CellFlags::empty(),
            ),
            cell(
                0,
                1,
                'b',
                default_fg(),
                Color::Indexed(236),
                CellFlags::empty(),
            ),
            cell(
                0,
                2,
                'c',
                default_fg(),
                Color::Spec(Rgb {
                    r: 42,
                    g: 42,
                    b: 42,
                }),
                CellFlags::empty(),
            ),
            cell(
                0,
                3,
                'd',
                default_fg(),
                Color::Spec(Rgb {
                    r: 48,
                    g: 48,
                    b: 48,
                }),
                CellFlags::empty(),
            ),
        ];
        let state = layout_from_snapshot(LayoutInputs {
            cells: cells.into(),
            cursor: None,
            selection_range: None,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme: &theme,
            palette: &ThemePalette::from_theme(&theme),
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: 0.0,
        });

        assert!(
            state.rects.iter().all(|rect| rect.color == card_bg),
            "neutral panel backgrounds should align with the Codex panel color"
        );
    }

    fn run_with_contrast(
        cells: Vec<Cell>,
        theme: &crate::theme::TerminalTheme,
        minimum_contrast: f32,
    ) -> LayoutState {
        let palette = ThemePalette::from_theme(theme);
        layout_from_snapshot(LayoutInputs {
            cells: cells.into(),
            cursor: None,
            selection_range: None,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme,
            palette: &palette,
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: false,
            color_emoji_enabled: true,
            minimum_contrast,
        })
    }

    fn only_run_color(state: &LayoutState) -> Hsla {
        state
            .batched_runs()
            .next()
            .expect("the fixture must lay out one run")
            .color
    }

    fn pale_spec() -> Color {
        Color::Spec(Rgb {
            r: 255,
            g: 245,
            b: 190,
        })
    }

    fn default_background_color(theme: &crate::theme::TerminalTheme) -> Hsla {
        let palette = ThemePalette::from_theme(theme);
        terminal_panel_background(
            default_bg(),
            convert_color(default_bg(), theme, &palette),
            theme,
        )
    }

    #[test]
    fn truecolor_and_indexed_foregrounds_are_corrected() {
        let theme = corpus_theme("Paneflow Light");
        let bg = default_background_color(&theme);
        let mut moved = 0usize;
        for source in [pale_spec(), Color::Indexed(230)] {
            let _ = color::take_correction_calls();
            let cells = text_row(0, "owner", source, CellFlags::empty());
            let uncorrected = only_run_color(&run_with_contrast(cells.clone(), &theme, 0.0));
            assert_eq!(
                color::take_correction_calls(),
                0,
                "{source:?}: a zero threshold must call no correction"
            );

            let corrected = only_run_color(&run_with_contrast(cells, &theme, 60.0));
            assert!(
                color::take_correction_calls() > 0,
                "{source:?}: the correction must run on a program-chosen color"
            );
            let lc = apca_contrast(corrected, bg).abs();
            assert!(
                lc >= 60.0,
                "{source:?}: the corrected foreground must reach the threshold, Lc {lc:.1}"
            );
            if apca_contrast(uncorrected, bg).abs() < 60.0 {
                moved += 1;
                assert_ne!(
                    (corrected.h, corrected.s, corrected.l),
                    (uncorrected.h, uncorrected.s, uncorrected.l),
                    "{source:?}: an illegible foreground must move"
                );
            }
        }
        assert!(
            moved > 0,
            "at least one fixture must start below the threshold for this test to mean anything"
        );
    }

    #[test]
    fn the_themes_own_colors_are_never_corrected() {
        let theme = corpus_theme("Paneflow Dark");
        let mut sources = vec![
            Color::Named(NamedColor::Red),
            Color::Named(NamedColor::Blue),
            Color::Named(NamedColor::Magenta),
            Color::Named(NamedColor::Foreground),
        ];
        sources.extend((0u8..16).map(Color::Indexed));
        for source in sources {
            let _ = color::take_correction_calls();
            let cells = text_row(0, "theme", source, CellFlags::empty());
            let corrected = only_run_color(&run_with_contrast(cells.clone(), &theme, 90.0));
            assert_eq!(
                color::take_correction_calls(),
                0,
                "{source:?}: the theme's own colors must never reach the correction"
            );
            let uncorrected = only_run_color(&run_with_contrast(cells, &theme, 0.0));
            assert_eq!(
                (corrected.h, corrected.s, corrected.l, corrected.a),
                (uncorrected.h, uncorrected.s, uncorrected.l, uncorrected.a),
                "{source:?}: the theme's own colors must render identically at any threshold"
            );
        }
    }

    #[test]
    fn a_foreground_equal_to_its_background_is_left_untouched() {
        let theme = corpus_theme("Paneflow Light");
        let spec = pale_spec();
        let cells: Vec<Cell> = "shape"
            .chars()
            .enumerate()
            .map(|(col, c)| cell(0, col, c, spec, spec, CellFlags::empty()))
            .collect();
        let _ = color::take_correction_calls();
        let corrected = only_run_color(&run_with_contrast(cells.clone(), &theme, 90.0));
        assert_eq!(
            color::take_correction_calls(),
            0,
            "a cell drawn in its own background color must never be corrected"
        );
        let untouched = only_run_color(&run_with_contrast(cells, &theme, 0.0));
        assert_eq!(corrected, untouched);
    }

    #[test]
    fn a_decorative_codepoint_is_never_corrected() {
        let theme = corpus_theme("Paneflow Light");
        let spec = pale_spec();
        let cells: Vec<Cell> = "\u{2500}\u{2591}\u{2801}"
            .chars()
            .enumerate()
            .map(|(col, c)| cell(0, col, c, spec, default_bg(), CellFlags::empty()))
            .collect();
        let _ = color::take_correction_calls();
        let state = run_with_contrast(cells.clone(), &theme, 90.0);
        assert_eq!(
            color::take_correction_calls(),
            0,
            "decorative glyphs must never reach the correction"
        );
        let uncorrected = run_with_contrast(cells, &theme, 0.0);
        let corrected_colors: Vec<Hsla> = state.batched_runs().map(|run| run.color).collect();
        let plain_colors: Vec<Hsla> = uncorrected.batched_runs().map(|run| run.color).collect();
        assert_eq!(corrected_colors, plain_colors);
    }

    #[test]
    fn dim_halves_the_alpha_after_the_correction() {
        let theme = corpus_theme("Paneflow Light");
        let spec = pale_spec();
        let opaque = only_run_color(&run_with_contrast(
            text_row(0, "dim", spec, CellFlags::empty()),
            &theme,
            60.0,
        ));
        let dimmed = only_run_color(&run_with_contrast(
            text_row(0, "dim", spec, CellFlags::DIM),
            &theme,
            60.0,
        ));
        assert_eq!(
            (dimmed.h, dimmed.s, dimmed.l),
            (opaque.h, opaque.s, opaque.l),
            "the correction must run on the opaque color"
        );
        assert!(
            (dimmed.a - opaque.a * 0.5).abs() < 1e-6,
            "dim text must stay dim, alpha {}",
            dimmed.a
        );
    }

    #[test]
    fn the_decorative_ranges_cover_every_ghostty_graphics_block() {
        let ranges: &[(&str, u32, u32)] = &[
            ("Box Drawing", 0x2500, 0x257F),
            ("Block Elements", 0x2580, 0x259F),
            ("Geometric Shapes", 0x25A0, 0x25FF),
            ("Braille Patterns", 0x2800, 0x28FF),
            ("Powerline (Private Use)", 0xE0B0, 0xE0D7),
            ("Symbols for Legacy Computing Supplement", 0x1CC00, 0x1CEBF),
            ("Symbols for Legacy Computing", 0x1FB00, 0x1FBFF),
        ];
        for (block, first, last) in ranges {
            for codepoint in [*first, (first + last) / 2, *last] {
                let ch = char::from_u32(codepoint)
                    .unwrap_or_else(|| panic!("{block}: U+{codepoint:04X} must be a char"));
                assert!(
                    is_decorative_character(ch),
                    "{block}: U+{codepoint:04X} must be decorative"
                );
            }
        }
        for ch in ['a', 'Z', '0', '\u{4E2D}', '\u{00E9}', ' ', '\u{2713}'] {
            assert!(
                !is_decorative_character(ch),
                "{ch:?} is text, not a graphics element"
            );
        }
    }

    const WIDE_COLS: usize = 220;

    fn run_wide(
        cells: Vec<Cell>,
        theme: &crate::theme::TerminalTheme,
        minimum_contrast: f32,
        selection: Option<SelectionRange>,
        highlights: &[SearchHighlight],
    ) -> LayoutState {
        let palette = ThemePalette::from_theme(theme);
        layout_from_snapshot(LayoutInputs {
            cells: cells.into(),
            cursor: None,
            selection_range: selection,
            search_highlights: highlights,
            display_offset: 0,
            history_size: 0,
            desired_cols: WIDE_COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme,
            palette: &palette,
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: false,
            color_emoji_enabled: true,
            minimum_contrast,
        })
    }

    fn run_texts(state: &LayoutState) -> Vec<String> {
        state
            .batched_runs()
            .map(|run| run.text.to_string())
            .collect()
    }

    #[test]
    fn a_single_color_line_is_corrected_once_for_the_whole_run() {
        let theme = corpus_theme("Paneflow Light");
        let cells = text_row(0, &"x".repeat(WIDE_COLS), pale_spec(), CellFlags::empty());
        let _ = color::take_correction_calls();
        let state = run_wide(cells, &theme, 60.0, None, &[]);
        assert_eq!(
            color::take_correction_calls(),
            1,
            "a 220-column single-color line must cost one correction"
        );
        let runs: Vec<_> = state.batched_runs().collect();
        assert_eq!(runs.len(), 1, "the line must batch into a single run");
        assert_eq!(runs[0].text.chars().count(), WIDE_COLS);
    }

    #[test]
    fn a_decorative_glyph_forms_its_own_uncorrected_run_between_corrected_neighbors() {
        let theme = corpus_theme("Paneflow Light");
        let palette = ThemePalette::from_theme(&theme);
        let uncorrected = convert_color(pale_spec(), &theme, &palette);
        let cells = text_row(0, "ab\u{2592}cd", pale_spec(), CellFlags::empty());
        let _ = color::take_correction_calls();
        let state = run_wide(cells, &theme, 60.0, None, &[]);
        assert_eq!(
            color::take_correction_calls(),
            1,
            "the neighbors of a decorative cell must share one correction"
        );
        let runs: Vec<_> = state.batched_runs().collect();
        assert_eq!(run_texts(&state), ["ab", "\u{2592}", "cd"]);
        assert_eq!(runs[1].color, uncorrected, "the decorative cell is spared");
        assert_ne!(runs[0].color, uncorrected, "its neighbors are corrected");
        assert_eq!(runs[0].color, runs[2].color);
    }

    #[test]
    fn a_dim_cell_splits_the_run_so_alpha_stays_per_cell() {
        let theme = corpus_theme("Paneflow Light");
        let mut cells = Vec::new();
        for (col, c) in "abcde".chars().enumerate() {
            let flags = if col == 2 {
                CellFlags::DIM
            } else {
                CellFlags::empty()
            };
            cells.push(cell(0, col, c, pale_spec(), default_bg(), flags));
        }
        let _ = color::take_correction_calls();
        let state = run_wide(cells, &theme, 60.0, None, &[]);
        assert_eq!(
            color::take_correction_calls(),
            1,
            "a dim cell reuses the run's correction"
        );
        let runs: Vec<_> = state.batched_runs().collect();
        assert_eq!(run_texts(&state), ["ab", "c", "de"]);
        assert_eq!(runs[1].color.a, runs[0].color.a * 0.5);
        assert_eq!(
            (runs[1].color.h, runs[1].color.s, runs[1].color.l),
            (runs[0].color.h, runs[0].color.s, runs[0].color.l)
        );
    }

    #[test]
    fn a_selected_run_keeps_the_selection_foreground_and_is_never_corrected() {
        let theme = corpus_theme("Paneflow Light");
        let cells = text_row(0, "owner", pale_spec(), CellFlags::empty());
        let selection = SelectionRange {
            start: GridPoint::new(0, 0),
            end: GridPoint::new(0, 4),
            is_block: false,
        };
        let _ = color::take_correction_calls();
        let state = run_wide(cells, &theme, 60.0, Some(selection), &[]);
        assert_eq!(
            color::take_correction_calls(),
            0,
            "a fully selected run must not pay for a correction"
        );
        let runs: Vec<_> = state.batched_runs().collect();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].color, theme.selection_foreground);
    }

    #[test]
    fn a_search_match_splits_the_run_and_keeps_the_search_foreground() {
        let theme = corpus_theme("Paneflow Light");
        let cells = text_row(0, "owner", pale_spec(), CellFlags::empty());
        let highlights = [SearchHighlight {
            start: GridPoint::new(0, 0),
            end: GridPoint::new(0, 1),
            is_active: true,
        }];
        let _ = color::take_correction_calls();
        let state = run_wide(cells, &theme, 60.0, None, &highlights);
        assert_eq!(
            color::take_correction_calls(),
            1,
            "only the uncovered tail of the run is corrected"
        );
        let runs: Vec<_> = state.batched_runs().collect();
        assert_eq!(run_texts(&state), ["ow", "ner"]);
        assert_eq!(
            runs[0].color,
            Hsla {
                h: 0.0,
                s: 0.0,
                l: 0.1,
                a: 1.0,
            },
            "the highlighted segment keeps the search foreground"
        );
        assert_ne!(runs[1].color, runs[0].color);
    }

    const CORPUS_COLS: usize = 80;
    const CORPUS_ROWS: usize = 16;
    const CORPUS_FIXTURES: &[&str] =
        &["lsd-la.ansi", "btop.ansi", "lazygit.ansi", "agent-cli.ansi"];
    const CORPUS_TIER: f32 = 45.0;

    fn corpus_fixture_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/contrast")
    }

    fn corpus_stream(name: &str) -> Vec<u8> {
        let path = corpus_fixture_dir().join(name);
        let raw = std::fs::read(&path).unwrap_or_else(|error| {
            panic!(
                "contrast corpus fixture {} could not be read: {error}",
                path.display()
            )
        });
        assert!(
            !raw.is_empty(),
            "contrast corpus fixture {} is empty",
            path.display()
        );
        let mut stream = Vec::with_capacity(raw.len() + 64);
        for byte in raw {
            match byte {
                b'\r' => {}
                b'\n' => stream.extend_from_slice(b"\r\n"),
                other => stream.push(other),
            }
        }
        stream
    }

    fn corpus_content(name: &str) -> Content {
        let size = ghostty::WindowSize::new(CORPUS_COLS, CORPUS_ROWS, 8, 16)
            .expect("the corpus grid is valid");
        let mut terminal =
            ghostty::DisplayTerminal::new(size, 256, ghostty::TerminalAppearance::default())
                .expect("libghostty must initialize");
        terminal
            .feed(&corpus_stream(name))
            .expect("the corpus fixture must parse");
        let snapshot = terminal
            .snapshot()
            .expect("the corpus snapshot must succeed");
        crate::terminal::ghostty_session::CellMirror::default().publish(snapshot)
    }

    fn corpus_layout(
        content: &Content,
        theme: &crate::theme::TerminalTheme,
        palette: &ThemePalette,
        minimum_contrast: f32,
    ) -> LayoutState {
        layout_from_snapshot(LayoutInputs {
            cells: content.cells.clone(),
            cursor: None,
            selection_range: None,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: CORPUS_COLS,
            desired_rows: CORPUS_ROWS,
            first_visible_row: 0,
            last_visible_row: CORPUS_ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme,
            palette,
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast,
        })
    }

    #[test]
    fn an_sgr_58_underline_color_paints_the_underline_and_resets_to_the_foreground() {
        let size = ghostty::WindowSize::new(CORPUS_COLS, CORPUS_ROWS, 8, 16)
            .expect("the corpus grid is valid");
        let mut terminal =
            ghostty::DisplayTerminal::new(size, 256, ghostty::TerminalAppearance::default())
                .expect("libghostty must initialize");
        terminal
            .feed(b"\x1b[4:3;58:2::255:0:0mred curl\x1b[59m plain\x1b[0m \x1b[4;58;5;4mblue\x1b[0m")
            .expect("the underline color fixture must parse");
        let content = crate::terminal::ghostty_session::CellMirror::default()
            .publish(terminal.snapshot().expect("the snapshot must succeed"));
        let theme = crate::theme::paneflow_dark();
        let palette = ThemePalette::from_theme(&theme);
        let state = corpus_layout(&content, &theme, &palette, 0.0);
        let foreground = state
            .batched_runs()
            .next()
            .expect("the fixture prints text")
            .color;
        let red = convert_color(Color::Spec(Rgb { r: 255, g: 0, b: 0 }), &theme, &palette);
        let spans: Vec<(DecorationKind, usize, usize, Hsla)> = state
            .decorations()
            .map(|d| (d.kind, d.col_start, d.num_cols, d.color))
            .collect();
        assert_eq!(
            spans,
            vec![
                (DecorationKind::Underline(UnderlineKind::Curly), 0, 8, red),
                (
                    DecorationKind::Underline(UnderlineKind::Curly),
                    8,
                    6,
                    foreground
                ),
                (
                    DecorationKind::Underline(UnderlineKind::Single),
                    15,
                    4,
                    theme.blue
                ),
            ]
        );
    }

    fn composite_over(top: Hsla, under: Hsla) -> Hsla {
        if top.a >= 1.0 {
            return top;
        }
        let top_rgba = gpui::Rgba::from(top);
        let under_rgba = gpui::Rgba::from(under);
        let mix = |a: f32, b: f32| a * top_rgba.a + b * (1.0 - top_rgba.a);
        Hsla::from(gpui::Rgba {
            r: mix(top_rgba.r, under_rgba.r),
            g: mix(top_rgba.g, under_rgba.g),
            b: mix(top_rgba.b, under_rgba.b),
            a: 1.0,
        })
    }

    fn corpus_background_grid(
        state: &LayoutState,
        theme: &crate::theme::TerminalTheme,
    ) -> Vec<Hsla> {
        let mut grid = vec![theme.ansi_background; CORPUS_COLS * CORPUS_ROWS];
        for rect in &state.rects {
            for line in rect.line..rect.line.saturating_add(rect.num_lines as i32) {
                if line < 0 || line >= CORPUS_ROWS as i32 {
                    continue;
                }
                for col in rect.col..rect.col.saturating_add(rect.num_cols) {
                    if col >= CORPUS_COLS {
                        continue;
                    }
                    grid[line as usize * CORPUS_COLS + col] =
                        composite_over(rect.color, theme.ansi_background);
                }
            }
        }
        grid
    }

    fn corpus_source_colors(content: &Content) -> std::collections::HashMap<(i32, usize), Color> {
        content
            .cells
            .iter()
            .filter(|cell| !cell.flags.contains(CellFlags::INVERSE))
            .map(|cell| ((cell.point.line.0, cell.point.column.0), cell.fg))
            .collect()
    }

    struct CorpusCell {
        line: i32,
        col: usize,
        source: Option<Color>,
        color: Hsla,
        bg: Hsla,
        lc: f32,
        baseline_lc: f32,
    }

    fn corpus_cells(
        content: &Content,
        state: &LayoutState,
        theme: &crate::theme::TerminalTheme,
    ) -> Vec<CorpusCell> {
        let backgrounds = corpus_background_grid(state, theme);
        let sources = corpus_source_colors(content);
        let mut measured = Vec::new();
        for run in state.batched_runs() {
            if run.line < 0 || run.line >= CORPUS_ROWS as i32 {
                continue;
            }
            for (offset, ch) in run.text.chars().enumerate() {
                let col = run.col_start + offset;
                if ch == ' ' || ch == '\0' || is_decorative_character(ch) || col >= CORPUS_COLS {
                    continue;
                }
                let bg = backgrounds[run.line as usize * CORPUS_COLS + col];
                let source = sources.get(&(run.line, col)).copied();
                let baseline = match source {
                    Some(Color::Indexed(index)) if index >= 16 => xterm_cube_color(index),
                    _ => run.color,
                };
                measured.push(CorpusCell {
                    line: run.line,
                    col,
                    source,
                    color: run.color,
                    bg,
                    lc: apca_contrast(run.color, bg).abs(),
                    baseline_lc: apca_contrast(baseline, bg).abs(),
                });
            }
        }
        measured
    }

    fn xterm_cube_color(index: u8) -> Hsla {
        if index < 232 {
            let offset = index - 16;
            let axis = |value: u8| if value == 0 { 0 } else { 55 + 40 * value };
            return rgb_to_hsla(axis(offset / 36), axis((offset % 36) / 6), axis(offset % 6));
        }
        let grey = 8 + 10 * (index - 232);
        rgb_to_hsla(grey, grey, grey)
    }

    fn corpus_theme(name: &str) -> crate::theme::TerminalTheme {
        crate::theme::app_theme_by_name(name).unwrap_or_else(|| panic!("preset {name} must exist"))
    }

    #[test]
    fn a_missing_corpus_fixture_fails_with_its_path() {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let missing = std::panic::catch_unwind(|| corpus_stream("does-not-exist.ansi"));
        std::panic::set_hook(previous);
        let payload = missing.expect_err("a missing fixture must fail the test");
        let message = payload
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default();
        assert!(
            message.contains("does-not-exist.ansi") && message.contains("fixtures"),
            "the failure must name the fixture path, got {message:?}"
        );
    }

    #[test]
    fn the_corpus_renders_text_on_every_preset() {
        for fixture in CORPUS_FIXTURES {
            let content = corpus_content(fixture);
            for preset in crate::theme::PRESETS {
                for name in [preset.light, preset.dark] {
                    let theme = corpus_theme(name);
                    let palette = ThemePalette::from_theme(&theme);
                    let state = corpus_layout(&content, &theme, &palette, 0.0);
                    let cells = corpus_cells(&content, &state, &theme);
                    assert!(
                        cells.len() > 40,
                        "{name}/{fixture}: the corpus must render text cells, got {}",
                        cells.len()
                    );
                }
            }
        }
    }

    #[test]
    fn light_presets_keep_indexed_corpus_text_legible_without_correction() {
        use std::fmt::Write as _;
        let mut measured = 0usize;
        let mut gap_indices = std::collections::BTreeSet::new();
        let mut gaps = std::collections::BTreeSet::new();
        for fixture in CORPUS_FIXTURES {
            let content = corpus_content(fixture);
            for preset in crate::theme::PRESETS {
                let theme = corpus_theme(preset.light);
                let palette = ThemePalette::from_theme(&theme);
                let state = corpus_layout(&content, &theme, &palette, 0.0);
                for cell in corpus_cells(&content, &state, &theme) {
                    let Some(Color::Indexed(index)) = cell.source else {
                        continue;
                    };
                    if index < 16 {
                        continue;
                    }
                    measured += 1;
                    assert!(
                        index < 232 || cell.lc >= CORPUS_TIER,
                        "{}/{fixture}: grey ramp index {index} must stay legible, Lc {:.1}",
                        preset.light,
                        cell.lc
                    );
                    if cell.lc < CORPUS_TIER {
                        gap_indices.insert(index);
                        gaps.insert(format!(
                            "{} {fixture} idx {index} Lc {:.1}",
                            preset.light, cell.lc
                        ));
                    }
                }
            }
        }
        assert!(
            measured > 300,
            "the corpus must measure indexed text on every light preset, got {measured}"
        );
        assert!(
            gap_indices.len() <= 1,
            "the render palette must leave at most one indexed color below Lc {CORPUS_TIER} \
             before any correction runs, got {gap_indices:?}"
        );
        let mut report = String::new();
        for gap in gaps {
            let _ = writeln!(report, "{gap}");
        }
        assert_golden_text("contrast_corpus_light_indexed_gap", report);
    }

    #[test]
    fn the_corpus_second_pass_is_served_by_the_contrast_cache() {
        let automatic = paneflow_config::schema::TerminalConfig::DEFAULT_MINIMUM_CONTRAST;
        let theme = corpus_theme("Paneflow Light");
        let palette = ThemePalette::from_theme(&theme);
        let contents: Vec<Content> = CORPUS_FIXTURES
            .iter()
            .map(|fixture| corpus_content(fixture))
            .collect();
        let mut attempt = 0usize;
        let (hits, lookups) = loop {
            let generation = crate::theme::theme_generation();
            for content in &contents {
                let _ = corpus_layout(content, &theme, &palette, automatic);
            }
            let _ = color::take_contrast_cache_stats();
            for content in &contents {
                let _ = corpus_layout(content, &theme, &palette, automatic);
            }
            let (hits, misses) = color::take_contrast_cache_stats();
            if crate::theme::theme_generation() == generation {
                break (hits, hits + misses);
            }
            attempt += 1;
            assert!(
                attempt < 5,
                "the theme generation kept moving during the measurement"
            );
        };
        assert!(
            lookups >= 50,
            "the corpus must reach the contrast cache, got {lookups} lookups"
        );
        let rate = hits as f64 / lookups as f64;
        assert!(
            rate >= 0.99,
            "the second pass must hit the cache, got {:.3} over {lookups} lookups",
            rate
        );
    }

    #[test]
    fn the_corpus_legibility_share_is_recorded_per_preset() {
        use std::fmt::Write as _;
        let automatic = paneflow_config::schema::TerminalConfig::DEFAULT_MINIMUM_CONTRAST;
        let mut report = String::new();
        for fixture in CORPUS_FIXTURES {
            let content = corpus_content(fixture);
            for preset in crate::theme::PRESETS {
                for name in [preset.light, preset.dark] {
                    let theme = corpus_theme(name);
                    let palette = ThemePalette::from_theme(&theme);
                    let state = corpus_layout(&content, &theme, &palette, 0.0);
                    let cells = corpus_cells(&content, &state, &theme);
                    let corrected_state = corpus_layout(&content, &theme, &palette, automatic);
                    let corrected = corpus_cells(&content, &corrected_state, &theme);
                    let total = cells.len();
                    let indexed = cells
                        .iter()
                        .filter(|cell| matches!(cell.source, Some(Color::Indexed(16..=255))))
                        .count();
                    let at_45 = cells.iter().filter(|cell| cell.lc >= 45.0).count();
                    let at_60 = cells.iter().filter(|cell| cell.lc >= 60.0).count();
                    let xterm_45 = cells.iter().filter(|cell| cell.baseline_lc >= 45.0).count();
                    let xterm_60 = cells.iter().filter(|cell| cell.baseline_lc >= 60.0).count();
                    let acc_45 = corrected.iter().filter(|cell| cell.lc >= 45.0).count();
                    let acc_60 = corrected.iter().filter(|cell| cell.lc >= 60.0).count();
                    let acc_indexed_60 = corrected
                        .iter()
                        .filter(|cell| matches!(cell.source, Some(Color::Indexed(16..=255))))
                        .filter(|cell| cell.lc >= 60.0)
                        .count();
                    let _ = writeln!(
                        report,
                        "{fixture} {name}: cells={total} indexed={indexed} lc45={at_45} \
                         lc60={at_60} xterm_lc45={xterm_45} xterm_lc60={xterm_60} \
                         acc_lc45={acc_45} acc_lc60={acc_60} acc_indexed_lc60={acc_indexed_60}"
                    );
                }
            }
        }
        assert_golden_text("contrast_corpus_share", report);
    }

    #[test]
    fn the_automatic_default_lifts_foreign_colors_and_spares_the_theme() {
        let automatic = paneflow_config::schema::TerminalConfig::DEFAULT_MINIMUM_CONTRAST;
        assert_eq!(automatic, 60.0);
        for fixture in CORPUS_FIXTURES {
            let content = corpus_content(fixture);
            for preset in crate::theme::PRESETS {
                for name in [preset.light, preset.dark] {
                    let theme = corpus_theme(name);
                    let palette = ThemePalette::from_theme(&theme);
                    let off = corpus_cells(
                        &content,
                        &corpus_layout(&content, &theme, &palette, 0.0),
                        &theme,
                    );
                    let on = corpus_cells(
                        &content,
                        &corpus_layout(&content, &theme, &palette, automatic),
                        &theme,
                    );
                    assert_eq!(off.len(), on.len(), "{name}/{fixture}: cell count");
                    for (off, on) in off.iter().zip(&on) {
                        assert_eq!((off.line, off.col), (on.line, on.col));
                        match on.source {
                            Some(Color::Spec(_)) | Some(Color::Indexed(16..=255)) => assert!(
                                on.lc >= automatic || on.lc >= off.lc,
                                "{name}/{fixture} L{} C{}: a foreign color must not lose \
                                 contrast, Lc {:.1} from {:.1}",
                                on.line,
                                on.col,
                                on.lc,
                                off.lc
                            ),
                            _ => assert_eq!(
                                on.color, off.color,
                                "{name}/{fixture} L{} C{}: the theme's own color must be \
                                 byte-identical with the correction on",
                                on.line, on.col
                            ),
                        }
                    }
                }
            }
        }
    }

    fn corpus_hue_drift(before: f32, after: f32) -> f32 {
        let gap = (before - after).abs();
        gap.min(360.0 - gap)
    }

    struct HarmonyRow {
        distance: f32,
        source_chroma: f32,
        realized_chroma: f32,
        hue_drift: f32,
    }

    fn lsd_harmony_rows(
        theme: &crate::theme::TerminalTheme,
        content: &Content,
    ) -> std::collections::BTreeMap<u8, HarmonyRow> {
        let automatic = paneflow_config::schema::TerminalConfig::DEFAULT_MINIMUM_CONTRAST;
        let palette = ThemePalette::from_theme(theme);
        let off = corpus_cells(
            content,
            &corpus_layout(content, theme, &palette, 0.0),
            theme,
        );
        let on = corpus_cells(
            content,
            &corpus_layout(content, theme, &palette, automatic),
            theme,
        );
        let foreground = color::oklab_of(theme.foreground);
        let dim = color::oklab_of(theme.dim_foreground);
        let mut rows = std::collections::BTreeMap::new();
        for (off, on) in off.iter().zip(&on) {
            let Some(Color::Indexed(index)) = off.source else {
                continue;
            };
            if index < 16 {
                continue;
            }
            let before = color::oklch_of(off.color);
            let after = color::oklch_of(on.color);
            let corrected = color::oklab_of(on.color);
            rows.insert(
                index,
                HarmonyRow {
                    distance: corrected.distance(foreground).min(corrected.distance(dim)),
                    source_chroma: before.c,
                    realized_chroma: after.c,
                    hue_drift: corpus_hue_drift(before.h, after.h),
                },
            );
        }
        rows
    }

    #[test]
    fn the_lsd_harmony_is_recorded_per_preset() {
        use std::fmt::Write as _;
        let content = corpus_content("lsd-la.ansi");
        let mut report = String::new();
        let mut measured = 0usize;
        for preset in crate::theme::PRESETS {
            for name in [preset.light, preset.dark] {
                let theme = corpus_theme(name);
                for (index, row) in lsd_harmony_rows(&theme, &content) {
                    measured += 1;
                    let _ = writeln!(
                        report,
                        "{name} idx {index}: dist {:.3} chroma {:.4} -> {:.4} hue_drift {:.2}",
                        row.distance, row.source_chroma, row.realized_chroma, row.hue_drift
                    );
                }
            }
        }
        assert!(
            measured > 100,
            "the harmony golden must cover the indexed columns of every variant, got {measured}"
        );
        assert_golden_text("contrast_corpus_harmony", report);
    }

    #[test]
    fn the_lsd_columns_keep_their_hue_on_the_theme_palette() {
        let content = corpus_content("lsd-la.ansi");
        let mut checked = 0usize;
        for preset in crate::theme::PRESETS {
            for name in [preset.light, preset.dark] {
                let theme = corpus_theme(name);
                let rows = lsd_harmony_rows(&theme, &content);
                for (index, tier) in [(230u8, 2.0f32), (187, 2.0), (229, 2.0), (40, 5.0)] {
                    let Some(row) = rows.get(&index) else {
                        panic!("{name}: the lsd fixture must carry index {index}");
                    };
                    checked += 1;
                    assert!(
                        row.hue_drift <= tier,
                        "{name} idx {index}: the theme palette needs no chroma reduction, so the \
                         hue must hold within {tier} degrees, drifted {:.2}",
                        row.hue_drift
                    );
                    assert!(
                        row.realized_chroma >= row.source_chroma * 0.6,
                        "{name} idx {index}: a pull here would collapse a distinct column onto \
                         the theme text color, chroma {:.4} -> {:.4}",
                        row.source_chroma,
                        row.realized_chroma
                    );
                }
            }
        }
        assert_eq!(checked, 40, "every variant must contribute four columns");
    }

    struct PullRow {
        source_chroma: f32,
        realized_chroma: f32,
        pulled: bool,
        distance: f32,
    }

    fn agent_pull_rows(
        theme: &crate::theme::TerminalTheme,
        content: &Content,
    ) -> std::collections::BTreeMap<(u8, u8, u8), PullRow> {
        let automatic = paneflow_config::schema::TerminalConfig::DEFAULT_MINIMUM_CONTRAST;
        let palette = ThemePalette::from_theme(theme);
        let off = corpus_cells(
            content,
            &corpus_layout(content, theme, &palette, 0.0),
            theme,
        );
        let on = corpus_cells(
            content,
            &corpus_layout(content, theme, &palette, automatic),
            theme,
        );
        let mut rows = std::collections::BTreeMap::new();
        for (off, on) in off.iter().zip(&on) {
            let Some(Color::Spec(rgb)) = off.source else {
                continue;
            };
            let plain = color::corrected_without_harmony(off.color, off.bg, automatic);
            let pulled = (plain.h, plain.s, plain.l) != (on.color.h, on.color.s, on.color.l);
            let target = color::nearest_theme_color(theme, plain);
            rows.insert(
                (rgb.r, rgb.g, rgb.b),
                PullRow {
                    source_chroma: color::oklch_of(off.color).c,
                    realized_chroma: color::oklch_of(plain).c,
                    pulled,
                    distance: color::oklab_of(on.color).distance(color::oklab_of(target)),
                },
            );
        }
        rows
    }

    #[test]
    fn the_truecolor_pull_is_recorded_per_preset() {
        use std::fmt::Write as _;
        let content = corpus_content("agent-cli.ansi");
        let mut report = String::new();
        let mut pulls = 0usize;
        for preset in crate::theme::PRESETS {
            for name in [preset.light, preset.dark] {
                let theme = corpus_theme(name);
                for ((r, g, b), row) in agent_pull_rows(&theme, &content) {
                    if row.pulled {
                        pulls += 1;
                    }
                    let ratio = if row.source_chroma > 0.0 {
                        row.realized_chroma / row.source_chroma
                    } else {
                        1.0
                    };
                    let _ = writeln!(
                        report,
                        "{name} rgb({r},{g},{b}): ratio {ratio:.2} pulled {} dist {:.3}",
                        row.pulled, row.distance
                    );
                }
            }
        }
        assert!(
            pulls > 0,
            "the agent fixture must exercise the harmony pull, otherwise the golden records              nothing and US-009 stays unjudged"
        );
        assert_golden_text("contrast_corpus_pull", report);
    }

    #[test]
    fn a_drained_truecolor_reaches_the_theme_through_the_layout() {
        let theme = corpus_theme("Paneflow Dark");
        let bg = default_background_color(&theme);
        let source = Color::Spec(Rgb {
            r: 139,
            g: 92,
            b: 246,
        });
        let cells = text_row(0, "violet", source, CellFlags::empty());
        let uncorrected = only_run_color(&run_with_contrast(cells.clone(), &theme, 0.0));
        let corrected = only_run_color(&run_with_contrast(cells, &theme, 60.0));
        let plain = color::corrected_without_harmony(uncorrected, bg, 60.0);

        assert!(
            apca_contrast(corrected, bg).abs() >= 60.0,
            "the pulled color must meet the threshold"
        );
        assert_ne!(
            (corrected.h, corrected.s, corrected.l),
            (plain.h, plain.s, plain.l),
            "the layout must apply the theme pull, not the bare lightness move"
        );
        let target = color::nearest_theme_color(&theme, plain);
        assert!(
            color::oklab_of(corrected).distance(color::oklab_of(target))
                < color::oklab_of(plain).distance(color::oklab_of(target)),
            "the pull must land closer to its theme target than the bare correction"
        );
    }

    #[test]
    fn the_corpus_keeps_its_hues_through_the_perceptual_correction() {
        let automatic = paneflow_config::schema::TerminalConfig::DEFAULT_MINIMUM_CONTRAST;
        let mut checked = 0usize;
        for fixture in CORPUS_FIXTURES {
            let content = corpus_content(fixture);
            for preset in crate::theme::PRESETS {
                for name in [preset.light, preset.dark] {
                    let theme = corpus_theme(name);
                    let palette = ThemePalette::from_theme(&theme);
                    let off = corpus_cells(
                        &content,
                        &corpus_layout(&content, &theme, &palette, 0.0),
                        &theme,
                    );
                    let on = corpus_cells(
                        &content,
                        &corpus_layout(&content, &theme, &palette, automatic),
                        &theme,
                    );
                    for (off, on) in off.iter().zip(&on) {
                        let plain = if off.source.is_some_and(is_correctable_source) {
                            color::corrected_without_harmony(off.color, off.bg, automatic)
                        } else {
                            on.color
                        };
                        if (plain.h, plain.s, plain.l) != (on.color.h, on.color.s, on.color.l) {
                            continue;
                        }
                        let before = color::oklch_of(off.color);
                        let after = color::oklch_of(plain);
                        if before.c < 0.02 || after.c < before.c * 0.6 {
                            continue;
                        }
                        checked += 1;
                        let gap = (before.h - after.h).abs();
                        let drift = gap.min(360.0 - gap);
                        assert!(
                            drift <= 2.0,
                            "{name}/{fixture} L{} C{}: hue drifted {drift:.2} degrees without a \
                             chroma reduction",
                            on.line,
                            on.col
                        );
                    }
                }
            }
        }
        assert!(
            checked > 500,
            "the corpus must exercise chroma-preserving corrections, got {checked}"
        );
    }

    #[test]
    fn the_lsd_greens_reach_the_automatic_threshold_on_paneflow_dark() {
        let automatic = paneflow_config::schema::TerminalConfig::DEFAULT_MINIMUM_CONTRAST;
        let content = corpus_content("lsd-la.ansi");
        let theme = corpus_theme("Paneflow Dark");
        let palette = ThemePalette::from_theme(&theme);
        let off = corpus_cells(
            &content,
            &corpus_layout(&content, &theme, &palette, 0.0),
            &theme,
        );
        let on = corpus_cells(
            &content,
            &corpus_layout(&content, &theme, &palette, automatic),
            &theme,
        );
        let measured = off
            .iter()
            .zip(&on)
            .filter(|(off, _)| off.source == Some(Color::Indexed(40)))
            .count();
        assert!(
            measured > 0,
            "the lsd fixture must carry index 40 cells for this test to mean anything"
        );
        for (off, on) in off.iter().zip(&on) {
            if off.source != Some(Color::Indexed(40)) {
                continue;
            }
            assert!(
                off.lc < automatic,
                "L{} C{}: index 40 is the regression baseline, it must start below Lc \
                 {automatic}, got {:.1}",
                off.line,
                off.col,
                off.lc
            );
            assert!(
                on.lc >= automatic,
                "L{} C{}: index 40 must be lifted to Lc {automatic}, got {:.1}",
                on.line,
                on.col,
                on.lc
            );
        }
    }

    #[test]
    fn a_libghostty_palette_cell_reaches_the_pixel_through_the_render_palette() {
        let size = ghostty::WindowSize::new(CORPUS_COLS, CORPUS_ROWS, 8, 16)
            .expect("the corpus grid is valid");
        let mut terminal =
            ghostty::DisplayTerminal::new(size, 256, ghostty::TerminalAppearance::default())
                .expect("libghostty must initialize");
        terminal
            .feed(b"\x1b[38;5;200mmagenta\x1b[0m")
            .expect("the indexed sequence must parse");
        let snapshot = terminal.snapshot().expect("the snapshot must succeed");
        let content = crate::terminal::ghostty_session::CellMirror::default().publish(snapshot);
        assert!(
            content
                .cells
                .iter()
                .any(|cell| cell.fg == Color::Indexed(200)),
            "libghostty must report the palette index rather than a resolved color"
        );

        for name in ["Paneflow Light", "Paneflow Dark"] {
            let theme = corpus_theme(name);
            let palette = ThemePalette::from_theme(&theme);
            let state = corpus_layout(&content, &theme, &palette, 0.0);
            let run = state
                .batched_runs()
                .find(|run| run.text.contains("magenta"))
                .expect("the indexed run must be laid out");
            assert_eq!(
                run.color,
                palette.color(200),
                "{name}: index 200 must paint the render palette entry"
            );
        }
    }

    #[test]
    fn a_theme_change_never_serves_a_stale_palette_entry() {
        let cells: Arc<[Cell]> =
            text_row(0, "indexed", Color::Indexed(200), CellFlags::empty()).into();
        let light = corpus_theme("Paneflow Light");
        let light_palette = ThemePalette::with_generation(&light, 41);
        let dark = corpus_theme("Paneflow Dark");
        let dark_palette = ThemePalette::with_generation(&dark, 42);
        assert_ne!(
            light_palette.color(200),
            dark_palette.color(200),
            "the two presets must disagree for this test to mean anything"
        );

        let mut cache = RowLayoutCache::default();
        let first = layout_from_snapshot_cached(
            cached_inputs(cells.clone(), &light, &light_palette),
            &[1; ROWS],
            light_palette.generation(),
            &mut cache,
        );
        assert_eq!(
            first.batched_runs().next().expect("a run").color,
            light_palette.color(200)
        );

        let second = layout_from_snapshot_cached(
            cached_inputs(cells, &dark, &dark_palette),
            &[1; ROWS],
            dark_palette.generation(),
            &mut cache,
        );
        assert_eq!(
            second.batched_runs().next().expect("a run").color,
            dark_palette.color(200),
            "a new theme generation must re-resolve the indexed color"
        );
    }

    #[test]
    fn inverse_cells_swap_after_the_palette_resolves_both_sides() {
        let theme = corpus_theme("Paneflow Light");
        let palette = ThemePalette::from_theme(&theme);
        let cells = vec![cell(
            0,
            0,
            'z',
            Color::Indexed(200),
            Color::Indexed(33),
            CellFlags::INVERSE,
        )];
        let state = layout_from_snapshot(LayoutInputs {
            cells: cells.into(),
            cursor: None,
            selection_range: None,
            search_highlights: &[],
            display_offset: 0,
            history_size: 0,
            desired_cols: COLS,
            desired_rows: ROWS,
            first_visible_row: 0,
            last_visible_row: ROWS as i32,
            dims: test_dims(),
            base_font: test_font(),
            theme: &theme,
            palette: &palette,
            exited: None,
            exit_signal: None,
            integrated_glyphs_enabled: true,
            color_emoji_enabled: true,
            minimum_contrast: 0.0,
        });

        assert_eq!(
            state.batched_runs().next().expect("a run").color,
            palette.color(33),
            "the inverse foreground must be the palette entry of the cell background"
        );
        assert!(
            state
                .rects
                .iter()
                .any(|rect| rect.color == palette.color(200)),
            "the inverse background must be the palette entry of the cell foreground"
        );
    }
}
