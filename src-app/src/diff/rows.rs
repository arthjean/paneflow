use std::collections::HashSet;
use std::ops::Range;

use gpui::{Hsla, SharedString};

use super::engine::{ChangeTone, DiffHunk};
use super::git::{FileChange, FileDiff};
use super::row_syntax::SideRuns;
#[cfg(test)]
use super::syntax::DiffSyntax;

const MAX_FULL_SPLIT_ALIGN_LINES: usize = 20_000;

pub const ROW_HEIGHT: f32 = 20.0;

pub const FILE_HEADER_HEIGHT: f32 = 32.0;

pub const FILE_BODY_GAP: f32 = 8.0;

pub const FOLD_ROW_HEIGHT: f32 = 24.0;

pub fn display_row_height(row: &DisplayRow) -> f32 {
    match row.kind {
        RowKind::FileHeader => FILE_HEADER_HEIGHT,
        RowKind::Fold => FOLD_ROW_HEIGHT,
        _ => ROW_HEIGHT,
    }
}

pub fn split_row_height(row: &SplitRow) -> f32 {
    match row {
        SplitRow::Header(_) => FILE_HEADER_HEIGHT,
        SplitRow::Fold(_) => FOLD_ROW_HEIGHT,
        _ => ROW_HEIGHT,
    }
}

pub(crate) fn offsets_with_body_gaps(
    heights: impl Iterator<Item = (f32, bool)>,
    len: usize,
) -> Vec<f32> {
    let mut acc = 0.0;
    let mut out = Vec::with_capacity(len + 1);
    out.push(0.0);
    let mut after_body = false;
    for (height, is_header) in heights {
        if is_header && after_body {
            acc += FILE_BODY_GAP;
        }
        acc += height;
        out.push(acc);
        after_body = !is_header;
    }
    out
}

pub fn unified_offsets(rows: &[DisplayRow]) -> Vec<f32> {
    offsets_with_body_gaps(
        rows.iter()
            .map(|r| (display_row_height(r), r.kind == RowKind::FileHeader)),
        rows.len(),
    )
}

pub fn split_offsets(rows: &[SplitRow]) -> Vec<f32> {
    offsets_with_body_gaps(
        rows.iter()
            .map(|r| (split_row_height(r), matches!(r, SplitRow::Header(_)))),
        rows.len(),
    )
}

pub fn content_height(offsets: &[f32]) -> f32 {
    match offsets.last() {
        Some(&bottom) if offsets.len() > 1 => bottom + FILE_BODY_GAP,
        _ => 0.0,
    }
}

pub fn unified_max_line_no(rows: &[DisplayRow]) -> u32 {
    rows.iter()
        .map(|r| r.new_no.unwrap_or(0).max(r.old_no.unwrap_or(0)))
        .max()
        .unwrap_or(0)
}

pub fn split_max_line_no(rows: &[SplitRow]) -> u32 {
    rows.iter()
        .map(|r| match r {
            SplitRow::Pair { left, right } => left.no.unwrap_or(0).max(right.no.unwrap_or(0)),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

#[derive(Clone, Copy)]
pub struct FileSpan {
    pub header_row: usize,
    pub max_chars: usize,
    pub right_max_chars: Option<usize>,
}

pub fn unified_file_spans(rows: &[DisplayRow]) -> Vec<FileSpan> {
    let mut spans: Vec<FileSpan> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        match r.kind {
            RowKind::FileHeader => spans.push(FileSpan {
                header_row: i,
                max_chars: 0,
                right_max_chars: None,
            }),
            RowKind::Context | RowKind::Added | RowKind::Removed => {
                if let Some(span) = spans.last_mut() {
                    span.max_chars = span
                        .max_chars
                        .max(crate::tab_stops::display_columns(&r.text));
                }
            }
            RowKind::Fold | RowKind::Binary | RowKind::Truncated => {}
        }
    }
    spans
}

pub fn split_file_spans(rows: &[SplitRow]) -> Vec<FileSpan> {
    let mut spans: Vec<FileSpan> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        match r {
            SplitRow::Header(_) => spans.push(FileSpan {
                header_row: i,
                max_chars: 0,
                right_max_chars: Some(0),
            }),
            SplitRow::Pair { left, right } => {
                if let Some(span) = spans.last_mut() {
                    span.max_chars = span
                        .max_chars
                        .max(crate::tab_stops::display_columns(&left.text));
                    let right_max = span.right_max_chars.get_or_insert(0);
                    *right_max = (*right_max).max(crate::tab_stops::display_columns(&right.text));
                }
            }
            SplitRow::Note(_) | SplitRow::Fold(_) => {}
        }
    }
    spans
}

pub const MAX_DISPLAY_ROWS: usize = 10_000;

pub const CONTEXT_LINES: u32 = 3;

#[derive(Clone, Default)]
pub struct FileRowCache {
    syn_old: SideRuns,
    syn_new: SideRuns,
}

impl FileRowCache {
    pub(super) fn from_sides(syn_old: SideRuns, syn_new: SideRuns) -> Self {
        Self { syn_old, syn_new }
    }

    #[cfg(test)]
    pub(super) fn sides(&self) -> (&SideRuns, &SideRuns) {
        (&self.syn_old, &self.syn_new)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    FileHeader,
    Context,
    Added,
    Removed,
    Binary,
    Truncated,
    Fold,
}

#[derive(Clone)]
pub struct DisplayRow {
    pub kind: RowKind,
    pub text: SharedString,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub syntax_runs: Vec<(Range<usize>, Hsla)>,
    pub change_runs: Vec<Range<usize>>,
    pub tone: ChangeTone,
    pub header: Option<HeaderParts>,
    pub fold_key: Option<SharedString>,
    pub fold_base_start: Option<u32>,
    pub fold_new_start: Option<u32>,
    pub fold_count: u32,
    pub folded_rows: Vec<DisplayRow>,
}

#[derive(Clone)]
pub struct FoldBlock<T> {
    pub key: SharedString,
    pub text: SharedString,
    pub base_start: u32,
    pub new_start: u32,
    pub count: u32,
    pub rows: Vec<T>,
}

#[derive(Clone)]
pub struct HeaderParts {
    pub path: SharedString,
    pub old_path: Option<SharedString>,
    pub change: FileChange,
    pub added: u32,
    pub removed: u32,
}

impl HeaderParts {
    fn for_file(file: &FileDiff, added: u32, removed: u32) -> Self {
        let old_path = match (file.change, &file.old_path) {
            (FileChange::Renamed, Some(old)) => Some(old.clone().into()),
            _ => None,
        };
        Self {
            path: file.path.clone().into(),
            old_path,
            change: file.change,
            added,
            removed,
        }
    }
}

#[derive(Clone, Copy)]
pub struct RowPalette {
    pub text: Hsla,
    pub muted: Hsla,
    pub header_bg: Hsla,
    pub card_border: Hsla,
    pub card_header: Hsla,
    pub header_hover_edge: Hsla,
    pub add_bg: Hsla,
    pub del_bg: Hsla,
    pub add_fg: Hsla,
    pub del_fg: Hsla,
    pub number: Hsla,
    pub gutter_add: Hsla,
    pub gutter_del: Hsla,
    pub icon_added: Hsla,
    pub icon_modified: Hsla,
    pub icon_deleted: Hsla,
    pub separator_bg: Hsla,
    pub separator_fg: Hsla,
    pub add_bar: Hsla,
    pub del_bar: Hsla,
    pub del_bar_gap: Hsla,
    pub phantom_bg: Hsla,
    pub phantom_hatch: Hsla,
    pub context_bg: Hsla,
    pub gutter_bg: Hsla,
    pub add_gutter_bg: Hsla,
    pub del_gutter_bg: Hsla,
    pub cursor_line_bg: Hsla,
    pub add_bg_muted: Hsla,
    pub del_bg_muted: Hsla,
    pub add_bar_muted: Hsla,
    pub del_bar_muted: Hsla,
    pub word_add: Hsla,
    pub word_del: Hsla,
    pub chip_bg: Hsla,
    pub chip_fg: Hsla,
}

fn context_row(
    lines: &[&str],
    idx: u32,
    old_no: Option<u32>,
    new_no: Option<u32>,
    syntax_runs: Vec<(Range<usize>, Hsla)>,
) -> DisplayRow {
    content_row(
        lines,
        idx,
        RowKind::Context,
        old_no,
        new_no,
        syntax_runs,
        &[],
        ChangeTone::Full,
    )
}

fn clip_runs(runs: &[Range<usize>], text_len: usize) -> Vec<Range<usize>> {
    runs.iter()
        .map(|run| run.start.min(text_len)..run.end.min(text_len))
        .filter(|run| run.start < run.end)
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn content_row(
    lines: &[&str],
    idx: u32,
    kind: RowKind,
    old_no: Option<u32>,
    new_no: Option<u32>,
    syntax_runs: Vec<(Range<usize>, Hsla)>,
    change_runs: &[Range<usize>],
    tone: ChangeTone,
) -> DisplayRow {
    let text = lines.get(idx as usize).copied().unwrap_or("");
    DisplayRow {
        kind,
        text: text.to_string().into(),
        old_no,
        new_no,
        syntax_runs,
        change_runs: clip_runs(change_runs, text.len()),
        tone,
        header: None,
        fold_key: None,
        fold_base_start: None,
        fold_new_start: None,
        fold_count: 0,
        folded_rows: Vec::new(),
    }
}

fn fold_label(n: u32) -> SharedString {
    if n == 1 {
        "1 unmodified line".into()
    } else {
        format!("{n} unmodified lines").into()
    }
}

fn fold_key(path: &str, base_start: u32, new_start: u32, count: u32) -> SharedString {
    format!("{path}:{base_start}:{new_start}:{count}").into()
}

pub fn discard_expanded_folds_for_path(expanded: &mut HashSet<String>, path: &str) {
    let prefix = format!("{path}:");
    expanded.retain(|key| !key.starts_with(&prefix));
}

fn folded_display_row(path: &str, base_start: u32, new_start: u32, count: u32) -> DisplayRow {
    DisplayRow {
        kind: RowKind::Fold,
        text: fold_label(count),
        old_no: None,
        new_no: None,
        syntax_runs: Vec::new(),
        change_runs: Vec::new(),
        tone: ChangeTone::Full,
        header: None,
        fold_key: Some(fold_key(path, base_start, new_start, count)),
        fold_base_start: Some(base_start),
        fold_new_start: Some(new_start),
        fold_count: count,
        folded_rows: Vec::new(),
    }
}

fn folded_split_row(path: &str, base_start: u32, new_start: u32, count: u32) -> SplitRow {
    SplitRow::Fold(FoldBlock {
        key: fold_key(path, base_start, new_start, count),
        text: fold_label(count),
        base_start,
        new_start,
        count,
        rows: Vec::new(),
    })
}

fn truncated_display_row(dropped: usize) -> DisplayRow {
    DisplayRow {
        kind: RowKind::Truncated,
        text: format!("diff truncated - {dropped} more lines not shown").into(),
        old_no: None,
        new_no: None,
        syntax_runs: Vec::new(),
        change_runs: Vec::new(),
        tone: ChangeTone::Full,
        header: None,
        fold_key: None,
        fold_base_start: None,
        fold_new_start: None,
        fold_count: 0,
        folded_rows: Vec::new(),
    }
}

fn truncated_split_note(dropped: usize) -> SplitRow {
    SplitRow::Note(format!("diff truncated - {dropped} more lines not shown").into())
}

fn push_display_capped(row: DisplayRow, rows: &mut Vec<DisplayRow>, dropped: &mut usize) {
    if rows.len() >= MAX_DISPLAY_ROWS {
        *dropped += 1;
    } else {
        rows.push(row);
    }
}

fn push_split_capped(row: SplitRow, rows: &mut Vec<SplitRow>, dropped: &mut usize) {
    if rows.len() >= MAX_DISPLAY_ROWS {
        *dropped += 1;
    } else {
        rows.push(row);
    }
}

fn extend_display_capped<I>(iter: I, rows: &mut Vec<DisplayRow>, dropped: &mut usize)
where
    I: IntoIterator<Item = DisplayRow>,
{
    for row in iter {
        push_display_capped(row, rows, dropped);
    }
}

fn extend_split_capped<I>(iter: I, rows: &mut Vec<SplitRow>, dropped: &mut usize)
where
    I: IntoIterator<Item = SplitRow>,
{
    for row in iter {
        push_split_capped(row, rows, dropped);
    }
}

pub(crate) fn file_ext(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[cfg(test)]
fn side_syntax(
    syntax: Option<&DiffSyntax>,
    file: &FileDiff,
    text: &str,
) -> Vec<Vec<(Range<usize>, Hsla)>> {
    match syntax {
        Some(s) if !file.is_binary => {
            super::highlighter::highlight_lines(text, &file_ext(&file.path), s)
        }
        _ => Vec::new(),
    }
}

fn line_syntax(side: &[Vec<(Range<usize>, Hsla)>], idx: u32) -> Vec<(Range<usize>, Hsla)> {
    side.get(idx as usize).cloned().unwrap_or_default()
}

#[cfg(test)]
fn build_file_row_cache(file: &FileDiff, syntax: Option<&DiffSyntax>) -> FileRowCache {
    if file.is_binary {
        return FileRowCache::default();
    }
    FileRowCache {
        syn_old: SideRuns::new(side_syntax(syntax, file, &file.base_text)),
        syn_new: SideRuns::new(side_syntax(syntax, file, &file.new_text)),
    }
}

#[cfg(test)]
pub fn build_file_row_caches(files: &[FileDiff], syntax: Option<&DiffSyntax>) -> Vec<FileRowCache> {
    files
        .iter()
        .map(|file| build_file_row_cache(file, syntax))
        .collect()
}

pub fn palette(ui: crate::theme::ColorPalette) -> RowPalette {
    let diff = ui.diff_colors();
    let light = ui.background.l > 0.5;
    let wash = |color: Hsla| ui.background.blend(color.opacity(LINE_WASH_ALPHA));
    let word = |color: Hsla| color.opacity(if light { 0.15 } else { 0.20 });
    let (add_bg, del_bg, add_gutter_bg, del_gutter_bg, word_add, word_del) = if ui.own_diff_washes {
        (
            diff.added_background,
            diff.deleted_background,
            diff.added_gutter_background,
            diff.deleted_gutter_background,
            ui.added_word_color,
            ui.deleted_word_color,
        )
    } else {
        (
            wash(diff.added),
            wash(diff.deleted),
            wash(diff.added),
            wash(diff.deleted),
            word(diff.added),
            word(diff.deleted),
        )
    };
    RowPalette {
        text: ui.text_color,
        muted: ui.text_muted_color,
        header_bg: ui.background,
        card_border: crate::pane_group::pane_edge_color(&ui),
        card_header: ui.background.blend(ui.text_color.opacity(0.04)),
        header_hover_edge: ui.text_color.opacity(0.24),
        add_bg,
        del_bg,
        add_fg: diff.added,
        del_fg: diff.deleted,
        number: ui.text_color.opacity(0.65),
        gutter_add: diff.added,
        gutter_del: diff.deleted,
        icon_added: diff.added,
        icon_modified: ui.modified_color.opacity(0.65),
        icon_deleted: diff.deleted,
        separator_bg: ui.text_color.opacity(0.03),
        separator_fg: ui.text_color.opacity(0.5),
        add_bar: diff.added,
        del_bar: diff.deleted,
        del_bar_gap: ui
            .background
            .blend(diff.deleted.opacity(if light { 0.5 } else { 0.3 })),
        phantom_bg: ui.background,
        phantom_hatch: ui.text_color.opacity(0.10),
        context_bg: ui.background,
        gutter_bg: ui.background,
        add_gutter_bg,
        del_gutter_bg,
        cursor_line_bg: ui.text_color.opacity(0.05),
        add_bg_muted: diff.added.opacity(MUTED_WASH_ALPHA),
        del_bg_muted: diff.deleted.opacity(MUTED_WASH_ALPHA),
        add_bar_muted: diff.added.opacity(MUTED_BAR_ALPHA),
        del_bar_muted: diff.deleted.opacity(MUTED_BAR_ALPHA),
        word_add,
        word_del,
        chip_bg: crate::app::constants::sidebar_tab_hover_background(),
        chip_fg: ui.text_color,
    }
}

impl RowPalette {
    pub fn on_material(self, material_active: bool) -> Self {
        if !material_active {
            return self;
        }
        let clear = gpui::transparent_black();
        Self {
            context_bg: clear,
            gutter_bg: clear,
            phantom_bg: clear,
            ..self
        }
    }
}

pub const LINE_WASH_ALPHA: f32 = 0.07;

pub const MUTED_WASH_ALPHA: f32 = 0.035;

pub const MUTED_BAR_ALPHA: f32 = 0.5;

pub(crate) fn hunk_for_base_line(hunks: &[DiffHunk], line: u32) -> Option<&DiffHunk> {
    let index = hunks.partition_point(|h| h.base_row_range.end <= line);
    hunks
        .get(index)
        .filter(|h| h.base_row_range.contains(&line))
}

pub(crate) fn hunk_for_new_line(hunks: &[DiffHunk], line: u32) -> Option<&DiffHunk> {
    let index = hunks.partition_point(|h| h.new_row_range.end <= line);
    hunks.get(index).filter(|h| h.new_row_range.contains(&line))
}

#[cfg(test)]
pub fn build_display_rows(
    files: &[FileDiff],
    syntax: Option<&DiffSyntax>,
) -> (Vec<DisplayRow>, usize) {
    let caches = build_file_row_caches(files, syntax);
    build_display_rows_with_caches(files, &caches)
}

pub fn build_display_rows_with_caches(
    files: &[FileDiff],
    caches: &[FileRowCache],
) -> (Vec<DisplayRow>, usize) {
    let mut rows: Vec<DisplayRow> = Vec::new();
    let mut dropped = 0usize;

    for (file_idx, file) in files.iter().enumerate() {
        if rows.len() >= MAX_DISPLAY_ROWS {
            dropped += 1;
            continue;
        }
        let (added, removed) = file.line_counts();
        let shown_path = match (file.change, &file.old_path) {
            (FileChange::Renamed, Some(old)) => format!("{old} → {}", file.path),
            _ => file.path.clone(),
        };
        rows.push(DisplayRow {
            kind: RowKind::FileHeader,
            text: format!("{shown_path}   +{added} -{removed}").into(),
            old_no: None,
            new_no: None,
            syntax_runs: Vec::new(),
            change_runs: Vec::new(),
            tone: ChangeTone::Full,
            header: Some(HeaderParts::for_file(file, added, removed)),
            fold_key: None,
            fold_base_start: None,
            fold_new_start: None,
            fold_count: 0,
            folded_rows: Vec::new(),
        });

        if file.is_binary {
            rows.push(DisplayRow {
                kind: RowKind::Binary,
                text: "Diff not shown (binary or large file)".into(),
                old_no: None,
                new_no: None,
                syntax_runs: Vec::new(),
                change_runs: Vec::new(),
                tone: ChangeTone::Full,
                header: None,
                fold_key: None,
                fold_base_start: None,
                fold_new_start: None,
                fold_count: 0,
                folded_rows: Vec::new(),
            });
            continue;
        }

        let base_lines: Vec<&str> = file.base_text.lines().collect();
        let new_lines: Vec<&str> = file.new_text.lines().collect();
        let fallback_cache;
        let cache = match caches.get(file_idx) {
            Some(cache) => cache,
            None => {
                fallback_cache = FileRowCache::default();
                &fallback_cache
            }
        };
        let syn_old = &cache.syn_old;
        let syn_new = &cache.syn_new;
        let mut bc = 0u32;
        let mut nc = 0u32;

        let push = |row: DisplayRow, rows: &mut Vec<DisplayRow>, dropped: &mut usize| {
            if rows.len() >= MAX_DISPLAY_ROWS {
                *dropped += 1;
            } else {
                rows.push(row);
            }
        };

        let ctx = |bi: u32, ni: u32| {
            context_row(
                &new_lines,
                ni,
                Some(bi + 1),
                Some(ni + 1),
                line_syntax(syn_new, ni),
            )
        };
        let fold = |base_start: u32, new_start: u32, n: u32| {
            folded_display_row(&file.path, base_start, new_start, n)
        };

        let mut first_gap = true;
        for h in &file.hunks {
            let gap = h.new_row_range.start - nc;
            let lead = if first_gap { 0 } else { CONTEXT_LINES.min(gap) };
            let trail = CONTEXT_LINES.min(gap - lead);
            let hidden = gap - lead - trail;
            for k in 0..lead {
                push(ctx(bc + k, nc + k), &mut rows, &mut dropped);
            }
            if hidden > 0 {
                push(fold(bc + lead, nc + lead, hidden), &mut rows, &mut dropped);
            }
            for k in 0..trail {
                let off = lead + hidden + k;
                push(ctx(bc + off, nc + off), &mut rows, &mut dropped);
            }
            for r in h.base_row_range.clone() {
                push(
                    content_row(
                        &base_lines,
                        r,
                        RowKind::Removed,
                        Some(r + 1),
                        None,
                        line_syntax(syn_old, r),
                        h.base_line_runs(r),
                        h.tone,
                    ),
                    &mut rows,
                    &mut dropped,
                );
            }
            bc = h.base_row_range.end;
            for r in h.new_row_range.clone() {
                push(
                    content_row(
                        &new_lines,
                        r,
                        RowKind::Added,
                        None,
                        Some(r + 1),
                        line_syntax(syn_new, r),
                        h.new_line_runs(r),
                        h.tone,
                    ),
                    &mut rows,
                    &mut dropped,
                );
            }
            nc = h.new_row_range.end;
            first_gap = false;
        }
        let tail = new_lines.len() as u32 - nc;
        let lead = CONTEXT_LINES.min(tail);
        for k in 0..lead {
            push(ctx(bc + k, nc + k), &mut rows, &mut dropped);
        }
        let hidden = tail - lead;
        if hidden > 0 {
            push(fold(bc + lead, nc + lead, hidden), &mut rows, &mut dropped);
        }
    }

    if dropped > 0 {
        rows.push(truncated_display_row(dropped));
    }
    (rows, dropped)
}

use super::align::{AlignedRow, Cell, CellKind, align_rows};

#[derive(Clone)]
pub struct HalfCell {
    pub kind: CellKind,
    pub no: Option<u32>,
    pub text: SharedString,
    pub syntax_runs: Vec<(Range<usize>, Hsla)>,
    pub change_runs: Vec<Range<usize>>,
    pub tone: ChangeTone,
}

#[derive(Clone)]
pub enum SplitRow {
    Header(HeaderParts),
    Note(SharedString),
    Fold(FoldBlock<SplitRow>),
    Pair { left: HalfCell, right: HalfCell },
}

fn resolve_half(
    cell: Cell,
    lines: &[&str],
    syntax: &[Vec<(Range<usize>, Hsla)>],
    change: Option<(&[Range<usize>], ChangeTone)>,
) -> HalfCell {
    let (no, text, syntax_runs, change_runs, tone) = match cell.kind {
        CellKind::Phantom => (
            None,
            SharedString::default(),
            Vec::<(Range<usize>, Hsla)>::new(),
            Vec::new(),
            ChangeTone::Full,
        ),
        _ => {
            let idx = cell.line.unwrap_or(0);
            let text = lines.get(idx as usize).copied().unwrap_or("");
            let (runs, tone) = change.unwrap_or((&[], ChangeTone::Full));
            (
                Some(idx + 1),
                text.to_string().into(),
                line_syntax(syntax, idx),
                clip_runs(runs, text.len()),
                tone,
            )
        }
    };
    HalfCell {
        kind: cell.kind,
        no,
        text,
        syntax_runs,
        change_runs,
        tone,
    }
}

fn split_pair_row(
    left: Cell,
    right: Cell,
    base_lines: &[&str],
    new_lines: &[&str],
    syn_old: &[Vec<(Range<usize>, Hsla)>],
    syn_new: &[Vec<(Range<usize>, Hsla)>],
    hunks: &[DiffHunk],
) -> SplitRow {
    let left_change = match (left.kind, left.line) {
        (CellKind::Removed, Some(line)) => {
            hunk_for_base_line(hunks, line).map(|h| (h.base_line_runs(line), h.tone))
        }
        _ => None,
    };
    let right_change = match (right.kind, right.line) {
        (CellKind::Added, Some(line)) => {
            hunk_for_new_line(hunks, line).map(|h| (h.new_line_runs(line), h.tone))
        }
        _ => None,
    };
    SplitRow::Pair {
        left: resolve_half(left, base_lines, syn_old, left_change),
        right: resolve_half(right, new_lines, syn_new, right_change),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_split_rows_from_hunk_windows(
    file: &FileDiff,
    base_lines: &[&str],
    new_lines: &[&str],
    syn_old: &[Vec<(Range<usize>, Hsla)>],
    syn_new: &[Vec<(Range<usize>, Hsla)>],
    rows: &mut Vec<SplitRow>,
    dropped: &mut usize,
) {
    let emit_pair = |left: Cell, right: Cell, rows: &mut Vec<SplitRow>, dropped: &mut usize| {
        if rows.len() >= MAX_DISPLAY_ROWS {
            *dropped += 1;
        } else {
            rows.push(split_pair_row(
                left,
                right,
                base_lines,
                new_lines,
                syn_old,
                syn_new,
                &file.hunks,
            ));
        }
    };
    let emit_fold =
        |base_start: u32, new_start: u32, n: u32, rows: &mut Vec<SplitRow>, dropped: &mut usize| {
            if n == 0 {
                return;
            }
            if rows.len() >= MAX_DISPLAY_ROWS {
                *dropped += 1;
            } else {
                rows.push(folded_split_row(&file.path, base_start, new_start, n));
            }
        };
    let emit_context_range = |base_start: u32,
                              base_end: u32,
                              new_start: u32,
                              rows: &mut Vec<SplitRow>,
                              dropped: &mut usize| {
        let count = base_end.saturating_sub(base_start);
        for k in 0..count {
            emit_pair(
                Cell {
                    kind: CellKind::Context,
                    line: Some(base_start + k),
                },
                Cell {
                    kind: CellKind::Context,
                    line: Some(new_start + k),
                },
                rows,
                dropped,
            );
        }
    };

    #[derive(Clone, Copy)]
    struct Window {
        first_hunk: usize,
        last_hunk_exclusive: usize,
        base_start: u32,
        base_end: u32,
        new_start: u32,
        new_end: u32,
    }

    let mut windows: Vec<Window> = Vec::new();
    for (hunk_index, h) in file.hunks.iter().enumerate() {
        let base_start = h.base_row_range.start.saturating_sub(CONTEXT_LINES);
        let base_end = (h.base_row_range.end + CONTEXT_LINES).min(base_lines.len() as u32);
        let new_start = h.new_row_range.start.saturating_sub(CONTEXT_LINES);
        let new_end = (h.new_row_range.end + CONTEXT_LINES).min(new_lines.len() as u32);
        if let Some(last) = windows.last_mut()
            && base_start <= last.base_end
            && new_start <= last.new_end
        {
            last.last_hunk_exclusive = hunk_index + 1;
            last.base_end = last.base_end.max(base_end);
            last.new_end = last.new_end.max(new_end);
        } else {
            windows.push(Window {
                first_hunk: hunk_index,
                last_hunk_exclusive: hunk_index + 1,
                base_start,
                base_end,
                new_start,
                new_end,
            });
        }
    }

    let mut bc = 0u32;
    let mut nc = 0u32;
    for window in windows {
        emit_fold(
            bc,
            nc,
            window
                .base_start
                .saturating_sub(bc)
                .min(window.new_start.saturating_sub(nc)),
            rows,
            dropped,
        );
        let mut context_base = window.base_start.max(bc);
        let mut context_new = window.new_start.max(nc);
        for h in &file.hunks[window.first_hunk..window.last_hunk_exclusive] {
            emit_context_range(
                context_base,
                h.base_row_range.start,
                context_new,
                rows,
                dropped,
            );

            let rem_start = h.base_row_range.start;
            let add_start = h.new_row_range.start;
            let rem_len = h.base_row_range.end - rem_start;
            let add_len = h.new_row_range.end - add_start;
            for k in 0..rem_len.max(add_len) {
                let left = if k < rem_len {
                    Cell {
                        kind: CellKind::Removed,
                        line: Some(rem_start + k),
                    }
                } else {
                    Cell {
                        kind: CellKind::Phantom,
                        line: None,
                    }
                };
                let right = if k < add_len {
                    Cell {
                        kind: CellKind::Added,
                        line: Some(add_start + k),
                    }
                } else {
                    Cell {
                        kind: CellKind::Phantom,
                        line: None,
                    }
                };
                emit_pair(left, right, rows, dropped);
            }
            context_base = h.base_row_range.end;
            context_new = h.new_row_range.end;
        }
        emit_context_range(context_base, window.base_end, context_new, rows, dropped);
        bc = window.base_end;
        nc = window.new_end;
    }

    let remaining = (base_lines.len() as u32)
        .saturating_sub(bc)
        .min((new_lines.len() as u32).saturating_sub(nc));
    emit_fold(bc, nc, remaining, rows, dropped);
}

#[cfg(test)]
pub fn build_split_rows(files: &[FileDiff], syntax: Option<&DiffSyntax>) -> (Vec<SplitRow>, usize) {
    let caches = build_file_row_caches(files, syntax);
    build_split_rows_with_caches(files, &caches)
}

pub fn build_split_rows_with_caches(
    files: &[FileDiff],
    caches: &[FileRowCache],
) -> (Vec<SplitRow>, usize) {
    let mut rows: Vec<SplitRow> = Vec::new();
    let mut dropped = 0usize;

    for (file_idx, file) in files.iter().enumerate() {
        if rows.len() >= MAX_DISPLAY_ROWS {
            dropped += 1;
            continue;
        }
        let (added, removed) = file.line_counts();
        rows.push(SplitRow::Header(HeaderParts::for_file(
            file, added, removed,
        )));

        if file.is_binary {
            rows.push(SplitRow::Note(
                "Diff not shown (binary or large file)".into(),
            ));
            continue;
        }

        let base_lines: Vec<&str> = file.base_text.lines().collect();
        let new_lines: Vec<&str> = file.new_text.lines().collect();
        let fallback_cache;
        let cache = match caches.get(file_idx) {
            Some(cache) => cache,
            None => {
                fallback_cache = FileRowCache::default();
                &fallback_cache
            }
        };
        let syn_old = &cache.syn_old;
        let syn_new = &cache.syn_new;
        if base_lines.len() + new_lines.len() > MAX_FULL_SPLIT_ALIGN_LINES {
            build_split_rows_from_hunk_windows(
                file,
                &base_lines,
                &new_lines,
                syn_old,
                syn_new,
                &mut rows,
                &mut dropped,
            );
            continue;
        }
        let aligned = align_rows(&file.hunks, base_lines.len() as u32, new_lines.len() as u32);
        let emit_pair = |a: &AlignedRow, rows: &mut Vec<SplitRow>, dropped: &mut usize| {
            if rows.len() >= MAX_DISPLAY_ROWS {
                *dropped += 1;
            } else {
                rows.push(split_pair_row(
                    a.left,
                    a.right,
                    &base_lines,
                    &new_lines,
                    syn_old,
                    syn_new,
                    &file.hunks,
                ));
            }
        };
        let emit_fold =
            |hidden_rows: &[AlignedRow], rows: &mut Vec<SplitRow>, dropped: &mut usize| {
                if hidden_rows.is_empty() {
                    return;
                }
                if rows.len() >= MAX_DISPLAY_ROWS {
                    *dropped += 1;
                } else {
                    let first = hidden_rows[0];
                    let base_start = first.left.line.unwrap_or(0);
                    let new_start = first.right.line.unwrap_or(0);
                    rows.push(folded_split_row(
                        &file.path,
                        base_start,
                        new_start,
                        hidden_rows.len() as u32,
                    ));
                }
            };
        let is_ctx =
            |a: &AlignedRow| a.left.kind == CellKind::Context && a.right.kind == CellKind::Context;
        let total = aligned.len();
        let mut i = 0;
        while i < total {
            if is_ctx(&aligned[i]) {
                let mut j = i;
                while j < total && is_ctx(&aligned[j]) {
                    j += 1;
                }
                let run = (j - i) as u32;
                let lead = if i == 0 { 0 } else { CONTEXT_LINES.min(run) };
                let trail = if j == total {
                    0
                } else {
                    CONTEXT_LINES.min(run - lead)
                };
                let hidden = run - lead - trail;
                for k in 0..lead as usize {
                    debug_assert!(i + k < total, "lead index out of bounds");
                    if let Some(a) = aligned.get(i + k) {
                        emit_pair(a, &mut rows, &mut dropped);
                    }
                }
                if hidden > 0 {
                    let start = i + lead as usize;
                    let end = start + hidden as usize;
                    emit_fold(&aligned[start..end], &mut rows, &mut dropped);
                }
                for k in 0..trail as usize {
                    let off = lead as usize + hidden as usize + k;
                    debug_assert!(i + off < total, "trail index out of bounds");
                    if let Some(a) = aligned.get(i + off) {
                        emit_pair(a, &mut rows, &mut dropped);
                    }
                }
                i = j;
            } else {
                emit_pair(&aligned[i], &mut rows, &mut dropped);
                i += 1;
            }
        }
    }

    if dropped > 0 {
        rows.push(truncated_split_note(dropped));
    }
    (rows, dropped)
}

pub fn apply_collapse_unified(
    rows: &[DisplayRow],
    anchors: &[(String, usize)],
    collapsed: &HashSet<String>,
) -> (Vec<DisplayRow>, Vec<(String, usize)>) {
    let mut out = Vec::with_capacity(rows.len());
    let mut out_anchors = Vec::with_capacity(anchors.len());
    for (index, (path, start)) in anchors.iter().enumerate() {
        let Some(header) = rows.get(*start) else {
            continue;
        };
        let end = anchors
            .get(index + 1)
            .map(|(_, next_start)| *next_start)
            .unwrap_or(rows.len())
            .min(rows.len());
        out_anchors.push((path.clone(), out.len()));
        if collapsed.contains(path) {
            out.push(header.clone());
        } else if let Some(segment) = rows.get(*start..end) {
            out.extend_from_slice(segment);
        }
    }
    (out, out_anchors)
}

pub fn apply_collapse_split(
    rows: &[SplitRow],
    anchors: &[(String, usize)],
    collapsed: &HashSet<String>,
) -> (Vec<SplitRow>, Vec<(String, usize)>) {
    let mut out = Vec::with_capacity(rows.len());
    let mut out_anchors = Vec::with_capacity(anchors.len());
    for (index, (path, start)) in anchors.iter().enumerate() {
        let end = anchors
            .get(index + 1)
            .map(|(_, next_start)| *next_start)
            .unwrap_or(rows.len())
            .min(rows.len());
        out_anchors.push((path.clone(), out.len()));
        if collapsed.contains(path) {
            match rows.get(*start) {
                Some(row @ SplitRow::Header(_)) => out.push(row.clone()),
                _ => {
                    out_anchors.pop();
                    continue;
                }
            }
        } else if let Some(segment) = rows.get(*start..end) {
            out.extend_from_slice(segment);
        }
    }
    (out, out_anchors)
}

fn source_file_index(files: &[FileDiff], path: &str) -> Option<usize> {
    files.iter().position(|file| file.path == path)
}

fn unified_fold_rows(
    file: &FileDiff,
    cache: &FileRowCache,
    base_start: u32,
    new_start: u32,
    count: u32,
) -> Vec<DisplayRow> {
    let new_lines: Vec<&str> = file.new_text.lines().collect();
    (0..count)
        .map(|k| {
            let bi = base_start + k;
            let ni = new_start + k;
            context_row(
                &new_lines,
                ni,
                Some(bi + 1),
                Some(ni + 1),
                line_syntax(&cache.syn_new, ni),
            )
        })
        .collect()
}

fn split_fold_rows(
    file: &FileDiff,
    cache: &FileRowCache,
    base_start: u32,
    new_start: u32,
    count: u32,
) -> Vec<SplitRow> {
    let base_lines: Vec<&str> = file.base_text.lines().collect();
    let new_lines: Vec<&str> = file.new_text.lines().collect();
    (0..count)
        .map(|k| {
            split_pair_row(
                Cell {
                    kind: CellKind::Context,
                    line: Some(base_start + k),
                },
                Cell {
                    kind: CellKind::Context,
                    line: Some(new_start + k),
                },
                &base_lines,
                &new_lines,
                &cache.syn_old,
                &cache.syn_new,
                &file.hunks,
            )
        })
        .collect()
}

pub fn apply_expanded_unified_with_sources(
    rows: &[DisplayRow],
    anchors: &[(String, usize)],
    expanded: &HashSet<String>,
    files: &[FileDiff],
    caches: &[FileRowCache],
) -> (Vec<DisplayRow>, Vec<(String, usize)>) {
    let mut out = Vec::with_capacity(rows.len().min(MAX_DISPLAY_ROWS));
    let mut out_anchors = Vec::with_capacity(anchors.len());
    let mut next_anchor = 0usize;
    let mut current_file_idx = None;
    let mut dropped = 0usize;

    for (i, row) in rows.iter().enumerate() {
        while anchors
            .get(next_anchor)
            .is_some_and(|(_, header_row)| *header_row == i)
        {
            if let Some((path, _)) = anchors.get(next_anchor) {
                if out.len() < MAX_DISPLAY_ROWS {
                    out_anchors.push((path.clone(), out.len()));
                }
                current_file_idx = source_file_index(files, path);
            }
            next_anchor += 1;
        }

        push_display_capped(row.clone(), &mut out, &mut dropped);
        if row.kind == RowKind::Fold
            && row
                .fold_key
                .as_ref()
                .is_some_and(|key| expanded.contains(key.as_ref()))
        {
            if !row.folded_rows.is_empty() {
                extend_display_capped(row.folded_rows.iter().cloned(), &mut out, &mut dropped);
            } else if let (Some(file_idx), Some(base_start), Some(new_start)) =
                (current_file_idx, row.fold_base_start, row.fold_new_start)
                && let Some(file) = files.get(file_idx)
            {
                let fallback_cache;
                let cache = match caches.get(file_idx) {
                    Some(cache) => cache,
                    None => {
                        fallback_cache = FileRowCache::default();
                        &fallback_cache
                    }
                };
                extend_display_capped(
                    unified_fold_rows(file, cache, base_start, new_start, row.fold_count),
                    &mut out,
                    &mut dropped,
                );
            }
        }
    }

    if dropped > 0 {
        out.push(truncated_display_row(dropped));
    }
    (out, out_anchors)
}

pub fn apply_expanded_split_with_sources(
    rows: &[SplitRow],
    anchors: &[(String, usize)],
    expanded: &HashSet<String>,
    files: &[FileDiff],
    caches: &[FileRowCache],
) -> (Vec<SplitRow>, Vec<(String, usize)>) {
    let mut out = Vec::with_capacity(rows.len().min(MAX_DISPLAY_ROWS));
    let mut out_anchors = Vec::with_capacity(anchors.len());
    let mut next_anchor = 0usize;
    let mut current_file_idx = None;
    let mut dropped = 0usize;

    for (i, row) in rows.iter().enumerate() {
        while anchors
            .get(next_anchor)
            .is_some_and(|(_, header_row)| *header_row == i)
        {
            if let Some((path, _)) = anchors.get(next_anchor) {
                if out.len() < MAX_DISPLAY_ROWS {
                    out_anchors.push((path.clone(), out.len()));
                }
                current_file_idx = source_file_index(files, path);
            }
            next_anchor += 1;
        }

        push_split_capped(row.clone(), &mut out, &mut dropped);
        if let SplitRow::Fold(fold) = row
            && expanded.contains(fold.key.as_ref())
        {
            if !fold.rows.is_empty() {
                extend_split_capped(fold.rows.iter().cloned(), &mut out, &mut dropped);
            } else if let Some(file_idx) = current_file_idx
                && let Some(file) = files.get(file_idx)
            {
                let fallback_cache;
                let cache = match caches.get(file_idx) {
                    Some(cache) => cache,
                    None => {
                        fallback_cache = FileRowCache::default();
                        &fallback_cache
                    }
                };
                extend_split_capped(
                    split_fold_rows(file, cache, fold.base_start, fold.new_start, fold.count),
                    &mut out,
                    &mut dropped,
                );
            }
        }
    }

    if dropped > 0 {
        out.push(truncated_split_note(dropped));
    }
    (out, out_anchors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_material_clears_only_the_base_fills_of_the_palette() {
        let ui = crate::theme::default_dark();
        let base = palette(ui);
        let clear = gpui::transparent_black();

        let unchanged = base.on_material(false);
        assert_eq!(unchanged.context_bg, base.context_bg);
        assert_eq!(unchanged.gutter_bg, base.gutter_bg);
        assert_eq!(unchanged.phantom_bg, base.phantom_bg);

        let material = base.on_material(true);
        assert_eq!(material.context_bg, clear);
        assert_eq!(material.gutter_bg, clear);
        assert_eq!(material.phantom_bg, clear);
        assert_eq!(material.header_bg, base.header_bg);
        assert_eq!(material.header_bg.a, 1.0);
        assert_eq!(material.add_bg, base.add_bg);
        assert_eq!(material.add_bar, base.add_bar);
        assert_eq!(material.add_gutter_bg, base.add_gutter_bg);
    }

    fn modified_file(base: &str, new: &str) -> FileDiff {
        FileDiff {
            path: "a.rs".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: base.to_string(),
            new_text: new.to_string(),
            hunks: crate::diff::engine::compute_hunks(base, new),
            is_binary: false,
        }
    }

    #[test]
    fn unified_rows_carry_change_runs_on_both_sides_of_a_modified_block() {
        let file = modified_file("let x = old;\n", "let x = new;\n");
        let (rows, _) = build_display_rows(std::slice::from_ref(&file), None);
        let removed = rows
            .iter()
            .find(|r| r.kind == RowKind::Removed)
            .expect("removed row");
        let added = rows
            .iter()
            .find(|r| r.kind == RowKind::Added)
            .expect("added row");
        assert_eq!(removed.change_runs, vec![8..11]);
        assert_eq!(added.change_runs, vec![8..11]);
        assert_eq!(removed.tone, ChangeTone::Full);
        assert_eq!(added.tone, ChangeTone::Full);
        assert!(
            rows.iter()
                .filter(|r| r.kind == RowKind::Context)
                .all(|r| r.change_runs.is_empty())
        );
    }

    #[test]
    fn unified_insertion_rows_have_no_change_runs() {
        let file = modified_file("a\nc\n", "a\nb\nc\n");
        let (rows, _) = build_display_rows(std::slice::from_ref(&file), None);
        let added: Vec<&DisplayRow> = rows.iter().filter(|r| r.kind == RowKind::Added).collect();
        assert_eq!(added.len(), 1);
        assert!(added[0].change_runs.is_empty());
        assert_eq!(added[0].tone, ChangeTone::Full);
    }

    #[test]
    fn split_pairs_carry_change_runs_left_and_right() {
        let file = modified_file("fn a() -> u8 {\n", "fn b() -> u16 {\n");
        let (rows, _) = build_split_rows(std::slice::from_ref(&file), None);
        let pair = rows
            .iter()
            .find_map(|row| match row {
                SplitRow::Pair { left, right }
                    if left.kind == CellKind::Removed && right.kind == CellKind::Added =>
                {
                    Some((left, right))
                }
                _ => None,
            })
            .expect("changed pair");
        assert!(!pair.0.change_runs.is_empty(), "left side has runs");
        assert!(!pair.1.change_runs.is_empty(), "right side has runs");
        assert!(
            pair.0
                .change_runs
                .iter()
                .all(|r| r.end <= pair.0.text.len())
        );
        assert!(
            pair.1
                .change_runs
                .iter()
                .all(|r| r.end <= pair.1.text.len())
        );
    }

    #[test]
    fn split_phantom_and_insertion_cells_have_no_runs() {
        let file = modified_file("a\nc\n", "a\nb\nc\n");
        let (rows, _) = build_split_rows(std::slice::from_ref(&file), None);
        let (left, right) = rows
            .iter()
            .find_map(|row| match row {
                SplitRow::Pair { left, right } if right.kind == CellKind::Added => {
                    Some((left, right))
                }
                _ => None,
            })
            .expect("insertion pair");
        assert_eq!(left.kind, CellKind::Phantom);
        assert!(left.change_runs.is_empty());
        assert!(right.change_runs.is_empty());
    }

    #[test]
    fn whitespace_only_block_rows_are_muted() {
        let base = "a\nb\n";
        let new = "a\n   \nb\n";
        let options = crate::diff::DiffOptions {
            highlight: crate::diff::HighlightPolicy::Words,
            whitespace: crate::diff::ComparisonPolicy::IgnoreWhitespaces,
        };
        let mut file = modified_file(base, new);
        file.hunks = crate::diff::engine::compute_hunks_with(base, new, options);
        let (rows, _) = build_display_rows(std::slice::from_ref(&file), None);
        let changed: Vec<&DisplayRow> = rows
            .iter()
            .filter(|r| matches!(r.kind, RowKind::Added | RowKind::Removed))
            .collect();
        assert_eq!(changed.len(), 1);
        assert!(changed.iter().all(|r| r.tone == ChangeTone::Muted));
        assert!(changed.iter().all(|r| r.change_runs.is_empty()));
        let (split, _) = build_split_rows(std::slice::from_ref(&file), None);
        assert!(split.iter().any(|row| matches!(
            row,
            SplitRow::Pair { left, right }
                if left.kind == CellKind::Phantom && right.tone == ChangeTone::Muted
        )));
    }

    #[test]
    fn binary_file_rows_have_no_runs_and_the_dock_keeps_building() {
        let binary = FileDiff {
            path: "blob.bin".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: String::new(),
            new_text: String::new(),
            hunks: Vec::new(),
            is_binary: true,
        };
        let text = modified_file("x\n", "y\n");
        let (rows, _) = build_display_rows(&[binary, text], None);
        assert!(rows.iter().any(|r| r.kind == RowKind::Binary));
        assert!(rows.iter().any(|r| r.kind == RowKind::Added));
        assert!(
            rows.iter()
                .filter(|r| r.kind != RowKind::Added && r.kind != RowKind::Removed)
                .all(|r| r.change_runs.is_empty())
        );
    }

    #[test]
    fn long_line_runs_stay_inside_the_text_and_the_row_cap_holds() {
        let base = format!("{}\n", "x".repeat(10_000));
        let new = format!("{}y\n", "x".repeat(10_000));
        let mut base_text = base.clone();
        let mut new_text = new.clone();
        for i in 0..(MAX_DISPLAY_ROWS + 20) {
            base_text.push_str(&format!("old{i}\n"));
            new_text.push_str(&format!("new{i}\n"));
        }
        let file = modified_file(&base_text, &new_text);
        let (rows, dropped) = build_display_rows(std::slice::from_ref(&file), None);
        assert!(dropped > 0);
        assert_eq!(rows.len(), MAX_DISPLAY_ROWS + 1);
        for row in &rows {
            for run in &row.change_runs {
                assert!(run.end <= row.text.len());
            }
        }
    }

    #[test]
    fn clip_runs_bounds_every_run_to_the_text() {
        assert_eq!(clip_runs(&[2..5, 8..40, 50..60], 10), vec![2..5, 8..10]);
        assert!(clip_runs(std::slice::from_ref(&(10..12)), 10).is_empty());
    }

    fn unified_line_numbers(file: &FileDiff) -> (Vec<u32>, Vec<u32>) {
        let (rows, _) = build_display_rows(std::slice::from_ref(file), None);
        (
            rows.iter().filter_map(|r| r.old_no).collect(),
            rows.iter().filter_map(|r| r.new_no).collect(),
        )
    }

    fn split_line_numbers(file: &FileDiff) -> (Vec<u32>, Vec<u32>) {
        let (rows, _) = build_split_rows(std::slice::from_ref(file), None);
        let mut left = Vec::new();
        let mut right = Vec::new();
        for row in &rows {
            if let SplitRow::Pair { left: l, right: r } = row {
                left.extend(l.no);
                right.extend(r.no);
            }
        }
        (left, right)
    }

    #[test]
    fn a_line_matched_against_the_phantom_last_line_still_reaches_the_rows() {
        let file = modified_file(
            "\t \n,c,\nac  yy\n;x1;\n,cx1\t,\n",
            "b,  \t\n\n\na \nyyc;  \n\nb \n",
        );
        let expected = ((1..=5).collect::<Vec<u32>>(), (1..=7).collect::<Vec<u32>>());
        assert_eq!(unified_line_numbers(&file), expected);
        assert_eq!(split_line_numbers(&file), expected);
    }

    #[test]
    fn a_trailing_line_left_unpaired_by_the_policy_still_reaches_the_rows() {
        let base = "alpha\nbeta\n   ";
        let new = "gamma\n";
        let options = crate::diff::DiffOptions {
            highlight: crate::diff::HighlightPolicy::Words,
            whitespace: crate::diff::ComparisonPolicy::TrimWhitespaces,
        };
        let mut file = modified_file(base, new);
        file.hunks = crate::diff::engine::compute_hunks_with(base, new, options);
        assert_eq!(unified_line_numbers(&file), (vec![1, 2, 3], vec![1]));
        assert_eq!(split_line_numbers(&file), (vec![1, 2, 3], vec![1]));
    }

    #[test]
    fn file_header_row_carries_typed_segments() {
        let file = FileDiff {
            path: "src/diff/rows.rs".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: "a\n".into(),
            new_text: "b\n".into(),
            hunks: crate::diff::engine::compute_hunks("a\n", "b\n"),
            is_binary: false,
        };
        let (added, removed) = file.line_counts();
        let (rows, _) = build_display_rows(std::slice::from_ref(&file), None);
        let header = rows
            .iter()
            .find(|r| r.kind == RowKind::FileHeader)
            .and_then(|r| r.header.as_ref())
            .expect("file-header row must carry HeaderParts");
        assert_eq!(header.path.as_ref(), "src/diff/rows.rs");
        assert!(header.old_path.is_none());
        assert_eq!(header.change, FileChange::Modified);
        assert_eq!((header.added, header.removed), (added, removed));
    }

    #[test]
    fn a_renamed_file_header_keeps_its_previous_path() {
        let file = FileDiff {
            path: "src/new.rs".into(),
            change: FileChange::Renamed,
            old_path: Some("src/old.rs".into()),
            base_text: "a\n".into(),
            new_text: "a\n".into(),
            hunks: Vec::new(),
            is_binary: false,
        };
        let (rows, _) = build_split_rows(std::slice::from_ref(&file), None);
        let Some(SplitRow::Header(header)) = rows.first() else {
            panic!("a split file starts with its header row");
        };
        assert_eq!(header.path.as_ref(), "src/new.rs");
        assert_eq!(
            header.old_path.as_ref().map(|p| p.as_ref()),
            Some("src/old.rs")
        );
    }

    #[test]
    fn a_header_that_follows_a_file_body_starts_after_the_body_gap() {
        let offsets = offsets_with_body_gaps(
            [
                (FILE_HEADER_HEIGHT, true),
                (ROW_HEIGHT, false),
                (FILE_HEADER_HEIGHT, true),
                (FILE_HEADER_HEIGHT, true),
            ]
            .into_iter(),
            4,
        );
        assert_eq!(
            offsets,
            vec![
                0.0,
                FILE_HEADER_HEIGHT,
                FILE_HEADER_HEIGHT + ROW_HEIGHT,
                FILE_HEADER_HEIGHT * 2.0 + ROW_HEIGHT + FILE_BODY_GAP,
                FILE_HEADER_HEIGHT * 3.0 + ROW_HEIGHT + FILE_BODY_GAP,
            ]
        );
    }

    #[test]
    fn unified_collapses_distant_context_into_fold() {
        let mut base = String::from("OLD\n");
        let mut new = String::from("NEW\n");
        for i in 1..30 {
            base.push_str(&format!("ctx{i}\n"));
            new.push_str(&format!("ctx{i}\n"));
        }
        let hunks = crate::diff::engine::compute_hunks(&base, &new);
        let file = FileDiff {
            path: "a.txt".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: base,
            new_text: new,
            hunks,
            is_binary: false,
        };
        let (rows, dropped) = build_display_rows(&[file], None);
        assert_eq!(dropped, 0);

        let folds: Vec<&DisplayRow> = rows.iter().filter(|r| r.kind == RowKind::Fold).collect();
        assert_eq!(folds.len(), 1, "exactly one collapsed region");
        assert!(
            folds[0].text.contains("26"),
            "fold hides 29 - 3 = 26 lines, got {:?}",
            folds[0].text
        );

        let ctx = rows.iter().filter(|r| r.kind == RowKind::Context).count();
        assert_eq!(ctx, CONTEXT_LINES as usize, "only bordering context kept");

        assert!(rows.len() < 10, "folded row count {} too large", rows.len());
    }

    #[test]
    fn unified_expands_fold_marker_in_place() {
        let mut base = String::from("OLD\n");
        let mut new = String::from("NEW\n");
        for i in 1..30 {
            base.push_str(&format!("ctx{i}\n"));
            new.push_str(&format!("ctx{i}\n"));
        }
        let file = FileDiff {
            path: "a.txt".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: base.clone(),
            new_text: new.clone(),
            hunks: crate::diff::engine::compute_hunks(&base, &new),
            is_binary: false,
        };
        let (rows, _) = build_display_rows(std::slice::from_ref(&file), None);
        let fold_idx = rows
            .iter()
            .position(|r| r.kind == RowKind::Fold)
            .expect("fixture should contain a fold");
        let key = rows[fold_idx]
            .fold_key
            .as_ref()
            .expect("fold has a stable key")
            .to_string();
        let hidden = rows[fold_idx].fold_count as usize;
        let mut expanded = HashSet::new();
        expanded.insert(key);
        let caches = build_file_row_caches(std::slice::from_ref(&file), None);

        let (open_rows, anchors) = apply_expanded_unified_with_sources(
            &rows,
            &[("a.txt".into(), 0)],
            &expanded,
            std::slice::from_ref(&file),
            &caches,
        );

        assert_eq!(anchors, vec![("a.txt".into(), 0)]);
        assert_eq!(open_rows.len(), rows.len() + hidden);
        assert!(matches!(open_rows[fold_idx].kind, RowKind::Fold));
        assert!(matches!(open_rows[fold_idx + 1].kind, RowKind::Context));
    }

    #[test]
    fn split_collapses_distant_context_into_fold() {
        let mut base = String::from("OLD\n");
        let mut new = String::from("NEW\n");
        for i in 1..30 {
            base.push_str(&format!("ctx{i}\n"));
            new.push_str(&format!("ctx{i}\n"));
        }
        let hunks = crate::diff::engine::compute_hunks(&base, &new);
        let file = FileDiff {
            path: "a.txt".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: base,
            new_text: new,
            hunks,
            is_binary: false,
        };
        let (rows, dropped) = build_split_rows(&[file], None);
        assert_eq!(dropped, 0);

        let folds = rows
            .iter()
            .filter(|r| matches!(r, SplitRow::Fold(_)))
            .count();
        assert_eq!(folds, 1, "exactly one collapsed region");

        let pairs = rows
            .iter()
            .filter(|r| matches!(r, SplitRow::Pair { .. }))
            .count();
        assert_eq!(pairs, 1 + CONTEXT_LINES as usize);
        assert!(rows.len() < 10, "folded row count {} too large", rows.len());
    }

    #[test]
    fn split_expands_fold_marker_in_place() {
        let mut base = String::from("OLD\n");
        let mut new = String::from("NEW\n");
        for i in 1..30 {
            base.push_str(&format!("ctx{i}\n"));
            new.push_str(&format!("ctx{i}\n"));
        }
        let file = FileDiff {
            path: "a.txt".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: base.clone(),
            new_text: new.clone(),
            hunks: crate::diff::engine::compute_hunks(&base, &new),
            is_binary: false,
        };
        let (rows, _) = build_split_rows(std::slice::from_ref(&file), None);
        let fold_idx = rows
            .iter()
            .position(|r| matches!(r, SplitRow::Fold(_)))
            .expect("fixture should contain a fold");
        let (key, hidden) = match &rows[fold_idx] {
            SplitRow::Fold(fold) => (fold.key.to_string(), fold.count as usize),
            _ => unreachable!(),
        };
        let mut expanded = HashSet::new();
        expanded.insert(key);
        let caches = build_file_row_caches(std::slice::from_ref(&file), None);

        let (open_rows, anchors) = apply_expanded_split_with_sources(
            &rows,
            &[("a.txt".into(), 0)],
            &expanded,
            std::slice::from_ref(&file),
            &caches,
        );

        assert_eq!(anchors, vec![("a.txt".into(), 0)]);
        assert_eq!(open_rows.len(), rows.len() + hidden);
        assert!(matches!(open_rows[fold_idx], SplitRow::Fold(_)));
        assert!(matches!(open_rows[fold_idx + 1], SplitRow::Pair { .. }));
    }

    #[test]
    fn unified_fold_expansion_respects_display_row_cap() {
        let mut base = String::from("OLD\n");
        let mut new = String::from("NEW\n");
        for i in 1..(MAX_DISPLAY_ROWS + 100) {
            base.push_str(&format!("ctx{i}\n"));
            new.push_str(&format!("ctx{i}\n"));
        }
        let file = FileDiff {
            path: "a.txt".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: base.clone(),
            new_text: new.clone(),
            hunks: crate::diff::engine::compute_hunks(&base, &new),
            is_binary: false,
        };
        let (rows, _) = build_display_rows(std::slice::from_ref(&file), None);
        let key = rows
            .iter()
            .find(|row| row.kind == RowKind::Fold)
            .and_then(|row| row.fold_key.as_ref())
            .expect("fixture should contain a fold")
            .to_string();
        let mut expanded = HashSet::new();
        expanded.insert(key);
        let caches = build_file_row_caches(std::slice::from_ref(&file), None);

        let (open_rows, _) = apply_expanded_unified_with_sources(
            &rows,
            &[("a.txt".into(), 0)],
            &expanded,
            std::slice::from_ref(&file),
            &caches,
        );

        assert_eq!(open_rows.len(), MAX_DISPLAY_ROWS + 1);
        assert!(
            open_rows
                .last()
                .is_some_and(|row| row.kind == RowKind::Truncated)
        );
    }

    #[test]
    fn split_fold_expansion_respects_display_row_cap() {
        let mut base = String::from("OLD\n");
        let mut new = String::from("NEW\n");
        for i in 1..(MAX_DISPLAY_ROWS + 100) {
            base.push_str(&format!("ctx{i}\n"));
            new.push_str(&format!("ctx{i}\n"));
        }
        let file = FileDiff {
            path: "a.txt".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: base.clone(),
            new_text: new.clone(),
            hunks: crate::diff::engine::compute_hunks(&base, &new),
            is_binary: false,
        };
        let (rows, _) = build_split_rows(std::slice::from_ref(&file), None);
        let key = rows
            .iter()
            .find_map(|row| match row {
                SplitRow::Fold(fold) => Some(fold.key.to_string()),
                _ => None,
            })
            .expect("fixture should contain a fold");
        let mut expanded = HashSet::new();
        expanded.insert(key);
        let caches = build_file_row_caches(std::slice::from_ref(&file), None);

        let (open_rows, _) = apply_expanded_split_with_sources(
            &rows,
            &[("a.txt".into(), 0)],
            &expanded,
            std::slice::from_ref(&file),
            &caches,
        );

        assert_eq!(open_rows.len(), MAX_DISPLAY_ROWS + 1);
        assert!(matches!(open_rows.last(), Some(SplitRow::Note(_))));
    }

    #[test]
    fn split_large_files_use_hunk_windows_instead_of_full_alignment() {
        let line_count = (MAX_FULL_SPLIT_ALIGN_LINES / 2) + 50;
        let changed = (line_count / 2) as u32;
        let mut base = String::new();
        let mut new = String::new();
        for i in 0..line_count {
            if i as u32 == changed {
                base.push_str("old\n");
                new.push_str("new\n");
            } else {
                base.push_str(&format!("ctx{i}\n"));
                new.push_str(&format!("ctx{i}\n"));
            }
        }
        let file = FileDiff {
            path: "large.txt".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: base,
            new_text: new,
            hunks: vec![crate::diff::engine::DiffHunk::plain(
                changed..changed + 1,
                changed..changed + 1,
            )],
            is_binary: false,
        };

        let (rows, dropped) = build_split_rows(&[file], None);
        assert_eq!(dropped, 0);
        assert!(
            rows.len() < 20,
            "large split diff should be windowed, got {} rows",
            rows.len()
        );

        let folds = rows
            .iter()
            .filter(|row| matches!(row, SplitRow::Fold(_)))
            .count();
        assert_eq!(folds, 2, "head and tail context should be folded");

        let changed_pairs = rows
            .iter()
            .filter(|row| {
                matches!(
                    row,
                    SplitRow::Pair { left, right }
                        if left.kind == CellKind::Removed && right.kind == CellKind::Added
                )
            })
            .count();
        assert_eq!(changed_pairs, 1);
    }

    #[test]
    fn split_large_file_hunk_windows_merge_overlapping_context() {
        let line_count = (MAX_FULL_SPLIT_ALIGN_LINES / 2) + 50;
        let first_changed = 100u32;
        let second_changed = first_changed + 2;
        let mut base = String::new();
        let mut new = String::new();
        for i in 0..line_count {
            match i as u32 {
                n if n == first_changed => {
                    base.push_str("old-a\n");
                    new.push_str("new-a\n");
                }
                n if n == second_changed => {
                    base.push_str("old-b\n");
                    new.push_str("new-b\n");
                }
                _ => {
                    base.push_str(&format!("ctx{i}\n"));
                    new.push_str(&format!("ctx{i}\n"));
                }
            }
        }
        let file = FileDiff {
            path: "large.txt".into(),
            change: FileChange::Modified,
            old_path: None,
            base_text: base,
            new_text: new,
            hunks: vec![
                crate::diff::engine::DiffHunk::plain(
                    first_changed..first_changed + 1,
                    first_changed..first_changed + 1,
                ),
                crate::diff::engine::DiffHunk::plain(
                    second_changed..second_changed + 1,
                    second_changed..second_changed + 1,
                ),
            ],
            is_binary: false,
        };

        let (rows, dropped) = build_split_rows(std::slice::from_ref(&file), None);
        assert_eq!(dropped, 0);

        let changed_pairs = rows
            .iter()
            .filter(|row| {
                matches!(
                    row,
                    SplitRow::Pair { left, right }
                        if left.kind == CellKind::Removed && right.kind == CellKind::Added
                )
            })
            .count();
        assert_eq!(changed_pairs, 2);

        let duplicated_second_change_as_context = rows.iter().any(|row| {
            matches!(
                row,
                SplitRow::Pair { left, right }
                    if left.kind == CellKind::Context
                        && right.kind == CellKind::Context
                        && left.no == Some(second_changed + 1)
                        && right.no == Some(second_changed + 1)
            )
        });
        assert!(!duplicated_second_change_as_context);
    }
}
