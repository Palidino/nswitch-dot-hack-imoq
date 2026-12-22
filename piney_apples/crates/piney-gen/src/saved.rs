//! Saved locations: where the generator found Infection's globals and
//! functions in a later volume's programs, kept per disc so a console need
//! not search for them again (the searches took minutes on the Vita).
//!
//! Only numbers are kept: the carried symbols' sections, addresses, sizes
//! and kinds, each name as the index of an Infection symbol of that name
//! (the player's own Infection disc gives the text); the carry's rows; and
//! the address each table entry was read at. Nothing of the game's bytes
//! is in them: the port data is still read from the player's discs.
//!
//! A file holds a key, a hash of both volumes' executables: with other
//! discs the generator searches as before. `record` writes a file from a
//! full run (the `save_locations` example of piney-build).

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use crate::volume::Vol;

/// The saved files, by volume (`saved/<module>.txt`).
fn file(v: Vol) -> &'static str {
    match v {
        Vol::Inf => include_str!("../saved/inf.txt"),
        Vol::Mut => include_str!("../saved/mut_.txt"),
        Vol::Out => include_str!("../saved/out.txt"),
        Vol::Qua => include_str!("../saved/qua.txt"),
    }
}

/// A carried symbol: its line of the carried names with the name left out.
#[derive(Clone, Debug, PartialEq)]
struct Sym {
    head: String,
    name: Name,
    how: String,
}

/// A carried name: Infection's symbol `i`'s, or the text itself (a name
/// Infection's table lacks: `_exit`).
#[derive(Clone, Debug, PartialEq)]
enum Name {
    Inf(usize),
    Text(String),
}

#[derive(Default, Clone, Debug)]
struct Locations {
    /// The carried names' comment lines, as made.
    header: Vec<String>,
    syms: Vec<Sym>,
    carry: Vec<(u32, u32, u32, u32)>,
    /// (group, entry) -> the address read.
    picks: BTreeMap<(String, usize), u32>,
    /// The statics' tables' scenes: for each table, the archive members
    /// (by index) holding all its objects.
    scenes: Option<Vec<Vec<u32>>>,
}

struct State {
    /// Recording: what the run made, by volume; nothing saved is used.
    recording: bool,
    made: [Locations; 4],
    /// The saved files read and checked against the discs, by volume.
    loaded: [Option<Option<std::sync::Arc<Locations>>>; 4],
}

static STATE: Mutex<State> =
    Mutex::new(State { recording: false, made: [const { Locations::empty() }; 4], loaded: [None, None, None, None] });

impl Locations {
    const fn empty() -> Self {
        Locations { header: Vec::new(), syms: Vec::new(), carry: Vec::new(), picks: BTreeMap::new(), scenes: None }
    }
}

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// From here on what the generator finds is noted ([`record`]) and no
/// saved location is used.
pub fn start_recording() {
    let mut s = state();
    s.recording = true;
    s.made = Default::default();
}

/// FNV-1a over the bytes: the same on every host.
fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The discs' key: Infection's executable and the volume's hashed, and
/// the volume's archive's size.
fn key(v: Vol) -> Result<u64, String> {
    let mut h = 0xcbf2_9ce4_8422_2325;
    let vols: &[Vol] = if v == Vol::Inf { &[Vol::Inf] } else { &[Vol::Inf, v] };
    for &vol in vols {
        h = fnv(h, &crate::source::read(vol, vol.exe())?);
    }
    let d = crate::source::disc(v).ok_or_else(|| format!("{}: no disc named", v.tag()))?;
    let mut iso = piney_data::iso::Iso::open(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    let (_, len) = iso.span("DATA/DATA.BIN").map_err(|e| format!("{}: DATA/DATA.BIN: {e}", d.display()))?;
    Ok(fnv(h, &len.to_le_bytes()))
}

/// Infection's symbol names in the order of its table's text.
fn inf_names() -> Result<Vec<String>, String> {
    let text = crate::source::symbols_text(Vol::Inf)?;
    Ok(text.lines().filter(|l| !l.starts_with('#')).map(|l| l.split('\t').nth(4).unwrap_or("").to_string()).collect())
}

/// The volume's saved locations when they are for these discs.
fn saved(v: Vol) -> Option<std::sync::Arc<Locations>> {
    crate::source::disc(v)?;
    {
        let s = state();
        if s.recording {
            return None;
        }
        if let Some(l) = &s.loaded[v.index()] {
            return l.clone();
        }
    }
    let l = parse(file(v)).and_then(|(k, l)| match key(v) {
        Ok(have) if have == k => Some(std::sync::Arc::new(l)),
        _ => None,
    });
    state().loaded[v.index()] = Some(l.clone());
    l
}

/// The carried names' text, when saved.
pub fn syms_text(v: Vol) -> Result<Option<String>, String> {
    let Some(l) = saved(v) else { return Ok(None) };
    let names = inf_names()?;
    let mut text = String::new();
    for h in &l.header {
        text.push_str(h);
        text.push('\n');
    }
    for s in &l.syms {
        let name = match &s.name {
            Name::Inf(i) => names.get(*i).ok_or_else(|| format!("{}: saved name {i} past Infection's", v.tag()))?.as_str(),
            Name::Text(t) => t.as_str(),
        };
        text.push_str(&format!("{}\t{name}\t{}\n", s.head, s.how));
    }
    Ok(Some(text))
}

/// Note the carried names made (recording).
pub fn note_syms(v: Vol, text: &str) -> Result<(), String> {
    if !state().recording {
        return Ok(());
    }
    let names = inf_names()?;
    let mut first: HashMap<&str, usize> = HashMap::new();
    for (i, n) in names.iter().enumerate() {
        first.entry(n.as_str()).or_insert(i);
    }
    let mut l = Locations::default();
    for line in text.lines() {
        if line.starts_with('#') {
            l.header.push(line.to_string());
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        let [sec, va, size, kind, name, how] = parts[..] else {
            return Err(format!("{}: a carried name's line: {line}", v.tag()));
        };
        let name = first.get(name).map_or_else(|| Name::Text(name.to_string()), |&i| Name::Inf(i));
        l.syms.push(Sym { head: format!("{sec}\t{va}\t{size}\t{kind}"), name, how: how.to_string() });
    }
    let mut s = state();
    let m = &mut s.made[v.index()];
    (m.header, m.syms) = (l.header, l.syms);
    Ok(())
}

/// The carry's rows, when saved.
pub fn carry(v: Vol) -> Option<Vec<(u32, u32, u32, u32)>> {
    saved(v).map(|l| l.carry.clone())
}

/// Note the carry made (recording).
pub fn note_carry(v: Vol, rows: &[(u32, u32, u32, u32)]) {
    let mut s = state();
    if s.recording {
        s.made[v.index()].carry = rows.to_vec();
    }
}

/// The address group `group`'s entry `i` was read at, when saved.
pub fn pick(v: Vol, group: &str, i: usize) -> Option<u32> {
    saved(v).and_then(|l| l.picks.get(&(group.to_string(), i)).copied())
}

/// Note the address an entry was read at (recording).
pub fn note_pick(v: Vol, group: &str, i: usize, va: u32) {
    let mut s = state();
    if s.recording {
        s.made[v.index()].picks.insert((group.to_string(), i), va);
    }
}

/// The statics' scenes (archive member indices per table), when saved.
pub fn scenes(v: Vol) -> Option<Vec<Vec<u32>>> {
    saved(v).and_then(|l| l.scenes.clone())
}

/// Note the statics' scenes found (recording).
pub fn note_scenes(v: Vol, found: &[Vec<u32>]) {
    let mut s = state();
    if s.recording {
        s.made[v.index()].scenes = Some(found.to_vec());
    }
}

/// The recorded locations as a saved file's text.
pub fn record(v: Vol) -> Result<String, String> {
    let k = key(v)?;
    let s = state();
    let l = &s.made[v.index()];
    if l.scenes.is_none() || (v != Vol::Inf && (l.syms.is_empty() || l.carry.is_empty())) {
        return Err(format!("{}: nothing recorded (start_recording, then make the port data)", v.tag()));
    }
    let mut out = format!(
        "# piney-gen saved locations for {} (see src/saved.rs): numbers only\nkey {k:016x}\n",
        v.tag()
    );
    for h in &l.header {
        out.push_str(&format!("h {h}\n"));
    }
    for sym in &l.syms {
        let name = match &sym.name {
            Name::Inf(i) => format!("={i}"),
            Name::Text(t) => format!("'{t}"),
        };
        out.push_str(&format!("s {}\t{name}\t{}\n", sym.head, sym.how));
    }
    for r in &l.carry {
        out.push_str(&format!("c {} {:x} {} {:x}\n", r.0, r.1, r.2, r.3));
    }
    for ((g, i), va) in &l.picks {
        out.push_str(&format!("p {g} {i} {va:x}\n"));
    }
    for (k, members) in l.scenes.iter().flatten().enumerate() {
        let list: Vec<String> = members.iter().map(u32::to_string).collect();
        out.push_str(&format!("n {k} {}\n", if list.is_empty() { "-".to_string() } else { list.join(",") }));
    }
    Ok(out)
}

/// A saved file's key and locations; None for an empty or unreadable one.
fn parse(text: &str) -> Option<(u64, Locations)> {
    let mut key = None;
    let mut l = Locations::default();
    for line in text.lines() {
        let (tag, rest) = line.split_once(' ').unwrap_or((line, ""));
        match tag {
            "#" | "" => {}
            "key" => key = u64::from_str_radix(rest, 16).ok(),
            "h" => l.header.push(rest.to_string()),
            "s" => {
                let parts: Vec<&str> = rest.split('\t').collect();
                let [sec, va, size, kind, name, how] = parts[..] else { return None };
                let name = match name.split_at_checked(1)? {
                    ("=", i) => Name::Inf(i.parse().ok()?),
                    ("'", t) => Name::Text(t.to_string()),
                    _ => return None,
                };
                l.syms.push(Sym { head: format!("{sec}\t{va}\t{size}\t{kind}"), name, how: how.to_string() });
            }
            "c" => {
                let n: Vec<&str> = rest.split(' ').collect();
                let [a, b, c, d] = n[..] else { return None };
                l.carry.push((
                    a.parse().ok()?,
                    u32::from_str_radix(b, 16).ok()?,
                    c.parse().ok()?,
                    u32::from_str_radix(d, 16).ok()?,
                ));
            }
            "p" => {
                let n: Vec<&str> = rest.split(' ').collect();
                let [g, i, va] = n[..] else { return None };
                l.picks.insert((g.to_string(), i.parse().ok()?), u32::from_str_radix(va, 16).ok()?);
            }
            "n" => {
                let (k, list) = rest.split_once(' ')?;
                let scenes = l.scenes.get_or_insert_with(Vec::new);
                if k.parse::<usize>().ok()? != scenes.len() {
                    return None;
                }
                let members = if list == "-" {
                    Vec::new()
                } else {
                    list.split(',').map(|i| i.parse().ok()).collect::<Option<Vec<u32>>>()?
                };
                scenes.push(members);
            }
            _ => return None,
        }
    }
    Some((key?, l))
}
