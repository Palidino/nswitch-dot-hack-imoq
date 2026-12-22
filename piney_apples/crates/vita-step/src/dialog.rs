//! The Vita's system message dialog (SceMsgDialog, through src/dialog.c)
//! over the splash: the cross-save screens (cloud.rs) and [`fatal`].
#![allow(unsafe_code)]

use std::ffi::CString;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::present;

unsafe extern "C" {
    fn vita_step_dialog_open(msg: *const i8, ty: i32, b1: *const i8, b2: *const i8, b3: *const i8) -> i32;
    fn vita_step_dialog_status() -> i32;
    fn vita_step_dialog_end() -> i32;
    fn vita_step_dialog_close();
}

/// `SceMsgDialogButtonType`.
#[derive(Clone, Copy)]
pub enum Buttons {
    Ok = 0,
    YesNo = 1,
    None = 2,
    Cancel = 4,
    Three = 5,
}

/// The button a dialog ended with: 1 (OK, Yes, the first of three), 2 (No,
/// the second), 3 (the third), 0 (none: closed, or Cancel).
pub type Pressed = i32;

/// Shows `msg` and waits, drawing the splash under it, until a button is
/// pressed, or `done` says to close it (checked a frame at a time).
pub fn dialog(msg: &str, buttons: Buttons, labels: [&str; 3], mut done: impl FnMut() -> bool) -> Pressed {
    let c = |s: &str| CString::new(s.replace('\0', "")).unwrap_or_default();
    let (m, l) = (c(msg), labels.map(c));
    // SAFETY: the strings are copied by the shim before it returns.
    let r = unsafe { vita_step_dialog_open(m.as_ptr(), buttons as i32, l[0].as_ptr(), l[1].as_ptr(), l[2].as_ptr()) };
    if r < 0 {
        eprintln!("vita-step: message dialog: {r:#x}");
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
pub fn tell(msg: &str) {
    dialog(msg, Buttons::Ok, ["", "", ""], || false);
}

/// `msg` with OK, gone by itself after `secs`.
pub fn note(msg: &str, secs: u64) {
    let until = Instant::now() + Duration::from_secs(secs);
    dialog(msg, Buttons::Ok, ["", "", ""], || Instant::now() >= until);
}

/// `msg` with three buttons.
pub fn choose(msg: &str, labels: [&str; 3]) -> Pressed {
    dialog(msg, Buttons::Three, labels, || false)
}

/// `msg` (no buttons) shown while `work` runs on a thread of its own.
pub fn working<T: Send + 'static>(msg: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    let t = std::thread::Builder::new().name("dialog".into()).stack_size(1 << 20).spawn(move || {
        let _ = tx.send(work());
    });
    if t.is_err() {
        eprintln!("vita-step: dialog: no thread");
    }
    let mut got = None;
    dialog(msg, Buttons::None, ["", "", ""], || {
        if got.is_none() {
            got = rx.try_recv().ok();
        }
        got.is_some()
    });
    got.or_else(|| rx.recv().ok()).expect("the dialog's thread answers")
}

/// The game can't go on: `msg` until OK is pressed, then the app closes.
/// (L + R + SELECT + START, or the PS button, close it too.)
pub fn fatal(msg: &str) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    let shown = Instant::now();
    let pressed = dialog(&fit(msg, MESSAGE_BYTES), Buttons::Ok, ["", "", ""], present::quit_held);
    // The system refuses a message it finds too long ("SceMsgDialog
    // Parameter Error : 9" on the TTY) and the dialog ends at once: then
    // its first lines only.
    if pressed == 0 && shown.elapsed() < Duration::from_millis(500) && !present::quit_held() {
        let first = msg.split("\n\n").next().unwrap_or(msg);
        dialog(&fit(first, 120), Buttons::Ok, ["", "", ""], present::quit_held);
    }
    present::quit()
}

/// The longest message the dialog took on the console was ~200 bytes; one
/// of ~270 bytes was refused.
const MESSAGE_BYTES: usize = 240;

/// `msg` cut to `max` bytes, at a character.
fn fit(msg: &str, max: usize) -> String {
    if msg.len() <= max {
        return msg.to_string();
    }
    let mut end = max - 3;
    while !msg.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &msg[..end])
}
