//! switch-step's HD textures checked on a Mac: a new game logged straight
//! in to Mac Anu (`Session::new_game_in_town`; `FIELD=N` story area N's
//! field), each frame batched and drawn by switch-step's own `gl_draw`
//! into Mesa's OSMesa at the Switch's 1280 x 720, with `hd::Loader` on an
//! unpacked PCSX2 pack. Kite walks forward from `WALK` on. Every `EVERY`
//! frames: `NNNNNN_hd.png` and, drawn by a renderer without HD,
//! `NNNNNN_plain.png`; then the frame's textures, each named or not,
//! replaced or not. At the end the frame is drawn again until the loader
//! has nothing left, and the textures still not replaced are listed.
//! `FULL=1` keeps the pack's size (the `hdfull` flag); `WIDE=1` draws The
//! World wide.
//!
//! LIBRARY_PATH=/opt/homebrew/lib PINEY_HOME=DIR cargo run -p switch-step \
//!     --features osmesa --example hd_probe --release -- DISC.iso PACK_DIR OUT_DIR [FRAMES] [EVERY] [WALK]
#![allow(unsafe_code)]

#[path = "../src/gl_draw.rs"]
mod gl_draw;
#[path = "../src/hd.rs"]
mod hd;

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_desktop::soft::batch::Src;
use piney_desktop::soft::{self, Assets};
use piney_game::{Mode, Session};
use piney_input::{Pad, Raw};

/// Nanoseconds spent naming textures (`hd::name`, on the drawing thread
/// as `Assets` decodes them).
static NAME_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn timed_name(psm: u8, tw: u8, th: u8, px: &[u8], c: &[[u8; 4]]) -> Option<piney_desktop::soft::Ps2Name> {
    let t = std::time::Instant::now();
    let n = hd::name(psm, tw, th, px, c);
    NAME_NS.fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    n
}

const W: usize = 1280;
const H: usize = 720;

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
        img[y * W * 4..(y + 1) * W * 4].copy_from_slice(&screen[(H - 1 - y) * W * 4..(H - y) * W * 4]);
    }
    for px in img.chunks_exact_mut(4) {
        px[3] = 255;
    }
    img
}

fn name_str(n: piney_desktop::soft::Ps2Name) -> String {
    format!("{:x}-{:x}-{:08x}", n.0, n.1, n.2 | 1 << 14)
}

/// The batch's textures: each one's name and whether it is drawn HD.
fn report(n: u32, b: &soft::batch::Batch, gl: &gl_draw::Renderer, all: bool) {
    let (mut named, mut hd_on, mut unnamed, mut region) = (0, 0, 0, 0);
    for (key, opaque, source) in &b.textures {
        let (kind, name) = match &source.src {
            Src::Image(i) => ("ccs", i.ps2_name()),
            Src::Upload(u) => ("upload", gl_draw::upload_name(u)),
        };
        let replaced = gl.hd_replaced(*key) == Some(true);
        if source.region.is_some() {
            region += 1;
        } else if name.is_none() {
            unnamed += 1;
        } else {
            named += 1;
        }
        if replaced {
            hd_on += 1;
        }
        if all || !replaced {
            println!(
                "  {n:5} {key:016x} {kind:6} opaque {opaque:5} region {:?} name {} hd {replaced}",
                source.region,
                name.map_or("-".to_string(), name_str)
            );
        }
    }
    println!(
        "{n:5} textures {}: named {named}, drawn HD {hd_on}, unnamed {unnamed}, region pieces {region}; asked {} replaced {} not in the pack {}",
        b.textures.len(),
        gl.hd_counts.asked,
        gl.hd_counts.replaced,
        gl.hd.as_ref().map_or(0, |h| h.missing())
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: hd_probe DISC.iso PACK_DIR OUT_DIR [FRAMES] [EVERY] [WALK]";
    let disc = PathBuf::from(args.next().expect(usage));
    let pack = PathBuf::from(args.next().expect(usage));
    let out = PathBuf::from(args.next().expect(usage));
    let frames: u32 = args.next().map_or(300, |n| n.parse().expect(usage));
    let every: u32 = args.next().map_or(100, |n| n.parse().expect(usage));
    let walk: u32 = args.next().map_or(150, |n| n.parse().expect(usage));
    std::fs::create_dir_all(&out).expect("output directory");
    // As switch-step's main: the volume registered, the port data made,
    // the tables read from it.
    let volume = Iso::open(&disc).and_then(|mut d| d.volume()).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    piney_build::use_disc(volume, &disc);
    piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));
    piney_data::store::use_disc(volume, disc.clone());

    let mut screen = vec![0u8; W * H * 4];
    // SAFETY: the buffer outlives the context's use of it (all of main).
    unsafe {
        let ctx = OSMesaCreateContextExt(0x1908, 32, 8, 0, std::ptr::null_mut());
        assert!(!ctx.is_null(), "OSMesa context");
        assert!(OSMesaMakeCurrent(ctx, screen.as_mut_ptr().cast(), 0x1401, W as i32, H as i32) != 0);
    }
    let width = (H as f32 * 4.0 / 3.0).round() as i32;
    let wide = std::env::var_os("WIDE").is_some().then_some((W as i32, H as i32));
    let view = gl_draw::Viewport { x: (W as i32 - width) / 2, y: 0, w: width, h: H as i32, wide };
    if wide.is_some() {
        let hud = 256.0 * (view.wide_scale().recip() - 1.0);
        piney_desktop::HUD_WIDE.store(f32::to_bits(hud), std::sync::atomic::Ordering::Relaxed);
    }

    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    let field: Option<i32> = std::env::var("FIELD").ok().map(|n| n.parse().expect("FIELD=N"));
    let mut session = match field {
        Some(n) => Session::new_game_in_field(disc.clone(), archive.clone(), None, n),
        None => Session::new_game_in_town(disc.clone(), archive.clone(), None),
    }
    .unwrap_or_else(|e| panic!("start: {e}"));
    let mut assets = Assets::new(archive.clone());
    let mut gl = gl_draw::Renderer::default();
    let scale = if std::env::var_os("FULL").is_some() { 0 } else { hd::SCALE };
    // NOHD=1: the same run with HD textures off, to time against.
    let hd_on = std::env::var_os("NOHD").is_none();
    if hd_on {
        gl.hd = hd::Loader::start_in(pack, scale);
        assert!(gl.hd.is_some(), "the loader");
        let _ = piney_desktop::soft::PS2_NAMER.set(timed_name);
    }
    let mut plain = gl_draw::Renderer::default();
    let mut pad = Pad::default();
    let mut last = None;
    for n in 0..frames {
        let ly = if n >= walk { 0 } else { 128 };
        pad.read(&Raw { analog: true, lx: 128, ly, rx: 128, ry: 128, ..Raw::default() });
        let frame = session.step(&pad);
        let _ = session.take_events();
        assets.set_overlay(session.archive());
        let gpu = gl.models_ready();
        let (name0, take0, rep0) = (NAME_NS.load(std::sync::atomic::Ordering::Relaxed), gl.hd_counts.take_secs, gl.hd_counts.replaced);
        let t0 = std::time::Instant::now();
        let b = soft::batch::batch_with(&frame, &mut assets, gpu);
        let batch_ms = t0.elapsed().as_secs_f64() * 1e3;
        gl.clip_frame = session.in_menus() && !session.in_scene();
        let t1 = std::time::Instant::now();
        gl.draw(&b, view);
        // SAFETY: the context is current.
        unsafe { glFinish() };
        let draw_ms = t1.elapsed().as_secs_f64() * 1e3;
        // TIMES=1: each frame's batch (naming in it) and draw (taking
        // replacements in it), in ms.
        if std::env::var_os("TIMES").is_some() {
            println!(
                "T {n:4} batch {batch_ms:7.2} (naming {:6.3}) draw {draw_ms:8.2} (taking HD {:6.3}, {} in) textures {}",
                (NAME_NS.load(std::sync::atomic::Ordering::Relaxed) - name0) as f64 / 1e6,
                (gl.hd_counts.take_secs - take0) * 1e3,
                gl.hd_counts.replaced - rep0,
                b.textures.len()
            );
        }
        if n % every == 0 || n + 1 == frames {
            std::fs::write(out.join(format!("{n:06}_hd.png")), soft::png(W as u32, H as u32, &flipped(&screen)))
                .expect("png");
            report(n, &b, &gl, false);
            plain.models_ready();
            plain.clip_frame = gl.clip_frame;
            plain.draw(&b, view);
            // SAFETY: as above.
            unsafe { glFinish() };
            std::fs::write(out.join(format!("{n:06}_plain.png")), soft::png(W as u32, H as u32, &flipped(&screen)))
                .expect("png");
            println!("{n:5} | {}", session.title());
        }
        drop(b);
        last = Some(frame);
    }
    // The last frame drawn again until the loader has had time for every
    // texture it was asked for.
    let frame = last.expect("a frame");
    if !hd_on {
        return;
    }
    let mut quiet = 0;
    for k in 0..2000 {
        let before = gl.hd_counts.replaced;
        let b = soft::batch::batch_with(&frame, &mut assets, gl.models_ready());
        gl.draw(&b, view);
        // SAFETY: as above.
        unsafe { glFinish() };
        if gl.hd_counts.replaced == before {
            quiet += 1;
            std::thread::sleep(std::time::Duration::from_millis(1000));
        } else {
            quiet = 0;
        }
        if quiet > 3 {
            std::fs::write(out.join("final_hd.png"), soft::png(W as u32, H as u32, &flipped(&screen))).expect("png");
            println!("settled after {k} more draws");
            report(frames, &b, &gl, true);
            break;
        }
    }
}
