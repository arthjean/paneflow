use std::sync::OnceLock;

use gpui::Hsla;

pub(super) fn accent() -> Option<Hsla> {
    if cfg!(test) {
        return None;
    }
    static ACCENT: OnceLock<Option<Hsla>> = OnceLock::new();
    *ACCENT.get_or_init(|| {
        let accent = read();
        if accent.is_none() {
            log::info!("No system accent color; the terminal selection keeps the theme's color");
        }
        accent
    })
}

fn from_rgb(red: f32, green: f32, blue: f32) -> Hsla {
    Hsla::from(gpui::Rgba {
        r: red,
        g: green,
        b: blue,
        a: 1.0,
    })
}

#[cfg(target_os = "windows")]
const ACCENT_PALETTE_BASE_OFFSET: usize = 12;

#[cfg(target_os = "windows")]
fn read() -> Option<Hsla> {
    let from_palette = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent")
        .and_then(|key| key.get_value("AccentPalette"))
        .ok()
        .and_then(|palette| {
            palette
                .get(ACCENT_PALETTE_BASE_OFFSET..ACCENT_PALETTE_BASE_OFFSET + 3)
                .map(|rgb| {
                    from_rgb(
                        f32::from(rgb[0]) / 255.0,
                        f32::from(rgb[1]) / 255.0,
                        f32::from(rgb[2]) / 255.0,
                    )
                })
        });
    from_palette.or_else(|| {
        windows_registry::CURRENT_USER
            .open(r"Software\Microsoft\Windows\DWM")
            .and_then(|key| key.get_u32("AccentColor"))
            .ok()
            .map(|abgr| {
                let [red, green, blue, _] = abgr.to_le_bytes();
                from_rgb(
                    f32::from(red) / 255.0,
                    f32::from(green) / 255.0,
                    f32::from(blue) / 255.0,
                )
            })
    })
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn read() -> Option<Hsla> {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    unsafe {
        let accent: *mut Object = msg_send![class!(NSColor), controlAccentColor];
        if accent.is_null() {
            return None;
        }
        let space: *mut Object = msg_send![class!(NSColorSpace), sRGBColorSpace];
        let srgb: *mut Object = msg_send![accent, colorUsingColorSpace: space];
        if srgb.is_null() {
            return None;
        }
        let red: f64 = msg_send![srgb, redComponent];
        let green: f64 = msg_send![srgb, greenComponent];
        let blue: f64 = msg_send![srgb, blueComponent];
        Some(from_rgb(red as f32, green as f32, blue as f32))
    }
}

#[cfg(target_os = "linux")]
const PORTAL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

#[cfg(target_os = "linux")]
fn read() -> Option<Hsla> {
    let call = async {
        let connection = zbus::Connection::session().await.ok()?;
        let reply = connection
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.Settings"),
                "ReadOne",
                &("org.freedesktop.appearance", "accent-color"),
            )
            .await
            .ok()?;
        let value: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
        let (red, green, blue) = <(f64, f64, f64)>::try_from(value).ok()?;
        let in_range = |channel: f64| (0.0..=1.0).contains(&channel);
        (in_range(red) && in_range(green) && in_range(blue))
            .then(|| from_rgb(red as f32, green as f32, blue as f32))
    };
    smol::block_on(smol::future::or(call, async {
        smol::Timer::after(PORTAL_TIMEOUT).await;
        None
    }))
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn read() -> Option<Hsla> {
    None
}
