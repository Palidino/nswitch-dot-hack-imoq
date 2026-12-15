//! HD textures: a PCSX2 texture pack's replacements (DDS, DXT5) drawn in
//! place of the disc's textures.
//!
//! PCSX2 names a replacement by its texture as the GS holds it:
//! `TEX0HASH-CLUTHASH-BITS.dds`, the first an XXH3-64 of the texture's
//! GS memory (swizzled blocks of 16x16 indices for PSMT8, 32x16 for
//! PSMT4, in raster order; a texture smaller than a block, its indices
//! row by row a byte each), the second of its palette as 32-bit colours
//! in index order, the last TEX0's PSM | TW << 6 | TH << 10 (packs made
//! by older PCSX2 also carry the old TCC bit, 1 << 14, which it ignores
//! now and so does [`Index`]). CCS textures fill their whole TW x TH, so
//! the name follows from the texture's own indices and palette:
//! [`name`], which piney-desktop calls as it decodes one
//! (`soft::PS2_NAMER`). Checked against a pack covering the five
//! .hack games: 3,879 of the 3,901 names whose texture is on
//! Infection's disc found (the rest palettes the game makes as it runs).
//!
//! The pack goes under [`DIR`] as it is downloaded, a `.zip` or `.rar`
//! read in place ([`Pack`]): one file kept open, each replacement a seek
//! and a read (one archive of every game's: each port finds its own by
//! name). Not its `.dds` files unpacked: a FAT / exFAT folder is searched
//! entry by entry at every open, and the pack's 7,230 in one took some
//! 150 ms an open on the console, the game's own card reads waiting
//! behind them (sorting them into folders on the console, renames that
//! search the folder too, would have taken half an hour or more).
//! [`Loader`] indexes it
//! on a thread of its own, then reads the files the renderer asks for
//! (`gl_draw`'s uploads), the disc's texture drawn until its replacement
//! is in. PCSX2's texels keep the GS's alpha (0x80 opaque); the renderer's
//! are doubled, so the loader doubles the DXT5 blocks' alpha end points
//! (or makes them opaque, for a draw that ignores the texture's alpha).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};

use piney_desktop::soft::Ps2Name;
use xxhash_rust::xxh3::{Xxh3, xxh3_64};

/// Where the pack goes: a `.zip` or `.rar`.
pub const DIR: &str = "sdmc:/switch/dothack/hd";

/// A flag file: replacements at the pack's full size (its packs are four
/// times the PS2's across). Without it they are kept to [`SCALE`] times:
/// the game's 640 x 448 frame is drawn 1.6 times up on a 720p screen, so
/// twice the texels is about all that shows, at a quarter of the card
/// reads and memory (the pack's next mip level, read alone).
pub const FULL: &str = "sdmc:/switch/dothack/hdfull";

/// How many times the PS2 texture's size a replacement is kept to.
pub const SCALE: u32 = 2;

/// A flag file: HD textures off even with [`DIR`] there.
pub const OFF: &str = "sdmc:/switch/dothack/nohd";


/// [`DIR`], if HD textures are on: it is there and no [`OFF`] flag.
fn pack_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(DIR);
    if !dir.is_dir() {
        return None;
    }
    if Path::new(OFF).exists() {
        println!("switch-step: HD textures off ({OFF})");
        return None;
    }
    Some(dir)
}

/// How deep under the pack's folder archives are looked for.
const DEPTH: usize = 4;

/// The `.zip` / `.rar` files under `root` ([`DEPTH`] deep), and how many
/// `.dds` files lie there loose (not read: the log says so).
fn walk(root: &Path) -> (Vec<PathBuf>, usize) {
    let (mut archives, mut loose) = (Vec::new(), 0);
    let mut dirs = vec![(root.to_path_buf(), 0)];
    while let Some((d, depth)) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            let ext = path.extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase);
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if depth < DEPTH {
                    dirs.push((path, depth + 1));
                }
            } else if ext.as_deref() == Some("dds") {
                loose += 1;
            } else if matches!(ext.as_deref(), Some("zip" | "rar")) {
                archives.push(path);
            }
        }
    }
    archives.sort();
    (archives, loose)
}

const PSMT8: u8 = 0x13;
const PSMT4: u8 = 0x14;

/// PCSX2's GSTables `columnTable8`: a PSMT8 texel's byte in its 256-byte
/// block, by (y, x) in the 16x16 block.
const COLUMN8: [[u8; 16]; 16] = [
    [0, 4, 16, 20, 32, 36, 48, 52, 2, 6, 18, 22, 34, 38, 50, 54],
    [8, 12, 24, 28, 40, 44, 56, 60, 10, 14, 26, 30, 42, 46, 58, 62],
    [33, 37, 49, 53, 1, 5, 17, 21, 35, 39, 51, 55, 3, 7, 19, 23],
    [41, 45, 57, 61, 9, 13, 25, 29, 43, 47, 59, 63, 11, 15, 27, 31],
    [96, 100, 112, 116, 64, 68, 80, 84, 98, 102, 114, 118, 66, 70, 82, 86],
    [104, 108, 120, 124, 72, 76, 88, 92, 106, 110, 122, 126, 74, 78, 90, 94],
    [65, 69, 81, 85, 97, 101, 113, 117, 67, 71, 83, 87, 99, 103, 115, 119],
    [73, 77, 89, 93, 105, 109, 121, 125, 75, 79, 91, 95, 107, 111, 123, 127],
    [128, 132, 144, 148, 160, 164, 176, 180, 130, 134, 146, 150, 162, 166, 178, 182],
    [136, 140, 152, 156, 168, 172, 184, 188, 138, 142, 154, 158, 170, 174, 186, 190],
    [161, 165, 177, 181, 129, 133, 145, 149, 163, 167, 179, 183, 131, 135, 147, 151],
    [169, 173, 185, 189, 137, 141, 153, 157, 171, 175, 187, 191, 139, 143, 155, 159],
    [224, 228, 240, 244, 192, 196, 208, 212, 226, 230, 242, 246, 194, 198, 210, 214],
    [232, 236, 248, 252, 200, 204, 216, 220, 234, 238, 250, 254, 202, 206, 218, 222],
    [193, 197, 209, 213, 225, 229, 241, 245, 195, 199, 211, 215, 227, 231, 243, 247],
    [201, 205, 217, 221, 233, 237, 249, 253, 203, 207, 219, 223, 235, 239, 251, 255],
];

/// PCSX2's `columnTable4`: a PSMT4 texel's nibble in its 256-byte block,
/// by (y, x) in the 32x16 block.
const COLUMN4: [[u16; 32]; 16] = [
    [0, 8, 32, 40, 64, 72, 96, 104, 2, 10, 34, 42, 66, 74, 98, 106, 4, 12, 36, 44, 68, 76, 100, 108, 6, 14, 38, 46, 70, 78, 102, 110],
    [16, 24, 48, 56, 80, 88, 112, 120, 18, 26, 50, 58, 82, 90, 114, 122, 20, 28, 52, 60, 84, 92, 116, 124, 22, 30, 54, 62, 86, 94, 118, 126],
    [65, 73, 97, 105, 1, 9, 33, 41, 67, 75, 99, 107, 3, 11, 35, 43, 69, 77, 101, 109, 5, 13, 37, 45, 71, 79, 103, 111, 7, 15, 39, 47],
    [81, 89, 113, 121, 17, 25, 49, 57, 83, 91, 115, 123, 19, 27, 51, 59, 85, 93, 117, 125, 21, 29, 53, 61, 87, 95, 119, 127, 23, 31, 55, 63],
    [192, 200, 224, 232, 128, 136, 160, 168, 194, 202, 226, 234, 130, 138, 162, 170, 196, 204, 228, 236, 132, 140, 164, 172, 198, 206, 230, 238, 134, 142, 166, 174],
    [208, 216, 240, 248, 144, 152, 176, 184, 210, 218, 242, 250, 146, 154, 178, 186, 212, 220, 244, 252, 148, 156, 180, 188, 214, 222, 246, 254, 150, 158, 182, 190],
    [129, 137, 161, 169, 193, 201, 225, 233, 131, 139, 163, 171, 195, 203, 227, 235, 133, 141, 165, 173, 197, 205, 229, 237, 135, 143, 167, 175, 199, 207, 231, 239],
    [145, 153, 177, 185, 209, 217, 241, 249, 147, 155, 179, 187, 211, 219, 243, 251, 149, 157, 181, 189, 213, 221, 245, 253, 151, 159, 183, 191, 215, 223, 247, 255],
    [256, 264, 288, 296, 320, 328, 352, 360, 258, 266, 290, 298, 322, 330, 354, 362, 260, 268, 292, 300, 324, 332, 356, 364, 262, 270, 294, 302, 326, 334, 358, 366],
    [272, 280, 304, 312, 336, 344, 368, 376, 274, 282, 306, 314, 338, 346, 370, 378, 276, 284, 308, 316, 340, 348, 372, 380, 278, 286, 310, 318, 342, 350, 374, 382],
    [321, 329, 353, 361, 257, 265, 289, 297, 323, 331, 355, 363, 259, 267, 291, 299, 325, 333, 357, 365, 261, 269, 293, 301, 327, 335, 359, 367, 263, 271, 295, 303],
    [337, 345, 369, 377, 273, 281, 305, 313, 339, 347, 371, 379, 275, 283, 307, 315, 341, 349, 373, 381, 277, 285, 309, 317, 343, 351, 375, 383, 279, 287, 311, 319],
    [448, 456, 480, 488, 384, 392, 416, 424, 450, 458, 482, 490, 386, 394, 418, 426, 452, 460, 484, 492, 388, 396, 420, 428, 454, 462, 486, 494, 390, 398, 422, 430],
    [464, 472, 496, 504, 400, 408, 432, 440, 466, 474, 498, 506, 402, 410, 434, 442, 468, 476, 500, 508, 404, 412, 436, 444, 470, 478, 502, 510, 406, 414, 438, 446],
    [385, 393, 417, 425, 449, 457, 481, 489, 387, 395, 419, 427, 451, 459, 483, 491, 389, 397, 421, 429, 453, 461, 485, 493, 391, 399, 423, 431, 455, 463, 487, 495],
    [401, 409, 433, 441, 465, 473, 497, 505, 403, 411, 435, 443, 467, 475, 499, 507, 405, 413, 437, 445, 469, 477, 501, 509, 407, 415, 439, 447, 471, 479, 503, 511],
];

/// A CCS texture's (or a run-time upload's) name in a PCSX2 pack: `psm`
/// PSMT8 or PSMT4, `tw` and `th` log2 of its size, `pixels` its level-0
/// indices row by row (PSMT4 two a byte, the first low), `colours` its
/// palette in GS units. `None` for another format.
pub fn name(psm: u8, tw: u8, th: u8, pixels: &[u8], colours: &[[u8; 4]]) -> Option<Ps2Name> {
    if !matches!(psm, PSMT8 | PSMT4) || tw > 10 || th > 10 {
        return None;
    }
    let (w, h) = (1usize << tw, 1usize << th);
    let index = |x: usize, y: usize| -> u8 {
        let i = y * w + x;
        if psm == PSMT8 {
            pixels.get(i).copied().unwrap_or(0)
        } else {
            pixels.get(i / 2).map_or(0, |b| if i & 1 == 1 { b >> 4 } else { b & 15 })
        }
    };
    let mut hash = Xxh3::new();
    let (bw, bh) = if psm == PSMT8 { (16, 16) } else { (32, 16) };
    if w < bw || h < bh {
        let mut row = vec![0u8; w];
        for y in 0..h {
            for (x, t) in row.iter_mut().enumerate() {
                *t = index(x, y);
            }
            hash.update(&row);
        }
    } else {
        let mut block = [0u8; 256];
        for by in (0..h).step_by(bh) {
            for bx in (0..w).step_by(bw) {
                block.fill(0);
                for y in 0..bh {
                    for x in 0..bw {
                        let v = index(bx + x, by + y);
                        if psm == PSMT8 {
                            block[usize::from(COLUMN8[y][x])] = v;
                        } else {
                            let n = usize::from(COLUMN4[y][x]);
                            block[n >> 1] |= if n & 1 == 1 { v << 4 } else { v & 15 };
                        }
                    }
                }
                hash.update(&block);
            }
        }
    }
    let n = if psm == PSMT8 { 256 } else { 16 };
    let mut clut = Vec::with_capacity(n * 4);
    for i in 0..n {
        clut.extend_from_slice(&colours.get(i).copied().unwrap_or([0; 4]));
    }
    Some((hash.digest(), xxh3_64(&clut), bits(psm, tw, th)))
}

fn bits(psm: u8, tw: u8, th: u8) -> u32 {
    u32::from(psm) | u32::from(tw) << 6 | u32::from(th) << 10
}

/// A pack's file name's [`Ps2Name`]: `TEX0-CLUT-BITS` or `TEX0-BITS`
/// (no palette: CLUT hash 0), hex, the old TCC bit dropped. Region and
/// mip-level names are not read.
fn parse(stem: &str) -> Option<Ps2Name> {
    let parts: Vec<&str> = stem.split('-').collect();
    let hex = |s: &str| u64::from_str_radix(s, 16).ok();
    let (tex, clut, bits) = match parts[..] {
        [t, c, b] => (hex(t)?, hex(c)?, hex(b)?),
        [t, b] => (hex(t)?, 0, hex(b)?),
        _ => return None,
    };
    Some((tex, clut, (bits as u32) & !(1 << 14)))
}

/// A replacement ready for the GPU: DXT5 levels, largest first.
pub struct Loaded {
    /// The renderer's key of the texture it replaces.
    pub key: u64,
    /// Each level's (width, height, bytes).
    pub levels: Vec<(u32, u32, std::ops::Range<usize>)>,
    pub data: Vec<u8>,
}

/// A DDS file's bytes, read at offsets: a zip's stored entry, or one
/// unpacked in memory.
trait At {
    fn len(&self) -> usize;
    fn read_at(&mut self, at: usize, buf: &mut [u8]) -> Result<(), String>;
}

/// A file's bytes from `base` on, `len` of them.
struct FileAt<'a> {
    file: &'a mut std::fs::File,
    base: u64,
    len: usize,
}

impl At for FileAt<'_> {
    fn len(&self) -> usize {
        self.len
    }
    fn read_at(&mut self, at: usize, buf: &mut [u8]) -> Result<(), String> {
        read_exact_at(self.file, self.base + at as u64, buf).map_err(|e| e.to_string())
    }
}

impl At for Vec<u8> {
    fn len(&self) -> usize {
        self.len()
    }
    fn read_at(&mut self, at: usize, buf: &mut [u8]) -> Result<(), String> {
        let from = self.get(at..at + buf.len()).ok_or("short")?;
        buf.copy_from_slice(from);
        Ok(())
    }
}

fn read_exact_at(file: &mut std::fs::File, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(buf)
}

/// Each level's (width, height, bytes), and the bytes.
type Levels = (Vec<(u32, u32, std::ops::Range<usize>)>, Vec<u8>);

/// A DDS file's DXT5 levels from the largest no bigger than `max_w` x
/// `max_h` (all of them for 0, or the smallest if none is that small)
/// down to the smallest no smaller than `min_w` x `min_h`: the disc's
/// texture has no smaller levels either, and each level is another
/// transfer to the GPU. Only those levels are read: a pack's top level
/// is three quarters of its file.
fn dds(src: &mut dyn At, max_w: u32, max_h: u32, min_w: u32, min_h: u32) -> Result<Levels, String> {
    let len = src.len();
    let mut head = [0u8; 148];
    let head = &mut head[..len.min(148)];
    src.read_at(0, head)?;
    let head = &*head;
    let u32_at = |at: usize| head.get(at..at + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()));
    if head.get(..4) != Some(b"DDS ") {
        return Err("not a DDS file".into());
    }
    let height = u32_at(12).ok_or("short")?;
    let width = u32_at(16).ok_or("short")?;
    let mips = u32_at(28).ok_or("short")?.max(1);
    let fourcc = head.get(84..88).ok_or("short")?;
    let start = match fourcc {
        b"DXT5" => 128,
        // DXGI_FORMAT_BC3_UNORM(_SRGB).
        b"DX10" if matches!(u32_at(128), Some(77 | 78)) => 148,
        _ => return Err(format!("not DXT5 ({:?})", String::from_utf8_lossy(fourcc))),
    };
    let mut all = Vec::new();
    let (mut w, mut h, mut at) = (width, height, 0usize);
    for _ in 0..mips {
        let size = (w.div_ceil(4).max(1) * h.div_ceil(4).max(1) * 16) as usize;
        if start + at + size > len {
            break;
        }
        all.push((w, h, at..at + size));
        at += size;
        if w == 1 && h == 1 {
            break;
        }
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
    }
    let first = match max_w {
        0 => 0,
        _ => all.iter().position(|l| l.0 <= max_w && l.1 <= max_h).unwrap_or(all.len().saturating_sub(1)),
    };
    let last = all
        .iter()
        .rposition(|l| l.0 >= min_w && l.1 >= min_h)
        .unwrap_or(all.len().saturating_sub(1))
        .max(first);
    let from = all.get(first).ok_or("no whole level")?.2.start;
    let levels: Vec<_> = all[first..=last].iter().map(|(w, h, r)| (*w, *h, r.start - from..r.end - from)).collect();
    let mut data = vec![0u8; all[last].2.end - from];
    src.read_at(start + from, &mut data)?;
    Ok((levels, data))
}

/// Where a replacement is.
enum Entry {
    /// In zip `pack`: its local header at `local`; stored (method 0) or
    /// deflated (8), `packed` bytes for `size`.
    Zip { pack: usize, local: u64, method: u16, packed: u64, size: u64 },
    /// In RAR5 `pack`: its header and data at `head..end`.
    Rar { pack: usize, head: u64, end: u64 },
}

impl Entry {
    /// The replacement's levels ([`dds`]).
    fn read(&self, packs: &mut [Pack], max_w: u32, max_h: u32, min_w: u32, min_h: u32) -> Result<Levels, String> {
        match *self {
            Entry::Zip { pack, local, method, packed, size } => {
                let file = &mut packs[pack].file;
                let mut head = [0u8; 30];
                read_exact_at(file, local, &mut head).map_err(|e| e.to_string())?;
                if head[..4] != [0x50, 0x4b, 3, 4] {
                    return Err("no zip local header".into());
                }
                let skip = u64::from(u16_le(&head, 26)) + u64::from(u16_le(&head, 28));
                let base = local + 30 + skip;
                match method {
                    // Stored: only the levels wanted read.
                    0 => dds(&mut FileAt { file, base, len: size as usize }, max_w, max_h, min_w, min_h),
                    _ => {
                        let mut deflated = vec![0u8; packed as usize];
                        read_exact_at(file, base, &mut deflated).map_err(|e| e.to_string())?;
                        let mut data = miniz_oxide::inflate::decompress_to_vec_with_limit(&deflated, size as usize)
                            .map_err(|e| format!("deflate: {e:?}"))?;
                        dds(&mut data, max_w, max_h, min_w, min_h)
                    }
                }
            }
            Entry::Rar { pack, head, end } => {
                let pack = &mut packs[pack];
                // The archive's signature and main header, then this file's
                // header and data, then an end: an archive of one, for the
                // decoder (which wants it all in memory).
                let Kind::Rar { ref main } = pack.kind else { return Err("not a RAR".into()) };
                let mut one = main.clone();
                let at = one.len();
                one.resize(at + (end - head) as usize, 0);
                read_exact_at(&mut pack.file, head, &mut one[at..]).map_err(|e| e.to_string())?;
                // And an end-of-archive header: size 3, type 5, no flags.
                let end_header = [3, 5, 0, 0];
                one.extend_from_slice(&rar_codec::crc32(&end_header).to_le_bytes());
                one.extend_from_slice(&end_header);
                let arc = rar_codec::Archive::open_lenient(&one).map_err(|e| format!("RAR: {e:?}"))?;
                let mut data = arc.extract_index(0).map_err(|e| format!("RAR: {e:?}"))?;
                dds(&mut data, max_w, max_h, min_w, min_h)
            }
        }
    }

    /// For the log: the archive and the name in it.
    fn describe(&self, packs: &[Pack], name: Ps2Name) -> String {
        match self {
            Entry::Zip { pack, .. } | Entry::Rar { pack, .. } => format!(
                "{} {:x}-{:x}-{:08x}",
                packs[*pack].path.display(),
                name.0,
                name.1,
                name.2 | 1 << 14
            ),
        }
    }
}

fn u16_le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_le(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// An archive of replacements, kept open.
struct Pack {
    path: PathBuf,
    file: std::fs::File,
    kind: Kind,
}

enum Kind {
    Zip,
    /// RAR5: the archive's signature and main header, put before an
    /// entry's to decode it alone.
    Rar { main: Vec<u8> },
}

/// A replacement's file name in an archive: its last part, `.dds`.
fn dds_stem(path: &str) -> Option<&str> {
    let last = path.rsplit(['/', '\\']).next()?;
    let dot = last.len().checked_sub(4)?;
    last.get(dot..)?.eq_ignore_ascii_case(".dds").then(|| &last[..dot])
}

impl Pack {
    /// The archive at `path` opened and its replacements put in `index`
    /// (number `id`), with how they were found for the log.
    fn open(path: &Path, id: usize, index: &mut HashMap<Ps2Name, Entry>) -> Result<(Pack, String), String> {
        let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        let mut sig = [0u8; 8];
        read_exact_at(&mut file, 0, &mut sig).map_err(|e| e.to_string())?;
        let (kind, how) = if sig[..4] == [0x50, 0x4b, 3, 4] || sig[..4] == [0x50, 0x4b, 5, 6] {
            (Kind::Zip, zip_index(&mut file, len, id, index)?)
        } else if &sig == b"Rar!\x1a\x07\x01\x00" {
            let (main, how) = rar_index(&mut file, path, len, id, index)?;
            (Kind::Rar { main }, how)
        } else if &sig[..7] == b"Rar!\x1a\x07\x00" {
            return Err("an older RAR (RAR4): repack it as a .zip, or unpack it".into());
        } else {
            return Err("not a zip or RAR".into());
        };
        Ok((Pack { path: path.to_path_buf(), file, kind }, how))
    }
}

/// A zip's replacements from its central directory (zip64 too): one
/// read. Stored and deflated entries; others (encrypted, other methods)
/// counted in the log.
fn zip_index(file: &mut std::fs::File, len: u64, id: usize, index: &mut HashMap<Ps2Name, Entry>) -> Result<String, String> {
    let err = |e: std::io::Error| e.to_string();
    // The end record: in the last 22 bytes, or before a comment.
    let tail_len = len.min(22 + 65535);
    let mut tail = vec![0u8; tail_len as usize];
    read_exact_at(file, len - tail_len, &mut tail).map_err(err)?;
    let end = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 5, 6])
        .ok_or("no zip end record")?;
    let (mut count, mut cd_size, mut cd_at) =
        (u64::from(u16_le(&tail, end + 10)), u64::from(u32_le(&tail, end + 12)), u64::from(u32_le(&tail, end + 16)));
    if count == 0xffff || cd_size == 0xffff_ffff || cd_at == 0xffff_ffff {
        // Zip64: its locator just before, pointing at its end record.
        let loc = end.checked_sub(20).ok_or("no zip64 locator")?;
        if tail[loc..loc + 4] != [0x50, 0x4b, 6, 7] {
            return Err("no zip64 locator".into());
        }
        let mut rec = [0u8; 56];
        read_exact_at(file, u64_le(&tail, loc + 8), &mut rec).map_err(err)?;
        if rec[..4] != [0x50, 0x4b, 6, 6] {
            return Err("no zip64 end record".into());
        }
        (count, cd_size, cd_at) = (u64_le(&rec, 32), u64_le(&rec, 40), u64_le(&rec, 48));
    }
    let mut cd = vec![0u8; cd_size as usize];
    read_exact_at(file, cd_at, &mut cd).map_err(err)?;
    let mut at = 0usize;
    let mut skipped: HashMap<String, usize> = HashMap::new();
    for _ in 0..count {
        let Some(h) = cd.get(at..at + 46) else { break };
        if h[..4] != [0x50, 0x4b, 1, 2] {
            break;
        }
        let (flags, method) = (u16_le(h, 8), u16_le(h, 10));
        let (mut packed, mut size) = (u64::from(u32_le(h, 20)), u64::from(u32_le(h, 24)));
        let (n, e, c) = (usize::from(u16_le(h, 28)), usize::from(u16_le(h, 30)), usize::from(u16_le(h, 32)));
        let mut local = u64::from(u32_le(h, 42));
        let name = cd.get(at + 46..at + 46 + n).map(String::from_utf8_lossy).unwrap_or_default().into_owned();
        let extra = cd.get(at + 46 + n..at + 46 + n + e).unwrap_or(&[]);
        at += 46 + n + e + c;
        // Zip64's sizes and offset, those the header left at all ones.
        let mut x = 0;
        while x + 4 <= extra.len() {
            let (id, sz) = (u16_le(extra, x), usize::from(u16_le(extra, x + 2)));
            if id == 1 {
                let mut v = x + 4;
                for field in [&mut size, &mut packed, &mut local] {
                    if *field == 0xffff_ffff && v + 8 <= x + 4 + sz {
                        *field = u64_le(extra, v);
                        v += 8;
                    }
                }
            }
            x += 4 + sz;
        }
        let Some(stem) = dds_stem(&name) else { continue };
        let Some(ps2) = parse(stem) else { continue };
        if flags & 1 != 0 {
            *skipped.entry("encrypted".into()).or_default() += 1;
        } else if !matches!(method, 0 | 8) {
            *skipped.entry(format!("compression method {method}")).or_default() += 1;
        } else {
            index.insert(ps2, Entry::Zip { pack: id, local, method, packed, size });
        }
    }
    Ok(format!("zip, central directory read{}", skipped_note(&skipped)))
}

fn skipped_note(skipped: &HashMap<String, usize>) -> String {
    if skipped.is_empty() {
        return String::new();
    }
    let mut v: Vec<_> = skipped.iter().map(|(why, n)| format!("{n} {why}")).collect();
    v.sort();
    format!(", not readable here: {}", v.join(", "))
}

/// A RAR5 variable-length integer at `b[*i..]`.
fn vint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..70).step_by(7) {
        let c = *b.get(*i)?;
        *i += 1;
        v |= u64::from(c & 0x7f) << shift;
        if c < 0x80 {
            return Some(v);
        }
    }
    None
}

/// The index file kept beside a RAR (`NAME.rar.index`): walking its
/// headers is a read each, some seconds on the card for a pack's
/// thousands, so the first start writes what it found.
const RAR_INDEX_VERSION: &str = "piney-hd-rar-index 1";

/// A RAR5's replacements, from its index file if that is the archive's
/// (same size and time), else from walking its headers (and the index
/// file written). Non-solid single-volume archives without encryption:
/// each entry then decodes alone. Returns the signature and main header.
fn rar_index(
    file: &mut std::fs::File,
    path: &Path,
    len: u64,
    id: usize,
    index: &mut HashMap<Ps2Name, Entry>,
) -> Result<(Vec<u8>, String), String> {
    let mtime = std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let stamp = format!("{RAR_INDEX_VERSION} {len} {mtime}");
    let mut idx_path = path.as_os_str().to_owned();
    idx_path.push(".index");
    let idx_path = PathBuf::from(idx_path);
    if let Ok(text) = std::fs::read_to_string(&idx_path) {
        let mut lines = text.lines();
        if lines.next() == Some(stamp.as_str()) {
            let main = lines.next().and_then(|l| l.strip_prefix("main ")).and_then(unhex);
            if let Some(main) = main {
                for l in lines {
                    let mut f = l.split(' ');
                    let (Some(stem), Some(head), Some(end)) = (f.next(), f.next(), f.next()) else { continue };
                    let (Some(name), Ok(head), Ok(end)) = (parse(stem), head.parse(), end.parse()) else { continue };
                    index.insert(name, Entry::Rar { pack: id, head, end });
                }
                return Ok((main, format!("from {}", idx_path.display())));
            }
        }
    }
    let err = |e: std::io::Error| e.to_string();
    let mut main = Vec::new();
    let mut out = format!("{stamp}\n");
    let mut skipped: HashMap<String, usize> = HashMap::new();
    let mut pos = 8u64;
    let mut buf = vec![0u8; 512];
    while pos < len {
        // CRC32, the header's size, then the header.
        let first = (len - pos).min(buf.len() as u64) as usize;
        read_exact_at(file, pos, &mut buf[..first]).map_err(err)?;
        let mut i = 4;
        let size = vint(&buf[..first], &mut i).ok_or("short RAR header")? as usize;
        let total = i + size;
        if total > first {
            if pos + total as u64 > len {
                return Err("RAR header past the end".into());
            }
            buf.resize(total.max(buf.len()), 0);
            read_exact_at(file, pos, &mut buf[..total]).map_err(err)?;
        }
        let h = &buf[..total];
        let kind = vint(h, &mut i).ok_or("bad RAR header")?;
        let flags = vint(h, &mut i).ok_or("bad RAR header")?;
        let extra_size = if flags & 1 != 0 { vint(h, &mut i).ok_or("bad RAR header")? } else { 0 };
        let data_size = if flags & 2 != 0 { vint(h, &mut i).ok_or("bad RAR header")? } else { 0 };
        let next = pos + total as u64 + data_size;
        match kind {
            1 => {
                let archive_flags = vint(h, &mut i).ok_or("bad RAR header")?;
                if archive_flags & 1 != 0 {
                    return Err("a multi-volume RAR: join it into one, or unpack it".into());
                }
                if archive_flags & 4 != 0 {
                    return Err("a solid RAR (each file packed with the ones before it): repack it not solid, or as a .zip, or unpack it".into());
                }
                main = vec![0u8; next as usize];
                read_exact_at(file, 0, &mut main).map_err(err)?;
            }
            2 => {
                let file_flags = vint(h, &mut i).ok_or("bad RAR header")?;
                let _size = vint(h, &mut i).ok_or("bad RAR header")?;
                let _attributes = vint(h, &mut i).ok_or("bad RAR header")?;
                i += 4 * usize::from(file_flags & 2 != 0) + 4 * usize::from(file_flags & 4 != 0);
                let comp = vint(h, &mut i).ok_or("bad RAR header")?;
                let _os = vint(h, &mut i).ok_or("bad RAR header")?;
                let n = vint(h, &mut i).ok_or("bad RAR header")? as usize;
                let name = h.get(i..i + n).map(String::from_utf8_lossy).unwrap_or_default();
                // Its extra area's records: type 1 is encryption.
                let extra = h.get(total - extra_size as usize..).unwrap_or(&[]);
                let mut x = 0;
                let mut encrypted = false;
                while x < extra.len() {
                    let Some(rsize) = vint(extra, &mut x) else { break };
                    let body = x;
                    if vint(extra, &mut x) == Some(1) {
                        encrypted = true;
                    }
                    x = body + rsize as usize;
                }
                let Some(name) = dds_stem(&name).and_then(|s| parse(s).map(|n| (s.to_string(), n))) else {
                    pos = next;
                    continue;
                };
                if file_flags & 1 != 0 {
                } else if encrypted {
                    *skipped.entry("encrypted".into()).or_default() += 1;
                } else if flags & 0x18 != 0 {
                    *skipped.entry("split across volumes".into()).or_default() += 1;
                } else if comp & 0x3f != 0 {
                    *skipped.entry("RAR 7 compression".into()).or_default() += 1;
                } else {
                    out.push_str(&format!("{} {pos} {next}\n", name.0));
                    index.insert(name.1, Entry::Rar { pack: id, head: pos, end: next });
                }
            }
            4 => return Err("an encrypted RAR".into()),
            5 => break,
            _ => {}
        }
        pos = next;
    }
    if main.is_empty() {
        return Err("no RAR main header".into());
    }
    out.insert_str(stamp.len() + 1, &format!("main {}\n", hex(&main)));
    let wrote = match std::fs::write(&idx_path, out) {
        Ok(()) => format!("headers walked, {} written", idx_path.display()),
        Err(e) => format!("headers walked; {} not written: {e}", idx_path.display()),
    };
    Ok((main, format!("{wrote}{}", skipped_note(&skipped))))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// The DXT5 blocks' alpha end points doubled (GS alpha to the renderer's:
/// alpha interpolates linearly between them, so every texel's doubles),
/// or every texel opaque.
fn fix_alpha(data: &mut [u8], opaque: bool) {
    for block in data.chunks_exact_mut(16) {
        if opaque {
            // a0 = a1 = 255, every index 0.
            block[..8].copy_from_slice(&[255, 255, 0, 0, 0, 0, 0, 0]);
            continue;
        }
        let (a0, a1) = (block[0], block[1]);
        let (d0, d1) = ((u16::from(a0) * 2).min(255) as u8, (u16::from(a1) * 2).min(255) as u8);
        if a0 > a1 && d0 == d1 {
            // Both past 127: the eight-value mode would turn into the
            // six-value one (whose indices 6 and 7 are 0 and 255). Solid.
            block[..8].copy_from_slice(&[255, 255, 0, 0, 0, 0, 0, 0]);
        } else {
            block[0] = d0;
            block[1] = d1;
        }
    }
}

/// The pack's index and the thread that reads its files.
pub struct Loader {
    ask: Sender<(u64, Ps2Name, bool)>,
    loaded: Receiver<Loaded>,
    /// Names asked for that the pack has none of.
    missing: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

/// What [`Loader::poll`] hands back, with counts for the log.
#[derive(Default, Clone, Copy)]
pub struct Counts {
    pub asked: u64,
    pub replaced: u64,
    /// Drawn textures with no name to ask by (not PSMT8 / PSMT4, or
    /// decoded with no name).
    pub unnamed: u64,
    /// Seconds spent putting replacements on the GPU (`take_hd`).
    pub take_secs: f64,
}

impl Loader {
    /// The loader thread started, if HD textures are on: [`DIR`] there,
    /// no [`OFF`] flag, and the game run as an application (a title
    /// launched holding R), with its memory: as an applet (from the
    /// album) homebrew has some 440 MB, too little.
    pub fn start() -> Option<Loader> {
        let dir = pack_dir()?;
        #[cfg(feature = "switch")]
        {
            // SAFETY: a libnx call with no arguments, after appletInitialize.
            let applet = unsafe { appletGetAppletType() };
            if !matches!(applet, APPLET_APPLICATION | APPLET_SYSTEM_APPLICATION) {
                println!(
                    "switch-step: HD textures off: run as an applet (type {applet}), with too little memory; launch a game holding R for them"
                );
                return None;
            }
        }
        let scale = if Path::new(FULL).exists() { 0 } else { SCALE };
        Loader::start_in(dir, scale)
    }

    /// The loader thread on the pack in `dir`, replacements kept to
    /// `scale` times the PS2's size (0: the pack's): the Mac's probe
    /// (`examples/hd_probe.rs`) starts it so.
    pub fn start_in(dir: PathBuf, scale: u32) -> Option<Loader> {
        println!(
            "switch-step: HD textures kept to {}",
            if scale == 0 { "the pack's size".to_string() } else { format!("{scale}x the PS2's (no {FULL} flag)") }
        );
        let missing = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let missed = missing.clone();
        let (ask, asks) = channel::<(u64, Ps2Name, bool)>();
        // A few replacements read ahead of the renderer, no more: each is
        // up to 5.6 MB.
        let (done, loaded) = sync_channel::<Loaded>(4);
        std::thread::Builder::new()
            .name("hd".into())
            .stack_size(256 << 10)
            .spawn(move || run(&dir, scale, &asks, &done, &missed))
            .ok()?;
        Some(Loader { ask, loaded, missing })
    }

    /// Texture `key`, named `name`, uploaded: its replacement asked for
    /// (if the pack has one), opaque or with its alpha.
    pub fn ask(&self, key: u64, name: Ps2Name, opaque: bool) {
        let _ = self.ask.send((key, name, opaque));
    }

    /// Names asked for that the pack has none of, so far.
    pub fn missing(&self) -> u64 {
        self.missing.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The next replacement read, if one is.
    pub fn poll(&self) -> Option<Loaded> {
        self.loaded.try_recv().ok()
    }
}

#[cfg(feature = "switch")]
const APPLET_APPLICATION: i32 = 0;
#[cfg(feature = "switch")]
const APPLET_SYSTEM_APPLICATION: i32 = 4;

#[cfg(feature = "switch")]
unsafe extern "C" {
    /// libnx: the AppletType this process runs as.
    fn appletGetAppletType() -> i32;
}

fn run(
    dir: &Path,
    scale: u32,
    asks: &Receiver<(u64, Ps2Name, bool)>,
    done: &SyncSender<Loaded>,
    missing: &std::sync::atomic::AtomicU64,
) {
    #[cfg(feature = "switch")]
    crate::horizon::pin_current(2, 0b101, 0x2E);
    let t = std::time::Instant::now();
    let mut index: HashMap<Ps2Name, Entry> = HashMap::new();
    let (archives, loose) = walk(dir);
    let mut packs = Vec::new();
    for path in archives {
        let t0 = std::time::Instant::now();
        let before = index.len();
        match Pack::open(&path, packs.len(), &mut index) {
            Ok((pack, how)) => {
                println!(
                    "switch-step: HD textures: {} in {} ({how} in {:.2} s)",
                    index.len() - before,
                    path.display(),
                    t0.elapsed().as_secs_f64()
                );
                packs.push(pack);
            }
            Err(e) => println!("switch-step: HD textures: {} not read: {e}", path.display()),
        }
    }
    if loose > 0 {
        println!(
            "switch-step: HD textures: {loose} loose .dds files in {} not read (opening each in folders of thousands is slow on the card, and stutters the game): copy the pack as its .zip / .rar instead",
            dir.display()
        );
    }
    println!(
        "switch-step: HD textures: {} in {} (indexed in {:.0} ms)",
        index.len(),
        dir.display(),
        t.elapsed().as_secs_f64() * 1e3
    );
    if index.is_empty() {
        return;
    }
    let (mut found, mut failed, mut missed) = (0u64, 0u64, 0u64);
    let mut read_bytes = 0u64;
    let mut read_time = 0.0f64;
    while let Ok((key, name, opaque)) = asks.recv() {
        let Some(entry) = index.get(&name) else {
            missed += 1;
            missing.store(missed, std::sync::atomic::Ordering::Relaxed);
            // The first few, to tell a texture the pack lacks from one
            // named otherwise here (its size in the bits: PSM, log2 w, h).
            if missed <= 40 {
                let (w, h) = (1u32 << ((name.2 >> 6) & 15), 1u32 << ((name.2 >> 10) & 15));
                println!(
                    "switch-step: HD texture not in the pack: {:x}-{:x}-{:08x} ({w}x{h})",
                    name.0,
                    name.1,
                    name.2 | 1 << 14
                );
            }
            continue;
        };
        let (pw, ph) = (1u32 << ((name.2 >> 6) & 15), 1u32 << ((name.2 >> 10) & 15));
        let t0 = std::time::Instant::now();
        let read = entry.read(&mut packs, pw * scale, ph * scale, pw, ph);
        read_time += t0.elapsed().as_secs_f64();
        match read {
            Ok((levels, mut data)) => {
                fix_alpha(&mut data, opaque);
                found += 1;
                read_bytes += data.len() as u64;
                if found <= 3 || found.is_power_of_two() {
                    println!(
                        "switch-step: HD texture {found}: {} as {}x{} ({pw}x{ph} on the disc); {} MB read so far in {:.1} s",
                        entry.describe(&packs, name),
                        levels[0].0,
                        levels[0].1,
                        read_bytes >> 20,
                        read_time
                    );
                }
                if done.send(Loaded { key, levels, data }).is_err() {
                    return;
                }
            }
            Err(e) => {
                failed += 1;
                if failed <= 10 {
                    println!("switch-step: HD texture {}: {e}", entry.describe(&packs, name));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every replacement in an archive read and compared with the loose
    /// file of its name: HD_CHECK_PACK=ARCHIVE HD_CHECK_LOOSE=DIR (else
    /// nothing; `cargo test --release --example hd_probe --features
    /// osmesa -p switch-step packs_match`).
    #[test]
    fn packs_match_loose() {
        let (Ok(pack), Ok(loose)) = (std::env::var("HD_CHECK_PACK"), std::env::var("HD_CHECK_LOOSE")) else {
            return;
        };
        let t = std::time::Instant::now();
        let mut index = HashMap::new();
        let (pack, how) = Pack::open(Path::new(&pack), 0, &mut index).unwrap();
        println!("{} in the pack ({how}) in {:.2} s", index.len(), t.elapsed().as_secs_f64());
        let mut by_name = HashMap::new();
        let mut dirs = vec![PathBuf::from(&loose)];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let path = e.path();
                if e.file_type().unwrap().is_dir() {
                    dirs.push(path);
                } else if let Some(n) = path.file_stem().and_then(|s| s.to_str()).and_then(parse) {
                    by_name.insert(n, path);
                }
            }
        }
        let read_loose = |path: &PathBuf, max_w, max_h, min_w, min_h| {
            let mut file = std::fs::File::open(path).unwrap();
            let len = file.metadata().unwrap().len() as usize;
            dds(&mut FileAt { file: &mut file, base: 0, len }, max_w, max_h, min_w, min_h).unwrap()
        };
        assert_eq!(index.len(), by_name.len());
        let mut packs = [pack];
        let (t, mut bytes, mut half) = (std::time::Instant::now(), 0usize, 0usize);
        for (name, entry) in &index {
            let a = entry.read(&mut packs, 0, 0, 0, 0).unwrap();
            let b = read_loose(&by_name[name], 0, 0, 0, 0);
            assert_eq!(a.0, b.0, "{name:x?} levels");
            assert!(a.1 == b.1, "{name:x?} bytes");
            bytes += a.1.len();
            // And the 2x read, as the game asks.
            let (w, h) = (1u32 << ((name.2 >> 6) & 15), 1u32 << ((name.2 >> 10) & 15));
            let a = entry.read(&mut packs, 2 * w, 2 * h, w, h).unwrap();
            let b = read_loose(&by_name[name], 2 * w, 2 * h, w, h);
            assert!(a == b, "{name:x?} at 2x");
            half += a.1.len();
        }
        println!(
            "{} match: {} MB whole and {} MB at 2x, read twice in {:.1} s",
            index.len(),
            bytes >> 20,
            half >> 20,
            t.elapsed().as_secs_f64()
        );
    }

    #[test]
    fn names_parse_without_the_old_tcc_bit() {
        assert_eq!(parse("ab5861c02032f3c2-21e30e5c9beb1632-00005dd3"), Some((0xab5861c02032f3c2, 0x21e30e5c9beb1632, 0x1dd3)));
        assert_eq!(parse("99c56c74d3602-30817211abb913ee-00005dd3").map(|n| n.0), Some(0x99c56c74d3602));
        assert_eq!(parse("12-r64x64-00005dd3"), None);
    }

    #[test]
    fn column4_is_pcsx2s() {
        // Spot checks against GSTables.cpp's columnTable4.
        assert_eq!(COLUMN4[0][8..16], [2, 10, 34, 42, 66, 74, 98, 106]);
        assert_eq!(COLUMN4[3][24..32], [87, 95, 119, 127, 23, 31, 55, 63]);
        assert_eq!(COLUMN4[15][31], 511);
    }

    #[test]
    fn alpha_doubles() {
        let mut b = [128, 0, 1, 2, 3, 4, 5, 6, 9, 9, 9, 9, 9, 9, 9, 9];
        fix_alpha(&mut b, false);
        assert_eq!(b[..2], [255, 0]);
        let mut b = [129, 128, 1, 2, 3, 4, 5, 6, 9, 9, 9, 9, 9, 9, 9, 9];
        fix_alpha(&mut b, false);
        assert_eq!(b[..8], [255, 255, 0, 0, 0, 0, 0, 0]);
    }
}
