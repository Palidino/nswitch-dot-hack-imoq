//! The Switch around the game: an OpenGL context on the default window
//! (EGL, devkitPro's Mesa on the Tegra X1's GPU), the pad read as the
//! PS2's, the frame shown and the game's frame clock kept on the display's
//! vblank. The drawing itself is [`crate::gl_draw`]'s.
//!
//! The context is OpenGL's compatibility profile: `gl_draw` draws with
//! GL 1.x's fixed function (client arrays, `glAlphaFunc`, `GL_MODULATE`)
//! and the model, shadow and movie shaders are GLSL 1.20, as on the Mac's
//! OSMesa probes.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::Relaxed};

/// libnx's default window: the handheld screen's size, which the system
/// scales to the TV when docked.
pub const SCREEN_W: i32 = 1280;
pub const SCREEN_H: i32 = 720;

/// The log, beside the disc on the SD card.
const LOG: &str = "sdmc:/switch/dothack/log.txt";

/// The splash (the NRO's romfs, packed by port/switch/build.sh): the boot
/// art as raw RGB at the screen's size.
const SPLASH: &str = "romfs:/splash.rgb";

type EglDisplay = *mut c_void;
type EglSurface = *mut c_void;
type EglContext = *mut c_void;
type EglConfig = *mut c_void;

unsafe extern "C" {
    fn nwindowGetDefault() -> *mut c_void;
    fn appletMainLoop() -> bool;
    fn glFinish();
    fn eglGetDisplay(display: *mut c_void) -> EglDisplay;
    fn eglInitialize(display: EglDisplay, major: *mut i32, minor: *mut i32) -> u32;
    fn eglBindAPI(api: u32) -> u32;
    fn eglChooseConfig(display: EglDisplay, attribs: *const i32, configs: *mut EglConfig, size: i32, count: *mut i32) -> u32;
    fn eglCreateWindowSurface(display: EglDisplay, config: EglConfig, window: *mut c_void, attribs: *const i32) -> EglSurface;
    fn eglCreateContext(display: EglDisplay, config: EglConfig, share: EglContext, attribs: *const i32) -> EglContext;
    fn eglMakeCurrent(display: EglDisplay, draw: EglSurface, read: EglSurface, context: EglContext) -> u32;
    fn eglSwapBuffers(display: EglDisplay, surface: EglSurface) -> u32;
    fn eglSwapInterval(display: EglDisplay, interval: i32) -> u32;
    fn eglGetError() -> i32;
    fn eglGetProcAddress(name: *const std::ffi::c_char) -> *const c_void;
    fn eglDestroyContext(display: EglDisplay, context: EglContext) -> u32;
    fn eglDestroySurface(display: EglDisplay, surface: EglSurface) -> u32;
    fn eglTerminate(display: EglDisplay) -> u32;
    fn dup2(old: i32, new: i32) -> i32;
    fn glue_pad_init();
    fn glue_pad_read(buttons: *mut u64, sticks: *mut i32);
    fn glue_romfs_init() -> u32;
    fn glue_memory(used: *mut u64, total: *mut u64);
    fn glue_is_application() -> i32;
    fn glClear(mask: u32);
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn glViewport(x: i32, y: i32, w: i32, h: i32);
    fn glDisable(cap: u32);
    fn glEnable(cap: u32);
    fn glMatrixMode(mode: u32);
    fn glLoadIdentity();
    fn glGenTextures(n: i32, ids: *mut u32);
    fn glDeleteTextures(n: i32, ids: *const u32);
    fn glBindTexture(target: u32, id: u32);
    fn glTexParameteri(target: u32, pname: u32, param: i32);
    fn glTexEnvi(target: u32, pname: u32, param: i32);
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
    fn glDisableClientState(array: u32);
    fn glVertexPointer(size: i32, ty: u32, stride: i32, ptr: *const c_void);
    fn glTexCoordPointer(size: i32, ty: u32, stride: i32, ptr: *const c_void);
    fn glDrawArrays(mode: u32, first: i32, count: i32);
    fn glGetString(name: u32) -> *const u8;
}

const GL_COLOR_BUFFER_BIT: u32 = 0x4000;

// EGL's numbers (EGL/egl.h).
const EGL_NONE: i32 = 0x3038;
const EGL_RED_SIZE: i32 = 0x3024;
const EGL_GREEN_SIZE: i32 = 0x3023;
const EGL_BLUE_SIZE: i32 = 0x3022;
const EGL_ALPHA_SIZE: i32 = 0x3021;
const EGL_DEPTH_SIZE: i32 = 0x3025;
const EGL_STENCIL_SIZE: i32 = 0x3026;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_OPENGL_BIT: i32 = 0x0008;
const EGL_OPENGL_API: u32 = 0x30A2;

static DISPLAY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SURFACE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CONTEXT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// stdout and stderr into [`LOG`] (an NRO's go nowhere), made new each run.
pub fn log_to_card() {
    use std::os::fd::IntoRawFd;
    let _ = std::fs::create_dir_all("sdmc:/switch/dothack");
    if let Ok(f) = std::fs::File::create(LOG) {
        let fd = f.into_raw_fd();
        // SAFETY: `fd` is an open file of ours; 1 and 2 are the standard
        // streams, replaced.
        unsafe {
            dup2(fd, 1);
            dup2(fd, 2);
        }
    }
    println!("switch-step: started; {}", if application() { "as an application (all the memory)" } else { "as an applet (limited memory: launch over a game for all of it)" });
}

/// Whether the NRO was started over a game (title takeover) rather than
/// from the album, where far less memory is given.
pub fn application() -> bool {
    // SAFETY: a plain libnx call.
    unsafe { glue_is_application() != 0 }
}

/// The process's memory in use and in all, in MB.
pub fn memory() -> (u64, u64) {
    let (mut used, mut total) = (0, 0);
    // SAFETY: both are written by the call.
    unsafe { glue_memory(&mut used, &mut total) };
    (used >> 20, total >> 20)
}

/// The GL context on the default window, the GL entry points loaded, the
/// pad and the NRO's romfs opened. A failure here is reported in the log
/// and ends the app (there is nothing to draw a message with).
pub fn init() {
    // SAFETY: EGL calls on this thread, which keeps the context; every
    // pointer passed lives through its call.
    unsafe {
        glue_pad_init();
        let rc = glue_romfs_init();
        if rc != 0 {
            println!("switch-step: romfs: {rc:#x} (no splash)");
        }
        let display = eglGetDisplay(std::ptr::null_mut());
        if display.is_null() || eglInitialize(display, std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
            egl_failed("eglInitialize");
        }
        if eglBindAPI(EGL_OPENGL_API) == 0 {
            egl_failed("eglBindAPI(OpenGL)");
        }
        let attribs = [
            EGL_RENDERABLE_TYPE,
            EGL_OPENGL_BIT,
            EGL_RED_SIZE,
            8,
            EGL_GREEN_SIZE,
            8,
            EGL_BLUE_SIZE,
            8,
            EGL_ALPHA_SIZE,
            8,
            EGL_DEPTH_SIZE,
            24,
            EGL_STENCIL_SIZE,
            8,
            EGL_NONE,
        ];
        let mut config = std::ptr::null_mut();
        let mut count = 0;
        if eglChooseConfig(display, attribs.as_ptr(), &mut config, 1, &mut count) == 0 || count == 0 {
            egl_failed("eglChooseConfig");
        }
        let surface = eglCreateWindowSurface(display, config, nwindowGetDefault(), std::ptr::null());
        if surface.is_null() {
            egl_failed("eglCreateWindowSurface");
        }
        // No version asked: Mesa gives its newest compatibility-profile
        // context, which keeps GL 1.x's fixed function.
        let none = [EGL_NONE];
        let context = eglCreateContext(display, config, std::ptr::null_mut(), none.as_ptr());
        if context.is_null() {
            egl_failed("eglCreateContext");
        }
        if eglMakeCurrent(display, surface, surface, context) == 0 {
            egl_failed("eglMakeCurrent");
        }
        DISPLAY.store(display, Relaxed);
        SURFACE.store(surface, Relaxed);
        CONTEXT.store(context, Relaxed);
        let missing = crate::gl_procs::load(|name| eglGetProcAddress(name.as_ptr()));
        if !missing.is_empty() {
            println!("switch-step: GL entry points missing: {}", missing.join(" "));
        }
        let text = |name: u32| {
            let s = glGetString(name);
            if s.is_null() { String::new() } else { std::ffi::CStr::from_ptr(s.cast()).to_string_lossy().into_owned() }
        };
        // GL_VENDOR, GL_RENDERER, GL_VERSION, GL_SHADING_LANGUAGE_VERSION.
        println!(
            "switch-step: GL {} / {} / {} / GLSL {}",
            text(0x1F00),
            text(0x1F01),
            text(0x1F02),
            text(0x8B8C)
        );
        eglSwapInterval(display, 1);
    }
}

fn egl_failed(what: &str) -> ! {
    // SAFETY: a plain EGL call.
    let e = unsafe { eglGetError() };
    eprintln!("switch-step: {what} failed (EGL error {e:#x})");
    std::process::exit(1);
}

/// The splash ([`SPLASH`]) over the whole screen, shown until the game's
/// first frame replaces it: the boot (the disc's index, the port data at
/// the first start, the shaders) takes seconds. Nothing when the file is
/// missing or the wrong size. Kept ([`splash_rgb`]) for the cross saves'
/// screens drawn over it, until [`splash_done`].
pub fn splash() {
    let Ok(rgb) = std::fs::read(SPLASH) else { return };
    if rgb.len() != (SCREEN_W * SCREEN_H * 3) as usize {
        return;
    }
    show(&rgb);
    *SPLASH_RGB.lock().unwrap_or_else(|e| e.into_inner()) = Some(rgb);
}

/// The splash's pixels while the boot shows it.
static SPLASH_RGB: std::sync::Mutex<Option<Vec<u8>>> = std::sync::Mutex::new(None);
/// The texture [`show`] draws (0: none yet).
static PICTURE: AtomicU32 = AtomicU32::new(0);

/// The splash's pixels (raw RGB at the screen's size), if there is one.
pub fn splash_rgb() -> Option<Vec<u8>> {
    SPLASH_RGB.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The splash and [`show`]'s texture let go of: the game draws from here on.
pub fn splash_done() {
    SPLASH_RGB.lock().unwrap_or_else(|e| e.into_inner()).take();
    let tex = PICTURE.swap(0, Relaxed);
    if tex != 0 {
        // SAFETY: a GL call on the drawing thread; nothing draws with it now.
        unsafe { glDeleteTextures(1, &tex) };
    }
}

/// `rgb` (raw RGB at the screen's size) over the whole screen, then the
/// swap; [`show_again`] draws it again.
pub fn show(rgb: &[u8]) {
    debug_assert_eq!(rgb.len(), (SCREEN_W * SCREEN_H * 3) as usize);
    const GL_TEXTURE_2D: u32 = 0x0DE1;
    const GL_RGB: u32 = 0x1907;
    const GL_UNSIGNED_BYTE: u32 = 0x1401;
    const GL_LINEAR: i32 = 0x2601;
    const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
    const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
    // SAFETY: GL calls on the drawing thread; glTexImage2D copies the
    // texels.
    unsafe {
        let mut tex = PICTURE.load(Relaxed);
        if tex == 0 {
            glGenTextures(1, &mut tex);
            PICTURE.store(tex, Relaxed);
        }
        glBindTexture(GL_TEXTURE_2D, tex);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexImage2D(
            GL_TEXTURE_2D,
            0,
            GL_RGB as i32,
            SCREEN_W,
            SCREEN_H,
            0,
            GL_RGB,
            GL_UNSIGNED_BYTE,
            rgb.as_ptr().cast(),
        );
        glBindTexture(GL_TEXTURE_2D, 0);
    }
    show_again();
}

/// The last picture [`show`] was given, drawn again, then the swap (a
/// frame of a screen that waits on the player or the network).
pub fn show_again() {
    const GL_TEXTURE_2D: u32 = 0x0DE1;
    const GL_FLOAT: u32 = 0x1406;
    const GL_TEXTURE_ENV: u32 = 0x2300;
    const GL_TEXTURE_ENV_MODE: u32 = 0x2200;
    const GL_REPLACE: i32 = 0x1E01;
    const GL_VERTEX_ARRAY: u32 = 0x8074;
    const GL_TEXTURE_COORD_ARRAY: u32 = 0x8078;
    const GL_TRIANGLE_STRIP: u32 = 0x0005;
    const GL_PROJECTION: u32 = 0x1701;
    const GL_MODELVIEW: u32 = 0x1700;
    const GL_DEPTH_TEST: u32 = 0x0B71;
    const GL_SCISSOR_TEST: u32 = 0x0C11;
    const GL_BLEND: u32 = 0x0BE2;
    const GL_ALPHA_TEST: u32 = 0x0BC0;
    let tex = PICTURE.load(Relaxed);
    // Clip-space corners; the texture's first row is the picture's top.
    let pos: [f32; 8] = [-1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, -1.0];
    let uv: [f32; 8] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    // SAFETY: GL calls on the drawing thread; the pointers outlive the
    // draw.
    unsafe {
        glViewport(0, 0, SCREEN_W, SCREEN_H);
        glMatrixMode(GL_PROJECTION);
        glLoadIdentity();
        glMatrixMode(GL_MODELVIEW);
        glLoadIdentity();
        for cap in [GL_DEPTH_TEST, GL_SCISSOR_TEST, GL_BLEND, GL_ALPHA_TEST] {
            glDisable(cap);
        }
        glClearColor(0.05, 0.05, 0.08, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
        if tex != 0 {
            glBindTexture(GL_TEXTURE_2D, tex);
            glEnable(GL_TEXTURE_2D);
            glTexEnvi(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_REPLACE);
            glEnableClientState(GL_VERTEX_ARRAY);
            glEnableClientState(GL_TEXTURE_COORD_ARRAY);
            glVertexPointer(2, GL_FLOAT, 0, pos.as_ptr().cast());
            glTexCoordPointer(2, GL_FLOAT, 0, uv.as_ptr().cast());
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
            glDisableClientState(GL_VERTEX_ARRAY);
            glDisableClientState(GL_TEXTURE_COORD_ARRAY);
            glDisable(GL_TEXTURE_2D);
            glBindTexture(GL_TEXTURE_2D, 0);
        }
        eglSwapBuffers(DISPLAY.load(Relaxed), SURFACE.load(Relaxed));
    }
}

// libnx's HidNpadButton bits.
const NPAD_A: u64 = 1 << 0;
const NPAD_B: u64 = 1 << 1;
const NPAD_X: u64 = 1 << 2;
const NPAD_Y: u64 = 1 << 3;
const NPAD_STICK_L: u64 = 1 << 4;
const NPAD_STICK_R: u64 = 1 << 5;
const NPAD_L: u64 = 1 << 6;
const NPAD_R: u64 = 1 << 7;
const NPAD_ZL: u64 = 1 << 8;
const NPAD_ZR: u64 = 1 << 9;
const NPAD_PLUS: u64 = 1 << 10;
const NPAD_MINUS: u64 = 1 << 11;
const NPAD_LEFT: u64 = 1 << 12;
const NPAD_UP: u64 = 1 << 13;
const NPAD_RIGHT: u64 = 1 << 14;
const NPAD_DOWN: u64 = 1 << 15;

/// Each Switch button and the PS2 button it is, by position: the face
/// buttons as the PS2's (B, the bottom one, is Cross), L / R as L1 / R1,
/// ZL / ZR as L2 / R2, the stick clicks as L3 / R3, + START, - SELECT.
const MAP: [(u64, piney_input::Buttons); 16] = {
    use piney_input::Buttons as P;
    [
        (NPAD_B, P::CROSS),
        (NPAD_A, P::CIRCLE),
        (NPAD_Y, P::SQUARE),
        (NPAD_X, P::TRIANGLE),
        (NPAD_L, P::L1),
        (NPAD_R, P::R1),
        (NPAD_ZL, P::L2),
        (NPAD_ZR, P::R2),
        (NPAD_STICK_L, P::L3),
        (NPAD_STICK_R, P::R3),
        (NPAD_PLUS, P::START),
        (NPAD_MINUS, P::SELECT),
        (NPAD_UP, P::UP),
        (NPAD_DOWN, P::DOWN),
        (NPAD_LEFT, P::LEFT),
        (NPAD_RIGHT, P::RIGHT),
    ]
};

/// A libnx stick axis (-32767..32767, up positive) as the PS2's byte
/// (0..255, 128 the middle, up 0).
fn axis(v: i32, flip: bool) -> u8 {
    let v = if flip { -v } else { v };
    ((v.clamp(-32768, 32767) + 32768) >> 8) as u8
}

/// A libnx stick (x, y) moved from its round range out to a square one:
/// the Switch's stick at full tilt lies on a circle, a diagonal reaching
/// only ~71% on each axis, where the PS2's reaches nearly the corner. The
/// game reads each axis, so a full diagonal walked instead of running. The
/// direction is kept; the length along it becomes the larger axis's.
fn squared(x: i32, y: i32) -> (i32, i32) {
    let m = x.abs().max(y.abs());
    if m == 0 {
        return (0, 0);
    }
    let (fx, fy) = (x as f32, y as f32);
    let k = (fx * fx + fy * fy).sqrt() / m as f32;
    ((fx * k).round().clamp(-32767.0, 32767.0) as i32, (fy * k).round().clamp(-32767.0, 32767.0) as i32)
}

/// The sticks' positions in the log when one leaves or comes back to the
/// middle, or turns to another eighth: to check them by hand.
fn sticks_changed(lx: u8, ly: u8, rx: u8, ry: u8) {
    let zone = |x: u8, y: u8| {
        let (dx, dy) = (i32::from(x) - 128, i32::from(y) - 128);
        if dx * dx + dy * dy < 48 * 48 { 8 } else { (((dy as f32).atan2(dx as f32) / std::f32::consts::FRAC_PI_4).round() as i32).rem_euclid(8) as u32 }
    };
    static LAST: AtomicU32 = AtomicU32::new(8 << 4 | 8);
    let now = zone(lx, ly) << 4 | zone(rx, ry);
    if LAST.swap(now, Relaxed) != now {
        println!("switch-step: sticks: left ({lx}, {ly}) right ({rx}, {ry})");
    }
}

/// The pad as the PS2's. Also where the system's requests are taken: when
/// it asks the app to close (HOME, then close), the app ends here.
pub fn poll() -> piney_input::Raw {
    // SAFETY: a plain libnx call.
    if !unsafe { appletMainLoop() } {
        quit();
    }
    let mut npad = 0u64;
    let mut sticks = [0i32; 4];
    // SAFETY: both are written by the call.
    unsafe { glue_pad_read(&mut npad, sticks.as_mut_ptr()) };
    let mut buttons = 0u32;
    for (n, p) in MAP {
        if npad & n != 0 {
            buttons |= p.0;
        }
    }
    let (l, r) = (squared(sticks[0], sticks[1]), squared(sticks[2], sticks[3]));
    let (lx, ly, rx, ry) = (axis(l.0, false), axis(l.1, true), axis(r.0, false), axis(r.1, true));
    sticks_changed(lx, ly, rx, ry);
    piney_input::Raw { buttons: piney_input::Buttons(buttons), analog: true, lx, ly, rx, ry, pressure: None }
}

/// Back to the homebrew menu: the GL context let go first (libnx closes
/// its services on exit).
pub fn quit() -> ! {
    use std::io::Write;
    println!("switch-step: quit");
    let _ = std::io::stdout().flush();
    let display = DISPLAY.load(Relaxed);
    if !display.is_null() {
        // SAFETY: the objects `init` made, on the thread that made them
        // current (quit is called from the drawing thread).
        unsafe {
            eglMakeCurrent(display, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            eglDestroyContext(display, CONTEXT.load(Relaxed));
            eglDestroySurface(display, SURFACE.load(Relaxed));
            eglTerminate(display);
        }
    }
    std::process::exit(0)
}

/// Where the game's 4:3 picture goes: the screen's full height, centred.
pub fn view() -> crate::gl_draw::Viewport {
    let w = (SCREEN_H as f32 * 4.0 / 3.0).round() as i32;
    crate::gl_draw::Viewport { x: (SCREEN_W - w) / 2, y: 0, w, h: SCREEN_H, wide: None }
}

/// [`view`] over the whole screen ([`crate::gl_draw::Viewport::wide`]).
pub fn wide_view() -> crate::gl_draw::Viewport {
    crate::gl_draw::Viewport { wide: Some((SCREEN_W, SCREEN_H)), ..view() }
}

/// The swap interval last given.
static INTERVAL: AtomicU32 = AtomicU32::new(1);

/// The frame shown for `rate` vertical blanks at least
/// (`ccSystem::frameRate`: 1, a game frame every blank; 2, every other).
pub fn swap(rate: u32) {
    let rate = rate.max(1);
    let display = DISPLAY.load(Relaxed);
    // SAFETY: EGL calls on the drawing thread, which holds the context.
    unsafe {
        if INTERVAL.swap(rate, Relaxed) != rate {
            eglSwapInterval(display, rate as i32);
        }
        eglSwapBuffers(display, SURFACE.load(Relaxed));
    }
}

/// Waits for the GPU's work so far.
pub fn finish() {
    // SAFETY: a GL call on the drawing thread, which holds the context.
    unsafe { glFinish() }
}

/// The game could not start: a red screen (the reason is in the log) until
/// L + R + - + +, or the system closes the app.
pub fn failed() -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    loop {
        // SAFETY: as in `swap`.
        unsafe {
            glClearColor(0.5, 0.0, 0.0, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
        }
        swap(1);
        let raw = poll();
        if raw.buttons.bits() & crate::QUIT.bits() == crate::QUIT.bits() {
            quit();
        }
    }
}
