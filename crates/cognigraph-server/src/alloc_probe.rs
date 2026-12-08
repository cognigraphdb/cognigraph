//! Test-only heap accounting: the live and peak bytes of the test binary,
//! read in windows between the stages of a verified evaluation, and the
//! peak of one call on the current thread. Recording windows is off unless a
//! profiling test turns it on; the counts are kept either way.

// The stage windows are read only by Enterprise verified consumption.
#![cfg_attr(not(feature = "enterprise"), allow(dead_code))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(crate) struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static RECORDING: AtomicBool = AtomicBool::new(false);
static WINDOWS: Mutex<Vec<Window>> = Mutex::new(Vec::new());

thread_local! {
    // Bytes this thread allocated minus those it freed, and the highest
    // value since the last reset. Const-initialised: reading them never
    // allocates.
    static THREAD_LIVE: Cell<isize> = const { Cell::new(0) };
    static THREAD_PEAK: Cell<isize> = const { Cell::new(0) };
}

fn grew(bytes: usize) {
    let now = LIVE.fetch_add(bytes, Ordering::Relaxed) + bytes;
    PEAK.fetch_max(now, Ordering::Relaxed);
    let _ = THREAD_LIVE.try_with(|live| {
        let now = live.get() + bytes as isize;
        live.set(now);
        let _ = THREAD_PEAK.try_with(|peak| peak.set(peak.get().max(now)));
    });
}

fn shrank(bytes: usize) {
    LIVE.fetch_sub(bytes, Ordering::Relaxed);
    let _ = THREAD_LIVE.try_with(|live| live.set(live.get() - bytes as isize));
}

/// Run `work` on this thread and return its result with the most heap bytes
/// this thread held at once during it, above the level when it started.
pub(crate) fn thread_peak<R>(work: impl FnOnce() -> R) -> (R, usize) {
    let start = THREAD_LIVE.with(Cell::get);
    THREAD_PEAK.with(|peak| peak.set(start));
    let result = work();
    let peak = THREAD_PEAK.with(Cell::get);
    (result, (peak - start).max(0) as usize)
}

// SAFETY: every call forwards to the system allocator unchanged; only the
// byte counts are added.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            grew(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            grew(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
        shrank(layout.size());
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = unsafe { System.realloc(pointer, layout, new_size) };
        if !moved.is_null() {
            if new_size > layout.size() {
                grew(new_size - layout.size());
            } else {
                shrank(layout.size() - new_size);
            }
        }
        moved
    }
}

/// One window between two marks: the highest live byte count reached in it
/// and the live count when it closed.
#[derive(Clone, Debug)]
pub(crate) struct Window {
    pub(crate) label: String,
    pub(crate) peak: usize,
    pub(crate) live: usize,
}

/// Bytes allocated and not yet freed.
pub(crate) fn live() -> usize {
    LIVE.load(Ordering::Relaxed)
}

/// Start recording windows; the next window opens now.
pub(crate) fn start() {
    WINDOWS.lock().unwrap().clear();
    PEAK.store(live(), Ordering::Relaxed);
    RECORDING.store(true, Ordering::Relaxed);
}

/// Stop recording and return the windows recorded since `start`.
pub(crate) fn stop() -> Vec<Window> {
    RECORDING.store(false, Ordering::Relaxed);
    std::mem::take(&mut *WINDOWS.lock().unwrap())
}

/// Close the current window under `label` and open the next one.
pub(crate) fn mark(label: impl Into<String>) {
    if !RECORDING.load(Ordering::Relaxed) {
        return;
    }
    let live = live();
    let peak = PEAK.swap(live, Ordering::Relaxed).max(live);
    WINDOWS.lock().unwrap().push(Window {
        label: label.into(),
        peak,
        live,
    });
}
