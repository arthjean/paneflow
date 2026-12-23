use std::borrow::Cow;

use anyhow::Result;
use gpui::{App, AssetSource, SharedString};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "assets"]
#[include = "icons/**/*"]
#[include = "fonts/**/*"]
#[cfg_attr(
    not(any(target_os = "macos", test)),
    exclude = "icons/app/*-macos-*.png"
)]
#[cfg_attr(
    not(any(target_os = "linux", test)),
    exclude = "icons/app/*-linux-*.png"
)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(Self::get(path).map(|f| f.data))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Self::iter()
            .filter_map(|p| {
                if p.starts_with(path) {
                    Some(SharedString::from(p.to_string()))
                } else {
                    None
                }
            })
            .collect())
    }
}

impl Assets {
    pub fn embedded_fonts(&self) -> Result<Vec<Cow<'static, [u8]>>> {
        let font_paths = self.list("fonts/")?;
        let mut embedded_fonts = Vec::with_capacity(font_paths.len());
        for path in &font_paths {
            let lower = path.to_lowercase();
            if !lower.ends_with(".ttf") && !lower.ends_with(".otf") {
                continue;
            }
            let data = self
                .load(path)?
                .ok_or_else(|| anyhow::anyhow!("embedded font {path} listed but not loadable"))?;
            embedded_fonts.push(data);
        }
        Ok(embedded_fonts)
    }

    pub fn load_fonts(&self, cx: &App) -> Result<()> {
        let embedded_fonts = self.embedded_fonts()?;
        if embedded_fonts.is_empty() {
            log::warn!(
                "Assets::load_fonts: no .ttf/.otf found under fonts/ - \
                 the rust-embed include set may have drifted"
            );
            return Ok(());
        }
        let count = embedded_fonts.len();
        cx.text_system().add_fonts(embedded_fonts)?;
        log::info!("Assets::load_fonts: registered {count} embedded font file(s) with GPUI");
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn every_agent_wears_an_embedded_catalog_tile_and_round_badge() {
        for agent in crate::agent_launcher::TerminalAgent::all() {
            for light in [true, false] {
                for path in [agent.badge_icon(light), agent.round_icon(light)] {
                    let asset = super::Assets::get(path).unwrap_or_else(|| {
                        panic!("{} icon `{path}` is not embedded", agent.display_name())
                    });
                    assert!(
                        asset.data.starts_with(b"<svg"),
                        "{} icon `{path}` is not an SVG",
                        agent.display_name()
                    );
                }
            }
        }
    }
}
