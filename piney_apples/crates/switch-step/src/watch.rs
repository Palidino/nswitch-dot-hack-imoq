//! Where each thread is, in the log once a second while anything is stuck
//! (and every 10 s otherwise): a hang without a crash shows which thread
//! stopped and at which step. Each thread sets its stage ([`stage`]) and
//! counts its rounds ([`tick`]); the watcher, a thread of its own, prints
//! them.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// The threads watched.
#[derive(Clone, Copy)]
pub enum Who {
    /// The drawing thread's frame loop.
    Draw = 0,
    /// The game's step loop.
    Game = 1,
    /// The mixer's output loop.
    Sound = 2,
}

const NAMES: [&str; 3] = ["draw", "game", "sound"];

static STAGE: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];
static ROUNDS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Each thread's stage names, by stage number.
static STAGE_NAMES: [&[&str]; 3] = [
    &["start", "poll", "wait frame", "assets", "movie draw", "batch", "gl draw", "ahead", "swap", "stats"],
    &["start", "boot", "pad", "step", "events", "sound", "send"],
    &["start", "render", "play"],
];

/// `who` is now at stage `s` (an index into its names above).
#[inline]
pub fn stage(who: Who, s: u32) {
    STAGE[who as usize].store(s, Relaxed);
}

/// `who` has finished another round.
#[inline]
pub fn tick(who: Who) {
    ROUNDS[who as usize].fetch_add(1, Relaxed);
}

unsafe extern "C" {
    fn glue_watch_start(stage: *const AtomicU32, rounds: *const AtomicU64, count: u32, pictures: *const AtomicU64) -> u32;
}

/// The watcher: a libnx thread of the glue's (on core 1, above the game's
/// threads), writing `sdmc:/switch/dothack/watch.txt` once a second through
/// the FS service, each line flushed, and flushing log.txt with it.
pub fn start() {
    for (i, names) in STAGE_NAMES.iter().enumerate() {
        let list: Vec<String> = names.iter().enumerate().map(|(k, n)| format!("{k} {n}")).collect();
        println!("switch-step: watch.txt [{i}] = {}: stages {}", NAMES[i], list.join(", "));
    }
    // SAFETY: the statics live for the program; the glue only reads them.
    let rc = unsafe { glue_watch_start(STAGE.as_ptr(), ROUNDS.as_ptr(), 3, &piney_mpeg::movie::DECODE_TIMES[1]) };
    if rc != 0 {
        println!("switch-step: watch thread not started: {rc:#x}");
    }
}
