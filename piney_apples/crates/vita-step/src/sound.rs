//! The game's sound on the Vita: piney-audio's mixer (the PS2's SPU2,
//! synthesizer and sequencers, 48 kHz stereo) rendered by a thread of its
//! own on the second core, a grain at a time, into an sceAudioOut port.
//! The game's thread hands the mixer each frame's sound events
//! ([`piney_game::handle`]) and its frame ([`piney_audio::Audio::frame`]).
#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use piney_audio::Audio;

unsafe extern "C" {
    fn sceAudioOutOpenPort(ty: i32, len: i32, freq: i32, mode: i32) -> i32;
    fn sceAudioOutOutput(port: i32, buf: *const core::ffi::c_void) -> i32;
    fn sceKernelChangeThreadCpuAffinityMask(thid: i32, mask: i32) -> i32;
    fn sceKernelChangeThreadPriority(thid: i32, priority: i32) -> i32;
}

/// Samples a channel per output call: 5.3 ms at 48 kHz.
const GRAIN: usize = 256;
/// While set, the output plays silence and the mixer waits (the game
/// paused under a dialog).
pub static PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Samples rendered under one lock of the mixer: the game's thread, handing
/// it events, waits at most this long.
const CHUNK: usize = 64;
const SCE_AUDIO_OUT_PORT_TYPE_MAIN: i32 = 0;
const SCE_AUDIO_OUT_MODE_STEREO: i32 = 1;
/// The second user core (`SCE_KERNEL_CPU_MASK_USER_1`); the game runs on
/// the first.
const CORE_1: i32 = 0x20000;
/// Above the default user priority (0x10000100's 160), so the output is
/// never starved by the game's thread.
const PRIORITY: i32 = 64;

/// The mixer playing, and what its thread has spent.
pub struct Sound {
    pub audio: Arc<Audio>,
    /// Nanoseconds rendering, and samples rendered (a channel), since
    /// [`Sound::take`].
    mix_ns: Arc<AtomicU64>,
    samples: Arc<AtomicU64>,
}

/// The calling thread kept to the first user core
/// (`SCE_KERNEL_CPU_MASK_USER_0`): the game's. Unpinned, it ran on the
/// others too, and took the movie decoder's helper's time.
pub fn on_core_0() {
    // SAFETY: the calling thread (0) changed.
    unsafe { sceKernelChangeThreadCpuAffinityMask(0, CORE_1 >> 1) };
}

/// The calling thread moved to the third user core
/// (`SCE_KERNEL_CPU_MASK_USER_2`): the movie decoder's.
pub fn on_core_2() {
    // SAFETY: the calling thread (0) changed.
    unsafe { sceKernelChangeThreadCpuAffinityMask(0, CORE_1 << 1) };
}

/// The calling thread moved to the third user core: the game's thread
/// ([`crate::game`]), above the default priority.
pub fn on_game_core() {
    // SAFETY: the calling thread (0) changed.
    unsafe {
        sceKernelChangeThreadCpuAffinityMask(0, CORE_1 << 1);
        sceKernelChangeThreadPriority(0, GAME_PRIORITY);
    }
}

/// The game's thread moved to the drawing thread's core while a movie
/// plays (`movie`), back to the third core after: the decoder needs ~27
/// ms of the third core a picture (a picture every 33), and the step
/// beside it there made it late (the opening at 57 fps). A movie's step
/// and its drawing are short.
pub fn game_core(movie: bool) {
    let mask = if movie { CORE_1 >> 1 } else { CORE_1 << 1 };
    // SAFETY: the calling thread (0) changed.
    unsafe { sceKernelChangeThreadCpuAffinityMask(0, mask) };
}

/// The game's thread: below the mixer's, above the default user priority.
const GAME_PRIORITY: i32 = 150;

/// The calling thread moved to the mixer's core, below the mixer's
/// priority (which always goes first) and above the default: the movie
/// decoder's slice helper, in the mixer's spare time.
pub fn slice_helper() {
    // SAFETY: the calling thread (0) changed.
    unsafe {
        sceKernelChangeThreadCpuAffinityMask(0, CORE_1);
        sceKernelChangeThreadPriority(0, 100);
    }
}

/// The calling thread moved to the mixer's core at a low priority (below
/// the default): the cross saves' uploads (`cloud`), which wait on the
/// network and may take the mixer's spare time, never the game's.
pub fn background() {
    // SAFETY: the calling thread (0) changed.
    unsafe {
        sceKernelChangeThreadCpuAffinityMask(0, CORE_1);
        sceKernelChangeThreadPriority(0, 190);
    }
}

/// `Audio::headless` on a thread of the second core, to join once the game
/// has booted.
pub fn load(disc: &'static str) -> std::thread::JoinHandle<Result<Audio, String>> {
    std::thread::Builder::new()
        .name("sound-load".into())
        .stack_size(256 << 10)
        .spawn(move || {
            // SAFETY: the calling thread (0) changed.
            unsafe { sceKernelChangeThreadCpuAffinityMask(0, CORE_1) };
            let t = std::time::Instant::now();
            let a = Audio::headless(disc).map_err(|e| e.to_string());
            // BGM.BIN tracks and movie sound read as they play, not whole.
            if let Ok(a) = &a {
                a.set_streamed(true);
            }
            println!("vita-step: sound banks loaded in {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
            a
        })
        .expect("sound-load thread")
}

impl Sound {
    /// The port opened and the thread started rendering `audio`.
    pub fn start(audio: Audio) -> Result<Sound, String> {
        // SAFETY: a plain SceAudio call.
        let port = unsafe {
            sceAudioOutOpenPort(SCE_AUDIO_OUT_PORT_TYPE_MAIN, GRAIN as i32, 48_000, SCE_AUDIO_OUT_MODE_STEREO)
        };
        if port < 0 {
            return Err(format!("sceAudioOutOpenPort: {port:#x}"));
        }
        let audio = Arc::new(audio);
        let (mix_ns, samples) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (a, m, n) = (audio.clone(), mix_ns.clone(), samples.clone());
        std::thread::Builder::new()
            .name("sound".into())
            .stack_size(256 << 10)
            .spawn(move || {
                // SAFETY: the calling thread (0) changed; the buffers live
                // as long as the thread.
                unsafe {
                    sceKernelChangeThreadCpuAffinityMask(0, CORE_1);
                    sceKernelChangeThreadPriority(0, PRIORITY);
                }
                // Two buffers in turn: the port plays from the one handed
                // over after the call returns, so the next grain goes into
                // the other (one buffer was overwritten mid-play, gritty).
                let mut bufs = [[0i16; 2 * GRAIN]; 2];
                let mut k = 0;
                loop {
                    let buf = &mut bufs[k];
                    k ^= 1;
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
                    // SAFETY: `buf` holds GRAIN stereo frames, as the port
                    // was opened for; the call blocks until it is queued.
                    unsafe { sceAudioOutOutput(port, buf.as_ptr().cast()) };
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
