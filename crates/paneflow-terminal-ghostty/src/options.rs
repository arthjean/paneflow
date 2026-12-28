use std::ffi::c_void;

use paneflow_libghostty_sys as sys;

use crate::engine::DisplayTerminal;
use crate::handles::check;
use crate::{CursorShape, GhosttyError, PALETTE_LEN, Result, Rgb};

const MAX_TERMINFO_NAME_BYTES: usize = 128;

const MAX_UNKNOWN_SEQUENCE_BYTES: usize = 4096;

fn cursor_style(shape: CursorShape) -> sys::GhosttyCursorStyle {
    match shape {
        CursorShape::Bar => sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_BAR,
        CursorShape::Block => sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_BLOCK,
        CursorShape::Underline => {
            sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_UNDERLINE
        }
        CursorShape::HollowBlock => {
            sys::GhosttyCursorStyle_GHOSTTY_CURSOR_STYLE_BLOCK_HOLLOW
        }
    }
}

impl DisplayTerminal {
    pub fn set_palette(&mut self, palette: &[Rgb; PALETTE_LEN]) -> Result<()> {
        let raw = palette.map(sys::GhosttyColorRgb::from);
        let result = unsafe {
            self.set_terminal_option(
                "terminal_set_color_palette",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_COLOR_PALETTE,
                raw.as_ptr().cast::<c_void>(),
            )
        };
        self.snapshot_cache.invalidate();
        result
    }

    pub fn set_default_cursor(&mut self, shape: CursorShape, blink: bool) -> Result<()> {
        let style = cursor_style(shape);
        unsafe {
            self.set_terminal_option(
                "terminal_set_default_cursor_style",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_DEFAULT_CURSOR_STYLE,
                (&raw const style).cast::<c_void>(),
            )?;
            self.set_terminal_option(
                "terminal_set_default_cursor_blink",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_DEFAULT_CURSOR_BLINK,
                (&raw const blink).cast::<c_void>(),
            )
        }
    }

    pub fn set_terminfo_name(&mut self, name: &str) -> Result<()> {
        if name.len() > MAX_TERMINFO_NAME_BYTES {
            return Err(GhosttyError::LimitExceeded {
                resource: "terminfo name",
                limit: MAX_TERMINFO_NAME_BYTES,
            });
        }
        let value = sys::GhosttyString {
            ptr: name.as_ptr(),
            len: name.len(),
        };
        unsafe {
            self.set_terminal_option(
                "terminal_set_terminfo_name",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_TERMINFO_NAME,
                (&raw const value).cast::<c_void>(),
            )
        }
    }

    pub fn set_scrollback_max_bytes(&mut self, bytes: Option<usize>) -> Result<()> {
        self.history_room = None;
        self.invalidate_search_rail();
        let limit = bytes.unwrap_or(usize::MAX);
        let result = unsafe {
            self.set_terminal_option(
                "terminal_set_scrollback_max_bytes",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES,
                (&raw const limit).cast::<c_void>(),
            )
        };
        self.snapshot_cache.invalidate();
        result
    }

    pub fn scrollback_max_bytes(&self) -> Result<Option<usize>> {
        if let Some(room) = &self.history_room {
            return Ok(Some(room.configured_bytes()));
        }
        let mut limit = 0usize;
        let result = unsafe {
            sys::ghostty_terminal_get(
                self.terminal.raw(),
                sys::GhosttyTerminalData_GHOSTTY_TERMINAL_DATA_SCROLLBACK_MAX_BYTES,
                (&raw mut limit).cast(),
            )
        };
        if result == sys::GhosttyResult_GHOSTTY_NO_VALUE {
            return Ok(None);
        }
        check("terminal_get_scrollback_max_bytes", result)?;
        Ok(Some(limit))
    }

    pub fn scrollback_max_lines(&self) -> Result<Option<usize>> {
        crate::constructor::scrollback_max_lines(self.terminal.raw())
    }

    pub fn capture_unknown_sequences(&mut self, enabled: bool) -> Result<()> {
        let limit = if enabled {
            MAX_UNKNOWN_SEQUENCE_BYTES
        } else {
            0
        };
        unsafe {
            self.set_terminal_option(
                "terminal_set_unknown_max_bytes",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_UNKNOWN_MAX_BYTES,
                (&raw const limit).cast::<c_void>(),
            )
        }
    }

    pub fn set_glyph_protocol(&mut self, enabled: bool) -> Result<()> {
        unsafe {
            self.set_terminal_option(
                "terminal_set_glyph_protocol",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_GLYPH_PROTOCOL,
                (&raw const enabled).cast::<c_void>(),
            )
        }
    }

    pub fn set_resize_pull_scrollback(&mut self, enabled: bool) -> Result<()> {
        unsafe {
            self.set_terminal_option(
                "terminal_set_resize_pull_scrollback",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_RESIZE_PULL_SCROLLBACK,
                (&raw const enabled).cast::<c_void>(),
            )
        }
    }

    pub fn set_xt_checksum_report(&mut self, enabled: bool) -> Result<()> {
        unsafe {
            self.set_terminal_option(
                "terminal_set_xt_checksum_report",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_XT_CHECKSUM_REPORT,
                (&raw const enabled).cast::<c_void>(),
            )
        }
    }

    pub fn set_xt_checksum_extension(&mut self, flags: u8) -> Result<()> {
        unsafe {
            self.set_terminal_option(
                "terminal_set_xt_checksum_extension",
                sys::GhosttyTerminalOption_GHOSTTY_TERMINAL_OPT_XT_CHECKSUM_EXTENSION,
                (&raw const flags).cast::<c_void>(),
            )
        }
    }

    unsafe fn set_terminal_option(
        &mut self,
        operation: &'static str,
        option: sys::GhosttyTerminalOption,
        value: *const c_void,
    ) -> Result<()> {
        let result = unsafe { sys::ghostty_terminal_set(self.terminal.raw(), option, value) };
        check(operation, result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BackendEvent, ColorScheme, OscTerminator, PaletteMask, TerminalAppearance,
        UnknownSequenceKind, WindowSize, generate_palette,
    };

    fn terminal(cols: usize, rows: usize) -> DisplayTerminal {
        let size = WindowSize::new(cols, rows, 8, 16).expect("valid terminal size");
        DisplayTerminal::new(size, 100, TerminalAppearance::default())
            .expect("terminal must initialize")
    }

    fn replies(terminal: &mut DisplayTerminal) -> Vec<u8> {
        terminal
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                BackendEvent::WritePty(bytes) => Some(bytes),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|window| window == needle)
    }

    #[test]
    fn the_embedder_palette_answers_osc4_queries() {
        let mut terminal = terminal(20, 4);
        let mut palette = crate::default_palette();
        palette[1] = Rgb {
            r: 0xab,
            g: 0xcd,
            b: 0xef,
        };
        terminal.set_palette(&palette).expect("palette must apply");

        terminal.feed(b"\x1b]4;1;?\x1b\\").expect("OSC 4 query");
        assert!(contains(&replies(&mut terminal), b"4;1;rgb:abab/cdcd/efef"));
    }

    #[test]
    fn a_generated_palette_keeps_the_themes_ansi_colors() {
        let mut base = crate::default_palette();
        for (index, entry) in base.iter_mut().enumerate().take(16) {
            *entry = Rgb {
                r: index as u8,
                g: 0x20,
                b: 0x30,
            };
        }
        let generated = generate_palette(
            Some(&base),
            &PaletteMask::default(),
            Rgb { r: 0, g: 0, b: 0 },
            Rgb {
                r: 0xff,
                g: 0xff,
                b: 0xff,
            },
            false,
        );

        assert_eq!(&generated[..16], &base[..16]);
        assert_ne!(&generated[16..], &base[16..]);

        let mut terminal = terminal(20, 4);
        terminal
            .set_palette(&generated)
            .expect("generated palette must apply");
        terminal.feed(b"\x1b]4;9;?\x1b\\").expect("OSC 4 query");
        assert!(contains(&replies(&mut terminal), b"4;9;rgb:0909/2020/3030"));
    }

    #[test]
    fn the_default_cursor_is_what_a_reset_lands_on() {
        let mut terminal = terminal(20, 4);
        terminal
            .set_default_cursor(CursorShape::Bar, true)
            .expect("default cursor must apply");

        terminal.feed(b"\x1b[2 q").expect("DECSCUSR block");
        assert_eq!(
            terminal.snapshot().expect("snapshot").cursor.shape,
            CursorShape::Block
        );

        terminal.feed(b"\x1b[0 q").expect("DECSCUSR reset");
        assert_eq!(
            terminal.snapshot().expect("snapshot").cursor.shape,
            CursorShape::Bar
        );
    }

    #[test]
    fn a_terminfo_name_answers_xtgettcap_and_is_length_checked() {
        let mut terminal = terminal(20, 4);
        terminal.feed(b"\x1bP+q544e\x1b\\").expect("XTGETTCAP query");
        assert!(replies(&mut terminal).is_empty());

        terminal
            .set_terminfo_name("xterm-256color")
            .expect("name must apply");
        terminal.feed(b"\x1bP+q544e\x1b\\").expect("XTGETTCAP query");
        assert!(contains(
            &replies(&mut terminal),
            b"544E=787465726D2D323536636F6C6F72"
        ));

        assert!(matches!(
            terminal.set_terminfo_name(&"x".repeat(MAX_TERMINFO_NAME_BYTES + 1)),
            Err(GhosttyError::LimitExceeded { .. })
        ));
    }

    #[test]
    fn title_reports_stay_off() {
        let mut terminal = terminal(20, 4);
        terminal
            .feed(b"\x1b]0;injected\x07\x1b[21t")
            .expect("title set and query");
        assert!(!contains(&replies(&mut terminal), b"injected"));
    }

    #[test]
    fn clipboard_reads_are_always_denied() {
        let mut terminal = terminal(20, 4);
        terminal.feed(b"\x1b]52;c;?\x07").expect("OSC 52 read");
        let events = terminal.drain_events();
        assert!(
            matches!(events.as_slice(), [BackendEvent::WritePty(answer)] if answer == b"\x1b]52;c;\x07"),
            "{events:?}"
        );
    }

    #[test]
    fn a_burst_of_copies_past_the_cap_still_hands_over_the_last_one() {
        let mut terminal = terminal(20, 4);
        let mut burst = b"\x1b]52;c;Zmlyc3Q=\x07".repeat(1_000);
        burst.extend(b"\x1b]52;c;bGFzdA==\x07");
        terminal.feed(&burst).expect("the burst parses");
        let copies: Vec<String> = terminal
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                BackendEvent::ClipboardStore(text) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(copies.len(), 32);
        assert_eq!(copies.last().map(String::as_str), Some("last"));
    }

    #[test]
    fn unknown_sequences_are_captured_escaped_and_only_when_asked() {
        let mut terminal = terminal(20, 4);
        terminal
            .feed(b"\x1b_Zunsupported\x07payload\x1b\\")
            .expect("unknown APC");
        assert!(
            !terminal
                .drain_events()
                .iter()
                .any(|event| matches!(event, BackendEvent::UnknownSequence { .. }))
        );

        terminal
            .capture_unknown_sequences(true)
            .expect("capture must enable");
        terminal
            .feed(b"\x1b_Zunsupported\x07payload\x1b\\")
            .expect("unknown APC");
        let captured = terminal
            .drain_events()
            .into_iter()
            .find_map(|event| match event {
                BackendEvent::UnknownSequence {
                    kind,
                    content,
                    truncated,
                    ..
                } => Some((kind, content, truncated)),
                _ => None,
            })
            .expect("the unsupported sequence must be reported");
        assert_eq!(captured.0, UnknownSequenceKind::Apc);
        assert!(captured.1.contains("unsupported"));
        assert!(!captured.1.contains('\x07'), "got {:?}", captured.1);
        assert!(captured.1.contains("\\x07"));
        assert!(!captured.2);
    }

    fn unknown_sequences(terminal: &mut DisplayTerminal) -> Vec<(UnknownSequenceKind, String, bool)> {
        terminal
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                BackendEvent::UnknownSequence {
                    kind,
                    content,
                    truncated,
                    ..
                } => Some((kind, content, truncated)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_unknown_osc_is_reported_with_its_content_and_terminator() {
        let mut terminal = terminal(20, 4);
        terminal
            .capture_unknown_sequences(true)
            .expect("capture must enable");

        terminal
            .feed(b"\x1b]7400;status=busy\x07")
            .expect("unknown OSC ended by BEL");
        assert_eq!(
            unknown_sequences(&mut terminal),
            vec![(
                UnknownSequenceKind::Osc(OscTerminator::Bel),
                "7400;status=busy".to_owned(),
                false
            )]
        );

        terminal
            .feed(b"\x1b]7400;status=idle\x1b\\")
            .expect("unknown OSC ended by ST");
        assert_eq!(
            unknown_sequences(&mut terminal),
            vec![(
                UnknownSequenceKind::Osc(OscTerminator::St),
                "7400;status=idle".to_owned(),
                false
            )]
        );
    }

    #[test]
    fn an_unknown_osc_carries_its_raw_bytes_beside_the_escaped_text() {
        let mut terminal = terminal(20, 4);
        terminal
            .capture_unknown_sequences(true)
            .expect("capture must enable");

        terminal
            .feed(b"\x1b]7400;a\x7fb\xffc\x07")
            .expect("unknown OSC with a DEL and an invalid byte");
        let raw = terminal
            .drain_events()
            .into_iter()
            .find_map(|event| match event {
                BackendEvent::UnknownSequence { raw, content, .. } => Some((raw, content)),
                _ => None,
            })
            .expect("the unsupported sequence must be reported");
        assert_eq!(raw.0, b"7400;a\x7fb\xffc");
        assert!(!raw.1.contains('\x7f'), "got {:?}", raw.1);
    }

    #[test]
    fn an_unknown_osc_cancelled_by_can_or_sub_is_not_reported() {
        let mut terminal = terminal(20, 4);
        terminal
            .capture_unknown_sequences(true)
            .expect("capture must enable");

        terminal
            .feed(b"\x1b]7400;abc\x18")
            .expect("OSC cancelled by CAN");
        terminal
            .feed(b"\x1b]7400;abc\x1a")
            .expect("OSC cancelled by SUB");
        assert!(unknown_sequences(&mut terminal).is_empty());
    }

    #[test]
    fn an_oversized_unknown_osc_is_truncated_at_the_capture_limit() {
        let mut terminal = terminal(20, 4);
        terminal
            .capture_unknown_sequences(true)
            .expect("capture must enable");

        let mut sequence = b"\x1b]7400;".to_vec();
        sequence.resize(10_000, b'a');
        sequence.push(b'\x07');
        terminal.feed(&sequence).expect("oversized unknown OSC");

        let reported = unknown_sequences(&mut terminal);
        assert_eq!(reported.len(), 1);
        let (kind, content, truncated) = &reported[0];
        assert_eq!(*kind, UnknownSequenceKind::Osc(OscTerminator::Bel));
        assert_eq!(content.len(), MAX_UNKNOWN_SEQUENCE_BYTES);
        assert!(content.starts_with("7400;aaa"));
        assert!(*truncated);
    }

    #[test]
    fn recent_requests_number_every_request_and_hold_the_newest_ones() {
        use crate::recent_requests::MAX_RECENT_NOTIFICATIONS;
        let mut counting = terminal(20, 4);
        let mut keeping = terminal(20, 4);
        keeping.keep_recent_requests();
        let copies = 200;
        let mut burst = Vec::new();
        for number in 0..copies {
            burst.extend(format!("\x1b]9;note {number}\x07").bytes());
            burst.extend(b"\x1b]52;c;Zmlyc3Q=\x07");
        }
        burst.extend(b"\x1b]52;c;bGFzdA==\x07");
        for terminal in [&mut counting, &mut keeping] {
            for chunk in burst.chunks(7) {
                terminal.feed(chunk).expect("a split burst");
            }
        }

        let seen = 2 * copies + 1;
        assert_eq!(counting.requests_seen(), seen);
        assert_eq!(
            counting.recent_requests(),
            crate::RecentRequests {
                seen,
                ..crate::RecentRequests::default()
            },
            "a terminal that only counts holds no text"
        );
        let recent = keeping.recent_requests();
        assert_eq!(recent.seen, seen);
        assert_eq!(recent.notifications.len(), MAX_RECENT_NOTIFICATIONS);
        let newest = recent.notifications.back().expect("the newest notification");
        assert_eq!((newest.number, newest.body.as_str()), (seen - 2, "note 199"));
        assert_eq!(
            recent.last_copy.map(|copy| (copy.number, copy.text)),
            Some((seen, "last".to_owned())),
            "the last copy survives a burst past the event cap"
        );
    }

    #[test]
    fn program_facts_hold_the_last_value_the_program_set_or_cleared() {
        let mut terminal = terminal(20, 4);
        let mut after = |output: &[u8]| {
            terminal.feed(output).expect("the reports parse");
            let facts = terminal.program_facts();
            (
                facts.title,
                facts.working_directory,
                facts.progress.and_then(|progress| progress.report.percent),
            )
        };
        let shown = |title: &str, folder: &str, percent| {
            (Some(title.to_owned()), Some(folder.to_owned()), percent)
        };
        assert_eq!(after(b"plain"), (None, None, None));
        assert_eq!(
            after(b"\x1b]2;one\x07\x1b]7;file:///one\x07\x1b]9;4;1;10\x07"),
            shown("one", "/one", Some(10))
        );
        assert_eq!(
            after(b"\x1b]2;two\x07\x1b]7;file:///two\x07\x1b]9;4;1;20\x07"),
            shown("two", "/two", Some(20))
        );
        assert_eq!(
            after(b"\x1b]2;\x07\x1b]9;4;0\x07"),
            shown("", "/two", None)
        );
        #[cfg(windows)]
        let named_after_the_shell = b"\x1b]2;C:\\Windows\\System32\\cmd.exe\x07";
        #[cfg(windows)]
        assert_eq!(after(named_after_the_shell), shown("", "/two", None));
        after(b"\x1b]2;three\x07\x1b]9;4;1;30\x07");
        #[cfg(windows)]
        assert_eq!(after(named_after_the_shell), shown("three", "/two", Some(30)));
        assert_eq!(after(b"\x1bc"), shown("", "/two", None));
    }

    #[test]
    fn a_desktop_notification_carries_its_title_and_body() {
        let mut terminal = terminal(20, 4);
        terminal
            .feed(b"\x1b]777;notify;Build;done in 3s\x1b\\")
            .expect("OSC 777");
        let notification = terminal
            .drain_events()
            .into_iter()
            .find_map(|event| match event {
                BackendEvent::DesktopNotification { title, body } => Some((title, body)),
                _ => None,
            })
            .expect("OSC 777 must notify");
        assert_eq!(notification, ("Build".to_owned(), "done in 3s".to_owned()));

        terminal.feed(b"\x1b]9;body only\x07").expect("OSC 9");
        let notification = terminal
            .drain_events()
            .into_iter()
            .find_map(|event| match event {
                BackendEvent::DesktopNotification { title, body } => Some((title, body)),
                _ => None,
            })
            .expect("OSC 9 must notify");
        assert_eq!(notification, (String::new(), "body only".to_owned()));
    }

    #[test]
    fn the_byte_budget_is_what_actually_bounds_the_scrollback() {
        let size = WindowSize::new(80, 4, 8, 16).expect("valid terminal size");
        let mut fixture = Vec::new();
        for line in 0..5_000 {
            fixture.extend_from_slice(format!("line-{line:05}\r\n").as_bytes());
        }
        let retained = |budget: Option<Option<usize>>| {
            let mut terminal = DisplayTerminal::new(size, 50_000, TerminalAppearance::default())
                .expect("terminal must initialize");
            if let Some(budget) = budget {
                terminal
                    .set_scrollback_max_bytes(budget)
                    .expect("byte budget must apply");
            }
            terminal.feed(&fixture).expect("fixture must parse");
            terminal.snapshot().expect("snapshot").history_size
        };

        let built_in = retained(None);
        assert!(built_in < 2_000, "got {built_in}");

        let unlimited = retained(Some(None));
        assert!(unlimited > 4_000, "got {unlimited}");

        assert_eq!(retained(Some(Some(4 * 1024 * 1024))), unlimited);
        assert!(retained(Some(Some(64 * 1024))) < unlimited);
    }

    #[test]
    fn the_glyph_protocol_is_silent_until_enabled_and_again_once_disabled() {
        let support_query = b"\x1b_25a1;s\x1b\\";
        let mut terminal = terminal(20, 4);
        terminal.feed(support_query).expect("glyph support query");
        assert!(replies(&mut terminal).is_empty());

        terminal
            .set_glyph_protocol(true)
            .expect("glyph protocol must enable");
        terminal.feed(support_query).expect("glyph support query");
        assert!(contains(&replies(&mut terminal), b"\x1b_25a1;s;"));

        terminal
            .set_glyph_protocol(false)
            .expect("glyph protocol must disable");
        terminal.feed(support_query).expect("glyph support query");
        assert!(replies(&mut terminal).is_empty());
    }

    fn visible_lines(terminal: &mut DisplayTerminal) -> Vec<String> {
        let rows = terminal.snapshot().expect("snapshot").rows;
        let lines: Vec<i32> = (0..rows as i32).collect();
        terminal
            .line_texts(&lines)
            .expect("line texts")
            .into_iter()
            .map(|(_, text)| text.trim_end().to_owned())
            .collect()
    }

    fn grow_after_one_line_scrolled_out(terminal: &mut DisplayTerminal) -> Vec<String> {
        terminal
            .feed(b"one\r\ntwo\r\nthree\r\nfour")
            .expect("lines");
        terminal
            .resize(WindowSize::new(10, 4, 8, 16).expect("valid terminal size"))
            .expect("rows grow");
        visible_lines(terminal)
    }

    #[test]
    fn growing_rows_pulls_scrollback_back_by_default() {
        let mut terminal = terminal(10, 3);
        assert_eq!(
            grow_after_one_line_scrolled_out(&mut terminal),
            ["one", "two", "three", "four"]
        );
    }

    #[test]
    fn without_scrollback_pull_growing_rows_appends_blank_rows() {
        let mut terminal = terminal(10, 3);
        terminal
            .set_resize_pull_scrollback(false)
            .expect("scrollback pull must disable");
        assert_eq!(
            grow_after_one_line_scrolled_out(&mut terminal),
            ["two", "three", "four", ""]
        );
        assert!(terminal.snapshot().expect("snapshot").history_size >= 1);
    }

    #[test]
    fn a_full_reset_keeps_scrollback_pull_disabled() {
        let mut terminal = terminal(10, 3);
        terminal
            .set_resize_pull_scrollback(false)
            .expect("scrollback pull must disable");
        terminal.feed(b"\x1bc").expect("RIS");
        assert_eq!(
            grow_after_one_line_scrolled_out(&mut terminal),
            ["two", "three", "four", ""]
        );
    }

    const CHECKSUM_QUERY: &[u8] = b"\x1b[1;1;1;1;1;5*y";

    #[test]
    fn checksum_reports_need_an_explicit_opt_in() {
        let mut terminal = terminal(80, 24);
        terminal.feed(b"hello").expect("text");
        terminal.feed(CHECKSUM_QUERY).expect("DECRQCRA");
        assert!(replies(&mut terminal).is_empty());

        terminal
            .set_xt_checksum_report(true)
            .expect("checksum report must enable");
        terminal.feed(CHECKSUM_QUERY).expect("DECRQCRA");
        assert_eq!(replies(&mut terminal), b"\x1bP1!~FDEC\x1b\\");

        terminal
            .set_xt_checksum_report(false)
            .expect("checksum report must disable");
        terminal.feed(CHECKSUM_QUERY).expect("DECRQCRA");
        assert!(replies(&mut terminal).is_empty());
    }

    #[test]
    fn the_checksum_extension_survives_a_reset_and_is_range_checked() {
        let mut terminal = terminal(80, 24);
        terminal
            .set_xt_checksum_report(true)
            .expect("checksum report must enable");
        terminal
            .set_xt_checksum_extension(1)
            .expect("extension must apply");
        terminal.feed(b"hello").expect("text");
        terminal.feed(CHECKSUM_QUERY).expect("DECRQCRA");
        assert_eq!(replies(&mut terminal), b"\x1bP1!~0214\x1b\\");

        terminal
            .feed(b"\x1b[0#y\x1bchello")
            .expect("XTCHECKSUM then RIS");
        terminal.feed(CHECKSUM_QUERY).expect("DECRQCRA");
        assert_eq!(replies(&mut terminal), b"\x1bP1!~0214\x1b\\");

        assert!(terminal.set_xt_checksum_extension(32).is_err());
    }

    #[test]
    fn appearance_and_scheme_still_answer_after_the_options_are_pushed() {
        let mut terminal = terminal(20, 4);
        terminal
            .set_palette(&crate::default_palette())
            .expect("palette must apply");
        terminal
            .set_glyph_protocol(false)
            .expect("glyph protocol must disable");
        terminal
            .set_appearance(TerminalAppearance::new(
                Rgb {
                    r: 1,
                    g: 2,
                    b: 3,
                },
                Rgb {
                    r: 4,
                    g: 5,
                    b: 6,
                },
                Rgb {
                    r: 7,
                    g: 8,
                    b: 9,
                },
                ColorScheme::Light,
            ))
            .expect("appearance must apply");

        terminal.feed(b"\x1b]10;?\x1b\\").expect("OSC 10 query");
        assert!(contains(&replies(&mut terminal), b"10;rgb:0101/0202/0303"));
    }
}
