//! The DWARF 1 (`.debug`) Infection's executable carries, as far as the
//! generator reads it: the DIE tree, types, the structs' members and the
//! globals' addresses (`tools/dwarf1.py` has the whole of it).

use std::collections::HashMap;

use crate::elf::Elf;

pub const TAG_ARRAY: u16 = 0x01;
pub const TAG_CLASS: u16 = 0x02;
pub const TAG_ENUM: u16 = 0x04;
pub const TAG_GLOBAL_VARIABLE: u16 = 0x07;
pub const TAG_LOCAL_VARIABLE: u16 = 0x0c;
pub const TAG_MEMBER: u16 = 0x0d;
pub const TAG_POINTER: u16 = 0x0f;
pub const TAG_REFERENCE: u16 = 0x10;
pub const TAG_COMPILE_UNIT: u16 = 0x11;
pub const TAG_STRUCT: u16 = 0x13;
pub const TAG_SUBROUTINE_TYPE: u16 = 0x15;
pub const TAG_TYPEDEF: u16 = 0x16;
pub const TAG_UNION: u16 = 0x17;

pub const AT_SIBLING: u16 = 0x0012;
pub const AT_LOCATION: u16 = 0x0023;
pub const AT_NAME: u16 = 0x0038;
pub const AT_FUND_TYPE: u16 = 0x0055;
pub const AT_MOD_FUND_TYPE: u16 = 0x0063;
pub const AT_USER_DEF_TYPE: u16 = 0x0072;
pub const AT_MOD_U_D_TYPE: u16 = 0x0083;
pub const AT_SUBSCR_DATA: u16 = 0x00a3;
pub const AT_BYTE_SIZE: u16 = 0x00b6;

/// A struct member as `members` lists it: offset, name, type.
pub type Member = (u32, String, String);

/// A bitfield's first bit, counted from the storage unit's least
/// significant (not the most, as DWARF 1 says), and its width.
pub const AT_BIT_OFFSET: u16 = 0x00c5;
pub const AT_BIT_SIZE: u16 = 0x00d6;

const AGGREGATES: [u16; 4] = [TAG_CLASS, TAG_STRUCT, TAG_UNION, TAG_ENUM];

/// An attribute's value, read from the `.debug` bytes.
#[derive(Clone, Copy, Debug)]
enum Value {
    Num(u64),
    /// Where a block's bytes are, in the attributes.
    Block(usize, usize),
    /// Where a string's bytes are (no terminator), in the attributes.
    Str(usize, usize),
}

/// A DIE: its tag, its attributes' bytes (read when asked for, not
/// copied out: the whole tree's attributes held as values were most of
/// the generator's memory, more than a Vita has), and its children.
#[derive(Clone, Copy)]
pub struct Die<'a> {
    pub tag: u16,
    attrs: &'a [u8],
    /// Where `attrs` starts in `.debug`, for [`Dwarf::latin`]'s strings.
    at: usize,
    pub children: &'a [usize],
    latin: Option<&'a HashMap<usize, String>>,
}

impl<'a> Die<'a> {
    fn value(&self, code: u16) -> Option<Value> {
        let b = self.attrs;
        let mut p = 0;
        while p < b.len() {
            let c = u16_at(b, p);
            let (v, q) = read_form(b, p + 2, c & 15).ok()?;
            if c == code {
                return Some(v);
            }
            p = q;
        }
        None
    }

    pub fn num(&self, code: u16) -> Option<u64> {
        match self.value(code)? {
            Value::Num(v) => Some(v),
            _ => None,
        }
    }

    pub fn block(&self, code: u16) -> Option<&'a [u8]> {
        match self.value(code)? {
            Value::Block(s, e) => Some(&self.attrs[s..e]),
            _ => None,
        }
    }

    /// The name, its bytes as Latin-1 (one char a byte).
    pub fn name(&self) -> Option<&'a str> {
        match self.value(AT_NAME)? {
            Value::Str(s, e) => match std::str::from_utf8(&self.attrs[s..e]) {
                Ok(t) if t.is_ascii() => Some(t),
                _ => self.latin?.get(&(self.at + s)).map(String::as_str),
            },
            _ => None,
        }
    }
}

/// A type as dwarf1.py builds it.
#[derive(Clone, Debug)]
pub enum Ty {
    /// A fundamental type (its FT code) or an aggregate or typedef (its DIE).
    Fund(u16),
    Named(usize),
    Ptr(Box<Ty>),
    /// A C++ reference: no table holds one.
    Ref,
    Cv(Box<Ty>),
    Array(Option<u32>, Box<Ty>),
    Func,
    Unknown,
}

/// The fundamental types' C names.
pub fn fund_name(ft: u16) -> &'static str {
    match ft {
        0x01 => "char",
        0x02 => "signed char",
        0x03 => "unsigned char",
        0x04 | 0x05 => "short",
        0x06 => "unsigned short",
        0x07 | 0x08 => "int",
        0x09 => "unsigned int",
        0x0a | 0x0b => "long",
        0x0c => "unsigned long",
        0x0d => "void *",
        0x0e => "float",
        0x0f => "double",
        0x14 => "void",
        0x15 => "bool",
        0x8008 | 0x8108 => "long long",
        0x8208 => "unsigned long long",
        _ => "?",
    }
}

fn u16_at(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}

fn u32_at(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(b[p..p + 4].try_into().unwrap())
}

fn read_form(b: &[u8], p: usize, form: u16) -> Result<(Value, usize), String> {
    let need = |n: usize| if p + n <= b.len() { Ok(()) } else { Err(format!("an attribute runs past its DIE at 0x{p:x}")) };
    Ok(match form {
        1 | 2 | 6 => {
            need(4)?;
            (Value::Num(u64::from(u32_at(b, p))), p + 4)
        }
        5 => {
            need(2)?;
            (Value::Num(u64::from(u16_at(b, p))), p + 2)
        }
        7 => {
            need(8)?;
            (Value::Num(u64::from_le_bytes(b[p..p + 8].try_into().unwrap())), p + 8)
        }
        3 => {
            need(2)?;
            let k = u16_at(b, p) as usize;
            need(2 + k)?;
            (Value::Block(p + 2, p + 2 + k), p + 2 + k)
        }
        4 => {
            need(4)?;
            let k = u32_at(b, p) as usize;
            need(4 + k)?;
            (Value::Block(p + 4, p + 4 + k), p + 4 + k)
        }
        8 => {
            let q = b[p..].iter().position(|&c| c == 0).map(|n| p + n).ok_or("an unended string")?;
            (Value::Str(p, q), q + 1)
        }
        _ => return Err(format!("unknown form {form}")),
    })
}

/// The location expression's operations: (op, operand).
pub fn loc_ops(b: &[u8]) -> Vec<(u8, Option<u32>)> {
    let mut out = Vec::new();
    let mut p = 0;
    while p < b.len() {
        let op = b[p];
        p += 1;
        if [1, 2, 3, 4, 0x80].contains(&op) && p + 4 <= b.len() {
            out.push((op, Some(u32_at(b, p))));
            p += 4;
        } else {
            out.push((op, None));
        }
    }
    out
}

/// A DIE as [`Dwarf`] keeps it: where it is in `.debug`, and its children.
struct Entry {
    tag: u16,
    /// Its offset (what references name), its attributes' start and end.
    off: u32,
    attrs: u32,
    end: u32,
    /// Its children: `kids[first..first + count]`.
    first: u32,
    count: u32,
}

pub struct Dwarf {
    /// The `.debug` section.
    buf: Vec<u8>,
    /// Every DIE, in the section's order (so by offset).
    dies: Vec<Entry>,
    kids: Vec<usize>,
    /// Strings that are not ASCII, as Latin-1, by their offset.
    latin: HashMap<usize, String>,
    /// The compile units, in order.
    pub cus: Vec<usize>,
}

impl Dwarf {
    pub fn read(elf: &Elf) -> Result<Dwarf, String> {
        let sec = elf.sections.iter().find(|s| s.name == ".debug").ok_or("no .debug section")?;
        let buf = elf.data[sec.offset as usize..(sec.offset + sec.size) as usize].to_vec();
        let n = buf.len();
        let mut dies: Vec<Entry> = Vec::new();
        // Each DIE's parent (u32::MAX for the root's).
        let mut parents: Vec<u32> = Vec::new();
        let mut latin = HashMap::new();
        // (parent die, its children's end); None is the root.
        let mut stack: Vec<(Option<usize>, usize)> = vec![(None, n)];
        let mut off = 0usize;
        while off < n {
            while stack.len() > 1 && off >= stack.last().unwrap().1 {
                stack.pop();
            }
            if n - off < 4 {
                break;
            }
            let length = u32_at(&buf, off) as usize;
            if length < 8 {
                off += length.max(4);
                continue;
            }
            let end = off + length;
            if end > n {
                return Err(format!("DIE at 0x{off:x} runs past .debug"));
            }
            let tag = u16_at(&buf, off + 4);
            // Every attribute read once here, so that later reads cannot
            // fail; the strings that are not ASCII kept as Latin-1.
            let attrs = &buf[off + 6..end];
            let mut p = 0;
            let mut sib = None;
            while p < attrs.len() {
                let code = u16_at(attrs, p);
                let (v, q) = read_form(attrs, p + 2, code & 15)?;
                match v {
                    Value::Num(s) if code == AT_SIBLING => sib = Some(s),
                    Value::Str(s, e) if !attrs[s..e].is_ascii() => {
                        latin.insert(off + 6 + s, attrs[s..e].iter().map(|&c| c as char).collect());
                    }
                    _ => {}
                }
                p = q;
            }
            let i = dies.len();
            dies.push(Entry { tag, off: off as u32, attrs: (off + 6) as u32, end: end as u32, first: 0, count: 0 });
            parents.push(stack.last().unwrap().0.map_or(u32::MAX, |p| p as u32));
            if let Some(sib) = sib
                && sib as usize > end
            {
                stack.push((Some(i), sib as usize));
            }
            off = end;
        }
        // The children lists, each in order, packed in one.
        for &p in &parents {
            if p != u32::MAX {
                dies[p as usize].count += 1;
            }
        }
        let mut at = 0u32;
        for d in &mut dies {
            d.first = at;
            at += d.count;
        }
        let mut kids = vec![0usize; at as usize];
        let mut fill: Vec<u32> = dies.iter().map(|d| d.first).collect();
        let mut roots = Vec::new();
        for (i, &p) in parents.iter().enumerate() {
            if p == u32::MAX {
                roots.push(i);
            } else {
                kids[fill[p as usize] as usize] = i;
                fill[p as usize] += 1;
            }
        }
        let cus = roots.into_iter().filter(|&i| dies[i].tag == TAG_COMPILE_UNIT).collect();
        Ok(Dwarf { buf, dies, kids, latin, cus })
    }

    /// DIEs in all.
    pub fn len(&self) -> usize {
        self.dies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.dies.is_empty()
    }

    pub fn die(&self, i: usize) -> Die<'_> {
        let e = &self.dies[i];
        Die {
            tag: e.tag,
            attrs: &self.buf[e.attrs as usize..e.end as usize],
            at: e.attrs as usize,
            children: &self.kids[e.first as usize..(e.first + e.count) as usize],
            latin: Some(&self.latin),
        }
    }

    /// Every DIE, in order.
    pub fn iter(&self) -> impl Iterator<Item = Die<'_>> {
        (0..self.dies.len()).map(|i| self.die(i))
    }

    /// The DIE at `.debug` offset `off`.
    fn by_off(&self, off: u32) -> Option<usize> {
        self.dies.binary_search_by_key(&off, |e| e.off).ok()
    }

    /// A DIE's type attribute.
    pub fn type_of(&self, d: &Die) -> Option<Ty> {
        if let Some(ft) = d.num(AT_FUND_TYPE) {
            return Some(Ty::Fund(ft as u16));
        }
        if let Some(r) = d.num(AT_USER_DEF_TYPE) {
            return Some(self.udt(r as u32));
        }
        if let Some(b) = d.block(AT_MOD_FUND_TYPE) {
            return Some(modified(&b[..b.len() - 2], Ty::Fund(u16_at(b, b.len() - 2))));
        }
        if let Some(b) = d.block(AT_MOD_U_D_TYPE) {
            return Some(modified(&b[..b.len() - 4], self.udt(u32_at(b, b.len() - 4))));
        }
        None
    }

    fn udt(&self, r: u32) -> Ty {
        let Some(i) = self.by_off(r) else { return Ty::Unknown };
        let d = self.die(i);
        match d.tag {
            t if AGGREGATES.contains(&t) || t == TAG_TYPEDEF => Ty::Named(i),
            TAG_ARRAY => self.array_type(&d),
            TAG_SUBROUTINE_TYPE => Ty::Func,
            TAG_POINTER => Ty::Ptr(Box::new(self.type_of(&d).unwrap_or(Ty::Fund(0x14)))),
            TAG_REFERENCE => Ty::Ref,
            _ => Ty::Unknown,
        }
    }

    fn array_type(&self, d: &Die) -> Ty {
        let b = d.block(AT_SUBSCR_DATA).unwrap_or_default();
        let mut p = 0;
        let mut dims: Vec<(Option<u32>, Option<u32>)> = Vec::new();
        let mut elem = None;
        while p < b.len() {
            let fmt = b[p];
            p += 1;
            if fmt == 8 {
                let code = u16_at(b, p);
                if let Ok((_, q)) = read_form(b, p + 2, code & 15) {
                    let one = Die { tag: 0, attrs: &b[p..q], at: 0, children: &[], latin: None };
                    elem = self.type_of(&one);
                }
                break;
            }
            p += if fmt & 4 != 0 { 4 } else { 2 };
            let mut bounds = [None, None];
            for (k, expr) in [fmt & 2, fmt & 1].into_iter().enumerate() {
                if expr != 0 {
                    let k2 = u16_at(b, p) as usize;
                    p += 2 + k2;
                } else {
                    bounds[k] = Some(u32_at(b, p));
                    p += 4;
                }
            }
            dims.push((bounds[0], bounds[1]));
        }
        let mut t = elem.unwrap_or(Ty::Unknown);
        for (lo, hi) in dims.into_iter().rev() {
            let n = match (lo, hi) {
                (Some(lo), Some(hi)) if hi != 0xffff_ffff => Some(hi - lo + 1),
                _ => None,
            };
            t = Ty::Array(n, Box::new(t));
        }
        t
    }

    /// Every class, struct, union or enum DIE called `name`, in order.
    pub fn aggregates(&self, name: &str) -> Vec<usize> {
        let name = name.rsplit("::").next().unwrap_or(name);
        (0..self.dies.len())
            .filter(|&i| AGGREGATES.contains(&self.dies[i].tag) && self.die(i).name() == Some(name))
            .collect()
    }

    /// Each global and file static with an address: (address, its type).
    pub fn globals(&self) -> Vec<(u32, Ty)> {
        let mut out = Vec::new();
        for &cu in &self.cus {
            for &i in self.die(cu).children {
                let d = self.die(i);
                if d.tag != TAG_GLOBAL_VARIABLE && d.tag != TAG_LOCAL_VARIABLE {
                    continue;
                }
                let Some(t) = self.type_of(&d) else { continue };
                if matches!(t, Ty::Func) {
                    continue;
                }
                let ops = d.block(AT_LOCATION).map(loc_ops).unwrap_or_default();
                if let Some(&(3, Some(addr))) = ops.first()
                    && addr != 0
                {
                    out.push((addr, t));
                }
            }
        }
        out
    }

    /// The globals named `name`: (address, type).
    pub fn global_named(&self, name: &str) -> Vec<(u32, Ty)> {
        let mut out = Vec::new();
        for &cu in &self.cus {
            for &i in self.die(cu).children {
                let d = self.die(i);
                if (d.tag != TAG_GLOBAL_VARIABLE && d.tag != TAG_LOCAL_VARIABLE) || d.name() != Some(name) {
                    continue;
                }
                let (Some(t), Some(&(3, Some(addr)))) =
                    (self.type_of(&d), d.block(AT_LOCATION).map(loc_ops).unwrap_or_default().first())
                else {
                    continue;
                };
                out.push((addr, t));
            }
        }
        out
    }

    /// A type as C writes it.
    pub fn describe(&self, t: &Ty) -> String {
        match t {
            Ty::Fund(f) => fund_name(*f).to_string(),
            Ty::Named(i) => self.die(*i).name().unwrap_or("<anon>").to_string(),
            Ty::Ptr(x) => format!("{} *", self.describe(x)),
            Ty::Ref => "&".into(),
            Ty::Cv(x) => self.describe(x),
            Ty::Array(n, x) => format!("{}[{}]", self.describe(x), n.map_or(String::new(), |n| n.to_string())),
            Ty::Func => "function".into(),
            Ty::Unknown => "?".into(),
        }
    }

    /// A struct's members: (offset, name, type), and its size.
    pub fn members(&self, name: &str) -> Option<(Vec<Member>, u64)> {
        let d = self.die(*self.aggregates(name).first()?);
        let mut out = Vec::new();
        for &c in d.children {
            let c = self.die(c);
            if c.tag == TAG_MEMBER {
                let t = self.type_of(&c).unwrap_or(Ty::Unknown);
                out.push((member_offset(&c).unwrap_or(0), c.name().unwrap_or("").to_string(), self.describe(&t)));
            }
        }
        Some((out, d.num(AT_BYTE_SIZE).unwrap_or(0)))
    }
}

/// A struct member's offset (`CONST n; ADD`).
pub fn member_offset(d: &Die) -> Option<u32> {
    let ops = loc_ops(d.block(AT_LOCATION)?);
    match ops[..] {
        [(4, Some(n)), (7, None)] => Some(n),
        _ => None,
    }
}

fn modified(mods: &[u8], t: Ty) -> Ty {
    // Listed outermost first.
    let mut t = t;
    for &m in mods.iter().rev() {
        t = match m {
            1 => Ty::Ptr(Box::new(t)),
            2 => Ty::Ref,
            _ => Ty::Cv(Box::new(t)),
        };
    }
    t
}
