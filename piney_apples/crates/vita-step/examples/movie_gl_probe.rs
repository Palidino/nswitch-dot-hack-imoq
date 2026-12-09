//! vita-step's movie shader (`src/movie.rs`) checked on a PC through Mesa's
//! OSMesa: each picture drawn at one texel a pixel must be the IPU's
//! conversion (`Picture::to_rgba`) exactly.
//!
//! LIBRARY_PATH=/opt/homebrew/lib cargo run -p vita-step --features osmesa --example movie_gl_probe --release -- DISC.iso [PICTURES] [FILE]
#![allow(unsafe_code)]

#[path = "../src/gl_draw.rs"]
#[allow(dead_code)]
mod gl_draw;
#[path = "../src/movie.rs"]
mod movie;

use std::ffi::c_void;

#[link(name = "OSMesa")]
unsafe extern "C" {
    fn OSMesaCreateContextExt(format: u32, depth: i32, stencil: i32, accum: i32, share: *mut c_void) -> *mut c_void;
    fn OSMesaMakeCurrent(ctx: *mut c_void, buf: *mut c_void, ty: u32, w: i32, h: i32) -> u8;
    fn glFinish();
}

fn main() {
    let mut args = std::env::args().skip(1);
    let disc = args.next().expect("DISC.iso");
    let n: usize = args.next().map_or(200, |a| a.parse().expect("PICTURES"));
    let file = args.next().unwrap_or_else(|| "PSS/OPENING.PSS".into());
    let mut iso = piney_data::iso::Iso::open(&disc).expect("disc");
    let mut m = piney_mpeg::movie::Movie::open(&mut iso, &file).expect("movie");
    let (w, h) = (m.width(), m.height());
    let (sw, sh) = (960usize, 544usize);
    let mut screen = vec![0u8; sw * sh * 4];
    // SAFETY: the buffer outlives the context's use of it.
    unsafe {
        let ctx = OSMesaCreateContextExt(0x1908, 0, 0, 0, std::ptr::null_mut());
        assert!(!ctx.is_null());
        assert!(OSMesaMakeCurrent(ctx, screen.as_mut_ptr().cast(), 0x1401, sw as i32, sh as i32) != 0);
    }
    let mut gl = movie::MovieGl::default();
    let (mut pictures, mut off, mut worst) = (0usize, 0usize, 0u8);
    for k in 0..n {
        let Some(p) = m.next_picture().expect("decode") else { break };
        piney_mpeg::movie::PLANES.store(true, std::sync::atomic::Ordering::Relaxed);
        let frame = piney_mpeg::movie::draw(&p);
        let u = movie::planes(&frame).expect("a planes frame");
        let one = gl_draw::Viewport { x: 0, y: 0, w: w as i32, h: h as i32, wide: None };
        gl.draw(u, one);
        // SAFETY: the context is current.
        unsafe { glFinish() };
        let want = p.to_rgba();
        for y in 0..h {
            // OSMesa's rows run from the bottom.
            let row = &screen[(sh - 1 - (sh - h) - y) * sw * 4..][..w * 4];
            let _ = row;
            let got = &screen[(h - 1 - y) * sw * 4..][..w * 4];
            for x in 0..w {
                let d = (0..3).map(|c| got[4 * x + c].abs_diff(want[4 * (y * w + x) + c])).max().unwrap();
                if d > 0 {
                    off += 1;
                    worst = worst.max(d);
                }
            }
        }
        pictures += 1;
        if k == 0 {
            // The Vita's 4:3 view, for a look: it must run.
            let view = gl_draw::Viewport { x: (960 - 725) / 2, y: 0, w: 725, h: 544, wide: None };
            gl.draw(u, view);
            unsafe { glFinish() };
        }
    }
    println!("{pictures} pictures of {w} x {h}: {off} pixels off, worst by {worst}");
}
