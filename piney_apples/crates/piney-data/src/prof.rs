//! Not the game's: named timers around parts of a step, summed until
//! [`take`], for finding where the time goes on a machine without a
//! sampling profiler (the Vita). Off ([`ON`] false) a scope costs one
//! atomic load.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

/// Whether scopes are timed.
pub static ON: AtomicBool = AtomicBool::new(false);

/// The scopes, by index.
pub const NAMES: [&str; N] = [
    "world frame",
    "body draw",
    "play worlds",
    "play world_of",
    "collision",
    "town pc",
    "anm pieces",
    "kite lights",
    "effects",
    "frame clone",
    "area step",
    "tracks",
    "instances",
    "model draw",
    "inst locals",
    "inst parents",
    "stream draw",
    "stream decode",
    "stream effects",
    "stream load",
    "head inflate",
    "scene file",
];
/// How many slots.
pub const N: usize = 22;
pub const WORLD_FRAME: usize = 0;
pub const BODY_DRAW: usize = 1;
pub const PLAY_WORLDS: usize = 2;
pub const PLAY_WORLD_OF: usize = 3;
pub const COLLISION: usize = 4;
pub const TOWN_PC: usize = 5;
pub const ANM_PIECES: usize = 6;
pub const KITE_LIGHTS: usize = 7;
pub const EFFECTS: usize = 8;
pub const FRAME_CLONE: usize = 9;
pub const AREA_STEP: usize = 10;
pub const TRACKS: usize = 11;
pub const INSTANCES: usize = 12;
pub const MODEL_DRAW: usize = 13;
pub const INST_LOCALS: usize = 14;
pub const INST_PARENTS: usize = 15;
pub const STREAM_DRAW: usize = 16;
pub const STREAM_DECODE: usize = 17;
pub const STREAM_EFFECTS: usize = 18;
pub const STREAM_LOAD: usize = 19;
pub const HEAD_INFLATE: usize = 20;
pub const SCENE_FILE: usize = 21;

static NS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static CALLS: [AtomicU32; N] = [const { AtomicU32::new(0) }; N];

/// A running timer: its time is added to its slot when dropped.
pub struct Scope(Option<(usize, Instant)>);

/// A timer for slot `i` (one of the constants), if [`ON`].
pub fn scope(i: usize) -> Scope {
    Scope(ON.load(Ordering::Relaxed).then(|| (i, Instant::now())))
}

impl Drop for Scope {
    fn drop(&mut self) {
        if let Some((i, t)) = self.0 {
            NS[i].fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
            CALLS[i].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Each slot's nanoseconds so far (since the last [`take`]): two of these
/// give what lay between them.
pub fn snapshot() -> [u64; N] {
    std::array::from_fn(|i| NS[i].load(Ordering::Relaxed))
}

/// The slots that took over `min_ms` between two [`snapshot`]s, as text.
pub fn between(a: &[u64; N], b: &[u64; N], min_ms: f64) -> String {
    (0..N)
        .filter_map(|i| {
            let ms = b[i].saturating_sub(a[i]) as f64 / 1e6;
            (ms >= min_ms).then(|| format!("{} {ms:.1}", NAMES[i]))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every slot used since the last call: (name, milliseconds, calls).
pub fn take() -> Vec<(&'static str, f64, u32)> {
    (0..NAMES.len())
        .filter_map(|i| {
            let ns = NS[i].swap(0, Ordering::Relaxed);
            let n = CALLS[i].swap(0, Ordering::Relaxed);
            (n > 0).then(|| (NAMES[i], ns as f64 / 1e6, n))
        })
        .collect()
}
