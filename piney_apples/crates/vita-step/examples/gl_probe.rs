//! The Vita's GPU path checked on a PC: the same `Session` and scripted pad
//! as `new_game_probe`, each frame turned into a batch
//! (`piney_desktop::soft::batch`) and drawn by `gl_draw` - the very file the
//! Vita builds - into Mesa's software OSMesa at the Vita's 960 x 544. Every
//! `EVERY` frames the GL picture and the CPU GS's picture of the same frame
//! are written side by side, for comparison.
//! `WIDE=1`: drawn as vita-step draws the title, wide, models on the GPU
//! (so `piney_desktop::wide_fit` applies). `EACH_MODEL=N,M`: on those
//! frames each model object alone, `N_model_ID.png` (to tell a scene's
//! background from its foreground).
//!
//! PINEY_HOME=DIR cargo run -p vita-step --features osmesa --example gl_probe --release -- \
//!     DISC.iso OUT_DIR [FRAMES] [EVERY]
#![allow(unsafe_code)]

#[path = "../src/gl_draw.rs"]
mod gl_draw;

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_desktop::soft::{self, Assets, Canvas};
use piney_game::{Mode, Session};
use piney_input::{Buttons, Pad, Raw};

const W: usize = 960;
const H: usize = 544;

#[link(name = "OSMesa")]
unsafe extern "C" {
    fn OSMesaCreateContextExt(format: u32, depth: i32, stencil: i32, accum: i32, share: *mut c_void) -> *mut c_void;
    fn OSMesaMakeCurrent(ctx: *mut c_void, buf: *mut c_void, ty: u32, w: i32, h: i32) -> u8;
    fn glFinish();
}

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: gl_probe DISC.iso OUT_DIR [FRAMES] [EVERY]";
    let disc = PathBuf::from(args.next().expect(usage));
    let out = PathBuf::from(args.next().expect(usage));
    let frames: u32 = args.next().map_or(3000, |n| n.parse().expect(usage));
    let every: u32 = args.next().map_or(250, |n| n.parse().expect(usage));
    std::fs::create_dir_all(&out).expect("output directory");
    piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));

    let mut screen = vec![0u8; W * H * 4];
    // SAFETY: the buffer outlives the context's use of it (all of main).
    unsafe {
        let ctx = OSMesaCreateContextExt(0x1908, 32, 0, 0, std::ptr::null_mut());
        assert!(!ctx.is_null(), "OSMesa context");
        assert!(OSMesaMakeCurrent(ctx, screen.as_mut_ptr().cast(), 0x1401, W as i32, H as i32) != 0);
    }
    let width = (H as f32 * 4.0 / 3.0).round() as i32;
    let wide = std::env::var_os("WIDE").is_some();
    let view =
        gl_draw::Viewport { x: (W as i32 - width) / 2, y: 0, w: width, h: H as i32, wide: wide.then_some((W as i32, H as i32)) };

    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    let card = out.join("card");
    std::fs::create_dir_all(&card).expect("card folder");
    let mut session = Session::after_logos(disc.clone(), archive.clone(), true, Some(card), true, 0, None)
        .unwrap_or_else(|e| panic!("boot: {e}"));
    let mut assets = Assets::new(archive.clone());
    let mut cpu_assets = Assets::new(archive);
    let mut gl = gl_draw::Renderer::default();
    let mut pad = Pad::default();
    let (mut batch_t, mut gl_t) = (Duration::ZERO, Duration::ZERO);
    let (mut tris, mut draws, mut skipped) = (0usize, 0usize, 0usize);
    for n in 0..frames {
        let status = session.title();
        let on_title = status.contains(" - Title - ");
        let at_new_game = status.contains("cursor 0");
        let mut raw = Raw::default();
        // SKIP=1: a stream (the boot movie after New Game) skipped with
        // START; SPARSE=1: only the frames written drawn.
        let skip = std::env::var_os("SKIP").is_some() && status.starts_with("desktop") && status.contains(" stream ");
        raw.buttons = match (on_title, at_new_game, n % 20, (n / 20) % 2) {
            (_, _, 0..2, _) if skip => Buttons::START,
            (_, _, 2.., _) => Buttons::NONE,
            (true, false, _, 0) => Buttons::CIRCLE,
            (true, false, _, _) => Buttons::UP,
            _ => Buttons::CROSS,
        };
        pad.read(&raw);
        let frame = session.step(&pad);
        let _ = session.take_events();
        if std::env::var("DUMP_FRAME").ok().and_then(|v| v.parse::<u32>().ok()) == Some(n) {
            for (i, c) in frame.cmds.iter().enumerate() {
                match c {
                    piney_draw::Cmd::Prim(p) => {
                        let (x0, x1) = p.verts.iter().fold((f32::MAX, f32::MIN), |a, v| (a.0.min(v.x), a.1.max(v.x)));
                        let (y0, y1) = p.verts.iter().fold((f32::MAX, f32::MIN), |a, v| (a.0.min(v.y), a.1.max(v.y)));
                        let z = p.verts.first().map_or(0, |v| v.z);
                        let rgba = p.verts.last().map(|v| v.rgba.0);
                        println!(
                            "{i:3} prim {:?} n{} x{x0:.0}-{x1:.0} y{y0:.0}-{y1:.0} z{z} rgba{rgba:?} tex {:?} blend {:?} at {:?} depth {:?}",
                            p.kind,
                            p.verts.len(),
                            p.state.texture.as_ref().map(|t| (&t.tex, t.func, t.use_alpha)),
                            p.state.blend,
                            p.state.alpha_test,
                            p.state.depth
                        );
                    }
                    piney_draw::Cmd::Model(m) => println!(
                        "{i:3} model {} {} blend {:?} at {:?} depth {:?} tex {:?}",
                        m.file, m.model, m.state.blend, m.state.alpha_test, m.state.depth, (m.tex.func, m.tex.use_alpha)
                    ),
                    piney_draw::Cmd::Shadow(_) => println!("{i:3} shadow"),
                }
            }
        }
        assets.set_overlay(session.archive());
        if std::env::var("EACH_MODEL").ok().is_some_and(|v| v.split(',').any(|x| x.parse::<u32>().ok() == Some(n))) {
            let mut ids: Vec<u32> = frame
                .cmds
                .iter()
                .filter_map(|c| match c {
                    piney_draw::Cmd::Model(m) => Some(m.model),
                    _ => None,
                })
                .collect();
            ids.sort();
            ids.dedup();
            for id in ids {
                let mut f = frame.clone();
                f.cmds.retain(|c| matches!(c, piney_draw::Cmd::Model(m) if m.model == id));
                let b = soft::batch::batch(&f, &mut assets);
                gl.draw(&b, view);
                // SAFETY: the context is current.
                unsafe { glFinish() };
                let mut img = vec![0u8; W * H * 4];
                for y in 0..H {
                    // OSMesa's rows run bottom up.
                    img[y * W * 4..(y + 1) * W * 4].copy_from_slice(&screen[(H - 1 - y) * W * 4..(H - y) * W * 4]);
                }
                for px in img.chunks_exact_mut(4) {
                    px[3] = 255;
                }
                std::fs::write(out.join(format!("{n}_model_{id}.png")), soft::png(W as u32, H as u32, &img)).expect("png");
            }
        }
        if std::env::var("DIFF_FRAME").ok().and_then(|v| v.parse::<u32>().ok()) == Some(n) {
            diff_prefixes(&frame, &mut assets, &screen, &mut gl, &out);
        }
        if std::env::var_os("SPARSE").is_some() && n % every != 0 {
            continue;
        }
        let t0 = Instant::now();
        let b = if wide {
            let gpu = gl.models_ready();
            soft::batch::batch_with(&frame, &mut assets, gpu)
        } else {
            soft::batch::batch(&frame, &mut assets)
        };
        let t1 = Instant::now();
        gl.draw(&b, view);
        // SAFETY: the context is current.
        unsafe { glFinish() };
        batch_t += t1 - t0;
        gl_t += t1.elapsed();
        tris += b.verts.len() / 3;
        draws += b.draws.len();
        skipped += b.skipped;
        if n % 60 == 0 {
            println!(
                "{n:6} batch {:.2} ms gl {:.1} ms, {} tris {} draws {} skipped {} textures a frame | {status}",
                batch_t.as_secs_f64() * 1000.0 / 60.0,
                gl_t.as_secs_f64() * 1000.0 / 60.0,
                tris / 60,
                draws / 60,
                skipped / 60,
                gl.texture_count()
            );
            (batch_t, gl_t, tris, draws, skipped) = (Duration::ZERO, Duration::ZERO, 0, 0, 0);
        }
        if n % every == 0 {
            // The CPU GS's picture of the same frame, beside the GL one.
            cpu_assets.set_overlay(session.archive());
            let mut c = Canvas::new(usize::from(frame.width), usize::from(frame.height), frame.clear);
            c.draw(&frame, &mut cpu_assets);
            let cpu = c.rgba();
            let (cw, ch) = (c.w, c.h);
            let out_w = W + cw;
            let out_h = H.max(ch);
            let mut img = vec![0u8; out_w * out_h * 4];
            for y in 0..H {
                // OSMesa's rows run bottom up.
                let src = &screen[(H - 1 - y) * W * 4..(H - y) * W * 4];
                img[y * out_w * 4..y * out_w * 4 + W * 4].copy_from_slice(src);
            }
            for y in 0..ch {
                let at = (y * out_w + W) * 4;
                img[at..at + cw * 4].copy_from_slice(&cpu[y * cw * 4..(y + 1) * cw * 4]);
            }
            for px in img.chunks_exact_mut(4) {
                px[3] = 255;
            }
            let path = out.join(format!("{n:06}.png"));
            std::fs::write(&path, soft::png(out_w as u32, out_h as u32, &img)).expect("png");
        }
    }
}

/// The first `k` commands of `frame` drawn both ways at the frame's own
/// size, for every `k`: how far apart the pictures are (mean absolute
/// difference of RGB, 0-255), and both pictures where the gap jumps.
fn diff_prefixes(
    frame: &piney_draw::Frame,
    assets: &mut Assets,
    screen: &[u8],
    gl: &mut gl_draw::Renderer,
    out: &std::path::Path,
) {
    let (fw, fh) = (usize::from(frame.width), usize::from(frame.height));
    let view = gl_draw::Viewport { x: 0, y: (H - fh) as i32, w: fw as i32, h: fh as i32, wide: None };
    let mut last = 0.0;
    for k in 1..=frame.cmds.len() {
        let mut f = frame.clone();
        f.cmds.truncate(k);
        let b = soft::batch::batch(&f, assets);
        gl.draw(&b, view);
        // SAFETY: the context is current.
        unsafe { glFinish() };
        let mut c = Canvas::new(fw, fh, f.clear);
        c.draw(&f, assets);
        let cpu = c.rgba();
        let mut sum = 0u64;
        let mut gpu = vec![0u8; fw * fh * 4];
        for y in 0..fh {
            // The view's top row is the buffer's row H - 1.
            let row = H - 1 - y;
            gpu[y * fw * 4..(y + 1) * fw * 4].copy_from_slice(&screen[row * W * 4..row * W * 4 + fw * 4]);
            for x in 0..fw {
                for ch in 0..3 {
                    let i = (y * fw + x) * 4 + ch;
                    sum += u64::from(gpu[i].abs_diff(cpu[i]));
                }
            }
        }
        let mean = sum as f64 / (fw * fh * 3) as f64;
        let cmd = match &f.cmds[k - 1] {
            piney_draw::Cmd::Prim(p) => format!("prim {:?}", p.kind),
            piney_draw::Cmd::Model(m) => format!("model {} {}", m.file, m.model),
            piney_draw::Cmd::Shadow(_) => "shadow".into(),
        };
        println!("prefix {k:3} {cmd:24} diff {mean:6.2}");
        if mean - last > 3.0 {
            let mut img = vec![0u8; fw * 2 * fh * 4];
            for y in 0..fh {
                img[y * fw * 8..y * fw * 8 + fw * 4].copy_from_slice(&gpu[y * fw * 4..(y + 1) * fw * 4]);
                img[y * fw * 8 + fw * 4..(y + 1) * fw * 8].copy_from_slice(&cpu[y * fw * 4..(y + 1) * fw * 4]);
            }
            for px in img.chunks_exact_mut(4) {
                px[3] = 255;
            }
            std::fs::write(out.join(format!("prefix{k:03}.png")), soft::png((fw * 2) as u32, fh as u32, &img)).expect("png");
        }
        last = mean;
    }
}
