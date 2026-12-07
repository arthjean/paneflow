use paneflow_scroll::{Behavior, Grid, InputKind, Phase, Platform, ScrollInput, Scroller};

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollClock {
    epoch: std::time::Instant,
    #[cfg(test)]
    pub(crate) manual_us: Option<u64>,
}

impl Default for ScrollClock {
    fn default() -> Self {
        Self {
            epoch: std::time::Instant::now(),
            #[cfg(test)]
            manual_us: None,
        }
    }
}

impl ScrollClock {
    pub(crate) fn now_us(&self) -> u64 {
        #[cfg(test)]
        if let Some(manual_us) = self.manual_us {
            return manual_us;
        }
        u64::try_from(self.epoch.elapsed().as_micros()).unwrap_or(u64::MAX)
    }
}

pub(crate) const LIVE_BOTTOM_ROW: usize = usize::MAX;
const ROW_SLACK: f64 = 1e-6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Published {
    pub(crate) history: usize,
    pub(crate) display_offset: usize,
}

impl Published {
    pub(crate) fn rows_from_top(self) -> usize {
        self.history.saturating_sub(self.display_offset)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollRefusal {
    Full,
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MotionFrame {
    pub(crate) rows_from_top: f64,
    pub(crate) send: Option<usize>,
    pub(crate) moving: bool,
    pub(crate) shifts: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ScrollFrame {
    pub(crate) target: Option<ScrollTarget>,
    pub(crate) request_frame: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollTarget {
    pub(crate) rows_from_top: f64,
    pub(crate) requested: bool,
}

impl ScrollTarget {
    pub(crate) fn shift_rows(self, history: usize, display_offset: usize) -> f64 {
        Published {
            history,
            display_offset,
        }
        .rows_from_top() as f64
            - self.rows_from_top
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TerminalScroll {
    scroller: Scroller,
    row_px: f64,
    scale: f64,
    active: bool,
    shifting: bool,
    accepted_row: Option<usize>,
    refused_full: bool,
    disconnected: bool,
    last_published: Option<Published>,
    bound_to_live_bottom: bool,
    live_bottom_drift_rows: f64,
}

impl TerminalScroll {
    pub(crate) fn new(platform: Platform, row_px: f64, scale: f64) -> Self {
        let row_px = valid_row(row_px);
        Self {
            scroller: Scroller::new(Grid::rows(row_px, scale), platform, 0.0),
            row_px,
            scale,
            active: false,
            shifting: false,
            accepted_row: None,
            refused_full: false,
            disconnected: false,
            last_published: None,
            bound_to_live_bottom: false,
            live_bottom_drift_rows: 0.0,
        }
    }

    pub(crate) fn platform(&self) -> Platform {
        self.scroller.platform()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    #[cfg(test)]
    pub(crate) fn accepted_row(&self) -> Option<usize> {
        self.accepted_row
    }

    pub(crate) fn set_row(&mut self, row_px: f64, scale: f64) {
        let row_px = valid_row(row_px);
        if row_px != self.row_px || scale != self.scale {
            self.row_px = row_px;
            self.scale = scale;
            self.rebuild(self.platform());
        }
    }

    pub(crate) fn set_reduce_motion(&mut self, reduce_motion: bool, published: Published) {
        if reduce_motion != self.scroller.reduce_motion() {
            let max = self.max(published);
            self.scroller.set_reduce_motion(reduce_motion, max);
        }
    }

    pub(crate) fn input(
        &mut self,
        t_us: u64,
        rows_up: f64,
        kind: InputKind,
        phase: Phase,
        published: Published,
    ) -> Behavior {
        if self.disconnected {
            return Behavior::Instant;
        }
        if !self.active {
            self.unbind_live_bottom();
            let at = self.published_px(published);
            if (self.scroller.position() - at).abs() > ROW_SLACK * self.row_px {
                self.scroller.place(at);
            }
            self.accepted_row = Some(published.rows_from_top());
            self.refused_full = false;
            self.last_published = Some(published);
        }
        let behavior = self.scroller.input(
            ScrollInput {
                t_us,
                distance: -rows_up * self.row_px,
                kind,
                phase,
                program_reads_wheel: false,
            },
            self.max(published),
        );
        self.active = true;
        self.bound_to_live_bottom =
            self.scroller.target() >= self.max(published) - ROW_SLACK * self.row_px;
        behavior
    }

    pub(crate) fn frame(&mut self, t_us: u64, published: Published) -> Option<MotionFrame> {
        if !self.active {
            return None;
        }
        if self.bound_to_live_bottom {
            self.follow_live_bottom(published);
        } else {
            self.follow_eviction(published);
        }
        let max = self.max(published);
        let sample = self.scroller.sample(t_us, max);
        let rows_from_top = self.rows_from_top(sample.position);
        let row = self.row_to_send(rows_from_top, published);
        let send = (self.refused_full || self.accepted_row != Some(row)).then_some(row);
        let reached = if row == LIVE_BOTTOM_ROW {
            published.display_offset == 0
        } else {
            published.rows_from_top() == row
        };
        if sample.moving {
            self.shifting = true;
        }
        if !sample.moving && send.is_none() && reached {
            self.active = false;
            self.shifting = false;
            return Some(MotionFrame {
                rows_from_top: published.rows_from_top() as f64,
                send: None,
                moving: false,
                shifts: false,
            });
        }
        Some(MotionFrame {
            rows_from_top,
            send,
            moving: sample.moving,
            shifts: self.shifting,
        })
    }

    pub(crate) fn sent(&mut self, row: usize) {
        self.accepted_row = Some(row);
        self.refused_full = false;
    }

    pub(crate) fn refused(&mut self, refusal: ScrollRefusal) {
        match refusal {
            ScrollRefusal::Full => self.refused_full = true,
            ScrollRefusal::Disconnected => {
                self.disconnected = true;
                self.active = false;
                self.shifting = false;
            }
        }
    }

    pub(crate) fn landing_refused(&mut self, refusal: ScrollRefusal) {
        match refusal {
            ScrollRefusal::Full => {
                self.active = true;
                self.refused_full = true;
            }
            ScrollRefusal::Disconnected => self.refused(ScrollRefusal::Disconnected),
        }
    }

    pub(crate) fn land(&mut self, published: Published) -> Option<usize> {
        if !self.active {
            return None;
        }
        let max = self.max(published);
        self.scroller.land(max);
        self.active = false;
        self.shifting = false;
        let rows_from_top = self.rows_from_top(self.scroller.position());
        Some(self.row_to_send(rows_from_top, published))
    }

    pub(crate) fn reset(&mut self) {
        self.active = false;
        self.shifting = false;
        self.refused_full = false;
        self.accepted_row = None;
        self.unbind_live_bottom();
    }

    fn unbind_live_bottom(&mut self) {
        self.bound_to_live_bottom = false;
        self.live_bottom_drift_rows = 0.0;
    }

    fn follow_live_bottom(&mut self, published: Published) {
        if let Some(last) = self.last_published.replace(published) {
            self.live_bottom_drift_rows += published.history as f64 - last.history as f64;
        }
    }

    fn rows_from_top(&self, position: f64) -> f64 {
        position / self.row_px + self.live_bottom_drift_rows
    }

    fn rebuild(&mut self, platform: Platform) {
        let reduce_motion = self.scroller.reduce_motion();
        self.scroller = Scroller::new(Grid::rows(self.row_px, self.scale), platform, 0.0);
        if reduce_motion {
            self.scroller.set_reduce_motion(true, 0.0);
        }
        self.reset();
    }

    fn row_to_send(&self, rows_from_top: f64, published: Published) -> usize {
        let row = (rows_from_top + ROW_SLACK).round().max(0.0);
        if row >= published.history as f64 {
            LIVE_BOTTOM_ROW
        } else {
            row as usize
        }
    }

    fn follow_eviction(&mut self, published: Published) {
        let last = self.last_published.replace(published);
        let Some(last) = last else {
            return;
        };
        if published.history >= last.history {
            return;
        }
        let anchor = match self.accepted_row {
            Some(row) if row != LIVE_BOTTOM_ROW => row,
            _ => last.rows_from_top(),
        };
        let evicted = anchor.saturating_sub(published.rows_from_top());
        if evicted == 0 {
            return;
        }
        let max = self.max(published);
        self.scroller.land(max + evicted as f64 * self.row_px);
        let landed = self.scroller.position() - evicted as f64 * self.row_px;
        self.scroller.place(landed.clamp(0.0, max));
        self.accepted_row = None;
    }

    fn max(&self, published: Published) -> f64 {
        (published.history as f64 - self.live_bottom_drift_rows) * self.row_px
    }

    fn published_px(&self, published: Published) -> f64 {
        published.rows_from_top() as f64 * self.row_px
    }
}

fn valid_row(row_px: f64) -> f64 {
    if row_px.is_finite() && row_px > 0.0 {
        row_px
    } else {
        1.0
    }
}

pub(crate) fn platform_of_this_session() -> Platform {
    #[cfg(debug_assertions)]
    if let Some(platform) = std::env::var("PANEFLOW_SCROLL_POLICY")
        .ok()
        .as_deref()
        .and_then(platform_named)
    {
        return platform;
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    let wayland = gpui::guess_compositor() == "Wayland";
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    let wayland = false;
    Platform::detect(std::env::consts::OS, wayland)
}

#[cfg(debug_assertions)]
pub(crate) fn platform_named(name: &str) -> Option<Platform> {
    match name {
        "wayland" => Some(Platform::LinuxWayland),
        "x11" => Some(Platform::LinuxX11),
        "macos" => Some(Platform::MacOs),
        "windows" => Some(Platform::Windows),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: f64 = 20.0;
    const FRAME_US: u64 = 16_667;

    fn at(history: usize, display_offset: usize) -> Published {
        Published {
            history,
            display_offset,
        }
    }

    struct Engine {
        published: Published,
        sent: Vec<usize>,
    }

    impl Engine {
        fn apply(&mut self, row: usize) {
            self.sent.push(row);
            let row = row.min(self.published.history);
            self.published.display_offset = self.published.history - row;
        }
    }

    fn run(
        motion: &mut TerminalScroll,
        engine: &mut Engine,
        from_us: u64,
        frames: usize,
    ) -> Vec<MotionFrame> {
        let mut out = Vec::new();
        for frame in 0..frames {
            let t_us = from_us + frame as u64 * FRAME_US;
            let Some(step) = motion.frame(t_us, engine.published) else {
                break;
            };
            if let Some(row) = step.send {
                motion.sent(row);
                engine.apply(row);
            }
            out.push(step);
        }
        out
    }

    #[test]
    fn a_glided_notch_queues_only_absolute_rows_and_rests_on_a_whole_row() {
        let mut motion = TerminalScroll::new(Platform::LinuxX11, ROW, 1.0);
        let mut engine = Engine {
            published: at(200, 0),
            sent: Vec::new(),
        };
        motion.input(0, 3.0, InputKind::Notch, Phase::Moved, engine.published);
        let frames = run(&mut motion, &mut engine, FRAME_US, 200);
        assert!(!motion.is_active());
        assert_eq!(engine.published.display_offset, 3);
        assert_eq!(engine.sent.last(), Some(&197));
        assert!(frames.len() > 2, "the notch glides over several frames");
        let positions: Vec<f64> = frames.iter().map(|frame| frame.rows_from_top).collect();
        assert!(positions.windows(2).all(|pair| pair[1] <= pair[0]));
        assert_eq!(positions.last(), Some(&197.0));
    }

    #[test]
    fn a_refused_full_target_is_sent_again_on_the_next_frame() {
        let mut motion = TerminalScroll::new(Platform::MacOs, ROW, 1.0);
        let published = at(200, 0);
        motion.input(0, 3.0, InputKind::Notch, Phase::Moved, published);
        let first = motion.frame(FRAME_US, published).expect("active");
        assert_eq!(first.send, Some(197));
        motion.refused(ScrollRefusal::Full);
        let again = motion.frame(2 * FRAME_US, published).expect("active");
        assert_eq!(again.send, Some(197), "the kept target is re-sent");
        motion.sent(197);
        let waiting = motion.frame(3 * FRAME_US, published).expect("active");
        assert_eq!(waiting.send, None);
        assert_eq!(waiting.rows_from_top, 197.0);
        let rest = motion.frame(4 * FRAME_US, at(200, 3)).expect("final frame");
        assert_eq!(rest.rows_from_top, 197.0);
        assert!(!motion.is_active());
    }

    #[test]
    fn an_instant_notch_never_shifts_ahead_of_the_engine() {
        let mut motion = TerminalScroll::new(Platform::MacOs, ROW, 1.0);
        let published = at(200, 0);
        motion.input(0, 3.0, InputKind::Notch, Phase::Moved, published);
        let first = motion.frame(FRAME_US, published).expect("active");
        assert_eq!(first.send, Some(197));
        assert!(!first.shifts, "the frame waits for the engine instead");
    }

    #[test]
    fn a_disconnected_session_stops_the_motion() {
        let mut motion = TerminalScroll::new(Platform::LinuxX11, ROW, 1.0);
        let published = at(200, 0);
        motion.input(0, 3.0, InputKind::Notch, Phase::Moved, published);
        let first = motion.frame(FRAME_US, published).expect("active");
        assert!(first.send.is_some());
        motion.refused(ScrollRefusal::Disconnected);
        assert!(motion.frame(2 * FRAME_US, published).is_none());
        motion.input(3 * FRAME_US, 3.0, InputKind::Notch, Phase::Moved, published);
        assert!(
            motion.frame(4 * FRAME_US, published).is_none(),
            "a closed session takes no further target"
        );
    }

    #[test]
    fn a_target_at_the_live_bottom_is_sent_as_the_bottom() {
        let mut motion = TerminalScroll::new(Platform::MacOs, ROW, 1.0);
        let mut engine = Engine {
            published: at(200, 3),
            sent: Vec::new(),
        };
        motion.input(0, -10.0, InputKind::Notch, Phase::Moved, engine.published);
        run(&mut motion, &mut engine, FRAME_US, 10);
        assert_eq!(engine.sent, vec![LIVE_BOTTOM_ROW]);
        assert_eq!(engine.published.display_offset, 0);
        assert!(!motion.is_active());
    }

    #[test]
    fn eviction_during_motion_lands_the_target_on_the_same_text() {
        let mut motion = TerminalScroll::new(Platform::LinuxX11, ROW, 1.0);
        let mut engine = Engine {
            published: at(200, 10),
            sent: Vec::new(),
        };
        motion.input(0, 3.0, InputKind::Notch, Phase::Moved, engine.published);
        run(&mut motion, &mut engine, FRAME_US, 1);
        assert!(motion.is_active());
        let row = engine.published.rows_from_top();
        let evicted = 95;
        let after = at(200 + 5 - evicted, engine.published.display_offset + 5);
        assert_eq!(after.rows_from_top(), row - evicted);
        let frame = motion.frame(2 * FRAME_US, after).expect("active");
        assert_eq!(frame.rows_from_top, (187 - evicted) as f64);
        assert_eq!(frame.send, Some(187 - evicted));
    }

    #[test]
    fn the_shift_is_the_target_minus_the_published_position() {
        let target = ScrollTarget {
            rows_from_top: 196.25,
            requested: true,
        };
        assert_eq!(target.shift_rows(200, 2), 1.75);
        assert_eq!(target.shift_rows(200, 5), -1.25);
    }
}
