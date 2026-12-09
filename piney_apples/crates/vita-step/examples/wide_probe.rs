//! Whether the game sends 3D geometry past the 4:3 frame's sides, as a
//! widescreen view would need: Kite's town walk (turning, so the camera
//! pans), each 100th frame batched on the CPU, its triangles counted by
//! where they lie across the screen in clip-space x / w: inside the 4:3
//! frame (|x| <= 1), in the band a 960 x 544 screen adds at the sides
//! (1 < |x| <= 960 / 725), or further out. A game that culled to the frame
//! would leave the side band all but empty.
//!
//! cargo run -p vita-step --example wide_probe --release -- DISC.iso [FRAMES] [opening]

use std::path::PathBuf;
use std::sync::Arc;

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_game::{Mode, Session};
use piney_input::{Pad, Raw};

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: wide_probe DISC.iso [FRAMES] [opening]";
    let disc = PathBuf::from(args.next().expect(usage));
    let frames: u32 = args.next().map_or(1200, |n| n.parse().expect(usage));
    let opening = args.any(|a| a == "opening");
    piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));
    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    let mut assets = piney_desktop::soft::Assets::new(archive.clone());
    let start = if opening { Session::new_game_opening } else { Session::new_game_in_town };
    let mut session = start(disc.clone(), archive, None).unwrap_or_else(|e| panic!("start: {e}"));
    let mut pad = Pad::default();
    let edge = 960.0 / 725.0;
    let (mut all_in, mut all_band, mut all_out) = (0usize, 0usize, 0usize);
    for n in 1..=frames {
        let lx = if !opening && (n / 120) % 2 == 1 { 220 } else { 128 };
        let ly = if opening { 128 } else { 0 };
        pad.read(&Raw { analog: true, lx, ly, rx: 128, ry: 128, ..Raw::default() });
        let frame = session.step(&pad);
        let _ = session.take_events();
        if n % 100 != 0 {
            continue;
        }
        assets.set_overlay(session.archive());
        let b = piney_desktop::soft::batch::batch(&frame, &mut assets);
        let (mut inside, mut band, mut out, mut flat) = (0usize, 0usize, 0usize, 0usize);
        for t in b.verts.chunks_exact(3) {
            // A 2D prim's vertices have w = 1 and sit inside: only 3D counts
            // towards the sides, but both count as inside.
            if t.iter().all(|v| v.pos[3] == 1.0) {
                flat += 1;
            }
            let xs: Vec<f32> = t.iter().map(|v| v.pos[0] / v.pos[3].max(1e-6)).collect();
            let near = xs.iter().map(|x| x.abs()).fold(f32::INFINITY, f32::min);
            let same_side = xs.iter().all(|&x| x > 1.0) || xs.iter().all(|&x| x < -1.0);
            if !same_side || near <= 1.0 {
                inside += 1;
            } else if near <= edge {
                band += 1;
            } else {
                out += 1;
            }
        }
        println!(
            "{n:5} {:>6} tris inside (2D {flat}), {band:>5} in the side band, {out:>5} further out | {}",
            inside,
            session.title()
        );
        (all_in, all_band, all_out) = (all_in + inside, all_band + band, all_out + out);
    }
    println!("all: {all_in} inside, {all_band} in the side band, {all_out} further out");
}
