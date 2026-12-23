//! A volume's save folder as one compressed text: the gist's copy.
//!
//! The folder (`BASLUS-20267DOTHACK` and the like: the index, `icon.sys`,
//! the icons, the twelve `dhdataNN` slots and their sidecars) is packed
//! whole, so its index and slots always travel together: a half-synced
//! card cannot happen. Packed: `PINEYCARD1\n`, then per file, by name, the
//! name's length (u16 LE), the name, the data's length (u32 LE), the data.
//! Stored: that, deflated (gzip), in base64 (a gist holds text). Empty
//! slots and the icons shrink to little: Infection's ~700 KB folder is
//! tens of KB.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine;

const MAGIC: &[u8] = b"PINEYCARD1\n";

/// Files of a save folder that ride along with the save but are not the
/// save: the port's button shortcuts (`piney_fieldui::quick`). They travel
/// in the folder's copy, but leave its hash alone, so changing them is no
/// change to sync (they go up with the next save), and a copy without them
/// (from a build before them) leaves the console's own in place.
pub const RIDING: &[&str] = &["piney-settings.txt"];

/// Whether `name` is one of the [`RIDING`] files.
pub fn riding(name: &str) -> bool {
    RIDING.contains(&name)
}

/// A folder's files, by name (no subfolders: a volume's save folder has
/// none).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bundle {
    pub files: Vec<(String, Vec<u8>)>,
}

impl Bundle {
    /// The files directly in `dir`, by name. Names starting with `.` are
    /// left out (the sync's own temporary files).
    pub fn read(dir: &Path) -> std::io::Result<Bundle> {
        let mut files = Vec::new();
        for e in fs::read_dir(dir)? {
            let e = e?;
            if !e.file_type()?.is_file() {
                continue;
            }
            let Some(name) = e.file_name().to_str().map(str::to_owned) else { continue };
            if name.starts_with('.') {
                continue;
            }
            files.push((name, fs::read(e.path())?));
        }
        files.sort();
        Ok(Bundle { files })
    }

    /// The packed bytes ([module docs](self)).
    pub fn pack(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        for (name, data) in &self.files {
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        }
        out
    }

    /// [`Bundle::pack`]'s bytes back into files.
    pub fn unpack(b: &[u8]) -> Result<Bundle, String> {
        let mut rest = b.strip_prefix(MAGIC).ok_or("not a packed save folder")?;
        let mut take = |n: usize| -> Result<&[u8], String> {
            if rest.len() < n {
                return Err("packed save folder cut short".into());
            }
            let (a, b) = rest.split_at(n);
            rest = b;
            Ok(a)
        };
        let mut files = Vec::new();
        while let Ok(len) = take(2) {
            let len = u16::from_le_bytes([len[0], len[1]]) as usize;
            let name = String::from_utf8(take(len)?.to_vec()).map_err(|_| "a file name is not UTF-8")?;
            if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':']) {
                return Err(format!("unsafe file name {name:?}"));
            }
            let n = take(4)?;
            let n = u32::from_le_bytes([n[0], n[1], n[2], n[3]]) as usize;
            files.push((name, take(n)?.to_vec()));
        }
        Ok(Bundle { files })
    }

    /// The hash that tells versions apart: SHA-256 of the packed bytes, in
    /// hex, the [`RIDING`] files left out. Equal saves hash equal on every
    /// device.
    pub fn hash(&self) -> String {
        hex(ring::digest::digest(&ring::digest::SHA256, &self.save().pack()).as_ref())
    }

    /// The folder without its [`RIDING`] files: the save itself.
    pub fn save(&self) -> Bundle {
        Bundle { files: self.files.iter().filter(|(n, _)| !riding(n)).cloned().collect() }
    }

    /// The [`RIDING`] files `from` has and this lacks, added (sorted by
    /// name, as [`Bundle::read`] keeps them).
    pub fn keep_riding_from(&mut self, from: &Bundle) {
        for (n, d) in from.files.iter().filter(|(n, _)| riding(n)) {
            if !self.files.iter().any(|(m, _)| m == n) {
                self.files.push((n.clone(), d.clone()));
            }
        }
        self.files.sort();
    }

    /// The gist's text: packed, gzipped, base64.
    pub fn encode(&self) -> String {
        let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&self.pack()).expect("writing to memory");
        let gz = z.finish().expect("writing to memory");
        base64::engine::general_purpose::STANDARD.encode(gz)
    }

    /// [`Bundle::encode`]'s text back into files.
    pub fn decode(text: &str) -> Result<Bundle, String> {
        let text: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let gz = base64::engine::general_purpose::STANDARD.decode(text).map_err(|e| format!("base64: {e}"))?;
        let mut packed = Vec::new();
        flate2::read::GzDecoder::new(&gz[..]).read_to_end(&mut packed).map_err(|e| format!("gzip: {e}"))?;
        Bundle::unpack(&packed)
    }

    /// Puts the folder at `dir` in place of what is there: written beside
    /// it first (`.dir.new`), then swapped in, so a failure part way leaves
    /// the old folder whole. Files of the old folder not in the bundle go.
    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        let parent = dir.parent().unwrap_or(Path::new("."));
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("card");
        let new = parent.join(format!(".{name}.new"));
        let old = parent.join(format!(".{name}.old"));
        let _ = fs::remove_dir_all(&new);
        fs::create_dir_all(&new)?;
        for (f, data) in &self.files {
            fs::write(new.join(f), data)?;
        }
        let _ = fs::remove_dir_all(&old);
        if dir.exists() {
            fs::rename(dir, &old)?;
        }
        if let Err(e) = fs::rename(&new, dir) {
            // Put the old one back.
            let _ = fs::rename(&old, dir);
            return Err(e);
        }
        let _ = fs::remove_dir_all(&old);
        Ok(())
    }
}

/// Lower-case hex.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The save folders in a card folder: its subfolders, by name (each one a
/// volume's, `BASLUS-20267DOTHACK` ...). Hidden ones (`.`) are left out.
pub fn volume_dirs(card: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = fs::read_dir(card) else { return Vec::new() };
    let mut v: Vec<(String, PathBuf)> = rd
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| Some((e.file_name().to_str()?.to_owned(), e.path())))
        .filter(|(n, _)| !n.starts_with('.') && safe_name(n))
        .collect();
    v.sort();
    v
}

/// A name that can stand for a folder on every system and in a gist's file
/// name.
pub fn safe_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_and_encodes_round_trip() {
        let b = Bundle {
            files: vec![("BASLUS-20267DOTHACK".into(), vec![1, 2, 3]), ("dhdata01".into(), vec![0; 34_096])],
        };
        assert_eq!(Bundle::unpack(&b.pack()).unwrap(), b);
        let text = b.encode();
        assert!(text.len() < 1_000, "zeros compress: {}", text.len());
        assert_eq!(Bundle::decode(&text).unwrap(), b);
        assert_eq!(Bundle::decode(&text).unwrap().hash(), b.hash());
    }

    #[test]
    fn the_shortcuts_leave_the_hash_alone() {
        let save = Bundle { files: vec![("dhdata01".into(), vec![1, 2, 3])] };
        let mut with = save.clone();
        with.files.push(("piney-settings.txt".into(), b"up 10 3\n".to_vec()));
        assert_eq!(with.hash(), save.hash());
        let mut came = save.clone();
        came.keep_riding_from(&with);
        assert_eq!(came, with);
    }

    #[test]
    fn refuses_unsafe_names() {
        let b = Bundle { files: vec![("../x".into(), vec![1])] };
        assert!(Bundle::unpack(&b.pack()).is_err());
    }

    #[test]
    fn writes_in_place_of_the_old_folder() {
        let root = std::env::temp_dir().join(format!("piney-cloud-bundle-{}", std::process::id()));
        let dir = root.join("BASLUS-20267DOTHACK");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("gone"), b"old").unwrap();
        fs::write(dir.join("dhdata01"), b"old").unwrap();
        let b = Bundle { files: vec![("dhdata01".into(), b"new".to_vec())] };
        b.write(&dir).unwrap();
        assert_eq!(Bundle::read(&dir).unwrap(), b);
        assert_eq!(volume_dirs(&root).len(), 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
