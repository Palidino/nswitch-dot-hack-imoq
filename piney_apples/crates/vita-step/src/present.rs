//! The Vita around the game: vitaGL started, the pad read as the PS2's, the
//! frame shown and the game's frame clock kept on the Vita's vblank. The
//! drawing itself is [`crate::gl_draw`]'s.
#![allow(unsafe_code)]

const SCREEN_W: i32 = 960;
const SCREEN_H: i32 = 544;

unsafe extern "C" {
    fn glFinish();
    fn vglInitExtended(pool: i32, w: i32, h: i32, ram: i32, msaa: i32) -> u8;
    fn vglSwapBuffers(wait: u8);
    fn glClear(mask: u32);
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn sceDisplayWaitVblankStart() -> i32;
    fn eglSwapInterval(display: *mut core::ffi::c_void, interval: i32) -> u32;
    fn sceCtrlPeekBufferPositive(port: i32, pad: *mut u8, count: i32) -> i32;
    fn sceCtrlSetSamplingMode(mode: i32) -> i32;
    fn sceTouchSetSamplingState(port: u32, state: u32) -> i32;
    fn sceTouchGetPanelInfo(port: u32, info: *mut TouchPanelInfo) -> i32;
    fn sceTouchPeek(port: u32, data: *mut TouchData, count: u32) -> i32;
    fn sceKernelExitProcess(code: i32) -> !;
    fn scePowerSetArmClockFrequency(mhz: i32) -> i32;
    fn scePowerSetBusClockFrequency(mhz: i32) -> i32;
    fn scePowerSetGpuClockFrequency(mhz: i32) -> i32;
    fn scePowerSetGpuXbarClockFrequency(mhz: i32) -> i32;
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
        data: *const core::ffi::c_void,
    );
    fn glEnableClientState(array: u32);
    fn glDisableClientState(array: u32);
    fn glVertexPointer(size: i32, ty: u32, stride: i32, ptr: *const core::ffi::c_void);
    fn glTexCoordPointer(size: i32, ty: u32, stride: i32, ptr: *const core::ffi::c_void);
    fn glDrawArrays(mode: u32, first: i32, count: i32);
}

const GL_COLOR_BUFFER_BIT: u32 = 0x4000;

/// vitaGL on the 960 x 544 screen (an 8 MB vertex pool, textures in up to
/// 128 MB of RAM past VRAM, no MSAA).
pub fn init() {
    // SAFETY: the first call into vitaGL, on the game's thread.
    unsafe {
        // The clocks homebrew runs at (an app starts at 333 MHz).
        scePowerSetArmClockFrequency(444);
        scePowerSetBusClockFrequency(222);
        scePowerSetGpuClockFrequency(222);
        scePowerSetGpuXbarClockFrequency(166);
        vglInitExtended(0x80_0000, SCREEN_W, SCREEN_H, 0x800_0000, 0);
    }
}

/// Where the splash is: `sce_sys/pic0.png` as raw RGB, packed by build.sh.
const SPLASH: &str = "app0:splash.rgb";

/// The splash ([`SPLASH`]) over the whole screen, shown until the game's
/// first frame replaces it: the boot (the disc's index, the shaders) takes
/// seconds. Nothing when the file is missing or the wrong size.
pub fn splash() {
    let Ok(rgb) = std::fs::read(SPLASH) else { return };
    if rgb.len() != (SCREEN_W * SCREEN_H * 3) as usize {
        return;
    }
    const GL_TEXTURE_2D: u32 = 0x0DE1;
    const GL_RGB: u32 = 0x1907;
    const GL_UNSIGNED_BYTE: u32 = 0x1401;
    const GL_LINEAR: i32 = 0x2601;
    const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
    const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
    // SAFETY: GL calls on the current context; glTexImage2D copies the
    // texels.
    unsafe {
        let mut tex = 0u32;
        glGenTextures(1, &mut tex);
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
        SPLASH_TEXTURE.store(tex, std::sync::atomic::Ordering::Relaxed);
    }
    draw_splash(false);
}

/// The splash's texture while the boot shows it (0: none); while the game
/// is paused under a dialog, the game's last picture ([`backdrop`]).
static SPLASH_TEXTURE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether [`SPLASH_TEXTURE`] is a copy of the screen (its first row the
/// bottom) rather than the splash.
static BACKDROP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The dialogs from here on drawn over `tex`, a copy of the game's screen
/// (`Renderer::screen_copy`), until [`backdrop_done`].
pub fn backdrop(tex: u32) {
    SPLASH_TEXTURE.store(tex, std::sync::atomic::Ordering::Relaxed);
    BACKDROP.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The game's picture let go of: the game draws again.
pub fn backdrop_done() {
    splash_done();
    BACKDROP.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// A frame of the splash under a system dialog (the cross saves'): vitaGL
/// draws the dialog over it.
pub fn dialog_frame() {
    draw_splash(true);
}

/// The splash again, with no dialog over it (the last dialog's picture
/// would stay up while the port data is made).
pub fn splash_again() {
    draw_splash(false);
}

/// The splash's texture let go of: the game draws from here on.
pub fn splash_done() {
    let tex = SPLASH_TEXTURE.swap(0, std::sync::atomic::Ordering::Relaxed);
    if tex != 0 {
        // SAFETY: a GL call on the current context; nothing draws with it now.
        unsafe { glDeleteTextures(1, &tex) };
    }
}

/// The splash over the whole screen, then the swap (`dialog`: with the
/// common dialog drawn over it).
fn draw_splash(dialog: bool) {
    let tex = SPLASH_TEXTURE.load(std::sync::atomic::Ordering::Relaxed);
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
    // Clip-space corners; the texture's first row is the picture's top.
    let pos: [f32; 8] = [-1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, -1.0];
    let uv: [f32; 8] = if BACKDROP.load(std::sync::atomic::Ordering::Relaxed) {
        [0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0]
    };
    // SAFETY: GL calls on the current context; the pointers outlive the
    // draw.
    unsafe {
        if tex == 0 {
            // No splash: a dark screen under the dialog (the whole of it,
            // after the game's draws too).
            glDisable(GL_SCISSOR_TEST);
            glClearColor(0.05, 0.05, 0.08, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            vglSwapBuffers(u8::from(dialog));
            return;
        }
        glBindTexture(GL_TEXTURE_2D, tex);
        glViewport(0, 0, SCREEN_W, SCREEN_H);
        glMatrixMode(GL_PROJECTION);
        glLoadIdentity();
        glMatrixMode(GL_MODELVIEW);
        glLoadIdentity();
        for cap in [GL_DEPTH_TEST, GL_SCISSOR_TEST, GL_BLEND, GL_ALPHA_TEST] {
            glDisable(cap);
        }
        glClearColor(1.0, 1.0, 1.0, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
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
        vglSwapBuffers(u8::from(dialog));
    }
}

/// Vita `SceCtrlData` buttons, then the sticks. The game's button bits are
/// the PS2 layout, so each Vita bit is mapped across.
/// `SceTouchPanelInfo`: the panel's active area, in its own units.
#[repr(C)]
struct TouchPanelInfo {
    min_x: i16,
    min_y: i16,
    max_x: i16,
    max_y: i16,
    _disp: [i16; 4],
    _force: [u8; 2],
    _reserved: [u8; 30],
}

/// `SceTouchReport`.
#[repr(C)]
#[derive(Clone, Copy)]
struct TouchReport {
    _id: u8,
    _force: u8,
    x: i16,
    y: i16,
    _reserved: [u8; 8],
    _info: u16,
}

/// `SceTouchData`.
#[repr(C)]
struct TouchData {
    _time: u64,
    _status: u32,
    count: u32,
    report: [TouchReport; 8],
}

const SCE_TOUCH_PORT_BACK: u32 = 1;

/// The back panel's centre, once its sampling has started.
static BACK_CENTRE: std::sync::OnceLock<(i16, i16)> = std::sync::OnceLock::new();

/// The PS2 buttons the Vita lacks, from the back panel's quarters (as
/// seen from the front, which is how the panel reports): top left L2, top
/// right R2, bottom left L3, bottom right R3. Each finger presses its
/// quarter's button.
fn back_touch() -> u32 {
    let &(cx, cy) = BACK_CENTRE.get_or_init(|| {
        let mut info = TouchPanelInfo { min_x: 0, min_y: 0, max_x: 0, max_y: 0, _disp: [0; 4], _force: [0; 2], _reserved: [0; 30] };
        // SAFETY: plain sceTouch calls; `info` is written by the call.
        let ok = unsafe {
            sceTouchSetSamplingState(SCE_TOUCH_PORT_BACK, 1);
            sceTouchGetPanelInfo(SCE_TOUCH_PORT_BACK, &mut info)
        };
        let centre = if ok >= 0 && info.max_x > info.min_x && info.max_y > info.min_y {
            ((info.min_x + info.max_x) / 2, (info.min_y + info.max_y) / 2)
        } else {
            // The back panel's usual active area: 0-1919 x 108-889.
            (960, 498)
        };
        println!(
            "vita-step: back touch: area ({}, {})-({}, {}), centre {centre:?}",
            info.min_x, info.min_y, info.max_x, info.max_y
        );
        centre
    });
    let mut data = TouchData {
        _time: 0,
        _status: 0,
        count: 0,
        report: [TouchReport { _id: 0, _force: 0, x: 0, y: 0, _reserved: [0; 8], _info: 0 }; 8],
    };
    // SAFETY: `data` is written by the call.
    if unsafe { sceTouchPeek(SCE_TOUCH_PORT_BACK, &mut data, 1) } < 1 {
        return 0;
    }
    let mut buttons = 0;
    for r in &data.report[..(data.count as usize).min(8)] {
        buttons |= match (r.y < cy, r.x < cx) {
            (true, true) => piney_input::Buttons::L2.0,
            (true, false) => piney_input::Buttons::R2.0,
            (false, true) => piney_input::Buttons::L3.0,
            (false, false) => piney_input::Buttons::R3.0,
        };
    }
    // Each change on the TTY, to check the quarters by hand.
    static HELD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if HELD.swap(buttons, std::sync::atomic::Ordering::Relaxed) != buttons {
        let names = [(piney_input::Buttons::L2.0, "L2"), (piney_input::Buttons::R2.0, "R2"), (piney_input::Buttons::L3.0, "L3"), (piney_input::Buttons::R3.0, "R3")];
        let held: Vec<&str> = names.iter().filter(|(b, _)| buttons & b != 0).map(|(_, n)| *n).collect();
        println!("vita-step: back touch: {}", if held.is_empty() { "none".to_string() } else { held.join(" ") });
    }
    buttons
}

/// `SCE_CTRL_MODE_ANALOG_WIDE`: the sticks read at all (the default mode is
/// digital: both centred), over their whole range.
const SCE_CTRL_MODE_ANALOG_WIDE: i32 = 2;

/// The sticks' positions on the TTY when one leaves or comes back to the
/// middle, or turns to another eighth: to check them by hand.
fn sticks_changed(lx: u8, ly: u8, rx: u8, ry: u8) {
    let zone = |x: u8, y: u8| {
        let (dx, dy) = (i32::from(x) - 128, i32::from(y) - 128);
        if dx * dx + dy * dy < 48 * 48 { 8 } else { (((dy as f32).atan2(dx as f32) / std::f32::consts::FRAC_PI_4).round() as i32).rem_euclid(8) as u32 }
    };
    static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(8 << 4 | 8);
    let now = zone(lx, ly) << 4 | zone(rx, ry);
    if LAST.swap(now, std::sync::atomic::Ordering::Relaxed) != now {
        println!("vita-step: sticks: left ({lx}, {ly}) right ({rx}, {ry})");
    }
}

pub fn poll() -> piney_input::Raw {
    static ANALOG: std::sync::Once = std::sync::Once::new();
    // SAFETY: a plain sceCtrl call.
    ANALOG.call_once(|| unsafe {
        let r = sceCtrlSetSamplingMode(SCE_CTRL_MODE_ANALOG_WIDE);
        println!("vita-step: pad sampling analog (wide): {r}");
    });
    let mut raw = [0u8; 64];
    raw[12] = 128;
    raw[13] = 128;
    raw[14] = 128;
    raw[15] = 128;
    unsafe {
        sceCtrlPeekBufferPositive(0, raw.as_mut_ptr(), 1);
    }
    let vita = u32::from_le_bytes(raw[8..12].try_into().unwrap());
    let mut buttons = 0u32;
    if vita & 0x0001 != 0 {
        buttons |= 0x0100;
    }
    if vita & 0x0008 != 0 {
        buttons |= 0x0800;
    }
    if vita & 0x0010 != 0 {
        buttons |= 0x1000;
    }
    if vita & 0x0020 != 0 {
        buttons |= 0x2000;
    }
    if vita & 0x0040 != 0 {
        buttons |= 0x4000;
    }
    if vita & 0x0080 != 0 {
        buttons |= 0x8000;
    }
    if vita & 0x0100 != 0 {
        buttons |= 0x0004;
    }
    if vita & 0x0200 != 0 {
        buttons |= 0x0008;
    }
    if vita & 0x1000 != 0 {
        buttons |= 0x0010;
    }
    if vita & 0x2000 != 0 {
        buttons |= 0x0020;
    }
    if vita & 0x4000 != 0 {
        buttons |= 0x0040;
    }
    if vita & 0x8000 != 0 {
        buttons |= 0x0080;
    }
    buttons |= back_touch();
    sticks_changed(raw[12], raw[13], raw[14], raw[15]);
    piney_input::Raw {
        buttons: piney_input::Buttons(buttons),
        analog: true,
        lx: raw[12],
        ly: raw[13],
        rx: raw[14],
        ry: raw[15],
        pressure: None,
    }
}

pub fn quit() -> ! {
    unsafe { sceKernelExitProcess(0) }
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

/// The swap interval vitaGL's display queue was last given.
static INTERVAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// The frame shown for `rate` vertical blanks at least
/// (`ccSystem::frameRate`: 1, a game frame every blank; 2, every other).
/// `vglSwapBuffers` queues the frame without waiting; vitaGL's display
/// queue holds each frame `eglSwapInterval` blanks. (Waiting `rate - 1`
/// blanks after each swap held 30 fps only while a frame's work took more
/// than a blank: with the step on its own core it ran 34-40.)
pub fn swap(rate: u32) {
    use std::sync::atomic::Ordering::Relaxed;
    let rate = rate.max(1);
    // SAFETY: vitaGL calls on the drawing thread (vitaGL ignores the
    // display).
    unsafe {
        if INTERVAL.swap(rate, Relaxed) != rate {
            eglSwapInterval(std::ptr::null_mut(), rate as i32);
        }
        vglSwapBuffers(0);
    }
}

/// Waits for the GPU's work so far.
pub fn finish() {
    // SAFETY: a vitaGL call on the drawing thread.
    unsafe { glFinish() }
}

/// L + R + SELECT + START, held: quit.
pub fn quit_held() -> bool {
    poll().buttons.bits() & 0x090c == 0x090c
}

/// The game can't go on: `msg` on the screen (the system's message
/// dialog) until OK, then the app closes. The TTY has it too.
pub fn failed(msg: &str) -> ! {
    eprintln!("vita-step: {}", msg.replace('\n', " "));
    #[cfg(target_os = "vita")]
    crate::dialog::fatal(msg);
    #[cfg(not(target_os = "vita"))]
    quit()
}
