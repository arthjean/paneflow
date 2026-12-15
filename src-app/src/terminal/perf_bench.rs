use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui::{Font, FontStyle, FontWeight, Styled, px};
use paneflow_terminal_ghostty as ghostty;

use crate::theme::ThemePalette;

use crate::bench_harness::{
    Direction, Metric, SegmentTimer, allocation_counters, measure, measure_segments,
    process_cpu_time, publish, refuse_debug_profile,
};

use super::bench_corpus::{CORPUS_SEED, deterministic_streams};
use super::element::{
    CellDimensions, LayoutCacheKey, LayoutInputs, LayoutState, ROW_LAYOUTS_BUILT, RowLayoutCache,
    TerminalRenderCache, base_font, decoration_and_sprite_counts, embedded_mono_cell_metrics,
    layout_from_snapshot, layout_from_snapshot_cached, overscan_row_layout,
    overscan_rows_to_lay_out, paint_decoration_paths, paint_sprite_paths,
};
use super::ghostty_session::{
    CellMirror, RUNTIME_LOOP_ATTENTIVE_REASONS, RUNTIME_LOOP_GATE_WAITS, RUNTIME_LOOP_IDLE_WAITS,
    RUNTIME_LOOP_ITERATIONS, RUNTIME_LOOP_MESSAGES, RUNTIME_LOOP_QUIET_WAITS,
    simulate_gate_trickle,
};
use super::pty_session::TerminalState;
use super::types::{Content, OverscanRow, Point};

const SCROLLBACK_LINES: usize = 10_000;

fn terminal(cols: usize, rows: usize) -> ghostty::DisplayTerminal {
    let size = ghostty::WindowSize::new(cols, rows, 8, 16).expect("valid benchmark grid");
    ghostty::DisplayTerminal::new(
        size,
        SCROLLBACK_LINES,
        ghostty::TerminalAppearance::default(),
    )
    .expect("libghostty must initialize")
}

fn fill(terminal: &mut ghostty::DisplayTerminal, rows: usize) {
    let streams = deterministic_streams();
    let mut lines = 0usize;
    while lines < rows * 3 {
        for stream in &streams {
            terminal.feed(stream).expect("corpus must parse");
            terminal.feed(b"\x1b[0m\r\n").expect("newline must parse");
            lines += 1;
        }
    }
}

fn scroll_chunk(index: usize) -> Vec<u8> {
    format!(
        "\x1b[38;5;{}m{index:>7}\x1b[0m  streaming output line with words, numbers 0123456789 and a path src/lib.rs:42\r\n",
        index % 256
    )
    .into_bytes()
}

fn echo_chunk(index: usize, rows: usize) -> Vec<u8> {
    format!("\x1b[{rows};1Hprompt> {index:06}").into_bytes()
}

#[derive(Default)]
struct Publisher {
    mirror: CellMirror,
    front: Option<Content>,
}

impl Publisher {
    fn publish(&mut self, terminal: &mut ghostty::DisplayTerminal) -> &Content {
        let snapshot = terminal.snapshot().expect("snapshot must succeed");
        let content = self.mirror.publish(snapshot);
        if let Some(previous) = self.front.replace(content) {
            self.mirror.recycle(previous);
        }
        self.front.as_ref().expect("a frame was just published")
    }
}

fn bench_font() -> Font {
    Font {
        family: "test-mono".into(),
        features: gpui::FontFeatures::default(),
        fallbacks: None,
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    }
}

fn layout(
    content: &Content,
    cols: usize,
    rows: usize,
    theme: &crate::theme::ColorPalette,
    palette: &ThemePalette,
    minimum_contrast: f32,
) {
    let state = layout_from_snapshot(layout_inputs(
        content,
        cols,
        rows,
        theme,
        palette,
        minimum_contrast,
    ));
    std::hint::black_box(state);
}

fn layout_inputs<'a>(
    content: &Content,
    cols: usize,
    rows: usize,
    theme: &'a crate::theme::ColorPalette,
    palette: &'a ThemePalette,
    minimum_contrast: f32,
) -> LayoutInputs<'a> {
    LayoutInputs {
        cells: content.cells.clone(),
        cursor: None,
        selection_range: None,
        search_highlights: &[],
        display_offset: content.display_offset,
        history_size: content.history_size,
        desired_cols: cols,
        desired_rows: rows,
        first_visible_row: 0,
        last_visible_row: rows as i32,
        dims: CellDimensions {
            cell_width: px(8.0),
            line_height: px(16.0),
        },
        base_font: bench_font(),
        theme,
        palette,
        exited: None,
        exit_signal: None,
        integrated_glyphs_enabled: true,
        color_emoji_enabled: true,
        minimum_contrast,
    }
}

fn idle_wakeups_per_second(settle: Duration, window: Duration) -> f64 {
    std::thread::sleep(settle);
    let before = RUNTIME_LOOP_ITERATIONS.load(Ordering::Relaxed);
    let started = Instant::now();
    std::thread::sleep(window);
    let after = RUNTIME_LOOP_ITERATIONS.load(Ordering::Relaxed);
    (after - before) as f64 / started.elapsed().as_secs_f64()
}

fn publish_scenarios(metrics: &mut Vec<Metric>) -> Content {
    let mut sample = None;
    for (cols, rows) in [(220usize, 60usize), (120, 40)] {
        let mut term = terminal(cols, rows);
        fill(&mut term, rows);
        let mut publisher = Publisher::default();
        let mut index = 0usize;
        let name = if cols == 220 {
            "publish_scroll_220x60"
        } else {
            "publish_scroll_120x40"
        };
        metrics.push(measure(
            name,
            "one scrolled line fed, then snapshot plus conversion to the neutral Content (rows that only moved are reused)",
            20,
            300,
            || {
                index += 1;
                term.feed(&scroll_chunk(index)).expect("chunk must parse");
                std::hint::black_box(publisher.publish(&mut term));
            },
        ));
        if cols == 220 {
            let mut index = 0usize;
            metrics.push(measure(
                "publish_echo_220x60",
                "one keystroke echo on the bottom row, then snapshot plus conversion (one row dirty)",
                20,
                300,
                || {
                    index += 1;
                    term.feed(&echo_chunk(index, rows)).expect("chunk must parse");
                    std::hint::black_box(publisher.publish(&mut term));
                },
            ));
            sample = publisher.front.take();
        }
    }
    sample.expect("the 220x60 scenario publishes at least once")
}

fn render_hold_and_overscan_scenarios(metrics: &mut Vec<Metric>) {
    let mut term = terminal(200, 60);
    term.enable_render_hold().expect("render hold must install");
    fill(&mut term, 60);
    let mut index = 0usize;
    metrics.push(measure_segments(
        "render_hold_capture_200x60",
        "a hold begins on a fully dirty 200x60 screen: the callback captures the frame into the render state",
        20,
        300,
        |timer| {
            index += 1;
            term.feed(b"\x1b[?2026l").expect("hold release must parse");
            term.feed(&scroll_chunk(index)).expect("chunk must parse");
            timer.time(|| term.feed(b"\x1b[?2026h").expect("hold must parse"));
        },
    ));

    let mut term = terminal(220, 60);
    fill(&mut term, 60);
    term.set_overscan(1, 1)
        .expect("overscan request must apply");
    let mut publisher = Publisher::default();
    let mut index = 0usize;
    metrics.push(measure(
        "publish_scroll_overscan_220x60",
        "publish_scroll_220x60 with a {1, 1} overscan request (the bottom-pinned viewport captures the row above)",
        20,
        300,
        || {
            index += 1;
            term.feed(&scroll_chunk(index)).expect("chunk must parse");
            std::hint::black_box(publisher.publish(&mut term));
        },
    ));
}

const ACC_OVERHEAD_BUDGET_PERCENT: f64 = 10.0;

fn acc_overhead_percent(baseline_ns: f64, corrected_ns: f64) -> Option<f64> {
    (baseline_ns > 0.0).then(|| (corrected_ns - baseline_ns) / baseline_ns * 100.0)
}

fn acc_overhead_line(baseline_ns: f64, corrected_ns: f64) -> String {
    match acc_overhead_percent(baseline_ns, corrected_ns) {
        None => "PANEFLOW_BENCH_NOTE layout_220x60 reported no timing, so the layout_220x60_acc60 delta is unavailable".to_owned(),
        Some(delta) if delta > ACC_OVERHEAD_BUDGET_PERCENT => format!(
            "PANEFLOW_BENCH_WARNING layout_220x60_acc60 is {delta:+.1}% against layout_220x60, above the {ACC_OVERHEAD_BUDGET_PERCENT:.0}% contrast correction budget"
        ),
        Some(delta) => format!(
            "PANEFLOW_BENCH_NOTE layout_220x60_acc60 is {delta:+.1}% against layout_220x60, within the {ACC_OVERHEAD_BUDGET_PERCENT:.0}% contrast correction budget"
        ),
    }
}

fn layout_scenario(metrics: &mut Vec<Metric>, content: &Content) -> String {
    let theme = crate::theme::default_dark();
    let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
    let automatic = paneflow_config::schema::TerminalConfig::DEFAULT_MINIMUM_CONTRAST;
    let baseline = measure(
        "layout_220x60",
        "window-free layout pass over a full 220x60 snapshot: batched runs, background rects, contrast",
        10,
        200,
        || layout(content, 220, 60, &theme, &palette, 0.0),
    );
    let corrected = measure(
        "layout_220x60_acc60",
        "the same layout pass with the automatic contrast correction on: truecolor and indexed foregrounds corrected once per run",
        10,
        200,
        || layout(content, 220, 60, &theme, &palette, automatic),
    );
    let delta = acc_overhead_line(baseline.value, corrected.value);
    metrics.push(baseline);
    metrics.push(corrected);
    delta
}

fn incremental_layout_scenarios(metrics: &mut Vec<Metric>) {
    let theme = crate::theme::default_dark();
    let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
    for (name, cached, scrolling) in [
        ("layout_echo_uncached_220x60", false, false),
        ("layout_echo_cached_220x60", true, false),
        ("layout_scroll_uncached_220x60", false, true),
        ("layout_scroll_cached_220x60", true, true),
    ] {
        let mut terminal = terminal(220, 60);
        fill(&mut terminal, 60);
        let mut publisher = Publisher::default();
        let mut cache = RowLayoutCache::default();
        let mut index = 0;
        metrics.push(measure(name, "native feed plus snapshot, neutral conversion and layout; paired cached and uncached paths share the workload", 20, 300, || {
            index += 1;
            let chunk = if scrolling { scroll_chunk(index) } else { echo_chunk(index, 60) };
            terminal.feed(&chunk).expect("benchmark output parses");
            let content = publisher.publish(&mut terminal);
            let inputs = layout_inputs(content, 220, 60, &theme, &palette, 0.0);
            let state = if cached {
                layout_from_snapshot_cached(inputs, &content.row_versions, 0, &mut cache)
            } else {
                layout_from_snapshot(inputs)
            };
            std::hint::black_box(state);
        }));
    }
}

const SHIFTED_LAYOUT_BUDGET_RATIO: f64 = 1.10;

fn shifted_layout_line(unshifted_p95: Option<f64>, shifted_p95: Option<f64>) -> String {
    match unshifted_p95.zip(shifted_p95).filter(|(unshifted, _)| *unshifted > 0.0) {
        None => "PANEFLOW_BENCH_NOTE layout_echo_unshifted_uncached_220x60 or its shifted twin reported no p95, so the shifted layout ratio is unavailable".to_owned(),
        Some((unshifted, shifted)) if shifted / unshifted > SHIFTED_LAYOUT_BUDGET_RATIO => format!(
            "PANEFLOW_BENCH_WARNING layout_echo_shifted_uncached_220x60 p95 is {:.3}x layout_echo_unshifted_uncached_220x60, above the {SHIFTED_LAYOUT_BUDGET_RATIO:.2}x budget",
            shifted / unshifted
        ),
        Some((unshifted, shifted)) => format!(
            "PANEFLOW_BENCH_NOTE layout_echo_shifted_uncached_220x60 p95 is {:.3}x layout_echo_unshifted_uncached_220x60, within the {SHIFTED_LAYOUT_BUDGET_RATIO:.2}x budget",
            shifted / unshifted
        ),
    }
}

fn shifted_layout_scenario(metrics: &mut Vec<Metric>) -> String {
    let theme = crate::theme::default_dark();
    let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
    let dims = CellDimensions {
        cell_width: px(8.0),
        line_height: px(16.0),
    };
    let mut p95 = [None, None];
    for (slot, (name, shifted)) in [
        ("layout_echo_unshifted_uncached_220x60", false),
        ("layout_echo_shifted_uncached_220x60", true),
    ]
    .into_iter()
    .enumerate()
    {
        let mut terminal = terminal(220, 60);
        fill(&mut terminal, 60);
        for line in 0..=60 {
            terminal
                .feed(&scroll_chunk(line))
                .expect("chunk must parse");
        }
        terminal
            .set_overscan(1, 1)
            .expect("overscan request must apply");
        let mut publisher = Publisher::default();
        assert!(
            publisher
                .publish(&mut terminal)
                .overscan_rows
                .iter()
                .any(|row| row.viewport_y == -1),
            "both frames must carry a captured row above the viewport"
        );
        let mut index = 0;
        let metric = measure(
            name,
            "the same 220x60 echo frame with a {1, 1} overscan request, laid out uncached with and without a sub-line pixel offset (the shifted frame also lays out the row above)",
            20,
            300,
            || {
                index += 1;
                terminal
                    .feed(&echo_chunk(index, 60))
                    .expect("benchmark output parses");
                let content = publisher.publish(&mut terminal);
                let state =
                    layout_from_snapshot(layout_inputs(content, 220, 60, &theme, &palette, 0.0));
                let above = content
                    .overscan_rows
                    .iter()
                    .find(|row| shifted && row.viewport_y == -1)
                    .map(|row| {
                        overscan_row_layout(
                            &row.cells,
                            220,
                            dims,
                            bench_font(),
                            &theme,
                            &palette,
                            (true, true, 0.0),
                            0,
                        )
                    });
                std::hint::black_box((state, above));
            },
        );
        p95[slot] = metric.p95;
        metrics.push(metric);
    }
    shifted_layout_line(p95[0], p95[1])
}

const USER_SCROLL_DIMS: CellDimensions = CellDimensions {
    cell_width: px(8.0),
    line_height: px(16.0),
};
const USER_SCROLL_WARMUP: usize = 20;
const USER_SCROLL_ITERS: usize = 300;

fn user_scroll_frame(
    cache: &mut TerminalRenderCache,
    content: &Content,
    shifted: bool,
    theme: &crate::theme::ColorPalette,
    palette: &ThemePalette,
) -> Arc<LayoutState> {
    let key =
        LayoutCacheKey::for_bench(content.generation, USER_SCROLL_DIMS, bench_font(), shifted);
    if let Some(current) = cache.current_layout(&key) {
        return current;
    }
    let (above, below) = overscan_rows_to_lay_out(&content.overscan_rows, 60, shifted);
    let lay_out_row = |row: &OverscanRow| {
        overscan_row_layout(
            &row.cells,
            220,
            USER_SCROLL_DIMS,
            bench_font(),
            theme,
            palette,
            (true, true, 0.0),
            0,
        )
    };
    let above: Vec<LayoutState> = above.into_iter().map(lay_out_row).collect();
    let below: Vec<LayoutState> = below.into_iter().map(lay_out_row).collect();
    cache.rebuild_layout(key, |rows| {
        layout_from_snapshot_cached(
            layout_inputs(content, 220, 60, theme, palette, 0.0),
            &content.row_versions,
            0,
            rows,
        )
        .with_overscan(above, below)
    })
}

fn scrolled_up_terminal(above: u16, below: u16) -> ghostty::DisplayTerminal {
    let mut terminal = terminal(220, 60);
    fill(&mut terminal, 60);
    for line in 0..=120 {
        terminal
            .feed(&scroll_chunk(line))
            .expect("chunk must parse");
    }
    terminal
        .set_overscan(above, below)
        .expect("overscan request must apply");
    terminal
        .scroll(ghostty::Scroll::Delta(30))
        .expect("the viewport scrolls into the history");
    terminal
}

fn row_layouts_per_frame(before: u64) -> f64 {
    let built = ROW_LAYOUTS_BUILT.load(Ordering::Relaxed) - before;
    built as f64 / (USER_SCROLL_WARMUP + USER_SCROLL_ITERS) as f64
}

fn user_scroll_scenarios(metrics: &mut Vec<Metric>) {
    let theme = crate::theme::default_dark();
    let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());

    let (above, below) = crate::terminal::ghostty_session::SMOOTH_SCROLL_OVERSCAN;
    let mut terminal = scrolled_up_terminal(above, below);
    let mut publisher = Publisher::default();
    let content = publisher.publish(&mut terminal).clone();
    assert!(
        content.display_offset > 0
            && content.overscan_rows.iter().any(|row| row.viewport_y == -1)
            && content.overscan_rows.iter().any(|row| row.viewport_y == 60),
        "the fraction frame sits in the history with captured rows on each side"
    );
    let mut cache = TerminalRenderCache::default();
    std::hint::black_box(user_scroll_frame(
        &mut cache, &content, true, &theme, &palette,
    ));
    let before = ROW_LAYOUTS_BUILT.load(Ordering::Relaxed);
    metrics.push(measure(
        "user_scroll_fraction_220x60",
        "a 220x60 frame scrolled into the history where only the painted sub-row shift changes: the element's layout cache key holds the content generation and whether the overscan rows are laid out, not the fraction",
        USER_SCROLL_WARMUP,
        USER_SCROLL_ITERS,
        || {
            std::hint::black_box(user_scroll_frame(&mut cache, &content, true, &theme, &palette));
        },
    ));
    metrics.push(Metric::count(
        "user_scroll_fraction_220x60_row_layouts_per_frame",
        "rows",
        row_layouts_per_frame(before),
        "row layouts built (cache misses) per user_scroll_fraction_220x60 frame",
    ));

    let mut terminal = scrolled_up_terminal(above, below);
    let mut publisher = Publisher::default();
    let mut cache = TerminalRenderCache::default();
    let mut upward = true;
    let before = ROW_LAYOUTS_BUILT.load(Ordering::Relaxed);
    metrics.push(measure(
        "user_scroll_row_cross_220x60_overscan_10x10",
        "a one-row viewport move of a 220x60 terminal in the history with the {10, 10} smooth scroll overscan: scroll, publish, then the element's cached layout with the overscan rows on each side laid out",
        USER_SCROLL_WARMUP,
        USER_SCROLL_ITERS,
        || {
            let delta = if upward { 1 } else { -1 };
            upward = !upward;
            terminal
                .scroll(ghostty::Scroll::Delta(delta))
                .expect("the viewport moves one row");
            let content = publisher.publish(&mut terminal);
            std::hint::black_box(user_scroll_frame(&mut cache, content, true, &theme, &palette));
        },
    ));
    metrics.push(Metric::count(
        "user_scroll_row_cross_220x60_overscan_10x10_row_layouts_per_frame",
        "rows",
        row_layouts_per_frame(before),
        "row layouts built (cache misses) per user_scroll_row_cross_220x60_overscan_10x10 frame",
    ));
}

fn service_tail_scenarios(metrics: &mut Vec<Metric>) {
    for (name, bytes) in [
        (
            "service_spaces_220x60",
            (" ".repeat(220) + "\r\n").repeat(60).into_bytes(),
        ),
        (
            "service_spaces_8192",
            (" ".repeat(8192) + "\r\n").into_bytes(),
        ),
        (
            "service_text_220x60",
            "\x1b[32m INFO  http://localhost:5173/ src/main.rs:42 operation complete\x1b[0m\r\n"
                .repeat(60)
                .into_bytes(),
        ),
    ] {
        metrics.push(measure(
            name,
            "service-output parser plus extraction, including whitespace-heavy terminal redraws",
            10,
            100,
            || {
                let mut tail = super::service_detector::ServiceOutputTail::default();
                tail.advance(std::hint::black_box(&bytes));
                std::hint::black_box(tail.recent_lines());
            },
        ));
    }
}

fn line_text_scenario(metrics: &mut Vec<Metric>) {
    let (cols, rows) = (220usize, 60usize);
    let state = TerminalState::new_display_only(rows, cols);
    let mut text = String::new();
    for index in 0..rows * 2 {
        text.push_str(&format!(
            "{index:>5} a line with a link https://example.com/{index} and a path src/main.rs:{index}\n"
        ));
    }
    state.write_output(text.as_bytes());
    let backend = state.session_backend();
    let point = Point::new((rows / 2) as i32, 3);
    metrics.push(measure(
        "line_text_at_220x60",
        "text of one hovered row extracted from the published snapshot (link detection input)",
        20,
        500,
        || {
            std::hint::black_box(backend.line_text_at(point));
        },
    ));
}

fn render_thread_lookups(metrics: &mut Vec<Metric>) {
    metrics.push(measure(
        "base_font_resolve",
        "the base Font the renderer resolves for every pane on every frame",
        100,
        20_000,
        || {
            std::hint::black_box(base_font());
        },
    ));
    metrics.push(measure(
        "active_theme_read",
        "the theme read the layout pass makes for every pane on every frame",
        100,
        20_000,
        || {
            std::hint::black_box(crate::theme::active_palette());
        },
    ));
}

fn gate_scenario(metrics: &mut Vec<Metric>) {
    let publishes = simulate_gate_trickle(Duration::from_millis(2), 1_000);
    metrics.push(Metric::count(
        "gate_trickle_publishes",
        "frames per 1000 chunks",
        publishes as f64,
        "grid changes arriving every 2 ms with the queue drained: frames the publish gate lets through",
    ));
}

fn idle_scenarios(metrics: &mut Vec<Metric>) {
    {
        let display = TerminalState::new_display_only(24, 80);
        let rate = idle_wakeups_per_second(Duration::from_millis(200), Duration::from_secs(1));
        metrics.push(Metric::count(
            "idle_wakeups_display_per_s",
            "wakeups/s",
            rate,
            "runtime loop iterations per second of a display-only session with nothing to do",
        ));
        drop(display);
        std::thread::sleep(Duration::from_millis(200));
    }
    let cwd = std::env::current_dir().ok();
    match TerminalState::new(cwd, 1, 1, Some((80, 24)), None) {
        Ok(shell) => {
            let silent_for = Duration::from_millis(1_500);
            let give_up = Instant::now() + Duration::from_secs(15);
            let mut last_change = Instant::now();
            let mut last_bytes = shell.processed_output_bytes_for_test();
            while last_change.elapsed() < silent_for && Instant::now() < give_up {
                std::thread::sleep(Duration::from_millis(100));
                let bytes = shell.processed_output_bytes_for_test();
                if bytes != last_bytes {
                    last_bytes = bytes;
                    last_change = Instant::now();
                }
            }
            let bytes_before = shell.processed_output_bytes_for_test();
            let quiet_before = RUNTIME_LOOP_QUIET_WAITS.load(Ordering::Relaxed);
            let idle_before = RUNTIME_LOOP_IDLE_WAITS.load(Ordering::Relaxed);
            let gate_before = RUNTIME_LOOP_GATE_WAITS.load(Ordering::Relaxed);
            let messages_before = RUNTIME_LOOP_MESSAGES.load(Ordering::Relaxed);
            RUNTIME_LOOP_ATTENTIVE_REASONS.store(0, Ordering::Relaxed);
            let rate = idle_wakeups_per_second(Duration::ZERO, Duration::from_secs(1));
            let bytes = shell.processed_output_bytes_for_test() - bytes_before;
            let quiet = RUNTIME_LOOP_QUIET_WAITS.load(Ordering::Relaxed) - quiet_before;
            let idle = RUNTIME_LOOP_IDLE_WAITS.load(Ordering::Relaxed) - idle_before;
            let gate = RUNTIME_LOOP_GATE_WAITS.load(Ordering::Relaxed) - gate_before;
            let messages = RUNTIME_LOOP_MESSAGES.load(Ordering::Relaxed) - messages_before;
            let reasons = RUNTIME_LOOP_ATTENTIVE_REASONS.swap(0, Ordering::Relaxed);
            println!(
                "PANEFLOW_BENCH_NOTE idle shell: {bytes} PTY bytes parsed, {quiet} quiet, {idle} idle, {gate} gate waits, {messages} messages, attentive reasons {reasons:#b} during the window"
            );
            metrics.push(Metric::count(
                "idle_wakeups_shell_per_s",
                "wakeups/s",
                rate,
                "runtime loop iterations per second of a live shell session sitting at its prompt",
            ));
            drop(shell);
            std::thread::sleep(Duration::from_millis(500));
        }
        Err(error) => {
            println!("PANEFLOW_BENCH_SKIP idle_wakeups_shell_per_s: {error}");
        }
    }
}

fn pipeline_scenario(metrics: &mut Vec<Metric>) {
    const ROUNDS: usize = 10;
    let (cols, rows) = (220usize, 60usize);
    let mut term = terminal(cols, rows);
    fill(&mut term, rows);
    let streams = deterministic_streams();
    let bytes = streams.iter().map(Vec::len).sum::<usize>() * ROUNDS;
    let mut publisher = Publisher::default();
    let mut publishes = 0usize;
    let (bytes_before, calls_before) = allocation_counters();
    let started = Instant::now();
    for _ in 0..ROUNDS {
        for stream in &streams {
            term.feed(stream).expect("corpus must parse");
            std::hint::black_box(publisher.publish(&mut term));
            publishes += 1;
        }
    }
    let wall = started.elapsed();
    let (bytes_after, calls_after) = allocation_counters();
    let throughput = bytes as f64 / wall.as_secs_f64() / (1024.0 * 1024.0);
    metrics.push(Metric {
        name: "pipeline_corpus_mib_s",
        unit: "MiB/s",
        direction: Direction::HigherIsBetter,
        value: throughput,
        p95: None,
            p99: None,
        mean: Some(wall.as_nanos() as f64 / publishes as f64),
        alloc_bytes_per_iter: Some((bytes_after - bytes_before) as f64 / publishes as f64),
        allocs_per_iter: Some((calls_after - calls_before) as f64 / publishes as f64),
        iters: publishes,
        note: "corpus streams fed one per batch with a publish after each: parse plus snapshot plus conversion throughput",
        available: true,
        samples_ns: Vec::new(),
    });
}

const PATH_BENCH_COLS: usize = 200;
const PATH_BENCH_ROWS: usize = 50;
const PATH_BENCH_FONT_SIZE: f32 = 14.0;
const PATH_BENCH_SCALE_FACTOR: f32 = 2.0;
const TAB_STRIP_BADGES: usize = 12;
const TAB_STRIP_PITCH: f32 = 140.0;
const BOX_DRAWING_ROW: &str = "╭╮╰╯╱╲╳";

type PathPaint = Rc<dyn Fn(&mut gpui::Window, &mut gpui::App)>;

struct PathPaintBench {
    paint: PathPaint,
    timer: Rc<RefCell<SegmentTimer>>,
}

impl gpui::Render for PathPaintBench {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        let paint = self.paint.clone();
        let timer = self.timer.clone();
        gpui::canvas(
            |_, _, _| {},
            move |_, _, window, cx| timer.borrow_mut().time(|| paint(window, cx)),
        )
        .size_full()
    }
}

fn measure_path_paint(
    cx: &mut gpui::TestAppContext,
    name: &'static str,
    note: &'static str,
    paint: PathPaint,
) -> Metric {
    let shared = Rc::new(RefCell::new(SegmentTimer::default()));
    let timer = shared.clone();
    let (_view, cx) = cx.add_window_view(move |_, _| PathPaintBench { paint, timer });
    cx.simulate_resize(gpui::size(px(1800.0), px(1000.0)));
    cx.simulate_scale_factor_change(PATH_BENCH_SCALE_FACTOR);
    measure_segments(name, note, 20, 300, |timer| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        *timer = std::mem::take(&mut *shared.borrow_mut());
    })
}

fn path_layout(bytes: &[u8]) -> super::element::LayoutState {
    let mut term = terminal(PATH_BENCH_COLS, PATH_BENCH_ROWS);
    term.feed(bytes).expect("path corpus must parse");
    let content = Publisher::default().publish(&mut term).clone();
    let theme = crate::theme::default_dark();
    let palette = ThemePalette::with_generation(&theme, crate::theme::theme_generation());
    layout_from_snapshot(layout_inputs(
        &content,
        PATH_BENCH_COLS,
        PATH_BENCH_ROWS,
        &theme,
        &palette,
        0.0,
    ))
}

fn screen_of(row: impl Fn(usize) -> String) -> Vec<u8> {
    (0..PATH_BENCH_ROWS)
        .map(|line| {
            let separator = if line + 1 < PATH_BENCH_ROWS {
                "\r\n"
            } else {
                ""
            };
            format!("{}{separator}", row(line))
        })
        .collect::<String>()
        .into_bytes()
}

fn curly_underline_screen() -> Vec<u8> {
    screen_of(|line| {
        let text: String = (0..PATH_BENCH_COLS)
            .map(|col| char::from(b'a' + ((line + col) % 26) as u8))
            .collect();
        format!("\x1b[4:3m{text}\x1b[0m")
    })
}

fn box_drawing_screen() -> Vec<u8> {
    screen_of(|_| {
        BOX_DRAWING_ROW
            .chars()
            .cycle()
            .take(PATH_BENCH_COLS)
            .collect()
    })
}

fn tab_strip_badges() -> Vec<gpui::Bounds<gpui::Pixels>> {
    (0..TAB_STRIP_BADGES)
        .map(|index| {
            gpui::Bounds::new(
                gpui::point(px(12.0 + TAB_STRIP_PITCH * index as f32), px(7.0)),
                gpui::size(
                    px(crate::pane::TAB_BADGE_WIDTH),
                    px(crate::pane::TAB_BADGE_HEIGHT),
                ),
            )
        })
        .collect()
}

fn path_scenarios(metrics: &mut Vec<Metric>) {
    let cell_metrics =
        embedded_mono_cell_metrics(px(PATH_BENCH_FONT_SIZE), PATH_BENCH_SCALE_FACTOR);
    let mut cx = gpui::TestAppContext::single();

    let badges = tab_strip_badges();
    let (background, ring) = crate::pane::tinted_badge_colors(gpui::rgba(0x4f7cffff));
    metrics.push(measure_path_paint(
        &mut cx,
        "paths_tab_strip_12_badges",
        "paint of 12 tab badges at scale 2, each building its light frame, ring, body, two-contour highlight band and rim (60 shapes) at their final bounds and binning those 5 paths",
        Rc::new(move |window, _| {
            for &bounds in &badges {
                crate::pane::paint_badge_tile(
                    bounds,
                    background,
                    ring,
                    crate::theme::active_palette().background.l > 0.5,
                    window,
                );
            }
        }),
    ));

    let curly = Rc::new(path_layout(&curly_underline_screen()));
    assert_eq!(
        decoration_and_sprite_counts(&curly).0,
        PATH_BENCH_ROWS,
        "every row of the curly corpus carries one curly underline"
    );
    metrics.push(measure_path_paint(
        &mut cx,
        "paths_curly_underline_200x50",
        "terminal decoration paint of a 200x50 screen with a curly underline on every row: one cached undercurl mask per cell, painted as a sprite at scale 2",
        Rc::new(move |window, cx| paint_decoration_paths(&curly, cell_metrics, window, cx)),
    ));

    let box_drawing = Rc::new(path_layout(&box_drawing_screen()));
    assert_eq!(
        decoration_and_sprite_counts(&box_drawing).1,
        PATH_BENCH_COLS * PATH_BENCH_ROWS,
        "every cell of the box-drawing corpus is an arc or a diagonal sprite"
    );
    metrics.push(measure_path_paint(
        &mut cx,
        "paths_box_drawing_200x50",
        "terminal sprite paint of a 200x50 screen of rounded corners and diagonals: one cached mask per arc, diagonal or cross, painted as a sprite at scale 2",
        Rc::new(move |window, cx| paint_sprite_paths(&box_drawing, cell_metrics, window, cx)),
    ));
}

#[test]
#[ignore = "terminal performance benchmark: run through benchmarks/terminal"]
fn terminal_pipeline_benchmark() {
    refuse_debug_profile();

    let mut metrics = Vec::new();
    let timed_started = Instant::now();
    let cpu_before = process_cpu_time();
    let sample = publish_scenarios(&mut metrics);
    render_hold_and_overscan_scenarios(&mut metrics);
    let acc_delta = layout_scenario(&mut metrics, &sample);
    incremental_layout_scenarios(&mut metrics);
    let shifted_layout = shifted_layout_scenario(&mut metrics);
    user_scroll_scenarios(&mut metrics);
    service_tail_scenarios(&mut metrics);
    line_text_scenario(&mut metrics);
    render_thread_lookups(&mut metrics);
    gate_scenario(&mut metrics);
    pipeline_scenario(&mut metrics);
    path_scenarios(&mut metrics);
    let cpu_share = (process_cpu_time() - cpu_before).as_secs_f64()
        / timed_started.elapsed().as_secs_f64().max(f64::EPSILON);
    metrics.push(crate::app::split_probe::split_latency_metric());
    println!("{acc_delta}");
    println!("{shifted_layout}");
    println!("PANEFLOW_BENCH_NOTE cpu share over the timed scenarios: {cpu_share:.2}");
    if cpu_share < 0.9 {
        println!(
            "PANEFLOW_BENCH_WARNING the process only got {:.0}% of a core while timing: another workload was competing, treat the timings as inflated",
            cpu_share * 100.0
        );
    }
    if std::env::var_os("PANEFLOW_BENCH_SKIP_IDLE").is_none() {
        idle_scenarios(&mut metrics);
    }

    publish(
        "paneflow-terminal-bench",
        "terminal",
        CORPUS_SEED,
        &metrics,
        Some(cpu_share),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shifted_layout_ratio_is_flagged_past_its_budget() {
        assert!(shifted_layout_line(Some(100.0), Some(110.0)).starts_with("PANEFLOW_BENCH_NOTE"));
        assert!(
            shifted_layout_line(Some(100.0), Some(111.0)).starts_with("PANEFLOW_BENCH_WARNING")
        );
        assert!(shifted_layout_line(None, Some(111.0)).contains("unavailable"));
        assert!(shifted_layout_line(Some(0.0), Some(111.0)).contains("unavailable"));
    }

    #[test]
    fn the_acc_delta_survives_a_corpus_with_nothing_to_correct() {
        assert_eq!(acc_overhead_percent(0.0, 0.0), None);
        assert!(acc_overhead_line(0.0, 0.0).contains("PANEFLOW_BENCH_NOTE"));
        let unchanged = acc_overhead_percent(1_000.0, 1_000.0).expect("a timed baseline compares");
        assert!(unchanged.abs() < f64::EPSILON);
    }

    #[test]
    fn the_acc_delta_is_flagged_past_the_budget() {
        let within = acc_overhead_line(1_000.0, 1_090.0);
        assert!(within.contains("PANEFLOW_BENCH_NOTE"), "{within}");
        assert!(within.contains("+9.0%"), "{within}");
        let over = acc_overhead_line(1_000.0, 1_130.0);
        assert!(over.contains("PANEFLOW_BENCH_WARNING"), "{over}");
        assert!(over.contains("+13.0%"), "{over}");
    }
}
