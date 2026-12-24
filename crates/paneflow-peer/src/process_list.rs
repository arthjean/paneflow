use std::io;

use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemProcessInformation,
};
use windows_sys::Win32::Foundation::{
    RtlNtStatusToDosError, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING,
};

use crate::{Lifetime, ParentLink};

const FIRST_ROOM: usize = 512 * 1024;
const SPARE_ROOM: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsProcessEntry {
    pub pid: u32,
    pub parent_pid: u32,
    pub started_at: Option<u64>,
    pub name: String,
}

impl WindowsProcessEntry {
    pub fn is_child_of(&self, parent: Lifetime) -> bool {
        ParentLink {
            pid: self.pid,
            parent_pid: self.parent_pid,
            started_at: self.started_at,
        }
        .is_child_of(parent)
    }
}

#[repr(C)]
struct ListedProcess {
    next_entry_offset: u32,
    thread_count: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    thread_count_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UNICODE_STRING,
    base_priority: i32,
    pid: usize,
    parent_pid: usize,
}

const _: () = assert!(std::mem::offset_of!(ListedProcess, create_time) == 32);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::offset_of!(ListedProcess, parent_pid) == 88);

fn read_listing() -> io::Result<Vec<u64>> {
    let mut room = FIRST_ROOM;
    loop {
        let mut buffer = vec![0u64; room.div_ceil(size_of::<u64>())];
        let size = (buffer.len() * size_of::<u64>()) as u32;
        let mut needed = 0;
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buffer.as_mut_ptr().cast(),
                size,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            room = (needed as usize).max(room) + SPARE_ROOM;
            continue;
        }
        if status < 0 {
            let code = unsafe { RtlNtStatusToDosError(status) };
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        return Ok(buffer);
    }
}

pub fn windows_processes() -> io::Result<Vec<WindowsProcessEntry>> {
    let buffer = read_listing()?;
    let mut entries = Vec::with_capacity(512);
    let mut at = buffer.as_ptr().cast::<u8>();
    loop {
        let listed = unsafe { &*at.cast::<ListedProcess>() };
        let name = if listed.image_name.Buffer.is_null() {
            String::new()
        } else {
            String::from_utf16_lossy(unsafe {
                std::slice::from_raw_parts(
                    listed.image_name.Buffer,
                    usize::from(listed.image_name.Length) / size_of::<u16>(),
                )
            })
        };
        entries.push(WindowsProcessEntry {
            pid: listed.pid as u32,
            parent_pid: listed.parent_pid as u32,
            started_at: u64::try_from(listed.create_time)
                .ok()
                .filter(|started_at| *started_at != 0),
            name,
        });
        if listed.next_entry_offset == 0 {
            return Ok(entries);
        }
        at = unsafe { at.add(listed.next_entry_offset as usize) };
    }
}

pub(crate) fn listed_start_time(pid: u32) -> Option<u64> {
    windows_processes()
        .ok()?
        .into_iter()
        .find(|entry| entry.pid == pid)?
        .started_at
}
