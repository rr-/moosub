//! A counting global allocator for memory-usage tests.
//!
//! Counters are per thread, so tests in one binary can run in parallel
//! without seeing each other's allocations. The one memory test binary
//! installs the allocator with `install!();` in `main.rs`; every module
//! measures with `common::measure`.

#![expect(
    unsafe_code,
    reason = "a global allocator can only be written with unsafe"
)]
#![allow(
    dead_code,
    reason = "each test binary uses a different part of the harness"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

pub(crate) struct Counting;

fn grow(bytes: usize) {
    let _ = LIVE.try_with(|live| {
        let now = live.get() + bytes;
        live.set(now);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
    });
    let _ = COUNT.try_with(|count| count.set(count.get() + 1));
}

fn shrink(bytes: usize) {
    let _ = LIVE.try_with(|live| live.set(live.get().saturating_sub(bytes)));
}

// SAFETY: every method forwards to `System` unchanged and only updates
// thread-local counters, which never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        // SAFETY: the caller upholds `GlobalAlloc`'s contract for this
        // call, which `System` shares.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grow(layout.size());
        // SAFETY: the caller upholds `GlobalAlloc`'s contract for this
        // call, which `System` shares.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        shrink(layout.size());
        // SAFETY: the caller upholds `GlobalAlloc`'s contract for this
        // call, which `System` shares.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        shrink(layout.size());
        grow(new_size);
        // SAFETY: the caller upholds `GlobalAlloc`'s contract for this
        // call, which `System` shares.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[macro_export]
macro_rules! install {
    () => {
        #[global_allocator]
        static ALLOCATOR: common::Counting = common::Counting;
    };
}

/// What `f` allocated on this thread.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Usage {
    /// Highest number of live bytes above the starting point.
    pub peak: usize,
    /// Bytes still live when `f` returned, including its result.
    pub retained: usize,
    /// Number of allocations, reallocations included.
    pub allocations: usize,
}

pub(crate) fn measure<R>(f: impl FnOnce() -> R) -> (R, Usage) {
    let base = LIVE.with(Cell::get);
    PEAK.with(|peak| peak.set(base));
    let count = COUNT.with(Cell::get);
    let result = f();
    let usage = Usage {
        peak: PEAK.with(Cell::get) - base,
        retained: LIVE.with(Cell::get).saturating_sub(base),
        allocations: COUNT.with(Cell::get) - count,
    };
    (result, usage)
}
