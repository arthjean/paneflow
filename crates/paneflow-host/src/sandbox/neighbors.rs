use std::io::{Error, ErrorKind, Result};
use std::sync::OnceLock;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, HANDLE, LocalFree, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSID, SECURITY_ATTRIBUTES};
use windows_sys::Win32::System::Threading::{
    AddIntegrityLabelToBoundaryDescriptor, AddSIDToBoundaryDescriptor, CreateBoundaryDescriptorW,
    CreateEventW, CreateMutexW, CreatePrivateNamespaceW, DeleteBoundaryDescriptor, OpenEventW,
    OpenPrivateNamespaceW, ReleaseMutex, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject,
};

use super::windows::current_user_sid;

const NAMESPACE: &str = "paneflow-sandbox";

const ORDINARY_LEVEL_SID: &str = "S-1-16-8192";

const NEIGHBOR_PATIENCE: Duration = Duration::from_secs(60);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct Allocated(*mut core::ffi::c_void);

impl Drop for Allocated {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn sid(text: &str) -> Result<Allocated> {
    let mut parsed: PSID = std::ptr::null_mut();
    if unsafe { ConvertStringSidToSidW(wide(text).as_ptr(), &mut parsed) } == 0 {
        return Err(Error::last_os_error());
    }
    Ok(Allocated(parsed))
}

struct Boundary(HANDLE);

impl Drop for Boundary {
    fn drop(&mut self) {
        unsafe { DeleteBoundaryDescriptor(self.0) };
    }
}

fn with_attributes<T>(make: impl FnOnce(&SECURITY_ATTRIBUTES) -> Result<T>) -> Result<T> {
    let user = current_user_sid().map_err(Error::other)?;
    let text = wide(&format!("D:P(A;;GA;;;{user})(A;;GA;;;SY)S:(ML;;NW;;;ME)"));
    let mut descriptor = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(Error::last_os_error());
    }
    let descriptor = Allocated(descriptor);
    make(&SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    })
}

fn enter_the_namespace() -> Result<()> {
    let mut boundary = Boundary(unsafe { CreateBoundaryDescriptorW(wide(NAMESPACE).as_ptr(), 0) });
    if boundary.0.is_null() {
        return Err(Error::last_os_error());
    }
    let user = sid(&current_user_sid().map_err(Error::other)?)?;
    let level = sid(ORDINARY_LEVEL_SID)?;
    if unsafe { AddSIDToBoundaryDescriptor(&mut boundary.0, user.0) } == 0
        || unsafe { AddIntegrityLabelToBoundaryDescriptor(&mut boundary.0, level.0) } == 0
    {
        return Err(Error::last_os_error());
    }
    with_attributes(|attributes| {
        let name = wide(NAMESPACE);
        let mut error = Error::from(ErrorKind::NotFound);
        for _ in 0..100 {
            if !unsafe { CreatePrivateNamespaceW(attributes, boundary.0, name.as_ptr()) }.is_null()
            {
                return Ok(());
            }
            error = Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
                return Err(error);
            }
            if !unsafe { OpenPrivateNamespaceW(boundary.0, name.as_ptr()) }.is_null() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(error)
    })
}

fn name_of(object: &str) -> Result<Vec<u16>> {
    static ENTERED: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    ENTERED
        .get_or_init(|| enter_the_namespace().map_err(|error| error.to_string()))
        .clone()
        .map_err(Error::other)?;
    Ok(wide(&format!("{NAMESPACE}\\{object}")))
}

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

impl Owned {
    fn of(handle: HANDLE) -> Result<Self> {
        if handle.is_null() {
            Err(Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

pub(super) struct Turn(Owned);

impl Turn {
    pub(super) fn take() -> Result<Self> {
        let name = name_of("turn")?;
        let turn = with_attributes(|attributes| {
            Owned::of(unsafe { CreateMutexW(attributes, 0, name.as_ptr()) })
        })?;
        match unsafe { WaitForSingleObject(turn.0, NEIGHBOR_PATIENCE.as_millis() as u32) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(turn)),
            _ => Err(Error::other(
                "another Paneflow server is changing the rights of a sandbox",
            )),
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        unsafe { ReleaseMutex(self.0.0) };
    }
}

pub(crate) struct Presence {
    _event: Owned,
}

unsafe impl Send for Presence {}

impl Presence {
    pub(super) fn in_folder(sid: &str) -> Result<Self> {
        let name = name_of(sid)?;
        with_attributes(|attributes| {
            Owned::of(unsafe { CreateEventW(attributes, 1, 0, name.as_ptr()) })
        })
        .map(|event| Self { _event: event })
    }

    pub(super) fn exists_in(sid: &str) -> Result<bool> {
        let name = name_of(sid)?;
        match Owned::of(unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) }) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}
