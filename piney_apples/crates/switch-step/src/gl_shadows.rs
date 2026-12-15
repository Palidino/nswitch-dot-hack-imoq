//! The shadow volumes on the GPU (`docs/engine/shadow.md`): a pass's
//! volumes ([`piney_draw::ShadowVolume`], piney-desktop's `GPU_SHADOWS`)
//! stretched in a vertex shader, VU1's `mc_DrawShadow2` and `3` (lit faces
//! stay, unlit ones move by the stretch, silhouette edges become quads),
//! counted in the screen's stencil against the depth so far, and the
//! screen darkened where a count is above 0.
//!
//! The stencil is 0 between passes (cleared with the frame). Its low seven
//! bits count, its top bit closes a pixel a group has darkened. The groups
//! go first to last (the first in the list wins where they overlap): each
//! counts its volumes into the open pixels, then darkens the pixels whose
//! count is not 0 and sets them back to 0, or, with a group after it,
//! closes them. "Not 0" rather than "above 0": which winding is a front
//! face differs between GL and vitaGL (whose screen is drawn upside down,
//! glFrontFace only changing culling), so the sign of a count does too.
//! Where the GS counts in a small buffer and lays it filtered (a blur),
//! here the counts are the screen's own pixels: the same shadow,
//! sharp-edged; a pass's copies (`taps`) darken the same pixels again.

use std::collections::HashMap;
use std::ffi::{CString, c_void};

use piney_draw::{ShadowPass, VolumeMesh};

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
    fn glUniform1f(loc: i32, v: f32);
    fn glUniform3fv(loc: i32, count: i32, v: *const f32);
    fn glUniform2f(loc: i32, a: f32, b: f32);
    fn glUniform4f(loc: i32, a: f32, b: f32, c: f32, d: f32);
    fn glUniformMatrix4fv(loc: i32, count: i32, transpose: u8, v: *const f32);
    fn glGenBuffers(n: i32, ids: *mut u32);
    fn glBindBuffer(target: u32, id: u32);
    fn glBufferData(target: u32, size: isize, data: *const c_void, usage: u32);
    fn glDeleteBuffers(n: i32, ids: *const u32);
    fn glVertexAttribPointer(index: u32, size: i32, ty: u32, normalized: u8, stride: i32, ptr: *const c_void);
    fn glEnableVertexAttribArray(index: u32);
    fn glDisableVertexAttribArray(index: u32);
    fn glDrawElements(mode: u32, count: i32, ty: u32, indices: *const c_void);
    fn glEnable(cap: u32);
    fn glDisable(cap: u32);
    fn glDepthFunc(func: u32);
    fn glDepthMask(flag: u8);
    fn glColorMask(r: u8, g: u8, b: u8, a: u8);
    fn glBlendFuncSeparate(src_rgb: u32, dst_rgb: u32, src_alpha: u32, dst_alpha: u32);
    fn glBlendEquation(mode: u32);
    fn glStencilFunc(func: u32, reference: i32, mask: u32);
    fn glStencilMask(mask: u32);
    fn glStencilOp(sfail: u32, dpfail: u32, dppass: u32);
    fn glStencilOpSeparate(face: u32, sfail: u32, dpfail: u32, dppass: u32);
    fn glEnableClientState(array: u32);
    fn glDisableClientState(array: u32);
    fn glVertexPointer(size: i32, ty: u32, stride: i32, ptr: *const c_void);
    fn glColorPointer(size: i32, ty: u32, stride: i32, ptr: *const c_void);
    fn glDrawArrays(mode: u32, first: i32, count: i32);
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
const GL_TRIANGLE_STRIP: u32 = 0x0005;
const GL_DEPTH_TEST: u32 = 0x0B71;
const GL_STENCIL_TEST: u32 = 0x0B90;
const GL_BLEND: u32 = 0x0BE2;
const GL_ALPHA_TEST: u32 = 0x0BC0;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_CULL_FACE: u32 = 0x0B44;
const GL_GREATER: u32 = 0x0204;
const GL_EQUAL: u32 = 0x0202;
const GL_LEQUAL: u32 = 0x0203;
const GL_NOTEQUAL: u32 = 0x0205;
const GL_ALWAYS: u32 = 0x0207;
const GL_KEEP: u32 = 0x1E00;
const GL_REPLACE: u32 = 0x1E01;
const GL_INCR_WRAP: u32 = 0x8507;
const GL_DECR_WRAP: u32 = 0x8508;
const GL_FRONT: u32 = 0x0404;
const GL_BACK: u32 = 0x0405;
const GL_ZERO: u32 = 0;
const GL_ONE: u32 = 1;
const GL_ONE_MINUS_SRC_COLOR: u32 = 0x0301;
const GL_FUNC_ADD: u32 = 0x8006;
const GL_VERTEX_ARRAY: u32 = 0x8074;
const GL_COLOR_ARRAY: u32 = 0x8076;
const GL_TEXTURE_COORD_ARRAY: u32 = 0x8078;

/// A volume vertex: a face's corner (`kind` 4) or an edge quad's (`kind` 0
/// to 3: a, b, a + e, b + e), with the edge's two ends and two faces; in a
/// chunk's buffer, `kind` plus 8 times the volume's slot.
#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    p0: [f32; 3],
    p1: [f32; 3],
    n0: [f32; 3],
    n1: [f32; 3],
    kind: f32,
}

const VERTEX: &str = r"
attribute vec3 a_p0;
attribute vec3 a_p1;
attribute vec3 a_n0;
attribute vec3 a_n1;
attribute float a_kind;
uniform mat4 u_matrix[CHUNK];
uniform vec3 u_light[CHUNK];
uniform vec3 u_stretch[CHUNK];
uniform mat4 u_view;
uniform vec4 u_screen;
// Half a window pixel in clip units (gl_models' u_pixel).
uniform vec2 u_pixel;
// A vertex moved by the stretch, but no nearer than w 16: a volume the
// light carries past the camera (a stream's light toward it, the length
// longer than the way to the camera) stops in front of it, as the GS's
// is cut at the near plane and closed there (mc_DrawShadowClip); GL's
// clipping would cut it open. Every face moves a vertex the same way, so
// the volume stays closed. (Their depth must interpolate straight across
// such long triangles: soft_batch::depth is linear for 3D.)
vec3 stretched(mat4 m, vec3 p, vec3 e) {
    float wa = (m * vec4(p, 1.0)).w;
    float wb = (m * vec4(p + e, 1.0)).w;
    float s = 1.0;
    if (wb < 16.0) {
        s = wa > 16.0 ? (wa - 16.0) / (wa - wb) : 0.0;
    }
    return p + e * s;
}

void main() {
    // The volume's slot in the chunk (int() of a whole number plus a
    // quarter, whether it truncates or rounds), and what the vertex is.
    float slot = floor((a_kind + 0.25) / 8.0);
    float kind = a_kind - 8.0 * slot;
    int i = int(slot + 0.25);
    vec3 light = u_light[i];
    vec3 stretch = u_stretch[i];
    mat4 m = u_view * u_matrix[i];
    // mc_DrawShadow1's flag: lit when the light meets the face.
    float lit0 = dot(light, a_n0) < 0.0 ? 1.0 : 0.0;
    vec3 p;
    if (kind > 3.5) {
        // mc_DrawShadow2: an unlit face moves (the far cap).
        p = lit0 > 0.5 ? a_p0 : stretched(m, a_p0, stretch);
    } else {
        // mc_DrawShadow3: an edge between a lit and an unlit face, run as
        // its first face runs it when that one is lit.
        float lit1 = dot(light, a_n1) < 0.0 ? 1.0 : 0.0;
        if (lit0 == lit1) {
            gl_Position = vec4(0.0, 0.0, 2.0, 1.0);
            return;
        }
        vec3 a = lit0 > 0.5 ? a_p0 : a_p1;
        vec3 b = lit0 > 0.5 ? a_p1 : a_p0;
        float second = (kind > 0.5 && kind < 1.5) || kind > 2.5 ? 1.0 : 0.0;
        p = second > 0.5 ? b : a;
        if (kind > 1.5) {
            p = stretched(m, p, stretch);
        }
    }
    vec4 q = m * vec4(p, 1.0);
    // As the models' (gl_models' finish): frame pixels to clip space, the
    // GS's Z to depth.
    q.z = q.z * 16.0;
    float w = q.w;
    float x = q.x / u_screen.x - w;
    float y = w - q.y / u_screen.y - u_pixel.y * w;
    float gz = clamp(q.z / w, 0.0, 4294967296.0);
    // soft_batch::depth: linear in two pieces.
    float d = min(gz < 262144.0 ? gz / 16777216.0 : 0.015625 + (gz - 262144.0) * 2.2920665451074952e-10, 1.0);
    gl_Position = vec4(x * u_screen.z + u_pixel.x * w, y, (2.0 * d - 1.0) * w, w);
}
";

const FRAGMENT: &str = r"
void main() {
    gl_FragColor = vec4(0.0, 0.0, 0.0, 0.0);
}
";

struct Program {
    id: u32,
    matrix: i32,
    light: i32,
    stretch: i32,
    view: i32,
    screen: i32,
    pixel: i32,
}

/// One volume of a chunk being drawn: its index in the group and its
/// mesh's key.
type Slot = (usize, u64);

/// For timing on the console: bit 0 draws no volumes, bit 1 no quads.
pub static SKIP: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Volumes drawn at once: their matrices, lights and stretches in uniform
/// arrays, their meshes one after another in a buffer of their own (vitaGL
/// spends ~25 us on a draw).
const CHUNK: usize = 24;

/// One volume mesh's geometry, kept for the chunks made of it.
struct Geo {
    verts: Vec<Vertex>,
    indices: Vec<u16>,
    frame: u64,
}

/// A run of meshes' buffer.
struct Chunk {
    vbo: u32,
    ibo: u32,
    count: i32,
    verts: usize,
    frame: u64,
}

/// A hasher for keys that are already spread (counters, hashes): the key
/// times an odd constant.
#[derive(Default)]
struct Spread(u64);

impl std::hash::Hasher for Spread {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

type Map<V> = HashMap<u64, V, std::hash::BuildHasherDefault<Spread>>;

const ALL: [[f32; 2]; 4] = [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]];

/// A quad's corner for the fixed-function passes: clip-space x, y, z, w
/// (as the batch's vertices), then colour.
#[repr(C)]
#[derive(Clone, Copy)]
struct QuadVertex {
    pos: [f32; 4],
    rgba: [u8; 4],
}

#[derive(Default)]
pub struct Shadows {
    /// None before the first try; Some(None) when the shaders did not build.
    program: Option<Option<Program>>,
    geos: Map<Geo>,
    chunks: Map<Chunk>,
    /// A chunk's matrices, lights and stretches, kept between draws.
    uniforms: (Vec<f32>, Vec<f32>, Vec<f32>),
    frame: u64,
    /// Volumes and draws, and the chunks' buffers made, for the timing
    /// line.
    pub volumes: u64,
    pub draws: u64,
    pub made: u64,
    pub vertices: u64,
    pub passes: u64,
    pub groups: u64,
}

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

const A_P0: u32 = 0;
const A_P1: u32 = 1;
const A_N0: u32 = 2;
const A_N1: u32 = 3;
const A_KIND: u32 = 4;

fn build() -> Result<Program, String> {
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
        let vs = compile(GL_VERTEX_SHADER, &VERTEX.replace("CHUNK", &CHUNK.to_string()))?;
        let fs = compile(GL_FRAGMENT_SHADER, FRAGMENT)?;
        let id = glCreateProgram();
        glAttachShader(id, vs);
        glAttachShader(id, fs);
        for (i, name) in [(A_P0, c"a_p0"), (A_P1, c"a_p1"), (A_N0, c"a_n0"), (A_N1, c"a_n1"), (A_KIND, c"a_kind")] {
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
            matrix: u(c"u_matrix"),
            light: u(c"u_light"),
            stretch: u(c"u_stretch"),
            view: u(c"u_view"),
            screen: u(c"u_screen"),
            pixel: u(c"u_pixel"),
        })
    }
}

/// A volume mesh's vertices and triangles (u16 indices; None past them).
fn geometry(m: &VolumeMesh) -> Option<(Vec<Vertex>, Vec<u16>)> {
    let at = |i: u32| m.positions.get(i as usize).copied().unwrap_or([0.0; 3]);
    let face = |f: u16| m.faces.get(usize::from(f)).copied().unwrap_or([0.0; 3]);
    let mut verts = Vec::with_capacity(m.tris.len() * 3 + m.edges.len() * 4);
    let mut indices = Vec::with_capacity(m.tris.len() * 3 + m.edges.len() * 6);
    for &(t, f) in &m.tris {
        let n = face(f);
        for i in t {
            indices.push(u16::try_from(verts.len()).ok()?);
            verts.push(Vertex { p0: at(i), p1: [0.0; 3], n0: n, n1: n, kind: 4.0 });
        }
    }
    for &([v0, v1], fa, fb) in &m.edges {
        let n0 = face(fa);
        // An open edge (four in the game) always stands.
        let n1 = fb.map_or(n0.map(|c| -c), face);
        let first = u16::try_from(verts.len() + 3).ok()?;
        let first = first - 3;
        for k in 0..4 {
            verts.push(Vertex { p0: at(v0), p1: at(v1), n0, n1, kind: k as f32 });
        }
        // The strip a, b, a + e, b + e as two triangles wound alike.
        indices.extend([0, 1, 2, 2, 1, 3].map(|k| first + k));
    }
    Some((verts, indices))
}

impl Shadows {
    fn ready(&mut self) -> bool {
        if self.program.is_none() {
            let built = build();
            if let Err(e) = &built {
                eprintln!("switch-step: shadow shaders: {e}");
            }
            self.program = Some(built.ok());
        }
        matches!(self.program, Some(Some(_)))
    }

    /// `pass` drawn: the stencil counted and the screen darkened, over a
    /// frame `width` by `height` drawn `wide` times across (the viewport's
    /// clip-space x scale). Leaves the fixed-function client arrays on at
    /// `base` (the batch's vertices, `stride` apart), no program bound,
    /// the stencil test off; other state as it falls.
    /// `pixel`: half a window pixel in clip units (gl_models' `u_pixel`).
    ///
    /// # Safety
    /// A current GL context, outside a run of model draws.
    pub unsafe fn draw(&mut self, pass: &ShadowPass, width: f32, height: f32, wide: f32, pixel: [f32; 2], base: *const u8, stride: i32) {
        if !self.ready() {
            return;
        }
        self.frame += 1;
        let Some(Some(p)) = &self.program else { return };
        let (pid, pm, pl, ps, psc, pv, ppx) = (p.id, p.matrix, p.light, p.stretch, p.screen, p.view, p.pixel);
        let skip = SKIP.load(std::sync::atomic::Ordering::Relaxed);
        self.passes += 1;
        self.groups += pass.groups.iter().filter(|g| !g.volumes.is_empty()).count() as u64;
        // The rectangle the GS's buffer covers, in clip space.
        let [x0, y0, x1, y1] = pass.rect;
        let cx = |x: f32| (x / (width / 2.0) - 1.0) * wide;
        let cy = |y: f32| 1.0 - y / (height / 2.0);
        let rect = [[cx(x0), cy(y1)], [cx(x1), cy(y1)], [cx(x0), cy(y0)], [cx(x1), cy(y0)]];
        // SAFETY: GL calls on the current context; the quads' vertices
        // outlive their draws.
        unsafe {
            let quad = |corners: [[f32; 2]; 4], rgba: [u8; 4]| {
                let q = corners.map(|[x, y]| QuadVertex { pos: [x, y, 0.0, 1.0], rgba });
                let s = std::mem::size_of::<QuadVertex>() as i32;
                glVertexPointer(4, GL_FLOAT, s, q.as_ptr().cast());
                glColorPointer(4, GL_UNSIGNED_BYTE, s, q.as_ptr().cast::<u8>().add(16).cast());
                glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
            };
            glDisable(GL_TEXTURE_2D);
            glDisable(GL_ALPHA_TEST);
            glDisable(GL_BLEND);
            glDisable(GL_CULL_FACE);
            glDisable(GL_DEPTH_TEST);
            glDepthMask(0);
            glDisableClientState(GL_TEXTURE_COORD_ARRAY);
            // TransShadowTex writes the alpha over the buffer's rectangle:
            // 0 where nothing is counted (the darkened pixels' below).
            glColorMask(0, 0, 0, 1);
            if skip & 2 == 0 {
                quad(rect, [0; 4]);
            }
            glEnable(GL_STENCIL_TEST);
            let last = pass.groups.iter().rposition(|g| !g.volumes.is_empty());
            for (gi, g) in pass.groups.iter().enumerate() {
                if g.volumes.is_empty() {
                    continue;
                }
                // The volumes into the open pixels: one winding up, the
                // other down (swapped when the world matrix mirrors), where
                // they lie nearer than what is drawn (ZTST GREATER, no
                // write).
                glColorMask(0, 0, 0, 0);
                glDisableClientState(GL_VERTEX_ARRAY);
                glDisableClientState(GL_COLOR_ARRAY);
                glUseProgram(pid);
                glUniform4f(psc, width / 2.0, height / 2.0, wide, 0.0);
                glUniform2f(ppx, pixel[0], pixel[1]);
                glUniformMatrix4fv(pv, 1, 0, pass.view.as_ptr());
                glEnable(GL_DEPTH_TEST);
                glDepthFunc(GL_GREATER);
                glStencilFunc(GL_EQUAL, 0, 0x80);
                glStencilMask(0x7f);
                for a in [A_P0, A_P1, A_N0, A_N1, A_KIND] {
                    glEnableVertexAttribArray(a);
                }
                let frame = self.frame;
                // The plain volumes, then those whose world matrix mirrors
                // (whose windings count the other way).
                for mirrored in [false, true] {
                    let (up, down) = if mirrored { (GL_BACK, GL_FRONT) } else { (GL_FRONT, GL_BACK) };
                    let mut set = false;
                    let mut run: Vec<Slot> = Vec::with_capacity(CHUNK);
                    let mut verts = 0usize;
                    let picked = g.volumes.iter().enumerate().filter(|(_, v)| v.mirrored == mirrored);
                    for (i, v) in picked {
                        let Some(geo) = self.geo(&v.mesh) else { continue };
                        geo.frame = frame;
                        let n = geo.verts.len();
                        if run.len() == CHUNK || verts + n > usize::from(u16::MAX) {
                            if !set {
                                glStencilOpSeparate(up, GL_KEEP, GL_KEEP, GL_INCR_WRAP);
                                glStencilOpSeparate(down, GL_KEEP, GL_KEEP, GL_DECR_WRAP);
                                set = true;
                            }
                            if skip & 1 == 0 {
                                self.draw_chunk(&run, &g.volumes, (pm, pl, ps));
                            }
                            (run, verts) = (Vec::with_capacity(CHUNK), 0);
                        }
                        run.push((i, v.mesh.key));
                        verts += n;
                    }
                    if !run.is_empty() {
                        if !set {
                            glStencilOpSeparate(up, GL_KEEP, GL_KEEP, GL_INCR_WRAP);
                            glStencilOpSeparate(down, GL_KEEP, GL_KEEP, GL_DECR_WRAP);
                        }
                        if skip & 1 == 0 {
                            self.draw_chunk(&run, &g.volumes, (pm, pl, ps));
                        }
                    }
                }
                for a in [A_P0, A_P1, A_N0, A_N1, A_KIND] {
                    glDisableVertexAttribArray(a);
                }
                glBindBuffer(GL_ARRAY_BUFFER, 0);
                glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, 0);
                glUseProgram(0);
                glEnableClientState(GL_VERTEX_ARRAY);
                glEnableClientState(GL_COLOR_ARRAY);
                glDisable(GL_DEPTH_TEST);
                // The GS keeps only counts above 0 (the subtraction of 0x80
                // takes the rest to 0): a count below 0 (7-bit, 64-127; a
                // volume folding over itself under a low light) is cleared.
                glStencilFunc(GL_LEQUAL, 0x40, 0x7f);
                glStencilOp(GL_KEEP, GL_KEEP, GL_ZERO);
                quad(ALL, [0; 4]);
                // TransShadowTex: the pixels counted, darkened by alpha x
                // darkness / 0x80 of 0x80 (Cd - Cd As), the alpha written.
                // The last copy sets them to 0, or closes them (0x80) when
                // a group follows.
                let a = (u32::from(g.alpha) * u32::from(pass.darkness)) >> 7;
                let k = ((a * 255 + 64) / 128).min(255) as u8;
                let after = if Some(gi) == last { 0 } else { 0x80 };
                glColorMask(1, 1, 1, 1);
                glEnable(GL_BLEND);
                glBlendFuncSeparate(GL_ZERO, GL_ONE_MINUS_SRC_COLOR, GL_ONE, GL_ZERO);
                glBlendEquation(GL_FUNC_ADD);
                glStencilFunc(GL_NOTEQUAL, after, 0x7f);
                let taps = pass.taps.len().max(1);
                for t in 0..taps {
                    if t + 1 == taps {
                        glStencilMask(0xff);
                        glStencilOp(GL_KEEP, GL_KEEP, GL_REPLACE);
                    } else {
                        glStencilOp(GL_KEEP, GL_KEEP, GL_KEEP);
                    }
                    if skip & 2 == 0 {
                        quad(ALL, [k, k, k, a.min(255) as u8]);
                    }
                }
                glDisable(GL_BLEND);
            }
            if pass.groups.iter().filter(|g| !g.volumes.is_empty()).count() > 1 {
                // The closed pixels open again.
                glColorMask(0, 0, 0, 0);
                glStencilMask(0xff);
                glStencilFunc(GL_ALWAYS, 0, 0xff);
                glStencilOp(GL_REPLACE, GL_REPLACE, GL_REPLACE);
                quad(ALL, [0; 4]);
            }
            glColorMask(1, 1, 1, 1);
            glStencilMask(0xff);
            glDisable(GL_STENCIL_TEST);
            glEnableClientState(GL_TEXTURE_COORD_ARRAY);
            glVertexPointer(4, GL_FLOAT, stride, base.cast());
            glColorPointer(4, GL_UNSIGNED_BYTE, stride, base.add(24).cast());
        }
    }

    /// `m`'s geometry, made the first time; None past u16 indices.
    fn geo(&mut self, m: &VolumeMesh) -> Option<&mut Geo> {
        if !self.geos.contains_key(&m.key) {
            let (verts, indices) = geometry(m)?;
            self.geos.insert(m.key, Geo { verts, indices, frame: self.frame });
        }
        self.geos.get_mut(&m.key)
    }

    /// `run`'s volumes (of `volumes`) counted in one draw, its buffer made
    /// the first time that run of meshes is drawn.
    ///
    /// # Safety
    /// A current GL context with the volume program in use, its attributes
    /// on.
    unsafe fn draw_chunk(&mut self, run: &[Slot], volumes: &[piney_draw::ShadowVolume], (pm, pl, ps): (i32, i32, i32)) {
        let key = run.iter().fold(0x243f_6a88_85a3_08d3u64, |h, &(_, k)| {
            (h.rotate_left(23) ^ k).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        });
        let frame = self.frame;
        if !self.chunks.contains_key(&key) {
            let (mut verts, mut indices) = (Vec::new(), Vec::new());
            for (slot, &(_, mesh)) in run.iter().enumerate() {
                let Some(geo) = self.geos.get(&mesh) else { continue };
                let base = verts.len() as u16;
                verts.extend(geo.verts.iter().map(|v| Vertex { kind: v.kind + 8.0 * slot as f32, ..*v }));
                indices.extend(geo.indices.iter().map(|&i| base + i));
            }
            let (mut vbo, mut ibo) = (0, 0);
            // SAFETY: the caller's context; glBufferData copies the data.
            unsafe {
                glGenBuffers(1, &mut vbo);
                glGenBuffers(1, &mut ibo);
                glBindBuffer(GL_ARRAY_BUFFER, vbo);
                let vb = std::mem::size_of_val(verts.as_slice());
                glBufferData(GL_ARRAY_BUFFER, vb as isize, verts.as_ptr().cast(), GL_STATIC_DRAW);
                glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, ibo);
                let ib = std::mem::size_of_val(indices.as_slice());
                glBufferData(GL_ELEMENT_ARRAY_BUFFER, ib as isize, indices.as_ptr().cast(), GL_STATIC_DRAW);
            }
            self.chunks.insert(key, Chunk { vbo, ibo, count: indices.len() as i32, verts: verts.len(), frame });
            self.made += 1;
        }
        let Some(c) = self.chunks.get_mut(&key) else { return };
        c.frame = frame;
        let (matrices, lights, stretches) = &mut self.uniforms;
        matrices.clear();
        lights.clear();
        stretches.clear();
        for &(i, _) in run {
            let v = &volumes[i];
            matrices.extend_from_slice(&v.matrix);
            lights.extend_from_slice(&v.light);
            stretches.extend_from_slice(&v.stretch);
        }
        let n = run.len() as i32;
        // SAFETY: the caller's context; the arrays outlive the calls.
        unsafe {
            glBindBuffer(GL_ARRAY_BUFFER, c.vbo);
            glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, c.ibo);
            let s = std::mem::size_of::<Vertex>() as i32;
            let f = |k: usize| (k * 4) as *const c_void;
            glVertexAttribPointer(A_P0, 3, GL_FLOAT, 0, s, f(0));
            glVertexAttribPointer(A_P1, 3, GL_FLOAT, 0, s, f(3));
            glVertexAttribPointer(A_N0, 3, GL_FLOAT, 0, s, f(6));
            glVertexAttribPointer(A_N1, 3, GL_FLOAT, 0, s, f(9));
            glVertexAttribPointer(A_KIND, 1, GL_FLOAT, 0, s, f(12));
            glUniformMatrix4fv(pm, n, 0, matrices.as_ptr());
            glUniform3fv(pl, n, lights.as_ptr());
            glUniform3fv(ps, n, stretches.as_ptr());
            glDrawElements(GL_TRIANGLES, c.count, GL_UNSIGNED_SHORT, std::ptr::null());
        }
        self.volumes += run.len() as u64;
        self.draws += 1;
        self.vertices += c.verts as u64;
    }

    /// Chunks not drawn for a while deleted (their characters out of
    /// view), and meshes' geometry kept longer.
    pub fn evict(&mut self) {
        let now = self.frame;
        self.chunks.retain(|_, c| {
            let keep = now.saturating_sub(c.frame) < 240;
            if !keep {
                // SAFETY: buffers this renderer made.
                unsafe {
                    glDeleteBuffers(1, &c.vbo);
                    glDeleteBuffers(1, &c.ibo);
                }
            }
            keep
        });
        self.geos.retain(|_, g| now.saturating_sub(g.frame) < 3600);
    }
}
