//! Which of the effects vita-step does not draw yet each scene uses:
//! commands textured from the frame (by kind), shadow passes, and fog
//! (prims' and models' constant fog, models' depth fog), counted over a
//! run of the town walk, the opening cutscene or the title from power-on.
//!
//! cargo run -p vita-step --example effects_probe --release -- DISC.iso [FRAMES] [town|opening|title|field:N]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_draw::{Cmd, TexRef};
use piney_game::{Mode, Session};
use piney_input::{Pad, Raw};

fn frame_kind(t: &TexRef) -> Option<&'static str> {
    Some(match t {
        TexRef::FrameBuffer { .. } => "FrameBuffer",
        TexRef::PreviousFrame => "PreviousFrame",
        TexRef::ScaledFrame { .. } => "ScaledFrame",
        TexRef::SampledFrame { .. } => "SampledFrame",
        _ => return None,
    })
}

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: effects_probe DISC.iso [FRAMES] [town|opening|title|field:N]";
    let disc = PathBuf::from(args.next().expect(usage));
    let frames: u32 = args.next().map_or(1200, |n| n.parse().expect(usage));
    let scene = args.next().unwrap_or_else(|| "town".into());
    piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));
    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    let card = std::env::temp_dir().join("effects-probe-card");
    std::fs::create_dir_all(&card).expect("card");
    let mut session = match scene.as_str() {
        "opening" => Session::new_game_opening(disc.clone(), archive, None),
        "title" => Session::after_logos(disc.clone(), archive, true, Some(card), true, 0, None),
        f if f.starts_with("field:") => {
            let n = f[6..].parse().expect(usage);
            Session::new_game_in_field(disc.clone(), archive, None, n)
        }
        _ => Session::new_game_in_town(disc.clone(), archive, None),
    }
    .unwrap_or_else(|e| panic!("start: {e}"));
    let mut pad = Pad::default();
    // name -> (frames that had it, commands in all)
    let mut seen: BTreeMap<String, (u32, u64)> = BTreeMap::new();
    let mut first: BTreeMap<String, (u32, String)> = BTreeMap::new();
    for n in 1..=frames {
        let ly = if scene == "town" || scene.starts_with("field:") { 0 } else { 128 };
        // The title: START now and then, to go on into New Game.
        let start = scene == "title" && n % 240 == 0;
        let buttons = piney_input::Buttons(if start { 0x0800 } else { 0 });
        pad.read(&Raw { analog: true, lx: 128, ly, rx: 128, ry: 128, buttons, ..Raw::default() });
        let frame = session.step(&pad);
        let _ = session.take_events();
        let mut here: BTreeMap<String, u64> = BTreeMap::new();
        for c in &frame.cmds {
            let mut note = |k: String| *here.entry(k).or_default() += 1;
            match c {
                Cmd::Prim(p) => {
                    if let Some(k) = p.state.texture.as_ref().and_then(|t| frame_kind(&t.tex)) {
                        note(format!("prim from {k}"));
                    }
                    if p.state.fog.is_some() {
                        note("prim fog".into());
                    }
                }
                Cmd::Model(m) => {
                    if let Some(k) = m.edits.as_ref().and_then(|e| e.tex.as_ref()).and_then(frame_kind) {
                        note(format!("model from {k}"));
                    }
                    if m.fog.is_some() {
                        note("model fog".into());
                    }
                    if let Some(f) = m.depth_fog {
                        note("model depth fog".into());
                        if std::env::var_os("FOG").is_some() && n % 300 == 0 {
                            println!("frame {n}: depth fog a {} b {} min {} max {} colour {:?}", f.a, f.b, f.min, f.max, f.colour);
                        }
                    }
                }
                Cmd::Shadow(_) => note("shadow pass".into()),
            }
        }
        for (k, c) in here {
            let e = seen.entry(k.clone()).or_default();
            e.0 += 1;
            e.1 += c;
            first.entry(k).or_insert_with(|| (n, session.title()));
        }
    }
    println!("{frames} frames of {scene}:");
    for (k, (f, c)) in &seen {
        let (n, at) = &first[k];
        println!("  {k:<24} {f:>5} frames, {c:>7} commands; first at frame {n} ({at})");
    }
}
