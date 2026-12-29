use std::time::Instant;

const LONGEST_LINE: usize = 8 * 1024;
const BURST: f64 = 256.0 * 1024.0;
const BYTES_PER_SECOND: f64 = 16.0 * 1024.0;

pub(super) struct Output<W: FnMut(String)> {
    plugin: String,
    line: Vec<u8>,
    is_cut: bool,
    allowance: f64,
    counted_at: Instant,
    left_out: u64,
    write: W,
}

impl<W: FnMut(String)> Output<W> {
    pub fn of(plugin: &str, write: W) -> Self {
        Self {
            plugin: plugin.to_owned(),
            line: Vec::new(),
            is_cut: false,
            allowance: BURST,
            counted_at: Instant::now(),
            left_out: 0,
            write,
        }
    }

    pub fn take(&mut self, printed: &[u8], now: Instant) {
        for part in printed.split_inclusive(|byte| *byte == b'\n') {
            let room = LONGEST_LINE - self.line.len();
            self.is_cut |= part.trim_ascii_end().len() > room;
            self.line.extend_from_slice(&part[..part.len().min(room)]);
            if part.ends_with(b"\n") {
                self.end_line(now);
            }
        }
    }

    fn end_line(&mut self, now: Instant) {
        let line = std::mem::take(&mut self.line);
        let is_cut = std::mem::take(&mut self.is_cut);
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            return;
        }
        let waited = now.saturating_duration_since(self.counted_at).as_secs_f64();
        self.counted_at = now;
        self.allowance = (self.allowance + waited * BYTES_PER_SECOND).min(BURST);
        let cost = text.len() as f64 + 64.0;
        if self.allowance < cost {
            self.left_out += 1;
            return;
        }
        self.allowance -= cost;
        self.tell_what_was_left_out();
        let shown: String = text
            .chars()
            .map(|ch| match ch {
                '\t' => ch,
                ch if ch.is_control() => ' ',
                ch => ch,
            })
            .collect();
        let end = if is_cut { " (cut)" } else { "" };
        (self.write)(format!("plugin {}: {shown}{end}", self.plugin));
    }

    fn tell_what_was_left_out(&mut self) {
        let lines = std::mem::take(&mut self.left_out);
        if lines > 0 {
            (self.write)(format!(
                "plugin {}: {lines} lines were left out because the plugin printed faster than the log takes",
                self.plugin
            ));
        }
    }
}

impl<W: FnMut(String)> Drop for Output<W> {
    fn drop(&mut self) {
        self.end_line(Instant::now());
        self.tell_what_was_left_out();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_plugin_prints_whole_lines_that_are_cut_and_counted_when_there_are_too_many() {
        let told = RefCell::new(Vec::new());
        let start = Instant::now();
        let mut output = Output::of("shop", |line| told.borrow_mut().push(line));
        output.take(b"first ha", start);
        output.take(b"lf\r\n\nsecond\x1b[31m\n", start);
        assert_eq!(
            told.take(),
            ["plugin shop: first half", "plugin shop: second [31m"]
        );
        output.take(&[b'x'; LONGEST_LINE + 1], start);
        output.take(b"\n", start);
        assert!(told.take()[0].ends_with("x (cut)"));
        for _ in 0..40 {
            output.take(&[b'y'; LONGEST_LINE], start);
            output.take(b"\n", start);
        }
        assert!(told.take().len() < 40);
        output.take(b"later\n", start + Duration::from_secs(60));
        let later = told.take();
        assert!(later[0].contains("lines were left out"), "{later:?}");
        assert_eq!(later[1], "plugin shop: later");
        output.take(b"last words", start + Duration::from_secs(60));
        drop(output);
        assert_eq!(told.take(), ["plugin shop: last words"]);
    }
}
