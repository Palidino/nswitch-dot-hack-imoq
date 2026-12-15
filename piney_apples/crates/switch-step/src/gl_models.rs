//! The batch's [`MeshDraw`]s on the GPU: each rigid or bone model mmat's
//! vertices uploaded once to a vertex buffer and kept under the draw's key,
//! then placed, lit and projected every frame by a vertex shader that does
//! what `piney_gs::convert::mmat` and the batch's own clip-space and colour
//! steps do on the CPU (`soft_batch.rs`, `Builder::model`), from the draw's
//! uniforms. The fragment shader modulates by the texture and runs the alpha
//! test (vitaGL applies `glAlphaFunc` to its own fixed-function shaders
//! only). Blending, the depth test, colour writes and the scissor stay GL
//! state, set as for the CPU's triangles.
//!
//! GLSL as vitaGL's translator takes it (and Mesa, for the Mac's probes).

use std::collections::HashMap;
use std::ffi::{CString, c_void};

use piney_desktop::soft::batch::{MeshDraw, MeshVertex, MorphBase, SkinVertex};
use piney_draw::{Compare, TexFunc};

unsafe extern "C" {
    fn glCreateShader(kind: u32) -> u32;
    fn glShaderSource(shader: u32, count: i32, strings: *const *const std::ffi::c_char, lengths: *const i32);
    fn glCompileShader(shader: u32);
    fn glGetShaderiv(shader: u32, pname: u32, out: *mut i32);
    fn glGetShaderInfoLog(shader: u32, max: i32, len: *mut i32, log: *mut std::ffi::c_char);
    fn glCreateProgram() -> u32;
    fn glAttachShader(program: u32, shader: u32);
    fn glBindAttribLocation(program: u32, index: u32, name: *const std::ffi::c_char);
    fn glLinkProgram(program: u32);
    fn glGetProgramiv(program: u32, pname: u32, out: *mut i32);
    fn glGetProgramInfoLog(program: u32, max: i32, len: *mut i32, log: *mut std::ffi::c_char);
    fn glUseProgram(program: u32);
    fn glGetUniformLocation(program: u32, name: *const std::ffi::c_char) -> i32;
    fn glUniform1i(loc: i32, v: i32);
    fn glUniform1f(loc: i32, v: f32);
    fn glUniform2f(loc: i32, a: f32, b: f32);
    fn glUniform3fv(loc: i32, count: i32, v: *const f32);
    fn glUniform4f(loc: i32, a: f32, b: f32, c: f32, d: f32);
    fn glUniform4fv(loc: i32, count: i32, v: *const f32);
    fn glUniformMatrix3fv(loc: i32, count: i32, transpose: u8, v: *const f32);
    fn glUniformMatrix4fv(loc: i32, count: i32, transpose: u8, v: *const f32);
    fn glGenBuffers(n: i32, ids: *mut u32);
    fn glBindBuffer(target: u32, id: u32);
    fn glBufferData(target: u32, size: isize, data: *const c_void, usage: u32);
    fn glDeleteBuffers(n: i32, ids: *const u32);
    fn glVertexAttribPointer(index: u32, size: i32, ty: u32, normalized: u8, stride: i32, ptr: *const c_void);
    fn glEnableVertexAttribArray(index: u32);
    fn glDisableVertexAttribArray(index: u32);
    fn glDrawElements(mode: u32, count: i32, ty: u32, indices: *const c_void);
}

const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_ARRAY_BUFFER: u32 = 0x8892;
const GL_ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
const GL_STATIC_DRAW: u32 = 0x88E4;
const GL_FLOAT: u32 = 0x1406;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_UNSIGNED_SHORT: u32 = 0x1403;
const GL_TRIANGLES: u32 = 0x0004;

/// Whether the frame copy ([`super::Renderer`]'s, for
/// [`piney_desktop::soft::batch::FrameUv`] draws) holds the window's rows
/// bottom up, as GL keeps a framebuffer.
pub const FRAME_COPY_FLIPPED: bool = true;

/// Vertex and index bytes kept before the least recently drawn go.
pub const BUDGET: usize = 24 << 20;

/// The vertex shaders' common part: `finish` takes the homogeneous
/// frame-buffer position and the normal in the lights' space to clip space,
/// depth and GL colour.
const VERTEX_COMMON: &str = r"
attribute vec2 a_uv;
attribute vec4 a_colour;
uniform vec4 u_light;
uniform vec4 u_dirs[3];
uniform vec4 u_cols[3];
uniform vec3 u_ambient;
uniform vec4 u_uv;
uniform vec4 u_screen;
// The clip x scale of a wide window (1 when not wide); negative, the same
// but vertices on the frame's left or right edge go to the window's.
uniform float u_wide;
// Just under half a window pixel in clip units (x, y; gl_draw): where GL samples a pixel
// against where the GS does, added once the frame is scaled to the window
// (soft_batch's PIXEL_CENTRE is half a frame pixel; scaled up, it left the
// window's first row and column out of a sprite from the frame's corner).
uniform vec2 u_pixel;
uniform vec4 u_fog;
uniform vec4 u_frame;
varying vec4 v_colour;
varying vec2 v_uv;
varying float v_fog;
void finish(vec4 q, vec3 n) {
    q.z = q.z * 16.0;
    float w = q.w;
    // The GS fog's F at this vertex (VU1's, truncated), interpolated.
    v_fog = floor(clamp(clamp(u_fog.y + u_fog.x * w, u_fog.z, u_fog.w), 0.0, 255.0));
    float x = q.x / u_screen.x - w;
    float y = w - q.y / u_screen.y - u_pixel.y * w;
    float gz = clamp(q.z / w, 0.0, 4294967296.0);
    // soft_batch::depth: linear in two pieces.
    float d = min(gz < 262144.0 ? gz / 16777216.0 : 0.015625 + (gz - 262144.0) * 2.2920665451074952e-10, 1.0);
    float edge = step(0.99 * w, abs(x)) * step(u_wide, 0.0);
    gl_Position = vec4(mix(x * abs(u_wide), x, edge) + u_pixel.x * w, y, (2.0 * d - 1.0) * w, w);
    vec4 c;
    if (u_light.x > 0.5) {
        vec3 col = u_ambient;
        col += u_cols[0].xyz * 0.5 * max(dot(u_dirs[0].xyz, n), 0.0);
        col += u_cols[1].xyz * 0.5 * max(dot(u_dirs[1].xyz, n), 0.0);
        col += u_cols[2].xyz * 0.5 * max(dot(u_dirs[2].xyz, n), 0.0);
        col = min(col * 128.0, vec3(128.0));
        c = vec4(col, floor(128.0 * u_light.z + 0.0001));
    } else {
        vec4 a = a_colour * 255.0;
        c = vec4(a.rgb, floor(a.a * u_light.z + 0.0001));
    }
    c = floor(clamp(c, 0.0, 255.0) + 0.0001);
    float alpha = u_screen.w >= 0.0 ? u_screen.w : min(c.a * 2.0, 255.0);
    vec3 rgb = c.rgb;
    if (u_screen.z > 1.5) {
        rgb = min(c.rgb * 2.0, vec3(255.0));
    } else if (u_screen.z > 0.5) {
        rgb = vec3(255.0);
    }
    v_colour = vec4(rgb, alpha) / 255.0;
    v_uv = (a_uv + u_uv.xy) * u_uv.zw;
    if (u_frame.x > 0.5) {
        // waterUVModifi2: the vertex's whole pixel as a fraction of the
        // frame, 1/256 steps (fptoui: 0 below 0); then into the copy, which
        // spans the window (u_frame.y, .z) and may be stored bottom up (.w).
        vec2 px = max(floor(q.xy / w), vec2(0.0));
        vec2 f = floor(256.0 * px / (2.0 * u_screen.xy)) / 256.0;
        v_uv = vec2(f.x * u_frame.y + u_frame.z, u_frame.w > 0.5 ? 1.0 - f.y : f.y);
    }
}
";

/// Rigid and bone mmats: one matrix; a lit bone's normal turned into the
/// lights' space and renormalised. A morphing rigid mmat's position is its
/// stored base moved toward its (one or two) targets by `floor(sum of
/// diff * lane / 4096)` (the EE's `pmaddh` / `psraw`), saturated and scaled
/// to world units.
const VERTEX_RIGID: &str = r"
attribute vec3 a_pos;
attribute vec3 a_normal;
attribute vec3 a_morph;
attribute vec3 a_morph2;
uniform mat4 u_matrix;
uniform mat3 u_turn;
uniform vec4 u_morph;
uniform vec4 u_morph2;
void main() {
    vec3 p = a_pos;
    if (u_morph.w > 0.0) {
        p = clamp(a_pos + floor((a_morph * u_morph.xyz + a_morph2 * u_morph2.xyz) / 4096.0), -32768.0, 32767.0) * u_morph.w;
    }
    vec3 n = a_normal;
    if (u_light.y > 0.5) {
        n = u_turn * n;
        float l = length(n);
        n = l > 0.0 ? n / l : vec3(0.0);
    }
    finish(u_matrix * vec4(p, 1.0), n);
}
";

/// Skin mmats: two weighted entries, each through its node; the normal the
/// entries' (each turned by its node into the lights' space when lit),
/// renormalised.
const VERTEX_SKIN: &str = r"
attribute vec4 a_p0;
attribute vec4 a_n0;
attribute vec4 a_p1;
attribute vec4 a_n1;
// Each node's columns, 4 to a node; each bone's, 3 (xyz) to a bone.
// Plain vec4 arrays: no matrix-array layout for the translator to decide.
uniform vec4 u_nodes[256];
uniform vec4 u_bones[192];
vec4 node(int s, vec3 p) {
    int k = s * 4;
    return u_nodes[k] * p.x + u_nodes[k + 1] * p.y + u_nodes[k + 2] * p.z + u_nodes[k + 3];
}
vec3 bone(int s, vec3 v) {
    int k = s * 3;
    return u_bones[k].xyz * v.x + u_bones[k + 1].xyz * v.y + u_bones[k + 2].xyz * v.z;
}
void main() {
    // floor first: vitaGL's int() rounds rather than truncates (on the
    // console int(n + 0.5) gave n + 1 for odd n), so it only ever sees
    // whole numbers.
    int s0 = int(floor(a_n0.w + 0.5));
    int s1 = int(floor(a_n1.w + 0.5));
    vec4 q = a_p0.w * node(s0, a_p0.xyz) + a_p1.w * node(s1, a_p1.xyz);
    vec3 n;
    if (u_light.x > 0.5) {
        n = a_p0.w * bone(s0, a_n0.xyz) + a_p1.w * bone(s1, a_n1.xyz);
    } else {
        n = a_p0.w * a_n0.xyz + a_p1.w * a_n1.xyz;
    }
    float l = length(n);
    n = l > 0.0 ? n / l : vec3(0.0);
    finish(q, n);
}
";

const FRAGMENT: &str = r"
uniform sampler2D u_tex;
uniform vec4 u_frag;
uniform vec4 u_fogcol;
varying vec4 v_colour;
varying vec2 v_uv;
varying float v_fog;
void main() {
    vec4 c = v_colour;
    if (u_frag.x > 0.5) {
        vec4 t = texture2D(u_tex, v_uv);
        if (u_frag.w > 0.5) {
            t.a = 1.0;
        }
        c = c * t;
    }
    if (u_fogcol.w > 0.5) {
        // The GS fog stage: (C F + FOGCOL (0xff - F)) >> 8.
        float f = floor(v_fog + 0.001);
        c.rgb = (min(c.rgb, vec3(1.0)) * f + u_fogcol.rgb * (255.0 - f)) / 256.0;
    }
    // TEST
    float a = floor(c.a * 255.0 + 0.5);
    float m = u_frag.y;
    float r = u_frag.z;
    bool fail = false;
    if (m > 0.5) {
        if (m < 1.5) { fail = true; }
        else if (m < 2.5) { fail = !(a < r); }
        else if (m < 3.5) { fail = !(a <= r); }
        else if (m < 4.5) { fail = !(a == r); }
        else if (m < 5.5) { fail = !(a >= r); }
        else if (m < 6.5) { fail = !(a > r); }
        else { fail = !(a != r); }
    }
    if (fail) {
        discard;
    }
    // END TEST
    gl_FragColor = c;
}
";

/// Attribute indices (a skin's first entry where a rigid mmat has its
/// position and normal).
const A_POS: u32 = 0;
const A_NORMAL: u32 = 1;
const A_UV: u32 = 2;
const A_COLOUR: u32 = 3;
const A_P1: u32 = 4;
const A_N1: u32 = 5;

struct Program {
    id: u32,
    /// Where a skin's second entry's position and normal go.
    p1: u32,
    n1: u32,
    matrix: i32,
    turn: i32,
    nodes: i32,
    bones: i32,
    morph: i32,
    morph2: i32,
    light: i32,
    dirs: i32,
    cols: i32,
    ambient: i32,
    uv: i32,
    screen: i32,
    wide: i32,
    pixel: i32,
    tex: i32,
    frag: i32,
    fog: i32,
    fogcol: i32,
    frame: i32,
    /// What its uniforms were last set to (NaN before the first): GL
    /// keeps a program's uniforms, so a value already there is not sent
    /// again (each call costs on vitaGL).
    last: Uniforms,
}

/// [`Program::last`].
#[derive(Clone, Copy)]
struct Uniforms {
    light: [f32; 4],
    dirs: [f32; 12],
    cols: [f32; 12],
    ambient: [f32; 3],
    uv: [f32; 4],
    screen: [f32; 4],
    wide: [f32; 1],
    pixel: [f32; 2],
    frag: [f32; 4],
    fog: [f32; 4],
    fogcol: [f32; 4],
    frame: [f32; 4],
    tex: bool,
}

impl Default for Uniforms {
    fn default() -> Self {
        Uniforms {
            light: [f32::NAN; 4],
            dirs: [f32::NAN; 12],
            cols: [f32::NAN; 12],
            ambient: [f32::NAN; 3],
            uv: [f32::NAN; 4],
            screen: [f32::NAN; 4],
            wide: [f32::NAN; 1],
            pixel: [f32::NAN; 2],
            frag: [f32::NAN; 4],
            fog: [f32::NAN; 4],
            fogcol: [f32::NAN; 4],
            frame: [f32::NAN; 4],
            tex: false,
        }
    }
}

/// `value` into `last` and true when they differ (a NaN never equals).
fn changed<const N: usize>(last: &mut [f32; N], value: [f32; N]) -> bool {
    if *last == value {
        false
    } else {
        *last = value;
        true
    }
}

/// The vertex layouts, by the attributes each turns on.
const LAYOUT_RIGID: u8 = 1 << A_POS | 1 << A_NORMAL | 1 << A_UV | 1 << A_COLOUR;
const LAYOUT_MORPH: u8 = LAYOUT_RIGID | 1 << A_P1 | 1 << A_N1;

/// One mmat's buffers on the GPU.
struct Mesh {
    vbo: u32,
    ibo: u32,
    count: i32,
    frame: u64,
    bytes: usize,
}

/// The model program and the meshes on the GPU.
#[derive(Default)]
pub struct Models {
    /// None before the first try; Some(None) when the shaders did not build.
    /// The rigid/bone program, then the skin one.
    program: Option<Option<(Pair, Vec<Pair>)>>,
    /// Which of the skin programs draws ([`SKIN_VARIANTS`]).
    pub skin_variant: usize,
    meshes: HashMap<u64, Mesh>,
    bytes: usize,
    frame: u64,
    /// The GL state the last [`Models::draw`] left, within one run of them
    /// ([`Models::end`] forgets it): the program, the [`MeshDraw`] whose
    /// buffers, attributes and per-mesh uniforms are set (by address, as
    /// the batch's draws of one mesh share it), and the attributes on.
    current_program: u32,
    current_mesh: usize,
    attributes: u8,
    /// Time spent making meshes' buffers, and how many.
    pub built: (f64, u32),
    /// Every key made so far, and how many were made again (deleted, then
    /// drawn).
    made_keys: std::collections::HashSet<u64>,
    pub remade: u32,
    /// The clip-space x scale of this frame (`Viewport::wide_scale`).
    wide: f32,
    /// Half a window pixel in clip units (`u_pixel`).
    pixel: [f32; 2],
}

/// A shader's or program's log.
fn log(id: u32, program: bool) -> String {
    let mut buf = vec![0 as std::ffi::c_char; 4096];
    let mut len = 0;
    // SAFETY: the buffer's length is passed.
    unsafe {
        if program {
            glGetProgramInfoLog(id, buf.len() as i32, &mut len, buf.as_mut_ptr());
        } else {
            glGetShaderInfoLog(id, buf.len() as i32, &mut len, buf.as_mut_ptr());
        }
    }
    buf.truncate(len.max(0) as usize);
    String::from_utf8_lossy(&buf.iter().map(|&c| c as u8).collect::<Vec<_>>()).into_owned()
}

/// The skin shader and variants of it, each with one thing changed, for
/// finding what the console's compiler does differently ([`crate::check`]
/// measures each): (name, the source's replacements, the second entry's
/// attribute indices). The first is the one drawn.
pub const SKIN_VARIANTS: &[(&str, &[(&str, &str)], u32, u32)] = &[("as is", &[], A_P1, A_N1)];

/// [`FRAGMENT`] without its alpha test: no `discard`, which on the Vita's
/// GPU turns off hidden-surface removal for every draw with the shader.
fn fragment_plain() -> String {
    let (a, rest) = FRAGMENT.split_once("    // TEST\n").expect("FRAGMENT's test");
    let (_, b) = rest.split_once("    // END TEST\n").expect("FRAGMENT's test");
    format!("{a}{b}")
}

/// Each program with and without the alpha test ([`fragment_plain`]).
type Pair = [Program; 2];

/// Both programs (the skin's every variant), or why one did not build.
fn build() -> Result<(Pair, Vec<Pair>), String> {
    let plain = fragment_plain();
    let pair = |vertex: &str, attributes: &[(u32, &std::ffi::CStr)]| -> Result<Pair, String> {
        Ok([program(vertex, attributes, FRAGMENT)?, program(vertex, attributes, &plain)?])
    };
    let rigid =
        pair(VERTEX_RIGID, &[(A_POS, c"a_pos"), (A_NORMAL, c"a_normal"), (A_P1, c"a_morph"), (A_N1, c"a_morph2")])?;
    let mut skins = Vec::new();
    for &(name, edits, p1, n1) in SKIN_VARIANTS {
        let mut src = VERTEX_SKIN.to_string();
        for &(a, b) in edits {
            if !src.contains(a) {
                return Err(format!("skin variant {name}: no {a:?}"));
            }
            src = src.replace(a, b);
        }
        let mut p = pair(&src, &[(A_POS, c"a_p0"), (A_NORMAL, c"a_n0"), (p1, c"a_p1"), (n1, c"a_n1")])
            .map_err(|e| format!("skin variant {name}: {e}"))?;
        for q in &mut p {
            (q.p1, q.n1) = (p1, n1);
        }
        skins.push(p);
    }
    Ok((rigid, skins))
}

/// A program of `vertex` (with [`VERTEX_COMMON`] before it) and
/// `fragment`, its own attributes at `attributes`.
fn program(vertex: &str, attributes: &[(u32, &std::ffi::CStr)], fragment: &str) -> Result<Program, String> {
    // Desktop GL (the Mac's probes) wants a version; vitaGL's translator
    // takes the source as it is.
    let prefix = "#version 120\n";
    // SAFETY: GL calls on the current context with strings that outlive them.
    unsafe {
        let compile = |kind: u32, src: &str| -> Result<u32, String> {
            let s = glCreateShader(kind);
            let text = CString::new(format!("{prefix}{src}")).map_err(|e| e.to_string())?;
            let ptr = text.as_ptr();
            glShaderSource(s, 1, &ptr, std::ptr::null());
            glCompileShader(s);
            let mut ok = 0;
            glGetShaderiv(s, GL_COMPILE_STATUS, &mut ok);
            if ok == 0 {
                return Err(format!("shader {kind:#x}: {}", log(s, false)));
            }
            Ok(s)
        };
        let vs = compile(GL_VERTEX_SHADER, &format!("{VERTEX_COMMON}{vertex}"))?;
        let fs = compile(GL_FRAGMENT_SHADER, fragment)?;
        let id = glCreateProgram();
        glAttachShader(id, vs);
        glAttachShader(id, fs);
        for &(i, name) in attributes.iter().chain(&[(A_UV, c"a_uv"), (A_COLOUR, c"a_colour")]) {
            glBindAttribLocation(id, i, name.as_ptr());
        }
        glLinkProgram(id);
        let mut ok = 0;
        glGetProgramiv(id, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            return Err(format!("link: {}", log(id, true)));
        }
        let u = |name: &std::ffi::CStr| glGetUniformLocation(id, name.as_ptr());
        Ok(Program {
            id,
            last: Uniforms::default(),
            p1: A_P1,
            n1: A_N1,
            matrix: u(c"u_matrix"),
            turn: u(c"u_turn"),
            nodes: u(c"u_nodes"),
            bones: u(c"u_bones"),
            morph: u(c"u_morph"),
            morph2: u(c"u_morph2"),
            light: u(c"u_light"),
            dirs: u(c"u_dirs"),
            cols: u(c"u_cols"),
            ambient: u(c"u_ambient"),
            uv: u(c"u_uv"),
            screen: u(c"u_screen"),
            wide: u(c"u_wide"),
            pixel: u(c"u_pixel"),
            tex: u(c"u_tex"),
            frag: u(c"u_frag"),
            fog: u(c"u_fog"),
            fogcol: u(c"u_fogcol"),
            frame: u(c"u_frame"),
        })
    }
}

/// The shader's code for an alpha test's compare (0 none).
fn alpha_mode(c: Compare) -> f32 {
    match c {
        Compare::Always => 0.0,
        Compare::Never => 1.0,
        Compare::Less => 2.0,
        Compare::LEqual => 3.0,
        Compare::Equal => 4.0,
        Compare::GEqual => 5.0,
        Compare::Greater => 6.0,
        Compare::NotEqual => 7.0,
    }
}

impl Models {
    /// Whether the GPU can draw models (the shaders built), building them
    /// on the first call; the reason goes to stderr when not.
    pub fn ready(&mut self) -> bool {
        if self.program.is_none() {
            let built = build();
            if let Err(e) = &built {
                eprintln!("switch-step: model shaders: {e}");
            }
            self.program = Some(built.ok());
        }
        matches!(self.program, Some(Some(_)))
    }

    /// Vertex and index bytes held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn count(&self) -> usize {
        self.meshes.len()
    }

    /// A new frame: meshes drawn in it are kept.
    /// `pixel`: half a window pixel in clip units, x and y.
    pub fn begin(&mut self, wide: f32, pixel: [f32; 2]) {
        self.frame += 1;
        self.wide = wide;
        self.pixel = pixel;
    }

    /// `m` drawn with the GL state already set; `textured` whether a texture
    /// is bound, `alpha_test` the state's test. The client arrays the
    /// fixed-function draws use are off meanwhile (the caller turns them back
    /// on, [`Models::end`]).
    ///
    /// # Safety
    /// A current GL context.
    /// `range`: `count` indices from `first` of the mesh's
    /// [`MeshDraw::split`] order, or with a count of 0 the whole mesh.
    pub unsafe fn draw(&mut self, m: &MeshDraw, textured: bool, alpha_test: Option<(Compare, u8)>, range: (usize, usize)) {
        if !self.ready() {
            return;
        }
        let frame = self.frame;
        // SAFETY: GL calls on the current context; buffer data outlives
        // glBufferData, which copies it.
        unsafe {
            if !self.meshes.contains_key(&m.key) {
                self.build(m);
            }
            // A morph's targets' differences: the second slot is the first
            // target's again (at weight 0) when there is one target.
            let mut diffs = [0u32; 2];
            for (k, &key) in m.morph_keys.iter().enumerate().take(2) {
                if !self.meshes.contains_key(&key) {
                    self.build_diff(m, k, key);
                }
                if let Some(d) = self.meshes.get_mut(&key) {
                    d.frame = frame;
                    diffs[k] = d.vbo;
                }
            }
            if diffs[1] == 0 {
                diffs[1] = diffs[0];
            }
            // A split mesh's draws all use its split order's indices.
            let split_ibo = match &m.split {
                Some(sp) => {
                    if !self.meshes.contains_key(&sp.key) {
                        self.build_split(m, sp.key);
                    }
                    self.meshes.get_mut(&sp.key).map(|s| {
                        s.frame = frame;
                        s.ibo
                    })
                }
                None => None,
            };
            let Some(mesh) = self.meshes.get_mut(&m.key) else { return };
            mesh.frame = frame;
            if mesh.count == 0 || (m.is_morph() && diffs[0] == 0) {
                return;
            }
            let (vbo, ibo, count) = (mesh.vbo, split_ibo.unwrap_or(mesh.ibo), mesh.count);
            if m.split.is_some() && split_ibo.is_none() {
                return;
            }
            let Some(Some((rigid, skins))) = &mut self.program else { return };
            let skinned = m.is_skin();
            let variant = self.skin_variant.min(skins.len() - 1);
            // The plain fragment shader where no fragment can fail.
            let slot = usize::from(alpha_test.is_none_or(|(c, _)| c == Compare::Always));
            let p = if skinned { &mut skins[variant][slot] } else { &mut rigid[slot] };
            let new_program = self.current_program != p.id;
            if new_program {
                glUseProgram(p.id);
                self.current_program = p.id;
            }
            // The same mesh drawn again (its next state's pass): its
            // buffers, attributes and own uniforms are set already.
            let same_mesh = !new_program && self.current_mesh == std::ptr::from_ref(m) as usize;
            if !same_mesh {
                self.current_mesh = std::ptr::from_ref(m) as usize;
                if skinned {
                    // A node's 16 floats are its 4 columns, as vec4s.
                    glUniform4fv(p.nodes, m.nodes.len() as i32 * 4, m.nodes.as_ptr().cast());
                    if !m.bones.is_empty() {
                        // A bone's 3 columns, each padded to a vec4.
                        const _: () = assert!(piney_desktop::soft::batch::SKIN_NODES * 3 == 192 && piney_desktop::soft::batch::SKIN_NODES * 4 == 256);
                        let mut cols = [[0.0f32; 4]; piney_desktop::soft::batch::SKIN_NODES * 3];
                        for (i, b) in m.bones.iter().enumerate().take(piney_desktop::soft::batch::SKIN_NODES) {
                            for c in 0..3 {
                                cols[i * 3 + c][..3].copy_from_slice(&b[c * 3..c * 3 + 3]);
                            }
                        }
                        glUniform4fv(p.bones, m.bones.len().min(piney_desktop::soft::batch::SKIN_NODES) as i32 * 3, cols.as_ptr().cast());
                    }
                } else {
                    glUniformMatrix4fv(p.matrix, 1, 0, m.matrix.as_ptr());
                    if m.renormalise {
                        glUniformMatrix3fv(p.turn, 1, 0, m.turn.as_ptr());
                    }
                    let [[lx, ly, lz], [mx, my, mz]] = m.morph_lanes;
                    glUniform4f(p.morph, lx, ly, lz, if m.is_morph() { m.unit() } else { 0.0 });
                    if m.is_morph() {
                        glUniform4f(p.morph2, mx, my, mz, 0.0);
                    }
                }
                let u = &mut p.last;
                match &m.lights {
                    Some(l) => {
                        if changed(&mut u.light, [1.0, f32::from(u8::from(m.renormalise)), m.alpha, 0.0]) {
                            glUniform4fv(p.light, 1, u.light.as_ptr());
                        }
                        let pad = |v: &[[f32; 3]; 3]| -> [f32; 12] {
                            std::array::from_fn(|i| if i % 4 == 3 { 0.0 } else { v[i / 4][i % 4] })
                        };
                        if changed(&mut u.dirs, pad(&l.dirs)) {
                            glUniform4fv(p.dirs, 3, u.dirs.as_ptr());
                        }
                        if changed(&mut u.cols, pad(&l.colours)) {
                            glUniform4fv(p.cols, 3, u.cols.as_ptr());
                        }
                        if changed(&mut u.ambient, l.ambient) {
                            glUniform3fv(p.ambient, 1, u.ambient.as_ptr());
                        }
                    }
                    None => {
                        if changed(&mut u.light, [0.0, 0.0, m.alpha, 0.0]) {
                            glUniform4fv(p.light, 1, u.light.as_ptr());
                        }
                    }
                }
                if changed(&mut u.uv, [m.uv_row[0], m.uv_row[1], m.uv_scale[0], m.uv_scale[1]]) {
                    glUniform4fv(p.uv, 1, u.uv.as_ptr());
                }
                let func = match m.func {
                    None => 0.0,
                    Some(TexFunc::Decal) => 1.0,
                    Some(_) => 2.0,
                };
                let fixed = m.fixed.map_or(-1.0, f32::from);
                if changed(&mut u.screen, [m.width / 2.0, m.height / 2.0, func, fixed]) {
                    glUniform4fv(p.screen, 1, u.screen.as_ptr());
                }
                // Negative: vertices on the frame's edges go to the window's.
                let wide = match m.wide_fit {
                    piney_desktop::WideFit::Frame => self.wide,
                    piney_desktop::WideFit::Stretch => 1.0,
                    piney_desktop::WideFit::Edges => -self.wide,
                };
                if changed(&mut u.wide, [wide]) {
                    glUniform1f(p.wide, wide);
                }
                if changed(&mut u.pixel, self.pixel) {
                    glUniform2f(p.pixel, u.pixel[0], u.pixel[1]);
                }
                if changed(&mut u.fog, m.fog) {
                    glUniform4fv(p.fog, 1, u.fog.as_ptr());
                }
                if changed(&mut u.fogcol, m.fog_colour) {
                    glUniform4fv(p.fogcol, 1, u.fogcol.as_ptr());
                }
                let frame = match m.frame_uv {
                    Some(_) => [1.0, self.wide, (1.0 - self.wide) / 2.0, f32::from(u8::from(FRAME_COPY_FLIPPED))],
                    None => [0.0; 4],
                };
                if changed(&mut u.frame, frame) {
                    glUniform4fv(p.frame, 1, u.frame.as_ptr());
                }
                if !u.tex {
                    glUniform1i(p.tex, 0);
                    u.tex = true;
                }

                glBindBuffer(GL_ARRAY_BUFFER, vbo);
                glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, ibo);
                let at = |o: usize| o as *const c_void;
                let layout = if skinned {
                    LAYOUT_RIGID | 1 << p.p1 | 1 << p.n1
                } else if m.is_morph() {
                    LAYOUT_MORPH
                } else {
                    LAYOUT_RIGID
                };
                for a in 0..8u32 {
                    let want = layout & 1 << a != 0;
                    if want != (self.attributes & 1 << a != 0) {
                        if want {
                            glEnableVertexAttribArray(a);
                        } else {
                            glDisableVertexAttribArray(a);
                        }
                    }
                }
                self.attributes = layout;
                if skinned {
                    let stride = std::mem::size_of::<SkinVertex>() as i32;
                    glVertexAttribPointer(A_POS, 4, GL_FLOAT, 0, stride, at(0));
                    glVertexAttribPointer(A_NORMAL, 4, GL_FLOAT, 0, stride, at(16));
                    glVertexAttribPointer(p.p1, 4, GL_FLOAT, 0, stride, at(32));
                    glVertexAttribPointer(p.n1, 4, GL_FLOAT, 0, stride, at(48));
                    glVertexAttribPointer(A_UV, 2, GL_FLOAT, 0, stride, at(64));
                    glVertexAttribPointer(A_COLOUR, 4, GL_UNSIGNED_BYTE, 1, stride, at(72));
                } else if m.is_morph() {
                    let stride = std::mem::size_of::<MorphBase>() as i32;
                    glVertexAttribPointer(A_POS, 3, GL_FLOAT, 0, stride, at(0));
                    glVertexAttribPointer(A_NORMAL, 3, GL_FLOAT, 0, stride, at(12));
                    glVertexAttribPointer(A_UV, 2, GL_FLOAT, 0, stride, at(24));
                    glVertexAttribPointer(A_COLOUR, 4, GL_UNSIGNED_BYTE, 1, stride, at(32));
                    glBindBuffer(GL_ARRAY_BUFFER, diffs[0]);
                    glVertexAttribPointer(A_P1, 3, GL_FLOAT, 0, 12, at(0));
                    glBindBuffer(GL_ARRAY_BUFFER, diffs[1]);
                    glVertexAttribPointer(A_N1, 3, GL_FLOAT, 0, 12, at(0));
                } else {
                    let stride = std::mem::size_of::<MeshVertex>() as i32;
                    glVertexAttribPointer(A_POS, 3, GL_FLOAT, 0, stride, at(0));
                    glVertexAttribPointer(A_NORMAL, 3, GL_FLOAT, 0, stride, at(12));
                    glVertexAttribPointer(A_UV, 2, GL_FLOAT, 0, stride, at(24));
                    glVertexAttribPointer(A_COLOUR, 4, GL_UNSIGNED_BYTE, 1, stride, at(32));
                }
            }
            let (mode, reference) = alpha_test.map_or((0.0, 0.0), |(c, r)| (alpha_mode(c), f32::from(r)));
            let opaque = m.frame_uv.is_some_and(|f| f.opaque);
            if changed(&mut p.last.frag, [f32::from(u8::from(textured)), mode, reference, f32::from(u8::from(opaque))]) {
                glUniform4fv(p.frag, 1, p.last.frag.as_ptr());
            }
            match range {
                (_, 0) => glDrawElements(GL_TRIANGLES, count, GL_UNSIGNED_SHORT, std::ptr::null()),
                (first, n) => glDrawElements(GL_TRIANGLES, n as i32, GL_UNSIGNED_SHORT, (first * 2) as *const c_void),
            }
        }
    }

    /// `m`'s [`MeshDraw::split`] order's index buffer, under `key`.
    ///
    /// # Safety
    /// As [`Models::build`].
    unsafe fn build_split(&mut self, m: &MeshDraw, key: u64) {
        let Some((indices, _)) = m.split_indices() else { return };
        let mut ibo = 0;
        let bytes = std::mem::size_of_val(indices.as_slice());
        // SAFETY: as in `draw`.
        unsafe {
            glGenBuffers(1, &mut ibo);
            glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, ibo);
            glBufferData(GL_ELEMENT_ARRAY_BUFFER, bytes as isize, indices.as_ptr().cast(), GL_STATIC_DRAW);
        }
        self.bytes += bytes;
        self.meshes.insert(key, Mesh { vbo: 0, ibo, count: indices.len() as i32, frame: self.frame, bytes });
    }

    /// Back to the fixed-function pipeline after a run of [`Models::draw`]s.
    ///
    /// # Safety
    /// A current GL context.
    pub unsafe fn end(&mut self) {
        // SAFETY: plain GL calls.
        unsafe {
            for a in 0..8 {
                glDisableVertexAttribArray(a);
            }
            glBindBuffer(GL_ARRAY_BUFFER, 0);
            glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, 0);
            glUseProgram(0);
        }
        self.current_program = 0;
        self.current_mesh = 0;
        self.attributes = 0;
    }

    /// `m`'s buffers made, under its key.
    ///
    /// # Safety
    /// A current GL context; GL_ARRAY_BUFFER and GL_ELEMENT_ARRAY_BUFFER are
    /// left bound to them.
    unsafe fn build(&mut self, m: &MeshDraw) {
        let frame = self.frame;
        if !self.made_keys.insert(m.key) {
            self.remade += 1;
        }
        // SAFETY: as in `draw`.
        unsafe {
            let t0 = std::time::Instant::now();
            let (mut vbo, mut ibo) = (0, 0);
            glGenBuffers(1, &mut vbo);
            glGenBuffers(1, &mut ibo);
            glBindBuffer(GL_ARRAY_BUFFER, vbo);
            let (vbytes, indices) = if m.is_morph() {
                let (verts, indices) = m.morph_base();
                let vbytes = std::mem::size_of_val(verts.as_slice());
                glBufferData(GL_ARRAY_BUFFER, vbytes as isize, verts.as_ptr().cast(), GL_STATIC_DRAW);
                (vbytes, indices)
            } else if m.is_skin() {
                let (verts, indices) = m.skin_vertices();
                let vbytes = std::mem::size_of_val(verts.as_slice());
                glBufferData(GL_ARRAY_BUFFER, vbytes as isize, verts.as_ptr().cast(), GL_STATIC_DRAW);
                (vbytes, indices)
            } else {
                let (verts, indices) = m.vertices();
                let vbytes = std::mem::size_of_val(verts.as_slice());
                glBufferData(GL_ARRAY_BUFFER, vbytes as isize, verts.as_ptr().cast(), GL_STATIC_DRAW);
                (vbytes, indices)
            };
            glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, ibo);
            let ibytes = std::mem::size_of_val(indices.as_slice());
            glBufferData(GL_ELEMENT_ARRAY_BUFFER, ibytes as isize, indices.as_ptr().cast(), GL_STATIC_DRAW);
            self.bytes += vbytes + ibytes;
            self.built.0 += t0.elapsed().as_secs_f64();
            self.built.1 += 1;
            self.meshes.insert(m.key, Mesh { vbo, ibo, count: indices.len() as i32, frame, bytes: vbytes + ibytes });
        }
    }

    /// Morph target `k`'s differences ([`MeshDraw::morph_diff`]) made under
    /// `key`: a vertex buffer with no triangles of its own.
    ///
    /// # Safety
    /// As [`Models::build`].
    unsafe fn build_diff(&mut self, m: &MeshDraw, k: usize, key: u64) {
        let t0 = std::time::Instant::now();
        let diff = m.morph_diff(k);
        let bytes = std::mem::size_of_val(diff.as_slice());
        let mut vbo = 0;
        // SAFETY: as in `draw`.
        unsafe {
            glGenBuffers(1, &mut vbo);
            glBindBuffer(GL_ARRAY_BUFFER, vbo);
            glBufferData(GL_ARRAY_BUFFER, bytes as isize, diff.as_ptr().cast(), GL_STATIC_DRAW);
        }
        self.bytes += bytes;
        self.built.0 += t0.elapsed().as_secs_f64();
        self.built.1 += 1;
        self.meshes.insert(key, Mesh { vbo, ibo: 0, count: 0, frame: self.frame, bytes });
    }

    /// Each of `meshes` made now if it is not kept (`soft::batch::
    /// file_meshes`, for a scene's models before they are drawn).
    ///
    /// # Safety
    /// A current GL context, outside a run of [`Models::draw`].
    pub unsafe fn prebuild(&mut self, meshes: &[MeshDraw]) -> usize {
        if !self.ready() {
            return 0;
        }
        let mut made = 0;
        // SAFETY: the caller's context.
        unsafe {
            for m in meshes {
                if !self.meshes.contains_key(&m.key) {
                    self.build(m);
                    made += 1;
                }
            }
            self.end();
        }
        made
    }

    /// The least recently drawn meshes deleted until the rest fit
    /// [`BUDGET`]. (Not by age: a scene's meshes made as it sets up wait
    /// for their models to come into view.)
    pub fn evict(&mut self) {
        let now = self.frame;
        let mut old: Vec<(u64, u64)> =
            self.meshes.iter().filter(|(_, m)| m.frame < now).map(|(k, m)| (m.frame, *k)).collect();
        old.sort_unstable();
        for (_, k) in old {
            if self.bytes <= BUDGET {
                break;
            }
            if let Some(m) = self.meshes.remove(&k) {
                self.bytes -= m.bytes;
                // SAFETY: buffers this renderer made.
                unsafe {
                    if m.vbo != 0 {
                        glDeleteBuffers(1, &m.vbo);
                    }
                    if m.ibo != 0 {
                        glDeleteBuffers(1, &m.ibo);
                    }
                }
            }
        }
    }
}
