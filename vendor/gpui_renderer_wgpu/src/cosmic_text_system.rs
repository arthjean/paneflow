use anyhow::{Context as _, Ok, Result};
use cosmic_text::{
    Attrs, AttrsList, Ellipsize, Family, Font as CosmicTextFont,
    FontFeatures as CosmicFontFeatures, FontSystem, ShapeBuffer, ShapeLine, Stretch, Style, Weight,
    fallback::FontFallbackIter,
    skrifa::raw::{FontRef, TableProvider as _, tables::cmap::PlatformId},
};
use gpui::{
    Bounds, ColorBitmapSupport, ColorGlyphSupport, ColrSupport, DevicePixels, FallbackFontClass,
    Font, FontData, FontFaceInfo, FontFallbacks, FontFeatures, FontId, FontMetrics, FontRun,
    GenericFontFamily, GlyphId, IsZero as _, LineLayout, MissingGlyph, MissingGlyphSink, Pixels,
    PlatformTextSystem, RenderGlyphParams, SUBPIXEL_VARIANTS_X, SUBPIXEL_VARIANTS_Y, ShapedGlyph,
    ShapedRun, SharedString, Size, TextRenderingMode, point, size,
};

use gpui_util::collections::FxHashMap;
use itertools::Itertools;
use parking_lot::RwLock;
use smallvec::SmallVec;
use std::{borrow::Cow, ops::Range, sync::Arc};
use swash::{
    scale::{Render, ScaleContext, Source, StrikeWith},
    zeno::{Format, Vector},
};
use unicode_script::{Script, UnicodeScript as _};
use unicode_segmentation::UnicodeSegmentation;

pub struct CosmicTextSystem(RwLock<CosmicTextSystemState>);

/// The desktop's preferred antialiasing, which [`TextRenderingMode::PlatformDefault`] resolves to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SystemTextRenderingMode {
    /// Subpixel antialiasing for a horizontal RGB panel.
    #[default]
    Subpixel,
    /// Grayscale antialiasing.
    Grayscale,
}

impl From<SystemTextRenderingMode> for TextRenderingMode {
    fn from(mode: SystemTextRenderingMode) -> Self {
        match mode {
            SystemTextRenderingMode::Subpixel => Self::Subpixel,
            SystemTextRenderingMode::Grayscale => Self::Grayscale,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FontKey {
    family: SharedString,
    features: FontFeatures,
    fallbacks: Option<FontFallbacks>,
}

impl FontKey {
    fn new(family: SharedString, features: FontFeatures, fallbacks: Option<FontFallbacks>) -> Self {
        Self {
            family,
            features,
            fallbacks,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LoadedFontKey {
    database_id: cosmic_text::fontdb::ID,
    font: FontKey,
    /// The weight a variable face is drawn at; a face's own weight otherwise.
    weight: u16,
    /// The weight the font was requested at, which its fallback faces follow.
    requested_weight: u16,
}

struct CosmicTextSystemState {
    system_rendering_mode: SystemTextRenderingMode,
    font_system: FontSystem,
    scratch: ShapeBuffer,
    swash_scale_context: ScaleContext,
    /// Reuse the image when rasterization immediately follows measurement.
    /// A clipped glyph may never be requested for rasterization.
    pending_glyph_image: Option<(RenderGlyphParams, swash::scale::image::Image)>,
    /// Contains all already loaded fonts, including all faces. Indexed by `FontId`.
    loaded_fonts: Vec<LoadedFont>,
    /// Caches `loaded_fonts` by face, family and weights, so neither
    /// `load_family` nor `instance_for_weight` loads a font twice. Loaded
    /// fonts outlive `add_fonts`, so this does too.
    loaded_font_ids_by_key: FxHashMap<LoadedFontKey, FontId>,
    /// Caches `font_id_for_cosmic_id` by face and shaped weight.
    font_ids_by_cosmic_id: FxHashMap<(cosmic_text::fontdb::ID, u16), FontId>,
    /// Caches the `FontId`s associated with a specific family to avoid iterating the font database
    /// for every font face in a family.
    font_ids_by_family_cache: FxHashMap<FontKey, SmallVec<[FontId; 4]>>,
    system_font_fallback: String,
    missing_glyph_sink: Option<Arc<dyn MissingGlyphSink>>,
}

struct LoadedFont {
    font: Arc<CosmicTextFont>,
    features: CosmicFontFeatures,
    face_info: FontFaceInfo,
    /// Maps characters to the face's glyphs. `None` for a face without a Unicode `cmap`
    /// subtable.
    charmap: Option<Charmap>,
    /// Every face of each fallback family, in the order the families were
    /// requested, so a character any face covers falls back to its family.
    /// Each family's faces are ordered by how closely they match this face,
    /// so a character several faces cover takes the closest one.
    /// Resolved at load time; `Arc` keeps clone cheap on the per-run hot path.
    user_fallback_chain: Arc<[(FontId, SharedString)]>,
    /// The weight this font is drawn at: a weight on a variable face's weight
    /// axis, or the face's own weight.
    weight: cosmic_text::Weight,
    /// The weight the caller asked for. Fallback faces are picked and
    /// variable fallback faces are drawn at this weight, so a primary face
    /// that lacks the weight doesn't hold its fallbacks back.
    requested_weight: cosmic_text::Weight,
    /// The face's weight axis, if it has one, so `weight` is applied to it.
    weight_axis: Option<WeightAxis>,
    /// The variation coordinates `weight` is drawn with; none for a face
    /// without a weight axis.
    coords: Vec<swash::NormalizedCoord>,
}

/// The normalized variation coordinates that draw `font` at `weight`.
fn coords_of(
    font: &CosmicTextFont,
    weight: cosmic_text::Weight,
    weight_axis: Option<WeightAxis>,
) -> Vec<swash::NormalizedCoord> {
    if weight_axis.is_none() {
        return Vec::new();
    }
    font.as_swash()
        .variations()
        .normalized_coords([(WGHT, weight.0 as f32)])
        .collect()
}

/// The weight axis of a variable font.
const WGHT: swash::Tag = swash::Tag::from_be_bytes(*b"wght");

/// The range of a variable face's weight axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WeightAxis {
    min: u16,
    max: u16,
}

impl WeightAxis {
    /// Reads `font`'s weight axis. A font whose axis is out of order is
    /// treated as having none, since font files are untrusted.
    fn of(font: swash::FontRef<'_>) -> Option<Self> {
        let axis = font.variations().find(|axis| axis.tag() == WGHT)?;
        let min = axis.min_value().round();
        let max = axis.max_value().round();
        if min > max {
            return None;
        }
        Some(Self {
            min: min as u16,
            max: max as u16,
        })
    }

    /// The weight on this axis closest to `weight`.
    fn clamp(self, weight: cosmic_text::Weight) -> cosmic_text::Weight {
        let Self { min, max } = self;
        cosmic_text::Weight(weight.0.clamp(min, max))
    }
}

/// The weight the caller asked for, as cosmic-text stores weights, within the
/// 1 to 1000 OpenType allows, so a weight from outside that range can't load
/// a font of its own.
fn cosmic_weight(weight: gpui::FontWeight) -> cosmic_text::Weight {
    cosmic_text::Weight(weight.0.round().clamp(1., 1000.) as u16)
}

struct FontMatchProperties {
    primary_family_name: SharedString,
    stretch: Stretch,
    style: Style,
    weight: Weight,
    fallback_weight: Weight,
    features: CosmicFontFeatures,
    fallback_chain: Arc<[(FontId, SharedString)]>,
}

impl FontMatchProperties {
    fn attributes<'a>(&'a self, font_id: FontId, family_name: &'a str) -> Attrs<'a> {
        Attrs::new()
            .metadata(font_id.0)
            .family(Family::Name(family_name))
            .stretch(self.stretch)
            .style(self.style)
            .weight(self.weight)
            .font_features(self.features.clone())
    }
}

impl CosmicTextSystem {
    /// Returns the selected face's weight and style, which may differ from the request.
    pub fn font_weight_and_style(
        &self,
        font_id: FontId,
    ) -> Result<(gpui::FontWeight, gpui::FontStyle)> {
        let state = self.0.read();
        let font = state
            .loaded_fonts
            .get(font_id.0)
            .context("invalid font ID")?;
        let face = state
            .font_system
            .db()
            .face(font.font.id())
            .context("font face not found")?;
        let style = match face.style {
            cosmic_text::Style::Normal => gpui::FontStyle::Normal,
            cosmic_text::Style::Italic => gpui::FontStyle::Italic,
            cosmic_text::Style::Oblique => gpui::FontStyle::Oblique,
        };
        Ok((gpui::FontWeight(font.weight.0 as f32), style))
    }

    /// Builds reports for unresolved source indices after an outer text system
    /// has applied its own fallback.
    pub fn missing_glyphs(
        &self,
        text: &str,
        font_runs: &[FontRun],
        missing_text_indices: impl IntoIterator<Item = usize>,
    ) -> Vec<MissingGlyph> {
        self.0
            .read()
            .missing_glyphs(text, font_runs, missing_text_indices)
    }

    pub fn new(system_font_fallback: &str) -> Self {
        let font_system = FontSystem::new();

        Self(RwLock::new(CosmicTextSystemState {
            system_rendering_mode: SystemTextRenderingMode::default(),
            font_system,
            scratch: ShapeBuffer::default(),
            swash_scale_context: ScaleContext::new(),
            pending_glyph_image: None,
            loaded_fonts: Vec::new(),
            loaded_font_ids_by_key: FxHashMap::default(),
            font_ids_by_cosmic_id: FxHashMap::default(),
            font_ids_by_family_cache: FxHashMap::default(),
            system_font_fallback: system_font_fallback.to_string(),
            missing_glyph_sink: None,
        }))
    }

    pub fn new_without_system_fonts(system_font_fallback: &str) -> Self {
        let font_system = FontSystem::new_with_locale_and_db(
            "en-US".to_string(),
            cosmic_text::fontdb::Database::new(),
        );

        Self(RwLock::new(CosmicTextSystemState {
            system_rendering_mode: SystemTextRenderingMode::default(),
            font_system,
            scratch: ShapeBuffer::default(),
            swash_scale_context: ScaleContext::new(),
            pending_glyph_image: None,
            loaded_fonts: Vec::new(),
            loaded_font_ids_by_key: FxHashMap::default(),
            font_ids_by_cosmic_id: FxHashMap::default(),
            font_ids_by_family_cache: FxHashMap::default(),
            system_font_fallback: system_font_fallback.to_string(),
            missing_glyph_sink: None,
        }))
    }

    /// Sets the desktop's preferred antialiasing, which text with
    /// [`TextRenderingMode::PlatformDefault`] uses.
    ///
    /// Returns whether the preference changed, in which case windows must repaint their text.
    pub fn set_system_rendering_mode(&self, mode: SystemTextRenderingMode) -> bool {
        let mut state = self.0.write();
        std::mem::replace(&mut state.system_rendering_mode, mode) != mode
    }
}

impl PlatformTextSystem for CosmicTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.0.write().add_fonts(fonts)
    }

    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        self.0.write().missing_glyph_sink = sink;
    }

    fn all_font_names(&self) -> Vec<String> {
        let mut result = self
            .0
            .read()
            .font_system
            .db()
            .faces()
            .filter_map(|face| face.families.first().map(|family| family.0.clone()))
            .collect_vec();
        result.sort_unstable();
        result.dedup();
        result
    }

    fn generic_font_family(&self, family: GenericFontFamily) -> Option<SharedString> {
        let state = self.0.read();
        let db = state.font_system.db();
        let generic = match family {
            GenericFontFamily::Serif => Family::Serif,
            GenericFontFamily::SansSerif => Family::SansSerif,
            GenericFontFamily::Monospace => Family::Monospace,
            GenericFontFamily::Cursive => Family::Cursive,
            GenericFontFamily::Fantasy => Family::Fantasy,
        };
        let mapped = db.family_name(&generic);
        let available = |name| {
            db.faces().any(|face| {
                (generic != Family::Monospace || face.monospaced)
                    && face.families.iter().any(|(family, _)| family == name)
            })
        };
        if available(mapped) {
            return Some(mapped.to_owned().into());
        }
        match generic {
            Family::Monospace => db
                .faces()
                .filter(|face| face.monospaced)
                .find_map(|face| face.families.first())
                .map(|(name, _)| name.clone().into()),
            Family::SansSerif if available(state.system_font_fallback.as_str()) => {
                Some(state.system_font_fallback.clone().into())
            }
            Family::Name(_)
            | Family::Serif
            | Family::SansSerif
            | Family::Cursive
            | Family::Fantasy => None,
        }
    }

    fn font_id(&self, font: &Font) -> Result<FontId> {
        let mut state = self.0.write();
        let key = FontKey::new(
            font.family.clone(),
            font.features.clone(),
            font.fallbacks.clone(),
        );
        let candidates = if let Some(font_ids) = state.font_ids_by_family_cache.get(&key) {
            font_ids.as_slice()
        } else {
            let font_ids =
                state.load_family(&font.family, &font.features, font.fallbacks.as_ref())?;
            state.font_ids_by_family_cache.insert(key.clone(), font_ids);
            state.font_ids_by_family_cache[&key].as_ref()
        };

        let candidates: SmallVec<[FontId; 4]> = candidates
            .iter()
            .copied()
            .filter(|&font_id| state.can_be_primary(font_id))
            .collect();
        let ix = find_best_match(font, &candidates, &state)?;
        let font_id = candidates[ix];

        state.instance_for_weight(font_id, key, font.weight)
    }

    fn prewarm_fonts(&self, font_ids: &[FontId]) {
        self.0.write().prewarm_fonts(font_ids);
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        let mut state = self.0.write();
        let loaded = state.loaded_font(font_id);
        let metrics = loaded.font.as_swash().metrics(&loaded.coords);
        let bounding_box = match loaded.font.metrics().bounds {
            Some(b) if b.x_min < b.x_max && b.y_min < b.y_max => {
                Bounds::from_corners(point(b.x_min, b.y_min), point(b.x_max, b.y_max))
            }
            Some(_) | None => Bounds {
                origin: point(0., -metrics.descent),
                size: size(metrics.max_width, metrics.ascent + metrics.descent),
            },
        };
        // OS/2 tables before version 2 have no cap or x height, and swash reports 0. OpenType
        // defines them as the heights of "H" and "x", so measure those instead.
        let mut height_of = |declared: f32, ch| {
            if declared == 0. {
                state.outline_top(font_id, ch).unwrap_or(0.)
            } else {
                declared
            }
        };
        let cap_height = height_of(metrics.cap_height, 'H');
        let x_height = height_of(metrics.x_height, 'x');

        FontMetrics {
            units_per_em: metrics.units_per_em as u32,
            ascent: metrics.ascent,
            descent: -metrics.descent,
            line_gap: metrics.leading,
            underline_position: metrics.underline_offset,
            underline_thickness: metrics.stroke_size,
            cap_height,
            x_height,
            bounding_box,
        }
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        let state = &mut *self.0.write();
        let loaded = &state.loaded_fonts[font_id.0];
        let mut scaler = state
            .swash_scale_context
            .builder(loaded.font.as_swash())
            .normalized_coords(&loaded.coords)
            .build();
        let glyph = u16::try_from(glyph_id.0)?;
        let outline = scaler
            .scale_color_outline(glyph)
            .or_else(|| scaler.scale_outline(glyph))
            .context("glyph has no scalable outline")?;
        let bounds = outline.bounds();
        Ok(Bounds::from_corners(
            point(bounds.min.x, bounds.min.y),
            point(bounds.max.x, bounds.max.y),
        ))
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        self.0.read().advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.0.read().glyph_for_char(font_id, ch)
    }

    fn font_data(&self, font_id: FontId) -> Option<FontData> {
        let state = self.0.read();
        let font = state.loaded_fonts.get(font_id.0)?.font.as_peniko();
        let cosmic_text::PenikoFont { data, index } = font;
        let (data, _) = data.into_raw_parts();
        Some(FontData { data, index })
    }

    fn fallback_font(
        &self,
        font_id: FontId,
        character: char,
        excluded: &[FontId],
    ) -> Option<FontId> {
        self.0.write().fallback_font(font_id, character, excluded)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        self.0.write().raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        self.0.write().rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        let mut state = self.0.write();
        let layout = state.layout_line(text, font_size, runs);
        let report = state.missing_glyph_report(text, runs, &layout);
        drop(state);
        if let Some((sink, missing_glyphs)) = report {
            sink.report(missing_glyphs);
        }
        layout
    }

    fn recommended_rendering_mode(
        &self,
        _font_id: FontId,
        _font_size: Pixels,
    ) -> TextRenderingMode {
        self.0.read().system_rendering_mode.into()
    }
}

impl CosmicTextSystemState {
    /// Whether a face can be a primary font. The editor measures layout with the width of 'm'
    /// and would panic without it. Faces without one, such as Arabic, Devanagari and emoji
    /// fonts, still serve as fallback fonts.
    fn can_be_primary(&self, font_id: FontId) -> bool {
        // HACK: To let the storybook run and render Windows caption icons. We should actually do better font fallback.
        let allowed_bad_font_names = [
            "SegoeFluentIcons", // NOTE: Segoe fluent icons postscript name is inconsistent
            "Segoe Fluent Icons",
        ];
        let LoadedFont { font, charmap, .. } = self.loaded_font(font_id);
        charmap.and_then(|charmap| charmap.map(font, 'm')).is_some()
            || self.font_system.db().face(font.id()).is_some_and(|face| {
                allowed_bad_font_names.contains(&face.post_script_name.as_str())
            })
    }

    fn loaded_font(&self, font_id: FontId) -> &LoadedFont {
        &self.loaded_fonts[font_id.0]
    }

    fn outline_top(&mut self, font_id: FontId, ch: char) -> Option<f32> {
        let glyph = u16::try_from(self.glyph_for_char(font_id, ch)?.0).ok()?;
        let loaded = &self.loaded_fonts[font_id.0];
        let mut scaler = self
            .swash_scale_context
            .builder(loaded.font.as_swash())
            .normalized_coords(&loaded.coords)
            .build();
        Some(scaler.scale_outline(glyph)?.bounds().max.y)
    }

    fn font_match_properties(&self, font_id: FontId) -> Option<FontMatchProperties> {
        let loaded_font = self.loaded_fonts.get(font_id.0)?;
        let Some(face) = self.font_system.db().face(loaded_font.font.id()) else {
            log::warn!("font face not found in database for font_id {:?}", font_id);
            return None;
        };
        let Some(first_family) = face.families.first() else {
            log::warn!("font face has no family names for font_id {:?}", font_id);
            return None;
        };

        Some(FontMatchProperties {
            primary_family_name: first_family.0.clone().into(),
            stretch: face.stretch,
            style: face.style,
            weight: loaded_font.weight,
            fallback_weight: loaded_font.requested_weight,
            features: loaded_font.features.clone(),
            fallback_chain: Arc::clone(&loaded_font.user_fallback_chain),
        })
    }

    fn fallback_font(
        &mut self,
        font_id: FontId,
        character: char,
        excluded: &[FontId],
    ) -> Option<FontId> {
        let properties = self.font_match_properties(font_id)?;
        let excluded_faces: SmallVec<[_; 4]> = std::iter::once(font_id)
            .chain(excluded.iter().copied())
            .filter_map(|id| self.loaded_fonts.get(id.0))
            .map(|face| face.font.id())
            .collect();

        for &(fallback_id, ref family) in &*properties.fallback_chain {
            let loaded = self.loaded_font(fallback_id);
            let face_id = loaded.font.id();
            if excluded_faces.contains(&face_id)
                || !charmap_covers(&self.loaded_fonts, fallback_id, character)
            {
                continue;
            }
            let weight = self
                .fallback_attributes(&properties, fallback_id, family)
                .weight;
            if loaded.weight == weight {
                return Some(fallback_id);
            }
            if let std::result::Result::Ok(fallback_id) =
                self.font_id_for_cosmic_id(face_id, weight)
            {
                return Some(fallback_id);
            }
        }

        let attrs = properties.attributes(font_id, &properties.primary_family_name);
        let matches = self.font_system.get_font_matches(&attrs);
        let default_families = [&attrs.family];
        let scripts = match character.script() {
            Script::Common | Script::Inherited | Script::Latin | Script::Unknown => None,
            script => Some(script),
        };
        let mut utf8 = [0; 4];
        let mut candidates = FontFallbackIter::new(
            &mut self.font_system,
            &matches,
            &default_families,
            scripts.as_slice(),
            character.encode_utf8(&mut utf8),
            attrs.weight,
        );
        let candidate = candidates.find(|font| {
            !excluded_faces.contains(&font.id())
                && Charmap::of(font.data(), font.as_peniko().index)
                    .is_some_and(|charmap| charmap.map(font, character).is_some())
        })?;
        self.font_id_for_cosmic_id(candidate.id(), attrs.weight)
            .ok()
    }

    fn prewarm_fonts(&mut self, font_ids: &[FontId]) {
        for &font_id in font_ids {
            let Some(properties) = self.font_match_properties(font_id) else {
                continue;
            };
            let primary_attributes =
                properties.attributes(font_id, &properties.primary_family_name);
            self.font_system.get_font_matches(&primary_attributes);

            for (fallback_id, fallback_name) in &*properties.fallback_chain {
                let fallback_attributes =
                    self.fallback_attributes(&properties, *fallback_id, fallback_name);
                self.font_system.get_font_matches(&fallback_attributes);
            }
        }
    }

    #[profiling::function]
    fn add_fonts(&mut self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.font_ids_by_family_cache.clear();
        let db = self.font_system.db_mut();
        for bytes in fonts {
            db.load_font_source(cosmic_text::fontdb::Source::Binary(Arc::new(bytes)));
        }
        Ok(())
    }

    #[profiling::function]
    fn load_family(
        &mut self,
        name: &str,
        features: &FontFeatures,
        fallbacks: Option<&FontFallbacks>,
    ) -> Result<SmallVec<[FontId; 4]>> {
        let loaded_font_key = FontKey::new(
            SharedString::from(name.to_owned()),
            features.clone(),
            fallbacks.cloned(),
        );

        // recurse with `fallbacks = None` so a fallback family cannot pull in
        // another chain. missing fallback families are dropped so a typo in
        // settings still lets the primary family load.
        let fallback_families: Vec<SmallVec<[(FontId, SharedString); 4]>> = match fallbacks {
            Some(fallbacks) if !fallbacks.fallback_list().is_empty() => {
                let mut fallback_families = Vec::new();
                for fallback_name in fallbacks.fallback_list() {
                    let fb_key = FontKey::new(
                        SharedString::from(fallback_name.clone()),
                        features.clone(),
                        None,
                    );
                    let fb_ids = if let Some(cached) = self.font_ids_by_family_cache.get(&fb_key) {
                        cached.clone()
                    } else {
                        let loaded = self.load_family(fallback_name, features, None)?;
                        self.font_ids_by_family_cache.insert(fb_key, loaded.clone());
                        loaded
                    };
                    let mut faces = SmallVec::new();
                    for fb_id in fb_ids {
                        let db_id = self.loaded_fonts[fb_id.0].font.id();
                        if let Some(face) = self.font_system.db().face(db_id)
                            && let Some(family) = face.families.first()
                        {
                            faces.push((fb_id, SharedString::from(family.0.clone())));
                        }
                    }
                    fallback_families.push(faces);
                }
                fallback_families
            }
            _ => Vec::new(),
        };

        let name = gpui::font_name_with_fallbacks(name, &self.system_font_fallback);

        let families = self
            .font_system
            .db()
            .faces()
            .filter(|face| face.families.iter().any(|family| *name == family.0))
            .map(|face| face.id)
            .collect::<SmallVec<[_; 4]>>();

        // Load a variable face once per named instance weight, so that
        // asking for bold picks the Bold instance instead of drawing the
        // default instance for every weight.
        let families = families
            .into_iter()
            .flat_map(|id| self.weights_of(id).into_iter().map(move |w| (id, w)))
            .collect::<SmallVec<[_; 4]>>();

        let cosmic_features = cosmic_font_features(features);

        let mut loaded_font_ids = SmallVec::new();
        for (database_id, (weight, weight_axis)) in families {
            let key = LoadedFontKey {
                database_id,
                font: loaded_font_key.clone(),
                weight: weight.0,
                requested_weight: weight.0,
            };
            let user_fallback_chain = self.fallback_chain_for_face(
                fallback_families.iter().map(|faces| faces.as_slice()),
                database_id,
                weight,
            );
            if let Some(&font_id) = self.loaded_font_ids_by_key.get(&key) {
                self.loaded_fonts[font_id.0].user_fallback_chain = user_fallback_chain;
                loaded_font_ids.push(font_id);
                continue;
            }

            let font = self
                .font_system
                .get_font(
                    database_id,
                    if weight_axis.is_some() {
                        weight
                    } else {
                        cosmic_text::Weight::NORMAL
                    },
                )
                .context("Could not load font")?;

            let font_id = FontId(self.loaded_fonts.len());
            loaded_font_ids.push(font_id);
            let coords = coords_of(&font, weight, weight_axis);
            self.loaded_fonts.push(LoadedFont {
                font,
                features: cosmic_features.clone(),
                face_info: font_face_info(self.font_system.db(), database_id),
                charmap: charmap_of(self.font_system.db(), database_id),
                user_fallback_chain,
                weight,
                requested_weight: weight,
                weight_axis,
                coords,
            });
            self.loaded_font_ids_by_key.insert(key, font_id);
        }

        Ok(loaded_font_ids)
    }

    /// Returns `font_id` drawn at `requested_weight` where its weight axis
    /// allows, with its fallback faces picked for `requested_weight`.
    ///
    /// `find_best_match` only chooses among the loaded faces and named
    /// instances, so a weight between two instances, or any weight of a
    /// variable face without named instances, needs a font of its own. So
    /// does a weight the primary family lacks when it has fallbacks, whose
    /// faces may have it.
    fn instance_for_weight(
        &mut self,
        font_id: FontId,
        font_key: FontKey,
        requested_weight: gpui::FontWeight,
    ) -> Result<FontId> {
        let requested_weight = cosmic_weight(requested_weight);
        let LoadedFont {
            font,
            features,
            face_info,
            charmap,
            user_fallback_chain,
            weight: loaded_weight,
            requested_weight: loaded_requested_weight,
            weight_axis,
            coords,
        } = self.loaded_font(font_id);
        let weight = weight_axis.map_or(*loaded_weight, |axis| axis.clamp(requested_weight));
        let requested_weight = if user_fallback_chain.is_empty() {
            weight
        } else {
            requested_weight
        };
        if weight == *loaded_weight && requested_weight == *loaded_requested_weight {
            return Ok(font_id);
        }

        let database_id = font.id();
        let user_fallback_chain = self.fallback_chain_for_face(
            user_fallback_chain.chunk_by(|(_, family), (_, next_family)| family == next_family),
            database_id,
            requested_weight,
        );
        let key = LoadedFontKey {
            database_id,
            font: font_key,
            weight: weight.0,
            requested_weight: requested_weight.0,
        };
        if let Some(&instance_id) = self.loaded_font_ids_by_key.get(&key) {
            self.loaded_fonts[instance_id.0].user_fallback_chain = user_fallback_chain;
            return Ok(instance_id);
        }

        let weight_axis = *weight_axis;
        let features = features.clone();
        let face_info = face_info.clone();
        let charmap = *charmap;
        let (font, coords) = if weight == *loaded_weight {
            (Arc::clone(font), coords.clone())
        } else {
            let font = self
                .font_system
                .get_font(database_id, weight)
                .context("could not load font at the requested weight")?;
            let coords = coords_of(&font, weight, weight_axis);
            (font, coords)
        };
        let instance_id = FontId(self.loaded_fonts.len());
        self.loaded_fonts.push(LoadedFont {
            font,
            features,
            face_info,
            charmap,
            user_fallback_chain,
            weight,
            requested_weight,
            weight_axis,
            coords,
        });
        self.loaded_font_ids_by_key.insert(key, instance_id);
        Ok(instance_id)
    }

    /// The fallback chain of a primary face: each family's faces in turn,
    /// those matching the face's style first, then those closest to `weight`.
    fn fallback_chain_for_face<'a>(
        &self,
        fallback_families: impl IntoIterator<Item = &'a [(FontId, SharedString)]>,
        database_id: cosmic_text::fontdb::ID,
        weight: cosmic_text::Weight,
    ) -> Arc<[(FontId, SharedString)]> {
        let db = self.font_system.db();
        let style = db.face(database_id).map(|face| face.style);
        fallback_families
            .into_iter()
            .flat_map(|faces| {
                let mut faces = faces.to_vec();
                faces.sort_by_key(|(font_id, _)| {
                    let loaded = &self.loaded_fonts[font_id.0];
                    let face_style = db.face(loaded.font.id()).map(|face| face.style);
                    (face_style != style, loaded.weight.0.abs_diff(weight.0))
                });
                faces
            })
            .collect()
    }

    /// Attributes that select the fallback face `font_id` itself, rather than
    /// the face of its family closest to the primary font. A variable
    /// fallback face is drawn at the requested weight where its axis allows.
    fn fallback_attributes<'a>(
        &self,
        properties: &'a FontMatchProperties,
        font_id: FontId,
        family_name: &'a str,
    ) -> Attrs<'a> {
        let loaded = self.loaded_font(font_id);
        let style = self
            .font_system
            .db()
            .face(loaded.font.id())
            .map_or(properties.style, |face| face.style);
        properties
            .attributes(font_id, family_name)
            .weight(
                loaded
                    .weight_axis
                    .map_or(loaded.weight, |axis| axis.clamp(properties.fallback_weight)),
            )
            .style(style)
    }

    /// Returns the weights to load a face at, and its weight axis if it has
    /// one: the weights of a variable face's named instances, or the face's
    /// own weight.
    fn weights_of(
        &mut self,
        id: cosmic_text::fontdb::ID,
    ) -> SmallVec<[(cosmic_text::Weight, Option<WeightAxis>); 4]> {
        let own = self
            .font_system
            .db()
            .face(id)
            .map_or(cosmic_text::Weight::NORMAL, |face| face.weight);
        let mut weights: SmallVec<[(cosmic_text::Weight, Option<WeightAxis>); 4]> = SmallVec::new();
        if let Some(font) = self.font_system.get_font(id, cosmic_text::Weight::NORMAL) {
            let font = font.as_swash();
            if let Some(weight_axis) = WeightAxis::of(font)
                && let Some(axis) = font.variations().position(|axis| axis.tag() == WGHT)
            {
                for instance in font.instances() {
                    if let Some(value) = instance.values().nth(axis) {
                        let weight = cosmic_text::Weight(value.round() as u16);
                        weights.push((weight_axis.clamp(weight), Some(weight_axis)));
                    }
                }
                if weights.is_empty() {
                    weights.push((weight_axis.clamp(own), Some(weight_axis)));
                }
                weights.sort_by_key(|(weight, _)| weight.0);
                weights.dedup();
                return weights;
            }
        }
        weights.push((own, None));
        weights
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        let loaded = self.loaded_font(font_id);
        let glyph_metrics = loaded.font.as_swash().glyph_metrics(&loaded.coords);
        Ok(Size {
            width: glyph_metrics.advance_width(glyph_id.0 as u16),
            height: glyph_metrics.advance_height(glyph_id.0 as u16),
        })
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        let LoadedFont { font, charmap, .. } = self.loaded_font(font_id);
        charmap.and_then(|charmap| charmap.map(font, ch))
    }

    fn raster_bounds(&mut self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        let Some(image) = self.render_glyph_image(params)? else {
            return Ok(Bounds::default());
        };
        let bounds = Bounds {
            origin: point(image.placement.left.into(), (-image.placement.top).into()),
            size: size(image.placement.width.into(), image.placement.height.into()),
        };
        if !bounds.is_zero() {
            self.pending_glyph_image = Some((params.clone(), image));
        }
        Ok(bounds)
    }

    #[profiling::function]
    fn rasterize_glyph(
        &mut self,
        params: &RenderGlyphParams,
        glyph_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        if glyph_bounds.size.width.0 == 0 || glyph_bounds.size.height.0 == 0 {
            anyhow::bail!("glyph bounds are empty");
        }

        let mut image = match self.pending_glyph_image.take_if(|(key, _)| key == params) {
            Some((_, image)) => image,
            None => self
                .render_glyph_image(params)?
                .context("no glyph image for nonempty raster bounds")?,
        };
        let bitmap_size = glyph_bounds.size;
        match image.content {
            swash::scale::image::Content::Color | swash::scale::image::Content::SubpixelMask => {
                // Convert from RGBA to BGRA.
                for pixel in image.data.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                Ok((bitmap_size, image.data))
            }
            swash::scale::image::Content::Mask => {
                if params.is_emoji {
                    // Only reached when swash fell back to the plain outline for a glyph sent
                    // to the BGRA polychrome atlas; emoji drawn in color are `Content::Color`.
                    // Draw it black, as DirectWrite does.
                    let expanded = image.data.iter().flat_map(|&a| [0, 0, 0, a]).collect();
                    Ok((bitmap_size, expanded))
                } else if params.subpixel_rendering {
                    // We must always return RGBA data when subpixel rendering is requested.
                    let expanded = image.data.iter().flat_map(|&a| [a, a, a, a]).collect();
                    Ok((bitmap_size, expanded))
                } else {
                    Ok((bitmap_size, image.data))
                }
            }
        }
    }

    fn render_glyph_image(
        &mut self,
        params: &RenderGlyphParams,
    ) -> Result<Option<swash::scale::image::Image>> {
        let loaded_font = &self.loaded_fonts[params.font_id.0];
        let font_ref = loaded_font.font.as_swash();
        let pixel_size = f32::from(params.font_size);

        let subpixel_offset = glyph_subpixel_offset(params);

        let glyph_id: u16 = params.glyph_id.0.try_into()?;
        if params.is_emoji
            && let Some(image) = self.render_colr_v1_image(params, glyph_id, subpixel_offset)
        {
            return Ok(Some(image));
        }

        let mut scaler = self
            .swash_scale_context
            .builder(font_ref)
            .size(pixel_size * params.scale_factor)
            .hint(true)
            .normalized_coords(&loaded_font.coords)
            .build();

        let sources: &[Source] = if params.is_emoji {
            &[
                Source::ColorOutline(0),
                Source::ColorBitmap(StrikeWith::BestFit),
                Source::Outline,
            ]
        } else {
            &[Source::Bitmap(StrikeWith::ExactSize), Source::Outline]
        };

        let mut renderer = Render::new(sources);
        if params.subpixel_rendering {
            // There seems to be a bug in Swash where the B and R values are swapped.
            renderer
                .format(Format::subpixel_bgra())
                .offset(subpixel_offset);
        } else {
            renderer.format(Format::Alpha).offset(subpixel_offset);
        }

        Ok(renderer.render(&mut scaler, glyph_id))
    }

    fn render_colr_v1_image(
        &self,
        params: &RenderGlyphParams,
        glyph_id: u16,
        subpixel_offset: Vector,
    ) -> Option<swash::scale::image::Image> {
        let loaded_font = self.loaded_fonts.get(params.font_id.0)?;
        let face_index = self.font_system.db().face(loaded_font.font.id())?.index;
        let image = paneflow_colrv1::render_colr_v1_glyph(
            loaded_font.font.data(),
            face_index,
            glyph_id.into(),
            f32::from(params.font_size) * params.scale_factor,
            (subpixel_offset.x, subpixel_offset.y),
        )?;
        Some(swash::scale::image::Image {
            source: Source::ColorOutline(0),
            content: swash::scale::image::Content::Color,
            placement: swash::zeno::Placement {
                left: image.placement.left,
                top: image.placement.top,
                width: image.placement.width,
                height: image.placement.height,
            },
            data: image.rgba,
        })
    }

    /// This is used when cosmic_text has chosen a fallback font instead of using the requested
    /// font, typically to handle some unicode characters. When this happens, `loaded_fonts` may not
    /// yet have an entry for this fallback font, and so one is added.
    ///
    /// Note that callers shouldn't use this `FontId` somewhere that will retrieve the corresponding
    /// `LoadedFont.features`, as it will have an arbitrarily chosen or empty value. The only
    /// current use of this field is for the *input* of `layout_line`, and so it's fine to use
    /// `font_id_for_cosmic_id` when computing the *output* of `layout_line`.
    fn font_id_for_cosmic_id(
        &mut self,
        id: cosmic_text::fontdb::ID,
        weight: cosmic_text::Weight,
    ) -> Result<FontId> {
        // For a variable face, the font must match the weight the glyph was
        // shaped at. Results are cached, since fallback glyphs land here on
        // every layout.
        if let Some(&font_id) = self.font_ids_by_cosmic_id.get(&(id, weight.0)) {
            return Ok(font_id);
        }
        if let Some(ix) = self.loaded_fonts.iter().position(|loaded_font| {
            loaded_font.font.id() == id
                && (loaded_font.weight_axis.is_none() || loaded_font.weight == weight)
        }) {
            self.font_ids_by_cosmic_id
                .insert((id, weight.0), FontId(ix));
            Ok(FontId(ix))
        } else {
            let asked = weight;
            let weight_axis = self
                .weights_of(id)
                .iter()
                .find_map(|(_, weight_axis)| *weight_axis);
            let weight = if weight_axis.is_some() {
                weight
            } else {
                cosmic_text::Weight::NORMAL
            };
            let font = self
                .font_system
                .get_font(id, weight)
                .context("failed to get fallback font from cosmic-text font system")?;
            let face_weight = self
                .font_system
                .db()
                .face(id)
                .context("fallback font face not found in cosmic-text database")?
                .weight;

            let font_id = FontId(self.loaded_fonts.len());
            let weight = if weight_axis.is_some() {
                weight
            } else {
                face_weight
            };
            let coords = coords_of(&font, weight, weight_axis);
            self.loaded_fonts.push(LoadedFont {
                font,
                features: CosmicFontFeatures::new(),
                face_info: font_face_info(self.font_system.db(), id),
                charmap: charmap_of(self.font_system.db(), id),
                user_fallback_chain: Arc::from(Vec::new()),
                weight,
                requested_weight: weight,
                weight_axis,
                coords,
            });
            self.font_ids_by_cosmic_id.insert((id, asked.0), font_id);

            Ok(font_id)
        }
    }

    #[profiling::function]
    fn layout_line(&mut self, text: &str, font_size: Pixels, font_runs: &[FontRun]) -> LineLayout {
        if contains_paragraph_separator(text) {
            self.layout_line_with_separators(text, font_size, font_runs)
        } else {
            self.layout_line_no_separators(text, font_size, font_runs)
        }
    }

    fn layout_line_with_separators(
        &mut self,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> LineLayout {
        let mut layout = LineLayout {
            font_size,
            len: text.len(),
            ..Default::default()
        };
        let mut paragraph_start = 0;

        for (separator_start, separator) in text
            .char_indices()
            .filter(|(_, character)| is_paragraph_separator(*character))
        {
            let separator_end = separator_start + separator.len_utf8();
            self.shape_segment(
                text,
                paragraph_start..separator_start,
                font_size,
                font_runs,
                &mut layout,
            );
            self.shape_segment(
                text,
                separator_start..separator_end,
                font_size,
                font_runs,
                &mut layout,
            );
            paragraph_start = separator_end;
        }

        self.shape_segment(
            text,
            paragraph_start..text.len(),
            font_size,
            font_runs,
            &mut layout,
        );

        layout
    }

    fn shape_segment(
        &mut self,
        text: &str,
        range: Range<usize>,
        font_size: Pixels,
        font_runs: &[FontRun],
        layout: &mut LineLayout,
    ) {
        if range.is_empty() {
            return;
        }

        let segment_font_runs = clip_font_runs(font_runs, range.clone());
        let segment =
            self.layout_line_no_separators(&text[range.clone()], font_size, &segment_font_runs);

        for mut run in segment.runs {
            run.glyphs.translate(range.start, layout.width);
            if let Some(same_run) = layout
                .runs
                .last_mut()
                .filter(|last| last.font_id == run.font_id)
            {
                same_run.glyphs.append(&mut run.glyphs);
            } else {
                layout.runs.push(run);
            }
        }

        layout.width += segment.width;
        layout.ascent = layout.ascent.max(segment.ascent);
        layout.descent = layout.descent.max(segment.descent);
    }

    fn layout_line_no_separators(
        &mut self,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> LineLayout {
        // Without a run there may be no loaded font for the glyphs to refer to.
        if font_runs.is_empty() {
            return LineLayout {
                font_size,
                len: text.len(),
                ..Default::default()
            };
        }

        let mut attrs_list = AttrsList::new(&Attrs::new());
        let mut offs = 0;
        let mut max_ascent = 0.0f32;
        let mut max_descent = 0.0f32;
        let mut prev_font_id = None;
        for run in font_runs {
            let run_end = offs + run.len;

            if prev_font_id != Some(run.font_id) {
                prev_font_id = Some(run.font_id);
                let metrics = self.loaded_font(run.font_id).font.metrics();
                if metrics.units_per_em > 0 {
                    let upem = f32::from(metrics.units_per_em);
                    max_ascent = max_ascent.max(f32::from(font_size) * (metrics.ascent / upem));
                    max_descent = max_descent.max(f32::from(font_size) * (-metrics.descent / upem));
                }
            }

            let Some(properties) = self.font_match_properties(run.font_id) else {
                offs = run_end;
                continue;
            };

            let primary_attrs = properties.attributes(run.font_id, &properties.primary_family_name);
            let fallback_attrs: SmallVec<[Attrs<'_>; 4]> = properties
                .fallback_chain
                .iter()
                .map(|(font_id, family_name)| {
                    self.fallback_attributes(&properties, *font_id, family_name)
                })
                .collect();

            let spans = if properties.fallback_chain.is_empty() {
                let mut spans = SmallVec::<[RunSpan; 4]>::new();
                spans.push(RunSpan {
                    start: offs,
                    end: run_end,
                    slot: None,
                    font_id: run.font_id,
                });
                spans
            } else {
                let loaded_fonts = &self.loaded_fonts;
                let covers = |id: FontId, ch: char| charmap_covers(loaded_fonts, id, ch);
                compute_run_spans(
                    text,
                    offs,
                    run.len,
                    run.font_id,
                    &properties.fallback_chain,
                    &covers,
                )
            };

            for span in spans {
                let attrs = match span.slot {
                    None => &primary_attrs,
                    Some(ix) => &fallback_attrs[ix],
                };
                attrs_list.add_span(span.start..span.end, attrs);
            }
            offs = run_end;
        }

        let mut line = ShapeLine::new(
            &mut self.font_system,
            text,
            &attrs_list,
            cosmic_text::Shaping::Advanced,
            4,
        );
        let line_is_rtl = line.rtl;
        // Even a single partial span can split a word from the default attributes.
        if attrs_list
            .spans_iter()
            .next()
            .is_some_and(|(range, _)| *range != (0..text.len()))
        {
            order_runs_in_rtl_words(&mut line);
        }
        let mut layout_lines = Vec::with_capacity(1);
        line.layout_to_buffer(
            &mut self.scratch,
            f32::from(font_size),
            None, // We do our own wrapping
            cosmic_text::Wrap::None,
            Ellipsize::None,
            None,
            &mut layout_lines,
            None,
            cosmic_text::Hinting::Disabled,
        );

        let Some(mut layout) = layout_lines.pop() else {
            return LineLayout {
                font_size,
                width: Pixels::ZERO,
                ascent: max_ascent.into(),
                descent: max_descent.into(),
                runs: Vec::new(),
                len: text.len(),
            };
        };

        if line_is_rtl {
            // cosmic-text lays a right-to-left line out from its right edge, so
            // its glyphs come back in right-to-left order. GPUI's wrapping and
            // painting expect visual order, left to right, as DirectWrite and
            // Core Text return. Reverse the clusters, keeping each cluster's
            // glyphs in order.
            layout.glyphs.reverse();
            for cluster in layout.glyphs.chunk_by_mut(|a, b| a.start == b.start) {
                cluster.reverse();
            }
        }

        let mut runs: Vec<ShapedRun> = Vec::new();
        for glyph in &layout.glyphs {
            let mut font_id = FontId(glyph.metadata);
            let mut loaded_font = self.loaded_font(font_id);
            if loaded_font.font.id() != glyph.font_id
                || (loaded_font.weight_axis.is_some() && loaded_font.weight != glyph.font_weight)
            {
                match self.font_id_for_cosmic_id(glyph.font_id, glyph.font_weight) {
                    std::result::Result::Ok(resolved_id) => {
                        font_id = resolved_id;
                        loaded_font = self.loaded_font(font_id);
                    }
                    Err(error) => {
                        log::warn!(
                            "failed to resolve cosmic font id {:?}: {error:#}",
                            glyph.font_id
                        );
                        continue;
                    }
                }
            }
            let shaped_glyph = ShapedGlyph {
                id: GlyphId(glyph.glyph_id as u32),
                position: point(
                    (glyph.x + glyph.x_offset * f32::from(font_size)).into(),
                    (glyph.y - glyph.y_offset * f32::from(font_size)).into(),
                ),
                index: glyph.start,
                is_emoji: loaded_font
                    .face_info
                    .is_color_glyph(GlyphId(glyph.glyph_id.into())),
            };

            if let Some(last_run) = runs
                .last_mut()
                .filter(|last_run| last_run.font_id == font_id)
            {
                last_run.glyphs.push(shaped_glyph);
            } else {
                runs.push(ShapedRun {
                    font_id,
                    glyphs: gpui::ShapedGlyphs::from_vec(vec![shaped_glyph]),
                });
            }
        }

        let (ascent, descent) = if max_ascent > 0.0 || max_descent > 0.0 {
            (max_ascent, max_descent)
        } else {
            (layout.max_ascent, layout.max_descent)
        };

        LineLayout {
            font_size,
            width: layout.w.into(),
            ascent: ascent.into(),
            descent: descent.into(),
            runs,
            len: text.len(),
        }
    }

    /// The graphemes of `layout` that no font covers, which are shaped as the `.notdef` glyph, and
    /// the sink to report them to after unlocking this state. `None` if there is nothing to report.
    fn missing_glyph_report(
        &self,
        text: &str,
        font_runs: &[FontRun],
        layout: &LineLayout,
    ) -> Option<(Arc<dyn MissingGlyphSink>, Vec<MissingGlyph>)> {
        let sink = self.missing_glyph_sink.as_ref()?;
        let missing_text_indices = layout
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter())
            .filter(|glyph| glyph.id == GlyphId(0))
            .map(|glyph| glyph.index);
        let missing_glyphs = self.missing_glyphs(text, font_runs, missing_text_indices);
        (!missing_glyphs.is_empty()).then(|| (sink.clone(), missing_glyphs))
    }

    fn missing_glyphs(
        &self,
        text: &str,
        font_runs: &[FontRun],
        missing_text_indices: impl IntoIterator<Item = usize>,
    ) -> Vec<MissingGlyph> {
        MissingGlyph::for_text_indices(text, font_runs, missing_text_indices, |font_id| {
            self.fallback_font_class(font_id)
        })
    }

    fn fallback_font_class(&self, font_id: FontId) -> FallbackFontClass {
        self.loaded_font(font_id).face_info.fallback_class()
    }
}

#[inline(always)]
fn is_paragraph_separator(character: char) -> bool {
    unicode_bidi::bidi_class(character) == unicode_bidi::BidiClass::B
}

fn contains_paragraph_separator(text: &str) -> bool {
    if text
        .bytes()
        .any(|byte| matches!(byte, b'\n' | b'\r' | 0x1c | 0x1d | 0x1e))
    {
        return true;
    }

    !text.is_ascii() && text.chars().any(is_paragraph_separator)
}

fn clip_font_runs(font_runs: &[FontRun], range: Range<usize>) -> SmallVec<[FontRun; 4]> {
    let mut clipped = SmallVec::new();
    let mut offs = 0;
    for run in font_runs {
        let run_start = offs;
        offs += run.len;
        if offs <= range.start {
            continue;
        }
        if run_start >= range.end {
            break;
        }
        let start = run_start.max(range.start);
        let end = offs.min(range.end);
        if start < end {
            clipped.push(FontRun {
                len: end - start,
                font_id: run.font_id,
            });
        }
    }
    clipped
}

#[cfg(feature = "font-kit")]
fn find_best_match(
    font: &Font,
    candidates: &[FontId],
    state: &CosmicTextSystemState,
) -> Result<usize> {
    let candidate_properties = candidates
        .iter()
        .map(|font_id| {
            let loaded = state.loaded_font(*font_id);
            let face_info = state
                .font_system
                .db()
                .face(loaded.font.id())
                .context("font face not found in database")?;
            let mut properties = face_info_into_properties(face_info);
            properties.weight = font_kit::properties::Weight(loaded.weight.0.into());
            Ok(properties)
        })
        .collect::<Result<SmallVec<[_; 4]>>>()?;

    let ix =
        font_kit::matching::find_best_match(&candidate_properties, &font_into_properties(font))
            .context("requested font family contains no font matching the other parameters")?;

    Ok(ix)
}

#[cfg(not(feature = "font-kit"))]
fn find_best_match(
    font: &Font,
    candidates: &[FontId],
    state: &CosmicTextSystemState,
) -> Result<usize> {
    if candidates.is_empty() {
        anyhow::bail!("requested font family contains no font matching the other parameters");
    }
    if candidates.len() == 1 {
        return Ok(0);
    }

    let target_weight = font.weight.0;
    let target_italic = matches!(
        font.style,
        gpui::FontStyle::Italic | gpui::FontStyle::Oblique
    );

    let mut best_index = 0;
    let mut best_score = u32::MAX;

    for (index, font_id) in candidates.iter().enumerate() {
        let database_id = state.loaded_font(*font_id).font.id();
        let face_info = state
            .font_system
            .db()
            .face(database_id)
            .context("font face not found in database")?;

        let is_italic = matches!(
            face_info.style,
            cosmic_text::Style::Italic | cosmic_text::Style::Oblique
        );
        let style_penalty: u32 = if is_italic == target_italic { 0 } else { 1000 };
        let weight = state.loaded_font(*font_id).weight;
        let weight_diff = (weight.0 as i32 - target_weight as i32).unsigned_abs();
        let score = style_penalty + weight_diff;

        if score < best_score {
            best_score = score;
            best_index = index;
        }
    }

    Ok(best_index)
}

/// one contiguous slice of a `FontRun` that maps to a single slot. `slot` is
/// `None` for the primary font and `Some(ix)` for `fallback_chain[ix]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RunSpan {
    start: usize,
    end: usize,
    slot: Option<usize>,
    font_id: FontId,
}

/// walks `text[run_offset..run_offset + run_len]` and groups codepoints into
/// spans. inheriting codepoints stay in the current span so shaping clusters
/// like emoji zwj sequences and combining marks are not torn apart.
fn compute_run_spans(
    text: &str,
    run_offset: usize,
    run_len: usize,
    primary: FontId,
    fallback_chain: &[(FontId, SharedString)],
    covers: &impl Fn(FontId, char) -> bool,
) -> SmallVec<[RunSpan; 4]> {
    let mut spans = SmallVec::new();
    let run_end = run_offset + run_len;
    if run_end <= run_offset {
        return spans;
    }
    if fallback_chain.is_empty() {
        spans.push(RunSpan {
            start: run_offset,
            end: run_end,
            slot: None,
            font_id: primary,
        });
        return spans;
    }
    let run_text = &text[run_offset..run_end];
    let mut span_start = run_offset;
    let mut span_slot: Option<usize> = None;
    let mut span_font_id = primary;
    for (grapheme_idx, grapheme) in run_text.grapheme_indices(true) {
        let abs = run_offset + grapheme_idx;
        let ch = grapheme.chars().next().unwrap_or('\0');
        let next_slot = pick_covering_slot(ch, span_slot, primary, fallback_chain, covers);
        if next_slot == span_slot {
            continue;
        }
        if abs > span_start {
            spans.push(RunSpan {
                start: span_start,
                end: abs,
                slot: span_slot,
                font_id: span_font_id,
            });
        }
        span_start = abs;
        span_slot = next_slot;
        span_font_id = slot_font_id(next_slot, primary, fallback_chain);
    }
    if span_start < run_end {
        spans.push(RunSpan {
            start: span_start,
            end: run_end,
            slot: span_slot,
            font_id: span_font_id,
        });
    }
    spans
}

fn slot_font_id(
    slot: Option<usize>,
    primary: FontId,
    fallback_chain: &[(FontId, SharedString)],
) -> FontId {
    match slot {
        None => primary,
        Some(ix) => fallback_chain[ix].0,
    }
}

fn pick_covering_slot(
    ch: char,
    current: Option<usize>,
    primary: FontId,
    fallback_chain: &[(FontId, SharedString)],
    covers: &impl Fn(FontId, char) -> bool,
) -> Option<usize> {
    if covers(primary, ch) {
        return None;
    }
    let current_id = slot_font_id(current, primary, fallback_chain);
    if covers(current_id, ch) {
        return current;
    }

    fallback_chain
        .iter()
        .position(|(fb_id, _)| covers(*fb_id, ch))
}

fn charmap_covers(loaded_fonts: &[LoadedFont], id: FontId, ch: char) -> bool {
    loaded_fonts
        .get(id.0)
        .is_some_and(|LoadedFont { font, charmap, .. }| {
            charmap.is_some_and(|charmap| charmap.map(font, ch).is_some())
        })
}

fn cosmic_font_features(features: &FontFeatures) -> CosmicFontFeatures {
    let mut result = CosmicFontFeatures::new();
    for &(tag, value) in features.tag_value_list() {
        result.set(cosmic_text::FeatureTag::new(&tag.to_bytes()), value);
    }
    result
}

#[cfg(feature = "font-kit")]
fn font_into_properties(font: &gpui::Font) -> font_kit::properties::Properties {
    font_kit::properties::Properties {
        style: match font.style {
            gpui::FontStyle::Normal => font_kit::properties::Style::Normal,
            gpui::FontStyle::Italic => font_kit::properties::Style::Italic,
            gpui::FontStyle::Oblique => font_kit::properties::Style::Oblique,
        },
        weight: font_kit::properties::Weight(font.weight.0),
        stretch: Default::default(),
    }
}

#[cfg(feature = "font-kit")]
fn face_info_into_properties(
    face_info: &cosmic_text::fontdb::FaceInfo,
) -> font_kit::properties::Properties {
    font_kit::properties::Properties {
        style: match face_info.style {
            cosmic_text::Style::Normal => font_kit::properties::Style::Normal,
            cosmic_text::Style::Italic => font_kit::properties::Style::Italic,
            cosmic_text::Style::Oblique => font_kit::properties::Style::Oblique,
        },
        weight: font_kit::properties::Weight(face_info.weight.0.into()),
        stretch: match face_info.stretch {
            cosmic_text::Stretch::Condensed => font_kit::properties::Stretch::CONDENSED,
            cosmic_text::Stretch::Expanded => font_kit::properties::Stretch::EXPANDED,
            cosmic_text::Stretch::ExtraCondensed => font_kit::properties::Stretch::EXTRA_CONDENSED,
            cosmic_text::Stretch::ExtraExpanded => font_kit::properties::Stretch::EXTRA_EXPANDED,
            cosmic_text::Stretch::Normal => font_kit::properties::Stretch::NORMAL,
            cosmic_text::Stretch::SemiCondensed => font_kit::properties::Stretch::SEMI_CONDENSED,
            cosmic_text::Stretch::SemiExpanded => font_kit::properties::Stretch::SEMI_EXPANDED,
            cosmic_text::Stretch::UltraCondensed => font_kit::properties::Stretch::ULTRA_CONDENSED,
            cosmic_text::Stretch::UltraExpanded => font_kit::properties::Stretch::ULTRA_EXPANDED,
        },
    }
}

/// The glyphs drawn in color: swash draws `COLR` version 0 layers, and `paneflow-colrv1` draws the
/// version 1 paint graphs that swash does not (<https://github.com/dfrg/swash/issues/21>).
const COLOR_GLYPH_SUPPORT: ColorGlyphSupport = ColorGlyphSupport {
    colr: ColrSupport::LayersAndPaintGraphs,
    bitmaps: ColorBitmapSupport::Drawn,
};

/// The `cmap` subtable a face maps characters to glyphs with: the one HarfRust shapes with.
///
/// Swash's charmap reads only formats 4 and 12, so it maps nothing in a face whose only
/// Unicode subtable is format 13, as in last-resort fonts that draw every character as one
/// glyph. See <https://github.com/dfrg/swash/issues/162>.
///
/// Skrifa's `Charmap` reads format 13 from version 0.50, but cosmic-text 0.19, and its main
/// branch, allow Skrifa 0.40 to 0.44. Once cosmic-text allows 0.50, replace this type with
/// Skrifa's `Charmap`.
#[derive(Clone, Copy, Debug)]
struct Charmap {
    face_index: u32,
    subtable_index: u16,
    encoding: CmapEncoding,
}

/// How a `cmap` subtable encodes characters.
#[derive(Clone, Copy, Debug)]
enum CmapEncoding {
    Unicode,
    /// A symbol font's subtable, which maps U+0000..=U+00FF at U+F000..=U+F0FF.
    Symbol,
}

impl Charmap {
    /// The subtable HarfRust picks for the face at `face_index` of `data`. Faces whose only
    /// subtable is a Mac Roman one map no characters.
    fn of(data: &[u8], face_index: u32) -> Option<Self> {
        let font = FontRef::from_index(data, face_index).ok()?;
        let (subtable_index, record, _) = font.cmap().ok()?.best_subtable()?;
        let encoding = match record.platform_id() {
            PlatformId::Macintosh => return None,
            _ if record.is_symbol() => CmapEncoding::Symbol,
            _ => CmapEncoding::Unicode,
        };
        Some(Self {
            face_index,
            subtable_index,
            encoding,
        })
    }

    /// The glyph `font` draws `character` with, if the subtable maps it.
    fn map(self, font: &CosmicTextFont, character: char) -> Option<GlyphId> {
        let Self {
            face_index,
            subtable_index,
            encoding,
        } = self;
        let font = FontRef::from_index(font.data(), face_index).ok()?;
        let cmap = font.cmap().ok()?;
        let subtable = cmap
            .encoding_records()
            .get(usize::from(subtable_index))?
            .subtable(cmap.offset_data())
            .ok()?;
        let code_point = u32::from(character);
        let glyph_id = subtable
            .map_codepoint(code_point)
            .or_else(|| match encoding {
                CmapEncoding::Symbol if code_point <= 0xFF => {
                    subtable.map_codepoint(0xF000 + code_point)
                }
                CmapEncoding::Symbol | CmapEncoding::Unicode => None,
            })?
            .to_u32();
        (glyph_id != 0).then_some(GlyphId(glyph_id))
    }
}

fn charmap_of(db: &cosmic_text::fontdb::Database, id: cosmic_text::fontdb::ID) -> Option<Charmap> {
    db.with_face_data(id, Charmap::of).flatten()
}

fn font_face_info(db: &cosmic_text::fontdb::Database, id: cosmic_text::fontdb::ID) -> FontFaceInfo {
    db.with_face_data(id, |data, face_index| {
        FontFaceInfo::from_font_data(data, face_index, COLOR_GLYPH_SUPPORT)
    })
    .unwrap_or_default()
}

/// cosmic-text 0.19 appends runs in source order even though each RTL run
/// is shaped in visual order. Repair this before layout assigns positions.
/// Remove this workaround once we use a version of cosmic-text that fixes
/// <https://github.com/pop-os/cosmic-text/issues/564>.
fn order_runs_in_rtl_words(line: &mut ShapeLine) {
    for span in &mut line.spans {
        if !span.level.is_rtl() {
            continue;
        }
        for word in &mut span.words {
            // ShapeSpan reverses each word on RTL lines. Restore that order
            // across runs, keeping glyphs with the same cluster start together.
            if line.rtl {
                word.glyphs.sort_by_key(|glyph| glyph.start);
            } else {
                word.glyphs
                    .sort_by_key(|glyph| std::cmp::Reverse(glyph.start));
            }
        }
    }
}

fn glyph_subpixel_offset(params: &RenderGlyphParams) -> Vector {
    // `subpixel_variant` is quantized in device pixels, and swash rasterizes at
    // `font_size * scale_factor`, so the offset must not be scaled again.
    Vector::new(
        params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32,
        params.subpixel_variant.y as f32 / SUBPIXEL_VARIANTS_Y as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn all_font_names_tracks_available_families() -> Result<()> {
        let text_system = gpui::TextSystem::new(Arc::new(
            CosmicTextSystem::new_without_system_fonts("IBM Plex Sans"),
        ));
        assert!(text_system.all_font_names().is_empty());

        text_system.add_fonts(vec![Cow::Borrowed(include_bytes!(
            "../../../assets/fonts/lilex/Lilex-Regular.ttf"
        ))])?;
        assert_eq!(text_system.all_font_names(), ["Lilex"]);

        text_system.add_fonts(vec![
            Cow::Borrowed(IBM_PLEX),
            Cow::Borrowed(include_bytes!("../../../assets/fonts/lilex/Lilex-Bold.ttf")),
        ])?;
        assert_eq!(text_system.all_font_names(), ["IBM Plex Sans", "Lilex"]);
        Ok(())
    }

    fn fid(i: usize) -> FontId {
        FontId(i)
    }

    fn chain(ids: &[usize]) -> SmallVec<[(FontId, SharedString); 4]> {
        ids.iter()
            .map(|&i| (fid(i), SharedString::from(format!("fb{i}"))))
            .collect()
    }

    fn span(start: usize, end: usize, slot: Option<usize>, font_id: FontId) -> RunSpan {
        RunSpan {
            start,
            end,
            slot,
            font_id,
        }
    }

    const IBM_PLEX: &[u8] =
        include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");
    const LILEX: &[u8] = include_bytes!("../../../assets/fonts/lilex/Lilex-Regular.ttf");

    #[test]
    fn generic_monospace_uses_an_available_monospace_family() -> Result<()> {
        let text_system = text_system()?;
        assert_eq!(
            text_system.generic_font_family(GenericFontFamily::Monospace),
            None
        );
        text_system.add_fonts(vec![Cow::Borrowed(LILEX)])?;
        assert_eq!(
            text_system.generic_font_family(GenericFontFamily::Monospace),
            Some("Lilex".into())
        );
        Ok(())
    }

    #[test]
    fn fallback_font_prefers_configured_faces_and_skips_exclusions() -> Result<()> {
        const COLOR_FONT: &[u8] = include_bytes!("../../gpui/test_fonts/GpuiTestColor.ttf");
        const FORMAT_13_FONT: &[u8] = include_bytes!("../../gpui/test_fonts/GpuiTestFormat13.ttf");
        let text_system = CosmicTextSystem::new_without_system_fonts("Lilex");
        text_system.add_fonts(vec![
            Cow::Borrowed(COLOR_FONT),
            Cow::Borrowed(LILEX),
            Cow::Borrowed(FORMAT_13_FONT),
        ])?;
        let primary = text_system.font_id(&Font {
            fallbacks: Some(FontFallbacks::from_fonts(vec![
                "GpuiTestFormat13".into(),
                "Lilex".into(),
            ])),
            ..gpui::font("GpuiTestColor")
        })?;
        let first = text_system.font_id(&gpui::font("GpuiTestFormat13"))?;
        let second = text_system.font_id(&gpui::font("Lilex"))?;
        assert_eq!(text_system.fallback_font(primary, 'b', &[]), Some(first));
        assert_eq!(
            text_system.fallback_font(primary, 'b', &[first]),
            Some(second)
        );
        assert_eq!(
            text_system.fallback_font(primary, 'b', &[first, second]),
            None
        );
        Ok(())
    }

    #[test]
    fn fallback_font_exports_the_selected_color_face() -> Result<()> {
        const COLOR_FONT: &[u8] = include_bytes!("../../gpui/test_fonts/GpuiTestColor.ttf");
        let text_system = CosmicTextSystem::new_without_system_fonts("Lilex");
        text_system.add_fonts(vec![Cow::Borrowed(COLOR_FONT), Cow::Borrowed(LILEX)])?;
        let primary = text_system.font_id(&gpui::font("Lilex"))?;
        let fallback = text_system
            .fallback_font(primary, 'A', &[])
            .context("no color fallback")?;
        assert_ne!(primary, fallback);
        assert!(text_system.glyph_for_char(fallback, 'A').is_some());
        assert!(
            text_system
                .fallback_font(primary, 'A', &[fallback])
                .is_none()
        );
        assert!(text_system.font_data(fid(usize::MAX)).is_none());

        let FontData { data, index } = text_system.font_data(fallback).context("no font data")?;
        drop(text_system);
        assert_eq!(index, 0);
        assert_eq!((*data).as_ref(), COLOR_FONT);
        Ok(())
    }

    /// Every code point of `Bidi_Class=B`, each of which starts a new bidi
    /// paragraph and so can split one line into mixed-direction paragraphs.
    const SEPARATORS: &[char] = &[
        '\u{000a}', '\u{000d}', '\u{001c}', '\u{001d}', '\u{001e}', '\u{0085}', '\u{2029}',
    ];

    fn text_system() -> Result<CosmicTextSystem> {
        let text_system = CosmicTextSystem::new_without_system_fonts("IBM Plex Sans");
        text_system.add_fonts(vec![Cow::Borrowed(IBM_PLEX)])?;
        Ok(text_system)
    }

    #[test]
    fn glyph_subpixel_offset_is_in_device_pixels() {
        let mut params = RenderGlyphParams {
            font_id: fid(0),
            glyph_id: GlyphId(0),
            font_size: gpui::px(16.0),
            subpixel_variant: point(2, 0),
            scale_factor: 1.0,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        assert_eq!(glyph_subpixel_offset(&params).x, 0.5);
        assert_eq!(glyph_subpixel_offset(&params).y, 0.0);

        params.subpixel_variant = point(3, 0);
        assert_eq!(glyph_subpixel_offset(&params).x, 0.75);

        params.subpixel_variant = point(2, 0);
        params.scale_factor = 2.0;
        assert_eq!(glyph_subpixel_offset(&params).x, 0.5);
        params.scale_factor = 0.0;
        assert_eq!(glyph_subpixel_offset(&params).x, 0.5);
    }

    #[test]
    fn font_bounds_match_unscaled_head_corners() -> Result<()> {
        let system = text_system()?;
        system.add_fonts(vec![Cow::Borrowed(LILEX)])?;
        for (family, min, max) in [
            ("IBM Plex Sans", point(-260., -245.), point(1241., 1119.)),
            ("Lilex", point(-1715., -372.), point(848., 1119.)),
        ] {
            let id = system.font_id(&gpui::font(family))?;
            assert_eq!(
                system.font_metrics(id).bounding_box,
                Bounds::from_corners(min, max)
            );
        }
        Ok(())
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn masked_lines_preserve_visible_ink() -> Result<()> {
        use gpui::{
            AppContext as _, ContentMask, Context, FontStyle, FontWeight, IntoElement, Render,
            Styled as _, TextAlign, TextRun, Window, black, canvas, font, px,
        };

        struct Sample;
        impl Render for Sample {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                canvas(
                    |_, _, _| (),
                    |_, _, window, cx| {
                        let italic = Font {
                            style: FontStyle::Italic,
                            ..font("IBM Plex Sans")
                        };
                        let bold = Font {
                            weight: FontWeight::BOLD,
                            ..font("GpuiTestVariable")
                        };
                        let regular = font("IBM Plex Sans");
                        for (font, text, y, height, x_clip, y_clip) in [
                            (italic, "j", 10., 50., 20.0..60., 10.0..70.),
                            (bold, "l", 80., 50., 68.0..70., 80.0..140.),
                            (regular, "p", 150., 160., 20.0..120., 225.0..295.),
                        ] {
                            let run = TextRun {
                                font,
                                len: 1,
                                color: black(),
                                ..Default::default()
                            };
                            let line =
                                window
                                    .text_system()
                                    .shape_line(text.into(), px(40.), &[run], None);
                            let origin = point(px(60.), px(y));
                            let bounds = Bounds::from_corners(
                                point(px(x_clip.start), px(y_clip.start)),
                                point(px(x_clip.end), px(y_clip.end)),
                            );
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                let glyph = &line.runs[0].glyphs[0];
                                let baseline =
                                    (px(height) - line.ascent - line.descent) / 2. + line.ascent;
                                window
                                    .paint_glyph(
                                        origin + point(px(0.), baseline) + glyph.position,
                                        line.runs[0].font_id,
                                        glyph.id,
                                        line.font_size,
                                        black(),
                                    )
                                    .unwrap();
                                line.paint(origin, px(height), TextAlign::Left, None, window, cx)
                                    .unwrap();
                            });
                        }
                    },
                )
                .size_full()
            }
        }

        let system = text_system()?;
        system.add_fonts(vec![
            Cow::Borrowed(include_bytes!(
                "../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Italic.ttf"
            )),
            Cow::Borrowed(include_bytes!("../../gpui/test_fonts/GpuiTestVariable.ttf")),
        ])?;
        let mut cx = gpui::TestAppContext::builder()
            .with_text_system(Arc::new(system))
            .build();
        let window =
            cx.open_headless_window(size(px(200.), px(320.)), |_, cx| cx.new(|_| Sample))?;
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx);
            let mut sprites = window.rendered_scene().monochrome_sprites.clone();
            assert_eq!(sprites.len(), 6);
            sprites.sort_by_key(|sprite| sprite.content_mask.bounds.top());
            for pair in sprites.chunks_exact(2) {
                assert_eq!(pair[0].bounds, pair[1].bounds);
                assert_eq!(pair[0].tile, pair[1].tile);
            }
        })?;
        Ok(())
    }

    #[test]
    fn typographic_bounds_preserve_bearings_and_empty_outlines() -> Result<()> {
        let system = text_system()?;
        let id = system.font_id(&gpui::font("IBM Plex Sans"))?;
        let space = system.glyph_for_char(id, ' ').context("missing space")?;
        assert!(system.advance(id, space)?.width > 0.);
        assert_eq!(system.typographic_bounds(id, space)?, Bounds::default());

        let glyph = system.glyph_for_char(id, 'p').context("missing p")?;
        let bounds = system.typographic_bounds(id, glyph)?;
        assert!(bounds.origin.x > 0.);
        assert!(bounds.origin.y < 0.);
        assert!(bounds.size.width > 0.);
        assert!(bounds.size.width < system.advance(id, glyph)?.width);
        Ok(())
    }

    #[test]
    fn system_rendering_mode_reports_changes() -> Result<()> {
        let text_system = text_system()?;
        let font_id = text_system.font_id(&gpui::font("IBM Plex Sans"))?;
        let recommended = || text_system.recommended_rendering_mode(font_id, gpui::px(14.));

        assert_eq!(recommended(), TextRenderingMode::Subpixel);
        assert!(!text_system.set_system_rendering_mode(SystemTextRenderingMode::Subpixel));
        assert!(text_system.set_system_rendering_mode(SystemTextRenderingMode::Grayscale));
        assert_eq!(recommended(), TextRenderingMode::Grayscale);
        assert!(!text_system.set_system_rendering_mode(SystemTextRenderingMode::Grayscale));
        assert!(text_system.set_system_rendering_mode(SystemTextRenderingMode::Subpixel));
        assert_eq!(recommended(), TextRenderingMode::Subpixel);
        Ok(())
    }

    #[test]
    fn cached_font_resolution_does_not_wait_for_cold_lookups() -> Result<()> {
        for family in ["IBM Plex Sans", "Missing Font"] {
            let platform_text_system = Arc::new(text_system()?);
            let text_system = gpui::TextSystem::new(platform_text_system.clone());
            let cached = gpui::font(family);
            let expected = platform_text_system.font_id(&gpui::font("IBM Plex Sans"))?;
            assert_eq!(text_system.resolve_font(&cached), expected);
            let (sender, receiver) = mpsc::channel();

            thread::scope(|scope| {
                let backend = platform_text_system.0.read();
                let deadline = Instant::now() + Duration::from_secs(5);
                let cold = scope.spawn(|| text_system.resolve_font(&cached.clone().bold()));
                while platform_text_system.0.try_read().is_some() && Instant::now() < deadline {
                    thread::yield_now();
                }
                let cold_waiting = platform_text_system.0.try_read().is_none();
                let warm = scope.spawn(|| sender.send(text_system.resolve_font(&cached)));
                let result =
                    receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()));
                drop(backend);
                let cold_result = cold.join();
                let warm_result = warm.join();

                assert!(cold_waiting);
                assert_eq!(result.expect("cached lookup blocked"), expected);
                assert_eq!(cold_result.expect("cold lookup panicked"), expected);
                warm_result
                    .expect("warm lookup panicked")
                    .expect("receiver dropped");
            });
        }
        Ok(())
    }

    #[test]
    fn adding_fonts_retries_cached_font_failures() -> Result<()> {
        let platform_text_system = Arc::new(CosmicTextSystem::new_without_system_fonts("Lilex"));
        let text_system = gpui::TextSystem::new(platform_text_system.clone());
        text_system.add_fonts(vec![Cow::Borrowed(IBM_PLEX)])?;
        let original_fallback = platform_text_system.font_id(&gpui::font("IBM Plex Sans"))?;
        let requests = [
            gpui::Font::default(),
            gpui::font("Lilex"),
            gpui::font("Missing Font"),
        ];
        for requested in &requests {
            assert_eq!(text_system.resolve_font(requested), original_fallback);
        }
        assert_eq!(
            text_system.get_font_for_id(original_fallback),
            Some(gpui::font("IBM Plex Sans"))
        );

        text_system.add_fonts(vec![Cow::Borrowed(LILEX)])?;
        for (requested, resolved) in requests.iter().zip([".SystemUIFont", "Lilex", "Lilex"]) {
            let installed = platform_text_system.font_id(&gpui::font(resolved))?;
            assert_ne!(installed, original_fallback);
            assert_eq!(text_system.resolve_font(requested), installed);
        }
        Ok(())
    }

    #[test]
    fn font_properties_describe_the_selected_face() -> Result<()> {
        let text_system = text_system()?;
        let regular = gpui::font("IBM Plex Sans");
        let regular_id = text_system.font_id(&regular)?;
        for (weight, style) in [
            (gpui::FontWeight::MEDIUM, gpui::FontStyle::Normal),
            (gpui::FontWeight::BOLD, gpui::FontStyle::Italic),
            (gpui::FontWeight::NORMAL, gpui::FontStyle::Oblique),
        ] {
            let requested = Font {
                weight,
                style,
                ..regular.clone()
            };
            let font_id = text_system.font_id(&requested)?;
            assert_eq!(font_id, regular_id);
            assert_eq!(
                text_system.font_weight_and_style(font_id)?,
                (gpui::FontWeight::NORMAL, gpui::FontStyle::Normal)
            );
        }
        Ok(())
    }

    fn layout_text(text_system: &CosmicTextSystem, text: &str) -> Result<LineLayout> {
        let font_id = text_system.font_id(&gpui::font("IBM Plex Sans"))?;
        let runs = [FontRun {
            len: text.len(),
            font_id,
        }];
        Ok(text_system.layout_line(text, gpui::px(14.0), &runs))
    }

    #[test]
    fn rtl_layout_preserves_glyph_order_within_a_cluster() -> Result<()> {
        let text_system = text_system()?;
        text_system.add_fonts(vec![
            Cow::Borrowed(include_bytes!(
                "../../gpui_visual_tests/fonts/noto/NotoSansArabic-Regular.ttf"
            )),
            Cow::Borrowed(include_bytes!(
                "../../gpui_visual_tests/fonts/noto/NotoSansHebrew-Regular.ttf"
            )),
        ])?;
        let font_id = text_system.font_id(&Font {
            fallbacks: Some(FontFallbacks::from_fonts(vec![
                "Noto Sans Arabic".into(),
                "Noto Sans Hebrew".into(),
            ])),
            ..gpui::font("IBM Plex Sans")
        })?;
        // Exercise both a single shaping run and a switch to Hebrew mid-word.
        for text in ["الأسطر", "الأسطرא"] {
            let runs = [FontRun {
                len: text.len(),
                font_id,
            }];
            let layout = text_system.layout_line(text, gpui::px(16.), &runs);
            let (last_index, _) = text.char_indices().next_back().unwrap();
            assert_eq!(layout.runs[0].glyphs[0].index, last_index);
            // Noto Sans Arabic shapes أ as a base followed by a raised hamza.
            // Sorting by x or reversing all glyphs would put the mark first.
            let alef = text.find('أ').unwrap();
            let cluster = layout
                .runs
                .iter()
                .flat_map(|run| &run.glyphs)
                .filter(|glyph| glyph.index == alef)
                .collect::<Vec<_>>();
            assert_eq!(cluster.len(), 2);
            assert!(cluster[0].position.y > cluster[1].position.y, "{cluster:?}");
        }
        Ok(())
    }

    #[test]
    fn adding_fonts_does_not_reload_loaded_fonts() -> Result<()> {
        let platform_text_system = Arc::new(text_system()?);
        let text_system = Arc::new(gpui::TextSystem::new(platform_text_system.clone()));
        let window_text_system = gpui::WindowTextSystem::new(text_system.clone());
        let text: SharedString = "cached text".into();
        let runs = [gpui::TextRun {
            len: text.len(),
            font: gpui::font("IBM Plex Sans"),
            ..Default::default()
        }];

        window_text_system.shape_line(text.clone(), gpui::px(14.0), &runs, None);
        let loaded_font_count = platform_text_system.0.read().loaded_fonts.len();

        text_system.add_fonts(vec![Cow::Borrowed(LILEX)])?;
        window_text_system.shape_line(text, gpui::px(14.0), &runs, None);

        assert_eq!(
            platform_text_system.0.read().loaded_fonts.len(),
            loaded_font_count
        );
        Ok(())
    }

    /// Lines with no separator take the fast path and must be shaped exactly as
    /// they were before paragraph splitting existed.
    #[test]
    fn layout_line_without_separators_takes_fast_path() -> Result<()> {
        let text_system = text_system()?;

        for text in [
            "hello world",
            "\u{05d0}\u{05d1}\u{05d2}",
            "mixed \u{05d0}\u{05d1}",
        ] {
            assert!(!contains_paragraph_separator(text), "{text:?}");
            let layout = layout_text(&text_system, text)?;
            assert_eq!(layout.len, text.len(), "{text:?}");
            assert!(layout.width > Pixels::ZERO, "{text:?}");
        }

        Ok(())
    }

    #[test]
    fn paragraph_separator_detection() {
        for separator in SEPARATORS {
            assert!(is_paragraph_separator(*separator), "{separator:?}");
            assert!(contains_paragraph_separator(&format!("a{separator}b")));
        }

        for text in [
            "",
            "plain ascii",
            "\u{05d0}",
            "tab\there",
            "emoji \u{1f600}",
        ] {
            assert!(!contains_paragraph_separator(text), "{text:?}");
        }
    }

    #[test]
    fn font_runs_are_clipped_to_segment() {
        let runs = [
            FontRun {
                len: 3,
                font_id: fid(1),
            },
            FontRun {
                len: 4,
                font_id: fid(2),
            },
        ];

        assert_eq!(clip_font_runs(&runs, 0..7).as_slice(), &runs);
        assert_eq!(
            clip_font_runs(&runs, 2..5).as_slice(),
            &[
                FontRun {
                    len: 1,
                    font_id: fid(1)
                },
                FontRun {
                    len: 2,
                    font_id: fid(2)
                },
            ]
        );
        assert_eq!(
            clip_font_runs(&runs, 3..7).as_slice(),
            &[FontRun {
                len: 4,
                font_id: fid(2)
            }]
        );
        assert!(clip_font_runs(&runs, 5..5).is_empty());
    }

    #[test]
    fn primary_wins_over_current_fallback_when_primary_covers() {
        let primary = fid(0);
        let fb = chain(&[1, 2]);
        let covers = |id: FontId, _: char| id == fid(0) || id == fid(1);
        assert_eq!(
            pick_covering_slot('a', Some(0), primary, &fb, &covers),
            None
        );
    }

    #[test]
    fn primary_preferred_over_fallback_when_both_cover() {
        let primary = fid(0);
        let fb = chain(&[1]);
        let covers = |_: FontId, _: char| true;
        assert_eq!(pick_covering_slot('a', None, primary, &fb, &covers), None);
    }

    #[test]
    fn falls_through_chain_in_order() {
        let primary = fid(0);
        let fb = chain(&[1, 2, 3]);
        // only fallback 2 at index 1 covers.
        let covers = |id: FontId, _: char| id == fid(2);
        assert_eq!(
            pick_covering_slot('字', None, primary, &fb, &covers),
            Some(1)
        );
    }

    #[test]
    fn no_coverage_returns_primary() {
        let primary = fid(0);
        let fb = chain(&[1, 2]);
        let covers = |_: FontId, _: char| false;
        // nothing covers. return `None` so the `cosmic-text` built in script
        // fallback can take over during shaping.
        assert_eq!(
            pick_covering_slot('\u{1F600}', Some(1), primary, &fb, &covers),
            None
        );
    }

    #[test]
    fn empty_chain_always_returns_primary() {
        let primary = fid(0);
        let fb: SmallVec<[(FontId, SharedString); 4]> = SmallVec::new();
        let covers = |_: FontId, _: char| false;
        assert_eq!(pick_covering_slot('a', None, primary, &fb, &covers), None);
    }

    #[test]
    fn slot_font_id_resolution() {
        let primary = fid(7);
        let fb = chain(&[10, 20]);
        assert_eq!(slot_font_id(None, primary, &fb), fid(7));
        assert_eq!(slot_font_id(Some(0), primary, &fb), fid(10));
        assert_eq!(slot_font_id(Some(1), primary, &fb), fid(20));
    }

    #[test]
    fn run_spans_with_no_chain_emit_one_primary_span() {
        let primary = fid(0);
        let fb: SmallVec<[(FontId, SharedString); 4]> = SmallVec::new();
        let covers = |_: FontId, _: char| false;
        let text = "hello";
        let spans = compute_run_spans(text, 0, text.len(), primary, &fb, &covers);
        assert_eq!(spans.as_slice(), &[span(0, text.len(), None, primary)]);
    }

    #[test]
    fn run_spans_use_byte_offsets_for_multibyte_chars() {
        let primary = fid(0);
        let fb = chain(&[1]);
        // primary covers ascii. fallback covers cjk.
        let covers = |id: FontId, ch: char| {
            if id == primary {
                ch.is_ascii()
            } else {
                !ch.is_ascii()
            }
        };
        let text = "a字b";
        let spans = compute_run_spans(text, 0, text.len(), primary, &fb, &covers);
        // '字' is 3 bytes so split is at 1 then 4.
        assert_eq!(
            spans.as_slice(),
            &[
                span(0, 1, None, primary),
                span(1, 4, Some(0), fid(1)),
                span(4, 5, None, primary),
            ]
        );
    }

    #[test]
    fn run_spans_respect_run_offset() {
        let primary = fid(0);
        let fb = chain(&[1]);
        let covers = |id: FontId, ch: char| {
            if id == primary {
                ch.is_ascii()
            } else {
                !ch.is_ascii()
            }
        };
        // outer text has a prefix that is not part of this run.
        let text = "xx字y";
        let run_offset = 2;
        let run_len = text.len() - run_offset;
        let spans = compute_run_spans(text, run_offset, run_len, primary, &fb, &covers);
        assert_eq!(
            spans.as_slice(),
            &[span(2, 5, Some(0), fid(1)), span(5, 6, None, primary)]
        );
    }

    #[test]
    fn run_spans_keep_combining_marks_with_base_in_fallback() {
        let primary = fid(0);
        let fb = chain(&[1]);
        // primary covers ascii only. fallback covers the base char.
        // combining mark must stay in the fallback span even when fallback
        // does not advertise coverage of it.
        let covers = |id: FontId, ch: char| {
            if id == primary {
                ch.is_ascii()
            } else {
                ch == '\u{0905}'
            }
        };
        // \u{0905} devanagari short a + \u{0902} candrabindu mark.
        let text = "\u{0905}\u{0902}";
        let spans = compute_run_spans(text, 0, text.len(), primary, &fb, &covers);
        assert_eq!(spans.as_slice(), &[span(0, text.len(), Some(0), fid(1))]);
    }

    #[test]
    fn run_spans_keep_zwj_inside_emoji_cluster() {
        let primary = fid(0);
        let fb = chain(&[1]);
        // only fallback covers the emoji codepoints. zwj must not split.
        let covers = |id: FontId, ch: char| id == fid(1) && ch != '\u{200D}';
        // family zwj sequence woman zwj girl.
        let text = "\u{1F469}\u{200D}\u{1F467}";
        let spans = compute_run_spans(text, 0, text.len(), primary, &fb, &covers);
        assert_eq!(spans.as_slice(), &[span(0, text.len(), Some(0), fid(1))]);
    }

    #[test]
    fn run_spans_collapse_adjacent_same_slot() {
        let primary = fid(0);
        let fb = chain(&[1]);
        let covers = |id: FontId, ch: char| {
            if id == primary {
                ch.is_ascii()
            } else {
                !ch.is_ascii()
            }
        };
        let text = "字字字";
        let spans = compute_run_spans(text, 0, text.len(), primary, &fb, &covers);
        assert_eq!(spans.as_slice(), &[span(0, text.len(), Some(0), fid(1))]);
    }

    #[test]
    fn run_spans_empty_run_returns_no_spans() {
        let primary = fid(0);
        let fb = chain(&[1]);
        let covers = |_: FontId, _: char| true;
        let spans = compute_run_spans("anything", 3, 0, primary, &fb, &covers);
        assert!(spans.is_empty());
    }

    #[test]
    fn text_without_font_runs_has_no_glyphs() -> Result<()> {
        // No font has been requested yet, so there is no font to fall back to either.
        let text_system = text_system()?;
        for text in ["abc", "ab\ncd"] {
            let layout = text_system.layout_line(text, gpui::px(14.), &[]);
            assert_eq!(layout.len, text.len(), "{text:?}");
            assert!(layout.runs.is_empty(), "{text:?}");
            assert_eq!(layout.width, Pixels::ZERO, "{text:?}");
        }
        Ok(())
    }
}
