use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;

use windows::Win32::Foundation::{COLORREF, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, HBITMAP, SelectObject,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject};
use windows::Win32::UI::Shell::{
    CLSID_DragDropHelper, IDragSourceHelper, SHDRAGIMAGE, SHFILEINFOW, SHGFI_ICON,
    SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
};
use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx, HICON};
use windows::core::{Error, PCWSTR, Result};

const NO_COLOR_KEY: COLORREF = COLORREF(u32::MAX);

pub(super) struct Picture<'a> {
    pub(super) path: &'a Path,
    pub(super) is_a_folder: bool,
    pub(super) is_here: bool,
    pub(super) side: i32,
}

struct Icon(HICON);

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

impl Picture<'_> {
    fn icon(&self) -> Result<Icon> {
        let path: Vec<u16> = self.path.as_os_str().encode_wide().chain([0]).collect();
        let kind = if self.is_a_folder {
            FILE_ATTRIBUTE_DIRECTORY
        } else {
            FILE_ATTRIBUTE_NORMAL
        };
        let asked = if self.is_here {
            SHGFI_ICON
        } else {
            SHGFI_ICON | SHGFI_USEFILEATTRIBUTES
        };
        let mut found = SHFILEINFOW::default();
        unsafe {
            SHGetFileInfoW(
                PCWSTR(path.as_ptr()),
                kind,
                Some(&mut found),
                size_of::<SHFILEINFOW>() as u32,
                asked,
            )
        };
        if found.hIcon.is_invalid() {
            return Err(Error::from_thread());
        }
        Ok(Icon(found.hIcon))
    }

    fn painted(&self) -> Result<HBITMAP> {
        let icon = self.icon()?;
        let shape = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.side,
                biHeight: -self.side,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = std::ptr::null_mut();
        unsafe {
            let bitmap = CreateDIBSection(None, &shape, DIB_RGB_COLORS, &mut pixels, None, 0)?;
            let canvas = CreateCompatibleDC(None);
            let before = SelectObject(canvas, bitmap.into());
            let drawn = DrawIconEx(
                canvas, 0, 0, icon.0, self.side, self.side, 0, None, DI_NORMAL,
            );
            SelectObject(canvas, before);
            let _ = DeleteDC(canvas);
            if let Err(error) = drawn {
                let _ = DeleteObject(bitmap.into());
                return Err(error);
            }
            Ok(bitmap)
        }
    }

    pub(super) fn show_with(&self, files: &IDataObject) -> Result<()> {
        let bitmap = self.painted()?;
        let image = SHDRAGIMAGE {
            sizeDragImage: SIZE {
                cx: self.side,
                cy: self.side,
            },
            ptOffset: POINT {
                x: self.side / 2,
                y: self.side / 2,
            },
            hbmpDragImage: bitmap,
            crColorKey: NO_COLOR_KEY,
        };
        let shown = unsafe {
            CoCreateInstance::<_, IDragSourceHelper>(
                &CLSID_DragDropHelper,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .and_then(|helper| helper.InitializeFromBitmap(&image, files))
        };
        if shown.is_err() {
            unsafe {
                let _ = DeleteObject(bitmap.into());
            }
        }
        shown
    }
}
