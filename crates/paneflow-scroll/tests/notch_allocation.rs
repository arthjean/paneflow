#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use paneflow_scroll::{Grid, NotchGlide};

struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|count| count.set(count.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

#[test]
fn sampling_the_glide_allocates_nothing() {
    let mut glide = NotchGlide::new(Grid::rows(17.0, 1.0), 0.0);
    let mut positions = [0.0_f64; 64];
    let before = ALLOCATIONS.with(Cell::get);
    for (index, slot) in positions.iter_mut().enumerate() {
        let t_us = index as u64 * 7_000;
        if index % 5 == 0 {
            glide.notch(t_us, 51.0, 1_000_000.0);
        }
        *slot = glide.sample(t_us + 3_000, 1_000_000.0).position;
    }
    let after = ALLOCATIONS.with(Cell::get);
    assert_eq!(after - before, 0);
    assert!(positions[63] > 0.0);
}
