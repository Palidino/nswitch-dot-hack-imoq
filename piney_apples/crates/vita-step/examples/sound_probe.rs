//! vita-step's sound on a PC: the session from power-on (or `town`: Kite
//! running through Mac Anu; `opening`: the opening cutscene), its events
//! routed to a headless `piney_audio::Audio` as vita-step routes them, and
//! each game frame's share of 48 kHz stereo rendered after it. Prints the
//! mixer's time per second of sound and writes the whole as a WAV.
//!
//! PINEY_HOME=DIR cargo run -p vita-step --example sound_probe --release -- DISC.iso OUT.wav [SECONDS] [town|opening]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_game::{Mode, Session};
use piney_input::{Pad, Raw};

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: sound_probe DISC.iso OUT.wav [SECONDS] [town|opening]";
    let disc = PathBuf::from(args.next().expect(usage));
    let out = PathBuf::from(args.next().expect(usage));
    let seconds: f64 = args.next().map_or(60.0, |n| n.parse().expect(usage));
    let scene = args.next().unwrap_or_default();
    piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));
    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    let card = std::env::temp_dir().join("sound-probe-card");
    std::fs::create_dir_all(&card).expect("card");
    let mut session = match scene.as_str() {
        "town" => Session::new_game_in_town(disc.clone(), archive, None),
        "opening" => Session::new_game_opening(disc.clone(), archive, None),
        _ => Session::after_logos(disc.clone(), archive, true, Some(card), true, 0, None),
    }
    .unwrap_or_else(|e| panic!("session: {e}"));
    let audio = piney_audio::Audio::headless(&disc).unwrap_or_else(|e| panic!("audio: {e}"));
    audio.set_streamed(true);
    let mut pad = Pad::default();
    let mut pcm: Vec<i16> = Vec::new();
    // Samples owed, in 1/59.94 of a sample: each vblank is 48000 / 59.94.
    let (mut owed, mut vblanks) = (0.0f64, 0u64);
    let (mut mix, mut step, mut events) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    let total = (seconds * 59.94) as u64;
    while vblanks < total {
        let ly = if scene == "town" { 0 } else { 128 };
        pad.read(&Raw { analog: true, lx: 128, ly, rx: 128, ry: 128, ..Raw::default() });
        let t0 = Instant::now();
        let _frame = session.step(&pad);
        step += t0.elapsed();
        let th = Instant::now();
        piney_game::handle(session.take_events(), Some(&audio));
        audio.frame();
        events += th.elapsed();
        let rate = session.frame_rate().max(1);
        vblanks += u64::from(rate);
        owed += f64::from(rate) * 48_000.0 / 59.94;
        let n = owed as usize;
        owed -= n as f64;
        let at = pcm.len();
        pcm.resize(at + 2 * n, 0);
        let t1 = Instant::now();
        audio.render(&mut pcm[at..]);
        mix += t1.elapsed();
    }
    let secs = pcm.len() as f64 / 2.0 / 48_000.0;
    let loud = pcm.iter().map(|s| i32::from(*s).abs()).max().unwrap_or(0);
    println!(
        "{secs:.1} s of sound: mixer {:.2} ms a second ({:.2}% of one core), step {:.1} ms a second, events {:.3} ms a second; peak {loud} | {}",
        mix.as_secs_f64() * 1e3 / secs,
        mix.as_secs_f64() / secs * 100.0,
        step.as_secs_f64() * 1e3 / secs,
        events.as_secs_f64() * 1e3 / secs,
        session.title()
    );
    piney_audio::wav::write(&out, &pcm, 48_000, 2).expect("wav");
}
