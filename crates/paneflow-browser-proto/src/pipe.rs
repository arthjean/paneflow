use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcessToken, WaitForSingleObject,
};

const PIPE_BUFFER: u32 = 64 * 1024;
const NO_TIMEOUT: u32 = u32::MAX;

fn wide(path: &Path) -> Vec<u16> {
    OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub fn current_user_sid() -> io::Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = owned(token)?;
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    let read = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            u32::try_from(buffer.len() * 8).unwrap_or(u32::MAX),
            &mut needed,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let length = (0..)
        .take_while(|&index| unsafe { *text.add(index) } != 0)
        .count();
    let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    unsafe { LocalFree(text.cast()) };
    Ok(value)
}

pub fn owner_only_sddl(user_sid: &str) -> String {
    format!("D:P(A;;GA;;;{user_sid})")
}

struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    fn owner_only() -> io::Result<Self> {
        let sddl: Vec<u16> = owner_only_sddl(&current_user_sid()?)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if converted == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

struct Event(OwnedHandle);

impl Event {
    fn new() -> io::Result<Self> {
        owned(unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) }).map(Self)
    }

    fn overlapped(&self) -> OVERLAPPED {
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = self.0.as_raw_handle();
        overlapped
    }
}

fn finish(
    handle: HANDLE,
    event: &Event,
    overlapped: &mut OVERLAPPED,
    timeout: Option<Duration>,
) -> io::Result<u32> {
    let wait = timeout.map_or(NO_TIMEOUT, |timeout| {
        u32::try_from(timeout.as_millis()).unwrap_or(NO_TIMEOUT - 1)
    });
    let waited = unsafe { WaitForSingleObject(event.0.as_raw_handle(), wait) };
    if waited == WAIT_TIMEOUT {
        unsafe { CancelIoEx(handle, overlapped) };
    } else if waited != WAIT_OBJECT_0 {
        let error = io::Error::last_os_error();
        unsafe { CancelIoEx(handle, overlapped) };
        let mut moved = 0u32;
        unsafe { GetOverlappedResult(handle, overlapped, &mut moved, 1) };
        return Err(error);
    }
    let mut moved = 0u32;
    if unsafe { GetOverlappedResult(handle, overlapped, &mut moved, 1) } == 0 {
        let error = io::Error::last_os_error();
        if waited == WAIT_TIMEOUT && error.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the pipe did not answer in time",
            ));
        }
        return Err(error);
    }
    Ok(moved)
}

pub struct PipeServer {
    handle: Option<OwnedHandle>,
}

impl PipeServer {
    pub fn create(name: &Path) -> io::Result<Self> {
        let descriptor = SecurityDescriptor::owner_only()?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        let name = wide(name);
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                PIPE_BUFFER,
                PIPE_BUFFER,
                0,
                &attributes,
            )
        };
        Ok(Self {
            handle: Some(owned(handle)?),
        })
    }

    pub fn accept(&mut self, timeout: Option<Duration>) -> io::Result<PipeStream> {
        let handle = self
            .handle
            .as_ref()
            .ok_or_else(|| io::Error::other("the pipe already accepted its client"))?
            .as_raw_handle();
        let event = Event::new()?;
        let mut overlapped = event.overlapped();
        if unsafe { ConnectNamedPipe(handle, &mut overlapped) } == 0 {
            let error = io::Error::last_os_error();
            match error.raw_os_error() {
                Some(code) if code == ERROR_PIPE_CONNECTED as i32 => {}
                Some(code) if code == ERROR_IO_PENDING as i32 => {
                    finish(handle, &event, &mut overlapped, timeout)?;
                }
                _ => return Err(error),
            }
        }
        let handle = self
            .handle
            .take()
            .ok_or_else(|| io::Error::other("the pipe already accepted its client"))?;
        Ok(PipeStream::from_handle(handle))
    }
}

pub fn connect(name: &Path) -> io::Result<PipeStream> {
    let name = wide(name);
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            std::ptr::null_mut(),
        )
    };
    Ok(PipeStream::from_handle(owned(handle)?))
}

struct Shared {
    handle: OwnedHandle,
    closed: AtomicBool,
}

#[derive(Clone)]
pub struct PipeStream {
    shared: Arc<Shared>,
    read_timeout: Arc<Mutex<Option<Duration>>>,
}

impl PipeStream {
    fn from_handle(handle: OwnedHandle) -> Self {
        Self {
            shared: Arc::new(Shared {
                handle,
                closed: AtomicBool::new(false),
            }),
            read_timeout: Arc::new(Mutex::new(None)),
        }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(self.clone())
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        *self
            .read_timeout
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = timeout;
        Ok(())
    }

    pub fn shutdown(&self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        unsafe { CancelIoEx(self.raw(), std::ptr::null()) };
    }

    pub fn server_process_id(&self) -> io::Result<u32> {
        let mut pid = 0u32;
        if unsafe { GetNamedPipeServerProcessId(self.raw(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(pid)
    }

    fn raw(&self) -> HANDLE {
        self.shared.handle.as_raw_handle()
    }

    fn closed(&self) -> bool {
        self.shared.closed.load(Ordering::SeqCst)
    }

    fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.closed() {
            return Ok(0);
        }
        let timeout = *self
            .read_timeout
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let event = Event::new()?;
        let mut overlapped = event.overlapped();
        let length = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let started = unsafe {
            ReadFile(
                self.raw(),
                buf.as_mut_ptr(),
                length,
                std::ptr::null_mut(),
                &mut overlapped,
            )
        };
        let result = if started != 0 {
            finish(self.raw(), &event, &mut overlapped, None)
        } else {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
                finish(self.raw(), &event, &mut overlapped, timeout)
            } else {
                Err(error)
            }
        };
        match result {
            Ok(read) => Ok(read as usize),
            Err(error) if ends_stream(&error) || self.closed() => Ok(0),
            Err(error) => Err(error),
        }
    }

    fn write_some(&self, buf: &[u8]) -> io::Result<usize> {
        if self.closed() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the pipe was shut down",
            ));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let event = Event::new()?;
        let mut overlapped = event.overlapped();
        let length = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let started = unsafe {
            WriteFile(
                self.raw(),
                buf.as_ptr(),
                length,
                std::ptr::null_mut(),
                &mut overlapped,
            )
        };
        if started == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
        }
        finish(self.raw(), &event, &mut overlapped, None).map(|written| written as usize)
    }
}

fn ends_stream(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(code) if code == ERROR_BROKEN_PIPE as i32
            || code == ERROR_PIPE_NOT_CONNECTED as i32
            || code == ERROR_OPERATION_ABORTED as i32
            || code == ERROR_MORE_DATA as i32
    )
}

impl std::fmt::Debug for PipeStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PipeStream")
            .field("closed", &self.closed())
            .finish()
    }
}

impl AsHandle for PipeStream {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.shared.handle.as_handle()
    }
}

impl Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_some(buf)
    }
}

impl Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_some(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_name(label: &str) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        std::path::PathBuf::from(format!(
            r"\\.\pipe\paneflow-proto-test-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn a_client_and_the_server_exchange_bytes_both_ways_at_once() {
        let name = unique_name("duplex");
        let mut server = PipeServer::create(&name).unwrap();
        let client = std::thread::spawn(move || {
            let mut stream = connect(&name).unwrap();
            let mut reader = stream.try_clone().unwrap();
            let pending = std::thread::spawn(move || {
                let mut buffer = [0u8; 5];
                reader.read_exact(&mut buffer).unwrap();
                buffer
            });
            std::thread::sleep(Duration::from_millis(50));
            stream.write_all(b"hello").unwrap();
            pending.join().unwrap()
        });
        let mut accepted = server.accept(Some(Duration::from_secs(30))).unwrap();
        let mut buffer = [0u8; 5];
        accepted.read_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, b"hello");
        accepted.write_all(b"world").unwrap();
        assert_eq!(&client.join().unwrap(), b"world");
    }

    #[test]
    fn a_second_server_on_the_same_name_is_refused() {
        let name = unique_name("first");
        let _first = PipeServer::create(&name).unwrap();
        assert!(PipeServer::create(&name).is_err());
    }

    #[test]
    fn a_read_past_its_timeout_fails_and_the_stream_still_works() {
        let name = unique_name("timeout");
        let mut server = PipeServer::create(&name).unwrap();
        let mut client = connect(&name).unwrap();
        let mut accepted = server.accept(Some(Duration::from_secs(30))).unwrap();
        accepted
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let mut buffer = [0u8; 1];
        let error = accepted.read(&mut buffer).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        client.write_all(b"x").unwrap();
        accepted.set_read_timeout(None).unwrap();
        assert_eq!(accepted.read(&mut buffer).unwrap(), 1);
    }

    #[test]
    fn a_shutdown_ends_a_pending_read_and_closing_the_client_ends_the_server_s_stream() {
        let name = unique_name("shutdown");
        let mut server = PipeServer::create(&name).unwrap();
        let client = connect(&name).unwrap();
        let mut accepted = server.accept(Some(Duration::from_secs(30))).unwrap();
        let mut reader = client.try_clone().unwrap();
        let pending = std::thread::spawn(move || {
            let mut buffer = [0u8; 1];
            reader.read(&mut buffer).unwrap()
        });
        std::thread::sleep(Duration::from_millis(100));
        client.shutdown();
        assert_eq!(pending.join().unwrap(), 0);
        drop(client);
        let mut buffer = [0u8; 1];
        assert_eq!(accepted.read(&mut buffer).unwrap(), 0);
    }

    #[test]
    fn the_client_sees_this_process_as_the_server() {
        let name = unique_name("server-pid");
        let _server = PipeServer::create(&name).unwrap();
        let client = connect(&name).unwrap();
        assert_eq!(client.server_process_id().unwrap(), std::process::id());
    }

    #[test]
    fn the_descriptor_grants_the_current_user_alone() {
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-"), "{sid}");
        assert_eq!(owner_only_sddl(&sid), format!("D:P(A;;GA;;;{sid})"));
    }
}
