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
    /// Its inflated length, when known ([`Archive::set_inflated_len`]): the
    /// buffer is made at that size, not grown by doubling.
    pub inflated: usize,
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

/// Where an archive's bytes were read from: a save state names it, and a
/// load reads the same bytes again ([`Archive::read`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Origin {
    /// `DATA/DATA.BIN`.
    #[default]
    Data,
    /// Members of the disc's archives laid end to end ([`Archive::of_members`]):
    /// a stream's files.
    Members(Vec<MemberAt>),
}

/// A file of an archive by stem: what a save state names a file read from
/// one by.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileKey {
    pub from: Origin,
    pub stem: String,
}

impl FileKey {
    /// `stem` of `archive`.
    pub fn of(archive: &Archive, stem: &str) -> FileKey {
        FileKey { from: archive.origin().clone(), stem: stem.to_string() }
    }
}

/// A gzip member as read off the disc: `size` bytes at `offset` in the file
/// at `path`, its FNAME made `name` when it was another.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemberAt {
    pub path: String,
    pub offset: u64,
    pub size: u32,
    pub name: String,
}

pub struct Archive {
    store: Store,
    members: Vec<Member>,
    /// Files inflated by [`Archive::inflate_shared`] and still held by
    /// someone: a second reader (the Vita's drawing thread, beside the
    /// game's) gets the same bytes, not a copy of a stream's 48 MB scene.
    shared: Mutex<std::collections::HashMap<String, std::sync::Weak<Vec<u8>>>>,
    origin: Origin,
}

impl Archive {
    /// `DATA/DATA.BIN`'s bytes.
    pub fn new(data: Vec<u8>) -> Result<Self> {
        Archive::with_origin(data, Origin::Data)
    }

    /// `members`, each padded to a sector, the first of each name only.
    pub fn of_members(members: &[(MemberAt, &[u8])]) -> Result<Self> {
        let mut unique: Vec<&(MemberAt, &[u8])> = Vec::with_capacity(members.len());
        for m in members {
            if !unique.iter().any(|u| u.0.name == m.0.name) {
                unique.push(m);
            }
        }
        // Made at its size: a stream's members run to some 80 MB, which
        // growing the buffer by doubling held twice over while it was made.
        let mut data = Vec::with_capacity(unique.iter().map(|m| m.1.len().div_ceil(SECTOR) * SECTOR).sum());
        for (_, raw) in &unique {
            data.extend_from_slice(raw);
            data.resize(data.len().div_ceil(SECTOR) * SECTOR, 0);
        }
        Archive::with_origin(data, Origin::Members(unique.into_iter().map(|m| m.0.clone()).collect()))
    }

    /// The archive `origin` names, read off `disc` again.
    pub fn read(disc: &mut crate::iso::Iso, origin: &Origin) -> Result<Self> {
        match origin {
            Origin::Data => Archive::new(disc.read_path("DATA/DATA.BIN")?),
            Origin::Members(at) => {
                let mut raws = Vec::with_capacity(at.len());
                for m in at {
                    let entry = disc.find(&m.path)?;
                    let raw = disc.read_at(&entry, m.offset, m.size as usize)?;
                    let raw = match gzip_name(&raw) {
                        Some(n) if n == m.name => raw,
                        _ => renamed(&raw, &m.name)
                            .ok_or_else(|| Error::Format(format!("{}+0x{:x}: no gzip member", m.path, m.offset)))?,
                    };
                    raws.push(raw);
                }
                let members: Vec<(MemberAt, &[u8])> = at.iter().cloned().zip(raws.iter().map(Vec::as_slice)).collect();
                Archive::of_members(&members)
            }
        }
    }

    /// Where its bytes were read from.
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    /// `data` as an archive whose bytes were read from `origin`.
    pub fn with_origin(data: Vec<u8>, origin: Origin) -> Result<Self> {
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
            members.push(Member { index: i, offset: o, length: end - o, name, mtime, inflated: 0 });
        }
        Ok(Archive { store: Store::Memory(data), members, shared: Default::default(), origin })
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
            members.push(Member { index: i, offset, length: end - offset, name, mtime, inflated: 0 });
        }
        let origin = Origin::Data;
        Ok(Archive { store: Store::Image { file: Mutex::new(file), base, len }, members, shared: Default::default(), origin })
    }

    /// The members `members` (offsets and lengths in the archive) of the
    /// `len` bytes at `base` in a disc image, read as they are inflated:
    /// a stream's archive, placed by its table, kept on the disc rather
    /// than in memory (a scene's member runs to 40 MB). `origin` names
    /// them as [`Archive::of_members`] would.
    pub fn image_members(path: &Path, base: u64, len: u64, mut members: Vec<Member>, origin: Origin) -> Result<Self> {
        for (i, m) in members.iter_mut().enumerate() {
            m.index = i;
        }
        let file = File::open(path)?;
        Ok(Archive { store: Store::Image { file: Mutex::new(file), base, len }, members, shared: Default::default(), origin })
    }

    /// Member `index`'s inflated length, when the caller knows it (a stream
    /// table's record does): inflating it then makes one buffer of that size.
    pub fn set_inflated_len(&mut self, index: usize, len: usize) {
        if let Some(m) = self.members.get_mut(index) {
            m.inflated = len;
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
        let mut out = Vec::with_capacity(m.inflated);
        let inflate = |raw: &[u8], out: &mut Vec<u8>| {
            GzDecoder::new(raw).read_to_end(out).map_err(|e| Error::Format(format!("{}: {e}", m.name)))
        };
        match &self.store {
            // Straight from the archive: a stream's scene member is ~30 MB.
            Store::Memory(data) => inflate(data.slice_at(m.offset, m.length)?, &mut out)?,
            // Read through, not into a buffer of its own.
            Store::Image { file, base, len } => {
                let end = m.offset.saturating_add(m.length);
                if m.offset as u64 >= *len || end as u64 > *len {
                    return Err(Error::Format(format!("{} runs past the archive", m.name)));
                }
                let at = *base + m.offset as u64;
                let span = ImageSpan { file, at, end: at + m.length as u64 };
                let raw = std::io::BufReader::with_capacity(256 * 1024, span);
                GzDecoder::new(raw).read_to_end(&mut out).map_err(|e| Error::Format(format!("{}: {e}", m.name)))?
            }
        };
        // The reader grows the buffer by doubling when the length is not
        // known; what it is kept as (a CCSF file's bytes, a stream's scene of
        // 70 MB) holds only the file.
        if out.capacity() != out.len() {
            out.shrink_to_fit();
        }
        Ok(out)
    }

    pub fn inflate_named(&self, name: &str) -> Result<Vec<u8>> {
        let m = self.find(name).ok_or_else(|| Error::NotFound(name.to_string()))?;
        if NOTE_INFLATED.load(std::sync::atomic::Ordering::Relaxed) {
            INFLATED.lock().unwrap_or_else(|e| e.into_inner()).push(name.to_string());
        }
        self.inflate(m)
    }

    /// [`Archive::inflate_named`], shared: while any holder keeps the bytes
    /// of `name` from an earlier call, this hands out the same bytes.
    pub fn inflate_shared(&self, name: &str) -> Result<std::sync::Arc<Vec<u8>>> {
        let held = self.shared.lock().unwrap_or_else(|e| e.into_inner()).get(name).and_then(std::sync::Weak::upgrade);
        if let Some(b) = held {
            return Ok(b);
        }
        let b = std::sync::Arc::new(self.inflate_named(name)?);
        let mut map = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, w| w.strong_count() > 0);
        map.insert(name.to_string(), std::sync::Arc::downgrade(&b));
        Ok(b)
    }

    /// Member `name` inflated up to the end of its CCSF Frame chunk
    /// ([`crate::ccs::frame_end`]), or whole when it has none, shared as
    /// [`Archive::inflate_shared`] shares a file. A stream's scene is a set-up
    /// of 0.1-0.2 MB and then its frame records, to 83 MB in one file
    /// (`str0120`): those are read as they play ([`Archive::open_member`]).
    pub fn inflate_head_shared(&self, name: &str) -> Result<std::sync::Arc<Vec<u8>>> {
        let _p = crate::prof::scope(crate::prof::HEAD_INFLATE);
        let key = format!("{name}\0head");
        let held = self.shared.lock().unwrap_or_else(|e| e.into_inner()).get(&key).and_then(std::sync::Weak::upgrade);
        if let Some(b) = held {
            return Ok(b);
        }
        let m = self.find(name).ok_or_else(|| Error::NotFound(name.to_string()))?;
        if NOTE_INFLATED.load(std::sync::atomic::Ordering::Relaxed) {
            INFLATED.lock().unwrap_or_else(|e| e.into_inner()).push(name.to_string());
        }
        RECORDING.with(|r| {
            if let Some(r) = r.borrow_mut().as_mut() {
                r.insert(m.name.clone(), (m.offset, m.length));
            }
        });
        let fail = |e: std::io::Error| Error::Format(format!("{}: {e}", m.name));
        let mut r = self.reader(m)?;
        let mut out = Vec::new();
        // Read on in doubling pieces until the Frame chunk is in: the walk
        // is made again each time, over at most twice the set-up.
        let mut want = 256 * 1024;
        loop {
            let n = want - out.len();
            let got = (&mut r).take(n as u64).read_to_end(&mut out).map_err(fail)?;
            if got < n {
                break;
            }
            if let Some(end) = crate::ccs::frame_end(&out) {
                out.truncate(end);
                break;
            }
            want *= 2;
        }
        out.shrink_to_fit();
        let b = std::sync::Arc::new(out);
        let mut map = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, w| w.strong_count() > 0);
        map.insert(key, std::sync::Arc::downgrade(&b));
        Ok(b)
    }

    /// Member `m` inflating, read from the archive as it is read.
    fn reader(&self, m: &Member) -> Result<Box<dyn Read + '_>> {
        Ok(match &self.store {
            Store::Memory(data) => Box::new(GzDecoder::new(data.slice_at(m.offset, m.length)?)),
            Store::Image { file, base, len } => {
                let end = m.offset.saturating_add(m.length);
                if m.offset as u64 >= *len || end as u64 > *len {
                    return Err(Error::Format(format!("{} runs past the archive", m.name)));
                }
                let at = *base + m.offset as u64;
                let span = ImageSpan { file, at, end: at + m.length as u64 };
                Box::new(GzDecoder::new(std::io::BufReader::with_capacity(256 * 1024, span)))
            }
        })
    }

    /// Member `name` inflating, as [`Archive::reader`] reads it but holding
    /// the archive: what reads a stream scene's frame records on from the
    /// disc as they play.
    pub fn open_member(self: &std::sync::Arc<Self>, name: &str) -> Result<Box<dyn Read>> {
        let m = self.find(name).ok_or_else(|| Error::NotFound(name.to_string()))?;
        let end = m.offset.saturating_add(m.length);
        let len = match &self.store {
            Store::Memory(data) => data.len() as u64,
            Store::Image { len, .. } => *len,
        };
        if m.offset as u64 >= len || end as u64 > len {
            return Err(Error::Format(format!("{} runs past the archive", m.name)));
        }
        let span = MemberSpan { archive: self.clone(), at: m.offset as u64, end: end as u64 };
        Ok(Box::new(GzDecoder::new(std::io::BufReader::with_capacity(64 * 1024, span))))
    }
}

/// Bytes `at..end` of an archive (its own offsets), owning it: see
/// [`Archive::open_member`].
struct MemberSpan {
    archive: std::sync::Arc<Archive>,
    at: u64,
    end: u64,
}

impl Read for MemberSpan {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = usize::try_from(self.end - self.at).unwrap_or(usize::MAX);
        let n = buf.len().min(left);
        if n == 0 {
            return Ok(0);
        }
        let got = match &self.archive.store {
            Store::Memory(data) => {
                let at = usize::try_from(self.at).unwrap_or(usize::MAX);
                let from = data.get(at..at + n).ok_or_else(|| std::io::Error::other("past the archive"))?;
                buf[..n].copy_from_slice(from);
                n
            }
            Store::Image { file, base, .. } => {
                let mut image = file.lock().unwrap_or_else(|e| e.into_inner());
                image.seek(SeekFrom::Start(*base + self.at))?;
                image.read(&mut buf[..n])?
            }
        };
        self.at += got as u64;
        Ok(got)
    }
}

/// Bytes `at..end` of an image, each read taking the file's lock on its
/// own: another thread's reads of the image (the Vita's drawing thread)
/// are not held up for a whole inflate.
struct ImageSpan<'a> {
    file: &'a Mutex<File>,
    at: u64,
    end: u64,
}

impl Read for ImageSpan<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = usize::try_from(self.end - self.at).unwrap_or(usize::MAX);
        let n = buf.len().min(left);
        if n == 0 {
            return Ok(0);
        }
        let mut image = self.file.lock().unwrap_or_else(|e| e.into_inner());
        image.seek(SeekFrom::Start(self.at))?;
        let got = image.read(&mut buf[..n])?;
        self.at += got as u64;
        Ok(got)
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

/// The gzip FNAME of the member starting at `raw`.
pub fn gzip_name(raw: &[u8]) -> Option<String> {
    if raw.len() < 10 || raw[..3] != [0x1f, 0x8b, 0x08] || raw[3] & 8 == 0 {
        return None;
    }
    let mut p = 10;
    if raw[3] & 4 != 0 {
        p += 2 + u16::from_le_bytes([raw[10], raw[11]]) as usize;
    }
    let rest = raw.get(p..)?;
    let nul = rest.iter().position(|&b| b == 0)?;
    Some(rest[..nul].iter().map(|&b| b as char).collect())
}

/// The gzip member at `raw` with its FNAME replaced by `name` (the CRC
/// covers the inflated data only); None without an FNAME, or with a header
/// CRC (FHCRC) the new name would break.
pub fn renamed(raw: &[u8], name: &str) -> Option<Vec<u8>> {
    if raw.len() < 10 || raw[..3] != [0x1f, 0x8b, 0x08] || raw[3] & 8 == 0 || raw[3] & 2 != 0 {
        return None;
    }
    let mut p = 10;
    if raw[3] & 4 != 0 {
        p += 2 + u16::from_le_bytes([*raw.get(10)?, *raw.get(11)?]) as usize;
    }
    let nul = p + raw.get(p..)?.iter().position(|&b| b == 0)?;
    let mut out = Vec::with_capacity(raw.len() + name.len());
    out.extend_from_slice(&raw[..p]);
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&raw[nul..]);
    Some(out)
}
