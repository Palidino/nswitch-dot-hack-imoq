//! The Vita runner's game loop on the Mac, headless: the same `Session`
//! (piney-game without its window) and the same CPU GS, the disc read in
//! place. The pad is scripted: on the title ○ and Up until the cursor is on
//! New Game, then ✕; everywhere else ✕ every 20 frames, which skips the
//! logos and goes on through what follows. The mode is printed every
//! second and a PNG kept every `--every` frames, so the way from the title
//! into the desktop can be checked before anything goes to the console.
//!
//! PINEY_HOME=DIR cargo run -p vita-step --example new_game_probe --release -- \
//!     DISC.iso OUT_DIR [FRAMES] [EVERY]

use std::path::PathBuf;
use std::sync::Arc;

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_desktop::soft::{self, Assets, Canvas};
use piney_game::{Mode, Session};
use piney_input::{Buttons, Pad, Raw};

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: new_game_probe DISC.iso OUT_DIR [FRAMES] [EVERY]";
    let disc = PathBuf::from(args.next().expect(usage));
    let out = PathBuf::from(args.next().expect(usage));
    let frames: u32 = args.next().map_or(6000, |n| n.parse().expect(usage));
    let every: u32 = args.next().map_or(300, |n| n.parse().expect(usage));
    std::fs::create_dir_all(&out).expect("output directory");

    // The port data piney-build makes from the disc (its event scripts, as
    // `PINEY/EVENTS.EVS`) in `$PINEY_HOME/data/<stem>-<size>/`, as the
    // launcher makes it before a game.
    match piney_build::image_data(&disc) {
        Ok(made) => println!("port data {}", if made { "made" } else { "already there" }),
        Err(e) => panic!("port data: {e}"),
    }
    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    // A card counts as in the slot when its folder is there.
    let card = out.join("card");
    std::fs::create_dir_all(&card).expect("card folder");
    let mut session = Session::after_logos(disc.clone(), archive.clone(), true, Some(card), true, 0, None)
        .unwrap_or_else(|e| panic!("boot: {e}"));
    let mut assets = Assets::new(archive);
    let mut canvas: Option<Canvas> = None;
    let mut pad = Pad::default();
    let mut last_title = String::new();
    let started = std::time::Instant::now();
    let (mut step_time, mut draw_time) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    for n in 0..frames {
        // On the title, ○ and Up in turn until the cursor is on New Game
        // (with a card in, it starts on Load), then ✕; elsewhere ✕.
        let mut raw = Raw::default();
        let status = session.title();
        let on_title = status.contains(" - Title - ");
        let at_new_game = status.contains("cursor 0");
        let pulse = n % 20;
        raw.buttons = match (on_title, at_new_game, pulse, (n / 20) % 2) {
            (_, _, 2.., _) => Buttons::NONE,
            (true, false, _, 0) => Buttons::CIRCLE,
            (true, false, _, _) => Buttons::UP,
            _ => Buttons::CROSS,
        };
        pad.read(&raw);
        let t0 = std::time::Instant::now();
        let frame = session.step(&pad);
        let t1 = std::time::Instant::now();
        let _ = session.take_events();
        assets.set_overlay(session.archive());
        let (w, h) = (usize::from(frame.width), usize::from(frame.height));
        let c = match &mut canvas {
            Some(c) if c.w == w && c.h == h => {
                c.next_frame(frame.clear);
                c
            }
            _ => canvas.insert(Canvas::new(w, h, frame.clear)),
        };
        c.draw(&frame, &mut assets);
        step_time += t1 - t0;
        draw_time += t1.elapsed();
        let title = session.title();
        if n % 60 == 0 || title.split(" - ").next() != last_title.split(" - ").next() {
            println!(
                "{n:6} rate {} step {:.1} ms draw {:.1} ms (a frame, since the last line) {title}",
                session.frame_rate(),
                step_time.as_secs_f64() * 1000.0 / 60.0,
                draw_time.as_secs_f64() * 1000.0 / 60.0
            );
            (step_time, draw_time) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
            last_title = title;
        }
        if n % every == 0 {
            let path = out.join(format!("{n:06}.png"));
            std::fs::write(&path, soft::png(c.w as u32, c.h as u32, &c.rgba())).expect("png");
        }
    }
    let secs = started.elapsed().as_secs_f64();
    println!("{frames} frames in {secs:.1} s ({:.1} a second)", f64::from(frames) / secs);
}
