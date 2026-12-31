use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_FAIL,
    E_NOTIMPL, HWND, OLE_E_ADVISENOTSUPPORTED, POINT, S_OK,
};
use windows::Win32::System::Com::{
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, IDropSource,
    IDropSource_Impl, OleInitialize, OleUninitialize,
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

pub(super) fn is_covered(window: &gpui::Window) -> bool {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::Win32(own) = handle.as_raw() else {
        return false;
    };
    process_under_the_pointer().is_some_and(|(shown, _)| shown.0 as isize != own.hwnd.get())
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

#[implement(IDataObject)]
struct Files(Rc<Gesture>);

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
            return Err(DV_E_FORMATETC.into());
        }
        match self.0.path() {
            Ok(path) => medium_holding(&list_of(&path)),
            Err(reason) => {
                *self.0.failure.borrow_mut() = Some(reason);
                Err(E_FAIL.into())
            }
        }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(DV_E_FORMATETC.into())
    }

    fn QueryGetData(&self, asked: *const FORMATETC) -> HRESULT {
        if is_the_format(asked) {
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

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        unsafe { SHCreateStdEnumFmtEtc(&[format()]) }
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

fn drag(offer: Arc<Offer>, window: u32) -> std::result::Result<(), String> {
    offer.offered().as_ref().map_err(Clone::clone)?;
    match offer.announced() {
        Announced::Item { .. } => {}
        Announced::Refused(reason) => return Err(reason),
        Announced::NotYet | Announced::Nothing => return Ok(()),
    }
    unsafe { OleInitialize(None) }.map_err(|error| error.message())?;
    let gesture = Rc::new(Gesture {
        offer,
        stage: RefCell::new(Stage::Moving {
            _input: Some(SharedInput::with(window)),
        }),
        failure: RefCell::new(None),
    });
    let files: IDataObject = Files(Rc::clone(&gesture)).into();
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
        use windows::Win32::System::Ole::ReleaseStgMedium;
        use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

        let files: IDataObject = Files(Rc::clone(&self.0)).into();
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

    pub(in crate::terminal) fn drop_on_the_folder(&self, folder: &Path) -> Option<String> {
        use windows::Win32::Foundation::POINTL;
        use windows::Win32::System::Ole::IDropTarget;
        use windows::Win32::UI::Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName};
        use windows::core::HSTRING;

        let files: IDataObject = Files(Rc::clone(&self.0)).into();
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
    ended: impl FnOnce(std::result::Result<(), String>) + Send + 'static,
) {
    if cfg!(test) {
        return;
    }
    let window = unsafe { GetCurrentThreadId() };
    let started = std::thread::Builder::new()
        .name("paneflow-drag".to_owned())
        .spawn(move || ended(drag(offer, window)));
    if let Err(error) = started {
        log::warn!("drag: {error}");
    }
}
