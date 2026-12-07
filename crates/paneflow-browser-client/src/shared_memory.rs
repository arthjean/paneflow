#[cfg(unix)]
mod imp {
    use std::collections::VecDeque;
    use std::io::{self, Read};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::net::UnixStream;

    pub type SharedFd = OwnedFd;

    const MAX_FDS_PER_READ: usize = 16;

    pub struct Mapping {
        base: *const u8,
        len: usize,
        _fd: OwnedFd,
    }

    unsafe impl Send for Mapping {}
    unsafe impl Sync for Mapping {}

    impl Mapping {
        pub fn read_only(fd: OwnedFd, len: usize) -> Result<Self, String> {
            if len == 0 {
                return Err("a frame slot cannot be empty".to_string());
            }
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstat(fd.as_raw_fd(), &mut stat) } != 0 {
                return Err(format!(
                    "cannot inspect a frame slot: {}",
                    io::Error::last_os_error()
                ));
            }
            let size = usize::try_from(stat.st_size).unwrap_or(0);
            if size < len {
                return Err(format!(
                    "a frame slot holds {size} bytes, fewer than the {len} its frames need"
                ));
            }
            let base = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    fd.as_raw_fd(),
                    0,
                )
            };
            if base == libc::MAP_FAILED {
                return Err(format!(
                    "cannot map a frame slot: {}",
                    io::Error::last_os_error()
                ));
            }
            Ok(Self {
                base: base.cast(),
                len,
                _fd: fd,
            })
        }

        pub fn bytes(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.base, self.len) }
        }

        pub fn try_clone_fd(&self) -> io::Result<OwnedFd> {
            self._fd.try_clone()
        }
    }

    impl Drop for Mapping {
        fn drop(&mut self) {
            unsafe {
                libc::munmap(self.base.cast_mut().cast(), self.len);
            }
        }
    }

    pub type StreamReader = FdReader;

    pub struct FdReader {
        stream: UnixStream,
        fds: VecDeque<OwnedFd>,
    }

    impl FdReader {
        pub fn new(stream: UnixStream) -> Self {
            Self {
                stream,
                fds: VecDeque::new(),
            }
        }

        pub fn take_fds(&mut self, count: usize) -> Option<Vec<OwnedFd>> {
            if self.fds.len() < count {
                self.fds.clear();
                return None;
            }
            Some(self.fds.drain(..count).collect())
        }

        pub fn adopt_handles(&mut self, values: &[u64]) -> Result<(), String> {
            Err(format!(
                "{} handle values arrived, but frame slots travel as descriptors on this platform",
                values.len()
            ))
        }

        pub fn stream(&self) -> &UnixStream {
            &self.stream
        }
    }

    impl Read for FdReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let payload = std::mem::size_of::<i32>() * MAX_FDS_PER_READ;
            let space = unsafe { libc::CMSG_SPACE(payload as u32) } as usize;
            let mut control = vec![0u8; space];
            let mut iov = libc::iovec {
                iov_base: buf.as_mut_ptr().cast(),
                iov_len: buf.len(),
            };
            let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
            header.msg_iov = &mut iov;
            header.msg_iovlen = 1;
            header.msg_control = control.as_mut_ptr().cast();
            header.msg_controllen = space as _;
            let read = loop {
                let read =
                    unsafe { libc::recvmsg(self.stream.as_raw_fd(), &mut header, cloexec_flag()) };
                if read >= 0 {
                    break read as usize;
                }
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            };
            unsafe {
                let mut cmsg = libc::CMSG_FIRSTHDR(&header);
                while !cmsg.is_null() {
                    if (*cmsg).cmsg_level == libc::SOL_SOCKET
                        && (*cmsg).cmsg_type == libc::SCM_RIGHTS
                    {
                        let data = libc::CMSG_DATA(cmsg);
                        let header_len = libc::CMSG_LEN(0) as usize;
                        let bytes = ((*cmsg).cmsg_len as usize).saturating_sub(header_len);
                        let count = bytes / std::mem::size_of::<i32>();
                        for index in 0..count {
                            let mut raw = 0i32;
                            std::ptr::copy_nonoverlapping(
                                data.add(index * std::mem::size_of::<i32>()),
                                std::ptr::addr_of_mut!(raw).cast::<u8>(),
                                std::mem::size_of::<i32>(),
                            );
                            if raw >= 0 {
                                self.fds.push_back(OwnedFd::from_raw_fd(raw));
                            }
                        }
                    }
                    cmsg = libc::CMSG_NXTHDR(&header, cmsg);
                }
            }
            Ok(read)
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn cloexec_flag() -> libc::c_int {
        libc::MSG_CMSG_CLOEXEC
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn cloexec_flag() -> libc::c_int {
        0
    }

    #[cfg(test)]
    pub fn anonymous_for_test(contents: &[u8]) -> OwnedFd {
        use std::io::Write;
        let mut file = tempfile::tempfile().expect("a temporary file");
        file.write_all(contents).expect("written");
        OwnedFd::from(file)
    }
}

#[cfg(windows)]
mod imp {
    use std::collections::VecDeque;
    use std::io::{self, Read};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::Memory::{
        FILE_MAP_READ, MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION,
        MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile, VirtualQuery,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    use crate::transport::Stream;

    pub type SharedFd = OwnedHandle;

    pub struct Mapping {
        base: *const u8,
        len: usize,
        _handle: OwnedHandle,
    }

    unsafe impl Send for Mapping {}
    unsafe impl Sync for Mapping {}

    impl Mapping {
        pub fn read_only(handle: OwnedHandle, len: usize) -> Result<Self, String> {
            if len == 0 {
                return Err("a frame slot cannot be empty".to_string());
            }
            let view = unsafe { MapViewOfFile(handle.as_raw_handle(), FILE_MAP_READ, 0, 0, 0) };
            if view.Value.is_null() {
                return Err(format!(
                    "cannot map a frame slot: {}",
                    io::Error::last_os_error()
                ));
            }
            let mapping = Self {
                base: view.Value.cast_const().cast(),
                len,
                _handle: handle,
            };
            let mut region: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            let described = unsafe {
                VirtualQuery(
                    view.Value.cast_const(),
                    &mut region,
                    std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if described == 0 || region.State != MEM_COMMIT || region.Type != MEM_MAPPED {
                return Err(
                    "a frame slot has no memory behind its pages, so the window refuses it"
                        .to_string(),
                );
            }
            if region.RegionSize < len {
                return Err(format!(
                    "a frame slot holds {} bytes, fewer than the {len} its frames need",
                    region.RegionSize
                ));
            }
            Ok(mapping)
        }

        pub fn bytes(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.base, self.len) }
        }
    }

    impl Drop for Mapping {
        fn drop(&mut self) {
            unsafe {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.base.cast_mut().cast(),
                });
            }
        }
    }

    pub type StreamReader = FdReader;

    pub struct FdReader {
        stream: Stream,
        source: Option<OwnedHandle>,
        handles: VecDeque<OwnedHandle>,
    }

    impl FdReader {
        pub fn from_process(stream: Stream, source: Option<OwnedHandle>) -> Self {
            Self {
                stream,
                source,
                handles: VecDeque::new(),
            }
        }

        pub fn take_fds(&mut self, count: usize) -> Option<Vec<OwnedHandle>> {
            if self.handles.len() < count {
                self.handles.clear();
                return None;
            }
            Some(self.handles.drain(..count).collect())
        }

        pub fn adopt_handles(&mut self, values: &[u64]) -> Result<(), String> {
            self.handles.clear();
            let most = paneflow_browser_proto::surface::FRAME_SLOTS as usize;
            if values.len() > most {
                return Err(format!(
                    "the browser engine lent {} handles, more handles than the {most} of one frame pool",
                    values.len()
                ));
            }
            let source = self
                .source
                .as_ref()
                .ok_or("the browser engine's process is not known to the window")?;
            for value in values {
                let remote = usize::try_from(*value)
                    .map_err(|_| format!("the handle value {value} does not fit this process"))?;
                let mut local: HANDLE = std::ptr::null_mut();
                let duplicated = unsafe {
                    DuplicateHandle(
                        source.as_raw_handle(),
                        remote as HANDLE,
                        GetCurrentProcess(),
                        &mut local,
                        0,
                        0,
                        DUPLICATE_SAME_ACCESS,
                    )
                };
                if duplicated == 0 || local.is_null() {
                    self.handles.clear();
                    return Err(format!(
                        "cannot take handle {value} from the browser engine: {}",
                        io::Error::last_os_error()
                    ));
                }
                self.handles
                    .push_back(unsafe { OwnedHandle::from_raw_handle(local) });
            }
            Ok(())
        }

        pub fn stream(&self) -> &Stream {
            &self.stream
        }
    }

    impl Read for FdReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.stream.read(buf)
        }
    }

    #[cfg(test)]
    pub fn anonymous_for_test(contents: &[u8]) -> OwnedHandle {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, PAGE_READWRITE,
        };
        let size = u32::try_from(contents.len()).expect("a small test section");
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                size,
                std::ptr::null(),
            )
        };
        assert!(!handle.is_null(), "a test section");
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let view = unsafe { MapViewOfFile(handle.as_raw_handle(), FILE_MAP_WRITE, 0, 0, 0) };
        assert!(!view.Value.is_null(), "a writable view");
        unsafe {
            std::ptr::copy_nonoverlapping(contents.as_ptr(), view.Value.cast(), contents.len());
            UnmapViewOfFile(view);
        }
        handle
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, PAGE_READWRITE, SEC_RESERVE};

        #[test]
        fn a_frame_slot_with_no_memory_behind_its_pages_is_refused() {
            let handle = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    PAGE_READWRITE | SEC_RESERVE,
                    0,
                    1 << 20,
                    std::ptr::null(),
                )
            };
            assert!(!handle.is_null(), "a reserved test section");
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            let Err(reason) = Mapping::read_only(handle, 4096) else {
                panic!("a slot whose pages hold no memory was mapped");
            };
            assert!(reason.contains("no memory"), "{reason}");
        }

        #[test]
        fn each_handles_message_replaces_the_last_and_may_not_exceed_one_pool() {
            use std::os::windows::io::BorrowedHandle;
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let name = std::path::PathBuf::from(format!(
                r"\\.\pipe\paneflow-client-test-handles-{}",
                std::process::id()
            ));
            let mut server = paneflow_browser_proto::pipe::PipeServer::create(&name).unwrap();
            let _host_end = paneflow_browser_proto::pipe::connect(&name).unwrap();
            let window_end = server
                .accept(Some(std::time::Duration::from_secs(30)))
                .unwrap();
            let engine = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) }
                .try_clone_to_owned()
                .unwrap();
            let mut reader = FdReader::from_process(window_end, Some(engine));
            let section = anonymous_for_test(&[1u8; 16]);
            let value = section.as_raw_handle() as u64;
            let too_many = vec![value; paneflow_browser_proto::surface::FRAME_SLOTS as usize + 1];
            let refused = reader.adopt_handles(&too_many).unwrap_err();
            assert!(refused.contains("more handles"), "{refused}");
            assert!(reader.take_fds(1).is_none());
            reader.adopt_handles(&[value]).unwrap();
            reader.adopt_handles(&[value, value]).unwrap();
            assert_eq!(reader.take_fds(2).map(|handles| handles.len()), Some(2));
            assert!(reader.take_fds(1).is_none());
        }

        #[test]
        fn a_committed_frame_slot_maps_its_bytes() {
            let mapping = Mapping::read_only(anonymous_for_test(&[7u8; 64]), 64).unwrap();
            assert_eq!(mapping.bytes(), &[7u8; 64]);
        }
    }
}

pub use imp::*;
