//! Shortcuts, a port addition (the game has none).
//!
//! Items on the D-Pad: in the Items list, SELECT held with a direction, or
//! the face button in the direction's place (triangle up, circle right,
//! cross down, square left: SELECT is on the other side of a Switch's
//! pad), puts the item under the cursor on that direction (again takes it
//! off); in a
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
//! The shortcuts are the player's, not the save's: a small text file in
//! the game's save folder ([`FILE`], named by the runner: [`open`]), one
//! line a slot (`up 10 3`: an item's category and id; `cross 45`: a
//! skill). Cross saves carry it with the folder, but changing it is no
//! change to sync: it goes up with the next save (piney-cloud's
//! `RIDING`). Until the game has saved once there is no folder, and the
//! file is kept beside it (the card folder's
//! `piney-settings-<volume>.txt`), moved in once the folder is there. With none set the game plays as it did:
//! the D-Pad walks, L1 turns the camera and the lists are the game's.
//!
//! Learned skills, as .hack//G.U.'s arts: every skill of a piece Kite
//! carries or wears and could wear (his weapon category and the armour,
//! up to his job's level, as the Equipment page offers them) is kept for
//! good ([`learn`], `known` in the file; it grows whether the switch is
//! on or off). With START in OPTION's list turning it on, Kite's Skills
//! pages hold those as well as the equipment's (`items::skill_list`), each
//! on its own kind's page. A volume's first start takes the one before's
//! list ([`open`]'s `carry`).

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

#[derive(Clone, Default, PartialEq, Debug)]
struct Slots {
    items: [Option<(i16, i16)>; 4],
    skills: [Option<i16>; 4],
    /// L1 with a direction gives the party's orders (off until SELECT in
    /// CHAT's Skill Usage page turns it on).
    orders: bool,
    /// R1 held out of battle makes Kite run 1.5 times as fast (off until
    /// SELECT in OPTION turns it on).
    sprint: bool,
    /// Kite's Skills pages take the learned skills (off until START in
    /// OPTION turns it on).
    learned: bool,
    /// Every skill learned, lowest first.
    known: Vec<i16>,
    /// The learned skills' pages put each group's highest level first
    /// (START in Kite's Skills list).
    best: bool,
}

/// The shortcuts' file in the game's save folder (piney-cloud's `RIDING`
/// names it too).
pub const FILE: &str = "piney-settings.txt";

struct Shortcuts {
    /// In the save folder.
    file: Option<PathBuf>,
    /// Where it is kept while there is no save folder.
    before: Option<PathBuf>,
    slots: Slots,
}

static SHORTCUTS: Mutex<Shortcuts> =
    Mutex::new(Shortcuts {
        file: None,
        before: None,
        slots: Slots { items: [None; 4], skills: [None; 4], orders: false, sprint: false, learned: false, known: Vec::new(), best: false },
    });

fn with<R>(f: impl FnOnce(&mut Shortcuts) -> R) -> R {
    f(&mut SHORTCUTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// Reads the shortcuts from `file`, in the game's save folder, or from
/// `before` where there is none there yet (none when neither is), and keeps
/// them in `file` from now on, in `before` while the folder is missing.
/// One kept in `before` moves to `file` once the folder is there. With no
/// skills learned yet, the previous volume's file (`carry`) gives its
/// learned skills and their switch.
pub fn open(file: PathBuf, before: PathBuf, carry: Option<PathBuf>) {
    let mut text = std::fs::read_to_string(&file).or_else(|_| std::fs::read_to_string(&before)).unwrap_or_default();
    let mut slots = parse(&text);
    if let Some(old) = carry.and_then(|c| std::fs::read_to_string(c).ok())
        && carry_into(&mut slots, &old)
    {
        text = "carried".into();
    }
    with(|s| {
        s.file = Some(file);
        s.before = Some(before);
        s.slots = slots;
    });
    if !text.is_empty() {
        change(|_| {});
    }
}

/// With none learned in `slots`, the learned skills and their switch of
/// the volume before's file (`old`). Whether any came.
fn carry_into(slots: &mut Slots, old: &str) -> bool {
    if !slots.known.is_empty() {
        return false;
    }
    let old = parse(old);
    if old.known.is_empty() {
        return false;
    }
    slots.known = old.known;
    slots.learned = old.learned;
    true
}

fn parse(text: &str) -> Slots {
    let mut slots = Slots::default();
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        let n = |k: usize| w.get(k).and_then(|v| v.parse::<i16>().ok());
        match (w.first(), n(1), n(2)) {
            (Some(&"known"), _, _) => {
                slots.known.extend(w[1..].iter().filter_map(|v| v.parse::<i16>().ok()).filter(|&v| v >= 0));
                slots.known.sort_unstable();
                slots.known.dedup();
            }
            (Some(name), Some(cat), Some(id)) => {
                if let Some(d) = NAMES.iter().position(|n| n == name) {
                    slots.items[d] = Some((cat, id));
                }
            }
            (Some(&"orders"), None, None) => slots.orders = w.get(1) == Some(&"on"),
            (Some(&"sprint"), None, None) => slots.sprint = w.get(1) == Some(&"on"),
            (Some(&"learned"), None, None) => slots.learned = w.get(1) == Some(&"on"),
            (Some(&"best"), None, None) => slots.best = w.get(1) == Some(&"first"),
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
    if slots.learned {
        out.push_str("learned on\n");
    }
    if slots.best {
        out.push_str("best first\n");
    }
    if !slots.known.is_empty() {
        let list: Vec<String> = slots.known.iter().map(i16::to_string).collect();
        out.push_str(&format!("known {}\n", list.join(" ")));
    }
    out
}

fn change(f: impl FnOnce(&mut Slots)) {
    let (file, before, body) = with(|s| {
        f(&mut s.slots);
        (s.file.clone(), s.before.clone(), text(&s.slots))
    });
    if let Some(file) = file
        && let Err(e) = place(&file, before.as_deref(), &body)
    {
        eprintln!("piney-fieldui: shortcuts: {e}");
    }
}

/// Writes `body` to `file` when its folder is there, else to `before`; in
/// the folder, takes `before` away. Writes nothing when the file already
/// holds `body`.
fn place(file: &std::path::Path, before: Option<&std::path::Path>, body: &str) -> Result<(), String> {
    let in_folder = file.parent().is_some_and(std::path::Path::is_dir);
    let to = if in_folder { file } else { before.unwrap_or(file) };
    if !std::fs::read_to_string(to).is_ok_and(|t| t == body) {
        std::fs::write(to, body).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    if in_folder && let Some(b) = before.filter(|b| b.exists()) {
        let _ = std::fs::remove_file(b);
    }
    Ok(())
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

/// OPTION's list: whether the sprint is on and that SELECT turns it, and
/// below, whether the learned skills are and that START turns them.
pub fn sprint_hint(m: &mut MenuCtrl) {
    let text: &[u8] = if sprint_on() { b": R1 SPRINT ON" } else { b": R1 SPRINT OFF" };
    crate::menus::item::quick_hint_box(m, 14, &[], text);
    let text: &[u8] = if learned_on() { b": LEARNED SKILLS ON" } else { b": LEARNED SKILLS OFF" };
    crate::menus::item::hint_box_at(m, 17, crate::menus::item::START_PICTURE, 288.0 + LEARNED_HINT_DY, &[], text, None);
}

/// The learned skills' line under the sprint's in OPTION.
const LEARNED_HINT_DY: f32 = 30.0;

thread_local! {
    static LEARNED_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The learned skills on or off for this thread alone, as
/// [`set_orders_here`].
pub fn set_learned_here(on: Option<bool>) {
    LEARNED_HERE.with(|c| c.set(on));
}

/// Kite's Skills pages take the learned skills.
pub fn learned_on() -> bool {
    LEARNED_HERE.with(std::cell::Cell::get).unwrap_or_else(|| with(|s| s.slots.learned))
}

/// START in OPTION's list: the learned skills on or off. Whether on now.
pub fn toggle_learned() -> bool {
    let mut on = false;
    change(|s| {
        s.learned = !s.learned;
        on = s.learned;
    });
    on
}

thread_local! {
    static BEST_HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Best first on or off for this thread alone, as [`set_orders_here`].
pub fn set_best_here(on: Option<bool>) {
    BEST_HERE.with(|c| c.set(on));
}

/// The learned skills' pages put each element's single and area groups'
/// highest level first.
pub fn best_first() -> bool {
    BEST_HERE.with(std::cell::Cell::get).unwrap_or_else(|| with(|s| s.slots.best))
}

/// START in Kite's Skills list (learned skills on): best first or not.
/// Whether on now.
pub fn toggle_best() -> bool {
    let mut on = false;
    change(|s| {
        s.best = !s.best;
        on = s.best;
    });
    on
}

/// The skills learned, lowest first.
pub fn known() -> Vec<i16> {
    with(|s| s.slots.known.clone())
}

/// Frames between looks at Kite's bag and equipment.
const LEARN_EVERY: u32 = 15;

/// Every [`LEARN_EVERY`] frames: the skills of each piece Kite carries or
/// wears and could wear kept ([`learn_skills`]). Draws on nothing of the
/// game's state but reads.
pub fn learn(x: &Ctx) {
    if x.count % LEARN_EVERY != 0 {
        return;
    }
    let raw = &x.texts.pers.equip_raw;
    let spc = piney_battle::param::SpcParam::from_save(&x.save.save, 0);
    learn_skills(&wearable_skills(raw, &spc, (0..items::ITEMS).map(|k| items::save_item(x.save, 0, k))));
}

/// The skills of the pieces among `bag` and `spc`'s equipment that `spc`
/// could wear: its job's weapon category and the armour, up to its job's
/// level (the Equipment page's candidates).
pub fn wearable_skills(
    raw: &crate::menus::equip::EquipRaw,
    spc: &piney_battle::param::SpcParam,
    bag: impl Iterator<Item = Item>,
) -> Vec<i16> {
    let (wcat, max) = crate::menus::equip::job_weapon(i32::from(spc.job));
    let mut out = Vec::new();
    let mut take = |cat: i32, id: i32| {
        if id >= 0 && raw.level(cat, id) <= max {
            // Data Drain (2-5) is the events' to give.
            out.extend(raw.skills(cat, id).into_iter().filter(|&s| s >= 0 && !(2..6).contains(&s)));
        }
    };
    for (cat, k) in [(6, 0), (7, 1), (8, 2), (9, 3)] {
        take(cat, i32::from(spc.equipment[k]));
    }
    if (0..6).contains(&spc.job) {
        take(wcat, i32::from(spc.equipment[4]));
    }
    for it in bag.filter(|it| it.id >= 0 && it.num != 0) {
        let cat = i32::from(it.cat);
        if cat == wcat || (6..10).contains(&cat) {
            take(cat, i32::from(it.id));
        }
    }
    out
}

/// `skills` kept as learned; the file written only when one is new.
pub fn learn_skills(skills: &[i16]) {
    let new = with(|s| skills.iter().any(|v| *v >= 0 && s.slots.known.binary_search(v).is_err()));
    if new {
        change(|s| {
            s.known.extend(skills.iter().filter(|&&v| v >= 0));
            s.known.sort_unstable();
            s.known.dedup();
        });
    }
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
const L1_ALPHA: i32 = 88;
/// `spriteColorTable` 15: black.
const L1_SHADOW: usize = 15;

/// While L1 is held with the shortcuts on it (`World::quick_l1`): what
/// L1 with each direction gives (the orders) listed at the screen's left
/// edge, and Kite's skills on the face buttons at its right, each line
/// with its button at the edge. A skill Kite lacks the SP for is grey.
pub fn disp_l1(m: &mut MenuCtrl, x: &Ctx) {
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
        list(m, L1_SETTINGS[usize::from(right)], right, right, &labels, L1_TOP, None, L1_ALPHA);
    }
}

/// The setting slot (kanji text) the D-Pad's items use.
const ITEM_SETTING: usize = 5;

/// In a field or dungeon with the party's panels up and no menu, the
/// items on the D-Pad listed at the screen's bottom right, each with its
/// direction and how many the bag holds (grey at none, and while L1 is held
/// with the orders on: the D-Pad gives those then). In a wide view the
/// list is right of a third member's panel, L1's skills over it; at 4:3 the
/// panels reach the edge, so it is above them and gives way to L1's names.
pub fn disp_items(m: &mut MenuCtrl, x: &Ctx) {
    let items = with(|s| s.slots.items);
    if items.iter().all(Option::is_none)
        || x.world.game.area == 0
        || m.menu_status != 0
        || m.panel_alpha <= 0
        || (x.world.quick_l1 && !wide())
    {
        return;
    }
    let taken = x.world.quick_l1 && orders_on();
    let label = |key: Option<(i16, i16)>| {
        let (cat, id) = key?;
        let name = x.texts.items.item_name(i32::from(cat), i32::from(id));
        let mut text: Vec<u8> = name.into_iter().take_while(|&c| c != 0).collect();
        let num = find(x, (cat, id)).map_or(0, |(page, row)| {
            let list = items::item_list(&x.texts.items, x.save, 0, i32::from(page));
            list.get(row as usize).map_or(0, |it| i32::from(it.num))
        });
        text.extend_from_slice(format!(" {num}").as_bytes());
        Some((text, if num > 0 && !taken { 7 } else { 0 }))
    };
    let labels = items.map(label);
    let alpha = L1_ALPHA * m.panel_alpha / 128;
    let height = LIST_LINE * labels.iter().flatten().count() as f32;
    let (top, anchor_y) =
        if wide() { (ITEMS_MIDDLE - height / 2.0, Some(448.0)) } else { (ABOVE_PANELS - height, None) };
    list(m, ITEM_SETTING, true, false, &labels, top, anchor_y, alpha);
}

/// Where a list above the party's panels ends: over their condition icons
/// (y 320), below the minimap (to y ~215).
const ABOVE_PANELS: f32 = 316.0;
/// Where both of L1's lists start, so their lines are level.
const L1_TOP: f32 = ABOVE_PANELS - 4.0 * LIST_LINE;
/// The middle of the D-Pad's items beside the panels, in a wide view: that
/// of the panels' HP and SP.
const ITEMS_MIDDLE: f32 = 406.5;
/// A list's text: the glyphs' 8 x 16 cells drawn a little smaller, and the
/// height of a line.
const LIST_CELL: (f32, f32) = (7.0, 14.0);
const LIST_LINE: f32 = 15.0;
/// A row of the slot's text; a line is two (a name of 16 and its count).
const LIST_CELLS: usize = 16;

/// The view is wide enough for a list beside three party panels (they end
/// at x 510, moved left as this list is moved right).
fn wide() -> bool {
    piney_desktop::hud_wide() >= 70.0
}

/// The labels set, listed top to bottom in the slots' order (up, right,
/// down, left) from `top`; at the frame's right or
/// left edge each line's button (`faces`) or direction, the text beside
/// it. In setting slot `k`, translucent with a black shadow. `anchor_y`:
/// the HUD anchor's height (None leaves it at the frame's).
#[allow(clippy::too_many_arguments)]
fn list(
    m: &mut MenuCtrl,
    k: usize,
    right: bool,
    faces: bool,
    labels: &[Option<(Vec<u8>, usize)>; 4],
    top: f32,
    anchor_y: Option<f32>,
    alpha: i32,
) {
    use crate::disp::set_anchor;
    use crate::spr::Anchor;
    let lines: Vec<(usize, &(Vec<u8>, usize))> =
        labels.iter().enumerate().filter_map(|(d, l)| l.as_ref().map(|l| (d, l))).collect();
    // Each label two rows of the slot's text.
    let mut buf = Vec::new();
    let mut widths = Vec::new();
    for (_, (text, _)) in &lines {
        let before = buf.len();
        crate::menus::system::str_cat(&mut buf, text, 2 * LIST_CELLS);
        let used = buf[before..].iter().rposition(|&c| c != b' ').map_or(0, |i| i + 1);
        widths.push(used as f32 * LIST_CELL.0);
    }
    m.setting_text[k] = buf;
    let (edge, mark) = (12.0, 14.0);
    set_anchor(m, Anchor { x: Some(if right { 512.0 } else { 0.0 }), y: anchor_y });
    crate::spr::set_clm(&mut m.setting[k], LIST_CELLS as i32, 0, 0, 1);
    m.setting[k].sx = LIST_CELLS as f32 * LIST_CELL.0;
    m.setting[k].sy = LIST_CELL.1;
    m.setting[k].set_alpha(alpha);
    for (i, &(d, (_, colour))) in lines.iter().enumerate() {
        let y = top + LIST_LINE * i as f32;
        let mx = if right { 512.0 - edge - mark } else { edge };
        let tx = if right { mx - 4.0 - widths[i] } else { edge + mark + 4.0 };
        // A black copy a pixel down and right first, to read on bright
        // ground.
        for (c, off) in [(L1_SHADOW, 1.0), (*colour, 0.0)] {
            let s = &mut m.setting[k];
            s.set_colour(c);
            (s.dx, s.dy) = (tx + off, y + off);
            s.make_packet(2 * i as i32);
            // `make_packet` moved on by the row's width.
            if widths[i] > s.sx {
                s.make_packet(2 * i as i32 + 1);
            }
        }
        // Solid, out at the edge (less only as the panels fade).
        let solid = alpha * 128 / L1_ALPHA;
        if faces {
            let w = &mut m.win;
            crate::window::set_type(w, 2);
            (w.sx, w.sy) = (mark, mark);
            w.set_colour(*colour);
            w.set_alpha(solid);
            (w.dx, w.dy) = (mx, y);
            w.make_packet(crate::menus::skill::QUICK_FACE_CELLS[d]);
            crate::window::set_type(w, 1);
        } else {
            triangle(m, d, mx + mark / 2.0, y + mark / 2.0, *colour, solid);
        }
    }
    set_anchor(m, Anchor::NONE);
}

/// The window texture's white triangle (it points right) about (`x`, `y`),
/// turned to direction `d` (up, right, down, left). Drawn with the window's
/// front sprite (over the menus' windows), put back as it was.
pub(crate) fn triangle(m: &mut MenuCtrl, d: usize, x: f32, y: f32, colour: usize, alpha: i32) {
    let t = &mut m.win_pr;
    let queue = std::mem::take(&mut t.queue);
    let mut was = t.clone();
    was.queue = queue;
    t.set_grid(15, 21, 9.5, 13.0, 160 << 4, 101 << 4, 1);
    (t.cx, t.cy) = (-t.sx / 2.0, -t.sy / 2.0);
    // Its turns are counter-clockwise.
    t.rot = std::f32::consts::FRAC_PI_2 * (1.0 - d as f32);
    t.set_colour(colour);
    t.set_alpha(alpha);
    (t.dx, t.dy) = (x, y);
    t.make_packet(0);
    was.queue.append(&mut t.queue);
    *t = was;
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
            learned: true,
            known: vec![6, 150],
            best: true,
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
    fn learned_skills_keep_and_carry_to_the_next_volume() {
        let s = parse("up 10 3\nlearned on\nknown 153 6 233 6\n");
        assert_eq!((s.learned, s.known.clone()), (true, vec![6, 153, 233]));
        assert_eq!(parse(&text(&s)), s);
        // Mutation's first start: Infection's skills and switch, not its
        // item shortcuts (the ids are the volume's).
        let mut next = parse("cross 45\n");
        assert!(carry_into(&mut next, &text(&s)));
        assert_eq!((next.learned, next.known.clone(), next.items, next.skills[2]), (true, vec![6, 153, 233], [None; 4], Some(45)));
        // Once it has its own, the volume before's are left.
        let mut own = parse("known 7\n");
        assert!(!carry_into(&mut own, &text(&s)));
        assert_eq!(own.known, [7]);
    }

    #[test]
    fn the_file_moves_into_the_save_folder_once_there() {
        let root = std::env::temp_dir().join(format!("piney-quick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let folder = root.join("BASLUS-20267DOTHACK");
        let (file, before) = (folder.join(FILE), root.join("piney-settings-inf.txt"));
        // No save folder yet: kept beside.
        place(&file, Some(&before), "orders on\n").unwrap();
        assert!(before.exists() && !file.exists());
        // The game saved: in the folder, the old one gone.
        std::fs::create_dir_all(&folder).unwrap();
        place(&file, Some(&before), "orders on\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "orders on\n");
        assert!(!before.exists());
        let _ = std::fs::remove_dir_all(&root);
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
