#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::{CStr, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, STATUS_PENDING};
use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
use windows_sys::Win32::System::Diagnostics::Debug::{
    IMAGE_DIRECTORY_ENTRY_IMPORT, IMAGE_NT_HEADERS64,
};
use windows_sys::Win32::System::IO::{LPOVERLAPPED_COMPLETION_ROUTINE, OVERLAPPED};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::SystemServices::{IMAGE_DOS_HEADER, IMAGE_IMPORT_DESCRIPTOR};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

use crate::support;

const DEADLINE: Duration = Duration::from_secs(30);
const IMPORT_BY_ORDINAL: usize = 1 << (usize::BITS - 1);

type ReadChanges = unsafe extern "system" fn(
    HANDLE,
    *mut c_void,
    u32,
    i32,
    u32,
    *mut u32,
    *mut OVERLAPPED,
    LPOVERLAPPED_COMPLETION_ROUTINE,
) -> i32;
type OnHandle = unsafe extern "system" fn(HANDLE) -> i32;

static READ_CHANGES: OnceLock<ReadChanges> = OnceLock::new();
static CANCEL_IO: OnceLock<OnHandle> = OnceLock::new();
static CLOSE_HANDLE: OnceLock<OnHandle> = OnceLock::new();

static WATCHED_FOLDER: OnceLock<String> = OnceLock::new();
static PENDING_READS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
static RELEASING_THREAD: AtomicU32 = AtomicU32::new(0);
static FOLDER_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static RELEASE_HELD: AtomicBool = AtomicBool::new(false);
static RELEASE_ALLOWED: AtomicBool = AtomicBool::new(false);
static FOLDER_CLOSED: AtomicBool = AtomicBool::new(false);
static READ_AFTER_CLOSE: AtomicBool = AtomicBool::new(false);
static RELEASED: AtomicBool = AtomicBool::new(false);

fn within_deadline(mut reached: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + DEADLINE;
    while !reached() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

fn is_watched_folder(handle: HANDLE) -> bool {
    let mut buffer = [0u16; 1024];
    let length =
        unsafe { GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0) }
            as usize;
    let path = buffer.get(..length).map(String::from_utf16_lossy);
    path.as_ref() == WATCHED_FOLDER.get()
}

fn on_releasing_thread() -> bool {
    RELEASING_THREAD.load(SeqCst) == unsafe { GetCurrentThreadId() }
}

unsafe extern "system" fn read_changes(
    handle: HANDLE,
    buffer: *mut c_void,
    length: u32,
    subtree: i32,
    filter: u32,
    returned: *mut u32,
    overlapped: *mut OVERLAPPED,
    completion: LPOVERLAPPED_COMPLETION_ROUTINE,
) -> i32 {
    if on_releasing_thread()
        && FOLDER_CLOSED.load(SeqCst)
        && !RELEASED.load(SeqCst)
        && FOLDER_HANDLE.load(SeqCst) == handle
    {
        READ_AFTER_CLOSE.store(true, SeqCst);
        return 0;
    }
    PENDING_READS
        .lock()
        .unwrap()
        .push((handle as usize, overlapped as usize));
    let original = READ_CHANGES.get().unwrap();
    unsafe {
        original(
            handle, buffer, length, subtree, filter, returned, overlapped, completion,
        )
    }
}

unsafe extern "system" fn cancel_io(handle: HANDLE) -> i32 {
    if !RELEASE_HELD.load(SeqCst) && is_watched_folder(handle) {
        complete_the_pending_read(handle);
        RELEASING_THREAD.store(unsafe { GetCurrentThreadId() }, SeqCst);
        FOLDER_HANDLE.store(handle, SeqCst);
        RELEASE_HELD.store(true, SeqCst);
        within_deadline(|| RELEASE_ALLOWED.load(SeqCst));
    }
    unsafe { CANCEL_IO.get().unwrap()(handle) }
}

fn complete_the_pending_read(handle: HANDLE) {
    let pending = PENDING_READS
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(folder, _)| *folder == handle as usize)
        .map(|(_, overlapped)| *overlapped as *const OVERLAPPED)
        .unwrap();
    std::fs::write(
        Path::new(WATCHED_FOLDER.get().unwrap()).join("late-change"),
        "",
    )
    .unwrap();
    assert!(within_deadline(|| {
        let status = unsafe { std::ptr::read_volatile(&raw const (*pending).Internal) };
        status != STATUS_PENDING as usize
    }));
}

unsafe extern "system" fn close_handle(handle: HANDLE) -> i32 {
    let closed = unsafe { CLOSE_HANDLE.get().unwrap()(handle) };
    if on_releasing_thread() {
        if FOLDER_CLOSED.load(SeqCst) {
            RELEASED.store(true, SeqCst);
        } else if FOLDER_HANDLE.load(SeqCst) == handle {
            FOLDER_CLOSED.store(true, SeqCst);
        }
    }
    closed
}

unsafe fn redirect_import(name: &CStr, replacement: usize, keep_original: impl Fn(usize)) {
    let mut redirected = false;
    unsafe {
        let image = GetModuleHandleW(std::ptr::null()).cast::<u8>();
        let dos = image.cast::<IMAGE_DOS_HEADER>();
        let headers = image
            .add((*dos).e_lfanew as usize)
            .cast::<IMAGE_NT_HEADERS64>();
        let imports =
            (*headers).OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT as usize];
        let mut library = image
            .add(imports.VirtualAddress as usize)
            .cast::<IMAGE_IMPORT_DESCRIPTOR>();
        while (*library).FirstThunk != 0 {
            let mut entry = image
                .add((*library).Anonymous.OriginalFirstThunk as usize)
                .cast::<usize>();
            let mut slot = image.add((*library).FirstThunk as usize).cast::<usize>();
            while *entry != 0 {
                if *entry & IMPORT_BY_ORDINAL == 0
                    && CStr::from_ptr(image.add(*entry + size_of::<u16>()).cast()) == name
                {
                    keep_original(*slot);
                    let mut protection: PAGE_PROTECTION_FLAGS = 0;
                    let size = size_of::<usize>();
                    assert_ne!(
                        VirtualProtect(slot.cast(), size, PAGE_READWRITE, &mut protection),
                        0
                    );
                    slot.write(replacement);
                    VirtualProtect(slot.cast(), size, protection, &mut protection);
                    redirected = true;
                }
                entry = entry.add(1);
                slot = slot.add(1);
            }
            library = library.add(1);
        }
    }
    assert!(redirected, "{name:?} is not imported by this test");
}

fn hold_the_release_of(folder: &Path) {
    let folder = std::fs::canonicalize(folder).unwrap();
    WATCHED_FOLDER
        .set(folder.to_str().unwrap().to_string())
        .unwrap();
    unsafe {
        redirect_import(
            c"ReadDirectoryChangesW",
            read_changes as *const () as usize,
            |original| {
                READ_CHANGES.get_or_init(|| std::mem::transmute::<usize, ReadChanges>(original));
            },
        );
        redirect_import(c"CancelIo", cancel_io as *const () as usize, |original| {
            CANCEL_IO.get_or_init(|| std::mem::transmute::<usize, OnHandle>(original));
        });
        redirect_import(
            c"CloseHandle",
            close_handle as *const () as usize,
            |original| {
                CLOSE_HANDLE.get_or_init(|| std::mem::transmute::<usize, OnHandle>(original));
            },
        );
    }
}

#[test]
fn the_home_can_be_deleted_while_a_stopped_server_still_releases_its_config_watch() {
    let home = tempfile::tempdir().unwrap().keep();
    std::fs::write(home.join("paneflow.json"), "{}").unwrap();
    hold_the_release_of(&home);
    let server = support::open(&home).unwrap_or_else(|error| panic!("{error}"));
    assert!(
        within_deadline(|| {
            let reads = PENDING_READS.lock().unwrap();
            reads
                .iter()
                .any(|(folder, _)| is_watched_folder(*folder as HANDLE))
        }),
        "the server never watched its home"
    );

    server.stop();
    assert!(
        within_deadline(|| RELEASE_HELD.load(SeqCst)),
        "the stopped server never released its config watch"
    );
    drop(
        paneflow_host::bootstrap::OwnerLock::acquire(&home, DEADLINE)
            .expect("the stopped server lets go of its home"),
    );
    let deleted = std::fs::remove_dir_all(&home);
    let left_behind = home.exists();
    let still_watched = !FOLDER_CLOSED.load(SeqCst);
    RELEASE_ALLOWED.store(true, SeqCst);
    assert!(
        within_deadline(|| RELEASED.load(SeqCst)),
        "the config watch was never released"
    );

    assert!(still_watched, "the watch was released before the deletion");
    deleted.expect("the home is deleted");
    assert!(!left_behind, "the deleted home is still there");
    assert!(
        !READ_AFTER_CLOSE.load(SeqCst),
        "the released watch read its closed folder handle again, which hangs a deletion that reuses the handle"
    );
}
