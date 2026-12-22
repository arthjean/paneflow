use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    Font, FontFeatures, FontStyle, FontWeight, Platform, SharedString, TextRun, TextSystem,
    WindowTextSystem, hsla, px,
};

use super::element::CODE_FONT_SIZE;

fn editor_font() -> Font {
    Font {
        family: crate::terminal::element::resolve_font_family(None).into(),
        features: FontFeatures::disable_ligatures(),
        fallbacks: None,
        weight: FontWeight::NORMAL,
        style: FontStyle::Normal,
    }
}

fn platform_text_system() -> Option<(Rc<dyn Platform>, Rc<WindowTextSystem>)> {
    let (platform, text_system) = std::panic::catch_unwind(|| {
        let platform = gpui_platform::current_platform(true);
        let text_system = Arc::new(TextSystem::new(platform.text_system()));
        (platform, text_system)
    })
    .ok()?;
    let fonts = crate::assets::Assets
        .embedded_fonts()
        .expect("the embedded fonts load from the binary");
    text_system.add_fonts(fonts).expect(
        "the platform text system registers the embedded fonts, as the app does at startup",
    );
    Some((platform, Rc::new(WindowTextSystem::new(text_system))))
}

fn shape_rows(text_system: &WindowTextSystem, font: &Font, rows: &[SharedString]) -> f32 {
    let mut width = 0.0f32;
    for text in rows {
        let text = text.clone();
        let runs = [TextRun {
            len: text.len(),
            font: font.clone(),
            color: hsla(0.0, 0.0, 0.9, 1.0),
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        let shaped = text_system.shape_line(text, px(CODE_FONT_SIZE), &runs, None);
        width += f32::from(shaped.width());
    }
    width
}

#[test]
fn the_platform_text_system_shapes_unicode_line_and_paragraph_separators() {
    let Some((platform, text_system)) = platform_text_system() else {
        return;
    };
    let font = editor_font();
    let rows: Vec<SharedString> = ["a\u{2028}b", "\u{2029}", "agent \u{2028}\u{2029} output"]
        .into_iter()
        .map(SharedString::from)
        .collect();
    let width = shape_rows(&text_system, &font, &rows);
    assert!(
        width.is_finite() && width >= 0.0,
        "a line holding U+2028 or U+2029 must shape to a finite width, got {width}"
    );
    drop(platform);
}
