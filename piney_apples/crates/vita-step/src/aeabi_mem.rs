//! The ARM EABI's memory helpers (`__aeabi_memcpy` and the rest), which
//! LLVM calls for every copy, move or fill it does not inline: struct
//! moves, `copy_from_slice`, `Vec` growth. compiler_builtins' own (weak)
//! ones copy a word at a time through shifts, about 3 cycles a byte on the
//! Vita (64 KB in 187 us); these hand the work to the system library's
//! `sceClib*` routines, which newlib's own `memcpy` already is.
//!
//! Note the EABI's argument orders: `__aeabi_memset(dest, n, c)`,
//! `__aeabi_memclr(dest, n)`.

use std::ffi::c_void;

unsafe extern "C" {
    fn sceClibMemcpy(dst: *mut c_void, src: *const c_void, len: usize) -> *mut c_void;
    fn sceClibMemmove(dst: *mut c_void, src: *const c_void, len: usize) -> *mut c_void;
    fn sceClibMemset(dst: *mut c_void, ch: i32, len: usize) -> *mut c_void;
}

macro_rules! copy {
    ($($name:ident => $f:ident),*) => {$(
        /// # Safety
        /// As the EABI's: `n` bytes valid at both.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(dest: *mut c_void, src: *const c_void, n: usize) {
            // SAFETY: the caller's.
            unsafe { $f(dest, src, n) };
        }
    )*};
}

copy!(
    __aeabi_memcpy => sceClibMemcpy,
    __aeabi_memcpy4 => sceClibMemcpy,
    __aeabi_memcpy8 => sceClibMemcpy,
    __aeabi_memmove => sceClibMemmove,
    __aeabi_memmove4 => sceClibMemmove,
    __aeabi_memmove8 => sceClibMemmove
);

macro_rules! fill {
    ($($set:ident, $clr:ident);*) => {$(
        /// # Safety
        /// As the EABI's: `n` bytes valid at `dest`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $set(dest: *mut c_void, n: usize, c: i32) {
            // SAFETY: the caller's.
            unsafe { sceClibMemset(dest, c, n) };
        }

        /// # Safety
        /// As the EABI's: `n` bytes valid at `dest`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $clr(dest: *mut c_void, n: usize) {
            // SAFETY: the caller's.
            unsafe { sceClibMemset(dest, 0, n) };
        }
    )*};
}

fill!(
    __aeabi_memset, __aeabi_memclr;
    __aeabi_memset4, __aeabi_memclr4;
    __aeabi_memset8, __aeabi_memclr8
);
