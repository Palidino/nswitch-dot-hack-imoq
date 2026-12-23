//! `.hack//IMOQ` (Infection, Mutation, Outbreak, Quarantine) as Nintendo
//! Switch homebrew: the game's own `Session`
//! (piney-game, built without its window) from power-on, the way
//! `ccThMother` runs it: the title, then on New Game or Load the desktop
//! (event 1 and name entry first), the board and The World. Each game frame
//! becomes clip-space triangles with their GS state on the CPU
//! (`piney_desktop::soft::batch`) and is drawn by the GPU through OpenGL
//! (devkitPro's Mesa, [`gl_draw`]), at 4:3 across the screen's height.
//!
//! This is the Vita runner (`vita-step`) moved to the Switch: the same
//! batch and GL code (its desktop-GL path, the one the Mac's OSMesa probes
//! check), with the console around it ([`present`], [`sound`], [`horizon`])
//! made of libnx.
//!
//! On the SD card, under `sdmc:/switch/dothack/`: the games' disc images
//! (any names ending in `.iso`, told apart by what is on them; an image
//! over 4 GB on FAT32 as a folder of parts; with more than one, a picker
//! at start, [`pick_disc`]); `piney/`, its port data (made
//! from the disc at the first boot); `card/`, memory card slot 1 (made at
//! start); `log.txt`, what the runner prints; `hd/`, if there, a PCSX2 HD
//! texture pack's files ([`hd`]).
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_data::volume::Volume;
use piney_desktop::soft::{self, Assets};
use piney_game::Session;
use piney_input::Buttons;

mod bench;
mod check;
mod cloud;
mod game;
mod gl_draw;
mod gl_procs;
mod hd;
mod horizon;
mod movie;
mod present;
mod sound;
mod ui;
mod watch;

/// The whole disc, as the console reads it: where the images go, and the
/// one played when no other is found.
const DISC: &str = "sdmc:/switch/dothack/infection.iso";

/// The four volumes, in the picker's order.
const VOLUMES: [Volume; 4] = [Volume::Inf, Volume::Mut, Volume::Out, Volume::Qua];

/// The last game picked (its name, `Mutation`), the one the test modes
/// play.
const LAST_GAME: &str = "sdmc:/switch/dothack/game.txt";

/// The game played and its disc image, once [`pick_disc`] has chosen.
static CHOSEN: std::sync::OnceLock<(Volume, String)> = std::sync::OnceLock::new();

/// The disc played: the one picked, else [`DISC`].
fn disc() -> &'static str {
    CHOSEN.get().map_or(DISC, |c| c.1.as_str())
}

/// [`DISC`]'s folder.
fn disc_dir() -> &'static Path {
    Path::new(DISC).parent().unwrap_or(Path::new("sdmc:/"))
}

/// The `.iso` files in [`DISC`]'s folder (not macOS's `._` leftovers),
/// sorted by name; a folder named `.iso` is an image split in parts, for
/// FAT32 (`piney_data::disc_file::split`).
fn iso_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(disc_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            name.ends_with(".iso") && !name.starts_with("._") && (p.is_file() || p.is_dir())
        })
        .collect();
    files.sort();
    files
}

/// Each game's disc image in [`DISC`]'s folder, told by what is on the disc
/// (its name can be anything ending in `.iso`): the first of each game by
/// name, `infection.iso` and the like before any other.
fn images() -> &'static [(Volume, String)] {
    static FOUND: std::sync::OnceLock<Vec<(Volume, String)>> = std::sync::OnceLock::new();
    FOUND.get_or_init(|| {
        let mut files = iso_files();
        let usual = |p: &PathBuf| {
            let stem = p.file_stem().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            !VOLUMES.iter().any(|v| v.name().to_ascii_lowercase() == stem)
        };
        files.sort_by_key(|p| usual(p));
        let mut found: Vec<(Volume, String)> = Vec::new();
        for f in files {
            match Iso::open(&f).and_then(|mut i| i.volume()) {
                Ok(v) if !found.iter().any(|(w, _)| *w == v) => found.push((v, f.to_string_lossy().into_owned())),
                Ok(_) => println!("switch-step: {}: another copy of a game, left out", f.display()),
                Err(e) => println!("switch-step: {}: not a .hack disc image ({e})", f.display()),
            }
        }
        found.sort_by_key(|(v, _)| VOLUMES.iter().position(|w| w == v));
        found
    })
}

/// The game to play, from the disc images found ([`images`]): the only one
/// there, else the player's choice (the test modes: the last one played).
fn pick_disc(ask: bool) {
    let there = images();
    let last = std::fs::read_to_string(LAST_GAME).ok().and_then(|t| {
        let t = t.trim().trim_end_matches(".iso").to_string();
        VOLUMES.into_iter().find(|v| v.name().eq_ignore_ascii_case(&t))
    });
    let v = match there {
        [] => return,
        [(v, _)] => *v,
        _ if !ask => last.filter(|l| there.iter().any(|(v, _)| v == l)).unwrap_or(there[0].0),
        _ => choose_game(there, last),
    };
    if ask && there.len() > 1 {
        let _ = std::fs::write(LAST_GAME, v.name());
    }
    if let Some((_, path)) = there.iter().find(|(w, _)| *w == v) {
        let _ = CHOSEN.set((v, path.clone()));
    }
}

/// The game picked on a screen with a button for each (the last one
/// played chosen at first); B quits.
fn choose_game(there: &[(Volume, String)], last: Option<Volume>) -> Volume {
    let msg = match last {
        Some(l) => format!("\u{1}.hack//IMOQ\n\nWhich game?\n\nLast played: .hack//{}", l.name()),
        None => "\u{1}.hack//IMOQ\n\nWhich game?".to_string(),
    };
    let labels: Vec<&str> = there.iter().map(|(v, _)| v.name()).collect();
    let start = last.and_then(|l| there.iter().position(|(v, _)| *v == l)).unwrap_or(0);
    let mut ui = ui::Ui::new();
    match ui.dialog_at(&msg, &labels, start, || false) {
        0 => present::quit(),
        n => there[n as usize - 1].0,
    }
}

/// The port's folder (`PINEY_HOME`): the disc's port data, made once from
/// the disc by piney-build (its event scripts, `PINEY/EVENTS.EVS`), is in
/// `data/infection-9ae30000/` under it, as the desktop launcher keeps it.
const PINEY_HOME: &str = "sdmc:/switch/dothack/piney";

/// When this file is there, [`bench`] runs at start (its lines on the TTY)
/// before the game.
pub(crate) const BENCH: &str = "sdmc:/switch/dothack/bench";

/// When this file is there, the game starts in the opening cutscene in Mac
/// Anu (`Session::new_game_opening`), not at the logos: for timing The
/// World without playing there.
const OPENING: &str = "sdmc:/switch/dothack/opening";

/// When this file is there, the game starts in Mac Anu with Kite walking
/// by himself (`Session::new_game_in_town`; the stick held straight
/// forward, as `examples/step_profile.rs` walks): for timing the town.
/// Before [`OPENING`].
const TOWN: &str = "sdmc:/switch/dothack/town";

/// When this file is there, the game starts in Mac Anu as with [`TOWN`]
/// but under the player's control (no walk): for trying the controls
/// without playing up to there. After [`TOWN`].
const PLAY_TOWN: &str = "sdmc:/switch/dothack/playtown";

/// When this file is there, the game starts in story area 14's field
/// (`Session::new_game_in_field`) with Kite walking as in [`TOWN`]: the
/// field's depth shades (a blur of the far picture) draw every frame.
/// Before [`TOWN`].
const FIELD: &str = "sdmc:/switch/dothack/field";

/// Flag file: primitives textured from the picture (blurs, transitions)
/// not drawn, for timing them (`soft::batch::DRAW_FRAME_READS`).
const NO_READS: &str = "sdmc:/switch/dothack/noreads";
/// Flag file: the GPU's work finished (`glFinish`) before each swap, so the
/// stats tell the GPU's time from the wait for the blank (bench only: it
/// stops the CPU and GPU overlapping).
const FINISH: &str = "sdmc:/switch/dothack/finish";
/// Flag file: each frame leaves out one kind of draw in turn
/// (`gl_draw::SKIP_KINDS`) and the stats give the GPU's finish time without
/// each (implies `finish`).
const GPU_SKIP: &str = "sdmc:/switch/dothack/gpuskip";

/// Flag file: the screen written as raw RGBA (the screen's size) beside it at frames
/// 300 and 600 (`shot-NNNNNN.rgba`).
const SHOT: &str = "sdmc:/switch/dothack/shot";

/// Turns off the port's R3 lock-on (`piney_game::LOCK_ON`).
const NO_LOCK_ON: &str = "sdmc:/switch/dothack/nolockon";

/// Flag file: no shadows (for timing them).
const NO_SHADOWS: &str = "sdmc:/switch/dothack/noshadows";

/// With this file there, The World is drawn 4:3 like the rest; without,
/// it fills the screen's width ([`present::wide_view`]).
const NARROW: &str = "sdmc:/switch/dothack/narrow";

/// When this file is there (its text a story event's number), the game
/// starts at that event's start point (`Session::at_story_event`, no
/// card), and [`STORY_PADS`] is replayed: for playing cutscenes as the
/// survey (piney-game `story_survey`, `PINEY_SURVEY_PADS`) played them.
const STORY: &str = "sdmc:/switch/dothack/story";
/// [`STORY`]'s pad reports, a step a line (`buttons analog lx ly rx ry`).
const STORY_PADS: &str = "sdmc:/switch/dothack/pads.txt";

/// [`STORY_PADS`] when [`STORY`] is there.
pub(crate) fn story_pads() -> Vec<piney_input::Raw> {
    if !Path::new(STORY).exists() {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(STORY_PADS) else { return Vec::new() };
    text.lines()
        .filter_map(|l| {
            let v: Vec<u32> = l.split_whitespace().filter_map(|w| w.parse().ok()).collect();
            let &[b, a, lx, ly, rx, ry] = v.as_slice() else { return None };
            Some(piney_input::Raw {
                buttons: piney_input::Buttons(b),
                analog: a != 0,
                lx: lx as u8,
                ly: ly as u8,
                rx: rx as u8,
                ry: ry as u8,
                ..Default::default()
            })
        })
        .collect()
}

/// The folder standing for memory card slot 1.
pub(crate) const CARD: &str = "sdmc:/switch/dothack/card";

/// Files and textures read from the disc that are kept before all are
/// forgotten (the GPU keeps its own copies, `gl_draw::KEEP_FRAMES`).
const KEEP_FILES: usize = 96;
const KEEP_IMAGES: usize = 384;

/// Frames between the timing lines on stdout (`log.txt`).
pub(crate) const STATS_EVERY: u32 = 300;

/// What the last [`STATS_EVERY`] frames cost, in ms a frame.
#[derive(Default)]
struct Stats {
    frames: u32,
    step: f64,
    batch: f64,
    draw: f64,
    whole: f64,
    tris: usize,
    /// Of `batch`: reading files and textures that were not kept.
    load: f64,
    /// The drawing thread waiting for the game's next frame.
    wait: f64,
    /// Frames whose work (step, batch and GL, before the swap) took longer
    /// than their vertical blanks allow, and those that missed their vertical blank.
    over: u32,
    missed: u32,
    /// Of `over`: those that read files or textures (more than 1 ms), and
    /// how far over the rest went in all (seconds).
    over_loading: u32,
    over_by: f64,
    /// The slowest frame's (work, step, batch, load, gl), in seconds, and
    /// its number.
    worst: (f64, f64, f64, f64, f64, u64),
    /// Slow frames printed so far in this window.
    printed: u32,
    /// `glFinish` before the swap (with the `finish` flag) and the swap.
    finish: f64,
    swap: f64,
    /// With the `gpuskip` flag: the finish time (seconds, frames) of frames
    /// leaving out each of `gl_draw::SKIP_KINDS` (0: none).
    skip: [(f64, u32); 7],
}

/// Slow frames printed one by one in a window of [`STATS_EVERY`].
const PRINT_SLOW: u32 = 6;

impl Stats {
    fn add(
        &mut self,
        step: std::time::Duration,
        batch: std::time::Duration,
        draw: std::time::Duration,
        whole: std::time::Duration,
        tris: usize,
        load: f64,
        frame: u64,
        rate: u32,
    ) {
        let (s, b, d) = (step.as_secs_f64(), batch.as_secs_f64(), draw.as_secs_f64());
        // The step runs on its own core beside the batch and GL.
        let work = s.max(b + d);
        let budget = f64::from(rate.max(1)) / 59.94;
        if work > budget {
            self.over += 1;
            if load > 0.001 {
                self.over_loading += 1;
            } else {
                self.over_by += work - budget;
            }
            if self.printed < PRINT_SLOW {
                self.printed += 1;
                println!(
                    "switch-step: slow frame {frame}: {:.1} ms = step {:.1} batch {:.1} (loads {:.1}) gl {:.1}",
                    work * 1e3,
                    s * 1e3,
                    b * 1e3,
                    load * 1e3,
                    d * 1e3
                );
            }
        }
        // A swap waits for the next blank: a frame longer than its blanks
        // (plus a little) took one more.
        if whole.as_secs_f64() > budget + 0.004 {
            self.missed += 1;
        }
        if work > self.worst.0 {
            self.worst = (work, s, b, load, d, frame);
        }
        self.load += load;
        self.frames += 1;
        self.step += step.as_secs_f64();
        self.batch += batch.as_secs_f64();
        self.draw += draw.as_secs_f64();
        self.whole += whole.as_secs_f64();
        self.tris += tris;
    }

    fn line(&self) -> String {
        let n = f64::from(self.frames.max(1));
        let ms = |t: f64| t * 1000.0 / n;
        format!(
            "switch-step: step {:.1} batch {:.1} (loads {:.1}) gl {:.1} waiting for the step {:.1} frame {:.1} ms ({:.1} fps), {} tris",
            ms(self.step),
            ms(self.batch),
            ms(self.load),
            ms(self.draw),
            ms(self.wait),
            ms(self.whole),
            n / self.whole.max(1e-9),
            self.tris / self.frames.max(1) as usize
        ) + &format!(
            " | over budget {} ({} reading, the rest {:.1} ms over on average) missed blank {} | worst frame {} {:.1} ms = step {:.1} batch {:.1} (loads {:.1}) gl {:.1}",
            self.over,
            self.over_loading,
            self.over_by * 1e3 / f64::from((self.over - self.over_loading).max(1)),
            self.missed,
            self.worst.5,
            self.worst.0 * 1e3,
            self.worst.1 * 1e3,
            self.worst.2 * 1e3,
            self.worst.3 * 1e3,
            self.worst.4 * 1e3
        ) + &format!(" | gpu finish {:.1} swap {:.1} ms", ms(self.finish), ms(self.swap))
            + &if self.skip.iter().any(|s| s.1 > 0) {
                let kind = |i: usize| if i == 0 { "none" } else { gl_draw::SKIP_KINDS[i - 1] };
                let per = |(t, n): (f64, u32)| t * 1e3 / f64::from(n.max(1));
                (0..7).map(|i| format!(", without {} {:.1}", kind(i), per(self.skip[i]))).collect::<String>().replacen(", ", " | gpu finish ", 1)
            } else {
                String::new()
            }
    }
}

/// L + R + - + + (the PS2 bits [`present::poll`] maps them to: L1, R1,
/// SELECT, START): back to the homebrew menu. + alone is the game's START.
/// The game's thread asks the drawing thread to let go of the stream it
/// drew (its archive and files, a frame behind the game's) before the next
/// stream loads ([`piney_game::BEFORE_STREAM_LOAD`]): 1 asked, 2 done. The
/// two streams together ran past the Vita's heap (event 11's hacking scene).
pub(crate) static RELEASE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub(crate) const QUIT: Buttons = Buttons(Buttons::L1.0 | Buttons::R1.0 | Buttons::SELECT.0 | Buttons::START.0);

/// With the `SHOT` flag file: L + R + TRIANGLE (L + R + X on the Switch)
/// writes the screen (`shot-NNNNNN.rgba`, the frame's number); the game
/// doesn't see them.
const SHOT_KEYS: Buttons = Buttons(Buttons::L1.0 | Buttons::R1.0 | Buttons::TRIANGLE.0);

/// Turns off the step's work for what gl_draw does not draw
/// ([`piney_desktop::SHADOWS_DRAWN`], [`piney_desktop::FRAME_TEXTURES_DRAWN`]),
/// and the exact arithmetic of matrices only drawn
/// ([`piney_desktop::EXACT_DRAW_MATRICES`]).
/// The frame the stats windows start from: after the boot's and the first
/// scene's set-up.
pub(crate) const SETTLE_FRAMES: u64 = 20;

/// What [`Ahead::make`] leaves of a frame's time: the frame times vary.
const AHEAD_MARGIN: f64 = 0.006;

/// A frame this long (s) is a hitch already: [`Ahead::make`] may take more.
const AHEAD_LONG_FRAME: f64 = 0.3;

/// Meshes and textures to make before their models are drawn, a few a
/// frame.
#[derive(Default)]
struct Ahead {
    meshes: std::collections::VecDeque<soft::batch::MeshDraw>,
    textures: std::collections::VecDeque<(String, u32, u32)>,
    /// The most one mesh, and one texture, has taken (s): an item starts
    /// only when that much time is left.
    mesh_cost: f64,
    texture_cost: f64,
    /// Time spent and items made since the stats last printed.
    spent: f64,
    made: u32,
}

impl Ahead {
    /// Makes queued meshes, then textures, while `secs` allow.
    fn make(&mut self, gpu: &mut gl_draw::Renderer, assets: &mut Assets, secs: f64) {
        let t0 = std::time::Instant::now();
        loop {
            let left = secs - t0.elapsed().as_secs_f64();
            let t = std::time::Instant::now();
            if !self.meshes.is_empty() {
                if left < self.mesh_cost.max(0.0003) {
                    break;
                }
                let m = self.meshes.pop_front().unwrap();
                gpu.prebuild(std::slice::from_ref(&m));
                self.mesh_cost = self.mesh_cost.max(t.elapsed().as_secs_f64());
                self.made += 1;
            } else if !self.textures.is_empty() {
                if left < self.texture_cost.max(0.002) {
                    break;
                }
                let (stem, tex, clut) = self.textures.pop_front().unwrap();
                if let Some(x) = soft::batch::file_texture(assets, &stem, tex, clut) {
                    gpu.preupload(std::slice::from_ref(&x));
                }
                self.texture_cost = self.texture_cost.max(t.elapsed().as_secs_f64());
                self.made += 1;
            } else {
                break;
            }
        }
        self.spent += t0.elapsed().as_secs_f64();
    }
}

fn skip_undrawn() {
    use std::sync::atomic::Ordering::Relaxed;
    piney_desktop::SHADOWS_DRAWN.store(false, Relaxed);
    // The shadow volumes go to the GPU unbuilt (gl_shadows) instead.
    piney_desktop::GPU_SHADOWS.store(!Path::new(NO_SHADOWS).exists(), Relaxed);
    piney_game::LOCK_ON.store(!Path::new(NO_LOCK_ON).exists(), Relaxed);
    piney_desktop::soft::batch::DRAW_FRAME_READS.store(!Path::new(NO_READS).exists(), Relaxed);
    // Timing pieces of them: `shadow-skipN` (gl_draw's shadows::SKIP).
    for n in 1..4u8 {
        if Path::new(&format!("{NO_SHADOWS}-skip{n}")).exists() {
            gl_draw::shadow_skip(n);
        }
    }
    piney_desktop::FRAME_TEXTURES_DRAWN.store(false, Relaxed);
    piney_desktop::EXACT_DRAW_MATRICES.store(false, Relaxed);
}

/// The whole screen as drawn so far, written as `SHOT`'s `shot-NNNNNN.rgba`.
fn shot(gpu: &gl_draw::Renderer, frame: u64) {
    let (w, h) = (present::SCREEN_W, present::SCREEN_H);
    let rows = gpu.read(gl_draw::Viewport { x: 0, y: 0, w, h, wide: None });
    let row = w as usize * 4;
    let mut top_down: Vec<u8> = rows.chunks_exact(row).rev().flatten().copied().collect();
    // The frame's alpha is the GS's, not coverage.
    for px in top_down.chunks_exact_mut(4) {
        px[3] = 0xff;
    }
    let path = format!("{}-{frame:06}.rgba", SHOT);
    match std::fs::write(&path, top_down) {
        Ok(()) => println!("switch-step: wrote {path}; frame copies so far {}", gpu.frame_copies),
        Err(e) => println!("switch-step: {path}: {e}"),
    }
}

/// What the screen says when no disc image can be opened (`err`, the
/// reason): where the images go, and any other `.iso` there that may be
/// the one but could not be read.
fn no_disc(err: &str) -> String {
    if let Some((_, path)) = CHOSEN.get() {
        return format!("The disc image could not be read:\n{path}\n{err}");
    }
    let mut msg = format!(
        "No .hack disc image found.\n\nCopy your own .hack//Infection disc (SLUS-20267), as an .iso with any \
         name, to the SD card in:\n{}/\n\nthen start the game again. Mutation, Outbreak and Quarantine can go \
         there too.",
        disc_dir().display()
    );
    if let Some(first) = iso_files().first() {
        let name = first.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        msg += &format!("\n\n{name} is there, but is not one or could not be read.");
    }
    msg
}

fn main() {
    // SAFETY: before any other thread starts.
    unsafe { std::env::set_var("PINEY_HOME", PINEY_HOME) };
    // gl_draw draws neither shadow packets nor frame-buffer textures: the
    // step need not make them.
    skip_undrawn();
    // The drawing thread (this one, GL's) on the first core.
    horizon::pin_current(0, sound::ANY_BUT_MIXER, 0x2C);
    // Movies hand over their planes; the GPU converts them (movie.rs).
    piney_mpeg::movie::PLANES.store(true, std::sync::atomic::Ordering::Relaxed);
    // And decode on the third core, ahead of the picture shown.
    let _ = piney_mpeg::movie::WORKER_SETUP.set(sound::on_core_2);
    // A picture's rows shared with a helper in the mixer's spare time. (One
    // on the game's core too, below its priority, still made the game's
    // frames late.)
    let _ = piney_mpeg::decoder::SLICE_HELPERS.set(&[sound::slice_helper]);
    present::log_to_card();
    watch::start();
    present::init();
    present::splash();
    // Cross saves: the link offer or the sync with the GitHub gist, before
    // the game reads the card; then each save uploaded as the game makes
    // it. Not in the test modes, which start without the player's card.
    let test_mode = Path::new(STORY).exists() || Path::new(BENCH).exists();
    if !test_mode {
        cloud::at_boot();
        cloud::uploads();
    }
    // Which game, when the card holds more than one disc.
    pick_disc(!test_mode);
    present::splash_again();
    // Which volume the disc is, registered for the generator first and,
    // once the data is there, for the game's tables (read from the port
    // data, `PINEY/TABLES`, as the desktop launcher does; the Vita build
    // compiles Infection's in instead).
    let volume = match Iso::open(Path::new(disc())).and_then(|mut d| d.volume()) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("switch-step: {}: {e} (copy your disc image there)", disc());
            ui::fatal(&no_disc(&e.to_string()));
        }
    };
    println!("switch-step: .hack//{} from {}", volume.name(), disc());
    // A later volume's port data is made with Infection's disc
    // (piney-build's `infection_beside`).
    if volume != Volume::Inf {
        let Some((_, infection)) = images().iter().find(|(v, _)| *v == Volume::Inf) else {
            ui::fatal(&format!(
                ".hack//{}'s data is made with .hack//Infection's disc image too: copy it to\n{}/\nthen start \
                 the game again.",
                volume.name(),
                disc_dir().display()
            ));
        };
        piney_build::use_disc(Volume::Inf, Path::new(infection));
        // The others found too: a later volume's full search (no saved
        // locations for this disc) uses the ones before it.
        for (v, path) in images() {
            if *v != Volume::Inf && *v != volume {
                piney_build::use_disc(*v, Path::new(path));
            }
        }
    }
    piney_build::use_disc(volume, Path::new(disc()));
    // The disc's port data (its event scripts and tables), made from the
    // disc once, at a game's first start, behind a message: nothing taken
    // from the game ships with the app.
    // On a thread of its own: the generator's caches (its programs and
    // the executable's DWARF, ~70 MB) are the thread's, and go with it.
    let t = std::time::Instant::now();
    let make = || {
        std::thread::Builder::new()
            .name("port-data".into())
            .stack_size(4 << 20)
            .spawn(|| piney_build::image_data(Path::new(disc())))
            .map_err(|e| e.to_string())
            .and_then(|h| h.join().unwrap_or_else(|_| Err("the port data's thread panicked".into())))
    };
    let missing = piney_data::home::image_data(Path::new(disc())).is_some_and(|d| !d.join("EVENTS.EVS").is_file());
    let made = if missing {
        let msg = format!(
            "Preparing .hack//{} from its disc.\n\nThis is done once, at its first start, and can take a minute.",
            volume.name()
        );
        ui::working(&msg, make)
    } else {
        make()
    };
    match made {
        Ok(true) => println!("switch-step: port data made in {:.1} s", t.elapsed().as_secs_f64()),
        Ok(false) => {}
        Err(e) => {
            eprintln!("switch-step: port data: {e}");
            ui::fatal(&format!(
                "The game's data could not be made from the disc image:\n{e}\n\nCheck that {} is a whole, \
                 unmodified copy of the game's disc, and that the SD card has room. log.txt in \
                 sdmc:/switch/dothack/ has the details.",
                disc()
            ));
        }
    }
    piney_data::store::use_disc(volume, PathBuf::from(disc()));
    if missing {
        present::splash_again();
    }
    present::splash_done();
    // The game on a thread of its own on the third core: it steps the
    // next frame while this thread batches and draws the one before.
    let view = present::view();
    let wide = !Path::new(NARROW).exists();
    // The field HUD's corner parts out to the screen's sides when The
    // World is drawn wide: the window's extra width a side, in frame
    // pixels.
    let hud = if wide { 256.0 * (present::wide_view().wide_scale().recip() - 1.0) } else { 0.0 };
    let pad_now = Arc::new(std::sync::Mutex::new(present::poll()));
    let (archive, frames) = game::start(disc(), pad_now.clone(), hud);
    let mut assets = Assets::new(archive);
    let mut gpu = gl_draw::Renderer::default();
    let mut movie_gl = movie::MovieGl::default();
    gpu.profile = Path::new(BENCH).exists();
    // HD textures: a PCSX2 pack's replacements, from sdmc:/switch/dothack/hd.
    gpu.hd = hd::Loader::start();
    if gpu.hd.is_some() {
        let _ = piney_desktop::soft::PS2_NAMER.set(hd::name);
    }
    let finish = Path::new(FINISH).exists() || Path::new(GPU_SKIP).exists();
    let gpu_skip = Path::new(GPU_SKIP).exists();
    piney_data::prof::ON.store(gpu.profile, std::sync::atomic::Ordering::Relaxed);
    // Rigid and bone models placed by the GPU's vertex shader when it built.
    let gpu_models = gpu.models_ready();
    println!("switch-step: models on the GPU: {gpu_models}");
    println!("switch-step: widescreen in The World: {wide}");
    // Files whose meshes and textures were made ahead.
    let mut warmed = std::collections::HashSet::new();
    let mut ahead = Ahead::default();
    let mut slow_gl = 0;
    let mut stats = Stats::default();
    let walk = Path::new(TOWN).exists() || Path::new(FIELD).exists();
    let mut frame_no = 0u64;
    let mut checked = false;
    let mut copies_before = 0;
    let mut volumes_before = (0, 0, 0);
    let mut title = String::new();
    // When the stats window started, for its frames over the clock's time.
    let mut window = std::time::Instant::now();
    let shots = Path::new(SHOT).exists();
    let (mut shot_held, mut shot_wanted) = (false, false);
    loop {
        watch::stage(watch::Who::Draw, 1);
        let mut raw = present::poll();
        if raw.buttons.bits() & QUIT.bits() == QUIT.bits() {
            present::quit();
        }
        if shots && raw.buttons.bits() & SHOT_KEYS.bits() == SHOT_KEYS.bits() {
            shot_wanted |= !shot_held;
            shot_held = true;
            raw.buttons = Buttons(raw.buttons.bits() & !SHOT_KEYS.bits());
        } else {
            shot_held = false;
        }
        let raw = if walk {
            // step_profile's walk: straight forward.
            piney_input::Raw { analog: true, lx: 128, ly: 0, rx: 128, ry: 128, ..raw }
        } else {
            raw
        };
        // The pad the game's next step reads.
        *pad_now.lock().unwrap_or_else(|e| e.into_inner()) = raw;
        let tw = std::time::Instant::now();
        watch::stage(watch::Who::Draw, 2);
        let next = loop {
            use std::sync::atomic::Ordering::SeqCst;
            if RELEASE.load(SeqCst) == 1 {
                assets.set_overlay(None);
                let _ = RELEASE.compare_exchange(1, 2, SeqCst, SeqCst);
            }
            match frames.recv_timeout(std::time::Duration::from_millis(1)) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                got => break got.ok(),
            }
        };
        let Some(game::Stepped { frame, step, in_scene, menus, frame_rate, overlay, title: t }) = next else {
            eprintln!("switch-step: the game's thread stopped");
            ui::fatal("The game stopped unexpectedly.\n\nlog.txt in sdmc:/switch/dothack/ says why.");
        };
        let t0 = std::time::Instant::now();
        let t1 = t0;
        if let Some(t) = t {
            title = t;
        }
        watch::stage(watch::Who::Draw, 3);
        assets.set_overlay(overlay);
        assets.trim(KEEP_FILES, KEEP_IMAGES);
        // What the session read this frame (a scene's set-up, mostly), read
        // for drawing now rather than when it first comes into view. (The
        // batch's own reads are noted too; those it keeps already.)
        for stem in piney_data::archive::take_inflated() {
            let p = std::time::Instant::now();
            if assets.preload(&stem) && gpu_models {
                let p1 = p.elapsed().as_secs_f64();
                warmed.insert(stem.clone());
                let meshes = soft::batch::file_meshes(&mut assets, &stem);
                let p2 = p.elapsed().as_secs_f64();
                gpu.prebuild(&meshes);
                let p3 = p.elapsed().as_secs_f64();
                gpu.preupload(&soft::batch::file_textures(&mut assets, &stem));
                if gpu.profile && frame_no > SETTLE_FRAMES {
                    println!(
                        "switch-step: frame {} preload {stem}: read {:.1} meshes {:.1}/{} build {:.1} textures {:.1} ms",
                        frame_no + 1,
                        p1 * 1e3,
                        (p2 - p1) * 1e3,
                        meshes.len(),
                        (p3 - p2) * 1e3,
                        (p.elapsed().as_secs_f64() - p3) * 1e3
                    );
                }
            }
        }
        // A movie's picture goes straight to its shader: no batch.
        let (t2, tris);
        if let Some(u) = movie::planes(&frame) {
            t2 = std::time::Instant::now();
            watch::stage(watch::Who::Draw, 4);
            movie_gl.draw(u, view);
            tris = 2;
        } else {
            watch::stage(watch::Who::Draw, 5);
            let batch = soft::batch::batch_with(&frame, &mut assets, gpu_models);
            t2 = std::time::Instant::now();
            tris = batch.verts.len() / 3;
            let (g0, built0) = (gpu.times, gpu.built());
            if gpu_skip {
                gpu.skip = (frame_no % 7) as u8;
            }
            watch::stage(watch::Who::Draw, 6);
            gpu.clip_frame = menus && !in_scene;
            gpu.draw(&batch, if wide && (in_scene || menus) { present::wide_view() } else { view });
            if shots && (shot_wanted || (frame_no + 1) % 300 == 0 && frame_no < 600) {
                shot(&gpu, frame_no + 1);
                shot_wanted = false;
            }
            if t2.elapsed().as_secs_f64() > 0.010 && frame_no > SETTLE_FRAMES && slow_gl < 12 {
                slow_gl += 1;
                let (g, built) = (gpu.times, gpu.built());
                let d = |a: (f64, u32), b: (f64, u32)| format!("{:.1}/{}", (b.0 - a.0) * 1e3, b.1 - a.1);
                println!(
                    "switch-step: frame {} gl {:.1} ms: upload {} state {} models {} prims {}, {} meshes made {:.1} ms; {} draws {} meshes {} verts",
                    frame_no + 1,
                    t2.elapsed().as_secs_f64() * 1e3,
                    d(g0.upload, g.upload),
                    d(g0.state, g.state),
                    d(g0.models, g.models),
                    d(g0.prims, g.prims),
                    built.1 - built0.1,
                    (built.0 - built0.0) * 1e3,
                    batch.draws.len(),
                    batch.meshes.len(),
                    batch.verts.len()
                );
            }
            drop(batch);
        }
        let t3 = std::time::Instant::now();
        let load = assets.take_load_time().as_secs_f64();
        let read = assets.take_read();
        if load > 0.001 && frame_no > 1 {
            let (files, images) = assets.kept();
            println!(
                "switch-step: frame {} read {:.1} ms: {} files ({}), kept {files} files {images} textures, {} trims",
                frame_no + 1,
                load * 1e3,
                read.len(),
                read.iter().take(12).cloned().collect::<Vec<_>>().join(" "),
                assets.trims
            );
        }
        // A file the batch read on first drawing it (one the session did not
        // read through SceneFile, such as the town's or the effects'): its
        // other models' meshes and textures queued, and made in what is
        // left of the frame's time before the swap, ahead of their models
        // coming into view.
        if gpu_models {
            for stem in read.iter().filter(|r| !r.contains('#')) {
                if warmed.insert(stem.clone()) {
                    ahead.meshes.extend(soft::batch::file_meshes(&mut assets, stem));
                    let ids = soft::batch::file_texture_ids(&mut assets, stem);
                    ahead.textures.extend(ids.into_iter().map(|(t, c)| (stem.clone(), t, c)));
                }
            }
            let budget = f64::from(frame_rate.max(1)) / 59.94 - AHEAD_MARGIN;
            // A frame already long (a scene setting up, a file read) takes
            // up to a second more at once rather than hitch again later.
            // The step runs beside this thread: the frame's work here is
            // its batch and GL, or the step if that is longer.
            let work = (t3 - t0).as_secs_f64().max(step.as_secs_f64());
            let secs = if work > AHEAD_LONG_FRAME { 1.0 } else { budget - work };
            let _ = piney_data::archive::take_inflated();
            watch::stage(watch::Who::Draw, 7);
            ahead.make(&mut gpu, &mut assets, secs);
            let _ = (assets.take_read(), assets.take_load_time());
        }
        let t4 = std::time::Instant::now();
        if finish {
            present::finish();
        }
        // A cross-save problem (a refused token, a failed upload): the game
        // paused under its screen. The game's thread waits on the next frame
        // meanwhile; the sound plays silence; the picture just drawn stays
        // under the screen, darkened.
        if let Some(w) = cloud::take_warning() {
            println!("switch-step: cloud: pausing the game for {w:?}");
            let (sw, sh) = (present::SCREEN_W, present::SCREEN_H);
            let rows = gpu.read(gl_draw::Viewport { x: 0, y: 0, w: sw, h: sh, wide: None });
            let rgb: Vec<u8> = rows
                .chunks_exact(sw as usize * 4)
                .rev()
                .flat_map(|row| row.chunks_exact(4).flat_map(|px| [px[0], px[1], px[2]]))
                .collect();
            sound::PAUSED.store(true, std::sync::atomic::Ordering::Relaxed);
            cloud::warn_in_game(w, rgb);
            // The button that closed the screen let go of first, or the game
            // would take it (a line of dialogue skipped, an attack).
            while present::poll().buttons.0 != 0 {
                present::show_again();
            }
            sound::PAUSED.store(false, std::sync::atomic::Ordering::Relaxed);
            present::splash_done();
        }
        let t5 = std::time::Instant::now();
        watch::stage(watch::Who::Draw, 8);
        present::swap(frame_rate);
        watch::tick(watch::Who::Draw);
        let (finish_s, swap_s) = ((t5 - t4).as_secs_f64(), t5.elapsed().as_secs_f64());
        frame_no += 1;
        // The work made ahead counts with the GL time.
        stats.add(step, t2 - t1, t4 - t2, tw.elapsed(), tris, load, frame_no, frame_rate);
        stats.wait += (t0 - tw).as_secs_f64();
        stats.finish += finish_s;
        if gpu_skip {
            let k = usize::from(gpu.skip);
            stats.skip[k].0 += finish_s;
            stats.skip[k].1 += 1;
        }
        stats.swap += swap_s;
        // The windows start after a set-up's frames, which would hide
        // what playing costs.
        if frame_no == SETTLE_FRAMES {
            stats = Stats::default();
            window = std::time::Instant::now();
            let _ = piney_data::prof::take();
            gpu.times = Default::default();
        }
        if stats.frames == STATS_EVERY {
            let gap0 = std::time::Instant::now();
            // The last frame batched again, everything it reads now kept:
            // the batch's own work without the reads.
            let w0 = std::time::Instant::now();
            drop(soft::batch::batch_with(&frame, &mut assets, gpu_models));
            let warm = w0.elapsed().as_secs_f64() * 1000.0;
            let _ = assets.take_load_time();
            let wall = f64::from(stats.frames) / (gap0 - window).as_secs_f64();
            println!(
                "{} | by the clock {wall:.1} fps | warm batch {warm:.1} ms | frame copies {} | shadow volumes {} in {} draws, {} made | textures {} ({} MB, HD {} of {} asked, {} not in the pack, {} unnamed) | meshes {} ({} MB) | {}",
                stats.line(),
                gpu.frame_copies - copies_before,
                gpu.shadows.volumes - volumes_before.0,
                gpu.shadows.draws - volumes_before.1,
                gpu.shadows.made - volumes_before.2,
                gpu.texture_count(),
                gpu.texture_bytes() >> 20,
                gpu.hd_counts.replaced,
                gpu.hd_counts.asked,
                gpu.hd.as_ref().map_or(0, |h| h.missing()),
                gpu.hd_counts.unnamed,
                gpu.mesh_count(),
                gpu.mesh_bytes() >> 20,
                title
            );
            copies_before = gpu.frame_copies;
            volumes_before = (gpu.shadows.volumes, gpu.shadows.draws, gpu.shadows.made);
            {
                let (used, total) = present::memory();
                println!("switch-step: memory: {used} MB used of {total} MB");
            }
            {
                use std::sync::atomic::Ordering::Relaxed;
                let d = &piney_mpeg::movie::DECODE_TIMES;
                let (ns, n) = (d[0].swap(0, Relaxed), d[1].swap(0, Relaxed));
                if n > 0 {
                    let st = &piney_mpeg::decoder::SLICE_TIMES;
                    let v: Vec<u64> = st.iter().map(|a| a.swap(0, Relaxed)).collect();
                    let per = |x: u64| x as f64 / 1e6 / v[3].max(1) as f64;
                    println!(
                        "switch-step: movie: {n} pictures decoded, {:.1} ms each; split {}: helper start {:.2}, upper {:.1}, waiting for lower {:.1} ms",
                        ns as f64 / 1e6 / n as f64,
                        v[3],
                        per(v[0]),
                        per(v[1]),
                        per(v[2])
                    );
                }
            }
            let t = std::mem::take(&mut gpu.times);
            if gpu.profile {
                let n = f64::from(STATS_EVERY);
                let ms = |x: (f64, u32)| format!("{:.2} ms/{}", x.0 * 1e3 / n, x.1 / STATS_EVERY);
                println!(
                    "switch-step: gl a frame: set-up {} upload {} state {} models {} prims {}",
                    ms(t.setup),
                    ms(t.upload),
                    ms(t.state),
                    ms(t.models),
                    ms(t.prims)
                );
                let parts: Vec<String> = piney_data::prof::take()
                    .into_iter()
                    .map(|(name, total, calls)| format!("{name} {:.2} ms/{}", total / n, calls / STATS_EVERY))
                    .collect();
                println!(
                    "switch-step: ahead: {} made in {:.1} ms, {} meshes {} textures left (most {:.1} / {:.1} ms); meshes {} ({} MB), {} remade; textures {} ({} MB)",
                    ahead.made,
                    ahead.spent * 1e3,
                    ahead.meshes.len(),
                    ahead.textures.len(),
                    ahead.mesh_cost * 1e3,
                    ahead.texture_cost * 1e3,
                    gpu.mesh_count(),
                    gpu.mesh_bytes() >> 20,
                    gpu.remade(),
                    gpu.texture_count(),
                    gpu.texture_bytes() >> 20
                );
                (ahead.made, ahead.spent) = (0, 0.0);
                for chunk in parts.chunks(6) {
                    println!("switch-step: step a frame: {}", chunk.join(", "));
                }
            }
            stats = Stats::default();
            window = gap0;
            let gap1 = std::time::Instant::now();
            // The pixel check once a run, at the first window's end: it
            // draws the frame again on the CPU and holds the screen 1-2 s.
            if gpu_models && !checked && Path::new(BENCH).exists() {
                checked = true;
                check::gpu_check(&frame, &mut assets, &mut gpu, view);
            }
            println!(
                "switch-step: between frames {frame_no}: stats and logs {:.1} ms, gpu check {:.1} ms",
                (gap1 - gap0).as_secs_f64() * 1e3,
                gap1.elapsed().as_secs_f64() * 1e3
            );
        }
    }
}

/// Power-on: `DATA.BIN` indexed in place on the disc (one gzip member
/// inflated when asked, never the 136 MB archive in memory), then the
/// session from the logos.
pub(crate) fn boot(disc: &Path) -> Result<(Session, Arc<Archive>), String> {
    // Where the port data is looked for, and whether it is there: the
    // folder's name carries the disc's size as the console's stat gives it.
    let size = piney_data::disc_file::len(disc);
    let data = piney_data::home::image_data(disc);
    let events = data.as_ref().map(|d| d.join("EVENTS.EVS").is_file());
    println!("switch-step: disc {} size {size:?}; port data {data:?}, EVENTS.EVS there: {events:?}", disc.display());
    let mut iso = Iso::open(disc).map_err(|e| format!("{}: {e}", disc.display()))?;
    let (at, len) = iso.span("DATA/DATA.BIN").map_err(|e| format!("DATA.BIN: {e}"))?;
    let archive = Arc::new(Archive::open_image(disc, at, len).map_err(|e| format!("archive: {e}"))?);
    // A card counts as in the slot when its folder is there.
    std::fs::create_dir_all(CARD).map_err(|e| format!("{CARD}: {e}"))?;
    // Event scripts on, a card in slot 1, New Game's name entry, no logos
    // played before, no settings file.
    if Path::new(BENCH).exists() {
        bench::ops();
        bench::opening(PathBuf::from(disc), archive.clone(), 150, true);
    }
    // Every file the game reads from here on is read for drawing too, as
    // the game reads it (see the frame loop).
    piney_data::archive::NOTE_INFLATED.store(true, std::sync::atomic::Ordering::Relaxed);
    let story = std::fs::read_to_string(STORY).ok().and_then(|t| t.trim().parse::<i32>().ok());
    let session = if let Some(n) = story {
        println!("switch-step: story event {n}");
        Session::at_story_event(PathBuf::from(disc), archive.clone(), None, n)?
    } else if Path::new(FIELD).exists() {
        Session::new_game_in_field(PathBuf::from(disc), archive.clone(), Some(PathBuf::from(CARD)), 14)?
    } else if Path::new(TOWN).exists() || Path::new(PLAY_TOWN).exists() {
        Session::new_game_in_town(PathBuf::from(disc), archive.clone(), Some(PathBuf::from(CARD)))?
    } else if Path::new(OPENING).exists() {
        Session::new_game_opening(PathBuf::from(disc), archive.clone(), Some(PathBuf::from(CARD)))?
    } else {
        Session::after_logos(PathBuf::from(disc), archive.clone(), true, Some(PathBuf::from(CARD)), true, 0, None)?
    };
    let mut session = session;
    piney_game::Mode::set_rules(&mut session, &port_rules());
    Ok((session, archive))
}

/// The port's rules (piney-rules) as the Switch plays, as the Vita's: each
/// its default, and Fortune Wire at hand on (the action button on a trapped
/// chest uses a Fortune Wire from the bag first). There is no settings page
/// to change them.
pub fn port_rules() -> piney_rules::Config {
    let mut c = piney_rules::Config::default();
    c.apply_line(&piney_rules::Config::line(piney_rules::bundled::fortune_wire::ID, true))
        .expect("fortune_wire is a bundled rule");
    c
}
