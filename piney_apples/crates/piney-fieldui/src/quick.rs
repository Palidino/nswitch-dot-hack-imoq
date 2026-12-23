//! Shortcuts, a port addition (the game has none).
//!
//! Items on the D-Pad: in the Items list, SELECT held with a direction puts
//! the item under the cursor on that direction (again takes it off); in a
//! field or dungeon the direction then opens TARGET (65) for that item
//! straight from the field. Only items that go to someone
//! (`check_item_useful` 1: drinks, antidotes, scrolls) are taken.
//!
//! Kite's skills on L1 + a face button: in the Skills list, SELECT held
//! with triangle, circle, cross or square puts the skill under the cursor
//! on it; in a field or dungeon, L1 held with that button opens TARGET for
//! the skill, refused (the buzz) where the Skills list refuses it: a town,
//! too little SP, a Data Drain the events hold.
//!
//! Either way TARGET closes to the field after, not to the list.
//!
//! The shortcuts are the player's, not the save's: a small text file the
//! runner names ([`open`]), one line a slot (`up 10 3`: an item's category
//! and id; `cross 45`: a skill). With none set the game plays as it did:
//! the D-Pad walks, L1 turns the camera and the lists are the game's.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::ctrl::{Ctx, MenuCtrl, SE_BUZZ};
use crate::items::{self, Item, PLCOL};

/// The directions in the order of the pad's bits 12-15.
pub const NAMES: [&str; 4] = ["up", "right", "down", "left"];
/// The face buttons in the order of the pad's bits 4-7.
pub const FACES: [&str; 4] = ["triangle", "circle", "cross", "square"];
/// The face buttons' bits.
pub const FACE_BITS: u32 = 0xf0;

/// A slot of [`Shortcuts`] as [`crate::ctrl::MenuCtrl::quick_req`] and the
/// field carry it: 0-3 the directions, 4-7 the face buttons, 8-11 L1 with
/// a direction (the party's orders, [`ORDER_ROWS`]).
pub const FACE_SLOT: u8 = 4;
pub const ORDER_SLOT: u8 = 8;

/// L1 with up, right, down or left: CHAT's Skill Usage row it gives
/// (First Aid!, Attack!, Skills!, Magic!).
pub const ORDER_ROWS: [usize; 4] = [1, 5, 0, 6];

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Slots {
    items: [Option<(i16, i16)>; 4],
    skills: [Option<i16>; 4],
    /// L1 with a direction gives the party's orders (off until SELECT in
    /// CHAT's Skill Usage page turns it on).
    orders: bool,
    /// R1 held out of battle makes Kite run 1.5 times as fast (off until
    /// SELECT in OPTION turns it on).
    sprint: bool,
}

struct Shortcuts {
    file: Option<PathBuf>,
    slots: Slots,
}

static SHORTCUTS: Mutex<Shortcuts> =
    Mutex::new(Shortcuts { file: None, slots: Slots { items: [None; 4], skills: [None; 4], orders: false, sprint: false } });

fn with<R>(f: impl FnOnce(&mut Shortcuts) -> R) -> R {
    f(&mut SHORTCUTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// Reads the shortcuts from `file` (none when it is missing), and keeps
/// them there from now on.
pub fn open(file: PathBuf) {
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let slots = parse(&text);
    with(|s| {
        s.file = Some(file);
        s.slots = slots;
    });
}

fn parse(text: &str) -> Slots {
    let mut slots = Slots::default();
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        let n = |k: usize| w.get(k).and_then(|v| v.parse::<i16>().ok());
        match (w.first(), n(1), n(2)) {
            (Some(name), Some(cat), Some(id)) => {
                if let Some(d) = NAMES.iter().position(|n| n == name) {
                    slots.items[d] = Some((cat, id));
                }
            }
            (Some(&"orders"), None, None) => slots.orders = w.get(1) == Some(&"on"),
            (Some(&"sprint"), None, None) => slots.sprint = w.get(1) == Some(&"on"),
            (Some(name), Some(skill), None) => {
                if let Some(f) = FACES.iter().position(|n| n == name) {
                    slots.skills[f] = Some(skill);
                }
            }
            _ => {}
        }
    }
    slots
}

fn text(slots: &Slots) -> String {
    let mut out = String::new();
    for (d, s) in slots.items.iter().enumerate() {
        if let Some((cat, id)) = s {
            out.push_str(&format!("{} {cat} {id}\n", NAMES[d]));
        }
    }
    for (f, s) in slots.skills.iter().enumerate() {
        if let Some(skill) = s {
            out.push_str(&format!("{} {skill}\n", FACES[f]));
        }
    }
    if slots.orders {
        out.push_str("orders on\n");
    }
    if slots.sprint {
        out.push_str("sprint on\n");
    }
    out
}

fn change(f: impl FnOnce(&mut Slots)) {
    let (file, body) = with(|s| {
        f(&mut s.slots);
        (s.file.clone(), text(&s.slots))
    });
    if let Some(file) = file
        && let Err(e) = std::fs::write(&file, body)
    {
        eprintln!("piney-fieldui: shortcuts: {}: {e}", file.display());
    }
}

/// Puts `key` in `slot` of `slots`, out of any other; in `slot` already,
/// takes it out.
fn toggle<T: PartialEq + Copy>(slots: &mut [Option<T>; 4], slot: usize, key: T) {
    let on = slots[slot] != Some(key);
    for s in slots.iter_mut() {
        if *s == Some(key) {
            *s = None;
        }
    }
    if on {
        slots[slot] = Some(key);
    }
}

/// Any direction has an item: the D-Pad is the shortcuts' in the field.
pub fn any() -> bool {
    with(|s| s.slots.items.iter().any(Option::is_some))
}

/// Any face button has a skill: L1 is the shortcuts' in the field.
pub fn any_skill() -> bool {
    with(|s| s.slots.skills.iter().any(Option::is_some))
}

thread_local! {
    static ORDERS_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The orders on or off for this thread alone, over the player's setting
/// (`None` back to it): for tests, which share the process's setting.
pub fn set_orders_here(on: Option<bool>) {
    ORDERS_HERE.with(|c| c.set(on));
}

/// L1 with a direction gives the party's orders.
pub fn orders_on() -> bool {
    ORDERS_HERE.with(std::cell::Cell::get).unwrap_or_else(|| with(|s| s.slots.orders))
}

/// SELECT in CHAT's Skill Usage page: the orders on or off. Whether on now.
pub fn toggle_orders() -> bool {
    let mut on = false;
    change(|s| {
        s.orders = !s.orders;
        on = s.orders;
    });
    on
}

thread_local! {
    static SPRINT_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The sprint on or off for this thread alone, as [`set_orders_here`].
pub fn set_sprint_here(on: Option<bool>) {
    SPRINT_HERE.with(|c| c.set(on));
}

/// R1 held out of battle is the sprint's, not the camera's.
pub fn sprint_on() -> bool {
    SPRINT_HERE.with(std::cell::Cell::get).unwrap_or_else(|| with(|s| s.slots.sprint))
}

/// SELECT in OPTION's list: the sprint on or off. Whether on now.
pub fn toggle_sprint() -> bool {
    let mut on = false;
    change(|s| {
        s.sprint = !s.sprint;
        on = s.sprint;
    });
    on
}

/// OPTION's list: whether the sprint is on and that SELECT turns it.
pub fn sprint_hint(m: &mut MenuCtrl) {
    let text: &[u8] = if sprint_on() { b": R1 SPRINT ON" } else { b": R1 SPRINT OFF" };
    crate::menus::item::quick_hint_box(m, 14, &[], text);
}

/// L1 is the shortcuts' in the field, not the camera's.
pub fn takes_l1() -> bool {
    orders_on() || any_skill()
}

/// The direction an item is on.
pub fn dir_of_item(cat: i16, id: i16) -> Option<usize> {
    with(|s| s.slots.items.iter().position(|v| *v == Some((cat, id))))
}

/// The face button a skill is on.
pub fn face_of_skill(skill: i16) -> Option<usize> {
    with(|s| s.slots.skills.iter().position(|v| *v == Some(skill)))
}

/// The first direction among a pad's bits.
pub fn dir_of_bits(bits: u32) -> Option<usize> {
    (0..4).find(|d| bits & (0x1000 << d) != 0)
}

/// The first face button among a pad's bits.
pub fn face_of_bits(bits: u32) -> Option<usize> {
    (0..4).find(|f| bits & (0x10 << f) != 0)
}

/// An item a shortcut takes: one used on someone.
pub fn takes(it: Item) -> bool {
    it.cat >= 0 && items::check_item_useful(i32::from(it.cat), i32::from(it.id)) == 1
}

/// Puts `it` on direction `d`, off any other; on `d` already, takes it off.
pub fn assign(d: usize, it: Item) {
    change(|s| toggle(&mut s.items, d, (i16::from(it.cat), it.id)));
}

/// Puts `skill` on face button `f`, off any other; on `f` already, takes
/// it off.
pub fn assign_skill(f: usize, skill: i16) {
    change(|s| toggle(&mut s.skills, f, skill));
}

/// The Items list's page and row that hold the player's `key`, if he
/// carries one.
pub fn find(x: &Ctx, key: (i16, i16)) -> Option<(i16, i16)> {
    (0..5).find_map(|page| {
        let list = items::item_list(&x.texts.items, x.save, 0, page);
        list.iter().position(|it| (i16::from(it.cat), it.id) == key).map(|row| (page as i16, row as i16))
    })
}

/// The Skills list's page and row that hold Kite's `skill`.
fn find_skill(x: &Ctx, skill: i16) -> Option<(i16, i16)> {
    let pages = if x.save.save.u8(PLCOL) == 0 { 5 } else { 6 };
    (0..pages).find_map(|page| {
        let list = items::skill_list(&x.texts.items, x.save, 0, page);
        list.iter().position(|&s| s == skill).map(|row| (page as i16, row as i16))
    })
}

/// A shortcut pushed in the field (`slot` as [`FACE_SLOT`] numbers them):
/// TARGET for its item or skill as if chosen in its list (the list set to
/// it), or the buzz where that list would refuse it, or for an empty slot.
pub fn open_target(m: &mut MenuCtrl, slot: usize, x: &mut Ctx) {
    if slot >= usize::from(ORDER_SLOT) {
        order(m, ORDER_ROWS[(slot - usize::from(ORDER_SLOT)).min(3)], x);
        return;
    }
    let found = if slot < 4 {
        slot_item(slot).and_then(|key| find(x, key)).map(|at| (5, at))
    } else {
        slot_skill(slot - 4).filter(|&s| skill_allowed(x, s)).and_then(|s| find_skill(x, s)).map(|at| (4, at))
    };
    let Some((menu, (page, row))) = found.filter(|_| x.world.game.area != 0) else {
        x.se(SE_BUZZ);
        return;
    };
    let n = m.list_at(menu);
    let l = &mut m.lists[n];
    l.page = page;
    let count = if menu == 5 {
        let list = items::item_list(&x.texts.items, x.save, 0, i32::from(page));
        list.iter().filter(|it| it.cat >= 0).count() as i16
    } else {
        items::skill_count(&x.texts.items, x.save, 0, i32::from(page))
    };
    items::fit_list(l, count);
    l.select = row;
    if row < l.dy {
        l.dy = row;
    } else if row >= l.dy + l.y.max(1) {
        l.dy = row - l.y.max(1) + 1;
    }
    m.mode = 0;
    m.first_time = 1;
    m.open_menu(65, x);
    m.quick_from = Some(menu);
}

/// L1 with a direction: CHAT's Skill Usage order `row` given to the
/// party as OK on it does (each member told, "Everyone, <order>" in Kite's
/// balloon), with no menu; the buzz alone or in a town, where CHAT has no
/// such page.
fn order(m: &mut MenuCtrl, row: usize, x: &mut Ctx) {
    if x.world.party_num() < 2 || x.world.game.area == 0 {
        x.se(SE_BUZZ);
        return;
    }
    x.se(crate::ctrl::SE_OK);
    let t = x.texts;
    let cmd = t.bt_chat_act.get(row).copied().unwrap_or(0);
    crate::menus::chat::order_all(x, cmd);
    let piece = |v: &Vec<Vec<u8>>, k: usize| v.get(k).cloned().unwrap_or_default();
    let mut line = piece(&t.chat_action, 5);
    line.extend_from_slice(&piece(&t.chat_str, row));
    crate::chat_msg::open_player(m, x, line);
}

/// The setting slots (kanji text) the L1 names use; no menu is open then.
const L1_SETTINGS: [usize; 2] = [6, 7];
/// How opaque the L1 names are (the GS's 128 is solid).
const L1_ALPHA: i32 = 72;
/// `spriteColorTable` 15: black.
const L1_SHADOW: usize = 15;

/// While L1 is held with the shortcuts on it (`World::quick_l1`): what
/// L1 with each direction gives (the orders) near the screen's left edge,
/// and Kite's skills on the face buttons near its right, each four laid
/// out as their buttons are (up / triangle on top, then clockwise). A
/// skill Kite lacks the SP for is grey.
pub fn disp_l1(m: &mut MenuCtrl, x: &Ctx) {
    use crate::disp::set_anchor;
    use crate::spr::Anchor;
    if !x.world.quick_l1 || m.menu_status != 0 {
        return;
    }
    let (orders, skills) = with(|s| (s.slots.orders, s.slots.skills));
    let orders = ORDERS_HERE.with(std::cell::Cell::get).unwrap_or(orders);
    let sp = x.world.player().map_or(0, |p| i32::from(p.sp));
    let mut sides: Vec<(bool, [Option<(Vec<u8>, usize)>; 4])> = Vec::new();
    if orders {
        let t = x.texts;
        let label = |row: usize| {
            let mut l = t.chat_str.get(row).cloned().unwrap_or_default();
            while l.last().is_some_and(|&c| c == b'!' || c == 0 || c == b' ') {
                l.pop();
            }
            (l, 7)
        };
        sides.push((false, ORDER_ROWS.map(|r| Some(label(r)))));
    }
    if skills.iter().any(Option::is_some) {
        let label = |s: Option<i16>| {
            let p = x.texts.items.skill(i32::from(s?))?;
            let name: Vec<u8> = p.name.iter().copied().take_while(|&c| c != 0).collect();
            Some((name, if sp < p.cost { 0 } else { 7 }))
        };
        // The face buttons' order (triangle, circle, cross, square) is
        // already up, right, down, left.
        sides.push((true, skills.map(label)));
    }
    for (right, labels) in sides {
        let k = L1_SETTINGS[usize::from(right)];
        // Each label a row of the slot's text, 16 half-width cells of 8.
        let mut buf = Vec::new();
        let mut widths = [0.0f32; 4];
        for (d, l) in labels.iter().enumerate() {
            let text = l.as_ref().map_or(&[][..], |(t, _)| t.as_slice());
            let before = buf.len();
            crate::menus::system::str_cat(&mut buf, text, 16);
            let row = &buf[before..];
            let used = row.iter().rposition(|&c| c != b' ').map_or(0, |i| i + 1);
            widths[d] = (used * 8) as f32;
        }
        m.setting_text[k] = buf;
        // Below the minimap (to y ~215), above the party's panels (~340).
        let (edge, gap, cy) = (16.0, 12.0, 270.0);
        // The centre: as near the edge as the widest side allows.
        let cx = if right {
            (512.0 - edge - gap - widths[1]).min(512.0 - edge - widths[0] / 2.0).min(512.0 - edge - widths[2] / 2.0)
        } else {
            (edge + gap + widths[3]).max(edge + widths[0] / 2.0).max(edge + widths[2] / 2.0)
        };
        let at = [
            (cx - widths[0] / 2.0, cy - 30.0),
            (cx + gap, cy - 8.0),
            (cx - widths[2] / 2.0, cy + 14.0),
            (cx - gap - widths[3], cy - 8.0),
        ];
        set_anchor(m, Anchor { x: Some(if right { 512.0 } else { 0.0 }), y: None });
        let s = &mut m.setting[k];
        crate::spr::set_clm(s, 16, 0, 0, 1);
        s.set_alpha(L1_ALPHA);
        for (d, l) in labels.iter().enumerate() {
            let Some((_, colour)) = l else { continue };
            // A black copy a pixel down and right first, to read on bright
            // ground.
            for (c, off) in [(L1_SHADOW, 1.0), (*colour, 0.0)] {
                s.set_colour(c);
                (s.dx, s.dy) = (at[d].0 + off, at[d].1 + off);
                s.make_packet(d as i32);
            }
        }
        set_anchor(m, Anchor::NONE);
    }
}

fn slot_item(d: usize) -> Option<(i16, i16)> {
    with(|s| s.slots.items[d])
}

fn slot_skill(f: usize) -> Option<i16> {
    with(|s| s.slots.skills[f])
}

/// The Skills list's own refusals past the town's: too little SP, a Data
/// Drain while the events hold operation 17 or `eventStatus[40]`.
fn skill_allowed(x: &mut Ctx, skill: i16) -> bool {
    let cost = x.texts.items.skill(i32::from(skill)).map_or(0, |p| p.cost);
    let sp = x.world.player().map_or(0, |p| p.sp);
    if i32::from(sp) < cost {
        return false;
    }
    !((2..=5).contains(&skill)
        && (!crate::menus::check_operate(x, 17, 0) || x.save.save.u8(items::EVENT_STATUS + 40) != 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_reads_back() {
        let slots = Slots {
            items: [Some((10, 3)), None, Some((11, 40)), None],
            skills: [None, None, Some(45), Some(2)],
            orders: true,
            sprint: true,
        };
        assert_eq!(parse(&text(&slots)), slots);
        let read = parse("left 10 1\nnonsense\nup x 2\ncross 7\n");
        assert_eq!(read.items, [None, None, None, Some((10, 1))]);
        assert_eq!(read.skills, [None, None, Some(7), None]);
        assert_eq!(dir_of_bits(0x4000), Some(2));
        assert_eq!(dir_of_bits(0x0010), None);
        assert_eq!(face_of_bits(0x0040), Some(2));
    }

    #[test]
    fn a_second_push_takes_it_off() {
        let mut s = [None; 4];
        toggle(&mut s, 1, 9);
        assert_eq!(s, [None, Some(9), None, None]);
        toggle(&mut s, 3, 9);
        assert_eq!(s, [None, None, None, Some(9)]);
        toggle(&mut s, 3, 9);
        assert_eq!(s, [None; 4]);
    }
}
