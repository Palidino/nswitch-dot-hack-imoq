//! A disc image opened for reading, at any offset.
//!
//! Everywhere but the Vita this is [`std::fs::File`]. On the Vita, std's
//! file offsets are newlib's 32-bit `off_t`: `seek` and `pread` past 2 GiB
//! wrap, and `metadata().len()` of Infection's 2,598,567,936-byte image comes
//! back sign-extended (`0xffffffff9ae30000`). The stream archives
//! (`STREAM/STRCMN.BIN`, `STR1.BIN`) and the movies lie past that line, so
//! the image is read through the kernel's own 64-bit calls instead
//! (`sceIoOpen`, `sceIoPread`, `sceIoLseek`).
//!
//! Elsewhere an image can also be split ([`split`]): a folder named like
//! the image (`quarantine.iso/`) holding its parts in order (`00`, `01`,
//! ...), read as one file. That is how an image over 4 GB (Quarantine's,
//! 4.5 GB) goes on a FAT32 SD card for the Switch: the folder Switch
//! homebrew makes for big files (with the archive bit set the system reads
//! it as one file anyway; without, as here).

use std::io;
use std::path::Path;

#[cfg(not(target_os = "vita"))]
pub use split::DiscFile;

#[cfg(target_os = "vita")]
pub use vita::DiscFile;

/// The file's length in bytes, read the way [`DiscFile`] reads it.
pub fn len(path: &Path) -> io::Result<u64> {
    #[cfg(not(target_os = "vita"))]
    {
        if path.is_dir() {
            return split::parts(path).map(|p| p.iter().map(|(_, len)| len).sum());
        }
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

#[cfg(not(target_os = "vita"))]
pub mod split {
    //! A disc image as one file or as a folder of parts.

    use std::fs::File;
    use std::io::{self, Read, Seek, SeekFrom};
    use std::path::{Path, PathBuf};

    /// A folder's parts, in order, with their lengths: its files (not
    /// hidden ones, macOS's `._` and `.DS_Store`), sorted by name with
    /// shorter names first (`9` before `10`; `00`, `01` as they are).
    pub fn parts(dir: &Path) -> io::Result<Vec<(PathBuf, u64)>> {
        let mut parts = Vec::new();
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let meta = std::fs::metadata(e.path())?;
            if meta.is_file() {
                parts.push((name, e.path(), meta.len()));
            }
        }
        if parts.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("{}: no parts in the folder", dir.display())));
        }
        parts.sort_by(|a, b| (a.0.len(), &a.0).cmp(&(b.0.len(), &b.0)));
        Ok(parts.into_iter().map(|(_, p, len)| (p, len)).collect())
    }

    /// The image, whole or in parts; [`Read`] and [`Seek`] as one file.
    pub struct DiscFile {
        /// Each part: where it starts in the image, its file, its length.
        parts: Vec<(u64, File, u64)>,
        pos: u64,
        len: u64,
    }

    impl DiscFile {
        /// `path`: the image's file, or a folder of its parts ([`parts`]).
        pub fn open(path: impl AsRef<Path>) -> io::Result<DiscFile> {
            let path = path.as_ref();
            let mut list = Vec::new();
            let mut at = 0;
            if path.is_dir() {
                for (p, len) in parts(path)? {
                    list.push((at, File::open(&p)?, len));
                    at += len;
                }
            } else {
                let f = File::open(path)?;
                let len = f.metadata()?.len();
                list.push((0, f, len));
                at = len;
            }
            Ok(DiscFile { parts: list, pos: 0, len: at })
        }

        /// The image's length in bytes.
        pub fn len(&self) -> io::Result<u64> {
            Ok(self.len)
        }
    }

    impl Read for DiscFile {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.len || buf.is_empty() {
                return Ok(0);
            }
            // The part holding `pos`: the last that starts at or before it.
            let i = self.parts.partition_point(|(start, _, _)| *start <= self.pos) - 1;
            let (start, file, len) = &mut self.parts[i];
            let within = self.pos - *start;
            let n = buf.len().min((*len - within) as usize);
            file.seek(SeekFrom::Start(within))?;
            let got = file.read(&mut buf[..n])?;
            self.pos += got as u64;
            Ok(got)
        }
    }

    impl Seek for DiscFile {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            let pos = match to {
                SeekFrom::Start(p) => Some(p),
                SeekFrom::End(d) => self.len.checked_add_signed(d),
                SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            };
            let Some(pos) = pos else {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before the image's start"));
            };
            self.pos = pos;
            Ok(pos)
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod tests {
        use super::*;

        #[test]
        fn parts_read_as_one_file() {
            let dir = std::env::temp_dir().join(format!("piney-split-{}", std::process::id()));
            let img = dir.join("game.iso");
            std::fs::create_dir_all(&img).unwrap();
            let whole: Vec<u8> = (0..10_000u32).map(|i| (i * 7 % 251) as u8).collect();
            // Out of order on disk, 10 after 9 by length; a macOS leftover.
            let cuts = [("0", 0..3000), ("1", 3000..3001), ("9", 3001..7000), ("10", 7000..10_000)];
            for (name, r) in cuts.iter().rev() {
                std::fs::write(img.join(name), &whole[r.clone()]).unwrap();
            }
            std::fs::write(img.join("._0"), b"junk").unwrap();
            assert_eq!(super::super::len(&img).unwrap(), 10_000);
            let mut f = DiscFile::open(&img).unwrap();
            let mut all = Vec::new();
            f.read_to_end(&mut all).unwrap();
            assert_eq!(all, whole);
            for at in [0u64, 2999, 3000, 3001, 6990, 9_990] {
                let mut buf = [0u8; 20];
                f.seek(SeekFrom::Start(at)).unwrap();
                let n = (10_000 - at).min(20) as usize;
                f.read_exact(&mut buf[..n]).unwrap();
                assert_eq!(&buf[..n], &whole[at as usize..at as usize + n]);
            }
            f.seek(SeekFrom::End(-5)).unwrap();
            let mut tail = Vec::new();
            f.read_to_end(&mut tail).unwrap();
            assert_eq!(tail, whole[9_995..]);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
