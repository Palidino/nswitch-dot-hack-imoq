//! Primitives textured from the picture (`soft::batch::FrameRead`) drawn by
//! `gl_draw` into OSMesa, against the CPU GS: a striped picture, then the
//! field menu's noise (`piney_desktop::noiz::Noiz`: rows of the picture so
//! far shifted sideways, the last frame's picture scaled up over it, the
//! picture inverted) for a few frames after one that keeps the picture; then the field's depth shades
//! (`Sampling::shade_own`, the picture resampled small) over the same
//! picture. Prints each frame's mean and largest difference and writes
//! both pictures side by side.
//!
//! LIBRARY_PATH=/opt/homebrew/lib cargo run -p vita-step --features osmesa \
//!     --example read_probe --release -- DISC.iso OUT_DIR
#![allow(unsafe_code)]

#[path = "../src/gl_draw.rs"]
mod gl_draw;

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_desktop::noiz::{Noiz, Sampling};
use piney_desktop::soft::{self, Assets, Canvas};
use piney_draw::{AlphaTest, Cmd, Depth, DrawState, Frame, Prim, PrimKind, Rgba, Scissor, Vertex, ZTest};

const W: usize = 960;
const H: usize = 544;

#[link(name = "OSMesa")]
unsafe extern "C" {
    fn OSMesaCreateContextExt(format: u32, depth: i32, stencil: i32, accum: i32, share: *mut c_void) -> *mut c_void;
    fn OSMesaMakeCurrent(ctx: *mut c_void, buf: *mut c_void, ty: u32, w: i32, h: i32) -> u8;
    fn glFinish();
}

fn vertex(x: f32, y: f32, z: u32, c: [u8; 3]) -> Vertex {
    Vertex { x, y, z, u: 0.0, v: 0.0, rgba: Rgba([c[0], c[1], c[2], 0x80]) }
}

/// Vertical stripes of colour, a gradient band across them, and depth
/// that falls from the bottom (near) to the top (far): every pixel's Z is
/// written, for the depth shades to test against.
fn picture() -> Vec<Cmd> {
    let state = DrawState {
        blend: None,
        alpha_test: AlphaTest::Off,
        depth: Depth { test: ZTest::Always, write: true },
        texture: None,
        scissor: Scissor::FULL,
        fog: None,
    };
    let mut cmds = Vec::new();
    for i in 0..16u8 {
        let x0 = f32::from(i) * 32.0;
        let c = [i * 16, 255 - i * 12, if i % 2 == 0 { 200 } else { 40 }];
        // Z from 2,000 at the top to 20,000 at the bottom (nearer).
        let verts = vec![
            vertex(x0, 0.0, 2000, c),
            vertex(x0 + 32.0, 0.0, 2000, c),
            vertex(x0, 448.0, 20000, c),
            vertex(x0 + 32.0, 448.0, 20000, c),
        ];
        cmds.push(Cmd::Prim(Prim { kind: PrimKind::Strip, gouraud: false, state: state.clone(), verts }));
    }
    let verts = vec![
        vertex(0.0, 180.0, 30000, [255, 0, 0]),
        vertex(512.0, 180.0, 30000, [0, 0, 255]),
        vertex(0.0, 260.0, 30000, [255, 255, 0]),
        vertex(512.0, 260.0, 30000, [0, 255, 255]),
    ];
    cmds.push(Cmd::Prim(Prim { kind: PrimKind::Strip, gouraud: true, state, verts }));
    cmds
}

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: read_probe DISC.iso OUT_DIR";
    let disc = PathBuf::from(args.next().expect(usage));
    let out = PathBuf::from(args.next().expect(usage));
    std::fs::create_dir_all(&out).expect("out dir");
    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    let mut assets = Assets::new(archive);
    let mut screen = vec![0u8; W * H * 4];
    // SAFETY: OSMesa draws into `screen`, which outlives the context.
    unsafe {
        let ctx = OSMesaCreateContextExt(0x1908, 32, 8, 0, std::ptr::null_mut());
        assert!(!ctx.is_null(), "OSMesa context");
        assert!(OSMesaMakeCurrent(ctx, screen.as_mut_ptr().cast(), 0x1401, W as i32, H as i32) != 0);
    }
    let (fw, fh) = (512usize, 448usize);
    let view = gl_draw::Viewport { x: 0, y: (H - fh) as i32, w: fw as i32, h: fh as i32, wide: None };
    let mut gl = gl_draw::Renderer::default();
    let mut canvas = Canvas::new(fw, fh, Rgba([0, 0, 0, 0]));
    let mut seed = 1u32;
    let mut rand = move || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        ((seed >> 16) & 0x7fff) as i32
    };
    let mut noiz = Noiz::new(&mut rand);
    noiz.set_noiz(8, 6, 2, &mut rand);
    let shades = [(8u8, 7u8, 3000.0f32), (7, 6, 6000.0)];
    // Frame 0 reads the last picture at weight 0, so the GL side keeps one
    // (it keeps the picture only after a frame that read it; the first
    // frame of a feedback effect goes without).
    for n in 0..9 {
        let mut frame =
            Frame { width: 512, height: 448, clear: Rgba([0, 0, 0, 0]), uploads: Vec::new(), cmds: picture(), field_mode: false };
        if n == 0 {
            frame.cmds.push(Cmd::Prim(Sampling::reflex(1.0f32.to_bits(), 0, 0x0080_8080).prim()));
        } else if n < 7 {
            frame.cmds.extend(noiz.draw());
        } else {
            let z = |z: f32| z.to_bits();
            frame.cmds.extend(
                shades.iter().map(|&(tw, th, d)| Cmd::Prim(Sampling::shade_own(tw, th, z(d), 0x4880_8080).prim())),
            );
        }
        let b = soft::batch::batch(&frame, &mut assets);
        gl.draw(&b, view);
        // SAFETY: the context is current.
        unsafe { glFinish() };
        if n > 0 {
            canvas.next_frame(frame.clear);
        }
        canvas.draw(&frame, &mut assets);
        let cpu = canvas.rgba();
        let mut gpu = vec![0u8; fw * fh * 4];
        let (mut sum, mut worst, mut far) = (0u64, 0u8, 0usize);
        for y in 0..fh {
            // The view's top row is the buffer's row H - 1.
            let row = H - 1 - y;
            gpu[y * fw * 4..(y + 1) * fw * 4].copy_from_slice(&screen[row * W * 4..row * W * 4 + fw * 4]);
            for x in 0..fw {
                let i = (y * fw + x) * 4;
                let d = (0..3).map(|k| gpu[i + k].abs_diff(cpu[i + k])).max().unwrap_or(0);
                sum += u64::from(d);
                worst = worst.max(d);
                far += usize::from(d > 24);
            }
        }
        let reads: Vec<_> = b.draws.iter().filter_map(|d| d.read).collect();
        let copies = b.draws.iter().filter(|d| d.copy).count();
        println!(
            "frame {n}: mean {:.2} max {worst}, {far} pixels off by more than 24; {copies} copies for reads {reads:?}, skipped {}",
            sum as f64 / (fw * fh) as f64,
            b.skipped
        );
        let mut img = vec![0u8; fw * 2 * fh * 4];
        for y in 0..fh {
            img[y * fw * 8..y * fw * 8 + fw * 4].copy_from_slice(&gpu[y * fw * 4..(y + 1) * fw * 4]);
            img[y * fw * 8 + fw * 4..(y + 1) * fw * 8].copy_from_slice(&cpu[y * fw * 4..(y + 1) * fw * 4]);
        }
        for px in img.chunks_exact_mut(4) {
            px[3] = 255;
        }
        std::fs::write(out.join(format!("{n}.png")), soft::png((fw * 2) as u32, fh as u32, &img)).expect("png");
    }
}
