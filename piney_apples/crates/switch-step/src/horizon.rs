//! What Rust's std needs of a Switch homebrew process that libnx and
//! devkitA64's newlib leave out. The approach (and the TLS layout in
//! `port/switch/switch.ld`) follows bevy-horizon's
//! (<https://github.com/JohnUzoka/bevy-horizon>, Apache-2.0), which found
//! each of these on the console:
//!
//! - **Thread-locals.** Rust reads its thread-locals at `TPIDR_EL0` plus a
//!   link-time offset (local-exec TLS). libnx never writes `TPIDR_EL0`; it
//!   keeps each thread's pointer in its `ThreadVars` (`tls_tp`, at 0x1f8 of
//!   the kernel's per-thread page, `TPIDRRO_EL0`). [`userAppInit`] copies it
//!   for the main thread before std's runtime starts, and every new thread
//!   (std's go through newlib's `pthread_create` -> libnx's `threadCreate`,
//!   wrapped by the link's `--wrap=threadCreate`) starts in
//!   [`thread_start`], which copies it before the real entry runs.
//! - **Detached threads.** libnx has no `__syscall_thread_detach` (std
//!   detaches a thread when its `JoinHandle` is dropped): one is kept here,
//!   and a detached thread's handle and record are freed once it has ended.
//! - **Files.** fsdev has no `fchmod` (std's `fs::copy` calls it) and will
//!   not rename onto an existing file.
//! - **Random bytes** (std's hash seeds): `getrandom` on libnx's
//!   `randomGet`.
//!
//! Nothing here is reached on other targets.
#![cfg(target_os = "horizon")]
#![allow(unsafe_code)]

use core::arch::asm;
use core::ffi::{c_char, c_int, c_long, c_void};
use std::sync::Mutex;

/// libnx's `Thread` (switch/kernel/thread.h); only `handle` is read here.
#[repr(C)]
pub struct Thread {
    handle: u32,
    _owns_stack_mem: bool,
    _stack_mem: *mut c_void,
    _stack_mirror: *mut c_void,
    _stack_sz: usize,
    _tls_array: *mut *mut c_void,
    _next: *mut Thread,
    _prev_next: *mut *mut Thread,
}

/// libnx's `struct __pthread_t` (runtime/newlib.c): the thread, then its
/// return value.
#[repr(C)]
struct PThread {
    thr: Thread,
    _rc: *mut c_void,
}

type ThreadFunc = unsafe extern "C" fn(*mut c_void);

unsafe extern "C" {
    fn __real_threadCreate(
        t: *mut Thread,
        entry: ThreadFunc,
        arg: *mut c_void,
        stack_mem: *mut c_void,
        stack_sz: usize,
        prio: c_int,
        cpuid: c_int,
    ) -> u32;
    fn __real_rename(old: *const c_char, new: *const c_char) -> c_int;
    fn threadClose(t: *mut Thread) -> u32;
    fn __libnx_free(p: *mut c_void);
    fn svcWaitSynchronization(index: *mut i32, handles: *const u32, count: i32, timeout_ns: u64) -> u32;
    fn svcSetThreadCoreMask(handle: u32, ideal: i32, mask: u64) -> u32;
    fn svcSetThreadPriority(handle: u32, prio: u32) -> u32;
    fn randomGet(buf: *mut c_void, len: usize);
    fn malloc(size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn unlink(path: *const c_char) -> c_int;
}

/// Points `TPIDR_EL0` at this thread's TLS block (libnx's `tls_tp`).
///
/// No thread-local may be touched in the caller before this returns: LLVM
/// treats the thread pointer as constant.
#[inline(never)]
fn set_thread_pointer() {
    // SAFETY: TPIDRRO_EL0 is the kernel's per-thread page, which libnx has
    // filled (`tls_tp` at 0x1f8) before any code of ours runs on the thread.
    unsafe {
        asm!(
            "mrs {tp}, tpidrro_el0",
            "ldr {tp}, [{tp}, #0x1f8]",
            "msr tpidr_el0, {tp}",
            tp = out(reg) _,
            options(nostack, preserves_flags),
        );
    }
}

/// libnx's weak hook, called once its services are up and the SD card is
/// mounted, before C constructors and std's runtime (`lang_start`).
#[unsafe(no_mangle)]
pub extern "C" fn userAppInit() {
    set_thread_pointer();
}

/// What [`thread_start`] runs once the thread pointer is set.
struct Start {
    entry: ThreadFunc,
    arg: *mut c_void,
}

/// Every libnx thread, std's included, starts in [`thread_start`].
///
/// # Safety
/// As libnx's `threadCreate`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __wrap_threadCreate(
    t: *mut Thread,
    entry: ThreadFunc,
    arg: *mut c_void,
    stack_mem: *mut c_void,
    stack_sz: usize,
    prio: c_int,
    cpuid: c_int,
) -> u32 {
    reap_detached();
    // malloc rather than Box: independent of the global allocator.
    // SAFETY: a plain allocation, written before use and freed by the
    // thread (or here when the thread was not made).
    unsafe {
        let start = malloc(size_of::<Start>()).cast::<Start>();
        if start.is_null() {
            // MAKERESULT(Module_Libnx, LibnxError_OutOfMemory)
            return 345 | (2 << 9);
        }
        start.write(Start { entry, arg });
        // pthread's threads are made at 0x3B, below everything of the
        // game's: one could not get to its own pin_current while the core
        // was busy. The main thread's priority instead.
        let prio = if prio == 0x3B { 0x2C } else { prio };
        let rc = __real_threadCreate(t, thread_start, start.cast(), stack_mem, stack_sz, prio, cpuid);
        if rc != 0 {
            free(start.cast());
        }
        rc
    }
}

/// The first code on every new thread.
unsafe extern "C" fn thread_start(start: *mut c_void) {
    set_thread_pointer();
    // SAFETY: `start` was written by `__wrap_threadCreate` and is ours.
    unsafe {
        let Start { entry, arg } = start.cast::<Start>().read();
        free(start);
        entry(arg);
    }
}

/// Detached threads not yet ended (their `__pthread_t`s, as addresses).
static DETACHED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// newlib's `pthread_detach`.
///
/// # Safety
/// `thread` is a live thread from `__syscall_thread_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __syscall_thread_detach(thread: *mut c_void) -> c_int {
    // The main thread's handle is ~0 (THRD_MAIN_HANDLE): never freed.
    if thread as usize != usize::MAX {
        DETACHED.lock().unwrap_or_else(|e| e.into_inner()).push(thread as usize);
    }
    reap_detached();
    0
}

/// Frees the detached threads that have ended.
fn reap_detached() {
    let Ok(mut list) = DETACHED.try_lock() else { return };
    list.retain(|&t| {
        let t = t as *mut PThread;
        let mut index = 0;
        // SAFETY: `t` is a detached thread's record, alive until freed here;
        // a zero timeout only polls whether it has ended.
        unsafe {
            let handle = (*t).thr.handle;
            if svcWaitSynchronization(&mut index, &handle, 1, 0) != 0 {
                return true;
            }
            threadClose(&raw mut (*t).thr);
            __libnx_free(t.cast());
        }
        false
    });
}

/// fsdev has no `fchmod`; Horizon's file systems have no permission bits.
#[unsafe(no_mangle)]
pub extern "C" fn __wrap_fchmod(_fd: c_int, _mode: u32) -> c_int {
    0
}

/// Horizon will not rename onto an existing file: the old one goes first
/// (not atomic, unlike POSIX).
///
/// # Safety
/// As `rename`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __wrap_rename(old: *const c_char, new: *const c_char) -> c_int {
    // SAFETY: C strings from the caller.
    unsafe {
        let rc = __real_rename(old, new);
        if rc == 0 {
            return 0;
        }
        unlink(new);
        __real_rename(old, new)
    }
}

/// std's hash seeds and `getrandom`-style callers.
///
/// # Safety
/// `buf` holds `len` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getrandom(buf: *mut c_void, len: usize, _flags: u32) -> isize {
    // SAFETY: as the caller promises.
    unsafe { randomGet(buf, len) };
    len as isize
}

/// getrandom 0.2's (ring's, for the cross saves' TLS): its own list has
/// horizon only for the 3DS.
fn random_bytes(buf: &mut [u8]) -> Result<(), getrandom::Error> {
    // SAFETY: `buf` is writable for its length.
    unsafe { randomGet(buf.as_mut_ptr().cast(), buf.len()) };
    Ok(())
}
getrandom::register_custom_getrandom!(random_bytes);

/// newlib has no `sysconf` in this toolchain's build for what std asks.
#[unsafe(no_mangle)]
pub extern "C" fn sysconf(name: c_int) -> c_long {
    // newlib's numbering (sys/unistd.h): _SC_PAGESIZE 8,
    // _SC_NPROCESSORS_CONF 9, _SC_NPROCESSORS_ONLN 10.
    match name {
        8 => 0x1000,
        9 | 10 => 3,
        _ => -1,
    }
}

/// newlib's `__libc_init_array` / `__libc_fini_array` call these, which
/// crti.o gives a GCC link; the constructors themselves are in
/// `.init_array` / `.fini_array`.
#[unsafe(no_mangle)]
pub extern "C" fn _init() {}
#[unsafe(no_mangle)]
pub extern "C" fn _fini() {}

/// The calling thread started on `core` (0-2) and free to run on any
/// core in `mask`, at libnx priority `prio` (0x00-0x3F, lower first; the
/// main thread's is 0x2C). The kernel moves a thread to a core of its mask
/// that is idle.
pub fn pin_current(core: i32, mask: u32, prio: u32) {
    const CUR_THREAD: u32 = 0xFFFF_8000;
    // SAFETY: plain SVCs on the calling thread's pseudo-handle.
    let (mask_rc, prio_rc) =
        unsafe { (svcSetThreadCoreMask(CUR_THREAD, core, u64::from(mask | (1 << core))), svcSetThreadPriority(CUR_THREAD, prio)) };
    if mask_rc != 0 || prio_rc != 0 {
        let name = std::thread::current().name().unwrap_or("?").to_string();
        println!("switch-step: thread {name}: core {core} -> {mask_rc:#x}, priority {prio:#x} -> {prio_rc:#x}");
    }
}
