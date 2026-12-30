use std::cell::{Cell, RefCell};
use std::io;
use std::ptr::{null, null_mut};
use std::sync::Arc;

use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, ChangeWindowMessageFilterEx, CreateIcon,
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    HICON, KillTimer, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, MSGFLT_ALLOW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, TPM_NONOTIFY, TPM_RETURNCMD, TrackPopupMenu, TranslateMessage,
    WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_DISPLAYCHANGE, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_THEMECHANGED, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_POPUP,
};

use crate::{Bar, Entry, Glyph, Shared, Tray, Updates, Work, choose_aside, start_work};

const CLASS: &str = "PaneflowTray";
const ICON_ID: u32 = 1;
const NOTIFIED: u32 = WM_APP + 1;
const REFRESH: u32 = WM_APP + 2;
const RETRY_TIMER: usize = 1;
const RETRY_MS: u32 = 2_000;
const FALLBACK_ICON_SIDE: u32 = 16;
const SET_PREFERRED_APP_MODE: usize = 135;
const FLUSH_MENU_THEMES: usize = 136;
const ALLOW_DARK: i32 = 1;

struct State {
    tray: Tray,
    shared: Arc<Shared>,
    taskbar_created: u32,
    added: Cell<bool>,
    menu_open: Cell<bool>,
    icon: RefCell<Option<Painted>>,
}

struct Painted {
    glyph: Glyph,
    bar: Bar,
    side: u32,
    handle: HICON,
}

impl Drop for Painted {
    fn drop(&mut self) {
        unsafe { DestroyIcon(self.handle) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn taskbar_bar() -> Bar {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide("SystemUsesLightTheme");
    let mut light = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut light).cast(),
            &mut size,
        )
    };
    if read == 0 && light != 0 {
        Bar::Light
    } else {
        Bar::Dark
    }
}

fn icon_side() -> u32 {
    let taskbar = unsafe { FindWindowW(wide("Shell_TrayWnd").as_ptr(), null()) };
    let dpi = if taskbar.is_null() {
        0
    } else {
        unsafe { GetDpiForWindow(taskbar) }
    };
    let dpi = if dpi == 0 {
        unsafe { GetDpiForSystem() }
    } else {
        dpi
    };
    u32::try_from(unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) })
        .ok()
        .filter(|side| *side > 0)
        .unwrap_or(FALLBACK_ICON_SIDE)
}

fn icon_of(pixels: &crate::Pixels) -> Option<HICON> {
    let side = pixels.side as usize;
    if pixels.rgba.len() != side * side * 4 {
        return None;
    }
    let mut color = pixels.rgba.clone();
    for pixel in color.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mask = vec![0u8; side.div_ceil(16) * 2 * side];
    let handle = unsafe {
        CreateIcon(
            GetModuleHandleW(null()),
            side as i32,
            side as i32,
            1,
            32,
            mask.as_ptr(),
            color.as_ptr(),
        )
    };
    (!handle.is_null()).then_some(handle)
}

fn follow_the_menu_theme() {
    unsafe {
        let library = LoadLibraryExW(
            wide("uxtheme.dll").as_ptr(),
            null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if library.is_null() {
            return;
        }
        if let Some(prefer) = GetProcAddress(library, SET_PREFERRED_APP_MODE as *const u8) {
            let prefer: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(prefer);
            prefer(ALLOW_DARK);
        }
        if let Some(flush) = GetProcAddress(library, FLUSH_MENU_THEMES as *const u8) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
            flush();
        }
    }
}

impl State {
    fn data(&self, window: HWND) -> NOTIFYICONDATAW {
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = window;
        data.uID = ICON_ID;
        data
    }

    fn painted(&self, glyph: Glyph) -> Option<Painted> {
        let (bar, side) = (taskbar_bar(), icon_side());
        let current = self
            .icon
            .borrow()
            .as_ref()
            .is_some_and(|icon| (icon.glyph, icon.bar, icon.side) == (glyph, bar, side));
        if current {
            return None;
        }
        let handle = icon_of(&(self.tray.paint)(glyph, bar, side)?)?;
        Some(Painted {
            glyph,
            bar,
            side,
            handle,
        })
    }

    fn refresh(&self, window: HWND) {
        let view = self.shared.view();
        let replaced = self
            .painted(view.glyph)
            .and_then(|icon| self.icon.replace(Some(icon)));
        let mut data = self.data(window);
        data.uFlags = NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = NOTIFIED;
        let room = data.szTip.len() - 1;
        for (slot, unit) in data
            .szTip
            .iter_mut()
            .zip(view.tooltip.encode_utf16().take(room))
        {
            *slot = unit;
        }
        if let Some(icon) = self.icon.borrow().as_ref() {
            data.uFlags |= NIF_ICON;
            data.hIcon = icon.handle;
        }
        self.send(window, &data);
        drop(replaced);
    }

    fn send(&self, window: HWND, data: &NOTIFYICONDATAW) {
        if self.added.get() && unsafe { Shell_NotifyIconW(NIM_MODIFY, data) } != 0 {
            return;
        }
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, data) } != 0;
        self.added.set(added);
        unsafe {
            if added {
                KillTimer(window, RETRY_TIMER);
            } else {
                SetTimer(window, RETRY_TIMER, RETRY_MS, None);
            }
        }
    }

    fn open_menu(&self, window: HWND) {
        if self.menu_open.replace(true) {
            return;
        }
        if let Some(id) = self.picked(window) {
            self.choose(id);
        }
        self.menu_open.set(false);
    }

    fn picked(&self, window: HWND) -> Option<u32> {
        let entries = self.shared.view().entries;
        let mut at = POINT { x: 0, y: 0 };
        let picked = unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            for (index, entry) in entries.iter().enumerate() {
                let (flags, label) = match entry {
                    Entry::Separator => (MF_SEPARATOR, None),
                    Entry::Text(label) => (MF_STRING | MF_GRAYED, Some(label)),
                    Entry::Choice { label, .. } => (MF_STRING, Some(label)),
                };
                let label = label.map(|label| wide(&label.replace('&', "&&")));
                AppendMenuW(
                    menu,
                    flags,
                    index + 1,
                    label.as_ref().map_or(null(), |label| label.as_ptr()),
                );
            }
            GetCursorPos(&mut at);
            SetForegroundWindow(window);
            let picked = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY,
                at.x,
                at.y,
                0,
                window,
                null(),
            );
            PostMessageW(window, WM_NULL, 0, 0);
            DestroyMenu(menu);
            picked
        };
        let index = usize::try_from(picked).ok()?.checked_sub(1)?;
        match entries.get(index)? {
            Entry::Choice { id, .. } => Some(*id),
            Entry::Separator | Entry::Text(_) => None,
        }
    }

    fn choose(&self, id: u32) {
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        choose_aside(&self.tray.choose, id);
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state = unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const State).as_ref() };
    let Some(state) = state else {
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    match message {
        NOTIFIED => {
            match lparam as u32 & 0xffff {
                WM_LBUTTONUP => state.choose(state.tray.primary),
                WM_RBUTTONUP | WM_CONTEXTMENU => state.open_menu(window),
                _ => {}
            }
            0
        }
        REFRESH if state.shared.is_leaving() => {
            unsafe { DestroyWindow(window) };
            0
        }
        REFRESH | WM_TIMER => {
            state.refresh(window);
            0
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DISPLAYCHANGE => {
            state.refresh(window);
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(window) };
            0
        }
        WM_DESTROY => {
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &state.data(window));
                PostQuitMessage(0);
            }
            0
        }
        _ if message == state.taskbar_created => {
            state.added.set(false);
            state.refresh(window);
            0
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

pub(crate) fn run(tray: Tray, work: Work) -> io::Result<()> {
    follow_the_menu_theme();
    let class = wide(CLASS);
    let title = wide(&tray.id);
    let shared = Shared::new(tray.view.clone());
    let state = Box::new(State {
        tray,
        shared: Arc::clone(&shared),
        taskbar_created: unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
        added: Cell::new(false),
        menu_open: Cell::new(false),
        icon: RefCell::new(None),
    });
    let window = unsafe {
        let instance = GetModuleHandleW(null());
        let mut registered: WNDCLASSW = std::mem::zeroed();
        registered.lpfnWndProc = Some(on_message);
        registered.hInstance = instance;
        registered.lpszClassName = class.as_ptr();
        if RegisterClassW(&registered) == 0 {
            return Err(io::Error::last_os_error());
        }
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }
    unsafe {
        SetWindowLongPtrW(window, GWLP_USERDATA, (&raw const *state) as isize);
        ChangeWindowMessageFilterEx(window, state.taskbar_created, MSGFLT_ALLOW, null_mut());
    }
    state.refresh(window);
    let address = window as usize;
    let started = start_work(
        work,
        Updates {
            shared,
            wake: Box::new(move || {
                unsafe { PostMessageW(address as HWND, REFRESH, 0, 0) };
            }),
        },
    );
    if let Err(error) = started {
        unsafe { DestroyWindow(window) };
        return Err(error);
    }
    let mut message: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

pub fn copy_text(text: &str) -> io::Result<()> {
    let text = wide(text);
    let bytes = std::mem::size_of_val(text.as_slice());
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let copied = put_on_clipboard(&text, bytes);
        CloseClipboard();
        copied
    }
}

unsafe fn put_on_clipboard(text: &[u16], bytes: usize) -> io::Result<()> {
    unsafe {
        if EmptyClipboard() == 0 {
            return Err(io::Error::last_os_error());
        }
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        let target = GlobalLock(memory).cast::<u16>();
        if target.is_null() {
            let error = io::Error::last_os_error();
            GlobalFree(memory);
            return Err(error);
        }
        target.copy_from_nonoverlapping(text.as_ptr(), text.len());
        GlobalUnlock(memory);
        if SetClipboardData(u32::from(CF_UNICODETEXT), memory).is_null() {
            let error = io::Error::last_os_error();
            GlobalFree(memory);
            return Err(error);
        }
    }
    Ok(())
}
