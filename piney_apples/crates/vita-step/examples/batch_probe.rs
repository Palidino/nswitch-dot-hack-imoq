//! What `soft::batch` costs on each screen, on the Mac: the same scripted
//! way into the desktop as `new_game_probe` (○ and Up on the title until
//! New Game, ✕ every 20 frames elsewhere), the frame batched as vita-step
//! batches it. Per stage: batch ms a frame, the frame's uploads (count and
//! bytes, which the batch hashes to key them), prims and models, and the
//! time a hash of the uploads alone takes.
//!
//! PINEY_HOME=DIR cargo run -p vita-step --example batch_probe --release -- DISC.iso [FRAMES]

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_desktop::soft::{self, Assets};
use piney_draw::Cmd;
use piney_game::{Mode, Session};
use piney_input::{Buttons, Pad, Raw};

#[derive(Default)]
struct Totals {
    frames: u32,
    batch: Duration,
    hash: Duration,
    uploads: usize,
    upload_bytes: usize,
    prims: usize,
    models: usize,
    tris: usize,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: batch_probe DISC.iso [FRAMES]";
    let disc = PathBuf::from(args.next().expect(usage));
    let frames: u32 = args.next().map_or(4000, |n| n.parse().expect(usage));
    piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));
    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    let card = std::env::temp_dir().join(format!("batch_probe_card_{}", std::process::id()));
    std::fs::create_dir_all(&card).expect("card folder");
    let mut session = Session::after_logos(disc.clone(), archive.clone(), true, Some(card), true, 0, None)
        .unwrap_or_else(|e| panic!("boot: {e}"));
    let mut assets = Assets::new(archive);
    let mut pad = Pad::default();
    let mut stage = String::new();
    let mut t = Totals::default();
    // Every batch's output, so two builds of the batch can be compared.
    let mut digest = DefaultHasher::new();
    let report = |stage: &str, t: &Totals| {
        if t.frames == 0 {
            return;
        }
        let n = f64::from(t.frames);
        let per = |d: Duration| d.as_secs_f64() * 1000.0 / n;
        println!(
            "{stage:<40} {:5} frames  batch {:6.2} ms  upload-hash {:6.2} ms  uploads {:4.1} ({:7.0} KB)  prims {:6.1}  models {:5.1}  tris {:6.0}",
            t.frames,
            per(t.batch),
            per(t.hash),
            t.uploads as f64 / n,
            t.upload_bytes as f64 / n / 1024.0,
            t.prims as f64 / n,
            t.models as f64 / n,
            t.tris as f64 / n,
        );
    };
    for n in 0..frames {
        let mut raw = Raw::default();
        let status = session.title();
        let on_title = status.contains(" - Title - ");
        let at_new_game = status.contains("cursor 0");
        raw.buttons = match (on_title, at_new_game, n % 20, (n / 20) % 2) {
            (_, _, 2.., _) => Buttons::NONE,
            (true, false, _, 0) => Buttons::CIRCLE,
            (true, false, _, _) => Buttons::UP,
            _ => Buttons::CROSS,
        };
        pad.read(&raw);
        let frame = session.step(&pad);
        let _ = session.take_events();
        assets.set_overlay(session.archive());
        assets.trim(96, 384);
        // The stage: the title's first two fields ("desktop setup", "title - title").
        let now: String = session.title().split(" - ").take(3).collect::<Vec<_>>().join(" - ");
        let now = now.split(" - frame").next().unwrap_or("").split(" frame ").next().unwrap_or("").to_string();
        if now != stage {
            report(&stage, &t);
            t = Totals::default();
            stage = now;
        }
        let h0 = Instant::now();
        for u in &frame.uploads {
            let mut h = DefaultHasher::new();
            (u.width, u.height, &u.pixels, &u.clut).hash(&mut h);
            std::hint::black_box(h.finish());
        }
        t.hash += h0.elapsed();
        let b0 = Instant::now();
        let batch = soft::batch::batch(&frame, &mut assets);
        t.batch += b0.elapsed();
        for v in &batch.verts {
            (v.pos.map(f32::to_bits), v.uv.map(f32::to_bits), v.rgba).hash(&mut digest);
        }
        format!("{:?}", batch.draws).hash(&mut digest);
        for (key, opaque, _) in &batch.textures {
            (key, opaque).hash(&mut digest);
        }
        t.frames += 1;
        t.tris += batch.verts.len() / 3;
        t.uploads += frame.uploads.len();
        t.upload_bytes += frame.uploads.iter().map(|u| u.pixels.len() + u.colours().len() * 4).sum::<usize>();
        for c in &frame.cmds {
            match c {
                Cmd::Prim(_) => t.prims += 1,
                Cmd::Model(_) => t.models += 1,
                _ => {}
            }
        }
    }
    report(&stage, &t);
    println!("digest of every batch: {:016x}", digest.finish());
}
