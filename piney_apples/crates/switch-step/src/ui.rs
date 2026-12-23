//! Message screens before the game starts (the cross saves', [`crate::cloud`]):
//! the Switch has no system dialog an NRO can give its own buttons, so
//! these are drawn here. A panel of text in the system's shared font
//! (rasterized by fontdue) and a row of buttons over the darkened splash,
//! composed on the CPU and shown as one picture ([`present::show`]).
//! Left / right (the D-pad or the left stick) moves between the buttons, A
//! presses one, B backs out.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use fontdue::{Font, FontSettings, Metrics};
use piney_input::Buttons;

use crate::present::{self, SCREEN_H, SCREEN_W};

unsafe extern "C" {
    fn glue_font(data: *mut *mut u8, size: *mut u64) -> u32;
    fn free(p: *mut std::ffi::c_void);
}

/// The button a screen ended with: 1 for the first, 2 the second, 3 the
/// third; 0 for none (B, or closed by its caller).
pub type Pressed = i32;

const W: usize = SCREEN_W as usize;
const H: usize = SCREEN_H as usize;

/// Text sizes, in pixels.
const TEXT: f32 = 27.0;
const BIG: f32 = 54.0;
const LABEL: f32 = 26.0;
const HINT: f32 = 20.0;

const PANEL_W: usize = 940;
const PAD: usize = 44;
const BUTTON_H: usize = 58;

type Rgb = [u8; 3];
const BACKDROP: Rgb = [13, 13, 20];
const PANEL: Rgb = [24, 26, 35];
const BORDER: Rgb = [84, 96, 128];
const INK: Rgb = [236, 238, 244];
const DIM_INK: Rgb = [150, 156, 172];
const BUTTON: Rgb = [46, 49, 62];
const CHOSEN: Rgb = [48, 104, 200];

/// A line of the message to draw larger: it starts with this (the link's
/// code).
pub const BIG_LINE: char = '\u{1}';

/// The font, its glyphs as drawn, and the picture under the panel.
pub struct Ui {
    font: Option<Font>,
    glyphs: HashMap<(char, u32), (Metrics, Vec<u8>)>,
    base: Vec<u8>,
}

impl Ui {
    /// The system's font and the splash, darkened (a flat colour without
    /// one).
    pub fn new() -> Ui {
        Ui::over(present::splash_rgb())
    }

    /// As [`Ui::new`] over `picture` (raw RGB at the screen's size: the
    /// game's last frame while it is paused), darkened.
    pub fn over(picture: Option<Vec<u8>>) -> Ui {
        let font = system_font().and_then(|bytes| match Font::from_bytes(bytes, FontSettings::default()) {
            Ok(f) => Some(f),
            Err(e) => {
                println!("switch-step: ui: the system font: {e}");
                None
            }
        });
        let base = match picture.filter(|p| p.len() == W * H * 3) {
            Some(mut rgb) => {
                for v in &mut rgb {
                    *v = (u16::from(*v) * 3 / 10) as u8;
                }
                rgb
            }
            None => BACKDROP.repeat(W * H),
        };
        Ui { font, glyphs: HashMap::new(), base }
    }

    fn glyph(&mut self, c: char, px: f32) -> &(Metrics, Vec<u8>) {
        let font = self.font.as_ref().expect("glyphs only with a font");
        self.glyphs.entry((c, px.to_bits())).or_insert_with(|| font.rasterize(c, px))
    }

    fn width(&mut self, s: &str, px: f32) -> f32 {
        let Some(font) = &self.font else { return 0.0 };
        s.chars().map(|c| font.metrics(c, px).advance_width).sum()
    }

    fn line_height(&self, px: f32) -> f32 {
        self.font.as_ref().and_then(|f| f.horizontal_line_metrics(px)).map_or(px * 1.3, |m| m.new_line_size)
    }

    fn ascent(&self, px: f32) -> f32 {
        self.font.as_ref().and_then(|f| f.horizontal_line_metrics(px)).map_or(px, |m| m.ascent)
    }

    /// `text` at `px`, its first line's top at (`x`, `y`).
    fn text(&mut self, img: &mut [u8], s: &str, px: f32, x: f32, y: f32, ink: Rgb) {
        if self.font.is_none() {
            return;
        }
        let base = y + self.ascent(px);
        let mut pen = x;
        for c in s.chars() {
            let (m, cov) = self.glyph(c, px).clone();
            let gx = (pen + m.xmin as f32).round() as isize;
            let gy = (base - m.ymin as f32 - m.height as f32).round() as isize;
            for row in 0..m.height {
                for col in 0..m.width {
                    let a = u16::from(cov[row * m.width + col]);
                    if a == 0 {
                        continue;
                    }
                    let (px_x, px_y) = (gx + col as isize, gy + row as isize);
                    if px_x < 0 || px_y < 0 || px_x >= W as isize || px_y >= H as isize {
                        continue;
                    }
                    let i = (px_y as usize * W + px_x as usize) * 3;
                    for k in 0..3 {
                        let d = u16::from(img[i + k]);
                        img[i + k] = ((d * (255 - a) + u16::from(ink[k]) * a) / 255) as u8;
                    }
                }
            }
            pen += m.advance_width;
        }
    }

    /// The message's lines wrapped to `width` (`(line, big)`).
    fn wrap(&mut self, msg: &str, width: f32) -> Vec<(String, bool)> {
        let mut lines = Vec::new();
        for para in msg.split('\n') {
            if let Some(big) = para.strip_prefix(BIG_LINE) {
                lines.push((big.to_owned(), true));
                continue;
            }
            let mut line = String::new();
            for word in para.split(' ') {
                let tried = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
                if !line.is_empty() && self.width(&tried, TEXT) > width {
                    lines.push((std::mem::take(&mut line), false));
                    line = word.to_owned();
                } else {
                    line = tried;
                }
            }
            lines.push((line, false));
        }
        lines
    }

    /// The screen: the message, the buttons (`chosen` lit) and a hint line.
    fn compose(&mut self, msg: &str, buttons: &[&str], chosen: usize, hint: &str) -> Vec<u8> {
        let mut img = self.base.clone();
        let inner = (PANEL_W - 2 * PAD) as f32;
        let lines = self.wrap(msg, inner);
        let (lh, big_lh) = (self.line_height(TEXT), self.line_height(BIG));
        let text_h: f32 = lines.iter().map(|(_, big)| if *big { big_lh } else { lh }).sum();
        let buttons_h = if buttons.is_empty() { 0.0 } else { 28.0 + BUTTON_H as f32 };
        let hint_h = if hint.is_empty() { 0.0 } else { 18.0 + self.line_height(HINT) };
        let panel_h = ((2 * PAD) as f32 + text_h + buttons_h + hint_h).min((H - 40) as f32) as usize;
        let (x0, y0) = ((W - PANEL_W) / 2, (H - panel_h) / 2);
        fill(&mut img, x0 - 2, y0 - 2, PANEL_W + 4, panel_h + 4, BORDER);
        fill(&mut img, x0, y0, PANEL_W, panel_h, PANEL);
        let mut y = (y0 + PAD) as f32;
        for (line, big) in &lines {
            if *big {
                let w = self.width(line, BIG);
                self.text(&mut img, line, BIG, x0 as f32 + (PANEL_W as f32 - w) / 2.0, y, INK);
                y += big_lh;
            } else {
                self.text(&mut img, line, TEXT, (x0 + PAD) as f32, y, INK);
                y += lh;
            }
        }
        if !buttons.is_empty() {
            y += 28.0;
            let widths: Vec<usize> = buttons.iter().map(|b| (self.width(b, LABEL) as usize + 56).max(190)).collect();
            let gap = 20;
            let row = widths.iter().sum::<usize>() + gap * (buttons.len() - 1);
            let mut bx = (W - row) / 2;
            for (i, (label, bw)) in buttons.iter().zip(&widths).enumerate() {
                let by = y as usize;
                if i == chosen {
                    fill(&mut img, bx - 3, by - 3, bw + 6, BUTTON_H + 6, INK);
                }
                fill(&mut img, bx, by, *bw, BUTTON_H, if i == chosen { CHOSEN } else { BUTTON });
                let lw = self.width(label, LABEL);
                let ty = by as f32 + (BUTTON_H as f32 - self.line_height(LABEL)) / 2.0;
                self.text(&mut img, label, LABEL, bx as f32 + (*bw as f32 - lw) / 2.0, ty, INK);
                bx += bw + gap;
            }
            y += BUTTON_H as f32;
        }
        if !hint.is_empty() {
            y += 18.0;
            let w = self.width(hint, HINT);
            self.text(&mut img, hint, HINT, x0 as f32 + (PANEL_W as f32 - w) / 2.0, y, DIM_INK);
        }
        img
    }

    /// Shows `msg` with `buttons` and waits, a frame at a time, until one
    /// is pressed (A), B is, or `done` says to close the screen. With no
    /// buttons only `done` ends it.
    pub fn dialog(&mut self, msg: &str, buttons: &[&str], done: impl FnMut() -> bool) -> Pressed {
        self.dialog_at(msg, buttons, 0, done)
    }

    /// [`dialog`](Self::dialog) with button `start` (from 0) chosen at first.
    pub fn dialog_at(&mut self, msg: &str, buttons: &[&str], start: usize, mut done: impl FnMut() -> bool) -> Pressed {
        let hint = match buttons.len() {
            0 => String::new(),
            1 => format!("A: {}", buttons[0]),
            _ => "Left / Right: move     A: select     B: back".to_owned(),
        };
        let mut chosen = start.min(buttons.len().saturating_sub(1));
        // Buttons already down when the screen opens (the last screen's A)
        // count only once let go of.
        let mut held = present::poll().buttons;
        let mut drawn = None;
        let mut dots = 0usize;
        let mut ticked = Instant::now();
        loop {
            // A waiting screen's dots, so it doesn't look stuck.
            if buttons.is_empty() && ticked.elapsed() >= Duration::from_millis(400) {
                ticked = Instant::now();
                dots = (dots + 1) % 4;
            }
            let state = (chosen, dots);
            if drawn != Some(state) {
                let shown = if buttons.is_empty() { format!("{msg}{}", ".".repeat(dots)) } else { msg.to_owned() };
                let img = self.compose(&shown, buttons, chosen, &hint);
                present::show(&img);
                drawn = Some(state);
            } else {
                present::show_again();
            }
            if done() {
                return 0;
            }
            let raw = present::poll();
            let mut now = raw.buttons;
            if raw.lx < 64 {
                now = Buttons(now.0 | Buttons::LEFT.0);
            } else if raw.lx > 192 {
                now = Buttons(now.0 | Buttons::RIGHT.0);
            }
            let down = Buttons(now.0 & !held.0);
            held = now;
            if buttons.is_empty() {
                continue;
            }
            if down.contains(Buttons::LEFT) {
                chosen = chosen.saturating_sub(1);
            }
            if down.contains(Buttons::RIGHT) {
                chosen = (chosen + 1).min(buttons.len() - 1);
            }
            // A is the PS2's circle, B its cross (present's map).
            if down.contains(Buttons::CIRCLE) {
                return chosen as Pressed + 1;
            }
            if down.contains(Buttons::CROSS) {
                return 0;
            }
        }
    }
}

/// `msg` (no buttons, dots after it) shown while `work` runs on a thread
/// of its own; its answer.
pub fn working<T: Send + 'static>(msg: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("working".into()).stack_size(1 << 20).spawn(move || {
        let _ = tx.send(work());
    });
    if let Err(e) = spawned {
        fatal(&format!("The game could not start:\n{e}"));
    }
    let mut got = None;
    Ui::new().dialog(msg, &[], || {
        if got.is_none() {
            got = rx.try_recv().ok();
        }
        got.is_some()
    });
    got.or_else(|| rx.recv().ok()).unwrap_or_else(|| fatal("The game stopped while starting."))
}

/// The game can't start: `msg` with a Quit button, until it (or B) is
/// pressed, or the system closes the app. The reason is in the log too.
pub fn fatal(msg: &str) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    let mut ui = Ui::new();
    ui.dialog(msg, &["Quit"], || false);
    present::quit()
}

/// A rectangle of `rgb`.
fn fill(img: &mut [u8], x: usize, y: usize, w: usize, h: usize, rgb: Rgb) {
    for row in y..(y + h).min(H) {
        for col in x..(x + w).min(W) {
            let i = (row * W + col) * 3;
            img[i..i + 3].copy_from_slice(&rgb);
        }
    }
}

/// The system's standard shared font (TrueType), copied out of pl.
fn system_font() -> Option<Vec<u8>> {
    let (mut data, mut size) = (std::ptr::null_mut(), 0u64);
    // SAFETY: both are written by the call; `data` is malloc'd by it.
    let rc = unsafe { glue_font(&mut data, &mut size) };
    if rc != 0 || data.is_null() {
        println!("switch-step: ui: no system font ({rc:#x})");
        return None;
    }
    // SAFETY: `size` bytes at `data`, copied before it is freed.
    let bytes = unsafe { std::slice::from_raw_parts(data, size as usize) }.to_vec();
    // SAFETY: malloc'd by glue_font, freed once.
    unsafe { free(data.cast()) };
    Some(bytes)
}
