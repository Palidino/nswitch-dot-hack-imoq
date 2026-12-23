//! The Vita's drawing in a window on the Mac, played live: the same
//! `Session` vita-step runs, each frame batched as the Vita batches it
//! (`soft::batch::batch_with`, models on the GPU) and drawn by vita-step's
//! own `gl_draw` / `gl_models` / `gl_shadows` / `movie` - the files the Vita
//! builds - with the Vita's widescreen rules, into a 960 x 544 framebuffer
//! (the Vita's screen) shown scaled in the window. The Mac's OpenGL 2.1
//! (legacy profile: fixed function and GLSL 1.20, as Mesa gives the probes),
//! drawn by the Mac's GPU, so it runs at the game's speed. Not the Vita's
//! speed, and not vitaGL's own faults: those still want the console.
//!
//! Keys (piney-controls' defaults, as the desktop game): arrows the D-pad,
//! Enter cross, X circle, A square, S triangle, Q / W L1 / R1, 1 / 2 L2 /
//! R2, C / V L3 / R3, Tab START, Backspace SELECT, I J K L the right stick;
//! gamepads as the desktop reads them. And the window's own: Z widescreen
//! on / off (4:3 everywhere, as the `narrow` flag file), P a screenshot
//! (PNG of the 960 x 544 screen, in the card's folder), M the frame's
//! models listed and each drawn alone (`EACH=N,M` at those frames),
//! Escape quits.
//!
//! LIBRARY_PATH=/opt/homebrew/lib cargo run -p vita-step --example vita_view --release -- DISC.iso
//!
//! Where it starts, as vita-step's flag files: `START=town` (Mac Anu,
//! Kite under your control), `START=opening` (the opening cutscene in
//! Mac Anu), `START=field` (story area 14's field), `START=story:N`
//! (story event N's start, no card); otherwise power on, after the
//! logos, with the memory card folder `CARD` (default
//! `work/vita-view/card` beside the disc's port data home, see below).
//! `PINEY_HOME` as for the probes (default `/tmp/dothack-piney`, where
//! the probes keep the port data). `INFECTION=path`: Infection's disc,
//! which a later volume's port data is made with (default `infection.iso`
//! beside the disc given). `MUTE=1`: no sound. `SHOTS=N,M`:
//! screenshots at those frames too; `PRESS=N:button,...` presses a button
//! (start, cross, up, ...) at frame N.
#![allow(unsafe_code)]

#[path = "../src/gl_draw.rs"]
#[allow(dead_code)]
mod gl_draw;
#[path = "../src/movie.rs"]
#[allow(dead_code)]
mod movie;

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("vita_view is for the Mac (its OpenGL 2.1 legacy context); the probes draw elsewhere through OSMesa");
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};

    use piney_data::archive::Archive;
    use piney_data::iso::Iso;
    use piney_desktop::soft::{self, Assets};
    use piney_game::{Mode, Session};
    use piney_input::Pad;
    use winit::application::ApplicationHandler;
    use winit::dpi::LogicalSize;
    use winit::event::{ElementState, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
    use winit::keyboard::{KeyCode, PhysicalKey};
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::{Window, WindowAttributes};

    use crate::{gl_draw, movie};

    /// The Vita's screen.
    const W: i32 = 960;
    const H: i32 = 544;

    #[link(name = "OpenGL", kind = "framework")]
    unsafe extern "C" {
        fn glGenFramebuffers(n: i32, ids: *mut u32);
        fn glBindFramebuffer(target: u32, id: u32);
        fn glFramebufferTexture2D(target: u32, attachment: u32, textarget: u32, texture: u32, level: i32);
        fn glGenRenderbuffers(n: i32, ids: *mut u32);
        fn glBindRenderbuffer(target: u32, id: u32);
        fn glRenderbufferStorage(target: u32, format: u32, w: i32, h: i32);
        fn glFramebufferRenderbuffer(target: u32, attachment: u32, rbtarget: u32, rb: u32);
        fn glCheckFramebufferStatus(target: u32) -> u32;
        fn glGenTextures(n: i32, ids: *mut u32);
        fn glBindTexture(target: u32, id: u32);
        fn glTexImage2D(t: u32, l: i32, f: i32, w: i32, h: i32, b: i32, fmt: u32, ty: u32, px: *const std::ffi::c_void);
        fn glTexParameteri(t: u32, p: u32, v: i32);
        fn glViewport(x: i32, y: i32, w: i32, h: i32);
        fn glDisable(cap: u32);
        fn glClearColor(r: f32, g: f32, b: f32, a: f32);
        fn glClear(mask: u32);
        fn glGetString(name: u32) -> *const u8;
        fn glColorMask(r: u8, g: u8, b: u8, a: u8);
        fn glReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, px: *mut std::ffi::c_void);
        fn glGetError() -> u32;
        fn glUseProgram(p: u32);
        fn glEnable(cap: u32);
        fn glMatrixMode(mode: u32);
        fn glLoadIdentity();
        fn glActiveTexture(unit: u32);
        fn glTexEnvi(target: u32, name: u32, v: i32);
        fn glBegin(mode: u32);
        fn glEnd();
        fn glTexCoord2f(u: f32, v: f32);
        fn glVertex2f(x: f32, y: f32);
    }

    const GL_FRAMEBUFFER: u32 = 0x8D40;
    const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
    const GL_RENDERBUFFER: u32 = 0x8D41;
    const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
    const GL_DEPTH_ATTACHMENT: u32 = 0x8D00;
    const GL_STENCIL_ATTACHMENT: u32 = 0x8D20;
    const GL_DEPTH24_STENCIL8: u32 = 0x88F0;
    const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
    const GL_TEXTURE_2D: u32 = 0x0DE1;
    const GL_RGBA: u32 = 0x1908;
    const GL_UNSIGNED_BYTE: u32 = 0x1401;
    const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
    const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
    const GL_LINEAR: u32 = 0x2601;
    const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
    const GL_SCISSOR_TEST: u32 = 0x0C11;
    const GL_RENDERER: u32 = 0x1F01;
    const GL_DEPTH_TEST: u32 = 0x0B71;
    const GL_STENCIL_TEST: u32 = 0x0B90;
    const GL_BLEND: u32 = 0x0BE2;
    const GL_ALPHA_TEST: u32 = 0x0BC0;
    const GL_CULL_FACE: u32 = 0x0B44;
    const GL_PROJECTION: u32 = 0x1701;
    const GL_MODELVIEW: u32 = 0x1700;
    const GL_TEXTURE0: u32 = 0x84C0;
    const GL_TEXTURE_ENV: u32 = 0x2300;
    const GL_TEXTURE_ENV_MODE: u32 = 0x2200;
    const GL_REPLACE: i32 = 0x1E01;
    const GL_QUADS: u32 = 0x0007;
    const GL_VERSION: u32 = 0x1F02;

    /// The game and everything that draws it.
    struct Game {
        disc: PathBuf,
        card: PathBuf,
        session: Session,
        assets: Assets,
        gl: gl_draw::Renderer,
        movie_gl: movie::MovieGl,
        gpu_models: bool,
        pad: Pad,
        keyboard: piney_controls::Keyboard,
        pads: piney_controls::Pads,
        tuning: piney_controls::Tuning,
        audio: Option<piney_audio::Audio>,
        /// The Vita's screen: a framebuffer with depth and stencil.
        screen: u32,
        /// Its colour texture, drawn into the window.
        screen_texture: u32,
        wide: bool,
        hud: f32,
        shot_wanted: bool,
        /// M: the frame's models listed and each drawn alone.
        each_wanted: bool,
        /// `LIST=from-to`: the models drawn, printed when they change.
        listed: String,
        next: Instant,
        frame_no: u64,
        /// Frames and time since the title line last changed.
        window_frames: u32,
        window_start: Instant,
    }

    struct App {
        disc: PathBuf,
        /// Made before the event loop: reading the HID devices runs the
        /// run loop, which winit refuses inside its own events.
        pads: Option<piney_controls::Pads>,
        window: Option<Window>,
        context: Option<Gl>,
        game: Option<Game>,
    }

    pub fn main() {
        let disc = PathBuf::from(std::env::args().nth(1).expect("usage: vita_view DISC.iso"));
        if std::env::var_os("PINEY_HOME").is_none() {
            // SAFETY: before any other thread starts.
            unsafe { std::env::set_var("PINEY_HOME", "/tmp/dothack-piney") };
        }
        // A later volume's port data is made with Infection's disc beside
        // it (piney-build's `infection_beside`): `INFECTION=path`, or
        // `infection.iso` in the same folder.
        let infection = std::env::var_os("INFECTION")
            .map(PathBuf::from)
            .unwrap_or_else(|| disc.with_file_name("infection.iso"));
        if infection.is_file() {
            piney_build::use_disc(piney_data::volume::Volume::Inf, &infection);
        }
        // And every other game's disc beside it (Outbreak's and Quarantine's
        // searches use Mutation's too), unless NO_OTHERS=1.
        if std::env::var_os("NO_OTHERS").is_none() {
            let dir = disc.parent().map(Path::to_path_buf).unwrap_or_default();
            for f in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()) {
                if f != disc
                    && f.extension().is_some_and(|x| x.eq_ignore_ascii_case("iso"))
                    && let Ok(v) = Iso::open(&f).and_then(|mut i| i.volume())
                    && v != piney_data::volume::Volume::Inf
                {
                    piney_build::use_disc(v, &f);
                }
            }
        }
        println!("vita_view: making the port data for {} if missing", disc.display());
        piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));
        // The tables read from the disc's port data, as vita-step reads them.
        let volume = Iso::open(&disc).and_then(|mut i| i.volume()).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
        println!("vita_view: {volume}");
        piney_data::store::use_disc(volume, disc.clone());
        // As vita-step sets them (its `skip_undrawn`): draw-only work the
        // Vita's GL path draws itself, or not at all.
        piney_desktop::SHADOWS_DRAWN.store(false, Relaxed);
        piney_desktop::GPU_SHADOWS.store(true, Relaxed);
        piney_desktop::soft::batch::DRAW_FRAME_READS.store(true, Relaxed);
        piney_desktop::FRAME_TEXTURES_DRAWN.store(false, Relaxed);
        piney_desktop::EXACT_DRAW_MATRICES.store(false, Relaxed);
        piney_mpeg::movie::PLANES.store(true, Relaxed);
        let event_loop = EventLoop::new().expect("event loop");
        event_loop.set_control_flow(ControlFlow::Poll);
        let pads = Some(piney_controls::Pads::new());
        let mut app = App { disc, pads, window: None, context: None, game: None };
        event_loop.run_app(&mut app).expect("event loop");
    }

    impl ApplicationHandler for App {
        fn resumed(&mut self, el: &ActiveEventLoop) {
            if self.window.is_some() {
                return;
            }
            let title = format!("Vita view - {}", self.disc.file_name().and_then(|n| n.to_str()).unwrap_or("disc"));
            let attrs = WindowAttributes::default().with_title(title).with_inner_size(LogicalSize::new(W, H));
            let window = el.create_window(attrs).expect("window");
            let context = Gl::new(&window);
            // SAFETY: GL strings of the current context.
            unsafe {
                let s = |p: *const u8| std::ffi::CStr::from_ptr(p.cast()).to_string_lossy().into_owned();
                println!("vita_view: OpenGL {} on {}", s(glGetString(GL_VERSION)), s(glGetString(GL_RENDERER)));
            }
            self.game = Some(Game::start(&self.disc, self.pads.take().unwrap_or_default()));
            self.window = Some(window);
            self.context = Some(context);
        }

        fn window_event(&mut self, el: &ActiveEventLoop, _id: winit::window::WindowId, event: WindowEvent) {
            match event {
                WindowEvent::CloseRequested => el.exit(),
                WindowEvent::Resized(_) => {
                    if let Some(c) = &self.context {
                        c.update();
                    }
                }
                WindowEvent::Focused(false) => {
                    if let Some(g) = &mut self.game {
                        g.keyboard.release_all();
                    }
                }
                WindowEvent::KeyboardInput { event, .. } => {
                    let Some(g) = &mut self.game else { return };
                    let pressed = event.state == ElementState::Pressed;
                    match event.physical_key {
                        PhysicalKey::Code(KeyCode::Escape) if pressed => el.exit(),
                        PhysicalKey::Code(KeyCode::KeyZ) if pressed && !event.repeat => {
                            g.wide = !g.wide;
                            println!("vita_view: widescreen {}", if g.wide { "on" } else { "off (4:3)" });
                        }
                        PhysicalKey::Code(KeyCode::KeyP) if pressed && !event.repeat => g.shot_wanted = true,
                        PhysicalKey::Code(KeyCode::KeyM) if pressed && !event.repeat => g.each_wanted = true,
                        _ => g.keyboard.key(event.physical_key, piney_controls::keyboard::keycap(&event), pressed),
                    }
                }
                _ => {}
            }
        }

        fn about_to_wait(&mut self, _el: &ActiveEventLoop) {
            let (Some(window), Some(context), Some(game)) = (&self.window, &self.context, &mut self.game)
            else {
                return;
            };
            let now = Instant::now();
            if now < game.next {
                std::thread::sleep((game.next - now).min(Duration::from_millis(2)));
                return;
            }
            // The view's drawable is only right once the window is on the
            // screen: the context told again over the first frames.
            if game.frame_no < 10 {
                context.update();
            }
            let rate = game.frame();
            game.present(window.inner_size().width as i32, window.inner_size().height as i32);
            context.swap();
            // The game's clock: `rate` of the PS2's 59.94 Hz blanks a frame.
            let period = Duration::from_secs_f64(f64::from(rate.max(1)) / 59.94);
            game.next += period;
            if game.next + period * 4 < Instant::now() {
                // Fell behind (a load): start the clock again.
                game.next = Instant::now();
            }
        }
    }

    impl Game {
        fn start(disc: &Path, pads: piney_controls::Pads) -> Game {
            let mut iso = Iso::open(disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
            let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
            let archive = Arc::new(Archive::open_image(disc, at, len).expect("archive"));
            let card = std::env::var_os("CARD").map(PathBuf::from).unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../work/vita-view").join(
                    disc.file_stem().and_then(|s| s.to_str()).unwrap_or("disc"),
                )
            });
            let card = card.join("card");
            std::fs::create_dir_all(&card).expect("card folder");
            println!("vita_view: memory card folder {}", card.display());
            let d = disc.to_path_buf();
            let start = std::env::var("START").unwrap_or_default();
            let c = Some(card.clone());
            let session = match start.as_str() {
                "town" => Session::new_game_in_town(d, archive.clone(), c),
                "opening" => Session::new_game_opening(d, archive.clone(), c),
                "field" => Session::new_game_in_field(d, archive.clone(), c, 14),
                s if s.starts_with("story:") => {
                    Session::at_story_event(d, archive.clone(), None, s[6..].parse().expect("START=story:N"))
                }
                "" => Session::after_logos(d, archive.clone(), true, c, true, 0, None),
                other => panic!("START={other}: town, opening, field or story:N"),
            }
            .unwrap_or_else(|e| panic!("start: {e}"));
            // As vita-step's port_rules: Fortune Wire at hand on.
            let mut session = session;
            let mut rules = piney_rules::Config::default();
            rules.apply_line(&piney_rules::Config::line(piney_rules::bundled::fortune_wire::ID, true)).unwrap();
            piney_game::Mode::set_rules(&mut session, &rules);
            let audio = if std::env::var_os("MUTE").is_some() {
                None
            } else {
                match piney_audio::Audio::open(disc) {
                    Ok(a) => {
                        // As vita-step: BGM tracks and movie sound read as they play.
                        a.set_streamed(true);
                        if a.is_silent() {
                            println!("vita_view: no sound: {}", a.silent_reason.as_deref().unwrap_or("no output device"));
                        }
                        Some(a)
                    }
                    Err(e) => {
                        println!("vita_view: no sound: {e}");
                        None
                    }
                }
            };
            let mut gl = gl_draw::Renderer::default();
            let gpu_models = gl.models_ready();
            println!("vita_view: models on the GPU: {gpu_models}");
            let (screen, screen_texture) = screen_framebuffer();
            gl_draw::SCREEN_FRAMEBUFFER.store(screen, Relaxed);
            let wide = std::env::var_os("NARROW").is_none();
            let hud = 256.0 * (wide_view().wide_scale().recip() - 1.0);
            println!(
                "vita_view: keys - arrows D-pad, Enter cross, X circle, A square, S triangle, Q/W L1/R1, 1/2 L2/R2, \
                 Tab START, Backspace SELECT, IJKL right stick; Z widescreen on/off, P screenshot, M each model alone, Esc quit"
            );
            Game {
                disc: disc.to_path_buf(),
                card,
                session,
                assets: Assets::new(archive),
                gl,
                movie_gl: movie::MovieGl::default(),
                gpu_models,
                pad: Pad::default(),
                keyboard: piney_controls::Keyboard::new(piney_controls::Bindings::default()),
                pads,
                tuning: piney_controls::Tuning::default(),
                audio,
                screen,
                screen_texture,
                wide,
                hud,
                shot_wanted: false,
                each_wanted: false,
                listed: String::new(),
                next: Instant::now(),
                frame_no: 0,
                window_frames: 0,
                window_start: Instant::now(),
            }
        }

        /// A game frame stepped and drawn into the Vita's screen; its rate.
        fn frame(&mut self) -> u32 {
            let mut raw = piney_controls::read(&self.keyboard, Some(&mut self.pads), None, &self.tuning, None);
            // PRESS=N:button,...: that button held for frames N to N + 5
            // (piney-controls' names: start, cross, up, ...).
            if let Ok(p) = std::env::var("PRESS") {
                for (at, name) in p.split(',').filter_map(|x| x.split_once(':')) {
                    let Ok(at) = at.trim().parse::<u64>() else { continue };
                    if (at..at + 6).contains(&self.frame_no) {
                        raw.buttons = raw.buttons | piney_controls::button(name.trim()).unwrap_or_default();
                    }
                }
            }
            self.pad.read(&raw);
            let hud = if self.wide && self.session.in_area() { self.hud } else { 0.0 };
            piney_desktop::HUD_WIDE.store(f32::to_bits(hud), Relaxed);
            let frame = self.session.step(&self.pad);
            let events = self.session.take_events();
            if let Some(a) = &self.audio {
                piney_game::handle(events, Some(a));
                a.frame();
            }
            self.assets.set_overlay(self.session.archive());
            let (in_scene, menus) = (self.session.in_scene(), self.session.in_menus());
            // SAFETY: GL on the current context.
            unsafe { glBindFramebuffer(GL_FRAMEBUFFER, self.screen) };
            if let Some(u) = movie::planes(&frame) {
                self.movie_gl.draw(u, view());
            } else {
                let batch = soft::batch::batch_with(&frame, &mut self.assets, self.gpu_models);
                self.gl.clip_frame = menus && !in_scene;
                let v = if self.wide && (in_scene || menus) { wide_view() } else { view() };
                self.gl.draw(&batch, v);
            }
            let at = std::env::var("SHOTS").ok();
            if at.is_some_and(|a| a.split(',').any(|n| n.trim().parse::<u64>().ok() == Some(self.frame_no + 1))) {
                self.shot_wanted = true;
            }
            if self.shot_wanted {
                self.shot_wanted = false;
                self.shot("");
            }
            if let Some((a, b)) = std::env::var("LIST").ok().and_then(|r| {
                let (a, b) = r.split_once('-')?;
                Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))
            }) && (a..=b).contains(&self.frame_no)
            {
                let mut now = String::new();
                for c in &frame.cmds {
                    match c {
                        piney_draw::Cmd::Model(m) => now += &format!(" {}:{}", m.file, m.model),
                        piney_draw::Cmd::Prim(p) => now += &format!(" prim{:?}", p.kind),
                        piney_draw::Cmd::Shadow(_) => now += " shadow",
                    }
                }
                if now != self.listed {
                    println!("vita_view: list {} |{now}", self.frame_no);
                    self.listed = now;
                }
            }
            let at = std::env::var("EACH").ok();
            if at.is_some_and(|a| a.split(',').any(|n| n.trim().parse::<u64>().ok() == Some(self.frame_no + 1))) {
                self.each_wanted = true;
            }
            if self.each_wanted && movie::planes(&frame).is_none() {
                self.each_wanted = false;
                self.each_model(&frame, in_scene, menus);
            }
            self.frame_no += 1;
            self.window_frames += 1;
            if self.frame_no % 300 == 0 {
                let secs = self.window_start.elapsed().as_secs_f64();
                println!("vita_view: frame {} {:.1} fps | {}", self.frame_no, f64::from(self.window_frames) / secs, self.session.title());
                self.window_frames = 0;
                self.window_start = Instant::now();
            }
            self.session.frame_rate()
        }

        /// The Vita's screen scaled into the window (`w` x `h` pixels),
        /// its shape kept.
        fn present(&self, w: i32, h: i32) {
            let scale = (f64::from(w) / f64::from(W)).min(f64::from(h) / f64::from(H));
            let (sw, sh) = ((f64::from(W) * scale).round() as i32, (f64::from(H) * scale).round() as i32);
            let (x, y) = ((w - sw) / 2, (h - sh) / 2);
            // SAFETY: GL on the current context.
            unsafe {
                glDisable(GL_SCISSOR_TEST);
                // gl_draw can leave colour writes off (a pass that only
                // counts in the stencil); the clear and the blit need them.
                glColorMask(1, 1, 1, 1);
                glBindFramebuffer(GL_FRAMEBUFFER, 0);
                glViewport(0, 0, w, h);
                glClearColor(0.0, 0.0, 0.0, 1.0);
                glClear(GL_COLOR_BUFFER_BIT);
                // The picture as a textured quad: Apple's GL showed nothing of
                // a glBlitFramebuffer into the window's buffer (read back, it
                // was there). Colour only; the window's alpha stays opaque.
                glViewport(x, y, sw, sh);
                glUseProgram(0);
                for cap in [GL_DEPTH_TEST, GL_STENCIL_TEST, GL_BLEND, GL_ALPHA_TEST, GL_CULL_FACE] {
                    glDisable(cap);
                }
                glMatrixMode(GL_PROJECTION);
                glLoadIdentity();
                glMatrixMode(GL_MODELVIEW);
                glLoadIdentity();
                glActiveTexture(GL_TEXTURE0);
                glEnable(GL_TEXTURE_2D);
                glBindTexture(GL_TEXTURE_2D, self.screen_texture);
                glTexEnvi(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_REPLACE);
                glColorMask(1, 1, 1, 0);
                glBegin(GL_QUADS);
                for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                    glTexCoord2f(u, v);
                    glVertex2f(u * 2.0 - 1.0, v * 2.0 - 1.0);
                }
                glEnd();
                glColorMask(1, 1, 1, 1);
                glBindTexture(GL_TEXTURE_2D, 0);
                glDisable(GL_TEXTURE_2D);
                // PRESENT_CHECK=1: what reached the window's buffer, now and then.
                if std::env::var_os("PRESENT_CHECK").is_some() && self.frame_no % 120 == 0 {
                    glBindFramebuffer(GL_READ_FRAMEBUFFER, 0);
                    let mut px = vec![0u8; (w * h * 4) as usize];
                    glReadPixels(0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, px.as_mut_ptr().cast());
                    let lit = px.chunks_exact(4).filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 30).count();
                    let opaque = px.chunks_exact(4).filter(|p| p[3] == 255).count();
                    println!("vita_view: window {w} x {h}: {lit} pixels lit, {opaque} opaque; GL error {:#x}", glGetError());
                }
                // The window's buffer left bound for the swap: Apple's GL shows
                // nothing when another is bound then. `frame` binds the screen's.
            }
        }

        /// The Vita's screen as a PNG in the card's folder.
        /// Each model of `frame` drawn alone, as this frame draws (wide
        /// fits and all), `shots/<disc>-<frame>-<file>-<model>.png`, and
        /// listed: for telling a scene's background from its foreground
        /// (`piney_desktop::WIDE_FITS`).
        fn each_model(&mut self, frame: &piney_draw::Frame, in_scene: bool, menus: bool) {
            let mut ids: Vec<(String, u32)> = frame
                .cmds
                .iter()
                .filter_map(|c| match c {
                    piney_draw::Cmd::Model(m) => Some((m.file.clone(), m.model)),
                    _ => None,
                })
                .collect();
            ids.sort();
            ids.dedup();
            println!("vita_view: frame {}: {} models: {}", self.frame_no, ids.len(),
                ids.iter().map(|(f, m)| format!("{f} {m}")).collect::<Vec<_>>().join(", "));
            // And the 2D prims, in order: kind, count, extent, colour, texture, blend.
            for (i, c) in frame.cmds.iter().enumerate() {
                if let piney_draw::Cmd::Prim(p) = c {
                    let (x0, x1) = p.verts.iter().fold((f32::MAX, f32::MIN), |a, v| (a.0.min(v.x), a.1.max(v.x)));
                    let (y0, y1) = p.verts.iter().fold((f32::MAX, f32::MIN), |a, v| (a.0.min(v.y), a.1.max(v.y)));
                    println!(
                        "vita_view:   {i:3} prim {:?} n{} x {x0:.0}-{x1:.0} y {y0:.0}-{y1:.0} rgba {:?} tex {:?} blend {:?}",
                        p.kind,
                        p.verts.len(),
                        p.verts.first().map(|v| v.rgba.0),
                        p.state.texture.as_ref().map(|t| format!("{:?}", t.tex).chars().take(60).collect::<String>()),
                        p.state.blend
                    );
                } else if let piney_draw::Cmd::Model(m) = c {
                    println!("vita_view:   {i:3} model {} {}", m.file, m.model);
                }
            }
            let v = if self.wide && (in_scene || menus) { wide_view() } else { view() };
            for (file, id) in ids {
                let mut f = frame.clone();
                f.cmds.retain(|c| matches!(c, piney_draw::Cmd::Model(m) if m.model == id && m.file == file));
                let b = soft::batch::batch_with(&f, &mut self.assets, self.gpu_models);
                self.gl.draw(&b, v);
                self.shot(&format!("-{file}-{id}"));
            }
            // The frame itself again, for the window.
            let b = soft::batch::batch_with(frame, &mut self.assets, self.gpu_models);
            self.gl.draw(&b, v);
        }

        fn shot(&self, tag: &str) {
            let rows = self.gl.read(gl_draw::Viewport { x: 0, y: 0, w: W, h: H, wide: None });
            let row = W as usize * 4;
            let mut img: Vec<u8> = rows.chunks_exact(row).rev().flatten().copied().collect();
            for px in img.chunks_exact_mut(4) {
                px[3] = 255;
            }
            let dir = self.card.parent().unwrap_or(&self.card).join("shots");
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!("{}-{:06}{tag}.png", self.disc.file_stem().and_then(|s| s.to_str()).unwrap_or("shot"), self.frame_no));
            match std::fs::write(&path, soft::png(W as u32, H as u32, &img)) {
                Ok(()) if tag.is_empty() => println!("vita_view: screenshot {}", path.display()),
                Ok(()) => {}
                Err(e) => println!("vita_view: screenshot {}: {e}", path.display()),
            }
        }
    }

    /// The window's OpenGL context: AppKit's `NSOpenGLContext` on its
    /// view, the legacy profile (OpenGL 2.1: fixed function, GLSL 1.20, as
    /// vitaGL takes and Mesa gives the probes), with depth and stencil.
    struct Gl(*mut AnyObject);

    impl Gl {
        fn new(window: &Window) -> Gl {
            let RawWindowHandle::AppKit(h) = window.window_handle().expect("window handle").as_raw() else {
                panic!("not an AppKit window");
            };
            let view = h.ns_view.as_ptr().cast::<AnyObject>();
            // NSOpenGLPixelFormatAttribute values (NSOpenGL.h).
            const DOUBLE_BUFFER: u32 = 5;
            const COLOR_SIZE: u32 = 8;
            const ALPHA_SIZE: u32 = 11;
            const DEPTH_SIZE: u32 = 12;
            const STENCIL_SIZE: u32 = 13;
            const ACCELERATED: u32 = 73;
            const PROFILE: u32 = 99;
            const PROFILE_LEGACY: u32 = 0x1000;
            let attrs: [u32; 13] = [
                DOUBLE_BUFFER,
                ACCELERATED,
                PROFILE,
                PROFILE_LEGACY,
                COLOR_SIZE,
                24,
                ALPHA_SIZE,
                8,
                DEPTH_SIZE,
                24,
                STENCIL_SIZE,
                8,
                0,
            ];
            let class = |name: &std::ffi::CStr| AnyClass::get(name).unwrap_or_else(|| panic!("{name:?}"));
            // SAFETY: AppKit's documented messages, on the main thread, with
            // a zero-terminated attribute list; the view is the window's.
            unsafe {
                let format: *mut AnyObject = msg_send![class(c"NSOpenGLPixelFormat"), alloc];
                let format: *mut AnyObject = msg_send![format, initWithAttributes: attrs.as_ptr()];
                assert!(!format.is_null(), "no OpenGL 2.1 pixel format");
                let context: *mut AnyObject = msg_send![class(c"NSOpenGLContext"), alloc];
                let context: *mut AnyObject =
                    msg_send![context, initWithFormat: format, shareContext: std::ptr::null_mut::<AnyObject>()];
                assert!(!context.is_null(), "no OpenGL 2.1 context");
                // Pixels, not points, on a Retina screen.
                let _: () = msg_send![view, setWantsBestResolutionOpenGLSurface: Bool::YES];
                let _: () = msg_send![context, update];
                let _: () = msg_send![context, makeCurrentContext];
                let _: () = msg_send![context, setView: view];
                Gl(context)
            }
        }

        /// The back buffer shown.
        fn swap(&self) {
            // SAFETY: the context made in `new`.
            unsafe {
                let _: () = msg_send![self.0, flushBuffer];
            }
        }

        /// The view's size changed.
        fn update(&self) {
            // SAFETY: as in `swap`.
            unsafe {
                let _: () = msg_send![self.0, update];
            }
        }
    }

    /// vita-step's 4:3 view (`present::view`): the screen's height, centred.
    fn view() -> gl_draw::Viewport {
        let w = (H as f32 * 4.0 / 3.0).round() as i32;
        gl_draw::Viewport { x: (W - w) / 2, y: 0, w, h: H, wide: None }
    }

    /// vita-step's wide view (`present::wide_view`).
    fn wide_view() -> gl_draw::Viewport {
        gl_draw::Viewport { wide: Some((W, H)), ..view() }
    }

    /// A 960 x 544 framebuffer with depth and stencil, standing for the
    /// Vita's screen.
    fn screen_framebuffer() -> (u32, u32) {
        let (mut fbo, mut tex, mut rb) = (0, 0, 0);
        // SAFETY: GL on the current context.
        unsafe {
            glGenTextures(1, &mut tex);
            glBindTexture(GL_TEXTURE_2D, tex);
            glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA as i32, W, H, 0, GL_RGBA, GL_UNSIGNED_BYTE, std::ptr::null());
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as i32);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as i32);
            glBindTexture(GL_TEXTURE_2D, 0);
            glGenRenderbuffers(1, &mut rb);
            glBindRenderbuffer(GL_RENDERBUFFER, rb);
            glRenderbufferStorage(GL_RENDERBUFFER, GL_DEPTH24_STENCIL8, W, H);
            glGenFramebuffers(1, &mut fbo);
            glBindFramebuffer(GL_FRAMEBUFFER, fbo);
            glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
            glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, rb);
            glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_STENCIL_ATTACHMENT, GL_RENDERBUFFER, rb);
            let status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
            assert_eq!(status, GL_FRAMEBUFFER_COMPLETE, "the screen's framebuffer: {status:#x}");
        }
        (fbo, tex)
    }
}
