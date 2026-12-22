use std::alloc::{GlobalAlloc, Layout, System};

struct CountingAllocator;

thread_local! {
    static THREAD_ALLOCATED_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static THREAD_LIVE_BYTES: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

fn count_on_this_thread(bytes: u64) {
    let _ = THREAD_ALLOCATED_BYTES.try_with(|allocated| allocated.set(allocated.get() + bytes));
}

fn move_live_on_this_thread(delta: i64) {
    let _ = THREAD_LIVE_BYTES.try_with(|live| live.set(live.get() + delta));
}

pub(crate) fn allocated_bytes_on_this_thread() -> u64 {
    THREAD_ALLOCATED_BYTES.with(std::cell::Cell::get)
}

pub(crate) fn live_bytes_on_this_thread() -> i64 {
    THREAD_LIVE_BYTES.with(std::cell::Cell::get)
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_on_this_thread(layout.size() as u64);
        move_live_on_this_thread(layout.size() as i64);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count_on_this_thread(layout.size() as u64);
        move_live_on_this_thread(layout.size() as i64);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        move_live_on_this_thread(-(layout.size() as i64));
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count_on_this_thread(new_size.saturating_sub(layout.size()) as u64);
        move_live_on_this_thread(new_size as i64 - layout.size() as i64);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

#[cfg(target_os = "linux")]
pub(crate) fn resident_set_bytes() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let resident_pages = statm
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(0) as u64;
    resident_pages.saturating_mul(page_size)
}

#[cfg(target_os = "macos")]
fn current_task_info() -> Option<libc::proc_taskinfo> {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let written = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    (written == size).then_some(info)
}

#[cfg(target_os = "macos")]
pub(crate) fn resident_set_bytes() -> u64 {
    current_task_info().map_or(0, |info| info.pti_resident_size)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub(crate) fn resident_set_bytes() -> u64 {
    0
}
