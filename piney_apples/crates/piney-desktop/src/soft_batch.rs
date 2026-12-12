//! A frame as GPU work for a fixed-function GL (vitaGL on the Vita): every
//! sprite, triangle list, strip, fan and model of the frame turned into
//! clip-space triangles on the CPU, each run of them with the state the GS
//! would draw it with - its texture, blend, alpha test, Z test and scissor -
//! mapped to what GL 1.x can do. The pixels are the GPU's.
//!
//! The GS's numbers and GL's differ in two ways, both handled here so the
//! drawing side only makes plain GL calls:
//! - colour and alpha: the GS counts 0x80 as 1.0 (a texel modulated by a
//!   vertex colour of 0x80 is the texel; alpha 0x80 is opaque), GL 0xff. So
//!   a vertex colour that modulates a texture, every alpha, and every texel's
//!   alpha are doubled (clamped at 0xff); a colour above 0x80, which the GS
//!   can use to brighten a texel, is the one thing lost. Decal (the texel
//!   alone) is GL_MODULATE with a white vertex, and a texture whose alpha the
//!   GS ignores (`use_alpha` off) is uploaded opaque, so GL_MODULATE is the
//!   one texture function the drawing side needs.
//! - depth: GS Z is 32 bits, larger nearer; depth here keeps that way round
//!   ([`depth`]), cleared to 0, GEQUAL / GREATER passing.
//!
//! Primitives textured from the picture itself (the field's depth shades,
//! the field menu's raster noise, the boss fights' feedback, the streams'
//! shades) are draws marked [`GlDraw::read`]: the drawing side copies the
//! window before them ([`GlDraw::copy`]) or keeps the last frame's, and
//! their texture coordinates are fractions of the frame. A region read
//! with REGION_REPEAT (the ending's blocks) is read as a plain region.
//! Shadow passes are left to the GPU when they carry volumes
//! ([`GlDraw::shadow`]); without, they are not drawn (counted in
//! [`Batch::skipped`]). Models carry their fog ([`MeshDraw::fog`]) for the GPU to apply;
//! primitives' fog is not applied. A model textured with the frame
//! point-sampled small (the towns' water, [`TexRef::SampledFrame`]) is a
//! [`MeshDraw`] with [`MeshDraw::frame_uv`]: the drawing side copies the
//! picture so far into a small texture ([`FRAME_COPY`]) and the vertex
//! shader makes each vertex's screen point its texture coordinate, as
//! `waterUVModifi2` does on the EE (which the step leaves out when
//! `FRAME_TEXTURES_DRAWN` is off).

use foldhash::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::hash::Hash;
use std::rc::Rc;

use glam::Mat4;
use piney_draw::{
    AlphaFail, AlphaTest, Blend, BlendAlpha, BlendColour, Cmd, Compare, Filter, Frame, ModelDraw, Prim, PrimKind,
    Scissor, TexFunc, TexRef, Upload, Wrap, ZTest,
};

use super::{Assets, Image, upload_image};

/// Where the GS samples against where GL does: half a pixel right and down
/// (piney-gs `convert::PIXEL_CENTRE`).
const PIXEL_CENTRE: f32 = 0.5;
/// piney-gs `convert::TEXEL_BIAS`: a sprite edge on a texel boundary kept in
/// the texel the GS picks.
const TEXEL_BIAS: f32 = 1.0 / 512.0;

/// GS Z (32 bits, larger nearer) as depth in 0-1, the same way round.
/// Logarithmic, so that a depth buffer of 24 fixed-point bits (not only a
/// float one) still tells apart the GS Z of a few thousand that the title's
/// and the desktop's layers sit at: neighbouring values stay some hundreds
/// of steps apart anywhere in the range. Ordering is exact; only the
/// interpolation across a triangle bends (where two surfaces cross).
///
/// The logarithm without libm (whose `log2` is slow on the Vita, and this
/// runs for every vertex): the exponent, a table's `log2(1 + i/256)` for the
/// mantissa's top 8 bits, and four terms of `log2(1 + t)` for the rest
/// (`t < 2^-8`, error under 1e-12, far below the f32 result's step).
pub fn depth(z: f32) -> f32 {
    let x = f64::from(z.max(0.0)) + 1.0;
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let frac = bits & ((1 << 52) - 1);
    let i = (frac >> 44) as usize;
    let m = f64::from_bits(frac | 1023 << 52);
    let t = (m - (1.0 + i as f64 / 256.0)) * LOG2_STEPS[i].1;
    let l = f64::from(e) + LOG2_STEPS[i].0 + t * (1.0 - t * (0.5 - t * (1.0 / 3.0 - t * 0.25))) * std::f64::consts::LOG2_E;
    (l / 32.0).min(1.0) as f32
}

/// `(log2(1 + i/256), 1 / (1 + i/256))` for [`depth`].
const LOG2_STEPS: [(f64, f64); 256] = {
    let mut t = [(0.0, 0.0); 256];
    let mut i = 0;
    while i < 256 {
        let c = 1.0 + i as f64 / 256.0;
        // ln c = 2 atanh((c - 1) / (c + 1)), the series to well past f64.
        let s = (c - 1.0) / (c + 1.0);
        let (mut term, mut sum, mut k) = (s, 0.0, 0);
        while k < 40 {
            sum += term / (2 * k + 1) as f64;
            term *= s * s;
            k += 1;
        }
        t[i] = (2.0 * sum * std::f64::consts::LOG2_E, 1.0 / c);
        i += 1;
    }
    t
};

/// One vertex: clip-space position (perspective in `w` for a model's,
/// so the GPU interpolates its texture correctly), texture coordinates in
/// 0-1, colour in GL's units.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlVertex {
    pub pos: [f32; 4],
    pub uv: [f32; 2],
    pub rgba: [u8; 4],
}

/// A GL blend factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Factor {
    Zero,
    One,
    SrcAlpha,
    OneMinusSrcAlpha,
    DstAlpha,
    OneMinusDstAlpha,
    ConstAlpha,
    OneMinusConstAlpha,
}

/// A GL blend equation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Equation {
    Add,
    Subtract,
    ReverseSubtract,
}

/// The GS's `(A - B) * C + D` as GL blending: `None` draws without blending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlBlend {
    pub src: Factor,
    pub dst: Factor,
    pub equation: Equation,
    /// The constant alpha (`glBlendColor`) for [`Factor::ConstAlpha`], in
    /// GL units.
    pub constant: u8,
}

/// [`GlTex::key`] of the frame copy a [`MeshDraw::frame_uv`] draw samples
/// (not in [`Batch::textures`]: the drawing side makes it).
pub const FRAME_COPY: u64 = 0xf4a3_e000_c0b1_0001;

/// [`GlTex::key`] of a draw that samples the picture itself
/// ([`GlDraw::read`]; not in [`Batch::textures`]: the drawing side copies
/// it).
pub const FRAME_READ: u64 = 0xf4a3_e000_c0b1_0002;

/// Whether primitives textured from the picture are drawn ([`FrameRead`]);
/// off, they are skipped as before.
pub static DRAW_FRAME_READS: AtomicBool = AtomicBool::new(true);

/// What of the picture a primitive is textured with, for the drawing side
/// to copy before it draws ([`GlDraw::read`]). Its texture coordinates are
/// fractions of the frame, (0, 0) the top left: the copy is of the window
/// the frame is drawn in, so a primitive reading it is drawn over the
/// whole window (not kept to the frame's shape when wide).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameRead {
    /// The picture so far ([`TexRef::FrameBuffer`]); copied when the draw
    /// says ([`GlDraw::copy`]), else the copy before is still good (the
    /// raster noise's rows: nothing else drawn since, and none of the rows
    /// read were drawn since).
    Current,
    /// The picture so far resampled to `width` x `height`, bilinear
    /// ([`TexRef::ScaledFrame`]: the field's depth shades, a blur).
    Scaled { width: u16, height: u16 },
    /// The last frame's finished picture ([`TexRef::PreviousFrame`]: the
    /// boss fights' feedback); not drawn on a frame after one that did not
    /// read it, whose picture the drawing side did not keep.
    Previous,
}

/// A model drawn with the frame point-sampled into a small texture
/// ([`TexRef::SampledFrame`]) and its screen points as texture coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameUv {
    /// The copy's size over the frame (more across when the drawing side
    /// draws wide: it keeps this grid's spacing).
    pub width: u16,
    pub height: u16,
    /// Copy the picture so far before drawing (the model's first mmat: the
    /// game copies once a command).
    pub copy: bool,
    /// The texture's alpha ignored (`use_alpha` off).
    pub opaque: bool,
}

/// A texture as a draw uses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlTex {
    /// The texture's key in [`Batch::textures`] (and in the drawing side's
    /// cache of uploaded textures).
    pub key: u64,
    pub linear: bool,
    pub clamp: bool,
}

/// Everything a run of triangles is drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlState {
    pub tex: Option<GlTex>,
    pub blend: Option<GlBlend>,
    /// The alpha test's compare and reference in GL units; None for none.
    pub alpha_test: Option<(Compare, u8)>,
    pub z_test: ZTest,
    pub z_write: bool,
    /// Colour and alpha written (off for an alpha test that always fails
    /// and keeps only Z, ZB_ONLY).
    pub colour_write: bool,
    /// Inclusive, in frame-buffer pixels.
    pub scissor: Scissor,
}

/// A run of triangles: `count` vertices of [`Batch::verts`] from `first`,
/// or with `mesh`, [`Batch::meshes`]' mesh of that index (`first` and
/// `count` unused).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlDraw {
    pub state: GlState,
    pub first: usize,
    pub count: usize,
    pub mesh: Option<usize>,
    /// Or [`Batch::shadows`]' pass of that index (the state unused).
    pub shadow: Option<usize>,
    /// The picture this run samples ([`FRAME_READ`]).
    pub read: Option<FrameRead>,
    /// The picture is copied before this run draws.
    pub copy: bool,
}

/// One model mmat the GPU places, lights and projects itself (the vertex
/// shader's work: `piney_gs::convert::mmat` then the batch's own clip-space
/// and colour steps), from a vertex buffer made once ([`MeshDraw::vertices`])
/// and kept under [`MeshDraw::key`]; only these per-draw values change.
/// Rigid, bone, skin and morph mmats; rigid and bone ones with the EE's
/// vertex z and colour edits too (the fields' lit ground and tiles), made
/// into the buffer ([`MeshDraw::vertices`]) under a key of their own. The
/// rest go through the CPU as before. The GPU clips its triangles where the CPU
/// path drops one with a vertex outside the GS space or behind the camera.
pub struct MeshDraw {
    /// The vertex buffer's key: the file's load, model, mmat (a morphing
    /// one's base, [`MeshDraw::morph_base`], under a key of its own).
    pub key: u64,
    /// A morphing mmat's targets' difference buffers' keys
    /// ([`MeshDraw::morph_diff`]), one a target object: the base is kept
    /// once whatever pair of targets a frame blends.
    pub morph_keys: Vec<u64>,
    model: Rc<piney_data::model::Model>,
    mmat: usize,
    /// Model space to homogeneous frame-buffer pixels (`to_screen`, or the
    /// bone's node), column-major.
    pub matrix: [f32; 16],
    /// Lit bone mmats: the normal into the lights' space (renormalised);
    /// identity otherwise.
    pub turn: [f32; 9],
    pub renormalise: bool,
    /// Skin mmats ([`MeshDraw::skin_vertices`]): every node slot's matrix
    /// ([`SKIN_NODES`] of them, past the model's own `to_screen` as the CPU
    /// path takes a missing one), and with lights each one's normal matrix
    /// into the lights' space. Empty for the rest.
    pub nodes: Rc<[[f32; 16]]>,
    pub bones: Rc<[[f32; 9]]>,
    /// A rigid mmat blended toward one or two morph targets
    /// ([`MeshDraw::morph_vertices`]): the targets, and each one's weight
    /// in its three 1/4096 lanes (`piney_data::model::lanes`; zero for a
    /// missing second).
    morph_targets: Vec<Rc<piney_data::model::Model>>,
    pub morph_lanes: [[f32; 3]; MORPH_TARGETS],
    pub lights: Option<piney_draw::Lights>,
    /// The mmat's alpha `t` (VU1's `trunc(A * t)`).
    pub alpha: f32,
    /// Added to every texture coordinate, then scaled (region tiles).
    pub uv_row: [f32; 2],
    pub uv_scale: [f32; 2],
    /// The frame's size in pixels.
    pub width: f32,
    pub height: f32,
    /// The texture function, None untextured; the blend's fixed alpha.
    pub func: Option<TexFunc>,
    pub fixed: Option<u8>,
    /// The GS fog: F at a vertex is `trunc(clamp(clamp(b + a w, min,
    /// max), 0, 255))` (a constant fog's a = 0, min = max = F), as
    /// [a, b, min, max]; and FOGCOL / 255, alpha 1 with fog, 0 without.
    pub fog: [f32; 4],
    pub fog_colour: [f32; 4],
    /// Textured from the frame copy ([`FRAME_COPY`]) at the screen points.
    pub frame_uv: Option<FrameUv>,
    /// The EE's z and colour edits, put into the vertex buffer (its key
    /// covers this mmat's).
    edits: Option<std::sync::Arc<piney_draw::VertexEdits>>,
    /// The triangles over opaque texels apart from the rest ([`Split`]):
    /// a draw of this mesh with a `count` draws that many of
    /// [`MeshDraw::split_indices`] from `first`.
    pub split: Option<Rc<Split>>,
}

/// Whether a model draw whose alpha test can fail is drawn in parts
/// ([`Split`]).
pub static OPAQUE_SPLIT: AtomicBool = AtomicBool::new(true);

/// A model mmat's triangles drawn in two parts: those whose every texel is
/// opaque (GS alpha 0x80 or more, with the vertices' alpha full too), drawn
/// once without blending or alpha test; then the rest in the test's
/// passes. Where the source alpha is 1, blending gives the source and a
/// test the opaque part could fail cannot be one this is made for, so the
/// pixels are the same but for the order of a mesh's own overlapping
/// triangles. The point: an alpha test is a `discard` in the Vita's shader,
/// and with it (or blending) its GPU cannot skip hidden fragments. The two
/// passes of event 4's cutscene models were most of its GPU's 40 ms a
/// frame.
pub struct Split {
    /// For the GPU's index buffer: the mesh, texture and placing of it.
    pub key: u64,
    /// The mesh's triangles (those [`MeshDraw::vertices`] draws, in their
    /// order), opaque ones first.
    pub order: Vec<u32>,
    /// How many of `order` are opaque.
    pub opaque: usize,
}

/// Texels that are not opaque (GS alpha under 0x80), counted over any
/// rectangle at once: a summed-area table.
struct Holes {
    w: usize,
    h: usize,
    sums: Vec<u32>,
}

impl Holes {
    fn of(img: &Image) -> Holes {
        let (w, h) = (img.w, img.h);
        let mut sums = vec![0u32; (w + 1) * (h + 1)];
        for y in 0..h {
            let mut row = 0;
            for x in 0..w {
                row += u32::from(img.texels[y * w + x][3] < 0x80);
                sums[(y + 1) * (w + 1) + x + 1] = sums[y * (w + 1) + x + 1] + row;
            }
        }
        Holes { w, h, sums }
    }

    /// Whether any texel in the inclusive rectangle is not opaque (inside
    /// the texture).
    fn any_in(&self, u0: usize, u1: usize, v0: usize, v1: usize) -> bool {
        let at = |x: usize, y: usize| self.sums[y * (self.w + 1) + x];
        at(u1 + 1, v1 + 1) + at(u0, v0) > at(u0, v1 + 1) + at(u1 + 1, v0)
    }

    /// Whether texels `u0..=u1` by `v0..=v1`, as `wrap` reads them, are all
    /// opaque.
    fn opaque(&self, img: &Image, u0: i32, u1: i32, v0: i32, v1: i32, wrap: Wrap) -> bool {
        // An axis's run as pieces inside the texture.
        let pieces = |a0: i32, a1: i32, n: usize| -> Vec<(usize, usize)> {
            let n = n as i32;
            match wrap {
                Wrap::Clamp => vec![(a0.clamp(0, n - 1) as usize, a1.clamp(0, n - 1) as usize)],
                _ if a1 - a0 + 1 >= n => vec![(0, n as usize - 1)],
                _ => {
                    let s = a0.rem_euclid(n);
                    let e = s + (a1 - a0);
                    if e < n {
                        vec![(s as usize, e as usize)]
                    } else {
                        vec![(s as usize, n as usize - 1), (0, (e - n) as usize)]
                    }
                }
            }
        };
        if let Wrap::Region { .. } = wrap {
            // A region's texels one at a time (a run as long as the texture
            // covers every one it can reach).
            let cap = |a0: i32, a1: i32, n: usize| (a0, a1.min(a0 + n as i32 - 1));
            let (u0, u1) = cap(u0, u1, self.w);
            let (v0, v1) = cap(v0, v1, self.h);
            return (v0..=v1).all(|v| (u0..=u1).all(|u| img.texel(u, v, wrap)[3] >= 0x80));
        }
        let us = pieces(u0, u1, self.w);
        pieces(v0, v1, self.h).iter().all(|&(v0, v1)| us.iter().all(|&(u0, u1)| !self.any_in(u0, u1, v0, v1)))
    }
}

/// [`Split`] of mmat `mm` drawn with `img` (None when no triangle is
/// opaque; every one may be). `n` is the mesh's vertex count, `body`
/// whether its texture coordinates are a bone or skin mmat's, `scroll`
/// whether the draw offsets them on each axis ([`MeshDraw::uv_row`], which
/// moves from frame to frame where it does: a scrolling axis's every texel
/// counts, so the split holds at any offset), `full(i)` whether vertex
/// `i`'s alpha is 1 in the vertex shader.
fn split_of(
    mm: &piney_data::model::Mmat,
    n: usize,
    body: bool,
    img: &Image,
    wrap: Wrap,
    scroll: [bool; 2],
    full: impl Fn(usize) -> bool,
) -> Option<(Vec<u32>, usize)> {
    use piney_data::model;
    let holes = Holes::of(img);
    let (w, h) = (img.w as f32, img.h as f32);
    let texel = |i: u16| -> [f32; 2] {
        let st = mm.uvs.get(usize::from(i)).copied().unwrap_or([0, 0]);
        let uv = if body { model::body_uv(st) } else { model::uv(st) };
        [uv[0] * w, uv[1] * h]
    };
    let (mut opaque, mut rest) = (Vec::new(), Vec::new());
    let tris = mm.triangles.iter().filter(|t| t.iter().all(|&i| (i as usize) < n));
    for (k, t) in tris.enumerate() {
        let c = t.map(|i| texel(i as u16));
        // Every texel a sample there can read: nearest or bilinear, a
        // texel beyond on each side.
        let span = [img.w as i32, img.h as i32];
        let lo = |a: usize| c.iter().map(|p| p[a]).fold(f32::INFINITY, f32::min).floor() as i32 - 1;
        let hi = |a: usize| {
            let h = c.iter().map(|p| p[a]).fold(f32::NEG_INFINITY, f32::max).floor() as i32 + 1;
            if scroll[a] { h.max(lo(a) + span[a]) } else { h }
        };
        let fine = c.iter().all(|p| p[0].is_finite() && p[1].is_finite());
        if fine && t.iter().all(|&i| full(i as usize)) && holes.opaque(img, lo(0), hi(0), lo(1), hi(1), wrap) {
            opaque.push(k as u32);
        } else {
            rest.push(k as u32);
        }
    }
    if opaque.is_empty() {
        return None;
    }
    let n = opaque.len();
    opaque.extend(rest);
    Some((opaque, n))
}

/// [`split_of`], kept by `key` (the mesh, texture and offset).
fn split_kept(key: u64, make: impl FnOnce() -> Option<(Vec<u32>, usize)>) -> Option<Rc<Split>> {
    thread_local! {
        static KEPT: std::cell::RefCell<HashMap<u64, Option<Rc<Split>>>> = std::cell::RefCell::new(HashMap::default());
    }
    if let Some(s) = KEPT.with(|k| k.borrow().get(&key).cloned()) {
        return s;
    }
    let s = make().map(|(order, opaque)| Rc::new(Split { key, order, opaque }));
    KEPT.with(|k| {
        let mut k = k.borrow_mut();
        if k.len() >= 4096 {
            k.clear();
        }
        k.insert(key, s.clone());
    });
    s
}

/// A hash of mmat `index`'s z and colour edits in `e`, None when it has
/// none. Kept by the edits' address (the fields make theirs once, when
/// the area loads) with the edits held, so an address is not reused while
/// it is kept.
fn edits_key(e: &std::sync::Arc<piney_draw::VertexEdits>, index: u32) -> Option<u64> {
    type Kept = HashMap<(usize, u32), (std::sync::Arc<piney_draw::VertexEdits>, Option<u64>)>;
    thread_local! {
        static KEPT: std::cell::RefCell<Kept> = std::cell::RefCell::new(HashMap::default());
    }
    KEPT.with(|k| {
        let mut k = k.borrow_mut();
        let at = (std::sync::Arc::as_ptr(e) as usize, index);
        if let Some((_, h)) = k.get(&at) {
            return *h;
        }
        if k.len() >= 4096 {
            k.clear();
        }
        let z: Vec<_> = e.z.iter().filter(|x| x.0 == index).collect();
        let rgb: Vec<_> = e.rgb.iter().filter(|x| x.0 == index).collect();
        let h = (!z.is_empty() || !rgb.is_empty()).then(|| hash_of(&(2u8, z, rgb)));
        k.insert(at, (e.clone(), h));
        h
    })
}

/// A model's fog as [`MeshDraw::fog`] and [`MeshDraw::fog_colour`] give it:
/// its constant fog, else its depth fog, else none.
fn mesh_fog(m: &ModelDraw) -> ([f32; 4], [f32; 4]) {
    let col = |c: [u8; 3]| [f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0, 1.0];
    match (m.fog, m.depth_fog) {
        (Some(f), _) => {
            let f_ = f32::from(f.f);
            ([0.0, f_, f_, f_], col(f.colour))
        }
        (None, Some(d)) => ([d.a, d.b, d.min, d.max], col(d.colour)),
        (None, None) => ([0.0, 255.0, 255.0, 255.0], [0.0; 4]),
    }
}

/// A [`MeshDraw`]'s stored vertex: model-space position (as VU1 gets it),
/// normal, texture coordinate before the row, GS colour.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub colour: [u8; 4],
}

/// The node slots a skin [`MeshDraw`] carries matrices for (event 11's
/// first stream in Mac Anu has skins of 57 and 60 nodes: on the CPU, 32k
/// vertices a frame, 11 fps on the Vita).
pub const SKIN_NODES: usize = 64;

/// A skin [`MeshDraw`]'s stored vertex: its (at most two) weighted entries,
/// each a body position with the weight (0-1) in w and a normal with the
/// node slot in w, then as [`MeshVertex`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinVertex {
    pub p0: [f32; 4],
    pub n0: [f32; 4],
    pub p1: [f32; 4],
    pub n1: [f32; 4],
    pub uv: [f32; 2],
    pub colour: [u8; 4],
}

/// The most morph targets the GPU route blends.
pub const MORPH_TARGETS: usize = 2;

/// The object id in a morph base's key ([`MeshDraw::key`]).
const MORPH_BASE: u32 = u32::MAX;

/// A morphing mmat's vertex without its targets ([`MeshDraw::morph_base`]):
/// [`MorphVertex`]'s first fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MorphBase {
    pub base: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub colour: [u8; 4],
}

/// A morphing [`MeshDraw`]'s stored vertex: its stored (unscaled) base
/// position, each target's less the base (wrapped to 16 bits, as `psubh`;
/// zero for a missing second), then as [`MeshVertex`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MorphVertex {
    pub base: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub colour: [u8; 4],
    pub diff: [f32; 3],
    pub diff2: [f32; 3],
}

impl MeshDraw {
    /// Whether this mmat morphs ([`MeshDraw::morph_vertices`]).
    pub fn is_morph(&self) -> bool {
        !self.morph_targets.is_empty()
    }

    /// The world units of a stored position (a morph's base and difference
    /// are kept unscaled).
    pub fn unit(&self) -> f32 {
        self.model.unit()
    }

    /// A morphing mmat's vertex buffer and its triangles' indices.
    pub fn morph_vertices(&self) -> (Vec<MorphVertex>, Vec<u16>) {
        use piney_data::model;
        let Some(mm) = self.model.mmats.get(self.mmat) else { return (Vec::new(), Vec::new()) };
        let targets: Vec<Vec<[i16; 3]>> =
            self.morph_targets.iter().map(|t| self.model.morph_target(self.mmat, t).unwrap_or_default()).collect();
        let diff = |k: usize, i: usize, b: [i16; 3]| -> [f32; 3] {
            let t = targets.get(k).and_then(|t| t.get(i)).copied().unwrap_or(b);
            std::array::from_fn(|c| f32::from(t[c].wrapping_sub(b[c])))
        };
        let verts = mm
            .positions
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                MorphVertex {
                    base: b.map(f32::from),
                    normal: mm.normals.get(i).map_or(glam::Vec3::ZERO, |&n| model::normal(n)).to_array(),
                    uv: mm.uvs.get(i).map_or([0.0, 0.0], |&st| model::uv(st)),
                    colour: mm.colours.get(i).copied().unwrap_or([128; 4]),
                    diff: diff(0, i, b),
                    diff2: diff(1, i, b),
                }
            })
            .collect::<Vec<_>>();
        let n = verts.len();
        let indices = mm
            .triangles
            .iter()
            .filter(|t| t.iter().all(|&i| (i as usize) < n))
            .flat_map(|t| t.map(|i| i as u16))
            .collect();
        (verts, indices)
    }

    /// [`MeshDraw::morph_vertices`] without the targets: the base buffer,
    /// kept once for every pair of targets, and the triangles' indices.
    pub fn morph_base(&self) -> (Vec<MorphBase>, Vec<u16>) {
        let (verts, indices) = self.morph_vertices();
        (verts.iter().map(|v| MorphBase { base: v.base, normal: v.normal, uv: v.uv, colour: v.colour }).collect(), indices)
    }

    /// Target `k`'s differences from the base, a vertex each:
    /// [`MorphVertex::diff`] (or `diff2`) with that target first.
    pub fn morph_diff(&self, k: usize) -> Vec<[f32; 3]> {
        let Some(mm) = self.model.mmats.get(self.mmat) else { return Vec::new() };
        let target = self.morph_targets.get(k).and_then(|t| self.model.morph_target(self.mmat, t)).unwrap_or_default();
        mm.positions
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                let t = target.get(i).copied().unwrap_or(b);
                std::array::from_fn(|c| f32::from(t[c].wrapping_sub(b[c])))
            })
            .collect()
    }

    /// Whether this is a skin mmat ([`MeshDraw::skin_vertices`]).
    pub fn is_skin(&self) -> bool {
        !self.nodes.is_empty()
    }

    /// A skin mmat's vertex buffer and its triangles' indices.
    pub fn skin_vertices(&self) -> (Vec<SkinVertex>, Vec<u16>) {
        use piney_data::model::{self, Model};
        let Some(mm) = self.model.mmats.get(self.mmat) else { return (Vec::new(), Vec::new()) };
        let body = self.model.body_scale();
        let entry = |e: Option<&piney_data::model::SkinEntry>| match e {
            Some(e) => (
                Model::body_position_at(body, e.position).extend(e.weight as f32 / 256.0).to_array(),
                model::normal(e.normal).extend(f32::from(e.slot)).to_array(),
            ),
            None => ([0.0; 4], [0.0; 4]),
        };
        let verts = mm
            .skin
            .iter()
            .enumerate()
            .map(|(i, entries)| {
                let (p0, n0) = entry(entries.first());
                let (p1, n1) = entry(entries.get(1));
                SkinVertex {
                    p0,
                    n0,
                    p1,
                    n1,
                    uv: mm.uvs.get(i).map_or([0.0, 0.0], |&st| model::body_uv(st)),
                    colour: mm.colours.get(i).copied().unwrap_or([128; 4]),
                }
            })
            .collect::<Vec<_>>();
        let n = verts.len();
        let indices = mm
            .triangles
            .iter()
            .filter(|t| t.iter().all(|&i| (i as usize) < n))
            .flat_map(|t| t.map(|i| i as u16))
            .collect();
        (verts, indices)
    }

    /// The triangles [`MeshDraw::split`] orders, as indices, and how many of
    /// the indices are the opaque triangles'.
    pub fn split_indices(&self) -> Option<(Vec<u16>, usize)> {
        let s = self.split.as_ref()?;
        let mm = self.model.mmats.get(self.mmat)?;
        let n = if self.is_skin() { mm.skin.len() } else { mm.positions.len() };
        let tris: Vec<[u16; 3]> =
            mm.triangles.iter().filter(|t| t.iter().all(|&i| (i as usize) < n)).map(|t| t.map(|i| i as u16)).collect();
        Some((s.order.iter().filter_map(|&t| tris.get(t as usize)).flatten().copied().collect(), s.opaque * 3))
    }

    /// The vertex buffer and its triangles' indices.
    pub fn vertices(&self) -> (Vec<MeshVertex>, Vec<u16>) {
        use piney_data::model::{self, Kind, Model};
        let Some(mm) = self.model.mmats.get(self.mmat) else { return (Vec::new(), Vec::new()) };
        let body = self.model.body_scale();
        let bone = mm.kind == Kind::Bone;
        // What the EE wrote into the stored vertices, as the CPU path puts
        // it in before `convert::mmat`.
        let mut zs: Vec<Option<i16>> = Vec::new();
        let mut colours = std::borrow::Cow::Borrowed(&mm.colours);
        if let Some(e) = &self.edits {
            let at = self.mmat as u32;
            for &(_, v, z) in e.z.iter().filter(|x| x.0 == at) {
                if (v as usize) < mm.positions.len() {
                    zs.resize(mm.positions.len(), None);
                    zs[v as usize] = Some(z);
                }
            }
            for &(_, v, rgb) in e.rgb.iter().filter(|x| x.0 == at) {
                if let Some(c) = colours.to_mut().get_mut(v as usize) {
                    c[..3].copy_from_slice(&rgb);
                }
            }
        }
        let verts = (0..mm.positions.len())
            .map(|i| {
                let mut p = mm.positions[i];
                if let Some(Some(z)) = zs.get(i) {
                    p[2] = *z;
                }
                let pos = if bone { Model::body_position_at(body, p) } else { self.model.position(p) };
                let normal = mm.normals.get(i).map_or(glam::Vec3::ZERO, |&n| model::normal(n));
                let uv = mm.uvs.get(i).map_or([0.0, 0.0], |&st| if bone { model::body_uv(st) } else { model::uv(st) });
                MeshVertex {
                    pos: pos.to_array(),
                    normal: normal.to_array(),
                    uv,
                    colour: colours.get(i).copied().unwrap_or([128; 4]),
                }
            })
            .collect::<Vec<_>>();
        let n = verts.len();
        let indices = mm
            .triangles
            .iter()
            .filter(|t| t.iter().all(|&i| (i as usize) < n))
            .flat_map(|t| t.map(|i| i as u16))
            .collect();
        (verts, indices)
    }
}

/// Whether every vertex of `mm` (model space as [`MeshDraw::vertices`]
/// stores it, through `matrix` to homogeneous frame pixels) is outside one
/// plane of the view: behind the camera, or past a side of the frame (a
/// quarter of the frame's width spare at the sides for a wide window). Its
/// bounding box's corners are tested, in homogeneous coordinates.
fn off_screen(
    model: &piney_data::model::Model,
    mm: &piney_data::model::Mmat,
    bone: bool,
    matrix: Mat4,
    width: f32,
    height: f32,
) -> bool {
    let Some(first) = mm.positions.first() else { return true };
    let (mut lo, mut hi) = (*first, *first);
    for p in &mm.positions {
        for c in 0..3 {
            lo[c] = lo[c].min(p[c]);
            hi[c] = hi[c].max(p[c]);
        }
    }
    let body = model.body_scale();
    let at = |p: [i16; 3]| {
        if bone { piney_data::model::Model::body_position_at(body, p) } else { model.position(p) }
    };
    let spare = width / 4.0;
    let mut sides = [true; 5];
    for k in 0..8 {
        let p = [if k & 1 == 0 { lo[0] } else { hi[0] }, if k & 2 == 0 { lo[1] } else { hi[1] }, if k & 4 == 0 {
            lo[2]
        } else {
            hi[2]
        }];
        let q = matrix * at(p).extend(1.0);
        sides[0] &= q.x + spare * q.w < 0.0;
        sides[1] &= (width + spare) * q.w - q.x < 0.0;
        sides[2] &= q.y < 0.0;
        sides[3] &= height * q.w - q.y < 0.0;
        sides[4] &= q.w <= 0.0;
    }
    sides.iter().any(|&s| s)
}

/// Where a texture's texels come from.
pub enum Src<'a> {
    /// A CCS texture with its palette, already read ([`Assets`]).
    Image(Rc<Image>),
    /// A texture the frame built ([`piney_draw::Upload`]).
    Upload(&'a Upload),
}

/// A texture's texels, and the part of it a region-repeat wrap tiles.
pub struct TexSource<'a> {
    pub src: Src<'a>,
    /// `Wrap::Region { mask, fix }`: the GS reads texel `(u & mask) | fix`,
    /// which for an aligned `fix` is the `mask + 1` square at `fix` tiled.
    /// That square is what is uploaded, so plain GL_REPEAT tiles it.
    pub region: Option<(u16, u16)>,
}

impl TexSource<'_> {
    /// Width, height and RGBA8 texels in GL units (alpha doubled, or 0xff
    /// when `opaque`).
    pub fn rgba(&self, opaque: bool) -> (usize, usize, Vec<u8>) {
        let converted;
        let image = match &self.src {
            Src::Image(i) => i.as_ref(),
            Src::Upload(u) => {
                converted = upload_image(u);
                &converted
            }
        };
        let gl = |t: [u8; 4]| {
            let a = if opaque { 0xff } else { (u16::from(t[3]) * 2).min(0xff) as u8 };
            [t[0], t[1], t[2], a]
        };
        match self.region {
            None => {
                let mut out = Vec::with_capacity(image.texels.len() * 4);
                for t in &image.texels {
                    out.extend_from_slice(&gl(*t));
                }
                (image.w, image.h, out)
            }
            Some((mask, fix)) => {
                let n = usize::from(mask) + 1;
                let mut out = Vec::with_capacity(n * n * 4);
                for y in 0..n {
                    for x in 0..n {
                        let t = image.texel(x as i32, y as i32, Wrap::Region { mask, fix });
                        out.extend_from_slice(&gl(t));
                    }
                }
                (n, n, out)
            }
        }
    }
}

/// The region a wrap tiles, and the texture size its coordinates are
/// counted against.
fn region_of(wrap: Wrap, size: (f32, f32)) -> (Option<(u16, u16)>, (f32, f32)) {
    match wrap {
        Wrap::Region { mask, fix } => {
            let n = f32::from(mask) + 1.0;
            (Some((mask, fix)), (n, n))
        }
        _ => (None, size),
    }
}

/// A frame's GPU work.
pub struct Batch<'a> {
    pub width: u16,
    pub height: u16,
    pub clear: [u8; 3],
    pub verts: Vec<GlVertex>,
    pub draws: Vec<GlDraw>,
    /// The GPU-placed model mmats [`GlDraw::mesh`] names.
    pub meshes: Vec<MeshDraw>,
    /// The shadow passes [`GlDraw::shadow`] names: those whose volumes are
    /// left to the GPU (`crate::GPU_SHADOWS`).
    pub shadows: Vec<&'a piney_draw::ShadowPass>,
    /// Every texture the draws name, once each, with whether its alpha is
    /// ignored (uploaded opaque).
    pub textures: Vec<(u64, bool, TexSource<'a>)>,
    /// Primitives not drawn (see the module's notes).
    pub skipped: usize,
    /// Time spent in the models' geometry (`piney_gs::convert::mmat`), and
    /// in turning it into GL vertices: where the batch's time goes.
    pub convert_time: std::time::Duration,
    pub to_gl_time: std::time::Duration,
}

/// A vertex before it goes to clip space: frame pixels, GS Z, the
/// perspective divisor's inverse (1 for 2D), texels, GS colour.
#[derive(Clone, Copy)]
struct Pre {
    x: f32,
    y: f32,
    z: f32,
    w: f32,
    u: f32,
    v: f32,
    c: [u8; 4],
}

struct Builder<'a> {
    width: f32,
    height: f32,
    /// Rigid and bone model mmats as [`MeshDraw`]s ([`batch_with`]).
    gpu_models: bool,
    batch: Batch<'a>,
    seen: HashMap<u64, ()>,
    /// An upload's content key by its id, hashed once a frame: the desktop
    /// draws hundreds of sprites out of the same uploads, and hashing their
    /// texels for every one cost ~0.9 s a frame on the Vita.
    upload_keys: HashMap<u32, Option<u64>>,
    /// The picture the primitive being turned samples, for [`Builder::push`]
    /// to mark its draws with.
    reading: Option<FrameRead>,
    /// The next triangle starts a draw of its own (a primitive that reads
    /// the picture).
    new_run: bool,
    /// That draw copies the picture first.
    copy_next: bool,
    /// The frame rows the draws reading the picture so far have covered
    /// since it was copied.
    read_rows: Option<(f32, f32)>,
}

/// A [`MeshDraw`] for each mmat of `stem`'s models, keyed as an unmorphed
/// draw of it will be: for a runner to make the vertex buffers while a
/// scene sets up rather than when its models first come into view. Only
/// the key, the model, the mmat and whether it is skin mean anything.
pub fn file_meshes(assets: &mut Assets, stem: &str) -> Vec<MeshDraw> {
    use piney_data::model::Kind;
    let Some(file) = assets.file(stem) else { return Vec::new() };
    let mut out = Vec::new();
    for (&object, model) in &file.models {
        for (i, mm) in model.mmats.iter().enumerate() {
            if mm.triangles.is_empty() || mm.kind == Kind::Shadow {
                continue;
            }
            let skin = mm.kind == Kind::Skin;
            out.push(MeshDraw {
                key: hash_of(&(file.id, object, i as u32, Vec::<u32>::new())),
                morph_keys: Vec::new(),
                model: model.clone(),
                mmat: i,
                matrix: Mat4::IDENTITY.to_cols_array(),
                turn: glam::Mat3::IDENTITY.to_cols_array(),
                renormalise: false,
                nodes: if skin { Rc::new([Mat4::IDENTITY.to_cols_array()]) } else { Rc::new([]) },
                bones: Rc::new([]),
                morph_targets: Vec::new(),
                morph_lanes: [[0.0; 3]; MORPH_TARGETS],
                lights: None,
                alpha: 1.0,
                uv_row: [0.0; 2],
                uv_scale: [1.0; 2],
                width: 1.0,
                height: 1.0,
                func: None,
                fixed: None,
                fog: [0.0, 255.0, 255.0, 255.0],
                fog_colour: [0.0; 4],
                frame_uv: None,
                edits: None,
                split: None,
            });
        }
    }
    out
}

/// Every texture of `stem` with its own CLUT: what [`file_textures`]
/// uploads, for a caller to make one at a time ([`file_texture`]).
pub fn file_texture_ids(assets: &mut Assets, stem: &str) -> Vec<(u32, u32)> {
    let Some(file) = assets.file(stem) else { return Vec::new() };
    let Some(cluts) = file.tex_cluts() else { return Vec::new() };
    let mut pairs: Vec<(u32, u32)> = cluts.iter().map(|(&t, &c)| (t, c)).collect();
    pairs.sort_unstable();
    pairs
}

/// Texture `tex` of `stem` with CLUT `clut`, its alpha used and no region,
/// keyed as a model's draw keys it. A draw with a swapped CLUT, or opaque,
/// names another.
pub fn file_texture(assets: &mut Assets, stem: &str, tex: u32, clut: u32) -> Option<(u64, bool, TexSource<'static>)> {
    let img = assets.image(stem, tex, clut)?;
    let key = hash_of(&(hash_of(&(0u8, stem, tex, clut)), false, None::<(u16, u16)>));
    Some((key, false, TexSource { src: Src::Image(img), region: None }))
}

/// Every texture of `stem` ([`file_texture`]): for a runner to upload while
/// a scene sets up. (Not only the materials' own: animations swap others
/// in.)
pub fn file_textures(assets: &mut Assets, stem: &str) -> Vec<(u64, bool, TexSource<'static>)> {
    file_texture_ids(assets, stem).into_iter().filter_map(|(t, c)| file_texture(assets, stem, t, c)).collect()
}

fn hash_of(value: &impl Hash) -> u64 {
    use std::hash::BuildHasher;
    foldhash::quality::FixedState::with_seed(0x5ee_d0f_ba7c4).hash_one(value)
}

/// The GS's blend as GL's; a combination GL cannot express falls back to
/// the nearest (the common MIX / ADD / SUB / DEST_MUL / *_FIX are exact up to
/// the GS's 8-bit rounding).
pub fn gl_blend(b: &Blend) -> GlBlend {
    use BlendColour::{Dest as D, Source as S, Zero as Z};
    use Equation::{Add, ReverseSubtract as Rev, Subtract as Sub};
    use Factor::*;
    let (c, inv) = match b.c {
        BlendAlpha::Source => (SrcAlpha, OneMinusSrcAlpha),
        BlendAlpha::Dest => (DstAlpha, OneMinusDstAlpha),
        BlendAlpha::Fix => (ConstAlpha, OneMinusConstAlpha),
    };
    let (src, dst, equation) = match (b.a, b.b, b.d) {
        // A - B is 0: D alone.
        (S, S, S) | (D, D, S) | (Z, Z, S) => (One, Zero, Add),
        (S, S, D) | (D, D, D) | (Z, Z, D) => (Zero, One, Add),
        (S, S, Z) | (D, D, Z) | (Z, Z, Z) => (Zero, Zero, Add),
        (S, D, D) => (c, inv, Add),
        (S, D, Z) => (c, c, Sub),
        (S, Z, D) => (c, One, Add),
        (S, Z, Z) => (c, Zero, Add),
        (D, S, S) => (inv, c, Add),
        (D, S, Z) => (c, c, Rev),
        (D, Z, S) => (One, c, Add),
        (Z, S, D) => (c, One, Rev),
        (Z, D, D) => (Zero, inv, Add),
        (Z, D, S) => (One, c, Rev),
        // Cs (1 + C), Cd (1 + C) and their kind: brighter than GL's factors
        // go; the colour unscaled.
        (S, Z, S) | (S, D, S) => (One, Zero, Add),
        (D, Z, D) | (D, S, D) => (Zero, One, Add),
        (Z, S, S) | (Z, S, Z) | (Z, D, Z) | (D, Z, Z) => (Zero, Zero, Add),
    };
    GlBlend { src, dst, equation, constant: (u16::from(b.fix) * 2).min(0xff) as u8 }
}

/// A blend by a fixed alpha (`BlendAlpha::Fix`: ADD_FIX, SUB_FIX, REPLACE),
/// in GL units. The Vita's GPU has no constant blend colour, so the
/// constant goes into every vertex's alpha and the texture is drawn opaque:
/// the source alpha then is the constant. (Where an alpha test also reads
/// that alpha, it tests the constant.)
fn fixed_alpha(s: &piney_draw::DrawState) -> Option<u8> {
    s.blend.filter(|b| b.c == BlendAlpha::Fix).map(|b| gl_alpha(b.fix))
}

/// The compare that passes exactly where `c` fails.
/// Whether the failing pass of a model draw's alpha test is left out when
/// no fragment can fail ([`none_fail`]).
pub static ONE_PASS_WHEN_NONE_FAIL: AtomicBool = AtomicBool::new(true);

/// Whether every fragment of alpha at least `least` (before the shader's
/// rounding to a whole 0..255) passes `method` against `reference`, with a
/// margin for the GPU's float error.
fn none_fail(method: Compare, reference: u8, least: f32) -> bool {
    let r = f32::from(reference);
    match method {
        Compare::Always => true,
        Compare::GEqual => least >= r + 0.01,
        Compare::Greater => least >= r + 1.01,
        _ => false,
    }
}

fn inverse(c: Compare) -> Compare {
    match c {
        Compare::Never => Compare::Always,
        Compare::Always => Compare::Never,
        Compare::Less => Compare::GEqual,
        Compare::GEqual => Compare::Less,
        Compare::LEqual => Compare::Greater,
        Compare::Greater => Compare::LEqual,
        Compare::Equal => Compare::NotEqual,
        Compare::NotEqual => Compare::Equal,
    }
}

fn gl_alpha(a: u8) -> u8 {
    (u16::from(a) * 2).min(0xff) as u8
}

impl<'a> Builder<'a> {
    fn texture(
        &mut self,
        key: u64,
        opaque: bool,
        region: Option<(u16, u16)>,
        source: impl FnOnce() -> Option<Src<'a>>,
    ) -> Option<u64> {
        let key = hash_of(&(key, opaque, region));
        if !self.seen.contains_key(&key) {
            let src = source()?;
            self.seen.insert(key, ());
            self.batch.textures.push((key, opaque, TexSource { src, region }));
        }
        Some(key)
    }

    /// A triangle's three vertices in clip space, appended under `state`.
    fn tri(&mut self, state: &GlState, t: [Pre; 3], tex_size: (f32, f32)) {
        let v = t.map(|p| {
            let nx = (p.x + PIXEL_CENTRE) / (self.width / 2.0) - 1.0;
            let ny = 1.0 - (p.y + PIXEL_CENTRE) / (self.height / 2.0);
            let nz = 2.0 * depth(p.z) - 1.0;
            let w = p.w;
            GlVertex {
                pos: [nx * w, ny * w, nz * w, w],
                uv: [(p.u + TEXEL_BIAS) / tex_size.0, (p.v + TEXEL_BIAS) / tex_size.1],
                rgba: p.c,
            }
        });
        self.push(state, v);
    }

    /// Three clip-space vertices appended under `state`, joining the last
    /// run when it has the same state.
    fn push(&mut self, state: &GlState, v: [GlVertex; 3]) {
        let first = self.batch.verts.len();
        self.batch.verts.extend(v);
        let new_run = std::mem::take(&mut self.new_run);
        match self.batch.draws.last_mut() {
            Some(d)
                if !new_run && d.mesh.is_none() && d.read == self.reading && d.state == *state && d.first + d.count == first =>
            {
                d.count += 3
            }
            _ => {
                let (read, copy) = (self.reading, std::mem::take(&mut self.copy_next));
                self.batch.draws.push(GlDraw { state: *state, first, count: 3, mesh: None, shadow: None, read, copy })
            }
        }
    }

    /// The vertex colour as GL takes it: doubled where it modulates a
    /// texture, white for Decal, the alpha always doubled - or the blend's
    /// fixed alpha ([`fixed_alpha`]).
    fn colour(c: [u8; 4], tex: Option<TexFunc>, fixed: Option<u8>) -> [u8; 4] {
        let a = fixed.unwrap_or_else(|| gl_alpha(c[3]));
        match tex {
            None => [c[0], c[1], c[2], a],
            Some(TexFunc::Decal) => [0xff, 0xff, 0xff, a],
            Some(_) => [gl_alpha(c[0]), gl_alpha(c[1]), gl_alpha(c[2]), a],
        }
    }

    /// The GL passes a GS draw state takes: one, or two for an alpha test
    /// whose failing pixels still write something (FB_ONLY / RGB_ONLY keep
    /// colour, ZB_ONLY keeps Z): the passing pixels with the test as it is,
    /// then the failing ones with the test turned round and only what the
    /// fail mode keeps written. The title's layers are GEQUAL / FB_ONLY: their
    /// solid texels mask what is drawn later through Z, their soft edges
    /// only colour.
    fn states(&self, s: &piney_draw::DrawState, tex: Option<GlTex>, alpha_ref: Option<u8>) -> Vec<GlState> {
        let blend = s.blend.as_ref().map(|b| {
            let mut g = gl_blend(b);
            if fixed_alpha(s).is_some() {
                // The constant is in every vertex's alpha instead
                // ([`fixed_alpha`]).
                let un = |f| match f {
                    Factor::ConstAlpha => Factor::SrcAlpha,
                    Factor::OneMinusConstAlpha => Factor::OneMinusSrcAlpha,
                    f => f,
                };
                (g.src, g.dst) = (un(g.src), un(g.dst));
            }
            g
        });
        let base = GlState {
            tex,
            blend,
            alpha_test: None,
            z_test: s.depth.test,
            z_write: s.depth.write,
            colour_write: true,
            scissor: s.scissor,
        };
        let AlphaTest::On { method, reference, fail } = s.alpha_test else { return vec![base] };
        let reference = gl_alpha(alpha_ref.unwrap_or(reference));
        let failing = match fail {
            AlphaFail::Keep => None,
            AlphaFail::FbOnly | AlphaFail::RgbOnly => Some(GlState { z_write: false, ..base }),
            AlphaFail::ZbOnly => Some(GlState { colour_write: false, ..base }),
        };
        let pass = GlState { alpha_test: Some((method, reference)), ..base };
        match (method, failing) {
            (Compare::Always, _) => vec![base],
            (Compare::Never, None) => vec![],
            (Compare::Never, Some(f)) => vec![f],
            (_, None) => vec![pass],
            (_, Some(f)) => vec![pass, GlState { alpha_test: Some((inverse(method), reference)), ..f }],
        }
    }

    /// Triangles drawn once in each pass.
    fn emit(&mut self, states: &[GlState], tris: &[[Pre; 3]], size: (f32, f32)) {
        for st in states {
            for t in tris {
                self.tri(st, *t, size);
            }
        }
    }

    fn prim(&mut self, p: &'a Prim, frame: &'a Frame, assets: &mut Assets) {
        let mut size = (1.0, 1.0);
        let mut func = None;
        let mut read = None;
        let mut offset = (0.0, 0.0);
        let mut region_wrap = None;
        let tex = match &p.state.texture {
            None => None,
            Some(t) => {
                let opaque = !t.use_alpha || fixed_alpha(&p.state).is_some();
                let key = match &t.tex {
                    TexRef::Ccs { file, texture, clut } => {
                        let img = assets.image(file, *texture, *clut);
                        size = img.as_ref().map_or(size, |i| (i.w as f32, i.h as f32));
                        let region;
                        (region, size) = region_of(t.wrap, size);
                        self.texture(hash_of(&(0u8, file, texture, clut)), opaque, region, || img.map(Src::Image))
                    }
                    TexRef::Upload(id) => {
                        let u = frame.uploads.iter().find(|u| u.id == *id);
                        size = u.map_or(size, |u| (f32::from(u.width), f32::from(u.height)));
                        let region;
                        (region, size) = region_of(t.wrap, size);
                        let key = *self
                            .upload_keys
                            .entry(*id)
                            .or_insert_with(|| u.map(|u| hash_of(&(1u8, u.width, u.height, u.format, &u.pixels, &u.clut))));
                        key.and_then(|k| self.texture(k, opaque, region, || u.map(Src::Upload)))
                    }
                    _ if !DRAW_FRAME_READS.load(Ordering::Relaxed) => None,
                    &TexRef::FrameBuffer { x, y, width, height } => {
                        // Texels of the region: the frame's pixels from
                        // (x, y), each sprite's wrapped into the region
                        // when it repeats.
                        (read, offset) = (Some(FrameRead::Current), (f32::from(x), f32::from(y)));
                        if t.wrap == Wrap::Repeat {
                            region_wrap = Some((f32::from(width.max(1)), f32::from(height.max(1))));
                        }
                        size = (self.width, self.height);
                        Some(FRAME_READ)
                    }
                    &TexRef::ScaledFrame { width, height } => {
                        read = Some(FrameRead::Scaled { width, height });
                        size = (f32::from(width.max(1)), f32::from(height.max(1)));
                        Some(FRAME_READ)
                    }
                    TexRef::PreviousFrame => {
                        read = Some(FrameRead::Previous);
                        size = (self.width, self.height);
                        Some(FRAME_READ)
                    }
                    _ => None,
                };
                let Some(key) = key else {
                    self.batch.skipped += 1;
                    return;
                };
                func = Some(t.func);
                Some(GlTex { key, linear: t.filter == Filter::Linear, clamp: t.wrap == Wrap::Clamp })
            }
        };
        let states = self.states(&p.state, tex, None);
        let pre = |q: &piney_draw::Vertex| Pre {
            x: q.x,
            y: q.y,
            z: q.z as f32,
            w: 1.0,
            u: q.u,
            v: q.v,
            c: Self::colour(q.rgba.0, func, fixed_alpha(&p.state)),
        };
        let mut vs: Vec<Pre> = p.verts.iter().map(pre).collect();
        if read == Some(FrameRead::Current) {
            // A repeating region's texels wrapped a sprite at a time (the
            // raster noise reads row `y + r` of a 32-row region as its row
            // `r mod 32`), then made the frame's.
            if let (Some((w, h)), PrimKind::Sprite) = (region_wrap, p.kind) {
                for pair in vs.chunks_exact_mut(2) {
                    let du = (pair[0].u.min(pair[1].u) / w).floor() * w;
                    let dv = (pair[0].v.min(pair[1].v) / h).floor() * h;
                    for q in pair {
                        (q.u, q.v) = (q.u - du, q.v - dv);
                    }
                }
            }
            for q in &mut vs {
                (q.u, q.v) = (q.u + offset.0, q.v + offset.1);
            }
        }
        // Flat shading takes the last vertex's colour, as the GS does.
        let flat = |mut t: [Pre; 3]| {
            if !p.gouraud {
                let c = t[2].c;
                for v in &mut t {
                    v.c = c;
                }
            }
            t
        };
        let mut tris: Vec<[Pre; 3]> = Vec::new();
        match p.kind {
            PrimKind::Sprite => {
                for pair in vs.chunks_exact(2) {
                    let (a, b) = (pair[0], pair[1]);
                    let at = |x: f32, y: f32, u: f32, v: f32| Pre { x, y, z: b.z, w: 1.0, u, v, c: b.c };
                    let q = [at(a.x, a.y, a.u, a.v), at(b.x, a.y, b.u, a.v), at(b.x, b.y, b.u, b.v), at(a.x, b.y, a.u, b.v)];
                    tris.push([q[0], q[1], q[2]]);
                    tris.push([q[0], q[2], q[3]]);
                }
            }
            PrimKind::Triangles => tris.extend(vs.chunks_exact(3).map(|t| flat([t[0], t[1], t[2]]))),
            PrimKind::Strip => tris.extend((2..vs.len()).map(|i| flat([vs[i - 2], vs[i - 1], vs[i]]))),
            PrimKind::Fan => tris.extend((2..vs.len()).map(|i| flat([vs[0], vs[i - 1], vs[i]]))),
        }
        // A primitive reading the picture copies it before it draws, but
        // for one reading the picture so far right after another whose
        // rows it does not read (the raster noise's bands, eight a frame).
        let rows = |vs: &[Pre]| vs.iter().fold((f32::MAX, f32::MIN), |(lo, hi), q| (lo.min(q.y), hi.max(q.y)));
        let copy = match (read, p.state.texture.as_ref().map(|t| &t.tex)) {
            (Some(FrameRead::Current), Some(&TexRef::FrameBuffer { y, height, .. })) => {
                let (top, bottom) = (f32::from(y), f32::from(y) + f32::from(height));
                let after_read = self.batch.draws.last().is_some_and(|d| d.read == Some(FrameRead::Current));
                let clean = self.read_rows.is_some_and(|(lo, hi)| hi <= top || lo >= bottom);
                !(after_read && clean)
            }
            (Some(FrameRead::Scaled { .. }), _) => true,
            _ => false,
        };
        if copy {
            self.read_rows = None;
        }
        if read == Some(FrameRead::Current) {
            let (lo, hi) = rows(&vs);
            self.read_rows = Some(self.read_rows.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi))));
        }
        self.new_run = read.is_some();
        self.copy_next = copy;
        self.reading = read;
        self.emit(&states, &tris, size);
        self.reading = None;
        self.new_run = false;
        self.copy_next = false;
    }

    /// A model's mmats as the desktop's GPU renderer makes them
    /// ([`piney_gs::convert::mmat`]: bone and skin mmats through their
    /// nodes' matrices, lit colours, the near-plane cut, the EE's vertex
    /// edits), in this batch's clip space and depth.
    fn model(&mut self, m: &ModelDraw, assets: &mut Assets) {
        let Some(file) = assets.file(&m.file) else { return };
        let Some(stored) = file.models.get(&m.model).cloned() else { return };
        // A model drawn with the frame point-sampled small (water) goes to
        // the GPU ([`FrameUv`]); with another frame texture it is not drawn,
        // as such prims are not.
        let mut sampled = None;
        let swap = match m.edits.as_ref().and_then(|e| e.tex.as_ref()) {
            None => None,
            Some(TexRef::Ccs { file, texture, clut }) => Some((file.clone(), *texture, *clut)),
            Some(&TexRef::SampledFrame { width, height })
                if self.gpu_models && m.edits.as_ref().is_some_and(|e| e.z.is_empty() && e.rgb.is_empty()) =>
            {
                sampled = Some((width, height));
                None
            }
            Some(_) => {
                self.batch.skipped += 1;
                return;
            }
        };
        let mut first_sampled = true;
        // Z and colour edits only (no texture coordinates or texture):
        // rigid and bone mmats take them into their buffers.
        let gpu_edits = m.edits.as_ref().is_some_and(|e| e.st.is_empty() && e.tex.is_none());
        let to_screen = Mat4::from_cols_array_2d(&m.to_screen);
        let nodes: Vec<Mat4> = m.nodes.iter().map(Mat4::from_cols_array_2d).collect();
        // The texture coordinates the EE wrote over the model's.
        let edited;
        let model: &piney_data::model::Model = match &m.edits {
            Some(e) if !e.st.is_empty() => {
                let mut md = (*stored).clone();
                for &(mi, v, st) in &e.st {
                    if let Some(uv) = md.mmats.get_mut(mi as usize).and_then(|x| x.uvs.get_mut(v as usize)) {
                        *uv = st;
                    }
                }
                edited = md;
                &edited
            }
            _ => &stored,
        };
        let target_rcs: Vec<(u32, Rc<piney_data::model::Model>, f32)> =
            m.morph.iter().filter_map(|&(t, w)| file.models.get(&t).cloned().map(|r| (t, r, w))).collect();
        let targets: Vec<(&piney_data::model::Model, f32)> = target_rcs.iter().map(|(_, t, w)| (&**t, *w)).collect();
        let screen = piney_gs::convert::Screen { width: self.width, height: self.height, scale: 1.0 };
        // What every skin mmat of the model shares (made at its first).
        let mut skin_shared: Option<(Rc<[[f32; 16]]>, Rc<[[f32; 9]]>)> = None;
        let mut to_object: Option<Mat4> = None;
        for md in &m.mmats {
            let Some(mm) = model.mmats.get(md.index as usize) else { continue };
            let (tex_file, tex_ids) = match (&swap, sampled) {
                (_, Some(_)) => (m.file.as_str(), None),
                (Some((f, t, c)), _) => (f.as_str(), Some((*t, *c))),
                (None, _) => (m.file.as_str(), assets.material_texture(&m.file, mm.material, m)),
            };
            let img = tex_ids.and_then(|(t, c)| assets.image(tex_file, t, c));
            let tex_floor = img.as_ref().map(|i| i.floor);
            let split_img = img.clone();
            let full = img.as_ref().map_or((1.0, 1.0), |i| (i.w as f32, i.h as f32));
            // UVs are fractions of the whole texture; a region's tiles are
            // counted against its own size.
            let (region, size) = region_of(md.wrap, full);
            let tex = match (tex_ids, img) {
                (Some((t, c)), Some(img)) => {
                    let opaque = !m.tex.use_alpha || fixed_alpha(&m.state).is_some();
                    self.texture(hash_of(&(0u8, tex_file, t, c)), opaque, region, || Some(Src::Image(img))).map(|key| {
                        GlTex { key, linear: m.tex.filter == Filter::Linear, clamp: md.wrap == Wrap::Clamp }
                    })
                }
                _ => None,
            };
            let tex = match sampled {
                Some(_) => Some(GlTex { key: FRAME_COPY, linear: m.tex.filter == Filter::Linear, clamp: true }),
                None => tex,
            };
            let func = tex.map(|_| m.tex.func);
            let states = self.states(&m.state, tex, Some(md.alpha_ref));
            // Up to MORPH_TARGETS morph targets on a rigid mmat: the shader
            // blends them. (objects, targets and weights; None for more, or
            // another kind's.)
            let morph = match target_rcs.len() {
                0 => None,
                n if n <= MORPH_TARGETS && mm.kind == piney_data::model::Kind::Rigid => Some(Some(&target_rcs)),
                _ => Some(None),
            };
            let kind_bit = match (mm.kind, &morph) {
                (_, Some(_)) => GPU_MORPH,
                (piney_data::model::Kind::Rigid, None) => GPU_RIGID,
                (piney_data::model::Kind::Bone, None) => GPU_BONE,
                (piney_data::model::Kind::Skin, None) => GPU_SKIN,
                _ => 0,
            };
            if self.gpu_models
                && GPU_KINDS.load(Ordering::Relaxed) & kind_bit != 0
                && morph.is_none_or(|m| m.is_some())
                && (m.edits.is_none() || sampled.is_some() || gpu_edits && morph.is_none())
                && !mm.triangles.is_empty()
                && match mm.kind {
                    piney_data::model::Kind::Rigid | piney_data::model::Kind::Bone => {
                        mm.positions.len() <= usize::from(u16::MAX)
                    }
                    piney_data::model::Kind::Skin if gpu_edits && sampled.is_none() => false,
                    // Two entries a vertex at most, every slot one of the
                    // shader's.
                    piney_data::model::Kind::Skin => {
                        mm.skin.len() <= usize::from(u16::MAX)
                            && nodes.len() <= SKIN_NODES
                            && mm.skin.iter().all(|e| e.len() <= 2 && e.iter().all(|x| usize::from(x.slot) < SKIN_NODES))
                    }
                    piney_data::model::Kind::Shadow => false,
                }
            {
                let bone = mm.kind == piney_data::model::Kind::Bone;
                let skin = mm.kind == piney_data::model::Kind::Skin;
                // The frame copy costs the GPU a scene break: none for a
                // water mmat that is all off screen.
                if sampled.is_some() && !mm.kind.eq(&piney_data::model::Kind::Skin) {
                    let m4 = if bone { nodes.get(mm.slot.unwrap_or(0) as usize).copied().unwrap_or(to_screen) } else { to_screen };
                    if off_screen(&stored, mm, bone, m4, self.width, self.height) {
                        continue;
                    }
                }
                let node = |slot: u32| nodes.get(slot as usize).copied().unwrap_or(to_screen);
                let matrix = if bone { node(mm.slot.unwrap_or(0)) } else { to_screen };
                let lit_bone = bone && m.lights.is_some();
                let turn = if lit_bone {
                    let to_object = *to_object.get_or_insert_with(|| to_screen.inverse());
                    glam::Mat3::from_mat4(to_object * node(mm.slot.unwrap_or(0)))
                } else {
                    glam::Mat3::IDENTITY
                };
                let (skin_nodes, skin_bones) = if skin {
                    skin_shared
                        .get_or_insert_with(|| {
                            let to_object = *to_object.get_or_insert_with(|| to_screen.inverse());
                            let all: Vec<Mat4> = (0..SKIN_NODES as u32).map(node).collect();
                            let bones: Rc<[[f32; 9]]> = if m.lights.is_some() {
                                all.iter().map(|&n| glam::Mat3::from_mat4(to_object * n).to_cols_array()).collect()
                            } else {
                                Rc::new([])
                            };
                            (all.iter().map(Mat4::to_cols_array).collect(), bones)
                        })
                        .clone()
                } else {
                    (Rc::from([]), Rc::from([]))
                };
                let index = self.batch.meshes.len();
                let ts = morph.flatten().map_or(&[][..], |t| t.as_slice());
                let morph_objects: Vec<u32> = ts.iter().map(|t| t.0).collect();
                let mut morph_lanes = [[0.0; 3]; MORPH_TARGETS];
                for (l, t) in morph_lanes.iter_mut().zip(ts) {
                    *l = piney_data::model::lanes(t.2).map(f32::from);
                }
                // A morph's base under a marker no object id takes; each
                // target's differences under the target's id.
                let morphed = !morph_objects.is_empty();
                let morph_keys = morph_objects.iter().map(|&t| hash_of(&(file.id, m.model, md.index, vec![t]))).collect();
                let edited = match &m.edits {
                    Some(e) if gpu_edits && sampled.is_none() => edits_key(e, md.index).map(|h| (e.clone(), h)),
                    _ => None,
                };
                let base = hash_of(&(file.id, m.model, md.index, if morphed { vec![MORPH_BASE] } else { Vec::new() }));
                self.batch.meshes.push(MeshDraw {
                    key: edited.as_ref().map_or(base, |(_, h)| hash_of(&(base, *h))),
                    edits: edited.map(|(e, _)| e),
                    morph_keys,
                    morph_targets: ts.iter().map(|t| t.1.clone()).collect(),
                    morph_lanes,
                    model: stored.clone(),
                    mmat: md.index as usize,
                    matrix: matrix.to_cols_array(),
                    turn: turn.to_cols_array(),
                    renormalise: lit_bone,
                    nodes: skin_nodes,
                    bones: skin_bones,
                    lights: m.lights,
                    alpha: md.alpha,
                    uv_row: if sampled.is_some() {
                        [0.0; 2]
                    } else {
                        [f32::from(md.uv_row[0]) / 256.0, f32::from(md.uv_row[1]) / 256.0]
                    },
                    uv_scale: if sampled.is_some() { [1.0; 2] } else { [full.0 / size.0, full.1 / size.1] },
                    width: self.width,
                    height: self.height,
                    func,
                    fixed: fixed_alpha(&m.state),
                    fog: mesh_fog(m).0,
                    fog_colour: mesh_fog(m).1,
                    frame_uv: sampled.map(|(width, height)| FrameUv {
                        width,
                        height,
                        copy: std::mem::take(&mut first_sampled),
                        opaque: !m.tex.use_alpha || fixed_alpha(&m.state).is_some(),
                    }),
                    split: None,
                });
                // An alpha test's failing pass ([`Builder::states`]' second)
                // when no fragment can fail it: the least the vertex shader
                // gives (`finish`) times the texture's least texel.
                let passes = match states.first().and_then(|s| s.alpha_test) {
                    Some((method, reference))
                        if states.len() == 2 && ONE_PASS_WHEN_NONE_FAIL.load(Ordering::Relaxed)
                            || states.len() == 1 && OPAQUE_SPLIT.load(Ordering::Relaxed) =>
                    {
                        let vertex = match fixed_alpha(&m.state) {
                            Some(f) => f32::from(f),
                            None => {
                                let a = if m.lights.is_some() {
                                    128.0
                                } else {
                                    f32::from(assets.mmat_alpha_floor(file.id, m.model, md.index, &stored))
                                };
                                ((a * md.alpha + 0.0001).floor().clamp(0.0, 255.0) * 2.0).min(255.0)
                            }
                        };
                        let opaque = !m.tex.use_alpha || fixed_alpha(&m.state).is_some();
                        let texel = match (tex, tex_floor) {
                            (None, _) => 255.0,
                            (Some(_), _) if opaque => 255.0,
                            (Some(_), Some(a)) => (f32::from(a) * 2.0).min(255.0),
                            (Some(_), None) => 0.0,
                        };
                        let least = vertex * texel / 255.0;
                        let plain_blend = states[0].blend.is_none_or(|b| {
                            b.src == Factor::SrcAlpha && b.dst == Factor::OneMinusSrcAlpha && b.equation == Equation::Add
                        });
                        if none_fail(method, reference, least) {
                            // No fragment fails: drawn without the test
                            // (its `discard` costs the Vita's GPU its
                            // hidden-surface removal), and where every
                            // fragment's alpha is 1, without blending.
                            let opaque = least >= 255.0 && plain_blend && fixed_alpha(&m.state).is_none();
                            let state = if !OPAQUE_SPLIT.load(Ordering::Relaxed) {
                                states[0]
                            } else if opaque {
                                GlState { blend: None, alpha_test: None, ..states[0] }
                            } else {
                                GlState { alpha_test: None, ..states[0] }
                            };
                            self.batch.draws.push(GlDraw {
                                state,
                                first: 0,
                                count: 0,
                                mesh: Some(index),
                                shadow: None,
                                read: None,
                                copy: false,
                            });
                            continue;
                        } else {
                            // The triangles over opaque texels drawn apart
                            // ([`Split`]): where the source alpha is 1, so
                            // that blending gives the source and the test
                            // passes (and its failing pass draws nothing).
                            let split = match &split_img {
                                Some(img)
                                    if OPAQUE_SPLIT.load(Ordering::Relaxed)
                                        && fixed_alpha(&m.state).is_none()
                                        && sampled.is_none()
                                        && states[0].colour_write
                                        && plain_blend
                                        && none_fail(method, reference, 255.0) =>
                                {
                                    let mesh = &self.batch.meshes[index];
                                    let n = if mesh.is_skin() { mm.skin.len() } else { mm.positions.len() };
                                    let body = mm.kind != piney_data::model::Kind::Rigid || mesh.is_skin();
                                    let body = body && !mesh.is_morph();
                                    let scroll = mesh.uv_row.map(|r| r != 0.0);
                                    let key = hash_of(&(3u8, mesh.key, tex_file, tex_ids, scroll, format!("{:?}", md.wrap)));
                                    // The vertex shader's alpha (before
                                    // doubling) at least 128.
                                    let lit = m.lights.is_some();
                                    let alpha = md.alpha;
                                    let full = |i: usize| {
                                        let a = if lit { 128.0 } else { f32::from(mm.colours.get(i).map_or(128, |c| c[3])) };
                                        (a * alpha + 0.0001).floor() >= 128.0
                                    };
                                    // A lit fade has no vertex at 1: not
                                    // worked out (its alpha changes every
                                    // frame). An unlit one's key has the
                                    // alpha.
                                    let fading = alpha < 1.0;
                                    if lit && fading || !lit && fading && !(0..n).any(full) {
                                        None
                                    } else {
                                        let key = hash_of(&(key, lit, if fading { alpha.to_bits() } else { 0 }));
                                        split_kept(key, || split_of(mm, n, body, img, md.wrap, scroll, full))
                                    }
                                }
                                _ => None,
                            };
                            match split {
                                // Every triangle opaque: the mesh drawn once,
                                // plain.
                                Some(sp) if sp.opaque == sp.order.len() => {
                                    let plain = GlState { blend: None, alpha_test: None, ..states[0] };
                                    self.batch.draws.push(GlDraw {
                                        state: plain,
                                        first: 0,
                                        count: 0,
                                        mesh: Some(index),
                                        shadow: None,
                                        read: None,
                                        copy: false,
                                    });
                                    continue;
                                }
                                Some(sp) => {
                                    let (o, rest) = (sp.opaque * 3, (sp.order.len() - sp.opaque) * 3);
                                    self.batch.meshes[index].split = Some(sp);
                                    let plain = GlState { blend: None, alpha_test: None, ..states[0] };
                                    let part = |state: GlState, first: usize, count: usize| GlDraw {
                                        state,
                                        first,
                                        count,
                                        mesh: Some(index),
                                        shadow: None,
                                        read: None,
                                        copy: false,
                                    };
                                    self.batch.draws.push(part(plain, 0, o));
                                    for st in &states {
                                        self.batch.draws.push(part(*st, o, rest));
                                    }
                                    continue;
                                }
                                None => states.len(),
                            }
                        }
                    }
                    _ => states.len(),
                };
                for st in &states[..passes] {
                    self.batch.draws.push(GlDraw { state: *st, first: 0, count: 0, mesh: Some(index), shadow: None, read: None, copy: false });
                }
                continue;
            }
            if sampled.is_some() {
                // The frame's texture needs the GPU's copy.
                self.batch.skipped += 1;
                continue;
            }
            // What the EE wrote into this mmat's vertices.
            let mut morphed = if targets.is_empty() { None } else { model.morph(md.index as usize, &targets) };
            let mut colours = None;
            if let Some(e) = &m.edits {
                for &(_, v, z) in e.z.iter().filter(|e| e.0 == md.index) {
                    let p = morphed.get_or_insert_with(|| mm.positions.clone());
                    if let Some(p) = p.get_mut(v as usize) {
                        p[2] = z;
                    }
                }
                for &(_, v, rgb) in e.rgb.iter().filter(|e| e.0 == md.index) {
                    let c = colours.get_or_insert_with(|| mm.colours.clone());
                    if let Some(c) = c.get_mut(v as usize) {
                        c[..3].copy_from_slice(&rgb);
                    }
                }
            }
            let t0 = std::time::Instant::now();
            let gv = piney_gs::convert::mmat(
                model,
                md,
                morphed.as_deref(),
                colours.as_deref(),
                to_screen,
                &nodes,
                m.lights.as_ref(),
                m.reject_outside,
                m.div_z,
                screen,
                piney_gs::convert::Params::default(),
                0,
                None,
            );
            let (su, sv) = (full.0 / size.0, full.1 / size.1);
            let fixed = fixed_alpha(&m.state);
            let to_gl = |v: &piney_gs::convert::GVertex| {
                let [x, y, z, w] = v.clip;
                // convert's clip z is w * GS Z / 2^32; the batch's depth
                // curve, in GL's -w..w.
                let gs_z = if w != 0.0 { f64::from(z) / f64::from(w) * 4_294_967_296.0 } else { 0.0 };
                let nz = 2.0 * depth(gs_z as f32) - 1.0;
                let c = v.colour.map(|c| c.clamp(0.0, 255.0) as u8);
                GlVertex { pos: [x, y, nz * w, w], uv: [v.uv[0] * su, v.uv[1] * sv], rgba: Self::colour(c, func, fixed) }
            };
            let t1 = std::time::Instant::now();
            let tris: Vec<[GlVertex; 3]> = gv.chunks_exact(3).map(|t| [to_gl(&t[0]), to_gl(&t[1]), to_gl(&t[2])]).collect();
            for st in &states {
                for t in &tris {
                    self.push(st, *t);
                }
            }
            let t2 = std::time::Instant::now();
            if CONVERT_LOG.load(Ordering::Relaxed) {
                eprintln!(
                    "convert: {} model {} mmat {} {:?} {} positions {} skin -> {} tris; morph {} edits {}, {:?}",
                    m.file,
                    m.model,
                    md.index,
                    mm.kind,
                    mm.positions.len(),
                    mm.skin.len(),
                    gv.len() / 3,
                    targets.len(),
                    m.edits.is_some(),
                    t1 - t0
                );
            }
            self.batch.convert_time += t1 - t0;
            self.batch.to_gl_time += t2 - t1;
        }
    }
}

impl<'a> Builder<'a> {
    /// A pass of GPU volumes, drawn where it stands.
    fn shadow(&mut self, s: &'a piney_draw::ShadowPass) {
        let (w, h) = (self.width as u16, self.height as u16);
        let state = GlState {
            tex: None,
            blend: None,
            alpha_test: None,
            z_test: ZTest::Always,
            z_write: false,
            colour_write: true,
            scissor: Scissor { x0: 0, y0: 0, x1: w.saturating_sub(1), y1: h.saturating_sub(1) },
        };
        self.batch.draws.push(GlDraw { state, first: 0, count: 0, mesh: None, shadow: Some(self.batch.shadows.len()), read: None, copy: false });
        self.batch.shadows.push(s);
    }
}

/// `frame`'s GPU work, textures read through `assets`.
pub fn batch<'a>(frame: &'a Frame, assets: &mut Assets) -> Batch<'a> {
    batch_with(frame, assets, false)
}

/// [`batch`], with `gpu_models` the rigid and bone model mmats left to the
/// GPU as [`MeshDraw`]s.
pub fn batch_with<'a>(frame: &'a Frame, assets: &mut Assets, gpu_models: bool) -> Batch<'a> {
    let mut b = Builder {
        width: f32::from(frame.width.max(1)),
        height: f32::from(frame.height.max(1)),
        gpu_models,
        batch: Batch {
            width: frame.width,
            height: frame.height,
            clear: [frame.clear.0[0], frame.clear.0[1], frame.clear.0[2]],
            // As many as the last frame had: growing by doubling copies
            // the whole list each time, slow on the Vita.
            verts: Vec::with_capacity(LAST_VERTS.load(Ordering::Relaxed)),
            draws: Vec::new(),
            meshes: Vec::new(),
            shadows: Vec::new(),
            textures: Vec::new(),
            skipped: 0,
            convert_time: std::time::Duration::ZERO,
            to_gl_time: std::time::Duration::ZERO,
        },
        seen: HashMap::default(),
        upload_keys: HashMap::default(),
        reading: None,
        new_run: false,
        copy_next: false,
        read_rows: None,
    };
    for cmd in &frame.cmds {
        match cmd {
            Cmd::Prim(p) => b.prim(p, frame, assets),
            Cmd::Model(m) => b.model(m, assets),
            Cmd::Shadow(s) if s.groups.iter().any(|g| !g.volumes.is_empty()) => b.shadow(s),
            Cmd::Shadow(_) => b.batch.skipped += 1,
        }
    }
    LAST_VERTS.store(b.batch.verts.len(), Ordering::Relaxed);
    b.batch
}

/// The last batch's vertex count.
static LAST_VERTS: AtomicUsize = AtomicUsize::new(0);

/// Which mmats [`batch_with`]'s GPU route takes, by kind: [`GPU_RIGID`],
/// [`GPU_BONE`], [`GPU_SKIN`], [`GPU_MORPH`] (all by default); the rest
/// stay on the CPU. For checking one kind's shader against the CPU's.
/// Not for play: each CPU-converted mmat on stderr.
pub static CONVERT_LOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub static GPU_KINDS: AtomicU8 = AtomicU8::new(0x0f);
pub const GPU_RIGID: u8 = 1;
pub const GPU_BONE: u8 = 2;
pub const GPU_SKIN: u8 = 4;
pub const GPU_MORPH: u8 = 8;

#[cfg(test)]
mod depth_tests {
    use super::depth;

    /// Within two f32 steps of libm's form, and never decreasing.
    #[test]
    fn depth_is_libms_and_monotonic() {
        let libm = |z: f32| ((f64::from(z.max(0.0)) + 1.0).log2() / 32.0).min(1.0) as f32;
        let mut x = 0x1234_5678u32;
        let mut prev = (0.0f32, 0.0f32);
        let mut zs: Vec<f32> = (0..2_000_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                f32::from_bits(x >> 1) // positive, every exponent
            })
            .filter(|z| z.is_finite())
            .collect();
        zs.extend((0..100_000).map(|n| n as f32));
        zs.extend([0.0, -1.0, f32::INFINITY, 4_294_967_296.0, 3000.0, 3001.0]);
        zs.sort_by(f32::total_cmp);
        for &z in &zs {
            let (a, b) = (depth(z), libm(z));
            assert!((a.to_bits() as i64 - b.to_bits() as i64).abs() <= 2, "{z}: {a} {b}");
            assert!(a >= prev.0 || z < prev.1, "not monotonic at {z}");
            prev = (a, z);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_common_blends_are_exact() {
        let mix = gl_blend(&Blend::MIX);
        assert_eq!((mix.src, mix.dst, mix.equation), (Factor::SrcAlpha, Factor::OneMinusSrcAlpha, Equation::Add));
        let add = gl_blend(&Blend::ADD);
        assert_eq!((add.src, add.dst, add.equation), (Factor::SrcAlpha, Factor::One, Equation::Add));
        let sub = gl_blend(&Blend::SUB);
        assert_eq!((sub.src, sub.dst, sub.equation), (Factor::SrcAlpha, Factor::One, Equation::ReverseSubtract));
        let mul = gl_blend(&Blend::DEST_MUL);
        assert_eq!((mul.src, mul.dst, mul.equation), (Factor::One, Factor::SrcAlpha, Equation::Add));
        let rep = gl_blend(&Blend::REPLACE);
        assert_eq!((rep.src, rep.dst, rep.constant), (Factor::ConstAlpha, Factor::OneMinusConstAlpha, 0xff));
    }

    #[test]
    fn a_sprite_is_two_triangles_in_clip_space() {
        let mut f = Frame::new();
        f.cmds.push(Cmd::Prim(Prim {
            kind: PrimKind::Sprite,
            gouraud: false,
            state: piney_draw::DrawState::sprite(Blend::MIX, None),
            verts: vec![
                piney_draw::Vertex { x: 0.0, y: 0.0, ..Default::default() },
                piney_draw::Vertex { x: 512.0, y: 448.0, rgba: piney_draw::Rgba::new(10, 20, 30, 0x80), ..Default::default() },
            ],
        }));
        let mut assets = Assets::new(std::sync::Arc::new(piney_data::archive::Archive::new(Vec::new()).unwrap()));
        let b = batch(&f, &mut assets);
        assert_eq!(b.draws.len(), 1);
        assert_eq!(b.verts.len(), 6);
        assert_eq!(b.verts[0].rgba, [10, 20, 30, 0xff]);
        assert!((b.verts[0].pos[0] + 1.0 - 1.0 / 512.0).abs() < 1e-6);
        assert!((b.verts[0].pos[1] - (1.0 - 1.0 / 448.0)).abs() < 1e-6);
    }
}
