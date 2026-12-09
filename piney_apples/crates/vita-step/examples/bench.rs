//! `src/bench.rs` on a PC, to set beside the console's lines.
//!
//! PINEY_HOME=DIR cargo run -p vita-step --example bench --release -- DISC.iso [FRAMES]

#[path = "../src/bench.rs"]
mod bench;

use std::path::PathBuf;
use std::sync::Arc;

use piney_data::archive::Archive;
use std::alloc::GlobalAlloc;

use piney_data::iso::Iso;

#[allow(dead_code)]
#[path = "../src/small_alloc.rs"]
mod small_alloc;

/// The Vita's allocator ([`small_alloc`]), each allocation counted: how
/// many a frame makes.
struct Counting;

static SMALL: small_alloc::SmallAlloc = small_alloc::SmallAlloc::new();

static ALLOCS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

// SAFETY: the system allocator's own, only counted.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if SIZES_ON.load(std::sync::atomic::Ordering::Relaxed) {
            SIZES[l.size().min(4095)].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if l.size() == 192 && SIZES[192].load(std::sync::atomic::Ordering::Relaxed) == 500 {
                SIZES_ON.store(false, std::sync::atomic::Ordering::Relaxed);
                println!("bench: 192-byte allocation from\n{}", std::backtrace::Backtrace::force_capture());
                SIZES_ON.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        unsafe { SMALL.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        unsafe { SMALL.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        unsafe { SMALL.realloc(p, l, n) }
    }
}

static SIZES_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SIZES: [std::sync::atomic::AtomicUsize; 4096] = [const { std::sync::atomic::AtomicUsize::new(0) }; 4096];

/// Counts allocations by size while on; off prints the commonest.
pub fn sizes(on: bool) {
    SIZES_ON.store(on, std::sync::atomic::Ordering::Relaxed);
    if !on {
        let mut v: Vec<(usize, usize)> =
            SIZES.iter().enumerate().map(|(i, n)| (n.load(std::sync::atomic::Ordering::Relaxed), i)).collect();
        v.sort_by(|a, b| b.cmp(a));
        println!("bench: allocation sizes (count, bytes): {:?}", &v[..12]);
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Allocations so far.
pub fn allocations() -> usize {
    ALLOCS.load(std::sync::atomic::Ordering::Relaxed)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let disc = PathBuf::from(args.next().expect("usage: bench DISC.iso [FRAMES]"));
    let frames = args.next().map_or(150, |n| n.parse().expect("frames"));
    bench::ops();
    let mut iso = Iso::open(&disc).expect("disc");
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    if std::env::var_os("SKIP").is_some() {
        use std::sync::atomic::Ordering::Relaxed;
        piney_desktop::SHADOWS_DRAWN.store(false, Relaxed);
        piney_desktop::FRAME_TEXTURES_DRAWN.store(false, Relaxed);
        piney_desktop::EXACT_DRAW_MATRICES.store(false, Relaxed);
    }
    bench::opening(disc, archive, frames, std::env::var_os("GPU").is_some());
}
