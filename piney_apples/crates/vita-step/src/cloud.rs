//! Cross saves on the Vita (piney-cloud): the memory card folder kept in a
//! secret GitHub gist, shared with the Switch, Android and PC ports.
//!
//! At boot, before the game starts ([`at_boot`]), over the splash, with
//! the Vita's own message dialogs:
//! - not linked: the player is offered the link (unless they said not to
//!   be asked again); linking shows a code to type at
//!   `github.com/login/device` on a phone or PC (GitHub's device flow);
//! - linked: the card is checked against the gist and synced; when both
//!   changed since the last sync, the player picks which copy to keep;
//! - SELECT held as the game starts: the cross-save menu (link, unlink,
//!   play without syncing).
//!
//! While the game runs, each save is uploaded a few seconds after the
//! game's last card write ([`uploads`]), on a low-priority thread of the
//! mixer's core. The link and the sync's state are in [`CLOUD`].
#![allow(unsafe_code)]

use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use piney_cloud::github::{self, Poll};
use piney_cloud::{Api, Choice, Cloud, Error, Step};

use crate::present;

unsafe extern "C" {
    fn vita_step_dialog_open(msg: *const i8, ty: i32, b1: *const i8, b2: *const i8, b3: *const i8) -> i32;
    fn vita_step_dialog_status() -> i32;
    fn vita_step_dialog_end() -> i32;
    fn vita_step_dialog_close();
}

/// The cross saves' own folder: `link.json` (the GitHub token, scope
/// `gist`, and the gist's id), `synced.json`, `backups/`, `no-prompt`.
pub const CLOUD: &str = "ux0:data/dothack/cloud";

/// How other consoles name this one's saves.
const DEVICE: &str = "PS Vita";

/// Seconds after the game's last card write before the upload: a save
/// writes the slot, its sidecar and the index one after another.
const SETTLE: Duration = Duration::from_secs(3);

fn cloud() -> Cloud {
    Cloud::new(CLOUD, crate::CARD, DEVICE)
}

/// `SceMsgDialogButtonType`.
#[derive(Clone, Copy)]
enum Buttons {
    Ok = 0,
    YesNo = 1,
    None = 2,
    Cancel = 4,
    Three = 5,
}

/// The button a dialog ended with: 1 (OK, Yes, the first of three), 2 (No,
/// the second), 3 (the third), 0 (none: closed, or Cancel).
type Pressed = i32;

/// Shows `msg` and waits, drawing the splash under it, until a button is
/// pressed, or `done` says to close it (checked a frame at a time).
fn dialog(msg: &str, buttons: Buttons, labels: [&str; 3], mut done: impl FnMut() -> bool) -> Pressed {
    let c = |s: &str| CString::new(s.replace('\0', "")).unwrap_or_default();
    let (m, l) = (c(msg), labels.map(c));
    // SAFETY: the strings are copied by the shim before it returns.
    let r = unsafe { vita_step_dialog_open(m.as_ptr(), buttons as i32, l[0].as_ptr(), l[1].as_ptr(), l[2].as_ptr()) };
    if r < 0 {
        eprintln!("vita-step: cloud: message dialog: {r:#x}");
        return 0;
    }
    let mut closing = false;
    loop {
        present::dialog_frame();
        // SAFETY: the dialog opened above is the only one.
        let status = unsafe { vita_step_dialog_status() };
        if status == 2 {
            // SAFETY: as above; finished.
            return unsafe { vita_step_dialog_end() };
        }
        if !closing && done() {
            closing = true;
            // SAFETY: as above.
            unsafe { vita_step_dialog_close() };
        }
    }
}

/// `msg` with OK.
fn tell(msg: &str) {
    dialog(msg, Buttons::Ok, ["", "", ""], || false);
}

/// `msg` with OK, gone by itself after `secs`.
fn note(msg: &str, secs: u64) {
    let until = Instant::now() + Duration::from_secs(secs);
    dialog(msg, Buttons::Ok, ["", "", ""], || Instant::now() >= until);
}

/// `msg` with three buttons.
fn choose(msg: &str, labels: [&str; 3]) -> Pressed {
    dialog(msg, Buttons::Three, labels, || false)
}

/// `msg` (no buttons) shown while `work` runs on a thread of its own.
fn working<T: Send + 'static>(msg: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    let t = std::thread::Builder::new().name("cloud".into()).stack_size(1 << 20).spawn(move || {
        let _ = tx.send(work());
    });
    if t.is_err() {
        eprintln!("vita-step: cloud: no thread");
    }
    let mut got = None;
    dialog(msg, Buttons::None, ["", "", ""], || {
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
    let select = present::poll().buttons.contains(piney_input::Buttons::SELECT);
    match c.link() {
        None if select || !c.prompt_off() => offer(&c),
        None => {}
        Some(l) if select => menu(&c, &l.login),
        Some(_) => sync(&c),
    }
    present::splash_done();
}

const ABOUT: &str = "Cross saves keep your memory card in a secret gist on your GitHub account, so your game goes \
                     on from the Vita, Switch, Android or PC versions.";

/// Not linked: link, not now, or don't ask again.
fn offer(c: &Cloud) {
    let msg = format!("{ABOUT}\n\nLink a GitHub account?\n(Hold SELECT as the game starts to come back here.)");
    match choose(&msg, ["Link GitHub", "Not now", "Don't ask again"]) {
        1 => {
            c.set_prompt_off(false);
            if link_account() {
                sync(c);
            }
        }
        3 => c.set_prompt_off(true),
        _ => {}
    }
}

/// Linked, SELECT held: sync and play, unlink, or play without syncing.
fn menu(c: &Cloud, login: &str) {
    let who = if login.is_empty() { String::new() } else { format!(" to {login}") };
    let msg = format!("Cross saves are linked{who}.");
    match choose(&msg, ["Sync and play", "Unlink", "Play without syncing"]) {
        1 => sync(c),
        2 => {
            let msg = "Unlink this Vita from GitHub? The saves here and in the gist stay as they are.\n\nTo take \
                       the app's access away on GitHub too: Settings, Applications, Authorized OAuth Apps.";
            if dialog(msg, Buttons::YesNo, ["", "", ""], || false) == 1 {
                c.unlink();
                c.set_prompt_off(true);
                note("Unlinked.", 3);
            }
        }
        _ => {}
    }
}

/// The device flow: a code to type at github.com/login/device. True when
/// linked.
fn link_account() -> bool {
    let code = match working("Asking GitHub for a code...", || github::device_code(github::CLIENT_ID)) {
        Ok(code) => code,
        Err(e) => {
            tell(&format!("Could not start the link: {e}.\n\nCheck the Vita's Wi-Fi and try again."));
            return false;
        }
    };
    let page = code.verification_uri.trim_start_matches("https://").to_owned();
    let msg = format!(
        "On a phone or PC, go to\n{page}\nand enter this code:\n\n{}\n\nThis moves on by itself once you have \
         authorized it (the code lasts {} minutes).",
        code.user_code,
        code.expires_in / 60
    );
    // Poll on a thread until a token, a refusal, or Cancel.
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    {
        let stop = stop.clone();
        let mut code = code.clone();
        let _ = std::thread::Builder::new().name("cloud-link".into()).stack_size(1 << 20).spawn(move || {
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
                    Err(Error::Offline(e)) => eprintln!("vita-step: cloud: polling: {e}"),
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
    dialog(&msg, Buttons::Cancel, ["", "", ""], || {
        if got.is_none() {
            got = rx.try_recv().ok();
        }
        got.is_some()
    });
    stop.store(true, Ordering::Relaxed);
    let token = match got {
        Some(Ok(t)) => t,
        Some(Err(why)) => {
            tell(&format!("Not linked: {why}."));
            return false;
        }
        // Cancelled.
        None => return false,
    };
    match working("Linking...", move || cloud().finish_link(&Api::new(token.clone()), &token)) {
        Ok(l) => {
            println!("vita-step: cloud: linked to {}", l.login);
            note(&format!("Linked to {}.", l.login), 3);
            true
        }
        Err(e) => {
            tell(&format!("Not linked: {e}."));
            false
        }
    }
}

/// Checks the card against the gist and syncs it, asking about conflicts.
fn sync(c: &Cloud) {
    let Some(link) = c.link() else { return };
    let token = link.token.clone();
    let check = working("Checking cross saves on GitHub...", move || cloud().check(&Api::new(token)));
    let check = match check {
        Ok(check) => check,
        Err(Error::Unauthorized) => {
            let msg = "GitHub no longer accepts this Vita's link (its access may have been taken away).\n\nLink \
                       again?";
            if dialog(msg, Buttons::YesNo, ["", "", ""], || false) == 1 {
                c.unlink();
                if link_account() {
                    sync(c);
                }
            }
            return;
        }
        Err(e) => {
            println!("vita-step: cloud: check: {e}");
            note(&format!("Cross saves: {e}.\n\nThe saves on this Vita are used as they are."), 5);
            return;
        }
    };
    // Conflicts first, on this thread (each a dialog).
    let mut answers = Vec::new();
    for v in check.conflicts() {
        let theirs = v.remote.as_ref().map_or(String::new(), |r| format!("\n\nGitHub's copy: {}.", r.describe()));
        let msg = format!(
            "Your {} saves changed both on this Vita and on GitHub since they last synced.{theirs}\n\nKeep which? \
             The other is kept too: GitHub's in the gist's history, this Vita's in a backup.",
            piney_cloud::title(&v.dir)
        );
        let a = match choose(&msg, ["Use GitHub's", "Keep this Vita's", "Decide later"]) {
            1 => Choice::TakeGist,
            2 => Choice::KeepHere,
            _ => Choice::Skip,
        };
        answers.push((v.dir.clone(), a));
    }
    if check.volumes.iter().all(|v| v.step == Step::Same) {
        println!("vita-step: cloud: in sync");
        return;
    }
    let token = link.token.clone();
    let report = working("Syncing cross saves...", move || {
        let mut answer = |v: &piney_cloud::Volume| answers.iter().find(|(d, _)| *d == v.dir).map_or(Choice::Skip, |a| a.1);
        cloud().apply(&Api::new(token), &check, &mut answer)
    });
    match report {
        Ok(r) => {
            let said = r.said();
            println!("vita-step: cloud: {}", if said.is_empty() { "nothing moved" } else { &said });
            if !r.downloaded.is_empty() {
                note(&format!("Cross saves: {said}"), 3);
            }
        }
        Err(e) => {
            println!("vita-step: cloud: sync: {e}");
            note(&format!("Cross saves: {e}.\n\nThey will sync next time."), 5);
        }
    }
}

/// While the game runs: uploads each save [`SETTLE`] after the game's last
/// card write, when linked. Downloads and conflicts wait for the next boot.
pub fn uploads() {
    let _ = std::thread::Builder::new().name("cloud-uploads".into()).stack_size(1 << 20).spawn(|| {
        crate::sound::background();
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
                let t = Instant::now();
                match c.push(&Api::new(l.token)) {
                    Ok(r) if r.uploaded.is_empty() => println!("vita-step: cloud: saved; nothing to upload"),
                    Ok(r) => println!("vita-step: cloud: {} ({:.1} s)", r.said(), t.elapsed().as_secs_f64()),
                    // Tried again after the next save, or at the next boot.
                    Err(e) => println!("vita-step: cloud: upload: {e}"),
                }
            }
        }
    });
}
