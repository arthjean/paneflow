use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};

struct Limited;

#[global_allocator]
static ALLOCATOR: Limited = Limited;

static LIMITED: AtomicBool = AtomicBool::new(false);
static LEFT: AtomicUsize = AtomicUsize::new(0);
static STATUS: AtomicI32 = AtomicI32::new(1);

pub fn limit(bytes: usize, status: i32) {
    LEFT.store(bytes, Ordering::Relaxed);
    STATUS.store(status, Ordering::Relaxed);
    LIMITED.store(true, Ordering::Release);
}

fn end_now() -> ! {
    let status = STATUS.load(Ordering::Relaxed);
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        TerminateProcess(GetCurrentProcess(), status.cast_unsigned());
    }
    #[cfg(unix)]
    unsafe {
        libc::_exit(status)
    }
    #[cfg(windows)]
    loop {
        std::hint::spin_loop();
    }
}

fn take(bytes: usize) {
    if LIMITED.load(Ordering::Relaxed)
        && LEFT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(bytes)
            })
            .is_err()
    {
        end_now();
    }
}

fn give_back(bytes: usize) {
    if LIMITED.load(Ordering::Relaxed) {
        LEFT.fetch_add(bytes, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for Limited {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        take(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        take(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        give_back(layout.size());
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        take(size);
        give_back(layout.size());
        unsafe { System.realloc(pointer, layout, size) }
    }
}
