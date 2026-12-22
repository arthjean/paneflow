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
