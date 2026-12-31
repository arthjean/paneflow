use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, Corners, Hsla, IntoElement, ParentElement, PathBuilder, Pixels, Render,
    RenderImage, Styled, Window, canvas, div, point, prelude::*, px,
};
use paneflow_config::schema::InterfaceStyle;

use crate::ThemeMode;
use crate::theme::{ColorPalette, PaletteAppearance};
use crate::ui_primitives::lerp_color;

pub(super) const WIDTH: f32 = 520.;
pub(super) const HEIGHT: f32 = 236.;
const HEIGHT_MIN: f32 = 164.;
const RADIUS: f32 = 14.;
const WIPE: Duration = Duration::from_millis(450);
const WIPE_LEAN: f32 = 32.;
const WIPE_LINE: f32 = 1.5;
const SPLIT: f32 = 260.;

const WINDOW_LEFT: f32 = 52.;
const WINDOW_TOP: f32 = 26.;
const WINDOW_WIDTH: f32 = 416.;
const SIDEBAR: f32 = 104.;
const TOAST_WIDTH: f32 = 150.;
const TOAST_HEIGHT: f32 = 30.;

pub(super) fn height_for(page: f32, rest: f32) -> f32 {
    (page - rest).clamp(HEIGHT_MIN, HEIGHT).round()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Time {
    Day,
    Night,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Look {
    pub(super) light: &'static str,
    pub(super) dark: &'static str,
    pub(super) shape: InterfaceStyle,
    pub(super) blended: bool,
    pub(super) glass: bool,
    pub(super) height: u32,
    pub(super) device: (u32, u32),
}

struct Shown {
    day: Arc<RenderImage>,
    night: Arc<RenderImage>,
}

struct Wipe {
    from: f32,
    to: f32,
    started: Option<Instant>,
}

fn wipe_target(mode: ThemeMode) -> f32 {
    let clear = WIPE_LEAN + WIPE_LINE;
    match mode {
        ThemeMode::System => SPLIT,
        ThemeMode::Light => WIDTH + clear,
        ThemeMode::Dark => -clear,
    }
}

impl Wipe {
    fn at(&self, now: Instant) -> (f32, bool) {
        let Some(started) = self.started else {
            return (self.to, false);
        };
        let share = now.duration_since(started).as_secs_f32() / WIPE.as_secs_f32();
        if share >= 1. {
            return (self.to, false);
        }
        let eased = 1. - (1. - share).powi(3);
        (self.from + (self.to - self.from) * eased, true)
    }

    fn aim(&mut self, to: f32, now: Instant, instantly: bool) {
        if self.to == to {
            return;
        }
        self.from = self.at(now).0;
        self.to = to;
        self.started = (!instantly).then_some(now);
    }
}

pub(super) struct Preview {
    wipe: Wipe,
    wanted: Look,
    shown: Option<Shown>,
    drawing: bool,
}

impl Preview {
    pub(super) fn new(look: Look, mode: ThemeMode, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let Some(shown) = this.shown.take() {
                cx.drop_image(shown.day, None);
                cx.drop_image(shown.night, None);
            }
        })
        .detach();
        let at = wipe_target(mode);
        let mut this = Self {
            wipe: Wipe {
                from: at,
                to: at,
                started: None,
            },
            wanted: look,
            shown: None,
            drawing: false,
        };
        this.draw(cx);
        this
    }

    pub(super) fn follow(&mut self, look: Look, mode: ThemeMode, cx: &mut Context<Self>) {
        self.wipe.aim(
            wipe_target(mode),
            Instant::now(),
            crate::ui_primitives::reduce_motion(),
        );
        if self.wanted != look {
            self.wanted = look;
            self.draw(cx);
        }
    }

    fn draw(&mut self, cx: &mut Context<Self>) {
        if self.drawing {
            return;
        }
        self.drawing = true;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(look) = this.read_with(cx, |this, _| this.wanted) else {
                    return;
                };
                let drawn = cx.background_spawn(async move { drawn(look) }).await;
                let settled = this.update(cx, |this, cx| {
                    if let Some(next) = drawn
                        && let Some(old) = this.shown.replace(next)
                    {
                        cx.drop_image(old.day, None);
                        cx.drop_image(old.night, None);
                    }
                    cx.notify();
                    this.drawing = this.wanted != look;
                    !this.drawing
                });
                if settled.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }
}

fn drawn(look: Look) -> Option<Shown> {
    let (width, height) = look.device;
    let picture = |time| {
        let name = match time {
            Time::Day => look.light,
            Time::Night => look.dark,
        };
        let palette = crate::theme::theme_by_name(name)?;
        crate::device_svg::rasterize_source(&scene(time, &look, &palette), width, height)
    };
    Some(Shown {
        day: picture(Time::Day)?,
        night: picture(Time::Night)?,
    })
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (edge, moving) = self.wipe.at(Instant::now());
        if moving {
            window.request_animation_frame();
        }
        let images = self
            .shown
            .as_ref()
            .map(|shown| (shown.day.clone(), shown.night.clone()));
        let ui = crate::theme::active_palette();
        let edge_color = match ui.appearance {
            PaletteAppearance::Light => gpui::black(),
            PaletteAppearance::Dark => gpui::white(),
        };
        let radius = px(RADIUS * self.wanted.device.0 as f32 / window.scale_factor() / WIDTH);
        div()
            .relative()
            .size_full()
            .rounded(radius)
            .when(images.is_none(), |frame| {
                frame.bg(ui.text_color.alpha(0.04))
            })
            .children(images.map(|(day, night)| {
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| paint(bounds, edge, &day, &night, window),
                )
                .absolute()
                .inset_0()
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(radius)
                    .border_1()
                    .border_color(edge_color.opacity(0.1)),
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Band {
    top: u32,
    bottom: u32,
    edge: u32,
}

fn bands(edge: f32, width: u32, height: u32) -> Vec<Band> {
    let mut bands: Vec<Band> = Vec::new();
    for row in 0..height {
        let lean = WIPE_LEAN * (1. - 2. * (row as f32 + 0.5) / height as f32);
        let at = ((edge + lean) / WIDTH * width as f32)
            .round()
            .clamp(0., width as f32) as u32;
        match bands.last_mut() {
            Some(band) if band.edge == at => band.bottom = row + 1,
            _ => bands.push(Band {
                top: row,
                bottom: row + 1,
                edge: at,
            }),
        }
    }
    bands
}

fn paint(
    bounds: Bounds<Pixels>,
    edge: f32,
    day: &Arc<RenderImage>,
    night: &Arc<RenderImage>,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    let (placed, width, height) = crate::device_svg::snap_to_device(bounds, scale);
    if width == 0 || height == 0 {
        return;
    }
    let logical = |device: u32| px(device as f32 / scale);
    let mut slice = |image: &Arc<RenderImage>, from: u32, to: u32, band: Band| {
        if from >= to {
            return;
        }
        let part = Bounds::from_corners(
            placed.origin + point(logical(from), logical(band.top)),
            placed.origin + point(logical(to), logical(band.bottom)),
        );
        if let Err(error) =
            window.paint_image(part, placed, Corners::default(), image.clone(), 0, false)
        {
            log::warn!("onboarding preview: {error:#}");
        }
    };
    for band in bands(edge, width, height) {
        slice(day, 0, band.edge, band);
        slice(night, band.edge, width, band);
    }
    let reach = WIPE_LEAN + WIPE_LINE;
    if edge <= -reach || edge >= WIDTH + reach {
        return;
    }
    let stretch = placed.size.width / WIDTH;
    let mut line = PathBuilder::stroke(px(WIPE_LINE));
    line.move_to(placed.origin + point(stretch * (edge + WIPE_LEAN), px(0.)));
    line.line_to(placed.origin + point(stretch * (edge - WIPE_LEAN), placed.size.height));
    if let Ok(line) = line.build() {
        window.with_content_mask(Some(gpui::ContentMask { bounds: placed }), |window| {
            window.paint_path(line, gpui::white().opacity(0.75));
        });
    }
}

fn hex(color: Hsla) -> String {
    let rgb = color.to_rgb();
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(rgb.r),
        channel(rgb.g),
        channel(rgb.b)
    )
}

struct Ink {
    shell: String,
    pane: String,
    raised: String,
    text: String,
    muted: String,
    line: String,
    accent: String,
    on_accent: &'static str,
}

impl Ink {
    fn of(palette: &ColorPalette, time: Time) -> Self {
        let step = |share| hex(lerp_color(palette.background, palette.foreground, share));
        let day = time == Time::Day;
        Self {
            shell: hex(palette.surface_color),
            pane: step(if day { 0. } else { 0.06 }),
            raised: if day {
                hex(palette.tooltip_background_color)
            } else {
                step(0.13)
            },
            text: hex(palette.foreground),
            muted: step(if day { 0.3 } else { 0.32 }),
            line: step(if day { 0.18 } else { 0.16 }),
            accent: hex(palette.accent_color),
            on_accent: if day { "#fff" } else { "#0c1213" },
        }
    }
}

#[derive(Clone, Copy)]
struct Plate {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
}

impl Plate {
    const fn new(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Self {
        Self { x, y, w, h, radius }
    }

    fn grown(self, by: f32) -> Self {
        Self {
            x: self.x - by,
            y: self.y - by,
            w: self.w + 2. * by,
            h: self.h + 2. * by,
            radius: if self.radius == 0. {
                0.
            } else {
                (self.radius + by).max(0.)
            },
        }
    }

    fn svg(self, paint: &str) -> String {
        let Self { x, y, w, h, radius } = self;
        format!(r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{radius}" {paint}/>"#)
    }

    fn filled(self, color: &str) -> String {
        self.svg(&format!(r#"fill="{color}""#))
    }
}

fn pill(x: f32, y: f32, w: f32, h: f32, color: &str) -> String {
    Plate::new(x, y, w, h, h / 2.).filled(color)
}

fn landscape(time: Time, height: f32) -> String {
    let sky = match time {
        Time::Day => "icons/onboarding/sky-day.webp",
        Time::Night => "icons/onboarding/sky-night.webp",
    };
    format!(
        r#"<image href="{sky}" width="{WIDTH}" height="{height}" preserveAspectRatio="xMidYMid slice"/>"#
    )
}

fn shadow(plate: Plate, drop: f32, filter: &str, opacity: f32) -> String {
    Plate {
        y: plate.y + drop,
        ..plate
    }
    .svg(&format!(
        r##"fill="#000" opacity="{opacity}" filter="url(#{filter})""##
    ))
}

fn rim(plate: Plate, time: Time) -> String {
    match time {
        Time::Day => format!(
            "{}{}",
            plate
                .grown(0.5)
                .svg(r##"fill="none" stroke="#000" stroke-opacity=".2""##),
            plate
                .grown(-0.75)
                .svg(r##"fill="none" stroke="#fff" stroke-width="1.5" stroke-opacity=".95""##)
        ),
        Time::Night => {
            let falloff = (10. / plate.h).min(0.45);
            let id = format!("glow-{}-{}", plate.x as i32, plate.y as i32);
            format!(
                r##"<linearGradient id="{id}" x2="0" y2="1"><stop stop-color="#fff" stop-opacity=".13"/><stop offset="{falloff}" stop-color="#fff" stop-opacity="0"/><stop offset="{}" stop-color="#fff" stop-opacity="0"/><stop offset="1" stop-color="#fff" stop-opacity=".16"/></linearGradient>{}{}{}"##,
                1. - falloff,
                plate.filled(&format!("url(#{id})")),
                plate
                    .grown(0.5)
                    .svg(r##"fill="none" stroke="#000" stroke-opacity=".4""##),
                plate
                    .grown(-0.5)
                    .svg(r##"fill="none" stroke="url(#edge)""##),
            )
        }
    }
}

fn output(x: f32, y: f32, width: f32, rows: usize, ink: &Ink) -> String {
    let mut lines = String::new();
    for row in 0..rows {
        let top = y + row as f32 * 12.;
        if row % 3 == 0 {
            lines += &pill(x, top, width * 0.16, 4.8, &ink.accent);
            let share = if row == 0 { 0.42 } else { 0.3 };
            lines += &pill(x + width * 0.16 + 5., top, width * share, 4.8, &ink.text);
        } else {
            let share = if row == 1 { 0.7 } else { 0.5 };
            lines += &pill(x, top, width * share, 4.8, &ink.muted);
        }
    }
    lines
}

fn sidebar_rows(rounded: bool, ink: &Ink) -> (Plate, String) {
    let row = |index: usize| {
        Plate::new(
            WINDOW_LEFT + 9.,
            WINDOW_TOP + 9. + 22. * index as f32,
            86.,
            18.,
            if rounded { 9. } else { 5. },
        )
    };
    let mut rows = row(0).filled(&ink.raised);
    for (index, width) in [50., 42., 54., 36.].into_iter().enumerate() {
        let Plate { x, y, .. } = row(index);
        let (dot, name) = if index == 0 {
            (&ink.accent, &ink.text)
        } else {
            (&ink.muted, &ink.muted)
        };
        rows += &pill(x + 6.8, y + 5.8, 6.4, 6.4, dot);
        rows += &pill(x + 18., y + 6.8, width, 4.4, name);
    }
    (row(0), rows)
}

fn toast(plate: Plate, ink: &Ink) -> String {
    let Plate { x, y, .. } = plate;
    let (left, middle) = (x + 14., y + 15.2);
    format!(
        r#"{}{}<circle cx="{}" cy="{}" r="6.5" fill="{}"/><path d="M{left} {middle}l2.2 2.2 4-4.4" fill="none" stroke="{}" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>{}{}"#,
        shadow(plate, 5., "soft", 0.32),
        plate.filled(&ink.raised),
        x + 17.,
        y + 15.,
        ink.accent,
        ink.on_accent,
        pill(x + 31., y + 12.6, 62., 4.8, &ink.text),
        pill(x + 98., y + 12.6, 34., 4.8, &ink.muted),
    )
}

fn scene(time: Time, look: &Look, palette: &ColorPalette) -> String {
    let ink = Ink::of(palette, time);
    let height = look.height as f32;
    let rounded = look.shape == InterfaceStyle::Rounded;
    let day = time == Time::Day;
    let frame = Plate::new(
        WINDOW_LEFT,
        WINDOW_TOP,
        WINDOW_WIDTH,
        height,
        if rounded { 14. } else { 7. },
    );
    let left = WINDOW_LEFT + SIDEBAR;
    let panes = if rounded {
        [
            Plate::new(left, WINDOW_TOP + 6., 168., 300., 9.),
            Plate::new(left + 174., WINDOW_TOP + 6., 132., 96., 9.),
            Plate::new(left + 174., WINDOW_TOP + 108., 132., 200., 9.),
        ]
    } else {
        [
            Plate::new(left, WINDOW_TOP, 172., 300., 0.),
            Plate::new(left + 172., WINDOW_TOP, 140., 102., 0.),
            Plate::new(left + 172., WINDOW_TOP + 102., 140., 200., 0.),
        ]
    };
    let notice = Plate::new(
        WINDOW_LEFT + WINDOW_WIDTH - TOAST_WIDTH - 14.,
        height - TOAST_HEIGHT - 16.,
        TOAST_WIDTH,
        TOAST_HEIGHT,
        if rounded { TOAST_HEIGHT / 2. } else { 7. },
    );
    let back = landscape(time, height);
    let (selected, rows) = sidebar_rows(rounded, &ink);

    let mut body = String::new();
    if look.blended {
        let _ = write!(body, r#"<g filter="url(#frost)">{back}</g>"#);
        let veil = if day { 0.5 } else { 0.46 };
        body += &frame.svg(&format!(r#"fill="{}" opacity="{veil}""#, ink.shell));
        let shade = if day { "#fff" } else { "#000" };
        for pane in panes {
            body += &pane.svg(&format!(r#"fill="{shade}" opacity=".34""#));
        }
    } else {
        body += &frame.filled(&ink.shell);
        for pane in panes {
            body += &pane.filled(&ink.pane);
        }
    }
    body += &rows;
    for (pane, width, lines) in [(panes[0], 112., 4), (panes[1], 92., 3), (panes[2], 88., 2)] {
        body += &output(pane.x + 12., pane.y + 13., width, lines, &ink);
    }
    if look.glass {
        for plate in panes.into_iter().chain([selected]) {
            body += &rim(plate, time);
        }
    } else if !rounded {
        let [first, second, third] = panes;
        body += &Plate::new(first.x, WINDOW_TOP, 1., height, 0.).filled(&ink.line);
        body += &Plate::new(second.x, WINDOW_TOP, 1., height, 0.).filled(&ink.line);
        body += &Plate::new(third.x, third.y, third.w, 1., 0.).filled(&ink.line);
    }
    body += &toast(notice, &ink);
    if look.glass {
        body += &rim(notice, time);
    }

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{height}" viewBox="0 0 {WIDTH} {height}"><defs><clipPath id="card"><rect width="{WIDTH}" height="{height}" rx="{RADIUS}"/></clipPath><clipPath id="window">{window}</clipPath><linearGradient id="edge" x2="0" y2="1"><stop stop-color="#fff" stop-opacity=".5"/><stop offset=".45" stop-color="#fff" stop-opacity=".1"/><stop offset=".6" stop-color="#fff" stop-opacity=".1"/><stop offset="1" stop-color="#fff" stop-opacity=".55"/></linearGradient><filter id="frost"><feGaussianBlur stdDeviation="9"/></filter><filter id="soft" x="-20%" y="-60%" width="140%" height="220%"><feGaussianBlur stdDeviation="6"/></filter><filter id="wide" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="12"/></filter></defs><g clip-path="url(#card)">{back}{under}<g clip-path="url(#window)">{body}</g>{outline}</g></svg>"##,
        window = frame.svg(""),
        under = shadow(frame, 8., "wide", 0.38),
        outline = frame
            .grown(-0.5)
            .svg(r##"fill="none" stroke="#fff" stroke-opacity=".2""##),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(shape: InterfaceStyle, blended: bool, glass: bool) -> Look {
        Look {
            light: crate::theme::DEFAULT_LIGHT_THEME,
            dark: crate::theme::DEFAULT_DARK_THEME,
            shape,
            blended,
            glass,
            height: HEIGHT as u32,
            device: (WIDTH as u32, HEIGHT as u32),
        }
    }

    fn pixels(look: Look) -> [Vec<u8>; 2] {
        let shown = drawn(look).expect("both scenes are drawn");
        [shown.day, shown.night].map(|image| image.as_bytes(0).expect("one frame").to_vec())
    }

    #[test]
    fn every_choice_changes_both_the_day_and_the_night() {
        let base = pixels(look(InterfaceStyle::Rounded, false, false));
        for other in [
            look(InterfaceStyle::Classic, false, false),
            look(InterfaceStyle::Rounded, true, false),
            look(InterfaceStyle::Rounded, false, true),
        ] {
            let changed = pixels(other);
            assert_ne!(base[0], changed[0], "day of {other:?}");
            assert_ne!(base[1], changed[1], "night of {other:?}");
        }
    }

    #[test]
    fn the_wipe_shows_the_day_the_night_or_both() {
        let (width, height) = (WIDTH as u32, HEIGHT as u32);
        let edges = |mode| {
            let bands = bands(wipe_target(mode), width, height);
            assert_eq!(bands.first().map(|band| band.top), Some(0));
            assert_eq!(bands.last().map(|band| band.bottom), Some(height));
            assert!(bands.windows(2).all(|pair| pair[0].bottom == pair[1].top));
            bands
        };
        assert!(
            edges(ThemeMode::Light)
                .iter()
                .all(|band| band.edge == width)
        );
        assert!(edges(ThemeMode::Dark).iter().all(|band| band.edge == 0));
        let split = edges(ThemeMode::System);
        assert!(split.iter().all(|band| band.edge > 0 && band.edge < width));
        assert!(split[0].edge > split[split.len() - 1].edge);
    }

    #[test]
    fn a_wipe_interrupted_midway_turns_back_from_where_it_is() {
        let start = Instant::now();
        let mut wipe = Wipe {
            from: 0.,
            to: 0.,
            started: None,
        };
        wipe.aim(100., start, false);
        let midway = start + WIPE / 4;
        let (reached, moving) = wipe.at(midway);
        assert!(moving && reached > 0. && reached < 100.);
        wipe.aim(0., midway, false);
        assert_eq!(wipe.at(midway).0, reached);
        assert_eq!(wipe.at(midway + WIPE), (0., false));
        wipe.aim(100., midway, true);
        assert_eq!(wipe.at(midway), (100., false));
    }

    #[test]
    fn a_short_page_shrinks_the_preview_before_it_scrolls() {
        assert_eq!(height_for(2000., 600.), HEIGHT);
        assert_eq!(height_for(800., 600.), 200.);
        assert_eq!(height_for(300., 600.), HEIGHT_MIN);
    }
}
