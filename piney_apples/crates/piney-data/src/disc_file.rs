//! A disc image opened for reading, at any offset.
//!
//! Everywhere but the Vita this is [`std::fs::File`]. On the Vita, std's
//! file offsets are newlib's 32-bit `off_t`: `seek` and `pread` past 2 GiB
//! wrap, and `metadata().len()` of Infection's 2,598,567,936-byte image comes
//! back sign-extended (`0xffffffff9ae30000`). The stream archives
//! (`STREAM/STRCMN.BIN`, `STR1.BIN`) and the movies lie past that line, so
//! the image is read through the kernel's own 64-bit calls instead
//! (`sceIoOpen`, `sceIoPread`, `sceIoLseek`).

use std::io;
use std::path::Path;

#[cfg(not(target_os = "vita"))]
pub use std::fs::File as DiscFile;

#[cfg(target_os = "vita")]
pub use vita::DiscFile;

/// The file's length in bytes, read the way [`DiscFile`] reads it.
pub fn len(path: &Path) -> io::Result<u64> {
    #[cfg(not(target_os = "vita"))]
    {
        std::fs::metadata(path).map(|m| m.len())
    }
    #[cfg(target_os = "vita")]
    {
        DiscFile::open(path)?.len()
    }
}

#[cfg(target_os = "vita")]
#[allow(unsafe_code)]
mod vita {
    use std::ffi::CString;
    use std::io::{self, Read, Seek, SeekFrom};
    use std::os::raw::{c_char, c_int, c_void};
    use std::path::Path;

    const SCE_O_RDONLY: c_int = 0x0001;
    const SCE_SEEK_END: c_int = 2;

    unsafe extern "C" {
        fn sceIoOpen(file: *const c_char, flags: c_int, mode: c_int) -> c_int;
        fn sceIoClose(fd: c_int) -> c_int;
        fn sceIoPread(fd: c_int, data: *mut c_void, size: u32, offset: i64) -> c_int;
        fn sceIoLseek(fd: c_int, offset: i64, whence: c_int) -> i64;
    }

    /// An `SceUID` file handle and the position [`Read`] continues from.
    pub struct DiscFile {
        fd: c_int,
        pos: u64,
    }

    /// A kernel error code as an `io::Error`: its low bits are the errno
    /// (`0x80010002` is ENOENT).
    fn error(what: &str, code: i64) -> io::Error {
        let errno = i32::try_from(code & 0xffff).unwrap_or(0);
        let kind = io::Error::from_raw_os_error(errno).kind();
        io::Error::new(kind, format!("{what}: {:#010x}", code as u32))
    }

    impl DiscFile {
        pub fn open(path: impl AsRef<Path>) -> io::Result<DiscFile> {
            let path = path.as_ref();
            let name = CString::new(path.to_string_lossy().as_bytes())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path holds a NUL"))?;
            // SAFETY: `name` is a NUL-terminated string that outlives the call.
            let fd = unsafe { sceIoOpen(name.as_ptr(), SCE_O_RDONLY, 0) };
            if fd < 0 {
                return Err(error(&format!("sceIoOpen {}", path.display()), i64::from(fd)));
            }
            Ok(DiscFile { fd, pos: 0 })
        }

        pub fn len(&self) -> io::Result<u64> {
            // SAFETY: `fd` is open until drop; a seek moves no memory. Reads
            // go through `sceIoPread` at `pos`, so the kernel's own position
            // does not matter.
            let end = unsafe { sceIoLseek(self.fd, 0, SCE_SEEK_END) };
            u64::try_from(end).map_err(|_| error("sceIoLseek", end))
        }
    }

    impl Read for DiscFile {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let size = u32::try_from(buf.len().min(1 << 30)).unwrap_or(1 << 30);
            let at = i64::try_from(self.pos).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "offset"))?;
            // SAFETY: `buf` has room for `size` bytes and stays borrowed for
            // the call; `fd` is open until drop.
            let n = unsafe { sceIoPread(self.fd, buf.as_mut_ptr().cast(), size, at) };
            let n = usize::try_from(n).map_err(|_| error("sceIoPread", i64::from(n)))?;
            self.pos += n as u64;
            Ok(n)
        }
    }

    impl Seek for DiscFile {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            let bad = || io::Error::new(io::ErrorKind::InvalidInput, "seek before the start or past u64");
            self.pos = match pos {
                SeekFrom::Start(o) => o,
                SeekFrom::Current(d) => self.pos.checked_add_signed(d).ok_or_else(bad)?,
                SeekFrom::End(d) => self.len()?.checked_add_signed(d).ok_or_else(bad)?,
            };
            Ok(self.pos)
        }
    }

    impl Drop for DiscFile {
        fn drop(&mut self) {
            // SAFETY: `fd` was opened by `open` and is closed only here.
            unsafe { sceIoClose(self.fd) };
        }
    }
}
