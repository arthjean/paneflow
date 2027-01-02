use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use paneflow_config::schema::AppIcon;

#[cfg(target_os = "linux")]
mod desktop_entry;
#[cfg(test)]
mod ico;
#[cfg(windows)]
mod resources;
#[cfg(target_os = "windows")]
mod shortcut;
#[cfg(target_os = "linux")]
mod theme_icon;

const INSTALLED_PREVIEW_SIZES: [u32; 4] = [40, 64, 96, 128];
const TILE_SIZES: [u32; 8] = [16, 24, 32, 40, 48, 64, 96, 128];
const INSTALLED_PREVIEW_SLUG: &str = "default";
const X11_ICON_SIZE: u32 = 128;
#[cfg(any(target_os = "windows", test))]
const BITMAP_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 96, 128];
#[cfg(any(target_os = "windows", test))]
const ICON_FILE_SCALED_SIZES: [u32; 5] = [32, 40, 48, 64, 96];
#[cfg(any(target_os = "macos", test))]
const MACOS_ICON_SIZE: u32 = 512;
#[cfg(target_os = "linux")]
const LINUX_ENTRY_ICON_SIZE: u32 = 256;
#[cfg(any(target_os = "linux", test))]
const LINUX_ICON_SIZES: [u32; 6] = [16, 32, 48, 128, 256, 512];

static APPLIED: AtomicU8 = AtomicU8::new(0);
static SHORTCUTS_SYNCED: AtomicBool = AtomicBool::new(false);

fn code(icon: AppIcon) -> u8 {
    match icon {
        AppIcon::Default => 0,
        AppIcon::Aurora => 1,
        AppIcon::Eclipse => 2,
        AppIcon::Nova => 3,
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
fn applied() -> AppIcon {
    let applied = APPLIED.load(Ordering::Relaxed);
    AppIcon::ALL
        .iter()
        .copied()
        .find(|&icon| code(icon) == applied)
        .unwrap_or_default()
}

fn asset_slug(icon: AppIcon) -> Option<&'static str> {
    match icon {
        AppIcon::Default => None,
        AppIcon::Aurora => Some("aurora"),
        AppIcon::Eclipse => Some("eclipse"),
        AppIcon::Nova => Some("nova"),
    }
}

fn bitmap_asset(slug: &str, size: u32) -> String {
    format!("icons/app/{slug}-{size}.png")
}

#[cfg(test)]
fn icon_file_assets(slug: &str) -> Vec<String> {
    ico::SIZES.map(|size| bitmap_asset(slug, size)).into()
}

#[cfg(any(target_os = "macos", test))]
fn macos_asset(slug: &str) -> String {
    format!("icons/app/{slug}-macos-{MACOS_ICON_SIZE}.png")
}

#[cfg(any(target_os = "linux", test))]
fn linux_asset(slug: &str, size: u32) -> String {
    format!("icons/app/{slug}-linux-{size}.png")
}

#[cfg(any(target_os = "windows", test))]
fn drawn_size(sizes: &[u32], logical: u32, dpi: u32) -> u32 {
    let wanted = (logical * dpi).div_ceil(96);
    sizes
        .iter()
        .copied()
        .find(|&size| size >= wanted)
        .or_else(|| sizes.last().copied())
        .unwrap_or(wanted)
}

pub(crate) fn preview_asset(icon: AppIcon, device_pixels: f32) -> String {
    let (slug, sizes) = match asset_slug(icon) {
        Some(slug) => (slug, TILE_SIZES.as_slice()),
        None => (INSTALLED_PREVIEW_SLUG, INSTALLED_PREVIEW_SIZES.as_slice()),
    };
    let size = sizes
        .iter()
        .copied()
        .find(|&size| size as f32 >= device_pixels)
        .unwrap_or(sizes[sizes.len() - 1]);
    bitmap_asset(slug, size)
}

pub(crate) fn window_icon(icon: AppIcon) -> Option<Arc<gpui::BgraImage>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let slug = asset_slug(icon)?;
    let file = crate::assets::Assets::get(&bitmap_asset(slug, X11_ICON_SIZE))?;
    let decoded = image::load_from_memory_with_format(&file.data, image::ImageFormat::Png)
        .map_err(anyhow::Error::from)
        .and_then(|decoded| gpui::BgraImage::from_rgba(decoded.into_rgba8()));
    match decoded {
        Ok(icon) => Some(Arc::new(icon)),
        Err(err) => {
            log::warn!("Could not decode the {slug} app icon: {err}");
            None
        }
    }
}

pub(crate) fn apply_to_window(window: &gpui::Window, icon: AppIcon) {
    #[cfg(target_os = "windows")]
    windows::apply(window, icon);
    #[cfg(not(target_os = "windows"))]
    let _ = (window, icon);
}

pub(crate) fn apply(icon: AppIcon, cx: &mut gpui::App) {
    let changed = APPLIED.swap(code(icon), Ordering::Relaxed) != code(icon);
    let first = !SHORTCUTS_SYNCED.swap(true, Ordering::Relaxed);
    #[cfg(target_os = "windows")]
    if changed || first {
        windows::sync_shortcuts();
    }
    #[cfg(target_os = "linux")]
    if changed || first {
        linux::sync_desktop_entry();
    }
    #[cfg(target_os = "macos")]
    if changed || first {
        macos::sync_dock_tile();
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    let _ = first;
    if !changed {
        return;
    }
    #[cfg(target_os = "macos")]
    macos::apply(icon);
    #[cfg(target_os = "windows")]
    cx.defer(move |cx| {
        for handle in cx.windows() {
            let _ = handle.update(cx, |_, window, _| apply_to_window(window, icon));
        }
    });
    #[cfg(not(target_os = "windows"))]
    let _ = cx;
}

#[cfg(target_os = "windows")]
mod windows {
    use std::sync::Mutex;

    use paneflow_config::schema::AppIcon;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, ICON_BIG, ICON_SMALL, LR_DEFAULTCOLOR, SendMessageW, WM_SETICON,
    };

    const ICON_RESOURCE_VERSION: u32 = 0x0003_0000;
    const SMALL_ICON_AT_96_DPI: u32 = 16;
    const LARGE_ICON_AT_96_DPI: u32 = 32;
    const DEFAULT_DPI: u32 = 96;
    const MIRROR_RECORD: &str = "start-menu-shortcuts";

    static HANDLES: Mutex<Vec<(String, isize)>> = Mutex::new(Vec::new());
    static SHORTCUT_SYNC: Mutex<()> = Mutex::new(());

    fn icon_handle(asset: String, size: u32) -> Option<isize> {
        let mut handles = HANDLES.lock().ok()?;
        if let Some((_, handle)) = handles.iter().find(|(cached, _)| *cached == asset) {
            return Some(*handle);
        }
        let file = crate::assets::Assets::get(&asset)?;
        let length = u32::try_from(file.data.len()).ok()?;
        let side = i32::try_from(size).ok()?;
        let handle = unsafe {
            CreateIconFromResourceEx(
                file.data.as_ptr(),
                length,
                1,
                ICON_RESOURCE_VERSION,
                side,
                side,
                LR_DEFAULTCOLOR,
            )
        };
        if handle.is_null() {
            log::warn!("Could not create the app icon from {asset}");
            return None;
        }
        handles.push((asset, handle as isize));
        Some(handle as isize)
    }

    fn icon_index(icon: AppIcon) -> i32 {
        super::resources::ICONS
            .iter()
            .find(|(slug, _)| Some(*slug) == super::asset_slug(icon))
            .map_or(0, |(_, id)| -*id)
    }

    fn set_relaunch_properties(hwnd: HWND, icon: AppIcon) -> ::windows::core::Result<()> {
        use crate::windows_app_identity::PANEFLOW_WINDOWS_AUMID;
        use ::windows::Win32::Foundation::{HWND as WindowHandle, PROPERTYKEY};
        use ::windows::Win32::System::Com::StructuredStorage::{
            PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
        };
        use ::windows::Win32::System::Variant::VT_LPWSTR;
        use ::windows::Win32::UI::Shell::{
            PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
            SHStrDupW,
        };
        use ::windows::core::{GUID, HSTRING};
        let exe = std::env::current_exe()?;
        let exe = exe.display();
        let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(WindowHandle(hwnd)) }?;
        for (pid, value) in [
            (2, format!("\"{exe}\"")),
            (3, format!("{exe},{}", icon_index(icon))),
            (4, "Paneflow".to_owned()),
            (5, PANEFLOW_WINDOWS_AUMID.to_owned()),
        ] {
            let key = PROPERTYKEY {
                fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
                pid,
            };
            let ptr = unsafe { SHStrDupW(&HSTRING::from(value)) }?;
            let prop = PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_LPWSTR,
                        Anonymous: PROPVARIANT_0_0_0 { pwszVal: ptr },
                        ..Default::default()
                    }),
                },
            };
            unsafe { store.SetValue(&key, &prop) }?;
        }
        unsafe { store.Commit() }
    }

    fn icons_directory() -> Option<std::path::PathBuf> {
        Some(crate::runtime_paths::data_dir()?.join("icons"))
    }

    fn sync_shortcuts_to_the_applied_icon() {
        let Ok(_exclusive) = SHORTCUT_SYNC.lock() else {
            return;
        };
        let icon = super::applied();
        let Ok(executable) = std::env::current_exe() else {
            return;
        };
        let menu = super::shortcut::start_menu();
        let record = icons_directory().map(|directory| directory.join(MIRROR_RECORD));
        let index = icon_index(icon);
        if let (Some(menu), Some(record)) = (&menu, &record) {
            if index == 0 {
                super::shortcut::remove_mirrored_shortcuts(menu, record);
            } else {
                super::shortcut::mirror_machine_shortcuts(menu, &executable, record);
            }
        }
        let rewritten = super::shortcut::point_shortcuts_at(
            &super::shortcut::user_shortcut_roots(),
            &executable,
            &executable.to_string_lossy(),
            index,
        );
        if rewritten > 0 {
            use ::windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
            unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
            log::info!("Pointed {rewritten} Paneflow shortcut(s) at the chosen app icon");
        }
    }

    pub(super) fn sync_shortcuts() {
        let spawned = std::thread::Builder::new()
            .name("paneflow-app-icon".into())
            .spawn(sync_shortcuts_to_the_applied_icon);
        if let Err(err) = spawned {
            log::warn!("Could not start the app icon shortcut sync: {err}");
        }
    }

    pub(super) fn apply(window: &gpui::Window, icon: AppIcon) {
        let Ok(window_handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(handle) = window_handle.as_raw() else {
            return;
        };
        let hwnd = handle.hwnd.get() as HWND;
        apply_native(hwnd, icon);
    }

    fn apply_native(hwnd: HWND, icon: AppIcon) {
        let dpi = match unsafe { GetDpiForWindow(hwnd) } {
            0 => DEFAULT_DPI,
            dpi => dpi,
        };
        let (small, big) = match super::asset_slug(icon) {
            None => (0, 0),
            Some(slug) => {
                let small = super::drawn_size(&super::BITMAP_SIZES, SMALL_ICON_AT_96_DPI, dpi);
                let big =
                    super::drawn_size(&super::ICON_FILE_SCALED_SIZES, LARGE_ICON_AT_96_DPI, dpi);
                (
                    icon_handle(super::bitmap_asset(slug, small), small).unwrap_or_default(),
                    icon_handle(super::bitmap_asset(slug, big), big).unwrap_or_default(),
                )
            }
        };
        unsafe {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small);
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, big);
        }
        if let Err(error) = set_relaunch_properties(hwnd, icon) {
            log::warn!("Could not update the Windows taskbar icon: {error}");
        }
    }

    #[test]
    fn taskbar_reads_the_new_icon_from_the_same_window() {
        use ::windows::Win32::UI::Shell::PropertiesSystem::{
            IPropertyStore, SHGetPropertyStoreForWindow,
        };
        use ::windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyIcon, DestroyWindow, HICON, WS_OVERLAPPED,
        };
        use ::windows::core::{BSTR, w};
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!(""),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(hwnd) }.unwrap();
        let key = ::windows::Win32::Foundation::PROPERTYKEY {
            fmtid: ::windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
            pid: 3,
        };
        let exe = std::env::current_exe().unwrap();
        for (icon, index) in [
            (AppIcon::Aurora, -102),
            (AppIcon::Eclipse, -103),
            (AppIcon::Nova, -101),
            (AppIcon::Default, 0),
        ] {
            apply_native(hwnd.0, icon);
            let mut handle = HICON::default();
            let extracted = unsafe {
                ::windows::Win32::UI::Shell::ExtractIconExW(
                    &::windows::core::HSTRING::from(exe.as_os_str()),
                    index,
                    Some(&mut handle),
                    None,
                    1,
                )
            };
            assert_eq!(extracted, 1, "Missing icon resource {index}");
            unsafe { DestroyIcon(handle) }.unwrap();
            let value = unsafe { store.GetValue(&key) }.unwrap();
            assert_eq!(
                BSTR::try_from(&value).unwrap().to_string(),
                format!("{},{}", exe.display(), index)
            );
        }
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
mod macos {
    use std::sync::Mutex;

    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    use paneflow_config::schema::AppIcon;

    static DOCK_TILE_SYNC: Mutex<()> = Mutex::new(());

    fn publish_the_applied_icon() {
        let Ok(_exclusive) = DOCK_TILE_SYNC.lock() else {
            return;
        };
        paneflow_dock_tile::publish(super::asset_slug(super::applied()));
    }

    pub(super) fn sync_dock_tile() {
        if cfg!(debug_assertions) {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("paneflow-app-icon".into())
            .spawn(publish_the_applied_icon);
        if let Err(err) = spawned {
            log::warn!("Could not start the app icon Dock tile sync: {err}");
        }
    }

    pub(super) fn apply(icon: AppIcon) {
        let file = super::asset_slug(icon)
            .and_then(|slug| crate::assets::Assets::get(&super::macos_asset(slug)));
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let image: *mut Object = match &file {
                Some(file) => {
                    let data: *mut Object = msg_send![
                        class!(NSData),
                        dataWithBytes: file.data.as_ptr().cast::<std::ffi::c_void>()
                        length: file.data.len()
                    ];
                    let image: *mut Object = msg_send![class!(NSImage), alloc];
                    msg_send![image, initWithData: data]
                }
                None => std::ptr::null_mut(),
            };
            let _: () = msg_send![app, setApplicationIconImage: image];
            if !image.is_null() {
                let _: () = msg_send![image, release];
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use sha2::Digest;

    use super::desktop_entry::{self, Applications, Change, Launcher};
    use super::theme_icon::{self, Picture, UserTheme};
    use super::{LINUX_ENTRY_ICON_SIZE, LINUX_ICON_SIZES};
    use crate::update::install_method::{self, InstallMethod};

    const ICON_FILE_HASH_BYTES: usize = 4;

    static DESKTOP_SYNC: Mutex<()> = Mutex::new(());

    fn icons_directory() -> Option<PathBuf> {
        Some(crate::runtime_paths::data_dir()?.join("icons"))
    }

    fn ensure_icon_file(directory: &Path, slug: &str, size: u32) -> Option<PathBuf> {
        let file = crate::assets::Assets::get(&super::linux_asset(slug, size))?;
        let hash: String = sha2::Sha256::digest(&file.data)
            .iter()
            .take(ICON_FILE_HASH_BYTES)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let path = directory.join(format!("paneflow-{slug}-{size}-{hash}.png"));
        if std::fs::read(&path).is_ok_and(|existing| existing == file.data.as_ref()) {
            return Some(path);
        }
        let staging = directory.join(format!(
            ".paneflow-{slug}-{size}-{hash}.{}",
            std::process::id()
        ));
        let written = std::fs::create_dir_all(directory)
            .and_then(|()| std::fs::write(&staging, &file.data))
            .and_then(|()| std::fs::rename(&staging, &path));
        if let Err(err) = written {
            let _ = std::fs::remove_file(&staging);
            log::warn!("Could not write the app icon {}: {err}", path.display());
            return None;
        }
        Some(path)
    }

    fn sync_to_the_applied_icon() {
        let Ok(_exclusive) = DESKTOP_SYNC.lock() else {
            return;
        };
        let icon = super::applied();
        let Some(directory) = icons_directory() else {
            return;
        };
        let Ok(executable) = std::env::current_exe() else {
            return;
        };
        let Some(applications) = Applications::from_environment() else {
            return;
        };
        let search_path = std::env::var_os("PATH");
        let launcher = Launcher {
            executable: &executable,
            search_path: search_path.as_deref(),
        };
        let slug = super::asset_slug(icon);
        let gnome = theme_icon::is_gnome(std::env::var_os("XDG_CURRENT_DESKTOP").as_deref());
        let picture = match slug {
            Some(slug) if !gnome => {
                match ensure_icon_file(&directory, slug, LINUX_ENTRY_ICON_SIZE) {
                    Some(path) => Some(path),
                    None => return,
                }
            }
            _ => None,
        };
        point_entry(&applications, &launcher, picture.as_deref(), &directory);
        let themed = slug
            .filter(|_| gnome && desktop_entry::shows_the_installed_icon(&applications, &launcher));
        show_in_theme(&applications, &executable, themed, &directory);
    }

    fn show_in_theme(
        applications: &Applications,
        executable: &Path,
        slug: Option<&str>,
        directory: &Path,
    ) {
        let Some(data) = applications.user.parent() else {
            return;
        };
        let installer_copies = matches!(install_method::detect(), InstallMethod::TarGz { .. })
            .then(|| executable.parent()?.parent().map(hicolor_of_prefix))
            .flatten();
        let theme = UserTheme {
            directory: data.join("icons").join("hicolor"),
            installer_copies,
        };
        let shown = match slug {
            Some(slug) => {
                let pictures: Option<Vec<Picture>> = LINUX_ICON_SIZES
                    .into_iter()
                    .map(|size| {
                        let path = ensure_icon_file(directory, slug, size)?;
                        Some(Picture { size, path })
                    })
                    .collect();
                let Some(pictures) = pictures else {
                    return;
                };
                theme.show(&pictures)
            }
            None => theme.show_installed(&LINUX_ICON_SIZES),
        };
        match shown {
            Ok(false) => {}
            Ok(true) => {
                log::info!("Changed the app icon in {}", theme.directory.display());
                if let Err(err) = theme_icon::reload_desktop_icons(&theme_icon::GSettings) {
                    log::warn!("Could not ask the desktop to reload its icons: {err}");
                }
            }
            Err(err) => log::warn!(
                "Could not change the app icon in {}: {err}",
                theme.directory.display()
            ),
        }
    }

    fn hicolor_of_prefix(prefix: &Path) -> PathBuf {
        prefix.join("share").join("icons").join("hicolor")
    }

    fn point_entry(
        applications: &Applications,
        launcher: &Launcher<'_>,
        picture: Option<&Path>,
        directory: &Path,
    ) {
        let entry = applications.user.join(desktop_entry::DESKTOP_FILE);
        match desktop_entry::sync(applications, launcher, picture, directory) {
            Ok(Change::Unchanged) => {}
            Ok(Change::Mirrored) => log::info!(
                "Copied the installed desktop entry to {} with the chosen app icon",
                entry.display()
            ),
            Ok(Change::Pointed) => log::info!(
                "Pointed the desktop entry {} at the chosen app icon",
                entry.display()
            ),
            Ok(Change::Removed) => log::info!(
                "Removed the desktop entry copy {}, the installed icon is back",
                entry.display()
            ),
            Err(err) => log::warn!(
                "Could not apply the app icon to the desktop entry {}: {err}",
                entry.display()
            ),
        }
    }

    pub(super) fn sync_desktop_entry() {
        if cfg!(debug_assertions) {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("paneflow-app-icon".into())
            .spawn(sync_to_the_applied_icon);
        if let Err(err) = spawned {
            log::warn!("Could not start the app icon desktop entry sync: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_side(path: &str) -> u32 {
        let file = crate::assets::Assets::get(path).unwrap_or_else(|| panic!("{path} is embedded"));
        let decoded = image::load_from_memory_with_format(&file.data, image::ImageFormat::Png)
            .unwrap_or_else(|err| panic!("{path} decodes: {err}"));
        assert_eq!(decoded.width(), decoded.height(), "{path} is square");
        decoded.width()
    }

    #[test]
    fn every_icon_embeds_each_bitmap_at_its_named_size() {
        for &icon in AppIcon::ALL {
            let Some(slug) = asset_slug(icon) else {
                continue;
            };
            for size in BITMAP_SIZES {
                assert_eq!(png_side(&bitmap_asset(slug, size)), size);
            }
            assert_eq!(png_side(&macos_asset(slug)), MACOS_ICON_SIZE);
            for size in LINUX_ICON_SIZES {
                assert_eq!(png_side(&linux_asset(slug, size)), size);
            }
        }
    }

    #[test]
    fn the_icon_file_lists_each_image_once_in_ascending_size() {
        for &icon in AppIcon::ALL {
            let Some(slug) = asset_slug(icon) else {
                continue;
            };
            let sides: Vec<u32> = icon_file_assets(slug)
                .iter()
                .map(|asset| png_side(asset))
                .collect();
            assert_eq!(sides, [16, 24, 32, 40, 48, 64, 96, 128]);
        }
    }

    #[test]
    fn every_icon_has_a_preview_drawn_for_each_display_density() {
        for &icon in AppIcon::ALL {
            assert_eq!(png_side(&preview_asset(icon, 40.)), 40);
            assert_eq!(png_side(&preview_asset(icon, 60.)), 64);
            assert_eq!(png_side(&preview_asset(icon, 80.)), 96);
            assert_eq!(png_side(&preview_asset(icon, 200.)), 128);
        }
    }

    #[test]
    fn a_tile_in_the_title_bar_uses_the_bitmap_drawn_for_its_size() {
        for &icon in AppIcon::ALL {
            if asset_slug(icon).is_none() {
                continue;
            }
            assert_eq!(png_side(&preview_asset(icon, 16.)), 16);
            assert_eq!(png_side(&preview_asset(icon, 20.)), 24);
            assert_eq!(png_side(&preview_asset(icon, 32.)), 32);
        }
    }

    #[test]
    fn every_icon_keeps_its_own_code_and_artwork() {
        let mut codes: Vec<u8> = AppIcon::ALL.iter().map(|&icon| code(icon)).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), AppIcon::ALL.len());
        let mut slugs: Vec<&str> = AppIcon::ALL
            .iter()
            .filter_map(|&icon| asset_slug(icon))
            .collect();
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), AppIcon::ALL.len() - 1);
    }

    #[test]
    fn default_keeps_the_installed_icon() {
        assert_eq!(asset_slug(AppIcon::Default), None);
        assert!(window_icon(AppIcon::Default).is_none());
    }

    #[test]
    fn the_drawn_size_covers_the_scaled_icon_without_upscaling() {
        assert_eq!(drawn_size(&BITMAP_SIZES, 16, 96), 16);
        assert_eq!(drawn_size(&BITMAP_SIZES, 16, 120), 24);
        assert_eq!(drawn_size(&BITMAP_SIZES, 16, 192), 32);
        assert_eq!(drawn_size(&BITMAP_SIZES, 16, 960), 128);
        assert_eq!(drawn_size(&ICON_FILE_SCALED_SIZES, 32, 96), 32);
        assert_eq!(drawn_size(&ICON_FILE_SCALED_SIZES, 32, 120), 40);
        assert_eq!(drawn_size(&ICON_FILE_SCALED_SIZES, 32, 144), 48);
        assert_eq!(drawn_size(&ICON_FILE_SCALED_SIZES, 32, 168), 64);
        assert_eq!(drawn_size(&ICON_FILE_SCALED_SIZES, 32, 288), 96);
        assert_eq!(drawn_size(&ICON_FILE_SCALED_SIZES, 32, 960), 96);
    }
}
