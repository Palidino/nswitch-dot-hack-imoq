//! The game on a thread of its own, on the third core: it steps frame
//! N + 1 while the main thread (vitaGL's) batches and draws frame N, so a
//! frame costs the longer of the two rather than their sum. The frame
//! goes across shared ([`Session::step_shared`]); the main thread hands
//! over the pad as it reads it. One frame more between the pad and the
//! screen.
//!
//! The session is made on this thread and stays there (it holds `Rc`s);
//! so do the sound's events, handed to the mixer after each step.

use std::path::Path;
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use piney_data::archive::Archive;
use piney_draw::Frame;
use piney_game::{Event, Mode};
use piney_input::{Pad, Raw};

/// A frame stepped, and what the drawing side needs of the session with it.
pub struct Stepped {
    pub frame: Arc<Frame>,
    /// The step's time.
    pub step: Duration,
    /// The World or a stream on the desktop (`Session::in_scene`): drawn
    /// wide.
    pub in_scene: bool,
    /// The title, the desktop or The World's top page
    /// (`Session::in_menus`): drawn wide, their backgrounds stretched
    /// (`piney_desktop::wide_fit`).
    pub menus: bool,
    pub frame_rate: u32,
    /// The archive the batch reads the scene's files from.
    pub overlay: Option<Arc<Archive>>,
    /// The session's description, now and then (for the timing lines).
    pub title: Option<String>,
}

/// Steps between titles sent.
const TITLE_EVERY: u64 = 30;

/// Boots the game on its thread; returns the disc's archive once it has
/// booted, and where its frames come. `hud`: [`piney_desktop::HUD_WIDE`]
/// in The World. A boot that fails shows the failure screen.
pub fn start(disc: &'static str, pad: Arc<Mutex<Raw>>, hud: f32) -> (Arc<Archive>, Receiver<Stepped>) {
    let (booted_tx, booted) = std::sync::mpsc::sync_channel(1);
    // No frame waits: the next is stepped while this one is drawn.
    let (frames_tx, frames) = std::sync::mpsc::sync_channel(0);
    let spawned = std::thread::Builder::new()
        .name("game".into())
        .stack_size(4 << 20)
        .spawn(move || run(disc, pad, hud, booted_tx, frames_tx));
    if let Err(e) = spawned {
        eprintln!("vita-step: the game's thread: {e}");
        crate::present::failed();
    }
    match booted.recv() {
        Ok(Ok(archive)) => (archive, frames),
        Ok(Err(e)) => {
            // No text on the screen yet: the reason goes to the TTY and the
            // screen is red until START + SELECT.
            eprintln!("vita-step: {e}");
            crate::present::failed();
        }
        Err(_) => {
            eprintln!("vita-step: the game's thread stopped while booting");
            crate::present::failed();
        }
    }
}

fn run(
    disc: &'static str,
    pad_now: Arc<Mutex<Raw>>,
    hud: f32,
    booted: SyncSender<Result<Arc<Archive>, String>>,
    frames: SyncSender<Stepped>,
) {
    #[cfg(target_os = "vita")]
    crate::sound::on_game_core();
    // The sound's banks load on the second core while the game boots.
    #[cfg(target_os = "vita")]
    let banks = crate::sound::load(disc);
    // A stream about to load: the drawing thread lets go of the one before
    // (it can be drawing that one's last frame; half a second at most).
    let _ = piney_game::BEFORE_STREAM_LOAD.set(Box::new(|| {
        use std::sync::atomic::Ordering::SeqCst;
        crate::RELEASE.store(1, SeqCst);
        let t = Instant::now();
        while crate::RELEASE.load(SeqCst) == 1 && t.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(1));
        }
        if crate::RELEASE.swap(0, SeqCst) != 2 {
            eprintln!("vita-step: the drawing thread kept the last stream");
        }
    }));
    let mut session = match crate::boot(Path::new(disc)) {
        Ok((s, archive)) => {
            let _ = booted.send(Ok(archive));
            s
        }
        Err(e) => {
            let _ = booted.send(Err(e));
            return;
        }
    };
    // The sound: its banks from the disc, rendered on the second core.
    #[cfg(target_os = "vita")]
    let sound = {
        let t = Instant::now();
        let s = banks
            .join()
            .map_err(|_| "the loading thread panicked".to_string())
            .and_then(|r| r)
            .and_then(crate::sound::Sound::start);
        match &s {
            Ok(_) => println!(
                "vita-step: sound on (waited {:.0} ms for the banks after boot)",
                t.elapsed().as_secs_f64() * 1e3
            ),
            Err(e) => println!("vita-step: no sound: {e}"),
        }
        s.ok()
    };
    let profile = Path::new(crate::BENCH).exists();
    let mut slow_steps = 0;
    // Time spent handing the mixer its events, a window.
    let mut sound_time = Duration::ZERO;
    let mut pad = Pad::default();
    let mut n = 0u64;
    let mut in_movie = false;
    // `story` with `pads.txt`: the survey's pad reports replayed a step a
    // line, then the player's pad.
    let replay = crate::story_pads();
    loop {
        let mut raw = *pad_now.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = replay.get(n as usize) {
            raw = *r;
            if n % 300 == 0 {
                println!("vita-step: story frame {n}: {}", session.title());
            }
        } else if !replay.is_empty() && n as usize == replay.len() {
            println!("vita-step: story pads done at frame {n}: {}", session.title());
        }
        pad.read(&raw);
        let wide = if session.in_area() { hud } else { 0.0 };
        piney_desktop::HUD_WIDE.store(f32::to_bits(wide), std::sync::atomic::Ordering::Relaxed);
        let p0 = piney_data::prof::snapshot();
        let t0 = Instant::now();
        let frame = session.step_shared(&pad);
        let step = t0.elapsed();
        n += 1;
        // Off the decoder's core while a movie plays.
        let movie = crate::movie::planes(&frame).is_some();
        if movie != in_movie {
            in_movie = movie;
            #[cfg(target_os = "vita")]
            crate::sound::game_core(movie);
        }
        if profile && n > crate::SETTLE_FRAMES && (step.as_secs_f64() > 0.017 && slow_steps < 12 || step.as_secs_f64() > 0.2) {
            slow_steps += 1;
            println!(
                "vita-step: step {n} {:.1} ms: {}",
                step.as_secs_f64() * 1e3,
                piney_data::prof::between(&p0, &piney_data::prof::snapshot(), 0.3)
            );
        }
        let events = session.take_events();
        for e in &events {
            if let Event::Boot(p) = e {
                eprintln!("vita-step: boot request for {} ignored", p.display());
            }
        }
        // The frame's sound requests, then the driver's frame.
        let ts = Instant::now();
        #[cfg(target_os = "vita")]
        if let Some(s) = &sound {
            piney_game::handle(events, Some(&s.audio));
            s.audio.frame();
        }
        #[cfg(not(target_os = "vita"))]
        drop(events);
        sound_time += ts.elapsed();
        if n % u64::from(crate::STATS_EVERY) == 0 {
            #[cfg(target_os = "vita")]
            if let Some(s) = &sound {
                let (share, secs) = s.take();
                println!(
                    "vita-step: sound: mixer {:.1}% of its core over {secs:.1} s; the game's thread {:.2} ms a frame on its events",
                    share * 100.0,
                    sound_time.as_secs_f64() * 1e3 / f64::from(crate::STATS_EVERY)
                );
            }
            sound_time = Duration::ZERO;
        }
        let stepped = Stepped {
            frame,
            step,
            in_scene: session.in_scene(),
            menus: session.in_menus(),
            frame_rate: session.frame_rate(),
            overlay: session.archive(),
            title: (n % TITLE_EVERY == 1).then(|| session.title()),
        };
        if frames.send(stepped).is_err() {
            return;
        }
    }
}
