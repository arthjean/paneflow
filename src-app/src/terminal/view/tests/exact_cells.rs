use super::*;

static OPENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn record_the_address(url: String) -> std::io::Result<()> {
    OPENED.lock().unwrap().push(url);
    Ok(())
}

fn at(
    terminal: &Entity<TerminalView>,
    cx: &mut gpui::VisualTestContext,
    row: usize,
    column: f32,
) -> gpui::Point<gpui::Pixels> {
    terminal.read_with(cx, |view, _| {
        let origin = *view.element_origin.lock().unwrap();
        gpui::point(
            origin.x + view.cell_width * column,
            origin.y + view.line_height * (row as f32 + 0.5),
        )
    })
}

fn clipboard(cx: &mut gpui::VisualTestContext) -> Option<String> {
    cx.run_until_parked_with_frame();
    cx.platform()
        .read_clipboard(gpui::ClipboardKind::Standard)
        .and_then(|item| item.text())
}

fn copied(cx: &mut gpui::VisualTestContext) -> Option<String> {
    settle_until(cx, "the copied text", |cx| {
        clipboard(cx).is_some_and(|text| text != "kept")
    });
    clipboard(cx)
}

fn copied_by_a_drag(
    cx: &mut gpui::VisualTestContext,
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
) -> Option<String> {
    drag(cx, from, to);
    copied(cx)
}

fn drag(
    cx: &mut gpui::VisualTestContext,
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
) {
    let none = gpui::Modifiers::default();
    cx.platform().write_clipboard(
        gpui::ClipboardKind::Standard,
        ClipboardItem::new_string("kept".to_owned()),
    );
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
    cx.simulate_mouse_up(to, MouseButton::Left, none);
}

fn copied_by_clicks(
    cx: &mut gpui::VisualTestContext,
    position: gpui::Point<gpui::Pixels>,
    click_count: usize,
) -> Option<String> {
    click(cx, position, click_count);
    copied(cx)
}

fn click(
    cx: &mut gpui::VisualTestContext,
    position: gpui::Point<gpui::Pixels>,
    click_count: usize,
) {
    let modifiers = gpui::Modifiers::default();
    cx.platform().write_clipboard(
        gpui::ClipboardKind::Standard,
        ClipboardItem::new_string("kept".to_owned()),
    );
    cx.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers,
        button: MouseButton::Left,
        click_count,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position,
        modifiers,
        button: MouseButton::Left,
        click_count,
    });
}

fn sized_terminal(
    cx: &mut gpui::TestAppContext,
    scale: f32,
    font_size: f32,
) -> (
    Entity<TerminalView>,
    Entity<TerminalHost>,
    (usize, usize),
    gpui::VisualTestContext,
) {
    let (terminal, host, mut cx) = pumped_terminal_printing(cx, "");
    cx.simulate_scale_factor_change(scale);
    terminal.update(&mut cx, |view, cx| {
        view.terminal.font_size_override = Some(font_size);
        cx.notify();
    });
    assert_eq!(cx.update(|window, _| window.scale_factor()), scale);
    let grid = wait_for_the_grid(&terminal, &mut cx);
    (terminal, host, grid, cx)
}

fn paint(terminal: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext, output: &str) {
    publish_a_change(terminal, cx, output.as_bytes());
    settle_until(cx, "the drawn output", |cx| {
        terminal.read_with(cx, |view, _| {
            *view.painted_rows.lock().unwrap() == view.terminal.session_backend().published_rows()
        })
    });
}

const SIZES: [(f32, f32); 6] = [
    (1.0, 14.0),
    (1.25, 13.0),
    (1.5, 15.0),
    (2.0, 14.0),
    (2.0, 9.0),
    (3.0, 21.0),
];

#[gpui::test]
fn the_clipboard_holds_the_cells_under_the_pointer_at_every_size(cx: &mut gpui::TestAppContext) {
    let mut roundings = Vec::new();
    for (scale, font_size) in SIZES {
        let (terminal, _host, (columns, rows), mut cx) = sized_terminal(cx, scale, font_size);
        let cx = &mut cx;
        let cell = terminal.read_with(cx, |view, _| view.cell_width.as_f32());
        roundings.push(cell.round() - cell);
        let size = format!("a {cell} px cell, {columns} columns");
        let text: String = (0..columns)
            .map(|column| match column % 4 {
                0 => char::from(b'a' + (column / 4 / 10) as u8 % 26),
                1 => char::from(b'0' + (column / 4 % 10) as u8),
                2 => 'x',
                _ => ' ',
            })
            .collect();
        let wide: Vec<char> = (0..columns / 2)
            .filter_map(|pair| char::from_u32(0x4e00 + pair as u32))
            .collect();
        paint(
            &terminal,
            cx,
            &format!(
                "\x1b[2J\x1b[1;1H{text}\x1b[2;1H{}\x1b[{rows};1H{text}",
                wide.iter().collect::<String>()
            ),
        );

        let last = columns - 1;
        let inked = |column: usize| column % 4 != 3;
        let starts = [0, 1, columns / 2, columns * 2 / 3, last - 9];
        for row in [0, rows - 1] {
            for start in starts.into_iter().filter(|column| inked(*column)) {
                for end in [start + 1, start + 6, last]
                    .into_iter()
                    .filter(|c| inked(*c))
                {
                    let expected = &text[start..=end];
                    let left = at(&terminal, cx, row, start as f32 + 0.02);
                    let right = at(&terminal, cx, row, end as f32 + 0.98);
                    assert_eq!(
                        copied_by_a_drag(cx, left, right).as_deref(),
                        Some(expected),
                        "{size}: from {start} to {end} on row {row}"
                    );
                    assert_eq!(
                        copied_by_a_drag(cx, right, left).as_deref(),
                        Some(expected),
                        "{size}: from {end} back to {start} on row {row}"
                    );
                }
            }
        }

        let beyond = at(&terminal, cx, 0, columns as f32 + 0.5);
        let start = at(&terminal, cx, 0, (last - 9) as f32 + 0.02);
        assert_eq!(
            copied_by_a_drag(cx, start, beyond).as_deref(),
            Some(text[last - 9..].trim_end()),
            "{size}: past the last column"
        );

        for column in [0, 2, columns / 2, last - 9, last]
            .into_iter()
            .filter(|column| inked(*column))
        {
            let word = text[column / 4 * 4..].split(' ').next();
            for within in [0.02, 0.98] {
                let position = at(&terminal, cx, 0, column as f32 + within);
                assert_eq!(
                    copied_by_clicks(cx, position, 2).as_deref(),
                    word,
                    "{size}: a double click on column {column}"
                );
                assert_eq!(
                    copied_by_clicks(cx, position, 3).as_deref(),
                    Some(text.trim_end()),
                    "{size}: a triple click on column {column}"
                );
            }
        }

        for (first, final_one) in [(0, 3), (wide.len() / 2, wide.len() - 1)] {
            let expected: String = wide[first..=final_one].iter().collect();
            for (head, tail) in [(0.02, 1.98), (1.02, 0.98)] {
                let left = at(&terminal, cx, 1, first as f32 * 2.0 + head);
                let right = at(&terminal, cx, 1, final_one as f32 * 2.0 + tail);
                assert_eq!(
                    copied_by_a_drag(cx, left, right).as_deref(),
                    Some(expected.as_str()),
                    "{size}: wide characters {first} to {final_one}"
                );
            }
        }
    }
    assert!(
        roundings.iter().any(|rounding| *rounding > 0.2)
            && roundings.iter().any(|rounding| *rounding < -0.2),
        "the sizes cover cells rounded up and down: {roundings:?}"
    );
}

#[gpui::test]
fn a_link_ends_at_the_edge_of_its_last_cell_at_every_size(cx: &mut gpui::TestAppContext) {
    for (scale, font_size) in SIZES {
        let (terminal, _host, (columns, _), mut cx) = sized_terminal(cx, scale, font_size);
        let cx = &mut cx;
        let first = columns - 4;
        paint(
            &terminal,
            cx,
            &format!(
                "\x1b[2J\x1b[1;1Hx\x1b[1;{}H\x1b]8;;https://example.com/end\x1b\\open\x1b]8;;\x1b\\",
                first + 1
            ),
        );
        for (column, linked) in [
            (first as f32 + 0.02, true),
            (first as f32 - 0.02, false),
            (columns as f32 - 0.02, true),
        ] {
            let position = at(&terminal, cx, 0, column);
            cx.simulate_mouse_move(position, None, link_modifiers());
            settle_until(cx, "the link under the pointer", |cx| {
                terminal.read_with(cx, |view, _| view.ctrl_hovered_link.is_some()) == linked
            });
        }
    }
}

#[gpui::test]
fn a_press_on_a_line_that_left_the_screen_never_selects_the_line_that_took_its_place(
    cx: &mut gpui::TestAppContext,
) {
    let printed: String = (0..256)
        .map(|index| format!("INFO   message {index}\r\n"))
        .collect();
    let (terminal, _host, mut cx) = pumped_terminal_printing(cx, "");
    paint(&terminal, &mut cx, &printed);
    drawn_row(&terminal, &mut cx, "INFO");
    let from = at(&terminal, &mut cx, 0, 0.1);
    let to = at(&terminal, &mut cx, 0, 17.9);
    publish_without_drawing(&terminal, &mut cx, b"INFO   message 256\r\n");
    drag(&mut cx, from, to);
    assert_eq!(clipboard(&mut cx).as_deref(), Some("kept"));
    redraw(&mut cx);
    assert!(
        copied_by_a_drag(&mut cx, from, to).is_some_and(|text| text.starts_with("INFO   message "))
    );
}

#[gpui::test]
fn a_drag_that_ends_on_a_counter_selects_the_count_once_it_is_drawn(cx: &mut gpui::TestAppContext) {
    let (terminal, _host, mut cx) = pumped_terminal_printing(cx, "");
    paint(&terminal, &mut cx, "\x1b[2J\x1b[3;1Hbuilding 41 of 99");
    let from = at(&terminal, &mut cx, 2, 0.1);
    let to = at(&terminal, &mut cx, 2, 10.9);
    let none = gpui::Modifiers::default();
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    redraw(&mut cx);
    publish_a_change(&terminal, &mut cx, b"\x1b[3;10H42");
    cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
    settle_until(&mut cx, "the count under the pointer", |cx| {
        selected_text(&terminal, cx).as_deref() == Some("building 42")
    });
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    assert_eq!(copied(&mut cx).as_deref(), Some("building 42"));
}

#[gpui::test]
fn a_drag_missed_at_its_release_is_not_resumed_by_a_later_click(cx: &mut gpui::TestAppContext) {
    let (terminal, _host, mut cx) = pumped_terminal_printing(cx, "");
    paint(&terminal, &mut cx, "\x1b[2J\x1b[3;1Hbuilding 41 of 99");
    let from = at(&terminal, &mut cx, 2, 0.1);
    let word = at(&terminal, &mut cx, 2, 7.9);
    let to = at(&terminal, &mut cx, 2, 10.9);
    let none = gpui::Modifiers::default();
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(word, Some(MouseButton::Left), none);
    assert_eq!(
        selected_text(&terminal, &mut cx).as_deref(),
        Some("building")
    );
    redraw(&mut cx);

    publish_a_change(&terminal, &mut cx, b"\x1b[3;10H42");
    cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
    assert_eq!(
        selected_text(&terminal, &mut cx).as_deref(),
        Some("building")
    );
    cx.run_until_parked_with_frame();
    publish_a_change(&terminal, &mut cx, b"\x1b[3;10H43");
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    assert_eq!(copied(&mut cx).as_deref(), Some("building"));

    settle_until(&mut cx, "the last count", |cx| {
        terminal.read_with(cx, |view, _| {
            *view.painted_rows.lock().unwrap() == view.terminal.session_backend().published_rows()
        })
    });
    assert_eq!(
        copied_by_clicks(&mut cx, to, 4).as_deref(),
        Some("building")
    );
    assert_eq!(
        selected_text(&terminal, &mut cx).as_deref(),
        Some("building")
    );
}

#[gpui::test]
fn a_hover_past_the_last_cell_is_not_reported_to_the_program(cx: &mut gpui::TestAppContext) {
    use paneflow_api::methods::surface::{MouseAction, SurfaceEvent};

    let (terminal, _host, (columns, rows), mut cx) = sized_terminal(cx, 1.25, 13.0);
    let cx = &mut cx;
    paint(&terminal, cx, "\x1b[2J\x1b[Hready\x1b[?1003h\x1b[?1006h");
    let motions = |cx: &mut gpui::VisualTestContext| {
        let sent = terminal.read_with(cx, |view, _| view.terminal.pending_surface_events());
        sent.iter()
            .filter(|sent| {
                matches!(
                    sent.event,
                    SurfaceEvent::Mouse {
                        action: MouseAction::Motion,
                        ..
                    }
                )
            })
            .count()
    };
    let none = gpui::Modifiers::default();
    let inside = at(&terminal, cx, rows - 1, columns as f32 - 0.02);
    cx.simulate_mouse_move(inside, None, none);
    assert_eq!(motions(cx), 1);
    let right = at(&terminal, cx, 0, columns as f32 + 0.1);
    let below = at(&terminal, cx, rows, 0.5);
    for past in [right, below] {
        cx.simulate_mouse_move(past, None, none);
        assert_eq!(motions(cx), 1, "a hover at {past:?}");
    }
    cx.simulate_mouse_move(right, Some(MouseButton::Left), none);
    assert_eq!(motions(cx), 2, "a drag past the last column is reported");
}

#[gpui::test]
fn a_link_rewritten_in_place_opens_its_new_address(cx: &mut gpui::TestAppContext) {
    let link = |uri: usize| format!("\x1b[3;1H{}", links(uri..uri + 1).trim_end());
    let (terminal, _host, mut cx) = pumped_terminal_printing(cx, "");
    terminal.update(&mut cx, |view, _| view.open_url = record_the_address);
    paint(&terminal, &mut cx, &format!("\x1b[2J{}\x1b[5;1H1", link(0)));
    let position = at(&terminal, &mut cx, 2, 1.5);
    cx.simulate_mouse_move(position, None, link_modifiers());
    assert_eq!(
        hovered_uri(&terminal, &mut cx).as_deref(),
        Some("https://example.com/0")
    );
    paint(&terminal, &mut cx, &format!("{}\x1b[5;1H2", link(1)));
    cx.simulate_mouse_down(position, MouseButton::Left, link_modifiers());
    cx.simulate_mouse_up(position, MouseButton::Left, link_modifiers());
    settle_until(&mut cx, "the opened link", |_| {
        !OPENED.lock().unwrap().is_empty()
    });
    assert_eq!(*OPENED.lock().unwrap(), ["https://example.com/1"]);
}

#[gpui::test]
fn a_local_page_of_a_remote_pane_is_asked_for_through_a_forward(cx: &mut gpui::TestAppContext) {
    let (terminal, _host, mut cx) = pumped_terminal_printing(cx, "");
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = std::rc::Rc::clone(&asked);
    cx.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event: &TerminalEvent, _| {
            if let TerminalEvent::OpenForwardedPage(address) = event {
                seen.borrow_mut().push(address.page_at(9));
            }
        })
        .detach();
    });
    terminal.update(&mut cx, |view, _| {
        view.terminal.remote = true;
        view.open_url = |url| panic!("{url} opened on this computer");
    });
    let link = "\x1b[3;1H\x1b]8;;http://127.0.0.1:3000/app\x1b\\open\x1b]8;;\x1b\\";
    paint(&terminal, &mut cx, &format!("\x1b[2J{link}\x1b[5;1H1"));
    let position = at(&terminal, &mut cx, 2, 1.5);
    cx.simulate_mouse_move(position, None, link_modifiers());
    assert!(hovered_uri(&terminal, &mut cx).is_some());
    cx.simulate_mouse_down(position, MouseButton::Left, link_modifiers());
    cx.simulate_mouse_up(position, MouseButton::Left, link_modifiers());
    settle_until(&mut cx, "the asked page", |_| !asked.borrow().is_empty());
    assert_eq!(*asked.borrow(), ["http://localhost:9/app"]);
}

#[gpui::test]
fn a_workspace_link_opens_in_the_window(cx: &mut gpui::TestAppContext) {
    let (terminal, _host, mut cx) = pumped_terminal_printing(cx, "");
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = std::rc::Rc::clone(&asked);
    cx.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event: &TerminalEvent, _| {
            if let TerminalEvent::OpenWorkspaceLink(link) = event {
                seen.borrow_mut().push(link.clone());
            }
        })
        .detach();
    });
    terminal.update(&mut cx, |view, _| {
        view.open_url = |url| panic!("{url} left the window");
    });
    let link = "paneflow://workspace/4?host=ab";
    paint(
        &terminal,
        &mut cx,
        &format!("\x1b[2J\x1b[3;1H{link}\x1b[5;1H1"),
    );
    let position = at(&terminal, &mut cx, 2, 1.5);
    cx.simulate_mouse_move(position, None, link_modifiers());
    cx.simulate_mouse_down(position, MouseButton::Left, link_modifiers());
    cx.simulate_mouse_up(position, MouseButton::Left, link_modifiers());
    settle_until(&mut cx, "the asked workspace", |_| {
        !asked.borrow().is_empty()
    });
    assert_eq!(*asked.borrow(), [link]);
}

#[gpui::test]
fn a_file_link_of_a_remote_pane_is_asked_for_on_its_host(cx: &mut gpui::TestAppContext) {
    let (terminal, _host, mut cx) = pumped_terminal_printing(cx, "");
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = std::rc::Rc::clone(&asked);
    cx.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event: &TerminalEvent, _| match event {
            TerminalEvent::OpenRemoteFile(path) => seen.borrow_mut().push(path.clone()),
            TerminalEvent::OpenForwardedPage(address) => {
                seen.borrow_mut().push(address.page_at(9));
            }
            _ => {}
        })
        .detach();
    });
    terminal.update(&mut cx, |view, _| {
        view.terminal.remote = true;
        view.open_url = |url| panic!("{url} opened on this computer");
    });
    let printed = [
        "\x1b]8;;file://devbox/srv/my%20plot.png\x1b\\open\x1b]8;;\x1b\\",
        "out/plot.png:3",
        "http://localhost:3000/app",
    ];
    paint(
        &terminal,
        &mut cx,
        &format!("\x1b[2J\x1b[H{}", printed.join("\r\n")),
    );
    for (row, expected) in ["/srv/my plot.png", "out/plot.png", "http://localhost:9/app"]
        .into_iter()
        .enumerate()
    {
        let position = at(&terminal, &mut cx, row, 1.5);
        cx.simulate_mouse_move(position, None, link_modifiers());
        assert!(hovered_uri(&terminal, &mut cx).is_some(), "{expected}");
        cx.simulate_mouse_down(position, MouseButton::Left, link_modifiers());
        cx.simulate_mouse_up(position, MouseButton::Left, link_modifiers());
        settle_until(&mut cx, expected, |_| !asked.borrow().is_empty());
        assert_eq!(std::mem::take(&mut *asked.borrow_mut()), [expected]);
    }
}

#[gpui::test]
fn a_program_reads_the_cell_under_the_pointer_at_every_size(cx: &mut gpui::TestAppContext) {
    use paneflow_api::methods::surface::{MouseAction, SurfaceEvent};
    use paneflow_terminal_ghostty as ghostty;

    for (scale, font_size) in SIZES {
        let (terminal, _host, (columns, rows), mut cx) = sized_terminal(cx, scale, font_size);
        let cx = &mut cx;
        paint(&terminal, cx, "\x1b[2J\x1b[Hready\x1b[?1000h\x1b[?1006h");
        let (cell, line, size) = terminal.read_with(cx, |view, _| {
            (
                view.cell_width,
                view.line_height,
                view.terminal.ghostty_session().requested_window_size(),
            )
        });
        let origin = at(&terminal, cx, 0, 0.0) - gpui::point(gpui::px(0.0), line * 0.5);
        let (cell_width, cell_height) = (u32::from(size.cell_width), u32::from(size.cell_height));
        let mut program = ghostty::DisplayTerminal::new(
            ghostty::WindowSize::new(columns, rows, cell_width, cell_height).unwrap(),
            100,
            ghostty::TerminalAppearance::default(),
        )
        .unwrap();
        program.feed(b"\x1b[?1000h\x1b[?1006h").unwrap();

        let middle = columns * 3 / 5;
        let (last_column, last_row) = (columns as f32 - 1.0, rows as f32 - 1.0);
        for (x, y, column, row) in [
            (0.02, 0.02, 1, 1),
            (middle as f32 + 0.02, 0.98, middle + 1, 1),
            (last_column + 0.02, last_row + 0.02, columns, rows),
            (last_column + 0.98, last_row + 0.98, columns, rows),
            (last_column + 1.3, last_row + 1.1, columns, rows),
            (-0.2, -0.1, 1, 1),
        ] {
            let position = origin + gpui::point(cell * x, line * y);
            cx.simulate_mouse_down(position, MouseButton::Left, gpui::Modifiers::default());
            cx.simulate_mouse_up(position, MouseButton::Left, gpui::Modifiers::default());
            let sent = terminal.read_with(cx, |view, _| view.terminal.pending_surface_events());
            let Some((x_px, y_px)) = sent.iter().rev().find_map(|sent| match sent.event {
                SurfaceEvent::Mouse {
                    action: MouseAction::Press,
                    x_px,
                    y_px,
                    ..
                } => Some((x_px, y_px)),
                _ => None,
            }) else {
                panic!("a press is sent: {sent:?}");
            };
            let report = program
                .encode_mouse(ghostty::MouseInput {
                    action: ghostty::MouseAction::Press,
                    button: Some(ghostty::MouseButton::Left),
                    modifiers: ghostty::Modifiers::empty(),
                    x: x_px,
                    y: y_px,
                    screen_width: columns as u32 * cell_width,
                    screen_height: rows as u32 * cell_height,
                    padding_top: 0,
                    padding_bottom: 0,
                    padding_left: 0,
                    padding_right: 0,
                    any_button_pressed: true,
                })
                .unwrap();
            assert_eq!(
                String::from_utf8(report).unwrap(),
                format!("\x1b[<0;{column};{row}M"),
                "a {cell} cell, pressed at {x}, {y}"
            );
        }
    }
}

fn quick_looked(
    terminal: &Entity<TerminalView>,
    cx: &mut gpui::VisualTestContext,
) -> Vec<crate::terminal::LinkedFile> {
    let told = std::rc::Rc::new(std::cell::RefCell::new(None));
    let seen = std::rc::Rc::clone(&told);
    cx.update(|window, cx| {
        cx.subscribe(terminal, move |_, event: &TerminalEvent, _| {
            if let TerminalEvent::QuickLook { files, .. } = event {
                *seen.borrow_mut() = Some(files.clone());
            }
        })
        .detach();
        let window = window.window_handle();
        terminal.update(cx, |view, cx| view.quick_look(window, cx));
    });
    settle_until(cx, "the files on screen", |_| told.borrow().is_some());
    told.take().unwrap()
}

#[gpui::test]
fn quick_look_finds_the_files_on_screen_in_reading_order(cx: &mut gpui::TestAppContext) {
    use crate::terminal::LinkedFile;

    let (terminal, _host, mut cx) = pumped_terminal_printing(cx, "");
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir(folder.path().join("out")).unwrap();
    for name in ["out/plot.png", "notes.md", "main.rs", "linked.bin"] {
        std::fs::write(folder.path().join(name), "x").unwrap();
    }
    let linked = folder.path().join("linked.bin");
    let address = linked.to_string_lossy().replace('\\', "/");
    let address = address.trim_start_matches('/');
    paint(
        &terminal,
        &mut cx,
        &format!(
            "\x1b[2J\x1b[Hsaved out/plot.png, notes.md\r\n\x1b]8;;file:///{address}\x1b\\here\x1b]8;;\x1b\\ gone.md https://a.example/b.png\r\nmain.rs:3 and notes.md"
        ),
    );
    terminal.update(&mut cx, |view, _| {
        view.terminal.current_cwd = Some(folder.path().to_string_lossy().into_owned());
    });
    let found = quick_looked(&terminal, &mut cx);
    let names: Vec<_> = found
        .iter()
        .map(|file| match file {
            LinkedFile::Here { path, line, .. } => {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, *line)
            }
            LinkedFile::OnItsHost(path) => panic!("{path} is on this computer"),
        })
        .collect();
    let named = |name: &str, line| (name.to_owned(), line);
    assert_eq!(
        names,
        [
            named("plot.png", None),
            named("notes.md", None),
            named("linked.bin", None),
            named("main.rs", Some(3)),
        ]
    );

    let folder_shown = folder.path().join("out");
    paint(
        &terminal,
        &mut cx,
        &format!(
            "\x1b[2J\x1b[Hcd {}\r\n...\\out ../gone/out ...\\gone.md C:\\...\\gone\\a.rs",
            folder_shown.display()
        ),
    );
    assert_eq!(
        quick_looked(&terminal, &mut cx),
        [],
        "a folder or a missing file"
    );

    terminal.update(&mut cx, |view, _| view.terminal.remote = true);
    paint(
        &terminal,
        &mut cx,
        "\x1b[2J\x1b[H\x1b]8;;file://devbox/srv/my%20plot.png\x1b\\open\x1b]8;;\x1b\\ out/a.log:3 plain",
    );
    assert_eq!(
        quick_looked(&terminal, &mut cx),
        ["/srv/my plot.png", "out/a.log"].map(|path| LinkedFile::OnItsHost(path.into()))
    );

    terminal.update(&mut cx, |view, _| view.terminal.on_another_host = true);
    assert!(quick_looked(&terminal, &mut cx).is_empty());
}
