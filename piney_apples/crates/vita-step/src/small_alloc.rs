//! The Rust heap for small blocks: newlib's malloc takes and releases a
//! kernel lightweight mutex on every call (`__malloc_lock`), about 1 us an
//! allocation and its free on the Vita, and a frame of The World makes
//! tens of thousands. Blocks up to [`MAX`] bytes (aligned to 16 or less)
//! come instead from a free list per size class, carved from 64 KB slabs
//! taken from newlib and never given back (a class's freed blocks serve
//! that class again); larger blocks go to newlib as before. One atomic
//! spin lock guards the lists: held for a few instructions, it is rarely
//! contended (the game steps on one core while another draws).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The size classes, multiples of 16 so every block is 16-aligned.
const CLASSES: [usize; 12] = [16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024];
/// The largest block served here.
pub const MAX: usize = 1024;
/// What one refill takes from newlib.
const SLAB: usize = 64 << 10;

/// The class of each size, by 16-byte step: `CLASS_OF[(size + 15) / 16]`.
const CLASS_OF: [u8; MAX / 16 + 1] = {
    let mut t = [0u8; MAX / 16 + 1];
    let mut i = 0;
    while i < t.len() {
        let mut c = 0;
        while CLASSES[c] < i * 16 {
            c += 1;
        }
        t[i] = c as u8;
        i += 1;
    }
    t
};

/// The allocator: a free list head per class.
pub struct SmallAlloc {
    lock: AtomicBool,
    free: UnsafeCell<[*mut u8; CLASSES.len()]>,
    slabs: AtomicUsize,
}

// SAFETY: `free` is only touched with `lock` held.
unsafe impl Sync for SmallAlloc {}

impl SmallAlloc {
    pub const fn new() -> Self {
        SmallAlloc {
            lock: AtomicBool::new(false),
            free: UnsafeCell::new([ptr::null_mut(); CLASSES.len()]),
            slabs: AtomicUsize::new(0),
        }
    }

    /// Bytes taken from newlib for small blocks so far.
    pub fn held(&self) -> usize {
        self.slabs.load(Ordering::Relaxed) * SLAB
    }

    /// The class `layout` is served from, if it is small.
    fn class(layout: Layout) -> Option<usize> {
        (layout.size() <= MAX && layout.align() <= 16).then(|| usize::from(CLASS_OF[layout.size().div_ceil(16)]))
    }

    fn locked<T>(&self, f: impl FnOnce(&mut [*mut u8; CLASSES.len()]) -> T) -> T {
        let mut spins = 0u32;
        while self.lock.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            std::hint::spin_loop();
            spins += 1;
            // The holder may be a thread of lower priority on this core,
            // which a spin would never let run: a short sleep does.
            if spins % 1024 == 0 {
                std::thread::sleep(std::time::Duration::from_micros(1));
            }
        }
        // SAFETY: the lock is held.
        let r = f(unsafe { &mut *self.free.get() });
        self.lock.store(false, Ordering::Release);
        r
    }

    /// A block of class `c`, the list refilled from a new slab when empty.
    fn take(&self, c: usize) -> *mut u8 {
        self.locked(|free| {
            if free[c].is_null() {
                // SAFETY: a non-zero size with a power-of-two alignment.
                let slab = unsafe { System.alloc(Layout::from_size_align_unchecked(SLAB, 16)) };
                if slab.is_null() {
                    return slab;
                }
                self.slabs.fetch_add(1, Ordering::Relaxed);
                let size = CLASSES[c];
                let mut head = ptr::null_mut::<u8>();
                for k in (0..SLAB / size).rev() {
                    // SAFETY: inside the slab; each block holds the next's
                    // address in its first word.
                    unsafe {
                        let b = slab.add(k * size);
                        b.cast::<*mut u8>().write(head);
                        head = b;
                    }
                }
                free[c] = head;
            }
            let b = free[c];
            // SAFETY: a free block's first word is the next free block.
            free[c] = unsafe { b.cast::<*mut u8>().read() };
            b
        })
    }

    fn give(&self, c: usize, b: *mut u8) {
        self.locked(|free| {
            // SAFETY: the block is ours again, at least 16 bytes and aligned.
            unsafe { b.cast::<*mut u8>().write(free[c]) };
            free[c] = b;
        });
    }
}

impl Default for SmallAlloc {
    fn default() -> Self {
        Self::new()
    }
}

// SAFETY: small blocks are whole class-sized pieces of slabs no one else
// uses, 16-aligned; the rest is newlib's.
unsafe impl GlobalAlloc for SmallAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match Self::class(layout) {
            Some(c) => self.take(c),
            // SAFETY: the caller's layout.
            None => unsafe { System.alloc(layout) },
        }
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        match Self::class(layout) {
            Some(c) => self.give(c, p),
            // SAFETY: allocated by System with this layout.
            None => unsafe { System.dealloc(p, layout) },
        }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's guarantees: a valid layout for the new size.
        let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        match (Self::class(layout), Self::class(new)) {
            (Some(a), Some(b)) if a == b => p,
            // SAFETY: both newlib's.
            (None, None) => unsafe { System.realloc(p, layout, new_size) },
            _ => {
                // SAFETY: a fresh block of the new layout, the old one's bytes
                // (as many as both hold) copied before it is freed.
                unsafe {
                    let q = self.alloc(new);
                    if !q.is_null() {
                        ptr::copy_nonoverlapping(p, q, layout.size().min(new_size));
                        self.dealloc(p, layout);
                    }
                    q
                }
            }
        }
    }
}
