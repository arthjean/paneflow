use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_FAIL,
    E_INVALIDARG, E_NOTIMPL, HANDLE, HGLOBAL, HWND, OLE_E_ADVISENOTSUPPORTED, POINT, S_OK,
};
use windows::Win32::System::Com::{
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, CLIPBOARD_FORMAT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop,
    IDropSource, IDropSource_Impl, OleDuplicateData, OleInitialize, OleUninitialize,
    ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{DROPFILES, SHCreateStdEnumFmtEtc};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetCursorPos, GetWindowThreadProcessId, MSG, PM_NOREMOVE, PeekMessageW,
    WindowFromPoint,
};
use windows::core::{BOOL, Error, HRESULT, Ref, Result, implement};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};

use super::offer::{Announced, Offer};
use super::picture::Picture;

const HEADER: usize = size_of::<DROPFILES>();

fn process_under_the_pointer() -> Option<(HWND, u32)> {
    let mut pointer = POINT::default();
    let mut process = 0;
    unsafe {
        GetCursorPos(&mut pointer).ok()?;
        let window = GetAncestor(WindowFromPoint(pointer), GA_ROOT);
        GetWindowThreadProcessId(window, Some(&mut process));
        (!window.is_invalid()).then_some((window, process))
    }
}

pub(super) struct WindowInFront(isize);

impl WindowInFront {
    pub(super) fn of(window: &gpui::Window) -> Option<Self> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(own) => Some(Self(own.hwnd.get())),
            _ => None,
        }
    }

    pub(super) fn is_covered(&self) -> bool {
        process_under_the_pointer().is_some_and(|(shown, _)| shown.0 as isize != self.0)
    }
}

struct SharedInput {
    here: u32,
    window: u32,
}

impl SharedInput {
    fn with(window: u32) -> Self {
        let mut message = MSG::default();
        let here = unsafe {
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
            GetCurrentThreadId()
        };
        if unsafe { AttachThreadInput(here, window, 1) } == 0 {
            log::warn!("drag: the pointer stays with the window");
        }
        Self { here, window }
    }
}

impl Drop for SharedInput {
    fn drop(&mut self) {
        unsafe { AttachThreadInput(self.here, self.window, 0) };
    }
}

enum Stage {
    Moving { _input: Option<SharedInput> },
    DroppedOnPaneflow,
    DroppedElsewhere,
}

struct Gesture {
    offer: Arc<Offer>,
    stage: RefCell<Stage>,
    failure: RefCell<Option<String>>,
}

impl Gesture {
    fn drop_here(&self) {
        *self.stage.borrow_mut() = match process_under_the_pointer() {
            Some((_, process)) if process == std::process::id() => Stage::DroppedOnPaneflow,
            _ => Stage::DroppedElsewhere,
        };
    }

    fn path(&self) -> std::result::Result<std::path::PathBuf, String> {
        if matches!(*self.stage.borrow(), Stage::DroppedElsewhere) {
            return self.offer.deliver();
        }
        match self.offer.announced() {
            Announced::Item { path, .. } => Ok(path),
            Announced::Refused(reason) => Err(reason),
            Announced::NotYet | Announced::Nothing => Err(String::new()),
        }
    }
}

struct Kept {
    format: FORMATETC,
    medium: STGMEDIUM,
}

impl Kept {
    fn answers(&self, asked: &FORMATETC) -> bool {
        self.format.cfFormat == asked.cfFormat && self.format.tymed & asked.tymed != 0
    }

    fn copy(&self) -> Result<STGMEDIUM> {
        let u = if self.medium.tymed == TYMED_ISTREAM.0 as u32 {
            STGMEDIUM_0 {
                pstm: unsafe { self.medium.u.pstm.clone() },
            }
        } else {
            let copied = unsafe {
                OleDuplicateData(
                    HANDLE(self.medium.u.hGlobal.0),
                    CLIPBOARD_FORMAT(self.format.cfFormat),
                    GMEM_MOVEABLE,
                )
            };
            if copied.is_invalid() {
                return Err(Error::from_thread());
            }
            STGMEDIUM_0 {
                hGlobal: HGLOBAL(copied.0),
            }
        };
        Ok(STGMEDIUM {
            tymed: self.medium.tymed,
            u,
            ..Default::default()
        })
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.medium) };
    }
}

#[implement(IDataObject)]
struct Files {
    gesture: Rc<Gesture>,
    kept: RefCell<Vec<Kept>>,
}

impl Files {
    fn of(gesture: &Rc<Gesture>) -> IDataObject {
        Self {
            gesture: Rc::clone(gesture),
            kept: RefCell::default(),
        }
        .into()
    }
}

#[implement(IDropSource)]
struct Source(Rc<Gesture>);

fn format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn is_the_format(asked: *const FORMATETC) -> bool {
    let Some(asked) = (unsafe { asked.as_ref() }) else {
        return false;
    };
    asked.cfFormat == CF_HDROP.0 && asked.tymed & TYMED_HGLOBAL.0 as u32 != 0
}

fn list_of(path: &Path) -> Vec<u8> {
    let header = DROPFILES {
        pFiles: HEADER as u32,
        fWide: true.into(),
        ..Default::default()
    };
    let header = unsafe { std::slice::from_raw_parts((&raw const header).cast::<u8>(), HEADER) };
    let mut list = header.to_vec();
    let names = path.as_os_str().encode_wide().chain([0, 0]);
    list.extend(names.flat_map(u16::to_ne_bytes));
    list
}

fn medium_holding(bytes: &[u8]) -> Result<STGMEDIUM> {
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }?;
    unsafe {
        let room = GlobalLock(memory);
        if room.is_null() {
            return Err(Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), room.cast(), bytes.len());
        let _ = GlobalUnlock(memory);
    }
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: memory },
        ..Default::default()
    })
}

#[allow(non_snake_case)]
impl IDataObject_Impl for Files_Impl {
    fn GetData(&self, asked: *const FORMATETC) -> Result<STGMEDIUM> {
        if !is_the_format(asked) {
            let asked = unsafe { asked.as_ref() }.ok_or(E_INVALIDARG)?;
            let kept = self.kept.borrow();
            let kept = kept.iter().find(|kept| kept.answers(asked));
            return kept.ok_or(DV_E_FORMATETC)?.copy();
        }
        match self.gesture.path() {
            Ok(path) => medium_holding(&list_of(&path)),
            Err(reason) => {
                *self.gesture.failure.borrow_mut() = Some(reason);
                Err(E_FAIL.into())
            }
        }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(DV_E_FORMATETC.into())
    }

    fn QueryGetData(&self, asked: *const FORMATETC) -> HRESULT {
        let is_kept = unsafe { asked.as_ref() }
            .is_some_and(|asked| self.kept.borrow().iter().any(|kept| kept.answers(asked)));
        if is_kept || is_the_format(asked) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, given: *mut FORMATETC) -> HRESULT {
        if let Some(given) = unsafe { given.as_mut() } {
            given.ptd = std::ptr::null_mut();
        }
        E_NOTIMPL
    }

    fn SetData(
        &self,
        format: *const FORMATETC,
        medium: *const STGMEDIUM,
        is_given: BOOL,
    ) -> Result<()> {
        let (Some(format), Some(medium)) = (unsafe { (format.as_ref(), medium.as_ref()) }) else {
            return Err(E_INVALIDARG.into());
        };
        let can_be_kept = [TYMED_HGLOBAL, TYMED_ISTREAM]
            .iter()
            .any(|kind| kind.0 as u32 == medium.tymed);
        if !is_given.as_bool() || !can_be_kept {
            return Err(E_NOTIMPL.into());
        }
        let given = Kept {
            format: *format,
            medium: medium.clone(),
        };
        let mut kept = self.kept.borrow_mut();
        let before = kept
            .iter_mut()
            .find(|kept| kept.format.cfFormat == format.cfFormat);
        match before {
            Some(before) => *before = given,
            None => kept.push(given),
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let mut formats = vec![format()];
        formats.extend(self.kept.borrow().iter().map(|kept| kept.format));
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

#[allow(non_snake_case)]
impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escaped: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escaped.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if keys.0 & MK_LBUTTON.0 != 0 {
            return S_OK;
        }
        self.0.drop_here();
        DRAGDROP_S_DROP
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn drag(offer: Arc<Offer>, side: i32, window: u32) -> std::result::Result<(), String> {
    offer.offered().as_ref().map_err(Clone::clone)?;
    let (path, is_a_folder, is_here) = match offer.announced() {
        Announced::Item {
            path,
            is_a_folder,
            is_here,
        } => (path, is_a_folder, is_here),
        Announced::Refused(reason) => return Err(reason),
        Announced::NotYet | Announced::Nothing => return Ok(()),
    };
    unsafe { OleInitialize(None) }.map_err(|error| error.message())?;
    let gesture = Rc::new(Gesture {
        offer,
        stage: RefCell::new(Stage::Moving {
            _input: Some(SharedInput::with(window)),
        }),
        failure: RefCell::new(None),
    });
    let files = Files::of(&gesture);
    let picture = Picture {
        path: &path,
        is_a_folder,
        is_here,
        side,
    };
    if let Err(error) = picture.show_with(&files) {
        log::warn!("drag: no picture under the pointer: {error}");
    }
    let source: IDropSource = Source(Rc::clone(&gesture)).into();
    let mut effect = DROPEFFECT_NONE;
    let ended = unsafe { DoDragDrop(&files, &source, DROPEFFECT_COPY, &mut effect) };
    drop((files, source));
    unsafe { OleUninitialize() };
    if let Some(reason) = gesture.failure.take().filter(|reason| !reason.is_empty()) {
        return Err(reason);
    }
    ended.ok().map_err(|error| error.message())
}

#[cfg(test)]
pub(in crate::terminal) struct Carried(Rc<Gesture>);

#[cfg(test)]
impl Carried {
    pub(in crate::terminal) fn new(offer: Arc<Offer>) -> Self {
        unsafe { OleInitialize(None) }.unwrap();
        Self(Rc::new(Gesture {
            offer,
            stage: RefCell::new(Stage::Moving { _input: None }),
            failure: RefCell::new(None),
        }))
    }

    pub(in crate::terminal) fn shown_paths(&self) -> Result<Vec<std::path::PathBuf>> {
        use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

        let files = Files::of(&self.0);
        unsafe {
            let mut medium = files.GetData(&format())?;
            let list = HDROP(medium.u.hGlobal.0);
            let paths = (0..DragQueryFileW(list, u32::MAX, None))
                .map(|index| {
                    let mut name = vec![0; 32 * 1024];
                    let length = DragQueryFileW(list, index, Some(&mut name)) as usize;
                    String::from_utf16(&name[..length]).unwrap().into()
                })
                .collect();
            ReleaseStgMedium(&mut medium);
            Ok(paths)
        }
    }

    pub(in crate::terminal) fn has_a_picture(&self) -> bool {
        use windows::Win32::System::Memory::GlobalSize;
        use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;

        const DRAWN_IMAGE_HEADER: usize = 24;

        let Announced::Item {
            path,
            is_a_folder,
            is_here,
        } = self.0.offer.announced()
        else {
            return false;
        };
        let files = Files::of(&self.0);
        let picture = Picture {
            path: &path,
            is_a_folder,
            is_here,
            side: 48,
        };
        picture.show_with(&files).unwrap();
        let bits = FORMATETC {
            cfFormat: unsafe { RegisterClipboardFormatW(windows::core::w!("DragImageBits").0) }
                as u16,
            ..format()
        };
        unsafe {
            let Ok(mut medium) = files.GetData(&bits) else {
                return false;
            };
            let memory = medium.u.hGlobal;
            let held =
                std::slice::from_raw_parts(GlobalLock(memory).cast::<u8>(), GlobalSize(memory));
            let pixels = held.get(DRAWN_IMAGE_HEADER..).unwrap_or_default();
            let is_painted = pixels.len() >= 48 * 48 * 4 && pixels.iter().any(|byte| *byte != 0);
            let _ = GlobalUnlock(memory);
            ReleaseStgMedium(&mut medium);
            is_painted && files.QueryGetData(&bits) == S_OK
        }
    }

    pub(in crate::terminal) fn drop_on_the_folder(&self, folder: &Path) -> Option<String> {
        use windows::Win32::Foundation::POINTL;
        use windows::Win32::System::Ole::IDropTarget;
        use windows::Win32::UI::Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName};
        use windows::core::HSTRING;

        let files = Files::of(&self.0);
        unsafe {
            let item: IShellItem =
                SHCreateItemFromParsingName(&HSTRING::from(folder), None).unwrap();
            let target: IDropTarget = item.BindToHandler(None, &BHID_SFUIObject).unwrap();
            let mut effect = DROPEFFECT_COPY;
            let point = POINTL::default();
            target
                .DragEnter(&files, MK_LBUTTON, point, &mut effect)
                .unwrap();
            assert_eq!(effect, DROPEFFECT_COPY, "the folder refuses the drag");
            *self.0.stage.borrow_mut() = Stage::DroppedElsewhere;
            let _ = target.Drop(&files, MODIFIERKEYS_FLAGS(0), point, &mut effect);
        }
        self.0.failure.take()
    }
}

pub(super) fn start(
    offer: Arc<Offer>,
    side: i32,
    ended: impl FnOnce(std::result::Result<(), String>) + Send + 'static,
) {
    if cfg!(test) {
        return;
    }
    let window = unsafe { GetCurrentThreadId() };
    let started = std::thread::Builder::new()
        .name("paneflow-drag".to_owned())
        .spawn(move || ended(drag(offer, side, window)));
    if let Err(error) = started {
        log::warn!("drag: {error}");
    }
}
