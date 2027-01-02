//! Provides a [calloop] event source from [XDG Desktop Portal] events
//!
//! This module uses the [ashpd] crate

use ashpd::desktop::settings::{ColorScheme, Settings};
use calloop::channel::{Channel, Sender};
use calloop::{EventSource, Poll, PostAction, Readiness, Token, TokenFactory};
use futures::StreamExt;
use futures::future::BoxFuture;

use gpui::{BackgroundExecutor, Task, WindowAppearance};

use crate::linux::SystemTextRenderingMode;

pub(super) enum Event {
    WindowAppearance(WindowAppearance),
    #[cfg_attr(feature = "x11", allow(dead_code))]
    CursorTheme(String),
    #[cfg_attr(feature = "x11", allow(dead_code))]
    CursorSize(u32),
    ButtonLayout(String),
    #[cfg_attr(feature = "x11", allow(dead_code))]
    TextScaleFactor(f32),
    TextRenderingMode(SystemTextRenderingMode),
}

const GNOME_INTERFACE: &str = "org.gnome.desktop.interface";
const FONT_ANTIALIASING: &str = "font-antialiasing";
const FONT_RGBA_ORDER: &str = "font-rgba-order";

/// Forwards desktop settings from the portal to the event loop.
///
/// Owns the task that listens to the portal, so removing the source from the loop cancels it and
/// releases its D-Bus subscriptions.
pub(super) struct XDPEventSource {
    channel: Channel<Event>,
    _listener: Task<()>,
}

impl XDPEventSource {
    pub(super) fn new(executor: &BackgroundExecutor) -> Self {
        let (sender, channel) = calloop::channel::channel();
        let listener = executor.spawn(async move {
            if let Err(error) = listen(sender).await {
                log::debug!("stopped listening to desktop portal settings: {error:#}");
            }
        });
        Self {
            channel,
            _listener: listener,
        }
    }
}

async fn listen(sender: Sender<Event>) -> anyhow::Result<()> {
    let settings = Settings::new().await?;

    // Each listener runs until its stream or the channel closes. They're joined rather than
    // spawned, so that cancelling this future cancels them all.
    let mut listeners: Vec<BoxFuture<'_, anyhow::Result<()>>> = Vec::new();

    // Subscribe before the first read so that no change is missed in between. Read the rendering
    // mode before the other settings, because windows paint text in the default mode until then.
    for key in [FONT_ANTIALIASING, FONT_RGBA_ORDER] {
        let Ok(mut changes) = settings
            .receive_setting_changed_with_args::<String>(GNOME_INTERFACE, key)
            .await
        else {
            continue;
        };
        let sender = sender.clone();
        let settings = &settings;
        listeners.push(Box::pin(async move {
            while let Some(change) = changes.next().await {
                change?;
                if let Some(mode) = read_text_rendering_mode(settings).await {
                    sender.send(Event::TextRenderingMode(mode))?;
                }
            }
            anyhow::Ok(())
        }));
    }
    if let Some(mode) = read_text_rendering_mode(&settings).await {
        sender.send(Event::TextRenderingMode(mode))?;
    }

    if let Ok(initial_appearance) = settings.color_scheme().await {
        sender.send(Event::WindowAppearance(
            window_appearance_from_color_scheme(initial_appearance),
        ))?;
    }
    if let Ok(initial_theme) = settings
        .read::<String>("org.gnome.desktop.interface", "cursor-theme")
        .await
    {
        sender.send(Event::CursorTheme(initial_theme))?;
    }

    // If u32 is used here, it throws invalid type error
    if let Ok(initial_size) = settings
        .read::<i32>("org.gnome.desktop.interface", "cursor-size")
        .await
    {
        sender.send(Event::CursorSize(initial_size as u32))?;
    }

    if let Ok(initial_layout) = settings
        .read::<String>("org.gnome.desktop.wm.preferences", "button-layout")
        .await
    {
        sender.send(Event::ButtonLayout(initial_layout))?;
    }

    if let Ok(initial_scale) = settings
        .read::<f64>("org.gnome.desktop.interface", "text-scaling-factor")
        .await
    {
        if let Some(scale) = text_scale_factor(initial_scale) {
            sender.send(Event::TextScaleFactor(scale))?;
        }
    }

    if let Ok(mut cursor_theme_changed) = settings
        .receive_setting_changed_with_args("org.gnome.desktop.interface", "cursor-theme")
        .await
    {
        let sender = sender.clone();
        listeners.push(Box::pin(async move {
            while let Some(theme) = cursor_theme_changed.next().await {
                sender.send(Event::CursorTheme(theme?))?;
            }
            anyhow::Ok(())
        }));
    }

    if let Ok(mut cursor_size_changed) = settings
        .receive_setting_changed_with_args::<i32>("org.gnome.desktop.interface", "cursor-size")
        .await
    {
        let sender = sender.clone();
        listeners.push(Box::pin(async move {
            while let Some(size) = cursor_size_changed.next().await {
                sender.send(Event::CursorSize(size? as u32))?;
            }
            anyhow::Ok(())
        }));
    }

    if let Ok(mut button_layout_changed) = settings
        .receive_setting_changed_with_args("org.gnome.desktop.wm.preferences", "button-layout")
        .await
    {
        let sender = sender.clone();
        listeners.push(Box::pin(async move {
            while let Some(layout) = button_layout_changed.next().await {
                sender.send(Event::ButtonLayout(layout?))?;
            }
            anyhow::Ok(())
        }));
    }

    if let Ok(mut text_scale_changed) = settings
        .receive_setting_changed_with_args::<f64>(
            "org.gnome.desktop.interface",
            "text-scaling-factor",
        )
        .await
    {
        let sender = sender.clone();
        listeners.push(Box::pin(async move {
            while let Some(scale) = text_scale_changed.next().await {
                if let Some(scale) = text_scale_factor(scale?) {
                    sender.send(Event::TextScaleFactor(scale))?;
                }
            }
            anyhow::Ok(())
        }));
    }

    let mut appearance_changed = settings.receive_color_scheme_changed().await?;
    listeners.push(Box::pin(async move {
        while let Some(scheme) = appearance_changed.next().await {
            sender.send(Event::WindowAppearance(
                window_appearance_from_color_scheme(scheme),
            ))?;
        }
        anyhow::Ok(())
    }));

    for result in futures::future::join_all(listeners).await {
        result?;
    }
    Ok(())
}

impl EventSource for XDPEventSource {
    type Event = Event;
    type Metadata = ();
    type Ret = ();
    type Error = anyhow::Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        self.channel.process_events(readiness, token, |evt, _| {
            if let calloop::channel::Event::Msg(msg) = evt {
                (callback)(msg, &mut ())
            }
        })?;

        Ok(PostAction::Continue)
    }

    fn register(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.channel.register(poll, token_factory)?;

        Ok(())
    }

    fn reregister(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.channel.reregister(poll, token_factory)?;

        Ok(())
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.channel.unregister(poll)?;

        Ok(())
    }
}

const MIN_TEXT_SCALE_FACTOR: f32 = 0.5;
const MAX_TEXT_SCALE_FACTOR: f32 = 3.;

fn text_scale_factor(value: f64) -> Option<f32> {
    if !value.is_finite() || value <= 0. {
        return None;
    }
    Some((value as f32).clamp(MIN_TEXT_SCALE_FACTOR, MAX_TEXT_SCALE_FACTOR))
}

/// GNOME's `font-antialiasing` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FontAntialiasing {
    None,
    Grayscale,
    Rgba,
}

impl FontAntialiasing {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "grayscale" => Some(Self::Grayscale),
            "rgba" => Some(Self::Rgba),
            _ => None,
        }
    }
}

/// GNOME's `font-rgba-order` setting: the order of a panel's subpixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubpixelOrder {
    Rgb,
    Bgr,
    Vrgb,
    Vbgr,
}

impl SubpixelOrder {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "rgb" => Some(Self::Rgb),
            "bgr" => Some(Self::Bgr),
            "vrgb" => Some(Self::Vrgb),
            "vbgr" => Some(Self::Vbgr),
            _ => None,
        }
    }
}

/// Reads the desktop's rendering mode, or `None` if it doesn't report a known antialiasing mode.
async fn read_text_rendering_mode(settings: &Settings) -> Option<SystemTextRenderingMode> {
    let (antialiasing, order) = futures::join!(
        settings.read::<String>(GNOME_INTERFACE, FONT_ANTIALIASING),
        settings.read::<String>(GNOME_INTERFACE, FONT_RGBA_ORDER),
    );
    let antialiasing = FontAntialiasing::parse(&antialiasing.ok()?)?;
    // A desktop without `font-rgba-order` gets its default.
    let order = order
        .ok()
        .and_then(|order| SubpixelOrder::parse(&order))
        .unwrap_or(SubpixelOrder::Rgb);
    Some(text_rendering_mode(antialiasing, order))
}

fn text_rendering_mode(
    antialiasing: FontAntialiasing,
    order: SubpixelOrder,
) -> SystemTextRenderingMode {
    match antialiasing {
        // GPUI has no unantialiased mode, and grayscale is closest.
        FontAntialiasing::None | FontAntialiasing::Grayscale => SystemTextRenderingMode::Grayscale,
        FontAntialiasing::Rgba => match order {
            SubpixelOrder::Rgb => SystemTextRenderingMode::Subpixel,
            // The rasterizer only produces horizontal RGB subpixel masks, which would fringe on
            // other panels.
            SubpixelOrder::Bgr | SubpixelOrder::Vrgb | SubpixelOrder::Vbgr => {
                SystemTextRenderingMode::Grayscale
            }
        },
    }
}

fn window_appearance_from_color_scheme(cs: ColorScheme) -> WindowAppearance {
    match cs {
        ColorScheme::PreferDark => WindowAppearance::Dark,
        ColorScheme::PreferLight => WindowAppearance::Light,
        ColorScheme::NoPreference => WindowAppearance::Light,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FontAntialiasing, SubpixelOrder, SystemTextRenderingMode, text_rendering_mode,
        text_scale_factor,
    };

    #[test]
    fn text_scale_factor_is_clamped_to_a_usable_range() {
        assert_eq!(text_scale_factor(1.0), Some(1.0));
        assert_eq!(text_scale_factor(1.25), Some(1.25));
        assert_eq!(text_scale_factor(2.0), Some(2.0));
        assert_eq!(text_scale_factor(0.1), Some(0.5), "clamped up");
        assert_eq!(text_scale_factor(10.0), Some(3.0), "clamped down");
        assert_eq!(text_scale_factor(0.0), None, "not a factor");
        assert_eq!(text_scale_factor(-1.0), None);
        assert_eq!(text_scale_factor(f64::NAN), None);
        assert_eq!(text_scale_factor(f64::INFINITY), None);
    }

    #[test]
    fn gnome_font_settings_parse() {
        assert_eq!(
            FontAntialiasing::parse("none"),
            Some(FontAntialiasing::None)
        );
        assert_eq!(
            FontAntialiasing::parse("grayscale"),
            Some(FontAntialiasing::Grayscale)
        );
        assert_eq!(
            FontAntialiasing::parse("rgba"),
            Some(FontAntialiasing::Rgba)
        );
        assert_eq!(FontAntialiasing::parse("subpixel"), None);
        assert_eq!(SubpixelOrder::parse("rgb"), Some(SubpixelOrder::Rgb));
        assert_eq!(SubpixelOrder::parse("bgr"), Some(SubpixelOrder::Bgr));
        assert_eq!(SubpixelOrder::parse("vrgb"), Some(SubpixelOrder::Vrgb));
        assert_eq!(SubpixelOrder::parse("vbgr"), Some(SubpixelOrder::Vbgr));
        assert_eq!(SubpixelOrder::parse("rgba"), None);
    }

    #[test]
    fn only_rgb_subpixel_antialiasing_renders_subpixel() {
        use SubpixelOrder::{Bgr, Rgb, Vbgr, Vrgb};

        assert_eq!(
            text_rendering_mode(FontAntialiasing::Rgba, Rgb),
            SystemTextRenderingMode::Subpixel
        );
        for order in [Bgr, Vrgb, Vbgr] {
            assert_eq!(
                text_rendering_mode(FontAntialiasing::Rgba, order),
                SystemTextRenderingMode::Grayscale,
                "{order:?}"
            );
        }
        for antialiasing in [FontAntialiasing::None, FontAntialiasing::Grayscale] {
            for order in [Rgb, Bgr, Vrgb, Vbgr] {
                assert_eq!(
                    text_rendering_mode(antialiasing, order),
                    SystemTextRenderingMode::Grayscale,
                    "{antialiasing:?} {order:?}"
                );
            }
        }
    }
}
