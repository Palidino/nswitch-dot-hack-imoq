//! The Vita's GPU path in The World, checked on a PC: a new game logged
//! straight in to Mac Anu (`Session::new_game_in_town`), each frame batched
//! (`piney_desktop::soft::batch`) and drawn by `gl_draw` - the file the Vita
//! builds - into Mesa's OSMesa at the Vita's 960 x 544, and every `EVERY`
//! frames written beside the desktop's own wgpu renderer's picture of the
//! same frame (`piney_gs::Gs`, the reference): `NNNNNN_gl.png`,
//! `NNNNNN_ref.png`. Kite walks forward from `WALK` on, so the town's
//! people come into view. `OPENING=1` starts in the opening cutscene,
//! `FIELD=N` in story area N's field (`Session::new_game_in_field`);
//! `PADS=file` replays pad reports a frame a line (`buttons analog lx ly
//! rx ry`, as piney-game's `record_story_4_stream_3` writes them).
//! `TAP=K` presses cross every K frames (through a cutscene's lines);
//! `SPARSE=1` draws only the frames written (and the one before each);
//! `STORY=N` starts at story event N (`Session::at_story_event`); `QUICK=1`
//! writes only `NNNNNN_gpu.png`; `STREAMS=1` starts at event 4's streams
//! (`Session::event_4_streams`). `NOSPLIT=1` draws without
//! `soft::batch::Split`.
//!
//! LIBRARY_PATH=/opt/homebrew/lib PINEY_HOME=DIR cargo run -p vita-step \
//!     --features osmesa --example field_probe --release -- DISC.iso OUT_DIR [FRAMES] [EVERY] [WALK]
#![allow(unsafe_code)]

#[path = "../src/check.rs"]
mod check;
#[path = "../src/gl_draw.rs"]
mod gl_draw;

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_desktop::soft::{self, Assets};
use piney_game::{Mode, Session};
use piney_input::{Pad, Raw};

const W: usize = 960;
const H: usize = 544;

#[link(name = "OSMesa")]
unsafe extern "C" {
    fn OSMesaCreateContextExt(format: u32, depth: i32, stencil: i32, accum: i32, share: *mut c_void) -> *mut c_void;
    fn OSMesaMakeCurrent(ctx: *mut c_void, buf: *mut c_void, ty: u32, w: i32, h: i32) -> u8;
    fn glFinish();
}

/// OSMesa's picture top row first, opaque.
fn flipped(screen: &[u8]) -> Vec<u8> {
    let mut img = vec![0u8; W * H * 4];
    for y in 0..H {
        // OSMesa's rows run bottom up.
        img[y * W * 4..(y + 1) * W * 4].copy_from_slice(&screen[(H - 1 - y) * W * 4..(H - y) * W * 4]);
    }
    for px in img.chunks_exact_mut(4) {
        px[3] = 255;
    }
    img
}

/// The disc's archive, as `Assets` keeps it.
fn archive_ref(_assets: &Assets) -> &'static Archive {
    ARCHIVE.get().expect("archive")
}

static ARCHIVE: std::sync::OnceLock<Arc<Archive>> = std::sync::OnceLock::new();

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: field_probe DISC.iso OUT_DIR [FRAMES] [EVERY] [WALK]";
    let disc = PathBuf::from(args.next().expect(usage));
    let out = PathBuf::from(args.next().expect(usage));
    let frames: u32 = args.next().map_or(600, |n| n.parse().expect(usage));
    let every: u32 = args.next().map_or(100, |n| n.parse().expect(usage));
    let walk: u32 = args.next().map_or(200, |n| n.parse().expect(usage));
    std::fs::create_dir_all(&out).expect("output directory");
    // NOSPLIT=1: model draws whose alpha test can fail drawn whole, as
    // before `soft::batch::Split`.
    if std::env::var_os("NOSPLIT").is_some() {
        piney_desktop::soft::batch::OPAQUE_SPLIT.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));

    let mut screen = vec![0u8; W * H * 4];
    // SAFETY: the buffer outlives the context's use of it (all of main).
    unsafe {
        let ctx = OSMesaCreateContextExt(0x1908, 32, 8, 0, std::ptr::null_mut());
        assert!(!ctx.is_null(), "OSMesa context");
        assert!(OSMesaMakeCurrent(ctx, screen.as_mut_ptr().cast(), 0x1401, W as i32, H as i32) != 0);
    }
    let width = (H as f32 * 4.0 / 3.0).round() as i32;
    // WIDE=1: vita-step's widescreen view of The World.
    let wide = std::env::var_os("WIDE").is_some().then_some((W as i32, H as i32));
    let view = gl_draw::Viewport { x: (W as i32 - width) / 2, y: 0, w: width, h: H as i32, wide };
    if wide.is_some() {
        let hud = 256.0 * (view.wide_scale().recip() - 1.0);
        piney_desktop::HUD_WIDE.store(f32::to_bits(hud), std::sync::atomic::Ordering::Relaxed);
    }

    // The shadow volumes for the GPU as well as the reference's.
    // SHADOWSKIP=N: parts of the shadow pass left out (gl_draw::shadow_skip).
    if let Some(n) = std::env::var("SHADOWSKIP").ok().and_then(|n| n.parse().ok()) {
        gl_draw::shadow_skip(n);
    }
    // NOSHADOWS=1: none drawn.
    piney_desktop::GPU_SHADOWS.store(std::env::var_os("NOSHADOWS").is_none(), std::sync::atomic::Ordering::Relaxed);
    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    let _ = ARCHIVE.set(archive.clone());
    if std::env::var_os("NOREADS").is_some() {
        piney_desktop::soft::batch::DRAW_FRAME_READS.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    let field: Option<i32> = std::env::var("FIELD").ok().map(|n| n.parse().expect("FIELD=N"));
    let story: Option<i32> = std::env::var("STORY").ok().map(|n| n.parse().expect("STORY=N"));
    let mut session = match field {
        Some(n) => Session::new_game_in_field(disc.clone(), archive.clone(), None, n),
        None if std::env::var_os("STREAMS").is_some() => Session::event_4_streams(disc.clone(), archive.clone(), None),
        None if story.is_some() => Session::at_story_event(disc.clone(), archive.clone(), None, story.unwrap_or(0)),
        None if std::env::var_os("OPENING").is_some() => Session::new_game_opening(disc.clone(), archive.clone(), None),
        None => Session::new_game_in_town(disc.clone(), archive.clone(), None),
    }
    .unwrap_or_else(|e| panic!("start: {e}"));
    let mut assets = Assets::new(archive.clone());
    let mut gl = gl_draw::Renderer::default();
    let mut gs = piney_gs::Gs::headless(piney_gs::Assets::new(archive)).unwrap_or_else(|e| panic!("wgpu: {e}"));
    let mut pad = Pad::default();
    // PADS=file: each frame's pad report from a file (one a line, `buttons
    // analog lx ly rx ry`; piney-game's `record_story_4_stream_3` writes one).
    let pads: Vec<Raw> = std::env::var("PADS")
        .ok()
        .map(|p| {
            std::fs::read_to_string(p)
                .unwrap()
                .lines()
                .map(|l| {
                    let v: Vec<u32> = l.split(' ').map(|x| x.parse().unwrap()).collect();
                    Raw {
                        buttons: piney_input::Buttons(v[0]),
                        analog: v[1] != 0,
                        lx: v[2] as u8,
                        ly: v[3] as u8,
                        rx: v[4] as u8,
                        ry: v[5] as u8,
                        ..Raw::default()
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let (mut skipped, mut tris) = (0usize, 0usize);
    let (mut step_t, mut batch_t) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    for n in 0..frames {
        // The left stick pushed up (forward) from `walk` on.
        let ly = if n >= walk { 0 } else { 128 };
        // TAP=K: cross pressed for a frame every K frames (a cutscene's
        // lines go on).
        let tap = std::env::var("TAP").ok().and_then(|k| k.parse::<u32>().ok()).is_some_and(|k| n % k == k - 1);
        let buttons = if tap { piney_input::Buttons::CROSS } else { piney_input::Buttons::NONE };
        match pads.get(n as usize) {
            Some(r) => pad.read(r),
            None => pad.read(&Raw { analog: true, lx: 128, ly, rx: 128, ry: 128, buttons, ..Raw::default() }),
        }
        let t0 = std::time::Instant::now();
        let frame = session.step(&pad);
        step_t += t0.elapsed();
        let _ = session.take_events();
        assets.set_overlay(session.archive());
        // WHY=N: on frame N, each model with its mmats, morph
        // targets and EE edits (what keeps a model off the GPU path).
        if std::env::var("WHY").ok().and_then(|c| c.parse::<u32>().ok()).is_some_and(|w| n == w || n == w + 1) {
            for c in &frame.cmds {
                if let piney_draw::Cmd::Prim(p) = c {
                    let tex = p.state.texture.as_ref().map(|t| match &t.tex {
                        piney_draw::TexRef::Ccs { file, .. } => format!("ccs {file}"),
                        piney_draw::TexRef::Upload(_) => "upload".to_string(),
                        other => format!("{other:?}"),
                    });
                    println!("WHY{n} prim {:?} blend {:?} tex {:?}", p.kind, p.state.blend, tex);
                }
                if let piney_draw::Cmd::Shadow(p) = c {
                    println!("WHY{n} shadow pass: {} volumes", p.groups.iter().map(|g| g.volumes.len()).sum::<usize>());
                }
                if let piney_draw::Cmd::Model(m) = c {
                    let edits = m.edits.as_ref().map(|e| {
                        use std::hash::{Hash, Hasher};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        (&e.z, &e.rgb).hash(&mut h);
                        (e.z.len(), e.rgb.len(), e.st.len(), e.tex.is_some(), h.finish() & 0xffff)
                    });
                    println!(
                        "WHY{n} {} {} morph {} edits {:?} nodes {} mmats {}",
                        m.file,
                        m.model,
                        m.morph.len(),
                        edits,
                        m.nodes.len(),
                        m.mmats.len()
                    );
                }
            }
        }
        // CHECK=N: vita-step's on-console shader check on frame N.
        if std::env::var("CHECK").ok().and_then(|c| c.parse::<u32>().ok()) == Some(n) {
            gl.models_ready();
            check::gpu_check(&frame, &mut assets, &mut gl, view);
        }
        // SPARSE=1: only the frames written and the one before each drawn
        // (OSMesa takes seconds a frame).
        if std::env::var_os("SPARSE").is_some() && n % every != 0 && (n + 1) % every != 0 {
            continue;
        }
        // The models left to the GPU (`batch_with`), as the Vita draws them.
        let t1 = std::time::Instant::now();
        let gpu = gl.models_ready();
        let b = soft::batch::batch_with(&frame, &mut assets, gpu);
        batch_t += t1.elapsed();
        gl.clip_frame = session.in_menus() && !session.in_scene();
        skipped += b.skipped;
        tris += b.verts.len() / 3;
        gl.draw(&b, view);
        // SAFETY: the context is current.
        unsafe { glFinish() };
        if n % every == 0 {
            let gpu_img = flipped(&screen);
            std::fs::write(out.join(format!("{n:06}_gpu.png")), soft::png(W as u32, H as u32, &gpu_img)).expect("png");
            // QUICK=1: only the GPU path's picture.
            if std::env::var_os("QUICK").is_some() {
                println!("{n:5} | {}", session.title());
                continue;
            }
            let meshes = b.meshes.len();
            drop(b);
            // The same frame with every model on the CPU, for comparison.
            let cpu = soft::batch::batch(&frame, &mut assets);
            gl.draw(&cpu, view);
            // SAFETY: the context is current.
            unsafe { glFinish() };
            let cpu_img = flipped(&screen);
            let differ = cpu_img
                .chunks_exact(4)
                .zip(gpu_img.chunks_exact(4))
                .filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 24))
                .count();
            println!(
                "      GPU meshes {meshes} (on GPU: {} meshes, {} KB); pixels off by more than 24 from the CPU batch's: {differ} of {}",
                gl.mesh_count(),
                gl.mesh_bytes() >> 10,
                W * H
            );
            // Each drawn mmat's triangles as the file lists them, beside the
            // strips its flags make, and the prims' share of the batch.
            let (mut listed, mut strips, mut prims) = (0usize, 0usize, 0usize);
            for c in &frame.cmds {
                match c {
                    piney_draw::Cmd::Model(m) => {
                        let Ok(bytes) = session.archive().map_or_else(
                            || archive_ref(&assets).inflate_named(&m.file),
                            |o| o.inflate_named(&m.file).or_else(|_| archive_ref(&assets).inflate_named(&m.file)),
                        ) else {
                            continue;
                        };
                        let Ok(ccs) = piney_data::ccs::Ccs::parse(bytes) else { continue };
                        let Ok(models) = piney_data::model::models(&ccs) else { continue };
                        let Some(model) = models.iter().find(|x| x.object == m.model) else { continue };
                        for d in &m.mmats {
                            if let Some(mm) = model.mmats.get(d.index as usize) {
                                listed += mm.triangles.len();
                                strips += piney_data::model::strip_triangles(&mm.flags).len();
                            }
                        }
                    }
                    piney_draw::Cmd::Prim(p) => prims += p.verts.len(),
                    piney_draw::Cmd::Shadow(_) => {}
                }
            }
            println!("      models' triangles listed {listed}, from strips {strips}; prim vertices {prims}; CPU batch {}", cpu.verts.len() / 3);
            std::fs::write(out.join(format!("{n:06}_gl.png")), soft::png(W as u32, H as u32, &cpu_img)).expect("png");
            gs.set_overlay(Mode::archive(&session));
            gs.render(&frame);
            let (rw, rh) = gs.target_size();
            std::fs::write(out.join(format!("{n:06}_ref.png")), piney_gs::png::encode(rw, rh, &gs.read_back()))
                .expect("png");
            println!("      shadow volumes {} draws {} vertices {} passes {} groups {}", gl.shadows.volumes, gl.shadows.draws, gl.shadows.vertices, gl.shadows.passes, gl.shadows.groups);
            println!(
                "{n:5} step {:.2} ms batch {:.2} ms, {} tris, {} skipped a frame | {}",
                step_t.as_secs_f64() * 1000.0 / f64::from(every),
                batch_t.as_secs_f64() * 1000.0 / f64::from(every),
                tris / every as usize,
                skipped / every as usize,
                session.title()
            );
            (skipped, tris) = (0, 0);
            (step_t, batch_t) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
        }
    }
}
