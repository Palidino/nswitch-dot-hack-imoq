//! Cross saves on the Switch (piney-cloud): the memory card folder kept in
//! a secret GitHub gist, shared with the Vita, Android and PC ports
//! (docs/cross-saves.md in vita-dothack; this is the Vita's `cloud.rs`
//! with the Switch's own screens, [`crate::ui`]).
//!
//! At boot, before the game starts ([`at_boot`]), over the splash:
//! - not linked: the player is offered the link (unless they said not to
//!   be asked again); linking shows a code to type at
//!   `github.com/login/device` on a phone or PC (GitHub's device flow);
//! - linked: the card is checked against the gist and synced; when both
//!   changed since the last sync, the player picks which copy to keep;
//! - - (minus, the PS2's SELECT) held as the game starts: the cross-save
//!   menu (link, unlink, play without syncing).
//!
//! While the game runs, each save is uploaded a few seconds after the
//! game's last card write ([`uploads`]), on a low-priority thread, tried
//! again every minute after a failure. A refused token or a failed upload
//! pauses the game under a screen once ([`warn_in_game`]). The link and the
//! sync's state are in [`CLOUD`].
#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use piney_cloud::github::{self, Poll};
use piney_cloud::{Api, Choice, Cloud, Error, Step};

use crate::present;
use crate::ui::{BIG_LINE, Pressed, Ui};

unsafe extern "C" {
    fn glue_net_init() -> u32;
    fn glue_tz_offset(offset: *mut i32) -> u32;
}

/// The cross saves' own folder: `link.json` (the GitHub token, scope
/// `gist`, and the gist's id), `synced.json`, `backups/`, `no-prompt`.
pub const CLOUD: &str = "sdmc:/switch/dothack/cloud";

/// How other consoles name this one's saves.
const DEVICE: &str = "Switch";

/// Seconds after the game's last card write before the upload: a save
/// writes the slot, its sidecar and the index one after another.
const SETTLE: Duration = Duration::from_secs(3);

/// A network thread's stack (rustls's handshake).
const STACK: usize = 2 << 20;

fn cloud() -> Cloud {
    Cloud::new(CLOUD, crate::CARD, DEVICE)
}

/// The sockets, once: std's TCP and the resolver need them.
fn net() {
    static UP: std::sync::Once = std::sync::Once::new();
    UP.call_once(|| {
        // SAFETY: a plain libnx call, once.
        let rc = unsafe { glue_net_init() };
        if rc != 0 {
            println!("switch-step: cloud: sockets: {rc:#x}");
        }
    });
}

/// `msg` with OK.
fn tell(ui: &mut Ui, msg: &str) {
    ui.dialog(msg, &["OK"], || false);
}

/// `msg` with OK, gone by itself after `secs`.
fn note(ui: &mut Ui, msg: &str, secs: u64) {
    let until = Instant::now() + Duration::from_secs(secs);
    ui.dialog(msg, &["OK"], || Instant::now() >= until);
}

/// `msg` with Yes and No: true for Yes.
fn yes(ui: &mut Ui, msg: &str) -> bool {
    ui.dialog(msg, &["Yes", "No"], || false) == 1
}

/// `msg` with three buttons.
fn choose(ui: &mut Ui, msg: &str, labels: [&str; 3]) -> Pressed {
    ui.dialog(msg, &labels, || false)
}

/// `msg` (no buttons) shown while `work` runs on a thread of its own.
fn working<T: Send + 'static>(ui: &mut Ui, msg: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    let t = std::thread::Builder::new().name("cloud".into()).stack_size(STACK).spawn(move || {
        let _ = tx.send(work());
    });
    if t.is_err() {
        eprintln!("switch-step: cloud: no thread");
    }
    let mut got = None;
    ui.dialog(msg, &[], || {
        if got.is_none() {
            got = rx.try_recv().ok();
        }
        got.is_some()
    });
    got.or_else(|| rx.recv().ok()).expect("the cloud thread answers")
}

/// Before the game starts: the link offer, the menu, or the sync
/// ([module docs](self)). Never fails: the game starts after it whatever
/// happened.
pub fn at_boot() {
    let c = cloud();
    let minus = present::poll().buttons.contains(piney_input::Buttons::SELECT);
    let link = c.link();
    if link.is_none() && !minus && c.prompt_off() {
        return;
    }
    net();
    let mut ui = Ui::new();
    match link {
        None => offer(&mut ui, &c),
        Some(l) if minus => menu(&mut ui, &c, &l.login),
        Some(_) => sync(&mut ui, &c),
    }
}

const ABOUT: &str = "Cross saves keep your memory card in a secret gist on your GitHub account, so your game goes \
                     on from the Switch, Vita, Android or PC versions.";

/// Not linked: link, not now, or don't ask again.
fn offer(ui: &mut Ui, c: &Cloud) {
    let msg = format!("{ABOUT}\n\nLink a GitHub account?\n(Hold - as the game starts to come back here.)");
    match choose(ui, &msg, ["Link GitHub", "Not now", "Don't ask again"]) {
        1 => {
            c.set_prompt_off(false);
            if link_account(ui, false) {
                sync(ui, c);
            }
        }
        3 => c.set_prompt_off(true),
        _ => {}
    }
}

/// Linked, - held: sync and play, unlink, or play without syncing.
fn menu(ui: &mut Ui, c: &Cloud, login: &str) {
    let who = if login.is_empty() { String::new() } else { format!(" to {login}") };
    let msg = format!("Cross saves are linked{who}.");
    match choose(ui, &msg, ["Sync and play", "Unlink", "Play without syncing"]) {
        1 => sync(ui, c),
        2 => {
            let msg = "Unlink this Switch from GitHub? The saves here and in the gist stay as they are.\n\nTo take \
                       the app's access away on GitHub too: Settings, Applications, Authorized OAuth Apps.";
            if yes(ui, msg) {
                c.unlink();
                c.set_prompt_off(true);
                note(ui, "Unlinked.", 3);
            }
        }
        _ => {}
    }
}

/// The device flow: a code to type at github.com/login/device. True when
/// linked. `relink`: GitHub stopped taking this Switch's token; the same
/// account keeps its gist and the sync state ([`Cloud::relink`]).
fn link_account(ui: &mut Ui, relink: bool) -> bool {
    let code = match working(ui, "Asking GitHub for a code", || github::device_code(github::CLIENT_ID)) {
        Ok(code) => code,
        Err(e) => {
            tell(ui, &format!("Could not start the link: {e}.\n\nCheck the Switch's internet connection and try again."));
            return false;
        }
    };
    let page = code.verification_uri.trim_start_matches("https://").to_owned();
    let msg = format!(
        "On a phone or PC, go to\n{BIG_LINE}{page}\nand enter this code:\n{BIG_LINE}{}\n\nThis moves on by itself \
         once you have authorized it (the code lasts {} minutes).",
        code.user_code,
        code.expires_in / 60
    );
    // Poll on a thread until a token, a refusal, or Cancel.
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    {
        let stop = stop.clone();
        let mut code = code.clone();
        let _ = std::thread::Builder::new().name("cloud-link".into()).stack_size(STACK).spawn(move || {
            let until = Instant::now() + Duration::from_secs(code.expires_in);
            while !stop.load(Ordering::Relaxed) && Instant::now() < until {
                let wait = Instant::now() + Duration::from_secs(code.interval.max(5));
                while Instant::now() < wait && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));
                }
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                match github::poll(github::CLIENT_ID, &mut code) {
                    Ok(Poll::Waiting) => {}
                    // Offline for a moment: poll on.
                    Err(Error::Offline(e)) => eprintln!("switch-step: cloud: polling: {e}"),
                    Ok(Poll::Token(t)) => {
                        let _ = tx.send(Ok(t));
                        return;
                    }
                    Ok(Poll::Refused(why)) => {
                        let _ = tx.send(Err(why));
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e.to_string()));
                        return;
                    }
                }
            }
            let _ = tx.send(Err("the code ran out of time".into()));
        });
    }
    let mut got = None;
    ui.dialog(&msg, &["Cancel"], || {
        if got.is_none() {
            got = rx.try_recv().ok();
        }
        got.is_some()
    });
    stop.store(true, Ordering::Relaxed);
    let token = match got {
        Some(Ok(t)) => t,
        Some(Err(why)) => {
            tell(ui, &format!("Not linked: {why}."));
            return false;
        }
        // Cancelled.
        None => return false,
    };
    let linked = working(ui, "Linking", move || {
        let api = Api::new(token.clone());
        if relink { cloud().relink(&api, &token) } else { cloud().finish_link(&api, &token) }
    });
    match linked {
        Ok(l) => {
            println!("switch-step: cloud: linked to {}", l.login);
            note(ui, &format!("Linked to {}.", l.login), 3);
            true
        }
        Err(e) => {
            tell(ui, &format!("Not linked: {e}."));
            false
        }
    }
}

/// Checks the card against the gist and syncs it, asking about conflicts.
fn sync(ui: &mut Ui, c: &Cloud) {
    let Some(link) = c.link() else { return };
    let token = link.token.clone();
    let check = working(ui, "Checking cross saves on GitHub", move || cloud().check(&Api::new(token)));
    let check = match check {
        Ok(check) => check,
        Err(Error::Unauthorized) => {
            let msg = "GitHub no longer accepts this Switch's sign-in (it expired or was revoked), so saves made \
                       here stay on this Switch.\n\nRelink now? Your saves on GitHub are found again; nothing is lost.";
            if yes(ui, msg) {
                if link_account(ui, true) {
                    sync(ui, c);
                }
            } else {
                note(ui, "Cross saves are paused until you relink.\n(Hold - as the game starts.)", 4);
            }
            return;
        }
        Err(e) => {
            println!("switch-step: cloud: check: {e}");
            let why = if matches!(e, Error::Offline(_)) { "Is the Switch online?".to_owned() } else { short(&e.to_string()) };
            note(
                ui,
                &format!(
                    "Cross saves: could not reach GitHub. {why}\n\nPlaying with this Switch's saves; they upload \
                     once it is back online."
                ),
                5,
            );
            return;
        }
    };
    // Conflicts first, on this thread (each a screen).
    let mut answers = Vec::new();
    for v in check.conflicts() {
        let msg = piney_cloud::conflict_text(v, std::path::Path::new(crate::CARD), "this Switch", tz_offset());
        println!("switch-step: cloud: conflict: {}", msg.replace('\n', " | "));
        let a = match choose(ui, &msg, ["Use GitHub's", "Keep this Switch's", "Decide later"]) {
            1 => Choice::TakeGist,
            2 => Choice::KeepHere,
            _ => Choice::Skip,
        };
        let kept = match a {
            Choice::TakeGist => "Using GitHub's. This Switch's old saves are backed up in\nsdmc:/switch/dothack/cloud/backups/",
            Choice::KeepHere => "Keeping this Switch's. GitHub's copy stays in the gist's history.",
            Choice::Skip => "Nothing changed. You'll be asked again next start.",
        };
        note(ui, &format!("{}: {kept}", piney_cloud::title(&v.dir)), 4);
        answers.push((v.dir.clone(), a));
    }
    if check.volumes.iter().all(|v| v.step == Step::Same) {
        println!("switch-step: cloud: in sync");
        return;
    }
    let token = link.token.clone();
    let report = working(ui, "Syncing cross saves", move || {
        let mut answer = |v: &piney_cloud::Volume| answers.iter().find(|(d, _)| *d == v.dir).map_or(Choice::Skip, |a| a.1);
        cloud().apply(&Api::new(token), &check, &mut answer)
    });
    match report {
        Ok(r) => {
            let said = r.said();
            println!("switch-step: cloud: {}", if said.is_empty() { "nothing moved" } else { &said });
            if !r.downloaded.is_empty() {
                note(ui, &format!("Cross saves: {said}"), 3);
            }
        }
        Err(e) => {
            println!("switch-step: cloud: sync: {e}");
            note(ui, &format!("Cross saves: {e}.\n\nThey will sync next time."), 5);
        }
    }
}

/// A problem the game is paused to show ([`warn_in_game`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warn {
    /// GitHub turned the token down: relink.
    Relink,
    /// The upload failed (no connection, or GitHub's answer).
    Failed(String),
}

/// The warning waiting for the drawing thread ([`take_warning`]).
static WARNING: Mutex<Option<Warn>> = Mutex::new(None);

/// The player said not to be warned again until the next start.
static QUIET: AtomicBool = AtomicBool::new(false);

/// A failed upload was warned about: not again until one goes through.
static FAILED_TOLD: AtomicBool = AtomicBool::new(false);

/// When there, a warning is shown 20 s into the game ([`uploads`]): its
/// text `relink` or `offline`.
const TEST_WARNING: &str = "sdmc:/switch/dothack/cloudwarn";

/// Seconds between tries after a failed upload (back online, it goes up by
/// itself).
const RETRY: Duration = Duration::from_secs(60);

fn warn(w: Warn) {
    if !QUIET.load(Ordering::Relaxed) {
        *WARNING.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
    }
}

/// A warning to show, if any (the drawing thread pauses the game for it).
pub fn take_warning() -> Option<Warn> {
    WARNING.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// `e` cut short for a screen.
fn short(e: &str) -> String {
    if e.len() <= 70 {
        return e.to_owned();
    }
    let mut end = 67;
    while !e.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &e[..end])
}

/// The console's time zone, in seconds from UTC.
fn tz_offset() -> Option<i64> {
    let mut offset = 0i32;
    // SAFETY: writes one s32.
    let rc = unsafe { glue_tz_offset(&mut offset) };
    (rc == 0).then_some(i64::from(offset))
}

/// While the game is paused (the drawing thread holds its frames, the sound
/// silent, `picture`, the game's last frame as raw RGB, under the screen):
/// what went wrong, and for a refused token, relinking.
pub fn warn_in_game(w: Warn, picture: Vec<u8>) {
    let mut ui = Ui::over(Some(picture.clone()));
    match w {
        Warn::Relink => {
            let msg = "Cross saves: GitHub no longer accepts this Switch's sign-in (it expired or was revoked), so \
                       your last save is only on this Switch.\n\nThe game is paused. Relink now?\n(No: no more \
                       warnings until the game restarts.)";
            if yes(&mut ui, msg) {
                net();
                if link_account(&mut ui, true) {
                    let report = working(&mut ui, "Uploading your saves", || match cloud().link() {
                        Some(l) => cloud().push(&Api::new(l.token)),
                        None => Err(Error::Other("not linked".into())),
                    });
                    match report {
                        Ok(r) => {
                            println!("switch-step: cloud: relinked; {}", r.said());
                            note(&mut ui, "Relinked. Your saves are up to date on GitHub.", 3);
                        }
                        Err(e) => tell(
                            &mut ui,
                            &format!(
                                "Relinked, but the upload failed: {}.\n\nIt is tried again after your next save.",
                                short(&e.to_string())
                            ),
                        ),
                    }
                }
            } else {
                QUIET.store(true, Ordering::Relaxed);
            }
        }
        Warn::Failed(why) => {
            let msg = format!(
                "Cross saves: your last save could not reach GitHub ({why}). It is kept on this Switch.\n\nThe \
                 game is paused. Try again now?\n(No: it keeps trying every minute, with no more warnings until \
                 the game restarts.)"
            );
            if yes(&mut ui, &msg) {
                net();
                let report = working(&mut ui, "Uploading your saves", || match cloud().link() {
                    Some(l) => cloud().push(&Api::new(l.token)),
                    None => Err(Error::Other("not linked".into())),
                });
                match report {
                    Ok(r) => {
                        FAILED_TOLD.store(false, Ordering::Relaxed);
                        println!("switch-step: cloud: tried again; {}", r.said());
                        note(&mut ui, "Uploaded. Your saves are up to date on GitHub.", 3);
                    }
                    Err(Error::Unauthorized) => {
                        drop(ui);
                        warn_in_game(Warn::Relink, picture);
                        return;
                    }
                    Err(e) => tell(
                        &mut ui,
                        &format!(
                            "Still could not reach GitHub ({}).\n\nIt keeps trying every minute while you play.",
                            short(&e.to_string())
                        ),
                    ),
                }
            } else {
                QUIET.store(true, Ordering::Relaxed);
            }
        }
    }
}

/// While the game runs: uploads each save [`SETTLE`] after the game's last
/// card write, when linked; after a failed upload, tries again every
/// [`RETRY`]. A refused token or a failure is shown in the game once
/// ([`take_warning`]). Downloads and conflicts wait for the next boot.
pub fn uploads() {
    // A test of the warnings: with `cloudwarn` (its text `relink` or
    // `offline`), that warning 20 s into the game.
    if let Ok(kind) = std::fs::read_to_string(TEST_WARNING) {
        let _ = std::thread::Builder::new().name("cloud-test".into()).stack_size(64 << 10).spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            warn(if kind.trim() == "relink" { Warn::Relink } else { Warn::Failed("no connection?".into()) });
        });
    }
    let _ = std::thread::Builder::new().name("cloud-uploads".into()).stack_size(STACK).spawn(|| {
        // The mixer's core, below everything else's priority: the uploads
        // wait on the network and take only spare time.
        crate::horizon::pin_current(1, 0b111, 0x3B);
        let writes = || piney_desktop::card::WRITES.load(Ordering::Relaxed);
        let mut seen = writes();
        let mut since: Option<Instant> = None;
        let mut retry: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now = writes();
            if now != seen {
                seen = now;
                since = Some(Instant::now());
                continue;
            }
            let saved = since.is_some_and(|t| t.elapsed() >= SETTLE);
            let again = retry.is_some_and(|t| t.elapsed() >= RETRY);
            if !saved && !again {
                continue;
            }
            if saved {
                since = None;
            }
            retry = None;
            let c = cloud();
            let Some(l) = c.link() else { continue };
            net();
            let t = Instant::now();
            match c.push(&Api::new(l.token)) {
                Ok(r) => {
                    FAILED_TOLD.store(false, Ordering::Relaxed);
                    if r.uploaded.is_empty() {
                        println!("switch-step: cloud: saved; nothing to upload");
                    } else {
                        println!("switch-step: cloud: {} ({:.1} s)", r.said(), t.elapsed().as_secs_f64());
                    }
                }
                // Not tried again until relinked.
                Err(Error::Unauthorized) => {
                    println!("switch-step: cloud: upload: GitHub refused the token");
                    if saved {
                        warn(Warn::Relink);
                    }
                }
                Err(e) => {
                    println!("switch-step: cloud: upload: {e}");
                    retry = Some(Instant::now());
                    if !FAILED_TOLD.swap(true, Ordering::Relaxed) {
                        let why = if matches!(e, Error::Offline(_)) { "no connection?".to_owned() } else { short(&e.to_string()) };
                        warn(Warn::Failed(why));
                    }
                }
            }
        }
    });
}
