//! Big allocations on the Vita's path, found on a PC: a story event's start
//! (`Session::at_story_event`) played with its survey pads (piney-game
//! `story_survey`, `PINEY_SURVEY_PADS`), stepped with vita-step's step
//! switches, each frame through the Vita's batch and its sound routed to a
//! headless `piney_audio::Audio` and rendered, as vita-step does. Every
//! allocation of at least `BIG` bytes (default 4 MB) prints its size, the
//! frame and a backtrace: on the Vita's 192 MB heap, fragmented, such a
//! block can fail with plenty free in all.
//!
//! `SLOW_MS=x` prints each step over x ms with the profile's scopes;
//! `ALPHA_STATS=1` counts the model draws by state every 300 frames (whole
//! or a `soft::batch::Split` part, alpha test, blend). The frame digests
//! leave out shadow meshes' buffer keys (`VolumeMesh::key`), a count of the
//! meshes made.
//!
//! PINEY_HOME=DIR cargo run -p vita-step --example alloc_probe --release -- DISC.iso STORY PADS [FRAMES]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use piney_data::archive::Archive;
use piney_data::iso::Iso;
use piney_game::{Mode, Session};
use piney_input::{Buttons, Pad, Raw};

static BIG: AtomicUsize = AtomicUsize::new(4 << 20);
/// Bytes live now, and the most since the last line.
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static BATCH_US: AtomicUsize = AtomicUsize::new(0);
static PEAK_DUMP: AtomicUsize = AtomicUsize::new(0);

fn grew(n: usize) {
    let live = LIVE.fetch_add(n, Relaxed) + n;
    PEAK.fetch_max(live, Relaxed);
    // PEAK_DUMP=MB: what is held the first time the heap passes MB.
    static DUMPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let mb = PEAK_DUMP.load(Relaxed);
    if mb > 0 && !REPORTING.with(Cell::get) && !DUMPED.load(Relaxed) {
        if live > mb << 20
            && !DUMPED.swap(true, Relaxed)
        {
            println!("held at {:.1} MB, frame {}:", live as f64 / 1048576.0, FRAME.load(Relaxed));
            dump_held();
        }
    }
}
static FRAME: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// Inside the report: its own allocations are not reported.
    static REPORTING: Cell<bool> = const { Cell::new(false) };
}

/// Blocks of at least 1 MB alive, by address: size and where made.
static HELD: std::sync::Mutex<Option<std::collections::HashMap<usize, (usize, String)>>> = std::sync::Mutex::new(None);
const HELD_MIN: usize = 1 << 20;

fn held(p: *mut u8, size: usize) {
    if size < HELD_MIN || REPORTING.with(Cell::get) || p.is_null() {
        return;
    }
    REPORTING.with(|r| r.set(true));
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    let at: Vec<&str> = bt
        .lines()
        .filter(|l| (l.contains("piney") || l.contains("vita_step")) && !l.contains("alloc_probe"))
        .map(str::trim)
        .take(4)
        .collect();
    HELD.lock().unwrap().get_or_insert_with(Default::default).insert(p as usize, (size, at.join(" < ")));
    REPORTING.with(|r| r.set(false));
}

fn freed(p: *mut u8, size: usize) {
    if size < HELD_MIN || REPORTING.with(Cell::get) {
        return;
    }
    REPORTING.with(|r| r.set(true));
    if let Some(m) = HELD.lock().unwrap().as_mut() {
        m.remove(&(p as usize));
    }
    REPORTING.with(|r| r.set(false));
}

/// The held blocks, summed by where made.
fn dump_held() {
    REPORTING.with(|r| r.set(true));
    let mut by: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
    if let Some(m) = HELD.lock().unwrap().as_ref() {
        for (size, at) in m.values() {
            let e = by.entry(at.clone()).or_default();
            e.0 += size;
            e.1 += 1;
        }
    }
    let mut v: Vec<_> = by.into_iter().collect();
    v.sort_by_key(|(_, (b, _))| std::cmp::Reverse(*b));
    for (at, (b, n)) in v.iter().take(25) {
        println!("  {:7.1} MB in {n:4}: {at}", *b as f64 / 1048576.0);
    }
    REPORTING.with(|r| r.set(false));
}

struct Watch;

// SAFETY: System's allocator, with a report on the side.
unsafe impl GlobalAlloc for Watch {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        report(l.size());
        grew(l.size());
        // SAFETY: as the caller's.
        let p = unsafe { System.alloc(l) };
        held(p, l.size());
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        report(l.size());
        grew(l.size());
        // SAFETY: as the caller's.
        let p = unsafe { System.alloc_zeroed(l) };
        held(p, l.size());
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        freed(p, l.size());
        // SAFETY: as the caller's.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if n > l.size() {
            report(n);
            // Held twice while the bytes move.
            grew(n);
            LIVE.fetch_sub(l.size(), Relaxed);
        } else {
            LIVE.fetch_sub(l.size() - n, Relaxed);
        }
        freed(p, l.size());
        // SAFETY: as the caller's.
        let q = unsafe { System.realloc(p, l, n) };
        held(q, n);
        q
    }
}

#[global_allocator]
static GLOBAL: Watch = Watch;

fn report(size: usize) {
    if size < BIG.load(Relaxed) || REPORTING.with(Cell::get) {
        return;
    }
    REPORTING.with(|r| r.set(true));
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    // The frames of our own code, not std's or the allocator's.
    let ours: Vec<&str> = bt
        .lines()
        .filter(|l| l.contains("piney") || l.contains("vita_step") || l.contains("alloc_probe"))
        .filter(|l| !l.contains("alloc_probe::report") && !l.contains("GlobalAlloc"))
        .take(14)
        .collect();
    eprintln!("BIG {size} bytes ({:.1} MB) at frame {}:\n{}\n", size as f64 / 1048576.0, FRAME.load(Relaxed), ours.join("\n"));
    REPORTING.with(|r| r.set(false));
}

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: alloc_probe DISC.iso STORY PADS [FRAMES]";
    let disc = PathBuf::from(args.next().expect(usage));
    let story: i32 = args.next().and_then(|n| n.parse().ok()).expect(usage);
    let pads_file = PathBuf::from(args.next().expect(usage));
    let frames: u64 = args.next().map_or(u64::MAX, |n| n.parse().expect(usage));
    if let Some(b) = std::env::var("BIG").ok().and_then(|v| v.parse().ok()) {
        BIG.store(b, Relaxed);
    }
    piney_build::image_data(&disc).unwrap_or_else(|e| panic!("port data: {e}"));
    {
        use std::sync::atomic::Ordering::Relaxed;
        piney_desktop::SHADOWS_DRAWN.store(false, Relaxed);
        piney_desktop::GPU_SHADOWS.store(true, Relaxed);
        piney_desktop::FRAME_TEXTURES_DRAWN.store(false, Relaxed);
        piney_desktop::EXACT_DRAW_MATRICES.store(false, Relaxed);
    }
    let mut iso = Iso::open(&disc).unwrap_or_else(|e| panic!("{}: {e}", disc.display()));
    let (at, len) = iso.span("DATA/DATA.BIN").expect("DATA.BIN");
    let archive = Arc::new(Archive::open_image(&disc, at, len).expect("archive"));
    // Kept where the stream hook can reach it (vita-step's drawing thread
    // lets go of the old stream as the game starts the next).
    thread_local! {
        static ASSETS: std::cell::RefCell<Option<piney_desktop::soft::Assets>> = const { std::cell::RefCell::new(None) };
    }
    ASSETS.with(|a| *a.borrow_mut() = Some(piney_desktop::soft::Assets::new(archive.clone())));
    let _ = piney_game::BEFORE_STREAM_LOAD.set(Box::new(|| {
        ASSETS.with(|a| {
            if let Some(a) = a.borrow_mut().as_mut() {
                a.set_overlay(None);
            }
        });
    }));
    // vita-step's preload: each file the game inflates read for drawing too.
    piney_data::archive::NOTE_INFLATED.store(true, Relaxed);
    let mut session = Session::at_story_event(disc.clone(), archive, None, story).unwrap_or_else(|e| panic!("{e}"));
    let audio = piney_audio::Audio::headless(&disc).unwrap_or_else(|e| panic!("audio: {e}"));
    audio.set_streamed(true);
    let pads: Vec<Raw> = std::fs::read_to_string(&pads_file)
        .expect("pads")
        .lines()
        .filter_map(|l| {
            let v: Vec<u32> = l.split_whitespace().filter_map(|w| w.parse().ok()).collect();
            let &[b, a, lx, ly, rx, ry] = v.as_slice() else { return None };
            Some(Raw { buttons: Buttons(b), analog: a != 0, lx: lx as u8, ly: ly as u8, rx: rx as u8, ry: ry as u8, ..Raw::default() })
        })
        .collect();
    let mut pad = Pad::default();
    let mut pcm = vec![0i16; 1600];
    let mut digest = std::collections::hash_map::DefaultHasher::new();
    PEAK_DUMP.store(std::env::var("PEAK_DUMP").ok().and_then(|v| v.parse().ok()).unwrap_or(0), Relaxed);
    for (n, raw) in pads.iter().enumerate().take(frames.min(pads.len() as u64) as usize) {
        FRAME.store(n as u64, Relaxed);
        if n % 300 == 0 {
            println!("batch {:.2} ms a frame", BATCH_US.swap(0, Relaxed) as f64 / 300e3);
            println!("digest at {n}: {:016x}", std::hash::Hasher::finish(&digest));
            let mb = |b: usize| b as f64 / 1048576.0;
            println!(
                "frame {n}: live {:.1} MB, peak {:.1} MB since the last line | {}",
                mb(LIVE.load(Relaxed)),
                mb(PEAK.swap(LIVE.load(Relaxed), Relaxed)),
                session.title()
            );
            if std::env::var("HELD_AT").ok().and_then(|v| v.parse::<usize>().ok()).is_some_and(|h| h == n) {
                dump_held();
            }
        }
        if (5200..5226).contains(&n) && std::env::var_os("TRACE").is_some() {
            let a = session.archive().map(|a| std::sync::Arc::as_ptr(&a) as usize);
            println!("trace {n}: live {:.1} MB, overlay {a:x?} | {}", LIVE.load(Relaxed) as f64 / 1048576.0, session.title());
        }
        pad.read(raw);
        let wide = if session.in_area() { 83.0f32 } else { 0.0 };
        piney_desktop::HUD_WIDE.store(wide.to_bits(), Relaxed);
        // SLOW_MS=x: each step over x ms, with the profile's scopes.
        let slow = std::env::var("SLOW_MS").ok().and_then(|v| v.parse::<f64>().ok());
        piney_data::prof::ON.store(slow.is_some(), std::sync::atomic::Ordering::Relaxed);
        let (p0, t0) = (piney_data::prof::snapshot(), std::time::Instant::now());
        let frame = session.step(&pad);
        if let Some(ms) = slow {
            let took = t0.elapsed().as_secs_f64() * 1e3;
            if took > ms {
                println!(
                    "step {n} {took:.1} ms: {} | {}",
                    piney_data::prof::between(&p0, &piney_data::prof::snapshot(), 0.05),
                    session.title()
                );
            }
        }
        {
            // Every frame's contents, hashed as Debug prints them.
            struct H<'a>(&'a mut std::collections::hash_map::DefaultHasher);
            impl std::fmt::Write for H<'_> {
                fn write_str(&mut self, s: &str) -> std::fmt::Result {
                    std::hash::Hasher::write(self.0, s.as_bytes());
                    Ok(())
                }
            }
            // Shadow meshes' buffer keys (`VolumeMesh::key`) count the
            // meshes made, files read again included: left out.
            let text = format!("{frame:?}");
            let mut rest = text.as_str();
            while let Some(i) = rest.find("VolumeMesh { key: ") {
                let (head, tail) = rest.split_at(i + "VolumeMesh { key: ".len());
                let _ = std::fmt::Write::write_str(&mut H(&mut digest), head);
                rest = tail.trim_start_matches(|c: char| c.is_ascii_digit());
            }
            let _ = std::fmt::Write::write_str(&mut H(&mut digest), rest);
        }
        // As vita-step's drawing thread: the stream's archive, the caches
        // trimmed, then the files the step read made ready to draw.
        ASSETS.with(|a| {
            let mut a = a.borrow_mut();
            let assets = a.as_mut().unwrap();
            assets.set_overlay(session.archive());
            assets.trim(96, 384);
            for stem in piney_data::archive::take_inflated() {
                if assets.preload(&stem) {
                    let _ = piney_desktop::soft::batch::file_meshes(assets, &stem);
                    let _ = piney_desktop::soft::batch::file_textures(assets, &stem);
                }
            }
            let t = std::time::Instant::now();
            let b = piney_desktop::soft::batch::batch_with(&frame, assets, true);
            if std::env::var_os("BATCH_STATS").is_some() && n % 300 == 150 {
                println!(
                    "batch at {n}: {} cpu verts, {} draws, {} gpu meshes, {} skipped, convert {:.2} ms, to-gl {:.2} ms",
                    b.verts.len(),
                    b.draws.len(),
                    b.meshes.len(),
                    b.skipped,
                    b.convert_time.as_secs_f64() * 1e3,
                    b.to_gl_time.as_secs_f64() * 1e3
                );
            }
            if std::env::var_os("ALPHA_STATS").is_some() && n % 300 == 150 {
                let mut kinds = std::collections::BTreeMap::<String, (u32, usize)>::new();
                for d in b.draws.iter().filter(|d| d.mesh.is_some()) {
                    let s = &d.state;
                    let k = format!(
                        "{} test {:?} blend {} zwrite {} ztest {:?} tex {}",
                        if d.count > 0 { if d.first == 0 { "OPAQUE PART" } else { "rest part" } } else { "whole" },
                        s.alpha_test,
                        s.blend.map_or("off".to_string(), |b| format!("{:?}/{:?}", b.src, b.dst)),
                        s.z_write,
                        s.z_test,
                        s.tex.is_some()
                    );
                    let e = kinds.entry(k).or_default();
                    e.0 += 1;
                    e.1 += d.count / 3;
                }
                println!("alpha at {n}:");
                for (k, (c, t)) in kinds {
                    println!("  {c:4} draws {t:6} tris (of split parts) {k}");
                }
            }
            drop(b);
            BATCH_US.fetch_add(t.elapsed().as_micros() as usize, Relaxed);
        });
        piney_game::handle(session.take_events(), Some(&audio));
        audio.frame();
        audio.render(&mut pcm);
    }
    println!("end: {}", session.title());
}
