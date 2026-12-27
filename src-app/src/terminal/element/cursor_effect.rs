use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use gpui::{App, Bounds, Corners, Hsla, Pixels, RenderImage, Rgba, Size, Window, point, px, size};
use paneflow_config::schema::CursorShader;

use super::motion::Grid;

#[cfg(windows)]
mod direct3d;
#[cfg(any(not(windows), test))]
mod software;

#[cfg(windows)]
pub(super) fn prepare(cx: &App) {
    static PREPARE: std::sync::Once = std::sync::Once::new();
    PREPARE.call_once(|| {
        cx.background_executor()
            .spawn(async {
                if let Err(error) = direct3d::prepare() {
                    log::debug!("could not prepare cursor shader: {error:#}");
                }
            })
            .detach();
    });
}

#[derive(Default)]
pub(super) struct CursorEffects {
    mode: CursorShader,
    grid: Option<Grid>,
    viewport: Option<Bounds<Pixels>>,
    target: Option<Bounds<Pixels>>,
    transition: Option<Transition>,
}

struct Transition {
    previous: Bounds<Pixels>,
    started: Instant,
}

pub(super) struct CursorEffectFrame {
    mode: CursorShader,
    previous: Bounds<Pixels>,
    current: Bounds<Pixels>,
    started: Instant,
    elapsed: f32,
    duration: f32,
    phase: f32,
}

fn duration(mode: CursorShader) -> Duration {
    Duration::from_millis(match mode {
        CursorShader::Off => 0,
        CursorShader::Warp | CursorShader::Sweep => 200,
        CursorShader::Comet => 320,
        CursorShader::Blaze
        | CursorShader::BlazeTapered
        | CursorShader::BlazeNoTrail
        | CursorShader::Frozen => 300,
        CursorShader::Rainbow => 500,
        CursorShader::Gradient => 250,
    })
}

fn shader_mode(mode: CursorShader) -> f32 {
    match mode {
        CursorShader::Off => 0.,
        CursorShader::Warp => 1.,
        CursorShader::Sweep => 2.,
        CursorShader::Comet => 3.,
        CursorShader::Blaze => 4.,
        CursorShader::BlazeTapered => 5.,
        CursorShader::BlazeNoTrail => 6.,
        CursorShader::Rainbow => 7.,
        CursorShader::Gradient => 8.,
        CursorShader::Frozen => 9.,
    }
}

impl CursorEffects {
    pub(super) fn sample(
        &mut self,
        mode: CursorShader,
        grid: Grid,
        viewport: Bounds<Pixels>,
        target: Option<Bounds<Pixels>>,
        now: Instant,
    ) -> Option<CursorEffectFrame> {
        let current = match target {
            Some(body) if mode != CursorShader::Off => body,
            _ => {
                *self = Self::default();
                return None;
            }
        };
        if self.mode != mode || self.grid != Some(grid) || self.viewport != Some(viewport) {
            *self = Self {
                mode,
                grid: Some(grid),
                viewport: Some(viewport),
                target: Some(current),
                transition: None,
            };
            return None;
        }

        if let Some(previous) = self.target.replace(current)
            && previous != current
        {
            let delta = current.center() - previous.center();
            let distance = delta.x.as_f32().hypot(delta.y.as_f32());
            let threshold = 1.5 * current.size.height.as_f32();
            self.transition = (mode == CursorShader::BlazeNoTrail || distance > threshold)
                .then_some(Transition {
                    previous,
                    started: now,
                });
        }
        let transition = self.transition.as_ref()?;
        let elapsed = now.saturating_duration_since(transition.started);
        let lifespan = duration(mode);
        if elapsed >= lifespan {
            self.transition = None;
            return None;
        }
        Some(CursorEffectFrame {
            mode,
            previous: transition.previous,
            current,
            started: transition.started,
            elapsed: elapsed.as_secs_f32(),
            duration: lifespan.as_secs_f32(),
            phase: now
                .saturating_duration_since(crate::ui_primitives::animation_clock::animation_epoch())
                .as_secs_f32()
                % 1_000.,
        })
    }
}

struct ShaderDraw {
    instance: [[f32; 4]; 6],
    viewport: [f32; 2],
    origin: [u32; 2],
    size: [u32; 2],
}

impl ShaderDraw {
    fn new(
        frame: &CursorEffectFrame,
        color: Hsla,
        pane: Bounds<Pixels>,
        viewport: Size<Pixels>,
        scale: f32,
    ) -> Option<Self> {
        let device = |position: Pixels| position.as_f32() * scale;
        let rect = |bounds: Bounds<Pixels>| {
            [
                device(bounds.left()),
                device(bounds.top()),
                device(bounds.size.width),
                device(bounds.size.height),
            ]
        };
        let viewport = [device(viewport.width), device(viewport.height)];
        let previous = rect(frame.previous);
        let current = rect(frame.current);
        let margin = (viewport[1] * 0.05)
            .max(3. * previous[2].max(previous[3]).max(current[2]).max(current[3]));
        let draw = [
            previous[0].min(current[0]) - margin,
            previous[1].min(current[1]) - margin,
            (previous[0] + previous[2]).max(current[0] + current[2]) + margin,
            (previous[1] + previous[3]).max(current[1] + current[3]) + margin,
        ];
        let left = draw[0].max(device(pane.left())).max(0.).floor();
        let top = draw[1].max(device(pane.top())).max(0.).floor();
        let right = draw[2].min(device(pane.right())).min(viewport[0]).ceil();
        let bottom = draw[3].min(device(pane.bottom())).min(viewport[1]).ceil();
        if right <= left || bottom <= top {
            return None;
        }
        let Rgba { r, g, b, a } = color.into();
        let cursor = if matches!(frame.mode, CursorShader::Warp | CursorShader::Comet) {
            [linear(r), linear(g), linear(b), a]
        } else {
            [r, g, b, a]
        };
        Some(Self {
            instance: [
                draw,
                current,
                previous,
                cursor,
                [
                    shader_mode(frame.mode),
                    frame.elapsed,
                    frame.duration,
                    frame.phase,
                ],
                [r * 0.6, g * 0.6, b * 0.6, 1.],
            ],
            viewport,
            origin: [left as u32, top as u32],
            size: [(right - left) as u32, (bottom - top) as u32],
        })
    }

    fn image(self) -> anyhow::Result<Arc<RenderImage>> {
        #[cfg(windows)]
        let pixels = direct3d::render(&self)?;
        #[cfg(not(windows))]
        let pixels = software::render(&self)?;
        let [width, height] = self.size;
        let pixels = image::RgbaImage::from_raw(width, height, pixels)
            .ok_or_else(|| anyhow::anyhow!("invalid cursor shader image size"))?;
        Ok(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
    }
}

fn linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

#[derive(Default)]
pub(super) struct CursorShaderPainter {
    pending: Option<oneshot::Receiver<anyhow::Result<ShaderImage>>>,
    image: Option<ShaderImage>,
}

struct ShaderImage {
    started: Instant,
    bounds: Bounds<Pixels>,
    image: Arc<RenderImage>,
}

impl CursorShaderPainter {
    pub(super) fn take_image(&mut self) -> Option<Arc<RenderImage>> {
        self.image.take().map(|frame| frame.image)
    }

    pub(super) fn paint(
        &mut self,
        frame: Option<(&CursorEffectFrame, Hsla)>,
        pane: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let ready = self.pending.as_mut().map(oneshot::Receiver::try_recv);
        match ready {
            Some(Ok(Some(Ok(image)))) => {
                if frame.is_some_and(|(frame, _)| frame.started == image.started)
                    && let Some(old) = self.image.replace(image)
                {
                    let _ = window.drop_image(old.image);
                }
                self.pending = None;
            }
            Some(Ok(Some(Err(error)))) => {
                log::debug!("cursor shader frame failed: {error:#}");
                self.pending = None;
            }
            Some(Err(_)) => self.pending = None,
            Some(Ok(None)) | None => {}
        }

        if self
            .image
            .as_ref()
            .is_some_and(|image| frame.is_none_or(|(frame, _)| image.started != frame.started))
            && let Some(image) = self.take_image()
        {
            let _ = window.drop_image(image);
        }
        let Some((frame, color)) = frame else {
            return;
        };
        if let Some(image) = &self.image {
            let _ = window.paint_image(
                image.bounds,
                image.bounds,
                Corners::default(),
                image.image.clone(),
                0,
                false,
            );
        }
        let scale = window.scale_factor();
        if self.pending.is_none()
            && let Some(draw) = ShaderDraw::new(frame, color, pane, window.viewport_size(), scale)
        {
            let (send, receive) = oneshot::channel();
            let started = frame.started;
            let logical = |physical| px(physical as f32 / scale);
            let bounds = Bounds::new(
                point(logical(draw.origin[0]), logical(draw.origin[1])),
                size(logical(draw.size[0]), logical(draw.size[1])),
            );
            cx.background_executor()
                .spawn(async move {
                    let result = draw.image().map(|image| ShaderImage {
                        started,
                        bounds,
                        image,
                    });
                    let _ = send.send(result);
                })
                .detach();
            self.pending = Some(receive);
        }
    }
}
