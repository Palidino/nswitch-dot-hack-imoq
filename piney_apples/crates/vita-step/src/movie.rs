//! A movie picture on the GPU: the decoder's YCbCr 4:2:0 planes
//! ([`UploadFormat::Yuv420`], asked for with `piney_mpeg::movie::PLANES`)
//! uploaded as three 8-bit textures, instead of the CPU's `to_rgba`, the
//! batch and an RGBA upload a picture.
//!
//! Two passes. The first converts the planes to RGB at the picture's own
//! size, into a texture: each fragment is a texel's centre, and the
//! chroma planes, half the size and sampled nearest, give each 2 x 2
//! square its one Cb and Cr - `piney_draw::ipu_rgba`'s integer sums,
//! exact in floats (`examples/movie_gl_probe.rs` checks it against
//! `to_rgba`). The second draws that texture over the 4:3 view with the
//! GPU's bilinear filter, as the GS drew the movie sprite.
//!
//! vitaGL's shader translator crashed linking a fragment shader that
//! worked out texel coordinates itself (`floor` of a varying), so neither
//! pass does: the samplers do it.
#![allow(unsafe_code)]

use std::ffi::{CString, c_void};

use piney_draw::{Cmd, Frame, Upload, UploadFormat};

use crate::gl_draw::Viewport;

unsafe extern "C" {
    fn glCreateShader(kind: u32) -> u32;
    fn glShaderSource(shader: u32, count: i32, strings: *const *const i8, lengths: *const i32);
    fn glCompileShader(shader: u32);
    fn glGetShaderiv(shader: u32, pname: u32, out: *mut i32);
    fn glGetShaderInfoLog(shader: u32, max: i32, len: *mut i32, log: *mut i8);
    fn glCreateProgram() -> u32;
    fn glAttachShader(program: u32, shader: u32);
    fn glBindAttribLocation(program: u32, index: u32, name: *const i8);
    fn glLinkProgram(program: u32);
    fn glGetProgramiv(program: u32, pname: u32, out: *mut i32);
    fn glUseProgram(program: u32);
    fn glGetUniformLocation(program: u32, name: *const i8) -> i32;
    fn glUniform1i(loc: i32, v: i32);
    fn glGenFramebuffers(n: i32, ids: *mut u32);
    fn glBindFramebuffer(target: u32, id: u32);
    fn glFramebufferTexture2D(target: u32, attachment: u32, textarget: u32, texture: u32, level: i32);
    fn glGenBuffers(n: i32, ids: *mut u32);
    fn glBindBuffer(target: u32, id: u32);
    fn glBufferData(target: u32, size: isize, data: *const c_void, usage: u32);
    fn glVertexAttribPointer(index: u32, size: i32, ty: u32, normalized: u8, stride: i32, ptr: *const c_void);
    fn glEnableVertexAttribArray(index: u32);
    fn glDisableVertexAttribArray(index: u32);
    fn glDrawArrays(mode: u32, first: i32, count: i32);
    fn glGenTextures(n: i32, ids: *mut u32);
    fn glBindTexture(target: u32, id: u32);
    fn glActiveTexture(unit: u32);
    fn glTexParameteri(target: u32, pname: u32, param: i32);
    fn glPixelStorei(pname: u32, param: i32);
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
    fn glTexSubImage2D(
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        format: u32,
        ty: u32,
        data: *const c_void,
    );
    fn glViewport(x: i32, y: i32, w: i32, h: i32);
    fn glDisable(cap: u32);
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn glClear(mask: u32);
}

const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_ARRAY_BUFFER: u32 = 0x8892;
const GL_STATIC_DRAW: u32 = 0x88E4;
const GL_FLOAT: u32 = 0x1406;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_TRIANGLE_STRIP: u32 = 0x0005;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_LUMINANCE: u32 = 0x1909;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_NEAREST: i32 = 0x2600;
const GL_LINEAR: i32 = 0x2601;
const GL_RGBA: u32 = 0x1908;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_UNPACK_ALIGNMENT: u32 = 0x0CF5;
const GL_BLEND: u32 = 0x0BE2;
const GL_DEPTH_TEST: u32 = 0x0B71;
const GL_ALPHA_TEST: u32 = 0x0BC0;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_CULL_FACE: u32 = 0x0B44;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;

const A_POS: u32 = 0;
const A_UV: u32 = 1;

const VERTEX: &str = r"
attribute vec2 a_pos;
attribute vec2 a_uv;
varying vec2 v_uv;
void main() {
    v_uv = a_uv;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
";

/// The IPU's conversion of the texel at `v_uv` (its centre).
const CONVERT: &str = r"
uniform sampler2D u_y;
uniform sampler2D u_cb;
uniform sampler2D u_cr;
varying vec2 v_uv;
void main() {
    float y = floor(texture2D(u_y, v_uv).r * 255.0 + 0.5);
    float cb = floor(texture2D(u_cb, v_uv).r * 255.0 + 0.5) - 128.0;
    float cr = floor(texture2D(u_cr, v_uv).r * 255.0 + 0.5) - 128.0;
    float lum = floor(149.0 * max(y - 16.0, 0.0) / 64.0);
    vec3 v = vec3(lum + floor(204.0 * cr / 64.0), lum + floor(-104.0 * cr / 64.0) + floor(-50.0 * cb / 64.0), lum + floor(258.0 * cb / 64.0));
    gl_FragColor = vec4(clamp(floor((v + 1.0) * 0.5), 0.0, 255.0) / 255.0, 1.0);
}
";

/// The converted picture, filtered by the sampler.
const SHOW: &str = r"
uniform sampler2D u_rgb;
varying vec2 v_uv;
void main() {
    gl_FragColor = texture2D(u_rgb, v_uv);
}
";

/// The movie's picture, when `frame` is one: its planes' upload.
pub fn planes(frame: &Frame) -> Option<&Upload> {
    match (&frame.uploads[..], &frame.cmds[..]) {
        ([u], [Cmd::Prim(_)]) if u.format == UploadFormat::Yuv420 => Some(u),
        _ => None,
    }
}

/// The two programs, the planes' textures (two sets, used in turn so a
/// picture is never written while the GPU may still read the last) and
/// the converted picture's texture and frame buffer.
#[derive(Default)]
pub struct MovieGl {
    made: Option<Made>,
}

struct Made {
    convert: u32,
    show: u32,
    /// The quads: picture-sized (its top row at v = 0) and the view's
    /// (the frame buffer's top, its last row, at the top).
    quads: [u32; 2],
    sets: [[u32; 3]; 2],
    rgb: u32,
    fbo: u32,
    dims: (i32, i32),
    next: usize,
}

impl MovieGl {
    /// `u` drawn over `view` (the 4:3 frame's place), the screen cleared to
    /// black around it.
    pub fn draw(&mut self, u: &Upload, view: Viewport) {
        let (w, h) = (i32::from(u.width), i32::from(u.height));
        let (cw, ch) = ((w + 1) / 2, (h + 1) / 2);
        if (w * h + 2 * cw * ch) as usize > u.pixels.len() || w == 0 || h == 0 {
            return;
        }
        if self.made.as_ref().is_some_and(|m| m.dims != (w, h)) {
            self.made = None;
        }
        if self.made.is_none() {
            match make((w, h)) {
                Ok(m) => self.made = Some(m),
                Err(e) => {
                    eprintln!("vita-step: movie shaders: {e}");
                    return;
                }
            }
        }
        let Some(m) = self.made.as_mut() else { return };
        let set = m.sets[m.next];
        m.next ^= 1;
        let (y, rest) = u.pixels.split_at((w * h) as usize);
        let (cb, cr) = rest.split_at((cw * ch) as usize);
        // SAFETY: GL calls on the current context; the planes outlive them.
        unsafe {
            glDisable(GL_SCISSOR_TEST);
            glDisable(GL_BLEND);
            glDisable(GL_DEPTH_TEST);
            glDisable(GL_ALPHA_TEST);
            glDisable(GL_CULL_FACE);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            for (i, (&id, (plane, (pw, ph)))) in set.iter().zip([(y, (w, h)), (cb, (cw, ch)), (cr, (cw, ch))]).enumerate() {
                glActiveTexture(GL_TEXTURE0 + i as u32);
                glBindTexture(GL_TEXTURE_2D, id);
                glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, pw, ph, GL_LUMINANCE, GL_UNSIGNED_BYTE, plane.as_ptr().cast());
            }
            // The conversion, into the picture-sized texture.
            glBindFramebuffer(GL_FRAMEBUFFER, m.fbo);
            glViewport(0, 0, w, h);
            glUseProgram(m.convert);
            quad(m.quads[0]);
            glBindFramebuffer(GL_FRAMEBUFFER, crate::gl_draw::SCREEN_FRAMEBUFFER.load(std::sync::atomic::Ordering::Relaxed));
            // The picture over the view.
            glClearColor(0.0, 0.0, 0.0, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            glViewport(view.x, view.y, view.w, view.h);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, m.rgb);
            glUseProgram(m.show);
            quad(m.quads[1]);
            glUseProgram(0);
            glBindTexture(GL_TEXTURE_2D, 0);
        }
    }
}

/// The strip in buffer `vbo` drawn with the program in use.
unsafe fn quad(vbo: u32) {
    // SAFETY: (the caller's) GL calls on the current context.
    unsafe {
        glBindBuffer(GL_ARRAY_BUFFER, vbo);
        glEnableVertexAttribArray(A_POS);
        glEnableVertexAttribArray(A_UV);
        glVertexAttribPointer(A_POS, 2, GL_FLOAT, 0, 16, std::ptr::null());
        glVertexAttribPointer(A_UV, 2, GL_FLOAT, 0, 16, 8 as *const c_void);
        glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        glDisableVertexAttribArray(A_POS);
        glDisableVertexAttribArray(A_UV);
        glBindBuffer(GL_ARRAY_BUFFER, 0);
    }
}

fn make((w, h): (i32, i32)) -> Result<Made, String> {
    let prefix = if cfg!(target_os = "vita") { "" } else { "#version 120\n" };
    let (cw, ch) = ((w + 1) / 2, (h + 1) / 2);
    // SAFETY: GL calls on the current context with data that outlives them.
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
                let mut buf = vec![0i8; 2048];
                let mut n = 0;
                glGetShaderInfoLog(s, buf.len() as i32, &mut n, buf.as_mut_ptr());
                let text: Vec<u8> = buf[..n.max(0) as usize].iter().map(|&c| c as u8).collect();
                return Err(format!("shader {kind:#x}: {}", String::from_utf8_lossy(&text)));
            }
            Ok(s)
        };
        let link = |fragment: &str, samplers: &[&std::ffi::CStr]| -> Result<u32, String> {
            let vs = compile(GL_VERTEX_SHADER, VERTEX)?;
            let fs = compile(GL_FRAGMENT_SHADER, fragment)?;
            let p = glCreateProgram();
            glAttachShader(p, vs);
            glAttachShader(p, fs);
            glBindAttribLocation(p, A_POS, c"a_pos".as_ptr());
            glBindAttribLocation(p, A_UV, c"a_uv".as_ptr());
            glLinkProgram(p);
            let mut ok = 0;
            glGetProgramiv(p, GL_LINK_STATUS, &mut ok);
            if ok == 0 {
                return Err("link failed".into());
            }
            glUseProgram(p);
            for (unit, name) in samplers.iter().enumerate() {
                glUniform1i(glGetUniformLocation(p, name.as_ptr()), unit as i32);
            }
            glUseProgram(0);
            Ok(p)
        };
        let convert = link(CONVERT, &[c"u_y", c"u_cb", c"u_cr"])?;
        let show = link(SHOW, &[c"u_rgb"])?;
        // Clip-space x, y and texture u, v. The conversion's v = 0 is the
        // picture's top row, drawn at the frame buffer's top (its last row);
        // shown, that last row (v = 1) goes at the view's top.
        let picture: [f32; 16] = [-1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, -1.0, -1.0, 0.0, 1.0, 1.0, -1.0, 1.0, 1.0];
        let view: [f32; 16] = [-1.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 0.0, 0.0, 1.0, -1.0, 1.0, 0.0];
        let mut quads = [0u32; 2];
        glGenBuffers(2, quads.as_mut_ptr());
        for (&vbo, data) in quads.iter().zip([picture, view]) {
            glBindBuffer(GL_ARRAY_BUFFER, vbo);
            glBufferData(GL_ARRAY_BUFFER, size_of_val(&data) as isize, data.as_ptr().cast(), GL_STATIC_DRAW);
        }
        glBindBuffer(GL_ARRAY_BUFFER, 0);
        let texture = |pw: i32, ph: i32, format: u32, filter: i32| -> u32 {
            let mut id = 0;
            glGenTextures(1, &mut id);
            glBindTexture(GL_TEXTURE_2D, id);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, filter);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, filter);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            glTexImage2D(GL_TEXTURE_2D, 0, format as i32, pw, ph, 0, format, GL_UNSIGNED_BYTE, std::ptr::null());
            id
        };
        glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
        let mut sets = [[0u32; 3]; 2];
        for set in &mut sets {
            *set = [
                texture(w, h, GL_LUMINANCE, GL_NEAREST),
                texture(cw, ch, GL_LUMINANCE, GL_NEAREST),
                texture(cw, ch, GL_LUMINANCE, GL_NEAREST),
            ];
        }
        let rgb = texture(w, h, GL_RGBA, GL_LINEAR);
        glBindTexture(GL_TEXTURE_2D, 0);
        let mut fbo = 0;
        glGenFramebuffers(1, &mut fbo);
        glBindFramebuffer(GL_FRAMEBUFFER, fbo);
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, rgb, 0);
        glBindFramebuffer(GL_FRAMEBUFFER, crate::gl_draw::SCREEN_FRAMEBUFFER.load(std::sync::atomic::Ordering::Relaxed));
        Ok(Made { convert, show, quads, sets, rgb, fbo, dims: (w, h), next: 0 })
    }
}
