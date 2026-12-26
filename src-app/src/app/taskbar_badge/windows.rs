use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::HICON;
use windows::core::HSTRING;
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateBitmap,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER,
    DT_NOCLIP, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, FF_DONTCARE,
    FW_SEMIBOLD, GdiFlush, GetTextFaceW, HDC, HFONT, OUT_DEFAULT_PRECIS, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, ICONINFO, SM_CXSMICON,
};

const FALLBACK_SIZE: i32 = 16;
const DISC_RADIUS: f32 = 0.46;
const DISC_COLOR: [u32; 3] = [229, 62, 62];
const ONE_DIGIT_HEIGHT: f32 = 0.62;
const TWO_CHARS_HEIGHT: f32 = 0.52;
const FONTS: [&str; 2] = ["Segoe UI Variable Small", "Segoe UI"];
const FACE_CAPACITY: usize = 64;
const WHITE: u32 = 0x00FF_FFFF;
const RETRY_EVERY: Duration = Duration::from_secs(2);
const RETRIES: u32 = 15;

static BADGES: OnceLock<Option<Sender<(isize, usize)>>> = OnceLock::new();

pub(super) fn publish(window: isize, count: usize) {
    let badges = BADGES.get_or_init(|| {
        let (sender, receiver) = channel();
        std::thread::Builder::new()
            .name("paneflow-badge".to_string())
            .spawn(move || follow(&receiver))
            .map_err(|error| log::warn!("cannot start the badge thread: {error}"))
            .ok()
            .map(|_| sender)
    });
    if let Some(badges) = badges {
        let _ = badges.send((window, count));
    }
}

fn follow(badges: &Receiver<(isize, usize)>) {
    if let Err(error) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
        log::warn!("cannot prepare the taskbar badge: {error}");
        return;
    }
    let mut pending: Option<((isize, usize), u32)> = None;
    loop {
        let received = match &pending {
            Some(_) => badges.recv_timeout(RETRY_EVERY),
            None => badges.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let (badge, tries) = match received {
            Ok(mut newest) => {
                while let Ok(newer) = badges.try_recv() {
                    newest = newer;
                }
                (newest, 0)
            }
            Err(RecvTimeoutError::Timeout) => match pending.take() {
                Some(held) => held,
                None => continue,
            },
            Err(RecvTimeoutError::Disconnected) => return,
        };
        pending = match apply(badge.0, badge.1) {
            Ok(()) => None,
            Err(_) if tries < RETRIES => Some((badge, tries + 1)),
            Err(error) => {
                log::warn!("the taskbar refused the badge: {error}");
                None
            }
        };
    }
}

fn apply(window: isize, count: usize) -> windows::core::Result<()> {
    let taskbar: ITaskbarList3 =
        unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }?;
    unsafe { taskbar.HrInit() }?;
    let window = HWND(window as *mut std::ffi::c_void);
    let Some(label) = super::badge_label(count) else {
        return unsafe { taskbar.SetOverlayIcon(window, HICON::default(), None) };
    };
    let Some(icon) = BadgeIcon::draw(&label, icon_size(window)) else {
        return Err(windows::core::Error::from_thread());
    };
    let description = HSTRING::from(super::badge_description(count));
    unsafe { taskbar.SetOverlayIcon(window, HICON(icon.0), &description) }
}

fn icon_size(window: HWND) -> i32 {
    let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(window.0)) };
    if size > 0 { size } else { FALLBACK_SIZE }
}

struct BadgeIcon(*mut std::ffi::c_void);

impl Drop for BadgeIcon {
    fn drop(&mut self) {
        unsafe { DestroyIcon(self.0) };
    }
}

impl BadgeIcon {
    fn draw(label: &str, size: i32) -> Option<Self> {
        let context = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        if context.is_null() {
            return None;
        }
        let icon = draw_with(context, label, size);
        unsafe { DeleteDC(context) };
        icon.map(Self)
    }
}

fn draw_with(context: HDC, label: &str, size: i32) -> Option<*mut std::ffi::c_void> {
    let side = usize::try_from(size).ok()?;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..unsafe { std::mem::zeroed() }
        },
        ..unsafe { std::mem::zeroed() }
    };
    let mut bits = std::ptr::null_mut();
    let bitmap = unsafe {
        CreateDIBSection(
            context,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        )
    };
    if bitmap.is_null() || bits.is_null() {
        return None;
    }
    let before = unsafe { SelectObject(context, bitmap) };
    draw_label(context, label, size);
    unsafe {
        GdiFlush();
        SelectObject(context, before);
    }
    let pixels = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u32>(), side * side) };
    for (index, pixel) in pixels.iter_mut().enumerate() {
        let coverage = (*pixel >> 8) & 0xFF;
        *pixel = badge_pixel(index % side, index / side, side, coverage);
    }
    let mask = unsafe { CreateBitmap(size, size, 1, 1, std::ptr::null()) };
    let icon = unsafe {
        CreateIconIndirect(&ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: bitmap,
        })
    };
    unsafe {
        DeleteObject(mask);
        DeleteObject(bitmap);
    }
    (!icon.is_null()).then_some(icon)
}

fn draw_label(context: HDC, label: &str, size: i32) {
    let share = if label.len() == 1 {
        ONE_DIGIT_HEIGHT
    } else {
        TWO_CHARS_HEIGHT
    };
    let height = (size as f32 * share).round() as i32;
    let font = badge_font(context, height);
    let before = unsafe { SelectObject(context, font) };
    let mut area = windows_sys::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: size,
        bottom: size,
    };
    let text: Vec<u16> = label.encode_utf16().collect();
    unsafe {
        SetBkMode(context, TRANSPARENT as i32);
        SetTextColor(context, WHITE);
        DrawTextW(
            context,
            text.as_ptr(),
            text.len() as i32,
            &mut area,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
        );
        SelectObject(context, before);
        DeleteObject(font);
    }
}

fn badge_font(context: HDC, height: i32) -> HFONT {
    let mut font: HFONT = std::ptr::null_mut();
    for name in FONTS {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        if !font.is_null() {
            unsafe { DeleteObject(font) };
        }
        font = unsafe {
            CreateFontW(
                -height,
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
                0,
                0,
                0,
                u32::from(DEFAULT_CHARSET),
                u32::from(OUT_DEFAULT_PRECIS),
                u32::from(CLIP_DEFAULT_PRECIS),
                u32::from(ANTIALIASED_QUALITY),
                u32::from(FF_DONTCARE),
                wide.as_ptr(),
            )
        };
        if face_of(context, font).eq_ignore_ascii_case(name) {
            break;
        }
    }
    font
}

fn face_of(context: HDC, font: HFONT) -> String {
    let mut face = [0_u16; FACE_CAPACITY];
    let length = unsafe {
        let before = SelectObject(context, font);
        let length = GetTextFaceW(context, FACE_CAPACITY as i32, face.as_mut_ptr());
        SelectObject(context, before);
        length
    };
    let length = usize::try_from(length).unwrap_or(0).min(FACE_CAPACITY);
    String::from_utf16_lossy(&face[..length])
        .trim_end_matches('\0')
        .to_string()
}

fn badge_pixel(x: usize, y: usize, side: usize, white: u32) -> u32 {
    let center = side as f32 / 2.;
    let distance = (x as f32 + 0.5 - center).hypot(y as f32 + 0.5 - center);
    let opacity = (side as f32 * DISC_RADIUS + 0.5 - distance).clamp(0., 1.);
    let alpha = (opacity * 255.).round() as u32;
    let channel = |base: u32| (base * (255 - white) + 255 * white) / 255;
    let [red, green, blue] = DISC_COLOR.map(channel);
    (alpha << 24) | (red << 16) | (green << 8) | blue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disc_is_red_inside_clear_outside_and_white_under_the_digit() {
        assert_eq!(badge_pixel(8, 8, 16, 0), 0xFFE5_3E3E);
        assert_eq!(badge_pixel(8, 8, 16, 255), 0xFFFF_FFFF);
        assert_eq!(badge_pixel(0, 0, 16, 0) >> 24, 0);
    }

    #[test]
    fn a_badge_icon_is_drawn_at_every_common_size() {
        for size in [16, 20, 24, 32] {
            for label in ["3", "9+"] {
                assert!(BadgeIcon::draw(label, size).is_some(), "{label} at {size}");
            }
        }
    }
}
