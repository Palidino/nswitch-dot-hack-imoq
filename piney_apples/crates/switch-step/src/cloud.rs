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
//! game's last card write ([`uploads`]), on a low-priority thread. The
//! link and the sync's state are in [`CLOUD`].
#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use piney_cloud::github::{self, Poll};
use piney_cloud::{Api, Choice, Cloud, Error, Step};

use crate::present;
use crate::ui::{BIG_LINE, Pressed, Ui};

unsafe extern "C" {
    fn glue_net_init() -> u32;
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
            if link_account(ui) {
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
/// linked.
fn link_account(ui: &mut Ui) -> bool {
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
    match working(ui, "Linking", move || cloud().finish_link(&Api::new(token.clone()), &token)) {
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
            let msg = "GitHub no longer accepts this Switch's link (its access may have been taken away).\n\nLink \
                       again?";
            if yes(ui, msg) {
                c.unlink();
                if link_account(ui) {
                    sync(ui, c);
                }
            }
            return;
        }
        Err(e) => {
            println!("switch-step: cloud: check: {e}");
            note(ui, &format!("Cross saves: {e}.\n\nThe saves on this Switch are used as they are."), 5);
            return;
        }
    };
    // Conflicts first, on this thread (each a screen).
    let mut answers = Vec::new();
    for v in check.conflicts() {
        let theirs = v.remote.as_ref().map_or(String::new(), |r| format!("\n\nGitHub's copy: {}.", r.describe()));
        let msg = format!(
            "Your {} saves changed both on this Switch and on GitHub since they last synced.{theirs}\n\nKeep \
             which? The other is kept too: GitHub's in the gist's history, this Switch's in a backup.",
            piney_cloud::title(&v.dir)
        );
        let a = match choose(ui, &msg, ["Use GitHub's", "Keep this Switch's", "Decide later"]) {
            1 => Choice::TakeGist,
            2 => Choice::KeepHere,
            _ => Choice::Skip,
        };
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

/// While the game runs: uploads each save [`SETTLE`] after the game's last
/// card write, when linked. Downloads and conflicts wait for the next boot.
pub fn uploads() {
    let _ = std::thread::Builder::new().name("cloud-uploads".into()).stack_size(STACK).spawn(|| {
        // The mixer's core, below everything else's priority: the uploads
        // wait on the network and take only spare time.
        crate::horizon::pin_current(1, 0b111, 0x3B);
        let writes = || piney_desktop::card::WRITES.load(Ordering::Relaxed);
        let mut seen = writes();
        let mut since: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now = writes();
            if now != seen {
                seen = now;
                since = Some(Instant::now());
                continue;
            }
            if since.is_some_and(|t| t.elapsed() >= SETTLE) {
                since = None;
                let c = cloud();
                let Some(l) = c.link() else { continue };
                net();
                let t = Instant::now();
                match c.push(&Api::new(l.token)) {
                    Ok(r) if r.uploaded.is_empty() => println!("switch-step: cloud: saved; nothing to upload"),
                    Ok(r) => println!("switch-step: cloud: {} ({:.1} s)", r.said(), t.elapsed().as_secs_f64()),
                    // Tried again after the next save, or at the next boot.
                    Err(e) => println!("switch-step: cloud: upload: {e}"),
                }
            }
        }
    });
}
