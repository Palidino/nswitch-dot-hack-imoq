//! Sector-aligned gzip archives: `DATA/DATA.BIN` and `STREAM/*.BIN`.
//!
//! Neither has a directory of its own. Each is gzip members laid end to end,
//! every member starting on a 2048-byte boundary and named by its gzip FNAME
//! field (`xasc00.cmp`). The game finds members through an index compiled
//! into the executable (`docs/formats/data-bin.md`); walking the sectors
//! finds the same 1,023 members in Infection's archive without it, which
//! works the same on every volume.

// A disc or file reader: its data may be any length and any bytes.
#![deny(clippy::cast_possible_truncation, clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use crate::disc_file::DiscFile as File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;

use flate2::read::GzDecoder;

use crate::{Bytes, Error, Result};

pub const SECTOR: usize = 2048;

#[derive(Clone, Debug)]
pub struct Member {
    pub index: usize,
    pub offset: usize,
    /// Up to the next member, padding included.
    pub length: usize,
    /// The gzip FNAME, e.g. `xasc00.cmp`.
    pub name: String,
    pub mtime: u32,
}

impl Member {
    /// The name without its extension, lower case: `xasc00`.
    pub fn stem(&self) -> String {
        let n = self.name.to_ascii_lowercase();
        match n.rsplit_once('.') {
            Some((stem, _)) => stem.to_string(),
            None => n,
        }
    }
}

thread_local! {
    /// The members this thread inflated while a recording is on, by name,
    /// with their offset and length in the archive: what a scene's set-up
    /// read, for the game's `--dvd` estimate of the original's load time.
    static RECORDING: RefCell<Option<BTreeMap<String, (usize, usize)>>> = const { RefCell::new(None) };
}

/// Start noting the members this thread inflates, from none.
pub fn record() {
    RECORDING.with(|r| *r.borrow_mut() = Some(BTreeMap::new()));
}

/// The members inflated since [`record`], by name, with their offset and
/// length in the archive; the recording stops.
pub fn recorded() -> BTreeMap<String, (usize, usize)> {
    RECORDING.with(|r| r.borrow_mut().take()).unwrap_or_default()
}

enum Store {
    /// The whole archive. Used by the desktop tools.
    Memory(Vec<u8>),
    /// The archive stays on the disc image. `base` is its byte offset.
    /// Inflate reads one member, not the whole file.
    Image { file: Mutex<File>, base: u64, len: u64 },
}

pub struct Archive {
    store: Store,
    members: Vec<Member>,
}

impl Archive {
    pub fn new(data: Vec<u8>) -> Result<Self> {
        let starts: Vec<usize> =
            (0..data.len()).step_by(SECTOR).filter(|&o| data.get(o..o + 3) == Some(&[0x1f, 0x8b, 0x08][..])).collect();
        let mut members = Vec::with_capacity(starts.len());
        for (i, &o) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(data.len());
            let flags = data.u8_at(o + 3)?;
            let mtime = data.u32_at(o + 4)?;
            let mut p = o + 10;
            if flags & 4 != 0 {
                p += 2 + data.u16_at(p)? as usize;
            }
            let mut name = String::new();
            if flags & 8 != 0 {
                let rest = data.get(p..end).unwrap_or(&[]);
                let nul = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                name = rest[..nul].iter().map(|&b| b as char).collect();
            }
            members.push(Member { index: i, offset: o, length: end - o, name, mtime });
        }
        Ok(Archive { store: Store::Memory(data), members })
    }

    /// Index `len` bytes at `base` in a disc image. Sector headers are read
    /// and dropped. The 136,665,088-byte `DATA.BIN` is never one allocation.
    pub fn open_image(path: &Path, base: u64, len: u64) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut window = vec![0u8; 1024 * 1024];
        let mut starts = Vec::new();
        let mut at = 0u64;
        let sector = u64::try_from(SECTOR).map_err(|_| Error::Format("sector size".into()))?;
        while at < len {
            let mut take_u = (len - at).min(window.len() as u64);
            if at + take_u < len {
                take_u -= take_u % sector;
            }
            let take = usize::try_from(take_u).map_err(|_| Error::Format("archive window".into()))?;
            file.seek(SeekFrom::Start(base + at))?;
            file.read_exact(&mut window[..take])?;
            let mut local = 0usize;
            while local + 3 <= take {
                if window[local..local + 3] == [0x1f, 0x8b, 0x08] {
                    let pos = at + u64::try_from(local).map_err(|_| Error::Format("archive offset".into()))?;
                    starts.push(usize::try_from(pos).map_err(|_| Error::Format("archive offset".into()))?);
                }
                local += SECTOR;
            }
            at += take_u;
        }
        let span = usize::try_from(len).map_err(|_| Error::Format("archive longer than address space".into()))?;
        let mut members = Vec::with_capacity(starts.len());
        let mut header = vec![0u8; 512];
        for (i, &offset) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(span);
            let n = (end - offset).min(header.len());
            file.seek(SeekFrom::Start(base + offset as u64))?;
            file.read_exact(&mut header[..n])?;
            let flags = header.u8_at(3)?;
            let mtime = header.u32_at(4)?;
            let mut p = 10usize;
            if flags & 4 != 0 {
                p += 2 + header.u16_at(p)? as usize;
            }
            let mut name = String::new();
            if flags & 8 != 0 {
                let rest = header.get(p..n).unwrap_or(&[]);
                let nul = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                name = rest[..nul].iter().map(|&b| b as char).collect();
            }
            members.push(Member { index: i, offset, length: end - offset, name, mtime });
        }
        Ok(Archive { store: Store::Image { file: Mutex::new(file), base, len }, members })
    }

    fn member_bytes(&self, m: &Member) -> Result<Vec<u8>> {
        match &self.store {
            Store::Memory(data) => Ok(data.slice_at(m.offset, m.length)?.to_vec()),
            Store::Image { file, base, len } => {
                let end = m.offset.saturating_add(m.length);
                if m.offset as u64 >= *len || end as u64 > *len {
                    return Err(Error::Format(format!("{} runs past the archive", m.name)));
                }
                let mut raw = vec![0u8; m.length];
                let mut image = file.lock().unwrap_or_else(|e| e.into_inner());
                image.seek(SeekFrom::Start(*base + m.offset as u64))?;
                image.read_exact(&mut raw)?;
                Ok(raw)
            }
        }
    }

    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// By name, without case, with or without the extension.
    pub fn find(&self, name: &str) -> Option<&Member> {
        let want = name.to_ascii_lowercase();
        self.members.iter().find(|m| m.name.eq_ignore_ascii_case(&want) || m.stem() == want)
    }

    pub fn inflate(&self, m: &Member) -> Result<Vec<u8>> {
        RECORDING.with(|r| {
            if let Some(r) = r.borrow_mut().as_mut() {
                r.insert(m.name.clone(), (m.offset, m.length));
            }
        });
        let raw = self.member_bytes(m)?;
        let mut out = Vec::new();
        GzDecoder::new(raw.as_slice()).read_to_end(&mut out).map_err(|e| Error::Format(format!("{}: {e}", m.name)))?;
        // The reader grows the buffer by doubling; what it is kept as (a
        // CCSF file's bytes, a stream's scene of 70 MB) holds only the file.
        out.shrink_to_fit();
        Ok(out)
    }

    pub fn inflate_named(&self, name: &str) -> Result<Vec<u8>> {
        let m = self.find(name).ok_or_else(|| Error::NotFound(name.to_string()))?;
        if NOTE_INFLATED.load(std::sync::atomic::Ordering::Relaxed) {
            INFLATED.lock().unwrap_or_else(|e| e.into_inner()).push(name.to_string());
        }
        self.inflate(m)
    }
}

/// Whether [`Archive::inflate_named`] notes each name for [`take_inflated`]
/// (off unless a caller wants them: the Vita's runner reads its drawing's
/// copy of each file the game reads as the game reads it, while a scene
/// sets up, not when it is first drawn).
pub static NOTE_INFLATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static INFLATED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The names [`Archive::inflate_named`] inflated since the last call, with
/// [`NOTE_INFLATED`] on.
pub fn take_inflated() -> Vec<String> {
    std::mem::take(&mut *INFLATED.lock().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod image_index {
    use super::Archive;
    use crate::iso::Iso;

    #[test]
    fn open_image_matches_the_full_buffer() {
        let path = std::path::Path::new("/Users/palidino/Home/vita-dothack/port/vita-step/game.iso");
        if !path.is_file() {
            return;
        }
        let mut iso = Iso::open(path).unwrap();
        let (at, len) = iso.span("DATA/DATA.BIN").unwrap();
        assert_eq!(len, 136_665_088);
        let image = Archive::open_image(path, at, len).unwrap();
        let held = Archive::new(iso.read_path("DATA/DATA.BIN").unwrap()).unwrap();
        assert_eq!(image.members().len(), 1023);
        assert_eq!(image.members().len(), held.members().len());
        let names: Vec<_> = image.members().iter().map(|m| m.name.clone()).collect();
        let held_names: Vec<_> = held.members().iter().map(|m| m.name.clone()).collect();
        assert_eq!(names, held_names);
        assert_eq!(image.inflate_named("xdttopen0.cmp").unwrap(), held.inflate_named("xdttopen0.cmp").unwrap());
        let biggest = image.members().iter().map(|m| m.length).max().unwrap_or(0);
        assert!(biggest < 16 * 1024 * 1024, "largest member is {biggest}");
    }
}
