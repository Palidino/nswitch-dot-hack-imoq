//! A [`Batch`] drawn with fixed-function GL 1.x and nothing else: client
//! vertex arrays, GL_MODULATE, glBlendFuncSeparate / glBlendEquation (no
//! glBlendColor: the batch puts a fixed blend alpha in the vertices),
//! glAlphaFunc, the depth test and glScissor. On the Vita those are vitaGL's;
//! the `gl_probe` example links the same file against Mesa's OSMesa to check
//! the pictures on a PC.
//!
//! Textures are uploaded the first time a batch names them and kept on the
//! GPU by their key; one not drawn for [`KEEP_FRAMES`] frames is deleted,
//! and past [`BUDGET`] bytes the least recently drawn go first. A movie's
//! frames are uploads with keys of their own (one ~0.9 MB texture a frame),
//! which filled the Vita's video memory in a few seconds and stalled vitaGL.
//!
//! A model textured with the frame point-sampled small (the water,
//! `FrameUv`) is drawn after the picture so far is copied into a small
//! texture with glBlitFramebuffer (nearest: each texel the pixel at its
//! centre, as the GS's copy). vitaGL does that blit as a GPU draw, ending
//! the scene there; GXM keeps the depth buffer across a scene's end only
//! when told to, so a frame that copies stores it in the scene before the
//! copy and loads it in the scene after ([`keep_depth`]); without them the
//! rest of the frame's depth-tested draws failed on the console.
//!
//! A primitive textured from the picture (`FrameRead`: the depth shades,
//! the raster noise, feedback) samples an RGB copy of the window made the
//! same way: before the draw when it says (the batch's `GlDraw::copy`),
//! resampled to its size when scaled, or for the last frame's picture the
//! window kept at the end of a frame that read it.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::c_void;

use piney_desktop::soft::batch::{
    Batch, Equation, FRAME_COPY, FRAME_READ, Factor, FrameRead, GlBlend, GlState, GlVertex, Src,
};
use piney_draw::{Compare, ZTest};

#[path = "gl_models.rs"]
mod models;
#[path = "gl_shadows.rs"]
mod shadows;

/// [`shadows::SKIP`], for timing.
#[allow(dead_code)]
pub fn shadow_skip(bits: u8) {
    shadows::SKIP.store(bits, std::sync::atomic::Ordering::Relaxed);
}

/// A texture not drawn for this many frames is deleted from the GPU.
pub const KEEP_FRAMES: u64 = 600;

/// How long a texture uploaded before its first draw is kept as if just
/// drawn ([`Renderer::preupload`]): two minutes.
pub const PREUPLOAD_GRACE: u64 = 3600;

/// Texel bytes kept on the GPU before the least recently drawn textures
/// are deleted (never one drawn this frame).
pub const BUDGET: usize = 48 << 20;

/// [`BUDGET`] with HD textures on: a replacement is 16 times the bytes
/// of the texture it replaces (four times across, DXT5's byte a texel,
/// its mip levels a third more).
pub const HD_BUDGET: usize = 1024 << 20;

/// Replacements put on the GPU a frame at most ([`Renderer::draw`]), so a
/// room's worth does not hold one frame: sixty a second.
pub const HD_A_FRAME: usize = 1;

unsafe extern "C" {
    fn glViewport(x: i32, y: i32, w: i32, h: i32);
    fn glScissor(x: i32, y: i32, w: i32, h: i32);
    fn glEnable(cap: u32);
    fn glDisable(cap: u32);
    fn glClear(mask: u32);
    fn glFinish();
    fn glReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, out: *mut c_void);
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn glClearDepth(d: f64);
    fn glClearStencil(s: i32);
    fn glStencilMask(mask: u32);
    fn glBlendFuncSeparate(src_rgb: u32, dst_rgb: u32, src_alpha: u32, dst_alpha: u32);
    fn glBlendEquation(mode: u32);
    fn glAlphaFunc(func: u32, reference: f32);
    fn glDepthFunc(func: u32);
    fn glDepthMask(flag: u8);
    fn glColorMask(r: u8, g: u8, b: u8, a: u8);
    fn glMatrixMode(mode: u32);
    fn glLoadIdentity();
    fn glTranslatef(x: f32, y: f32, z: f32);
    fn glGenTextures(n: i32, ids: *mut u32);
    fn glDeleteTextures(n: i32, ids: *const u32);
    fn glBindTexture(target: u32, id: u32);
    fn glTexParameteri(target: u32, pname: u32, param: i32);
    fn glTexEnvi(target: u32, pname: u32, param: i32);
    fn glCompressedTexImage2D(
        target: u32,
        level: i32,
        internal: u32,
        w: i32,
        h: i32,
        border: i32,
        size: i32,
        data: *const c_void,
    );
    fn glTexImage2D(
        target: u32,
        level: i32,
        internal: i32,
        w: i32,
        h: i32,
        border: i32,
        format: u32,
        ty: u32,
        data: *const c_void,
    );
    fn glEnableClientState(array: u32);
    fn glVertexPointer(size: i32, ty: u32, stride: i32, ptr: *const c_void);
    fn glTexCoordPointer(size: i32, ty: u32, stride: i32, ptr: *const c_void);
    fn glColorPointer(size: i32, ty: u32, stride: i32, ptr: *const c_void);
    fn glDrawArrays(mode: u32, first: i32, count: i32);
    fn glDisableClientState(array: u32);
    fn glGenFramebuffers(n: i32, ids: *mut u32);
    fn glBindFramebuffer(target: u32, id: u32);
    fn glFramebufferTexture2D(target: u32, attachment: u32, textarget: u32, texture: u32, level: i32);
    fn glBlitFramebuffer(
        sx0: i32,
        sy0: i32,
        sx1: i32,
        sy1: i32,
        dx0: i32,
        dy0: i32,
        dx1: i32,
        dy1: i32,
        mask: u32,
        filter: u32,
    );
}

/// vitaGL needed the screen's depth stored and loaded around a blit (GXM
/// ends its scene there); Mesa keeps a framebuffer's depth whatever is bound.
unsafe fn keep_depth(_load: bool, _store: bool) {}

const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
const GL_DRAW_FRAMEBUFFER: u32 = 0x8CA9;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;

const GL_TRIANGLES: u32 = 0x0004;
const GL_NEVER: u32 = 0x0200;
const GL_LESS: u32 = 0x0201;
const GL_EQUAL: u32 = 0x0202;
const GL_LEQUAL: u32 = 0x0203;
const GL_GREATER: u32 = 0x0204;
const GL_NOTEQUAL: u32 = 0x0205;
const GL_GEQUAL: u32 = 0x0206;
const GL_ALWAYS: u32 = 0x0207;
const GL_ZERO: u32 = 0;
const GL_ONE: u32 = 1;
const GL_SRC_ALPHA: u32 = 0x0302;
const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const GL_DST_ALPHA: u32 = 0x0304;
const GL_ONE_MINUS_DST_ALPHA: u32 = 0x0305;
const GL_CONSTANT_ALPHA: u32 = 0x8003;
const GL_ONE_MINUS_CONSTANT_ALPHA: u32 = 0x8004;
const GL_FUNC_ADD: u32 = 0x8006;
const GL_FUNC_SUBTRACT: u32 = 0x800A;
const GL_FUNC_REVERSE_SUBTRACT: u32 = 0x800B;
const GL_DEPTH_TEST: u32 = 0x0B71;
const GL_ALPHA_TEST: u32 = 0x0BC0;
const GL_BLEND: u32 = 0x0BE2;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
const GL_DEPTH_BUFFER_BIT: u32 = 0x0100;
const GL_STENCIL_BUFFER_BIT: u32 = 0x0400;
const GL_PROJECTION: u32 = 0x1701;
const GL_MODELVIEW: u32 = 0x1700;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_NEAREST: i32 = 0x2600;
const GL_LINEAR: i32 = 0x2601;
const GL_NEAREST_MIPMAP_NEAREST: i32 = 0x2700;
const GL_LINEAR_MIPMAP_LINEAR: i32 = 0x2703;
const GL_TEXTURE_MAX_LEVEL: u32 = 0x813D;
const GL_COMPRESSED_RGBA_S3TC_DXT5_EXT: u32 = 0x83F3;
const GL_REPEAT: i32 = 0x2901;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_TEXTURE_ENV: u32 = 0x2300;
const GL_TEXTURE_ENV_MODE: u32 = 0x2200;
const GL_MODULATE: i32 = 0x2100;
const GL_RGBA: u32 = 0x1908;
const GL_RGB: u32 = 0x1907;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_FLOAT: u32 = 0x1406;
const GL_VERTEX_ARRAY: u32 = 0x8074;
const GL_COLOR_ARRAY: u32 = 0x8076;
const GL_TEXTURE_COORD_ARRAY: u32 = 0x8078;

/// Where the picture goes in the window: GL's bottom-left origin.
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// Widescreen: the whole window (its width and height), which the
    /// picture fills at the scale it has in `x`..`w` - 3D past the frame's
    /// sides shows at the window's sides, 2D stays the frame's shape in
    /// the middle but for a piece spanning the whole frame (a fade, a
    /// flash), which spans the window.
    pub wide: Option<(i32, i32)>,
}

impl Viewport {
    /// The clip-space x scale that keeps the frame's own scale over the
    /// whole window (1 when not wide).
    pub fn wide_scale(&self) -> f32 {
        self.wide.map_or(1.0, |(w, _)| self.w as f32 / w as f32)
    }
}

/// The copies of the picture the frame makes while it draws: the water's
/// (one a model), and the [`FrameRead`] draws' ([`GlDraw::copy`]).
fn copies_in(b: &Batch) -> usize {
    let mut n = 0;
    let mut copied = None;
    for d in &b.draws {
        if let Some(m) = d.mesh
            && b.meshes[m].frame_uv.is_some_and(|f| f.copy)
            && copied != Some(m)
        {
            copied = Some(m);
            n += 1;
        }
        n += usize::from(d.copy && matches!(d.read, Some(FrameRead::Current | FrameRead::Scaled { .. })));
    }
    n
}

/// Whether clip-space triangle `t` is 2D and spans the frame's whole
/// width: drawn across the whole window when wide if untextured (a fade, a
/// flash, a cutscene's bars; a movie or a picture keeps its shape).
fn spans_frame(t: &[GlVertex]) -> bool {
    t.iter().all(|v| v.pos[3] == 1.0)
        && t.iter().any(|v| v.pos[0] <= -0.99)
        && t.iter().any(|v| v.pos[0] >= 0.99)
}

/// The triangles (by vertex index / 3) of translucent textured 2D layers
/// that cover the whole frame - the menus' tinted backdrop, tiles of one
/// colour drawn one after another - which a wide view stretches across the
/// window like [`spans_frame`]'s fades. A run is consecutive such triangles
/// (across draws) of one vertex colour; it is a layer when its triangles'
/// area is the frame's and it reaches the frame's four edges.
fn frame_layers(b: &Batch) -> Vec<bool> {
    let mut marked = vec![false; b.verts.len() / 3];
    let mut run: Vec<usize> = Vec::new();
    let mut colour = [0u8; 4];
    let close = |run: &mut Vec<usize>, marked: &mut Vec<bool>| {
        let (mut area, mut lo, mut hi) = (0.0f32, [f32::MAX; 2], [f32::MIN; 2]);
        for &i in run.iter() {
            let t = &b.verts[i * 3..i * 3 + 3];
            for v in t {
                for a in 0..2 {
                    lo[a] = lo[a].min(v.pos[a]);
                    hi[a] = hi[a].max(v.pos[a]);
                }
            }
            let (p, q, r) = (t[0].pos, t[1].pos, t[2].pos);
            area += ((q[0] - p[0]) * (r[1] - p[1]) - (r[0] - p[0]) * (q[1] - p[1])).abs() / 2.0;
        }
        if area >= 3.9 && lo.iter().all(|&l| l <= -0.99) && hi.iter().all(|&h| h >= 0.99) {
            for &i in run.iter() {
                marked[i] = true;
            }
        }
        run.clear();
    };
    for d in b.draws.iter().filter(|d| d.mesh.is_none() && d.shadow.is_none()) {
        for i in d.first / 3..(d.first + d.count) / 3 {
            let t = &b.verts[i * 3..i * 3 + 3];
            let layer = d.read.is_none()
                && d.state.tex.is_some()
                && t.iter().all(|v| v.pos[3] == 1.0 && v.rgba == t[0].rgba)
                && t[0].rgba[3] < 255;
            if !layer || (!run.is_empty() && t[0].rgba != colour) {
                close(&mut run, &mut marked);
            }
            if layer {
                colour = t[0].rgba;
                run.push(i);
            }
        }
    }
    close(&mut run, &mut marked);
    marked
}

/// The textures on the GPU, and the frame count that ages them.
/// The kinds of draw [`Renderer::skip`] leaves out, by number from 1.
pub const SKIP_KINDS: [&str; 6] = [
    "tested writing depth",
    "tested not writing depth",
    "(drawn) tested writing depth untested",
    "(drawn) tested not writing depth untested",
    "(drawn) all tested untested",
    "prims",
];

fn skipped(kind: u8, d: &piney_desktop::soft::batch::GlDraw, b: &Batch) -> bool {
    let mesh = d.mesh.map(|i| &b.meshes[i]);
    let s = &d.state;
    match kind {
        1 => mesh.is_some() && s.alpha_test.is_some() && s.z_write,
        2 => mesh.is_some() && s.alpha_test.is_some() && !s.z_write,
        6 => mesh.is_none() && d.shadow.is_none(),
        _ => false,
    }
}

#[derive(Default)]
pub struct Renderer {
    /// key -> (GL id, (linear, clamp) last set, frame last drawn, bytes,
    /// an HD replacement with mip levels).
    textures: HashMap<u64, (u32, Option<(bool, bool)>, u64, usize, bool)>,
    /// HD textures' loader ([`crate::hd`]), when they are on.
    pub hd: Option<crate::hd::Loader>,
    /// Replacements asked for and put on the GPU.
    pub hd_counts: crate::hd::Counts,
    /// Textures held whose replacement has been asked for.
    hd_asked: std::collections::HashSet<u64>,
    /// The bytes of every texture held.
    bytes: usize,
    frame: u64,
    /// GL state as last set, so a run with the same state sets nothing.
    last: Option<GlState>,
    /// The batch's GPU-placed models ([`models`]).
    models: models::Models,
    /// Where the draws' time goes, summed until [`Renderer::take_times`]:
    /// (seconds, calls) of texture uploads, state setting, model draws and
    /// prim draws, and the clear and set-up before them.
    pub times: GlTimes,
    /// Whether [`Renderer::times`] is kept (its clock costs ~1 us a read on
    /// the Vita, twice a draw).
    pub profile: bool,
    /// A kind of draw left out (the `gpuskip` flag's diagnostics; 0 none):
    /// [`SKIP_KINDS`].
    pub skip: u8,
    /// Wide, in the game's 2D menus (the title, the desktop, the top page):
    /// what is drawn at the frame's scale - textured 2D pieces, models
    /// fitted `WideFit::Frame` - is cut at the frame's sides, where the
    /// menus park windows and slide words in from out of sight. Stretched
    /// and edge models, frame layers ([`frame_layers`]) and untextured
    /// fades still span the window.
    pub clip_frame: bool,
    /// Whether the scissor in place is [`Renderer::clip_frame`]'s, not the
    /// state's (the next `set` puts the state's back).
    clipped: bool,
    /// The batch's vertices with x scaled for a wide view.
    wide_verts: Vec<GlVertex>,
    /// The frame copy `FrameUv` draws sample: texture, framebuffer, size.
    frame_copy: Option<(u32, u32, i32, i32)>,
    /// Frame copies made so far.
    pub frame_copies: u64,
    /// The shadow volumes' program and meshes.
    pub shadows: shadows::Shadows,
    /// What [`keep_depth`] was last set to.
    keeping_depth: (bool, bool),
    /// The copies [`FrameRead`] draws sample (RGB: the GS ignores their
    /// alpha): the picture so far, it resampled by size, and the last
    /// frame's, which is kept only after a frame that read it.
    read_current: Option<(u32, u32, i32, i32)>,
    read_scaled: Vec<(u32, u32, i32, i32)>,
    read_previous: Option<(u32, u32, i32, i32)>,
    /// The last frame's picture is in `read_previous`.
    previous_kept: bool,
    /// The copy the next FRAME_READ texture binds.
    read_tex: u32,
}

/// [`Renderer::times`].
#[derive(Clone, Copy, Debug, Default)]
pub struct GlTimes {
    pub upload: (f64, u32),
    pub state: (f64, u32),
    pub models: (f64, u32),
    pub prims: (f64, u32),
    pub setup: (f64, u32),
}

fn factor(f: Factor) -> u32 {
    match f {
        Factor::Zero => GL_ZERO,
        Factor::One => GL_ONE,
        Factor::SrcAlpha => GL_SRC_ALPHA,
        Factor::OneMinusSrcAlpha => GL_ONE_MINUS_SRC_ALPHA,
        Factor::DstAlpha => GL_DST_ALPHA,
        Factor::OneMinusDstAlpha => GL_ONE_MINUS_DST_ALPHA,
        Factor::ConstAlpha => GL_CONSTANT_ALPHA,
        Factor::OneMinusConstAlpha => GL_ONE_MINUS_CONSTANT_ALPHA,
    }
}

fn compare(c: Compare) -> u32 {
    match c {
        Compare::Never => GL_NEVER,
        Compare::Always => GL_ALWAYS,
        Compare::Less => GL_LESS,
        Compare::LEqual => GL_LEQUAL,
        Compare::Equal => GL_EQUAL,
        Compare::GEqual => GL_GEQUAL,
        Compare::Greater => GL_GREATER,
        Compare::NotEqual => GL_NOTEQUAL,
    }
}

impl Renderer {
    /// Textures held on the GPU.
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// Whether models can be left to the GPU (`batch_with`): the model
    /// shaders built. Builds them on the first call.
    pub fn models_ready(&mut self) -> bool {
        self.models.ready()
    }

    /// `meshes`' buffers made now (a scene's models, as it sets up): how
    /// many were new.
    pub fn prebuild(&mut self, meshes: &[piney_desktop::soft::batch::MeshDraw]) -> usize {
        // SAFETY: the renderer's context is current outside `draw`.
        unsafe { self.models.prebuild(meshes) }
    }

    /// `textures` uploaded now (a scene's models', as it sets up), kept as
    /// if drawn [`PREUPLOAD_GRACE`] frames from now: the models may come
    /// into view long after. How many were new.
    pub fn preupload(&mut self, textures: &[(u64, bool, piney_desktop::soft::batch::TexSource)]) -> usize {
        let before = self.textures.len();
        // SAFETY: the renderer's context is current outside `draw`.
        unsafe {
            self.upload_each(textures, self.frame + PREUPLOAD_GRACE);
            glBindTexture(GL_TEXTURE_2D, 0);
        }
        self.last = None;
        self.textures.len() - before
    }

    /// Meshes made again after being deleted, so far.
    pub fn remade(&self) -> u32 {
        self.models.remade
    }

    /// Time spent making model meshes' buffers so far, and how many.
    pub fn built(&self) -> (f64, u32) {
        self.models.built
    }

    /// The skin shader's variants' names ([`models::SKIN_VARIANTS`]); the
    /// first is the one drawn unless [`Renderer::set_skin_variant`] says.
    #[allow(dead_code)]
    pub fn skin_variants(&self) -> Vec<&'static str> {
        models::SKIN_VARIANTS.iter().map(|v| v.0).collect()
    }

    #[allow(dead_code)]
    pub fn set_skin_variant(&mut self, v: usize) {
        self.models.skin_variant = v;
    }

    /// Model meshes held on the GPU, and their bytes.
    pub fn mesh_count(&self) -> usize {
        self.models.count()
    }

    pub fn mesh_bytes(&self) -> usize {
        self.models.bytes()
    }

    /// What is drawn in `view` so far, RGBA rows bottom up.
    #[allow(dead_code)]
    pub fn read(&self, view: Viewport) -> Vec<u8> {
        let mut px = vec![0u8; (view.w * view.h * 4) as usize];
        // SAFETY: `px` holds the rectangle's RGBA bytes.
        unsafe {
            glFinish();
            glReadPixels(view.x, view.y, view.w, view.h, 0x1908, 0x1401, px.as_mut_ptr().cast());
        }
        px
    }

    /// The batch drawn into `view`, after clearing the whole window to
    /// black and the picture to the frame's colour.
    pub fn draw(&mut self, b: &Batch, view: Viewport) {
        self.frame += 1;
        self.last = None;
        // SAFETY: plain GL calls on the current context; every pointer is
        // to memory that outlives the call (the batch's vertices, a
        // texture's texels).
        unsafe {
            // Before the clear, which begins the frame's first scene: stored
            // when the frame copies.
            let mut copies = copies_in(b);
            self.keep_depth(false, copies > 0);
            glMatrixMode(GL_PROJECTION);
            glLoadIdentity();
            glMatrixMode(GL_MODELVIEW);
            glLoadIdentity();
            glDisable(GL_SCISSOR_TEST);
            glDepthMask(1);
            glColorMask(1, 1, 1, 1);
            glClearColor(0.0, 0.0, 0.0, 1.0);
            glClearDepth(0.0);
            // The stencil 0 for the shadow passes (gl_shadows).
            glClearStencil(0);
            glStencilMask(0xff);
            glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT);
            let (wx, wy, ww, wh) = match view.wide {
                Some((w, h)) => (0, 0, w, h),
                None => (view.x, view.y, view.w, view.h),
            };
            glViewport(wx, wy, ww, wh);
            glEnable(GL_SCISSOR_TEST);
            glScissor(wx, wy, ww, wh);
            // The GS clears alpha to 0 (`Canvas::new`).
            let [r, g, bl] = b.clear.map(|c| f32::from(c) / 255.0);
            glClearColor(r, g, bl, 0.0);
            glClear(GL_COLOR_BUFFER_BIT);
            glTexEnvi(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_MODULATE);
            let t0 = std::time::Instant::now();
            self.upload(b);
            self.take_hd();
            let t1 = std::time::Instant::now();
            self.times.upload.0 += (t1 - t0).as_secs_f64();
            self.times.upload.1 += b.textures.len() as u32;
            let k = view.wide_scale();
            // The batch puts a vertex half a frame pixel right and down
            // (where the GS samples against where GL does); scaled up to the
            // window that is more than half a window pixel, so a sprite from
            // the frame's corner (a fade, the menus' backdrop) left the
            // window's first row and column out. Just under half a window
            // pixel instead (7/16: exactly half puts a frame pixel's edge
            // through a window pixel's centre, which GL may leave out): the
            // models' and shadows' shaders add it after scaling, the
            // fixed-function draws get it from the projection (and below,
            // for those not scaled by k, the rest).
            let (fw, fh) = (f32::from(b.width.max(1)), f32::from(b.height.max(1)));
            let pixel = [0.875 / ww.max(1) as f32, 0.875 / wh.max(1) as f32];
            glMatrixMode(GL_PROJECTION);
            glLoadIdentity();
            glTranslatef(pixel[0] - k / fw, 1.0 / fh - pixel[1], 0.0);
            glMatrixMode(GL_MODELVIEW);
            let unscaled_x = (k - 1.0) / fw;
            self.models.begin(k, pixel);
            if b.verts.is_empty() && b.meshes.is_empty() && b.shadows.is_empty() {
                return;
            }
            let stride = std::mem::size_of::<GlVertex>() as i32;
            let reads = b.draws.iter().any(|d| d.read.is_some());
            let layers = if view.wide.is_some() { frame_layers(b) } else { Vec::new() };
            let base = if view.wide.is_some() || reads {
                self.wide_verts.clear();
                self.wide_verts.extend_from_slice(&b.verts);
                for d in b.draws.iter().filter(|d| d.mesh.is_none() && d.shadow.is_none()) {
                    let run = &mut self.wide_verts[d.first..d.first + d.count];
                    if d.read.is_some() {
                        // The copies span the window and are stored bottom
                        // up; such a draw spans the window too.
                        if models::FRAME_COPY_FLIPPED {
                            for v in run {
                                v.uv[1] = 1.0 - v.uv[1];
                            }
                        }
                        continue;
                    }
                    if view.wide.is_none() {
                        continue;
                    }
                    for (j, t) in run.chunks_exact_mut(3).enumerate() {
                        let layer = layers[d.first / 3 + j];
                        if !layer && (d.state.tex.is_some() || !spans_frame(t)) {
                            for v in t {
                                v.pos[0] *= k;
                            }
                        } else {
                            for v in t {
                                v.pos[0] += unscaled_x * v.pos[3];
                            }
                        }
                    }
                }
                self.wide_verts.as_ptr().cast::<u8>()
            } else {
                b.verts.as_ptr().cast::<u8>()
            };
            glEnableClientState(GL_VERTEX_ARRAY);
            glEnableClientState(GL_TEXTURE_COORD_ARRAY);
            glEnableClientState(GL_COLOR_ARRAY);
            glVertexPointer(4, GL_FLOAT, stride, base.cast());
            glTexCoordPointer(2, GL_FLOAT, stride, base.add(16).cast());
            glColorPointer(4, GL_UNSIGNED_BYTE, stride, base.add(24).cast());
            // In a run of model meshes the client arrays are off.
            let mut in_models = false;
            let profile = self.profile;
            let mut clock = std::time::Instant::now();
            let mut lap = |slot: &mut (f64, u32)| {
                if !profile {
                    return;
                }
                let now = std::time::Instant::now();
                slot.0 += (now - clock).as_secs_f64();
                slot.1 += 1;
                clock = now;
            };
            lap(&mut self.times.setup);
            let mut copied = None;
            for d in &b.draws {
                if self.skip != 0 && skipped(self.skip, d, b) {
                    continue;
                }
                if let Some(i) = d.mesh
                    && let Some(f) = b.meshes[i].frame_uv
                    && f.copy
                    && copied != Some(i)
                {
                    copied = Some(i);
                    if in_models {
                        self.models.end();
                        glEnableClientState(GL_VERTEX_ARRAY);
                        glEnableClientState(GL_TEXTURE_COORD_ARRAY);
                        glEnableClientState(GL_COLOR_ARRAY);
                        in_models = false;
                    }
                    // Another copy later this frame needs the depth stored
                    // again.
                    copies = copies.saturating_sub(1);
                    self.copy_frame(f, (wx, wy, ww, wh), view, copies > 0);
                    self.last = None;
                }
                if let Some(read) = d.read {
                    if in_models {
                        self.models.end();
                        glEnableClientState(GL_VERTEX_ARRAY);
                        glEnableClientState(GL_TEXTURE_COORD_ARRAY);
                        glEnableClientState(GL_COLOR_ARRAY);
                        in_models = false;
                    }
                    let window = (wx, wy, ww, wh);
                    let copied = match read {
                        FrameRead::Current if !d.copy => self.read_current,
                        FrameRead::Current => {
                            copies = copies.saturating_sub(1);
                            let mut c = self.read_current;
                            self.blit_window(&mut c, ww, wh, window, false, copies > 0);
                            self.read_current = c;
                            c
                        }
                        FrameRead::Scaled { width, height } => {
                            copies = copies.saturating_sub(1);
                            // Wide, more across at the same spacing.
                            let cw = ((i32::from(width.max(1)) * ww) as f32 / view.w.max(1) as f32).round() as i32;
                            let ch = i32::from(height.max(1));
                            let (cw, ch) = (cw.max(1), ch);
                            let at = self.read_scaled.iter().position(|c| (c.2, c.3) == (cw, ch));
                            let mut c = at.map(|i| self.read_scaled[i]);
                            self.blit_window(&mut c, cw, ch, window, true, copies > 0);
                            match (at, c) {
                                (Some(i), Some(c)) => self.read_scaled[i] = c,
                                (None, Some(c)) => self.read_scaled.push(c),
                                _ => {}
                            }
                            c
                        }
                        FrameRead::Previous if self.previous_kept => self.read_previous,
                        FrameRead::Previous => None,
                    };
                    let Some((tex, ..)) = copied else { continue };
                    self.read_tex = tex;
                    self.last = None;
                }
                if let Some(si) = d.shadow {
                    if in_models {
                        self.models.end();
                        glEnableClientState(GL_VERTEX_ARRAY);
                        glEnableClientState(GL_TEXTURE_COORD_ARRAY);
                        glEnableClientState(GL_COLOR_ARRAY);
                        in_models = false;
                    }
                    glScissor(wx, wy, ww, wh);
                    self.shadows.draw(b.shadows[si], fw, fh, k, pixel, base, stride);
                    self.last = None;
                    lap(&mut self.times.models);
                    continue;
                }
                self.set(&d.state, b, view);
                if self.clip_frame && view.wide.is_some() {
                    let framed = match d.mesh {
                        Some(i) => b.meshes[i].wide_fit == piney_desktop::WideFit::Frame,
                        None => {
                            d.state.tex.is_some()
                                && d.read.is_none()
                                && !layers[d.first / 3..(d.first + d.count) / 3].iter().any(|&l| l)
                        }
                    };
                    if framed {
                        // The state's scissor, cut to the frame.
                        let (x, y, w, h) = self.scissor_of(&d.state, b, view);
                        let (x0, x1) = (x.max(view.x), (x + w).min(view.x + view.w));
                        glScissor(x0, y, (x1 - x0).max(0), h);
                        self.clipped = true;
                    } else if self.clipped {
                        let (x, y, w, h) = self.scissor_of(&d.state, b, view);
                        glScissor(x, y, w, h);
                        self.clipped = false;
                    }
                }
                lap(&mut self.times.state);
                match d.mesh {
                    Some(i) => {
                        if !in_models {
                            glDisableClientState(GL_VERTEX_ARRAY);
                            glDisableClientState(GL_TEXTURE_COORD_ARRAY);
                            glDisableClientState(GL_COLOR_ARRAY);
                            in_models = true;
                        }
                        let untested = match self.skip {
                            3 => d.state.z_write,
                            4 => !d.state.z_write,
                            5 => true,
                            _ => false,
                        };
                        let test = if untested { None } else { d.state.alpha_test };
                        self.models.draw(&b.meshes[i], d.state.tex.is_some(), test, (d.first, d.count));
                        lap(&mut self.times.models);
                    }
                    None => {
                        if in_models {
                            self.models.end();
                            glEnableClientState(GL_VERTEX_ARRAY);
                            glEnableClientState(GL_TEXTURE_COORD_ARRAY);
                            glEnableClientState(GL_COLOR_ARRAY);
                            in_models = false;
                        }
                        glDrawArrays(GL_TRIANGLES, d.first as i32, d.count as i32);
                        lap(&mut self.times.prims);
                    }
                }
            }
            if in_models {
                self.models.end();
                glEnableClientState(GL_VERTEX_ARRAY);
                glEnableClientState(GL_TEXTURE_COORD_ARRAY);
                glEnableClientState(GL_COLOR_ARRAY);
            }
            glColorMask(1, 1, 1, 1);
            glDepthMask(1);
            // The picture kept for the next frame's PreviousFrame draws.
            self.previous_kept = false;
            if b.draws.iter().any(|d| d.read == Some(FrameRead::Previous)) {
                let mut c = self.read_previous;
                self.blit_window(&mut c, ww, wh, (wx, wy, ww, wh), false, false);
                self.read_previous = c;
                self.previous_kept = c.is_some();
            }
        }
        self.evict();
        self.models.evict();
        self.shadows.evict();
    }

    /// The window (`x, y, w, h`) point-sampled into the frame copy: `f`'s
    /// size over the frame, more across for a wide window. GL left as the
    /// frame's drawing had it but for the state `set` tracks.
    unsafe fn copy_frame(
        &mut self,
        f: piney_desktop::soft::batch::FrameUv,
        window: (i32, i32, i32, i32),
        view: Viewport,
        more: bool,
    ) {
        let (wx, wy, ww, wh) = window;
        let cw = ((f32::from(f.width.max(1)) * ww as f32 / view.w.max(1) as f32).round() as i32).max(1);
        let ch = i32::from(f.height.max(1));
        // SAFETY: as in `draw`.
        unsafe {
            if self.frame_copy.is_none_or(|c| (c.2, c.3) != (cw, ch)) {
                let (mut tex, mut fbo) = (0, 0);
                if let Some((t, _, _, _)) = self.frame_copy {
                    tex = t;
                } else {
                    glGenTextures(1, &mut tex);
                }
                glBindTexture(GL_TEXTURE_2D, tex);
                glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA as i32, cw, ch, 0, GL_RGBA, GL_UNSIGNED_BYTE, std::ptr::null());
                match self.frame_copy {
                    Some((_, b, _, _)) => fbo = b,
                    None => glGenFramebuffers(1, &mut fbo),
                }
                glBindFramebuffer(GL_FRAMEBUFFER, fbo);
                glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
                glBindFramebuffer(GL_FRAMEBUFFER, 0);
                self.frame_copy = Some((tex, fbo, cw, ch));
            }
            let Some((_, fbo, _, _)) = self.frame_copy else { return };
            // The scene after the blit reads the depth back (and stores it,
            // should the frame copy again).
            glDisable(GL_SCISSOR_TEST);
            glBindFramebuffer(GL_READ_FRAMEBUFFER, 0);
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, fbo);
            glBlitFramebuffer(wx, wy, wx + ww, wy + wh, 0, 0, cw, ch, GL_COLOR_BUFFER_BIT, GL_NEAREST as u32);
            self.keep_depth(true, more);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glViewport(wx, wy, ww, wh);
            glEnable(GL_SCISSOR_TEST);
            glScissor(wx, wy, ww, wh);
        }
        self.frame_copies += 1;
    }

    /// The window (`x, y, w, h`) copied into `slot`'s texture at `cw` x
    /// `ch` (made or remade at that size first; RGB), bilinear or nearest;
    /// the depth loaded in the scene after, and stored if `more` copies
    /// follow. GL left as in [`Renderer::copy_frame`].
    #[allow(clippy::too_many_arguments)]
    unsafe fn blit_window(
        &mut self,
        slot: &mut Option<(u32, u32, i32, i32)>,
        cw: i32,
        ch: i32,
        window: (i32, i32, i32, i32),
        linear: bool,
        more: bool,
    ) {
        let (wx, wy, ww, wh) = window;
        // SAFETY: as in `draw`.
        unsafe {
            if slot.is_none_or(|c| (c.2, c.3) != (cw, ch)) {
                let (mut tex, mut fbo) = (0, 0);
                match *slot {
                    Some((t, f, _, _)) => (tex, fbo) = (t, f),
                    None => {
                        glGenTextures(1, &mut tex);
                        glGenFramebuffers(1, &mut fbo);
                    }
                }
                glBindTexture(GL_TEXTURE_2D, tex);
                glTexImage2D(GL_TEXTURE_2D, 0, GL_RGB as i32, cw, ch, 0, GL_RGB, GL_UNSIGNED_BYTE, std::ptr::null());
                glBindFramebuffer(GL_FRAMEBUFFER, fbo);
                glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
                glBindFramebuffer(GL_FRAMEBUFFER, 0);
                *slot = Some((tex, fbo, cw, ch));
            }
            let Some((_, fbo, _, _)) = *slot else { return };
            glDisable(GL_SCISSOR_TEST);
            glBindFramebuffer(GL_READ_FRAMEBUFFER, 0);
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, fbo);
            let filter = if linear { GL_LINEAR } else { GL_NEAREST };
            glBlitFramebuffer(wx, wy, wx + ww, wy + wh, 0, 0, cw, ch, GL_COLOR_BUFFER_BIT, filter as u32);
            self.keep_depth(true, more);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glViewport(wx, wy, ww, wh);
            glEnable(GL_SCISSOR_TEST);
            glScissor(wx, wy, ww, wh);
        }
        self.frame_copies += 1;
    }

    /// [`keep_depth`] where it changes.
    unsafe fn keep_depth(&mut self, load: bool, store: bool) {
        if self.keeping_depth != (load, store) {
            // SAFETY: the caller's context.
            unsafe { keep_depth(load, store) };
            self.keeping_depth = (load, store);
        }
    }

    /// Every texture the batch names that is not on the GPU yet.
    unsafe fn upload(&mut self, b: &Batch) {
        // SAFETY: the caller's context.
        unsafe { self.upload_each(&b.textures, self.frame) }
    }

    /// Each of `textures` not on the GPU uploaded, as drawn at `frame`.
    unsafe fn upload_each(&mut self, textures: &[(u64, bool, piney_desktop::soft::batch::TexSource)], frame: u64) {
        for (key, opaque, source) in textures {
            if let Some(t) = self.textures.get_mut(key) {
                t.2 = t.2.max(frame);
                if frame <= self.frame {
                    self.ask_hd(*key, *opaque, source);
                }
                continue;
            }
            let t0 = std::time::Instant::now();
            let (w, h, rgba) = source.rgba(*opaque);
            if self.profile && self.frame > 20 && frame <= self.frame {
                let pre = "drawn";
                println!("switch-step: upload {pre} {key:016x} opaque {opaque} region {:?} {w}x{h}", source.region);
            }
            let mut id = 0;
            // SAFETY: as in `draw`.
            unsafe {
                glGenTextures(1, &mut id);
                glBindTexture(GL_TEXTURE_2D, id);
                glTexImage2D(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as i32,
                    w as i32,
                    h as i32,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    rgba.as_ptr().cast(),
                );
            }
            // Its filter and wrap are set where it is first bound (`set`).
            let bytes = rgba.len();
            let ms = t0.elapsed().as_secs_f64() * 1e3;
            if self.hd.is_some() && ms > 8.0 {
                println!("switch-step: texture upload took {ms:.1} ms: {w}x{h}");
            }
            self.bytes += bytes;
            self.textures.insert(*key, (id, None, frame, bytes, false));
            // A scene's textures uploaded as it sets up are asked for when
            // first drawn: not all at once, while the game reads the
            // scene from the same card.
            if frame <= self.frame {
                self.ask_hd(*key, *opaque, source);
            }
        }
    }

    /// Texture `key`'s replacement asked for, once while it is held.
    fn ask_hd(&mut self, key: u64, opaque: bool, source: &piney_desktop::soft::batch::TexSource) {
        let Some(hd) = &self.hd else { return };
        if source.region.is_some() || !self.hd_asked.insert(key) {
            return;
        }
        let name = match &source.src {
            Src::Image(i) => i.ps2_name(),
            Src::Upload(u) => upload_name(u),
        };
        match name {
            Some(name) => {
                hd.ask(key, name, opaque);
                self.hd_counts.asked += 1;
            }
            None => self.hd_counts.unnamed += 1,
        }
    }

    /// Replacements the HD loader has read put on the GPU in place of
    /// the textures they replace (those still held), [`HD_A_FRAME`] at
    /// most.
    unsafe fn take_hd(&mut self) {
        if self.hd.is_none() {
            return;
        }
        let t0 = std::time::Instant::now();
        // SAFETY: the caller's.
        unsafe { self.take_hd_slice() };
        self.hd_counts.take_secs += t0.elapsed().as_secs_f64();
    }

    unsafe fn take_hd_slice(&mut self) {
        let mut taken = 0;
        while taken < HD_A_FRAME {
            let Some(r) = self.hd.as_ref().and_then(|h| h.poll()) else { break };
            let Some(entry) = self.textures.get_mut(&r.key) else { continue };
            let t0 = std::time::Instant::now();
            // A texture object of its own, the disc's deleted after: the
            // old one may still be in the GPU's work (drawn last frame),
            // and storage made over in place can wait for that.
            let mut id = 0;
            // SAFETY: the caller's context; the levels are in `r.data`;
            // `entry.0` is a texture this renderer made.
            unsafe {
                glGenTextures(1, &mut id);
                glBindTexture(GL_TEXTURE_2D, id);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAX_LEVEL, r.levels.len() as i32 - 1);
                for (level, (w, h, range)) in r.levels.iter().enumerate() {
                    glCompressedTexImage2D(
                        GL_TEXTURE_2D,
                        level as i32,
                        GL_COMPRESSED_RGBA_S3TC_DXT5_EXT,
                        *w as i32,
                        *h as i32,
                        0,
                        range.len() as i32,
                        r.data[range.clone()].as_ptr().cast(),
                    );
                }
                glDeleteTextures(1, &entry.0);
            }
            entry.0 = id;
            self.bytes = self.bytes - entry.3 + r.data.len();
            entry.3 = r.data.len();
            entry.1 = None;
            entry.4 = true;
            self.hd_counts.replaced += 1;
            taken += 1;
            let ms = t0.elapsed().as_secs_f64() * 1e3;
            if ms > 8.0 {
                let (w, h, _) = &r.levels[0];
                println!(
                    "switch-step: HD replacement {} took {ms:.1} ms: {w}x{h}, {} levels, {} KB",
                    self.hd_counts.replaced,
                    r.levels.len(),
                    r.data.len() >> 10
                );
            }
        }
        if taken > 0 {
            // SAFETY: as above.
            unsafe { glBindTexture(GL_TEXTURE_2D, 0) };
            self.last = None;
        }
    }

    /// GL's state for a run, set where it changed.
    unsafe fn set(&mut self, s: &GlState, b: &Batch, view: Viewport) {
        let last = self.last;
        // SAFETY: as in `draw`.
        unsafe {
            if last.map(|l| l.tex) != Some(s.tex) {
                match s.tex {
                    Some(t) => {
                        glEnable(GL_TEXTURE_2D);
                        if t.key == FRAME_READ {
                            glBindTexture(GL_TEXTURE_2D, self.read_tex);
                            let f = if t.linear { GL_LINEAR } else { GL_NEAREST };
                            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, f);
                            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, f);
                            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
                        } else if t.key == FRAME_COPY {
                            if let Some((tex, ..)) = self.frame_copy {
                                glBindTexture(GL_TEXTURE_2D, tex);
                                let f = if t.linear { GL_LINEAR } else { GL_NEAREST };
                                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, f);
                                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, f);
                                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
                            }
                        } else if let Some(entry) = self.textures.get_mut(&t.key) {
                            glBindTexture(GL_TEXTURE_2D, entry.0);
                            if entry.1 != Some((t.linear, t.clamp)) {
                                let f = if t.linear { GL_LINEAR } else { GL_NEAREST };
                                let w = if t.clamp { GL_CLAMP_TO_EDGE } else { GL_REPEAT };
                                // A replacement is drawn smaller than it is:
                                // from its mip levels.
                                let min = match (entry.4, t.linear) {
                                    (false, _) => f,
                                    (true, true) => GL_LINEAR_MIPMAP_LINEAR,
                                    (true, false) => GL_NEAREST_MIPMAP_NEAREST,
                                };
                                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, min);
                                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, f);
                                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, w);
                                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, w);
                                entry.1 = Some((t.linear, t.clamp));
                            }
                        }
                    }
                    None => glDisable(GL_TEXTURE_2D),
                }
            }
            if last.map(|l| l.blend) != Some(s.blend) {
                match s.blend {
                    Some(GlBlend { src, dst, equation, .. }) => {
                        glEnable(GL_BLEND);
                        // The GS writes the source's alpha whatever the
                        // blend (destination alpha is a mask later draws
                        // read, through `BlendAlpha::Dest`).
                        glBlendFuncSeparate(factor(src), factor(dst), GL_ONE, GL_ZERO);
                        glBlendEquation(match equation {
                            Equation::Add => GL_FUNC_ADD,
                            Equation::Subtract => GL_FUNC_SUBTRACT,
                            Equation::ReverseSubtract => GL_FUNC_REVERSE_SUBTRACT,
                        });
                    }
                    None => glDisable(GL_BLEND),
                }
            }
            if last.map(|l| l.alpha_test) != Some(s.alpha_test) {
                match s.alpha_test {
                    Some((c, reference)) => {
                        glEnable(GL_ALPHA_TEST);
                        glAlphaFunc(compare(c), f32::from(reference) / 255.0);
                    }
                    None => glDisable(GL_ALPHA_TEST),
                }
            }
            if last.map(|l| (l.z_test, l.z_write)) != Some((s.z_test, s.z_write)) {
                // Depth is GS Z / 2^32, larger nearer: the GS's tests as they
                // are. A write needs the test on in GL.
                if s.z_test == ZTest::Always && !s.z_write {
                    glDisable(GL_DEPTH_TEST);
                } else {
                    glEnable(GL_DEPTH_TEST);
                    glDepthFunc(match s.z_test {
                        ZTest::Never => GL_NEVER,
                        ZTest::Always => GL_ALWAYS,
                        ZTest::GEqual => GL_GEQUAL,
                        ZTest::Greater => GL_GREATER,
                    });
                }
                glDepthMask(u8::from(s.z_write));
            }
            if last.map(|l| l.colour_write) != Some(s.colour_write) {
                let on = u8::from(s.colour_write);
                glColorMask(on, on, on, on);
            }
            if last.map(|l| l.scissor) != Some(s.scissor) || self.clipped {
                self.clipped = false;
                let (x, y, w, h) = self.scissor_of(s, b, view);
                glScissor(x, y, w, h);
            }
        }
        self.last = Some(*s);
    }

    /// The window rectangle (GL's, bottom-left origin) of state `s`'s
    /// scissor.
    fn scissor_of(&self, s: &GlState, b: &Batch, view: Viewport) -> (i32, i32, i32, i32) {
        let (fw, fh) = (f32::from(b.width.max(1)), f32::from(b.height.max(1)));
        let sx = view.w as f32 / fw;
        let sy = view.h as f32 / fh;
        let x0 = (f32::from(s.scissor.x0) * sx).floor() as i32;
        let x1 = ((f32::from(s.scissor.x1) + 1.0) * sx).ceil() as i32;
        let y0 = (f32::from(s.scissor.y0) * sy).floor() as i32;
        let y1 = ((f32::from(s.scissor.y1) + 1.0) * sy).ceil() as i32;
        // Wide, a scissor may reach past the frame to the window's
        // sides (the HUD's parts moved out there).
        let (lo, hi) = match view.wide {
            Some((w, _)) => (-view.x, w - view.x),
            None => (0, view.w),
        };
        let (x0, x1) = (x0.clamp(lo, hi), x1.clamp(lo, hi));
        let (y0, y1) = (y0.clamp(0, view.h), y1.clamp(0, view.h));
        // Wide, a scissor over the frame's whole width is the
        // window's.
        let (x0, x1) = match view.wide {
            Some((w, _)) if s.scissor.x0 == 0 && f32::from(s.scissor.x1) + 1.0 >= fw => (-view.x, w - view.x),
            _ => (x0, x1),
        };
        (view.x + x0, view.y + view.h - y1, (x1 - x0).max(0), (y1 - y0).max(0))
    }

    /// Whether texture `key` is held and drawn from its HD replacement
    /// (`None`: not held).
    #[allow(dead_code)]
    pub fn hd_replaced(&self, key: u64) -> Option<bool> {
        self.textures.get(&key).map(|t| t.4)
    }

    /// Texel bytes held on the GPU.
    pub fn texture_bytes(&self) -> usize {
        self.bytes
    }

    /// Textures not drawn for [`KEEP_FRAMES`] frames deleted, then the
    /// least recently drawn until the rest fit [`BUDGET`].
    fn evict(&mut self) {
        let now = self.frame;
        let mut old: Vec<(u64, u64)> = self.textures.iter().filter(|(_, t)| t.2 < now).map(|(k, t)| (t.2, *k)).collect();
        old.sort_unstable();
        for (drawn, k) in old {
            let budget = if self.hd.is_some() { HD_BUDGET } else { BUDGET };
            if now - drawn <= KEEP_FRAMES && self.bytes <= budget {
                break;
            }
            if let Some((id, _, _, bytes, _)) = self.textures.remove(&k) {
                self.hd_asked.remove(&k);
                self.bytes -= bytes;
                // SAFETY: an id this renderer made.
                unsafe { glDeleteTextures(1, &id) };
            }
        }
    }
}

/// A run-time texture's name in a PCSX2 pack ([`crate::hd::name`]): an
/// indexed one whose size is a power of two (TW x TH, as the GS has it).
pub(crate) fn upload_name(u: &piney_draw::Upload) -> Option<piney_desktop::soft::Ps2Name> {
    let psm = match u.format {
        piney_draw::UploadFormat::Psmt8 => 0x13,
        piney_draw::UploadFormat::Psmt4 => 0x14,
        _ => return None,
    };
    if !u.width.is_power_of_two() || !u.height.is_power_of_two() {
        return None;
    }
    let colours: Vec<[u8; 4]> = u.colours().iter().map(|c| c.0).collect();
    crate::hd::name(psm, u.width.trailing_zeros() as u8, u.height.trailing_zeros() as u8, &u.pixels, &colours)
}
