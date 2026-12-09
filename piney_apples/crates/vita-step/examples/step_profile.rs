//! `Session::step` alone in The World, for a profiler: a new game logged in
//! to Mac Anu, Kite walking forward through the town, nothing drawn. Prints
//! the step's ms a frame every 300 frames.
//!
//! With `batch` after FRAMES each frame is also batched (`gpubatch` too:
//! as the Vita batches, models left to the GPU)
//! (`piney_desktop::soft::batch`) and that time printed beside the step's.
//!
//! `FIELD=N` starts in story area N's field instead of the town.
//!
//! With `opening` the story's event task runs too: the opening cutscene
//! (`Session::new_game_opening`), no pad.
//!
//! PINEY_HOME=DIR cargo run -p vita-step --example step_profile --release -- DISC.iso [FRAMES] [batch] [opening]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_game::{Mode, Session};
use piney_input::{Pad, Raw};

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: step_profile DISC.iso [FRAMES]";
    let disc = PathBuf::from(args.next().expect(usage));
    let frames: u32 = args.next().map_or(20000, |n| n.parse().expect(usage));
    let rest: Vec<String> = args.collect();
    let batch = rest.iter().any(|a| a == "batch");
    let opening = rest.iter().any(|a| a == "opening");
    let turn = rest.iter().any(|a| a == "turn");
    // `gpubatch`: the batch as the Vita makes it (models for the GPU).
    let gpu_batch = rest.iter().any(|a| a == "gpubatch");
    if rest.iter().any(|a| a == "skip") {
        use std::sync::atomic::Ordering::Relaxed;
        piney_desktop::SHADOWS_DRAWN.store(false, Relaxed);
        piney_desktop::FRAME_TEXTURES_DRAWN.store(false, Relaxed);
        piney_desktop::EXACT_DRAW_MATRICES.store(false, Relaxed);
    }
    // `shadows` after `skip`: the shadow volumes made again, for their cost.
    if rest.iter().any(|a| a == "shadows") {
        piney_desktop::SHADOWS_DRAWN.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    // `gpushadows`: the casts recorded for the GPU (vita-step's route).
    if rest.iter().any(|a| a == "gpushadows") {
        piney_desktop::GPU_SHADOWS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    // `water` after `skip`: the frame-textured water's texture coordinates.
    if rest.iter().any(|a| a == "water") {
        piney_desktop::FRAME_TEXTURES_DRAWN.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));
    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    let mut assets = piney_desktop::soft::Assets::new(archive.clone());
    let start = if opening { Session::new_game_opening } else { Session::new_game_in_town };
    // LAPS=k: the run k times over, each from a new session (for sampling
    // a short stretch).
    let laps: u32 = std::env::var("LAPS").ok().and_then(|l| l.parse().ok()).unwrap_or(1);
    for _ in 0..laps {
    // FIELD=N: story area N's field instead of the town.
    let field: Option<i32> = std::env::var("FIELD").ok().map(|n| n.parse().expect("FIELD=N"));
    let mut session = match field {
        Some(n) => Session::new_game_in_field(disc.clone(), archive.clone(), None, n),
        None => start(disc.clone(), archive.clone(), None),
    }
    .unwrap_or_else(|e| panic!("start: {e}"));
    let mut pad = Pad::default();
    let (mut t, mut bt, mut tris) = (Duration::ZERO, Duration::ZERO, 0usize);
    for n in 1..=frames {
        // Straight forward (vita-step's `town` walk), or with `turn` turning a
        // little every few seconds.
        let lx = if turn && (n / 240) % 3 == 0 { 200 } else { 128 };
        let ly = if opening { 128 } else { 0 };
        pad.read(&Raw { analog: true, lx: if opening { 128 } else { lx }, ly, rx: 128, ry: 128, ..Raw::default() });
        let t0 = Instant::now();
        let frame = session.step(&pad);
        t += t0.elapsed();
        let _ = session.take_events();
        if batch {
            assets.set_overlay(session.archive());
            let t1 = Instant::now();
            let b = piney_desktop::soft::batch::batch_with(&frame, &mut assets, gpu_batch);
            bt += t1.elapsed();
            tris += b.verts.len() / 3;
        }
        if n % 300 == 0 {
            println!(
                "{n:6} step {:.2} ms batch {:.2} ms {} tris | {}",
                t.as_secs_f64() * 1000.0 / 300.0,
                bt.as_secs_f64() * 1000.0 / 300.0,
                tris / 300,
                session.title()
            );
            (t, bt, tris) = (Duration::ZERO, Duration::ZERO, 0);
        }
    }
    }
}
