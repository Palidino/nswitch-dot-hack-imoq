//! Cross saves: a memory card folder kept in a secret GitHub gist, so a
//! game saved on one console (the Vita, the Switch, Android, the desktop)
//! goes on on another.
//!
//! The player links a GitHub account once with the device flow
//! ([`github::device_code`], [`github::poll`]): the console shows a short
//! code, the player types it at `github.com/login/device` on a phone or PC.
//! The token (scope `gist` only) and the gist's id are kept in the port's
//! cloud folder ([`Cloud`]). The gist is found by its marker file
//! ([`MARKER`]) or made, secret, the first time.
//!
//! Each volume's save folder (`BASLUS-20267DOTHACK` for Infection, the
//! other volumes' beside it) is one gist file, `<folder>.card`
//! ([`bundle`]: the whole folder packed, gzipped, base64), and the marker
//! file lists each one's hash, the device that saved it and when
//! ([`Meta`]). Every upload is a gist revision: older saves stay in the
//! gist's history on the web.
//!
//! Which way a volume goes is decided by hashes, never clocks (consoles'
//! clocks drift): the console keeps the hash of what it last synced
//! ([`Cloud::check`]). Only the console's copy changed since: upload. Only
//! the gist's: download (the console's copy is backed up first). Both:
//! the player chooses ([`Step::Conflict`]).

pub mod bundle;
pub mod github;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub use bundle::Bundle;
pub use github::{Api, Error, Gists, Link};

/// The gist's marker and index: [`Meta`] as JSON.
pub const MARKER: &str = "piney-cross-save.json";

/// The gist's description.
pub const DESCRIPTION: &str = ".hack//IMOQ cross saves (piney_apples ports): each .card file is a memory card save \
                               folder, packed, gzipped and in base64; older saves are in this gist's revisions.";

/// Backups of a volume's folder kept before downloads replace it.
const BACKUPS_KEPT: usize = 5;

/// The marker file: what each `.card` file holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub format: u32,
    #[serde(default)]
    pub volumes: BTreeMap<String, Saved>,
}

/// One `.card` file's version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// [`Bundle::hash`] of the folder.
    pub hash: String,
    /// The device that uploaded it, `PS Vita`.
    pub device: String,
    /// When, in Unix seconds by that device's clock (shown, never compared).
    pub saved: u64,
}

impl Saved {
    /// `PS Vita, 2026-12-20 14:32 UTC`.
    pub fn describe(&self) -> String {
        format!("{}, {}", self.device, utc(self.saved))
    }
}

/// The gist's file for volume folder `dir`.
pub fn card_file(dir: &str) -> String {
    format!("{dir}.card")
}

/// The game a save folder is for, by its name (the US discs'; any other
/// shows as the folder's name).
pub fn title(dir: &str) -> &str {
    match dir {
        "BASLUS-20267DOTHACK" => ".hack//Infection",
        "BASLUS-20562DOTHACK" => ".hack//Mutation",
        "BASLUS-20563DOTHACK" => ".hack//Outbreak",
        "BASLUS-20564DOTHACK" => ".hack//Quarantine",
        _ => dir,
    }
}

/// Which way a volume goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The same here and in the gist.
    Same,
    /// Only this console's copy changed (or the gist has none): upload.
    Upload,
    /// Only the gist's changed (or this console has none): download.
    Download,
    /// Both changed since the last sync (or this console never synced and
    /// they differ): the player chooses.
    Conflict,
}

/// One volume's state.
#[derive(Clone, Debug)]
pub struct Volume {
    /// The folder's name, `BASLUS-20267DOTHACK`.
    pub dir: String,
    /// This console's copy and its hash, if it has the folder.
    pub local: Option<(Bundle, String)>,
    /// The gist's version, if it has the volume.
    pub remote: Option<Saved>,
    /// The gist's copy itself, for a conflict (to show what is in it).
    pub remote_copy: Option<Bundle>,
    pub step: Step,
}

impl Volume {
    /// When this console's copy was last written, by its files' times
    /// (Unix seconds; shown, never compared).
    pub fn local_saved(&self, card: &Path) -> Option<u64> {
        let dir = card.join(&self.dir);
        fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter_map(|e| e.metadata().ok()?.modified().ok())
            .filter_map(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .max()
    }
}

/// One used save slot, as the game's index lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    /// 1-12, as the game numbers them.
    pub number: usize,
    pub name: String,
    pub level: u8,
    /// Play time, in seconds.
    pub played: u32,
}

/// The used slots of a volume's copy, from its index (`<folder>/<folder>`:
/// twelve 28-byte `ccSaveDataInfo` records). Empty when there is none.
pub fn slots(copy: &Bundle, dir: &str) -> Vec<Slot> {
    let Some((_, index)) = copy.files.iter().find(|(n, _)| n == dir) else { return Vec::new() };
    index
        .chunks_exact(28)
        .take(12)
        .enumerate()
        .filter(|(_, r)| r[0] == 1)
        .map(|(i, r)| {
            let name = &r[4..0x16];
            let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())];
            Slot {
                number: i + 1,
                name: String::from_utf8_lossy(name).into_owned(),
                level: r[1],
                played: u32::from_le_bytes([r[0x18], r[0x19], r[0x1a], r[0x1b]]) / 60,
            }
        })
        .collect()
}

/// The slot played longest (the furthest along), and the number of used
/// slots: `Kite, Lv 23, 12:34 played`.
pub fn furthest(copy: &Bundle, dir: &str) -> Option<(Slot, usize)> {
    let all = slots(copy, dir);
    let n = all.len();
    all.into_iter().max_by_key(|s| s.played).map(|s| (s, n))
}

/// A conflict as a short message (system dialogs take ~240 bytes): what
/// each copy holds, its furthest slot by play time, and which played
/// longer. `here` is this console as the player calls it (`this Vita`);
/// `offset`, its time zone in seconds, if known.
pub fn conflict_text(v: &Volume, card: &Path, here: &str, offset: Option<i64>) -> String {
    // Shorter as needed: without the other slots' count, then the times.
    [(true, true), (false, true), (false, false)]
        .into_iter()
        .map(|(more, when)| conflict_text_with(v, card, here, offset, more, when))
        .find(|t| t.len() <= CONFLICT_BYTES)
        .unwrap_or_else(|| conflict_text_with(v, card, here, offset, false, false))
}

/// The longest [`conflict_text`].
const CONFLICT_BYTES: usize = 230;

fn conflict_text_with(v: &Volume, card: &Path, here: &str, offset: Option<i64>, more: bool, when: bool) -> String {
    let line = |copy: Option<&Bundle>| match copy.and_then(|b| furthest(b, &v.dir)) {
        Some((s, n)) => {
            let more = if more && n > 1 { format!(" (+{} more)", n - 1) } else { String::new() };
            (format!("{} Lv {}, {} played{more}", s.name, s.level, hours(s.played)), Some(s.played))
        }
        None => ("no saves read".to_owned(), None),
    };
    let (theirs, t) = line(v.remote_copy.as_ref());
    let (ours, o) = line(v.local.as_ref().map(|l| &l.0));
    let gh_when = v.remote.as_ref().map_or(String::new(), |r| match when {
        true => format!(" ({}, {})", r.device, short_time(r.saved, offset)),
        false => format!(" ({})", r.device),
    });
    let our_when = match v.local_saved(card) {
        Some(s) if when => format!(" ({})", short_time(s, offset)),
        _ => String::new(),
    };
    let mut here_cap = here.to_owned();
    if let Some(c) = here_cap.get_mut(..1) {
        c.make_ascii_uppercase();
    }
    let hint = match (t, o) {
        (Some(t), Some(o)) if t > o => "GitHub's has more play time.".to_owned(),
        (Some(t), Some(o)) if o > t => format!("{here_cap}'s has more play time."),
        _ => String::new(),
    };
    format!("{} changed on {here} and on GitHub since the last sync.\n\nGitHub{gh_when}:\n{theirs}\n{here_cap}{our_when}:\n{ours}\n\n{hint}", title(&v.dir))
        .trim_end()
        .to_owned()
}

/// `12:34` (hours and minutes) for a play time in seconds.
pub fn hours(secs: u32) -> String {
    format!("{}:{:02}", secs / 3600, secs / 60 % 60)
}

/// `Dec 22 18:05` for Unix seconds moved by `offset` seconds (the
/// console's time zone), `Dec 22 18:05 UTC` when the offset is unknown.
pub fn short_time(secs: u64, offset: Option<i64>) -> String {
    let t = secs.saturating_add_signed(offset.unwrap_or(0));
    let full = utc(t);
    // `2026-12-22 18:05 UTC`
    let month: usize = full[5..7].parse().unwrap_or(1);
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let day = full[8..10].trim_start_matches('0');
    let s = format!("{} {day} {}", MONTHS[month.clamp(1, 12) - 1], &full[11..16]);
    if offset.is_some() { s } else { format!("{s} UTC") }
}

/// What [`Cloud::check`] found.
#[derive(Clone, Debug)]
pub struct Check {
    pub gist: String,
    pub meta: Meta,
    pub volumes: Vec<Volume>,
}

impl Check {
    /// The volumes the player must choose for.
    pub fn conflicts(&self) -> impl Iterator<Item = &Volume> {
        self.volumes.iter().filter(|v| v.step == Step::Conflict)
    }
}

/// A conflict's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Upload this console's copy (the gist's stays in its history).
    KeepHere,
    /// Download the gist's (this console's is backed up first).
    TakeGist,
    /// Leave both as they are for now.
    Skip,
}

/// What [`Cloud::apply`] did, by folder.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub uploaded: Vec<String>,
    pub downloaded: Vec<String>,
}

impl Report {
    /// `Uploaded .hack//Infection.` and the like; empty when nothing moved.
    pub fn said(&self) -> String {
        let names = |v: &[String]| v.iter().map(|d| title(d)).collect::<Vec<_>>().join(", ");
        let mut s = Vec::new();
        if !self.uploaded.is_empty() {
            s.push(format!("Uploaded {}.", names(&self.uploaded)));
        }
        if !self.downloaded.is_empty() {
            s.push(format!("Downloaded {}.", names(&self.downloaded)));
        }
        s.join(" ")
    }
}

/// The cross saves of one console: its card folder and the folder the
/// sync keeps its own files in (`link.json`: the token and gist;
/// `synced.json`: each volume's hash at the last sync; `backups/`).
pub struct Cloud {
    dir: PathBuf,
    card: PathBuf,
    device: String,
}

impl Cloud {
    /// `dir`: the sync's own folder; `card`: the memory card folder (whose
    /// subfolders are the volumes' save folders); `device`: this console's
    /// name as other consoles show it (`PS Vita`).
    pub fn new(dir: impl Into<PathBuf>, card: impl Into<PathBuf>, device: impl Into<String>) -> Cloud {
        Cloud { dir: dir.into(), card: card.into(), device: device.into() }
    }

    /// The saved link, if this console is linked.
    pub fn link(&self) -> Option<Link> {
        let l: Link = serde_json::from_slice(&fs::read(self.dir.join("link.json")).ok()?).ok()?;
        (!l.token.is_empty()).then_some(l)
    }

    fn save_link(&self, l: &Link) -> std::io::Result<()> {
        write_atomic(&self.dir.join("link.json"), &serde_json::to_vec_pretty(l).expect("a link serializes"))
    }

    /// Links this console with `token` (from [`github::poll`]): the
    /// account's gist is found or made. Its sync state starts empty, so the
    /// first [`Cloud::check`] asks about any volume that differs.
    pub fn finish_link(&self, gists: &dyn Gists, token: &str) -> Result<Link, Error> {
        let login = gists.login()?;
        let mut link = Link { token: token.to_owned(), login, gist: None };
        link.gist = Some(self.gist(gists, &mut link)?);
        let _ = fs::remove_file(self.dir.join("synced.json"));
        Ok(link)
    }

    /// Links again with a new `token` after GitHub stopped taking the old
    /// one (expired or revoked): the same account keeps its gist and the
    /// sync state, so only what really changed on both sides asks. Another
    /// account starts afresh, as [`Cloud::finish_link`].
    pub fn relink(&self, gists: &dyn Gists, token: &str) -> Result<Link, Error> {
        let old = fs::read(self.dir.join("link.json")).ok().and_then(|b| serde_json::from_slice::<Link>(&b).ok());
        let login = gists.login()?;
        let Some(old) = old.filter(|o| o.login == login) else { return self.finish_link(gists, token) };
        let mut link = Link { token: token.to_owned(), login, gist: old.gist };
        // The gist kept, if it is still there; else found by its marker.
        if let Some(id) = &link.gist
            && matches!(gists.files(id), Err(Error::NotFound))
        {
            link.gist = None;
        }
        link.gist = Some(self.gist(gists, &mut link)?);
        self.save_link(&link).map_err(|e| Error::Other(format!("saving the link: {e}")))?;
        Ok(link)
    }

    /// Forgets the link (the token is removed from this console; GitHub's
    /// own page revokes it).
    pub fn unlink(&self) {
        let _ = fs::remove_file(self.dir.join("link.json"));
        let _ = fs::remove_file(self.dir.join("synced.json"));
    }

    /// Whether the player said not to be asked to link again.
    pub fn prompt_off(&self) -> bool {
        self.dir.join("no-prompt").exists()
    }

    pub fn set_prompt_off(&self, off: bool) {
        let p = self.dir.join("no-prompt");
        if off {
            let _ = fs::create_dir_all(&self.dir);
            let _ = fs::write(p, b"");
        } else {
            let _ = fs::remove_file(p);
        }
    }

    fn synced(&self) -> BTreeMap<String, String> {
        fs::read(self.dir.join("synced.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn set_synced(&self, dir: &str, hash: &str) -> std::io::Result<()> {
        let mut s = self.synced();
        s.insert(dir.to_owned(), hash.to_owned());
        write_atomic(&self.dir.join("synced.json"), &serde_json::to_vec_pretty(&s).expect("a map serializes"))
    }

    /// The link's gist: kept, found by its marker, or made (secret).
    fn gist(&self, gists: &dyn Gists, link: &mut Link) -> Result<String, Error> {
        if let Some(g) = &link.gist {
            return Ok(g.clone());
        }
        let id = match gists.find(MARKER)? {
            Some(id) => id,
            None => {
                let meta = Meta { format: 1, volumes: BTreeMap::new() };
                let files = BTreeMap::from([(MARKER.to_owned(), serde_json::to_string_pretty(&meta).expect("meta"))]);
                gists.create(DESCRIPTION, &files)?
            }
        };
        link.gist = Some(id.clone());
        self.save_link(link).map_err(|e| Error::Other(format!("saving the link: {e}")))?;
        Ok(id)
    }

    /// Compares this console's volumes with the gist's.
    pub fn check(&self, gists: &dyn Gists) -> Result<Check, Error> {
        let mut link = self.link().ok_or_else(|| Error::Other("not linked".into()))?;
        let id = self.gist(gists, &mut link)?;
        let files = match gists.files(&id) {
            Ok(files) => files,
            // Deleted on the web: find or make another.
            Err(Error::NotFound) => {
                link.gist = None;
                let id = self.gist(gists, &mut link)?;
                return self.check_in(gists, id);
            }
            Err(e) => return Err(e),
        };
        Ok(self.compare_files(id, &files))
    }

    fn check_in(&self, gists: &dyn Gists, id: String) -> Result<Check, Error> {
        Ok(self.compare_files(id.clone(), &gists.files(&id)?))
    }

    /// [`Cloud::compare`], with each conflict's gist copy kept.
    fn compare_files(&self, gist: String, files: &github::Files) -> Check {
        let mut check = self.compare(gist, read_meta(files));
        for v in check.volumes.iter_mut().filter(|v| v.step == Step::Conflict) {
            v.remote_copy = files.get(&card_file(&v.dir)).and_then(|t| Bundle::decode(t).ok());
        }
        check
    }

    fn compare(&self, gist: String, meta: Meta) -> Check {
        let synced = self.synced();
        let mut local: BTreeMap<String, (Bundle, String)> = BTreeMap::new();
        for (name, path) in bundle::volume_dirs(&self.card) {
            if let Ok(b) = Bundle::read(&path)
                && !b.save().files.is_empty()
            {
                let h = b.hash();
                local.insert(name, (b, h));
            }
        }
        let mut names: Vec<String> = local.keys().cloned().collect();
        names.extend(meta.volumes.keys().filter(|k| bundle::safe_name(k)).cloned());
        names.sort();
        names.dedup();
        let volumes = names
            .into_iter()
            .map(|dir| {
                let l = local.remove(&dir);
                let r = meta.volumes.get(&dir).cloned();
                let step = step(l.as_ref().map(|l| l.1.as_str()), r.as_ref().map(|r| r.hash.as_str()), synced.get(&dir).map(String::as_str));
                Volume { dir, local: l, remote: r, remote_copy: None, step }
            })
            .collect();
        Check { gist, meta, volumes }
    }

    /// Carries out `check`: uploads and downloads, and each conflict as
    /// `choose` answers it. Volumes already the same are noted as synced.
    pub fn apply(&self, gists: &dyn Gists, check: &Check, choose: &mut dyn FnMut(&Volume) -> Choice) -> Result<Report, Error> {
        let mut report = Report::default();
        let mut up = Vec::new();
        for v in &check.volumes {
            let step = match v.step {
                Step::Conflict => match choose(v) {
                    Choice::KeepHere => Step::Upload,
                    Choice::TakeGist => Step::Download,
                    Choice::Skip => continue,
                },
                s => s,
            };
            match step {
                Step::Same => {
                    if let Some((_, h)) = &v.local {
                        let _ = self.set_synced(&v.dir, h);
                    }
                }
                Step::Upload => up.push(v),
                Step::Download => {
                    self.download(gists, &check.gist, v)?;
                    report.downloaded.push(v.dir.clone());
                }
                Step::Conflict => {}
            }
        }
        if !up.is_empty() {
            self.upload(gists, &check.gist, &check.meta, &up)?;
            report.uploaded = up.iter().map(|v| v.dir.clone()).collect();
        }
        Ok(report)
    }

    /// Uploads the volumes changed only here since the last sync: what a
    /// console does after the game saves. Downloads and conflicts wait for
    /// the next [`Cloud::check`] at boot.
    pub fn push(&self, gists: &dyn Gists) -> Result<Report, Error> {
        let check = self.check(gists)?;
        self.apply(gists, &check, &mut |_| Choice::Skip).map(|mut r| {
            r.downloaded.clear();
            r
        })
    }

    fn upload(&self, gists: &dyn Gists, gist: &str, meta: &Meta, vols: &[&Volume]) -> Result<(), Error> {
        let mut meta = meta.clone();
        meta.format = 1;
        let mut files = BTreeMap::new();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        for v in vols {
            let Some((b, h)) = &v.local else { continue };
            files.insert(card_file(&v.dir), b.encode());
            meta.volumes.insert(v.dir.clone(), Saved { hash: h.clone(), device: self.device.clone(), saved: now });
        }
        files.insert(MARKER.to_owned(), serde_json::to_string_pretty(&meta).expect("meta"));
        gists.update(gist, &files)?;
        for v in vols {
            if let Some((_, h)) = &v.local {
                let _ = self.set_synced(&v.dir, h);
            }
        }
        Ok(())
    }

    fn download(&self, gists: &dyn Gists, gist: &str, v: &Volume) -> Result<(), Error> {
        let remote = v.remote.as_ref().ok_or_else(|| Error::Other(format!("{}: nothing in the gist", v.dir)))?;
        let files = gists.files(gist)?;
        let text = files.get(&card_file(&v.dir)).ok_or_else(|| Error::Other(format!("{}: the gist lost its file", v.dir)))?;
        let mut b = Bundle::decode(text).map_err(|e| Error::Other(format!("{}: {e}", v.dir)))?;
        if b.hash() != remote.hash {
            return Err(Error::Other(format!("{}: the gist's file does not match its hash", v.dir)));
        }
        let path = self.card.join(&v.dir);
        if let Some((local, _)) = &v.local {
            self.back_up(&v.dir, local).map_err(|e| Error::Other(format!("backing up {}: {e}", v.dir)))?;
            // A copy without the shortcuts keeps this console's.
            b.keep_riding_from(local);
        }
        fs::create_dir_all(&self.card).map_err(|e| Error::Other(e.to_string()))?;
        b.write(&path).map_err(|e| Error::Other(format!("writing {}: {e}", path.display())))?;
        let _ = self.set_synced(&v.dir, &remote.hash);
        Ok(())
    }

    /// `backups/<folder>-<unix seconds>/`, the oldest past [`BACKUPS_KEPT`]
    /// removed.
    fn back_up(&self, dir: &str, b: &Bundle) -> std::io::Result<()> {
        let root = self.dir.join("backups");
        fs::create_dir_all(&root)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut to = root.join(format!("{dir}-{now}"));
        let mut n = 1;
        while to.exists() {
            to = root.join(format!("{dir}-{now}-{n}"));
            n += 1;
        }
        b.write(&to)?;
        let mut old: Vec<PathBuf> = fs::read_dir(&root)?
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with(&format!("{dir}-"))))
            .map(|e| e.path())
            .collect();
        old.sort_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
        while old.len() > BACKUPS_KEPT {
            let _ = fs::remove_dir_all(old.remove(0));
        }
        Ok(())
    }
}

/// [`Step`] from this console's hash, the gist's and the one last synced.
fn step(local: Option<&str>, remote: Option<&str>, synced: Option<&str>) -> Step {
    match (local, remote) {
        (None, None) => Step::Same,
        (Some(_), None) => Step::Upload,
        (None, Some(_)) => Step::Download,
        (Some(l), Some(r)) if l == r => Step::Same,
        (Some(_), Some(r)) if synced == Some(r) => Step::Upload,
        (Some(l), Some(_)) if synced == Some(l) => Step::Download,
        _ => Step::Conflict,
    }
}

fn read_meta(files: &github::Files) -> Meta {
    files.get(MARKER).and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default()
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    fs::rename(tmp, path)
}

/// `2026-12-20 14:32 UTC` from Unix seconds.
pub fn utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

/// Fetches `https://api.github.com/zen` (a check that HTTPS works here).
pub fn probe() -> Result<String, String> {
    let r = ureq::get("https://api.github.com/zen").set("User-Agent", "piney-cloud").call().map_err(|e| e.to_string())?;
    r.into_string().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::github::Files;

    /// A gist held in memory.
    #[derive(Default)]
    struct Fake {
        gists: RefCell<BTreeMap<String, Files>>,
    }

    impl Gists for Fake {
        fn login(&self) -> Result<String, Error> {
            Ok("someone".into())
        }
        fn find(&self, marker: &str) -> Result<Option<String>, Error> {
            Ok(self.gists.borrow().iter().find(|(_, f)| f.contains_key(marker)).map(|(id, _)| id.clone()))
        }
        fn create(&self, _: &str, files: &Files) -> Result<String, Error> {
            let id = format!("g{}", self.gists.borrow().len());
            self.gists.borrow_mut().insert(id.clone(), files.clone());
            Ok(id)
        }
        fn files(&self, id: &str) -> Result<Files, Error> {
            self.gists.borrow().get(id).cloned().ok_or(Error::NotFound)
        }
        fn update(&self, id: &str, files: &Files) -> Result<(), Error> {
            let mut g = self.gists.borrow_mut();
            let g = g.get_mut(id).ok_or(Error::NotFound)?;
            g.extend(files.clone());
            Ok(())
        }
    }

    struct Console {
        root: PathBuf,
        cloud: Cloud,
    }

    impl Console {
        fn new(name: &str) -> Console {
            let root = std::env::temp_dir().join(format!("piney-cloud-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let cloud = Cloud::new(root.join("cloud"), root.join("card"), name);
            Console { root, cloud }
        }
        fn save(&self, slot: &[u8]) {
            let d = self.root.join("card/BASLUS-20267DOTHACK");
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("dhdata01"), slot).unwrap();
        }
        fn slot(&self) -> Option<Vec<u8>> {
            fs::read(self.root.join("card/BASLUS-20267DOTHACK/dhdata01")).ok()
        }
        fn sync(&self, gh: &Fake, choice: Choice) -> (Vec<Step>, Report) {
            let c = self.cloud.check(gh).unwrap();
            let steps = c.volumes.iter().map(|v| v.step).collect();
            (steps, self.cloud.apply(gh, &c, &mut |_| choice).unwrap())
        }
    }

    impl Drop for Console {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn saves_cross_between_consoles() {
        let gh = Fake::default();
        let vita = Console::new("vita");
        let switch = Console::new("switch");
        vita.save(b"level 10");
        vita.cloud.finish_link(&gh, "t").unwrap();
        switch.cloud.finish_link(&gh, "t").unwrap();
        assert_eq!(gh.gists.borrow().len(), 1, "the second console finds the first's gist");

        // The Vita's save goes up; the Switch, with none, takes it.
        assert_eq!(vita.sync(&gh, Choice::Skip).0, [Step::Upload]);
        assert_eq!(switch.sync(&gh, Choice::Skip).0, [Step::Download]);
        assert_eq!(switch.slot().unwrap(), b"level 10");

        // The Switch plays on; the Vita takes it back.
        switch.save(b"level 20");
        assert_eq!(switch.cloud.push(&gh).unwrap().uploaded, ["BASLUS-20267DOTHACK"]);
        assert_eq!(vita.sync(&gh, Choice::Skip).0, [Step::Download]);
        assert_eq!(vita.slot().unwrap(), b"level 20");
        assert_eq!(vita.sync(&gh, Choice::Skip).0, [Step::Same]);

        // Both play without syncing: a conflict, the player's choice. The
        // Vita's own copy was backed up when it downloaded.
        vita.save(b"vita 30");
        switch.save(b"switch 25");
        assert_eq!(switch.cloud.push(&gh).unwrap().uploaded.len(), 1);
        assert_eq!(vita.cloud.push(&gh).unwrap().uploaded.len(), 0, "a conflict waits for the boot check");
        assert_eq!(vita.sync(&gh, Choice::KeepHere).0, [Step::Conflict]);
        assert_eq!(switch.sync(&gh, Choice::Skip).0, [Step::Download]);
        assert_eq!(switch.slot().unwrap(), b"vita 30");
        assert!(vita.root.join("cloud/backups").read_dir().unwrap().count() >= 1);
    }

    /// The port's shortcuts file ride along with the save: changing them is
    /// nothing to sync, they go up with the next save and come down with
    /// it, and a copy without them leaves the console's own.
    #[test]
    fn shortcuts_ride_with_the_save() {
        let gh = Fake::default();
        let vita = Console::new("vita-keys");
        let switch = Console::new("switch-keys");
        let keys = |c: &Console| fs::read_to_string(c.root.join("card/BASLUS-20267DOTHACK/piney-settings.txt")).ok();
        let set_keys = |c: &Console, t: &str| fs::write(c.root.join("card/BASLUS-20267DOTHACK/piney-settings.txt"), t).unwrap();
        vita.save(b"level 10");
        vita.cloud.finish_link(&gh, "t").unwrap();
        switch.cloud.finish_link(&gh, "t").unwrap();
        assert_eq!(vita.sync(&gh, Choice::Skip).0, [Step::Upload]);
        assert_eq!(switch.sync(&gh, Choice::Skip).0, [Step::Download]);

        // Shortcuts set on the Vita: nothing to upload until it saves.
        set_keys(&vita, "up 10 3\n");
        assert!(vita.cloud.push(&gh).unwrap().uploaded.is_empty());
        assert_eq!(switch.sync(&gh, Choice::Skip).0, [Step::Same]);
        assert_eq!(keys(&switch), None);
        vita.save(b"level 11");
        assert_eq!(vita.cloud.push(&gh).unwrap().uploaded.len(), 1);
        assert_eq!(switch.sync(&gh, Choice::Skip).0, [Step::Download]);
        assert_eq!(keys(&switch).as_deref(), Some("up 10 3\n"));

        // Changed on the Switch and saved there: the Vita takes both.
        set_keys(&switch, "up 10 4\n");
        switch.save(b"level 12");
        assert_eq!(switch.cloud.push(&gh).unwrap().uploaded.len(), 1);
        assert_eq!(vita.sync(&gh, Choice::Skip).0, [Step::Download]);
        assert_eq!(vita.slot().unwrap(), b"level 12");
        assert_eq!(keys(&vita).as_deref(), Some("up 10 4\n"));

        // A save from a build without them keeps the Vita's.
        fs::remove_file(switch.root.join("card/BASLUS-20267DOTHACK/piney-settings.txt")).unwrap();
        switch.save(b"level 13");
        assert_eq!(switch.cloud.push(&gh).unwrap().uploaded.len(), 1);
        assert_eq!(vita.sync(&gh, Choice::Skip).0, [Step::Download]);
        assert_eq!(vita.slot().unwrap(), b"level 13");
        assert_eq!(keys(&vita).as_deref(), Some("up 10 4\n"));
        assert_eq!(vita.sync(&gh, Choice::Skip).0, [Step::Same]);
    }

    /// The game's index with Kite in slot 2 (level 23, 12:34:56 played).
    fn index(level: u8, secs: u32) -> Vec<u8> {
        let mut idx = vec![0u8; 28 * 12];
        let r = &mut idx[28..56];
        r[0] = 1;
        r[1] = level;
        r[4..8].copy_from_slice(b"Kite");
        r[0x18..0x1c].copy_from_slice(&(secs * 60).to_le_bytes());
        idx
    }

    #[test]
    fn a_relink_keeps_the_sync_state() {
        let gh = Fake::default();
        let vita = Console::new("vita5");
        vita.save(b"a");
        vita.cloud.finish_link(&gh, "old").unwrap();
        vita.sync(&gh, Choice::Skip);
        // The token stops working; the Vita saves meanwhile; relinked to the
        // same account, the save just goes up (no conflict).
        vita.save(b"b");
        let l = vita.cloud.relink(&gh, "new").unwrap();
        assert_eq!((l.token.as_str(), gh.gists.borrow().len()), ("new", 1));
        assert_eq!(vita.sync(&gh, Choice::Skip).0, [Step::Upload]);
    }

    #[test]
    fn a_conflict_shows_both_copies_slots() {
        let gh = Fake::default();
        let vita = Console::new("vita4");
        let switch = Console::new("switch4");
        let dir = "BASLUS-20267DOTHACK";
        let write_index = |c: &Console, level, secs| {
            fs::write(c.root.join("card").join(dir).join(dir), index(level, secs)).unwrap();
        };
        vita.save(b"a");
        vita.cloud.finish_link(&gh, "t").unwrap();
        vita.sync(&gh, Choice::Skip);
        switch.cloud.finish_link(&gh, "t").unwrap();
        switch.sync(&gh, Choice::Skip);
        write_index(&switch, 24, 45_296 + 3600);
        switch.cloud.push(&gh).unwrap();
        write_index(&vita, 23, 45_296);
        let c = vita.cloud.check(&gh).unwrap();
        let v = &c.volumes[0];
        assert_eq!(v.step, Step::Conflict);
        let here = furthest(&v.local.as_ref().unwrap().0, dir).unwrap();
        let there = furthest(v.remote_copy.as_ref().unwrap(), dir).unwrap();
        assert_eq!((here.0.number, here.0.name.as_str(), here.0.level, here.1), (2, "Kite", 23, 1));
        assert_eq!((hours(here.0.played), hours(there.0.played)), ("12:34".to_string(), "13:34".to_string()));
        assert!(v.local_saved(&vita.root.join("card")).is_some());
        let text = conflict_text(v, &vita.root.join("card"), "this Vita", Some(0));
        println!("{text}\n({} bytes)", text.len());
        assert!(text.contains("GitHub (switch4, ") && text.contains("Kite Lv 24, 13:34 played"));
        assert!(text.ends_with("GitHub's has more play time."));
        assert!(text.len() <= 230, "{} bytes", text.len());
        assert_eq!(short_time(1_766_426_700, None), "Dec 22 18:05 UTC");
        assert_eq!(short_time(1_766_426_700, Some(-5 * 3600)), "Dec 22 13:05");
    }

    #[test]
    fn a_new_console_with_its_own_save_asks() {
        let gh = Fake::default();
        let vita = Console::new("vita2");
        let android = Console::new("android2");
        vita.save(b"a");
        vita.cloud.finish_link(&gh, "t").unwrap();
        vita.sync(&gh, Choice::Skip);
        android.save(b"b");
        android.cloud.finish_link(&gh, "t").unwrap();
        assert_eq!(android.sync(&gh, Choice::TakeGist).0, [Step::Conflict]);
        assert_eq!(android.slot().unwrap(), b"a");
    }

    #[test]
    fn a_deleted_gist_is_made_again() {
        let gh = Fake::default();
        let vita = Console::new("vita3");
        vita.save(b"a");
        vita.cloud.finish_link(&gh, "t").unwrap();
        gh.gists.borrow_mut().clear();
        assert_eq!(vita.sync(&gh, Choice::Skip).0, [Step::Upload]);
        assert_eq!(gh.gists.borrow().len(), 1);
    }

    #[test]
    fn dates() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_797_549_367), "2026-12-17 23:16 UTC");
    }
}
