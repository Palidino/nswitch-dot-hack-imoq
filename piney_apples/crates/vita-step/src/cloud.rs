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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use piney_cloud::github::{self, Poll};
use piney_cloud::{Api, Choice, Cloud, Error, Step};

use crate::dialog::{Buttons, choose, dialog, note, tell, working};
use crate::present;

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
}

const ABOUT: &str = "Cross saves keep your memory card in a secret gist on your GitHub account, so your game goes \
                     on from the Vita, Switch, Android or PC versions.";

/// Not linked: link, not now, or don't ask again.
fn offer(c: &Cloud) {
    let msg = format!("{ABOUT}\n\nLink a GitHub account?\n(Hold SELECT as the game starts to come back here.)");
    match choose(&msg, ["Link GitHub", "Not now", "Don't ask again"]) {
        1 => {
            c.set_prompt_off(false);
            if link_account(false) {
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
/// linked. `relink`: GitHub stopped taking this Vita's token; the same
/// account keeps its gist and the sync state ([`Cloud::relink`]).
fn link_account(relink: bool) -> bool {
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
    let linked = working("Linking...", move || {
        let api = Api::new(token.clone());
        if relink { cloud().relink(&api, &token) } else { cloud().finish_link(&api, &token) }
    });
    match linked {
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
            let msg = "GitHub no longer accepts this Vita's sign-in (it expired or was revoked), so saves made \
                       here stay on this Vita.\n\nRelink now? Your saves on GitHub are found again; nothing is lost.";
            if dialog(msg, Buttons::YesNo, ["", "", ""], || false) == 1 {
                if link_account(true) {
                    sync(c);
                }
            } else {
                note("Cross saves are paused until you relink.\n(Hold SELECT as the game starts.)", 4);
            }
            return;
        }
        Err(e) => {
            println!("vita-step: cloud: check: {e}");
            let why = if matches!(e, Error::Offline(_)) { "Is the Vita online?".to_owned() } else { short(&e.to_string()) };
            note(&format!("Cross saves: could not reach GitHub. {why}\n\nPlaying with this Vita's saves; they upload \
                           once it is back online."), 5);
            return;
        }
    };
    // Conflicts first, on this thread (each a dialog).
    let mut answers = Vec::new();
    for v in check.conflicts() {
        let msg = piney_cloud::conflict_text(v, std::path::Path::new(crate::CARD), "this Vita", tz_offset());
        println!("vita-step: cloud: conflict: {}", msg.replace('\n', " | "));
        let a = match choose(&msg, ["Use GitHub's", "Keep this Vita's", "Decide later"]) {
            1 => Choice::TakeGist,
            2 => Choice::KeepHere,
            _ => Choice::Skip,
        };
        let kept = match a {
            Choice::TakeGist => "Using GitHub's. This Vita's old saves are backed up in\nux0:data/dothack/cloud/backups/",
            Choice::KeepHere => "Keeping this Vita's. GitHub's copy stays in the gist's history.",
            Choice::Skip => "Nothing changed. You'll be asked again next start.",
        };
        note(&format!("{}: {kept}", piney_cloud::title(&v.dir)), 4);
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

/// When there, a warning is shown 20 s into the game ([`uploads`]).
const TEST_WARNING: &str = "ux0:data/dothack/cloudwarn";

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

/// `e` cut short for a dialog.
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

/// The Vita's time zone, in seconds from UTC.
fn tz_offset() -> Option<i64> {
    unsafe extern "C" {
        fn sceRtcGetCurrentTick(tick: *mut u64) -> i32;
        fn sceRtcConvertUtcToLocalTime(utc: *const u64, local: *mut u64) -> i32;
    }
    let (mut utc, mut local) = (0u64, 0u64);
    // SAFETY: each writes one SceRtcTick (a u64 of microseconds).
    let ok = unsafe { sceRtcGetCurrentTick(&mut utc) >= 0 && sceRtcConvertUtcToLocalTime(&utc, &mut local) >= 0 };
    ok.then(|| (local as i64 - utc as i64) / 1_000_000)
}

/// While the game is paused (the drawing thread holds its frames, the sound
/// silent, the game's last picture under the dialog): what went wrong, and
/// for a refused token, relinking.
pub fn warn_in_game(w: Warn) {
    match w {
        Warn::Relink => {
            let msg = "Cross saves: GitHub no longer accepts this Vita's sign-in (it expired or was revoked), so \
                       your last save is only on this Vita.\n\nThe game is paused. Relink now?\n(No: no more \
                       warnings until the game restarts.)";
            match dialog(msg, Buttons::YesNo, ["", "", ""], || false) {
                1 => {
                    if link_account(true) {
                        let report = working("Uploading your saves...", || match cloud().link() {
                            Some(l) => cloud().push(&Api::new(l.token)),
                            None => Err(Error::Other("not linked".into())),
                        });
                        match report {
                            Ok(r) => {
                                println!("vita-step: cloud: relinked; {}", r.said());
                                note("Relinked. Your saves are up to date on GitHub.", 3);
                            }
                            Err(e) => tell(&format!("Relinked, but the upload failed: {}.\n\nIt is tried again after your next save.", short(&e.to_string()))),
                        }
                    }
                }
                _ => QUIET.store(true, Ordering::Relaxed),
            }
        }
        Warn::Failed(why) => {
            let text = |why: &str| {
                format!(
                    "Cross saves: your last save could not reach GitHub{why}. It is kept on this Vita.\n\nThe \
                     game is paused. Try again now?\n(No: it keeps trying every minute, with no more warnings \
                     until the game restarts.)"
                )
            };
            // The reason left out when the dialog would refuse the length.
            let msg = Some(text(&format!(" ({why})"))).filter(|m| m.len() <= 230).unwrap_or_else(|| text(""));
            match dialog(&msg, Buttons::YesNo, ["", "", ""], || false) {
                1 => {
                    let report = working("Uploading your saves...", || match cloud().link() {
                        Some(l) => cloud().push(&Api::new(l.token)),
                        None => Err(Error::Other("not linked".into())),
                    });
                    match report {
                        Ok(r) => {
                            FAILED_TOLD.store(false, Ordering::Relaxed);
                            println!("vita-step: cloud: tried again; {}", r.said());
                            note("Uploaded. Your saves are up to date on GitHub.", 3);
                        }
                        Err(Error::Unauthorized) => warn_in_game(Warn::Relink),
                        Err(e) => tell(&format!(
                            "Still could not reach GitHub ({}).\n\nIt keeps trying every minute while you play.",
                            short(&e.to_string())
                        )),
                    }
                }
                _ => QUIET.store(true, Ordering::Relaxed),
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
    let _ = std::thread::Builder::new().name("cloud-uploads".into()).stack_size(1 << 20).spawn(|| {
        crate::sound::background();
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
            let t = Instant::now();
            match c.push(&Api::new(l.token)) {
                Ok(r) => {
                    FAILED_TOLD.store(false, Ordering::Relaxed);
                    if r.uploaded.is_empty() {
                        println!("vita-step: cloud: saved; nothing to upload");
                    } else {
                        println!("vita-step: cloud: {} ({:.1} s)", r.said(), t.elapsed().as_secs_f64());
                    }
                }
                // Not tried again until relinked.
                Err(Error::Unauthorized) => {
                    println!("vita-step: cloud: upload: GitHub refused the token");
                    if saved {
                        warn(Warn::Relink);
                    }
                }
                Err(e) => {
                    println!("vita-step: cloud: upload: {e}");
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
