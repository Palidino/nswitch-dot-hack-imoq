//! The game's sound on the Switch: piney-audio's mixer (the PS2's SPU2,
//! synthesizer and sequencers, 48 kHz stereo) rendered by a thread of its
//! own on the second core, a grain at a time, into audout (libnx). The
//! game's thread hands the mixer each frame's sound events
//! ([`piney_game::handle`]) and its frame ([`piney_audio::Audio::frame`]).
//!
//! Also where each thread's core is chosen: the drawing thread starts on
//! core 0, the game's step and the movie decoder on core 2, the slice
//! helper on core 1, each free to move to an idle core; only the mixer is
//! held to core 1, and kept from the game's thread. Core 3 is the system's.
#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use piney_audio::Audio;

use crate::horizon::pin_current;

unsafe extern "C" {
    fn glue_audio_init(frames: u32) -> u32;
    fn glue_audio_play(samples: *const i16);
}

/// Samples a channel per audout buffer: 21.3 ms at 48 kHz, one 4 KB page
/// (audout's buffers are whole pages). Three are queued at a time.
const GRAIN: usize = 1024;
/// Samples rendered under one lock of the mixer: the game's thread, handing
/// it events, waits at most this long.
const CHUNK: usize = 64;

// libnx thread priorities: 0x00-0x3F, lower runs first; the main thread's
// is 0x2C. The Vita's layout (every thread held to one core, the game
// hopping to the drawing core for movies) is loosened: the Switch has room,
// and the kernel moves a waiting thread to an idle core of its mask.
/// The mixer: before everything else on its core, so the output is never
/// starved. Held to core 1: it spins while the game's thread takes the
/// mixer (`Audio::render`), so the game's thread must not share its core.
const MIXER_PRIORITY: u32 = 0x28;
const MIXER_CORE: i32 = 1;
/// The game's step: a little above the drawing thread and the decoder.
const GAME_PRIORITY: u32 = 0x2B;
/// Cores 0 and 2: anything that may take the mixer's lock.
pub const ANY_BUT_MIXER: u32 = 0b101;
/// Cores 0-2.
const ANY: u32 = 0b111;

/// The mixer playing, and what its thread has spent.
pub struct Sound {
    pub audio: Arc<Audio>,
    /// Nanoseconds rendering, and samples rendered (a channel), since
    /// [`Sound::take`].
    mix_ns: Arc<AtomicU64>,
    samples: Arc<AtomicU64>,
}

/// The calling thread moved to core 2: the movie decoder's.
pub fn on_core_2() {
    pin_current(2, ANY, 0x2C);
}

/// The calling thread moved to core 2: the game's thread ([`crate::game`]),
/// above the default priority.
pub fn on_game_core() {
    pin_current(2, ANY_BUT_MIXER, GAME_PRIORITY);
}

/// The movie decoder's slice helper: starting on core 1, free to move.
pub fn slice_helper() {
    pin_current(1, ANY, 0x2C);
}

/// `Audio::headless` on a thread of the second core, to join once the game
/// has booted.
pub fn load(disc: &'static str) -> std::thread::JoinHandle<Result<Audio, String>> {
    std::thread::Builder::new()
        .name("sound-load".into())
        .stack_size(1 << 20)
        .spawn(move || {
            pin_current(1, ANY, 0x2C);
            let t = std::time::Instant::now();
            let a = Audio::headless(disc).map_err(|e| e.to_string());
            // BGM.BIN tracks and movie sound read as they play, not whole
            // (as on the Vita; save states, which need them whole, are
            // window-only).
            if let Ok(a) = &a {
                a.set_streamed(true);
            }
            println!("switch-step: sound banks loaded in {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
            a
        })
        .expect("sound-load thread")
}

/// While set, the output plays silence and the mixer waits (the game
/// paused under a cross-save screen).
pub static PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Sound {
    /// audout opened and the thread started rendering `audio`.
    pub fn start(audio: Audio) -> Result<Sound, String> {
        // SAFETY: a plain libnx call, once.
        let rc = unsafe { glue_audio_init(GRAIN as u32) };
        if rc != 0 {
            return Err(format!("audout: {rc:#x}"));
        }
        let audio = Arc::new(audio);
        let (mix_ns, samples) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (a, m, n) = (audio.clone(), mix_ns.clone(), samples.clone());
        std::thread::Builder::new()
            .name("sound".into())
            .stack_size(256 << 10)
            .spawn(move || {
                pin_current(MIXER_CORE, 0, MIXER_PRIORITY);
                let mut buf = [0i16; 2 * GRAIN];
                loop {
                    crate::watch::stage(crate::watch::Who::Sound, 1);
                    let t = std::time::Instant::now();
                    if PAUSED.load(Ordering::Relaxed) {
                        // Silence, the mixer where it was.
                        buf.fill(0);
                    } else {
                        for part in buf.chunks_mut(2 * CHUNK) {
                            a.render(part);
                        }
                    }
                    m.fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    n.fetch_add(GRAIN as u64, Ordering::Relaxed);
                    // SAFETY: `buf` holds GRAIN stereo frames, as audout
                    // was opened for; the glue copies it into a free
                    // buffer, waiting for one.
                    crate::watch::stage(crate::watch::Who::Sound, 2);
                    unsafe { glue_audio_play(buf.as_ptr()) };
                    crate::watch::tick(crate::watch::Who::Sound);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Sound { audio, mix_ns, samples })
    }

    /// The mixer's share of its core since the last call (rendering time
    /// over the sound's own length), and the seconds of sound rendered.
    pub fn take(&self) -> (f64, f64) {
        let ns = self.mix_ns.swap(0, Ordering::Relaxed) as f64;
        let secs = self.samples.swap(0, Ordering::Relaxed) as f64 / 48_000.0;
        (if secs > 0.0 { ns / 1e9 / secs } else { 0.0 }, secs)
    }
}
