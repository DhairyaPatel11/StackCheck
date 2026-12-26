//! Which source file each function and variable comes from, from the
//! `.debug_info` section that `gcc -g` writes. Versions 2 to 5 of DWARF, 32-bit.

use crate::elf::Elf;
use crate::lines::Reader;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Attributes that are read in all; more than any firmware has.
const MOST: usize = 200_000_000;
/// Declarations of entries that are read in all, as units may share them.
const MOST_KINDS: usize = 20_000_000;

const COMPILE_UNIT: u64 = 0x11;
const SUBPROGRAM: u64 = 0x2e;
const VARIABLE: u64 = 0x34;
const CONST_VALUE: u64 = 0x1c;
const ORIGIN: u64 = 0x31;
const DECLARATION: u64 = 0x3c;
const EXTERNAL: u64 = 0x3f;
const LOCATION: u64 = 0x02;
const NAME: u64 = 0x03;
const LOW_PC: u64 = 0x11;
const COMP_DIR: u64 = 0x1b;
const SPECIFICATION: u64 = 0x47;
const TYPE: u64 = 0x49;

const ENUMERATION: u64 = 0x04;
const POINTER: u64 = 0x0f;
const TYPEDEF: u64 = 0x16;
const BASE: u64 = 0x24;
const CONST: u64 = 0x26;
const VOLATILE: u64 = 0x35;

/// One kind of entry: its tag, whether others are inside, and each attribute
/// with its form.
type Kinds = HashMap<u64, (u64, bool, Vec<(u64, u64)>)>;

enum Data<'a> {
    Text(&'a [u8]),
    Address(u32),
    Block(&'a [u8]),
    /// Another entry of the same unit, counted from its start.
    Entry(u32),
    Other,
}

struct Unit {
    version: u16,
    address: u8,
}

fn text_at(table: &[u8], at: u32) -> Option<&[u8]> {
    Reader(table.get(at as usize..)?).string()
}

fn read<'a>(
    info: &mut Reader<'a>,
    mut form: u64,
    unit: &Unit,
    strings: &'a [u8],
    line_strings: &'a [u8],
) -> Option<Data<'a>> {
    // DW_FORM_indirect: the form is in front of the value.
    for _ in 0..4 {
        if form != 0x16 {
            break;
        }
        form = info.number()?;
    }
    let skip = |info: &mut Reader<'a>, count: usize| info.take(count).map(|_| Data::Other);
    match form {
        0x01 if unit.address == 4 => info.word().map(Data::Address),
        0x01 => None,
        0x03 => {
            let size = info.half()?;
            info.take(size.into()).map(Data::Block)
        }
        0x04 => {
            let size = info.word()?;
            info.take(size as usize).map(Data::Block)
        }
        0x0a => {
            let size = info.byte()?;
            info.take(size.into()).map(Data::Block)
        }
        0x09 | 0x18 => {
            let size = usize::try_from(info.number()?).ok()?;
            info.take(size).map(Data::Block)
        }
        0x08 => info.string().map(Data::Text),
        0x0e => info
            .word()
            .map(|at| text_at(strings, at).map_or(Data::Other, Data::Text)),
        0x1f => info
            .word()
            .map(|at| text_at(line_strings, at).map_or(Data::Other, Data::Text)),
        0x11 => info.byte().map(|at| Data::Entry(at.into())),
        0x12 => info.half().map(|at| Data::Entry(at.into())),
        0x13 => info.word().map(Data::Entry),
        0x15 => {
            let at = info.number()?;
            Some(u32::try_from(at).map_or(Data::Other, Data::Entry))
        }
        0x0d | 0x0f | 0x1a | 0x1b | 0x22 | 0x23 => {
            info.number()?;
            Some(Data::Other)
        }
        // Flags that are only present, and values kept with the declaration
        0x19 | 0x21 => Some(Data::Other),
        0x0b | 0x0c | 0x25 | 0x29 => skip(info, 1),
        0x05 | 0x26 | 0x2a => skip(info, 2),
        0x27 | 0x2b => skip(info, 3),
        // In version 2, a reference has the size of an address.
        0x10 if unit.version == 2 => skip(info, unit.address.into()),
        0x06 | 0x10 | 0x17 | 0x1c | 0x1d | 0x28 | 0x2c | 0x1f20 | 0x1f21 => skip(info, 4),
        0x07 | 0x14 | 0x20 | 0x24 => skip(info, 8),
        0x1e => skip(info, 16),
        _ => None,
    }
}

fn kinds(table: &[u8], left: &mut usize) -> Option<Kinds> {
    let mut table = Reader(table);
    let mut found = Kinds::new();
    loop {
        let code = table.number()?;
        if code == 0 {
            return Some(found);
        }
        let tag = table.number()?;
        let holds = table.byte()? != 0;
        let mut attributes = Vec::new();
        loop {
            *left = left.checked_sub(1)?;
            let (name, form) = (table.number()?, table.number()?);
            if form == 0x21 {
                table.number()?;
            }
            if (name, form) == (0, 0) {
                break;
            }
            attributes.push((name, form));
        }
        found.insert(code, (tag, holds, attributes));
    }
}

/// Longer paths are damage, and one could be repeated for every function.
const LONGEST: usize = 600;

/// The path as the compiler got it, with `/`, and the folder it ran in.
fn path(name: &[u8], folder: &[u8]) -> String {
    let name = String::from_utf8_lossy(name).replace('\\', "/");
    if name.starts_with('/') || name.contains(':') || folder.is_empty() {
        return name;
    }
    format!(
        "{}/{name}",
        String::from_utf8_lossy(folder).replace('\\', "/")
    )
}

/// One entry: its tag and what of it is used here.
#[derive(Default)]
struct Entry<'a> {
    tag: u64,
    name: &'a [u8],
    folder: &'a [u8],
    address: Option<u32>,
    /// The entry with its type
    kind: Option<u32>,
    /// The declaration that this one completes
    declared: Option<u32>,
    /// It has a place or a fixed value, or belongs to another file too.
    present: bool,
    /// Other entries are inside.
    holds: bool,
    /// How many entries it is inside of; 1 for what is in the file itself
    depth: u32,
}

/// Everything needed to read an entry of a unit.
struct Source<'a> {
    /// From the version on, which is 4 bytes after the start of the unit.
    data: &'a [u8],
    unit: Unit,
    kinds: &'a Kinds,
    strings: &'a [u8],
    line_strings: &'a [u8],
}

impl<'a> Source<'a> {
    fn entry(&self, info: &mut Reader<'a>, left: &mut usize) -> Option<Entry<'a>> {
        let mut entry = Entry::default();
        let code = info.number()?;
        if code == 0 {
            return Some(entry);
        }
        let (tag, holds, attributes) = self.kinds.get(&code)?;
        (entry.tag, entry.holds) = (*tag, *holds);
        *left = left.checked_sub(attributes.len() + 1)?;
        for (attribute, form) in attributes {
            let data = read(info, *form, &self.unit, self.strings, self.line_strings)?;
            entry.present |= matches!(*attribute, LOCATION | CONST_VALUE | DECLARATION | EXTERNAL);
            match (*attribute, data) {
                (NAME, Data::Text(text)) => entry.name = text,
                (COMP_DIR, Data::Text(text)) => entry.folder = text,
                (LOW_PC, Data::Address(at)) if *tag == SUBPROGRAM => entry.address = Some(at),
                // DW_OP_addr and nothing else
                (LOCATION, Data::Block([0x03, a, b, c, d])) if *tag == VARIABLE => {
                    entry.address = Some(u32::from_le_bytes([*a, *b, *c, *d]));
                }
                (TYPE, Data::Entry(at)) => entry.kind = Some(at),
                (SPECIFICATION | ORIGIN, Data::Entry(at)) => entry.declared = Some(at),
                _ => {}
            }
        }
        // Code that the linker removed is still described, at 0.
        entry.address = entry.address.filter(|at| *at != 0);
        Some(entry)
    }

    fn at(&self, at: u32, left: &mut usize) -> Option<Entry<'a>> {
        let mut info = Reader(self.data.get((at as usize).checked_sub(4)?..)?);
        self.entry(&mut info, left)
    }
}

/// Calls `each` for all entries of all units.
fn visit(elf: &Elf, each: &mut dyn FnMut(&Source<'_>, &Entry<'_>, &mut usize)) {
    let (Some(info), Some(all_kinds)) = (elf.section(".debug_info"), elf.section(".debug_abbrev"))
    else {
        return;
    };
    let strings = elf.section(".debug_str").unwrap_or_default();
    let line_strings = elf.section(".debug_line_str").unwrap_or_default();
    let mut known: HashMap<u32, Option<Kinds>> = HashMap::new();
    let (mut left, mut kinds_left) = (MOST, MOST_KINDS);
    let mut rest = Reader(info);
    while let Some(size) = rest.word() {
        let Some(unit) = rest.take(size as usize) else {
            break;
        };
        // What cannot be read has no file; the next unit may be fine.
        let mut read_unit = || -> Option<()> {
            let mut info = Reader(unit);
            let version = info.half()?;
            let (at, address) = match version {
                2..=4 => (info.word()?, info.byte()?),
                5 if info.byte()? == 1 => {
                    let address = info.byte()?;
                    (info.word()?, address)
                }
                _ => return None,
            };
            let kinds = known.entry(at).or_insert_with(|| {
                all_kinds
                    .get(at as usize..)
                    .and_then(|table| kinds(table, &mut kinds_left))
            });
            let source = Source {
                data: unit,
                unit: Unit { version, address },
                kinds: kinds.as_ref()?,
                strings,
                line_strings,
            };
            let mut depth = 0u32;
            while !info.0.is_empty() {
                let mut entry = source.entry(&mut info, &mut left)?;
                if entry.tag == 0 {
                    depth = depth.saturating_sub(1);
                    continue;
                }
                entry.depth = depth;
                depth += u32::from(entry.holds);
                each(&source, &entry, &mut left);
            }
            Some(())
        };
        let _ = read_unit();
        if left == 0 || kinds_left == 0 {
            break;
        }
    }
}

/// The source file for the address of each function and variable.
pub fn files(elf: &Elf) -> BTreeMap<u32, String> {
    let mut found = BTreeMap::new();
    let mut file: Option<String> = None;
    visit(elf, &mut |_, entry, _| {
        if entry.tag == COMPILE_UNIT {
            file = (1..LONGEST)
                .contains(&(entry.name.len() + entry.folder.len()))
                .then(|| path(entry.name, entry.folder))
                .filter(|_| !entry.name.is_empty());
        }
        if let (Some(address), Some(file)) = (entry.address, &file) {
            found.entry(address).or_insert_with(|| file.clone());
        }
    });
    found
}

/// How a variable is declared.
#[derive(Clone, Copy, PartialEq)]
enum Declared {
    Plain,
    Const,
    Volatile,
}

/// Only known if the type is a number, a pointer or an enumeration.
fn declared(source: &Source<'_>, entry: &Entry<'_>, left: &mut usize) -> Option<Declared> {
    let mut found = Declared::Plain;
    let mut kind = entry.kind.or_else(|| {
        let declared = source.at(entry.declared?, left)?;
        declared.kind
    });
    // Names for types, and `const`, can be on top of each other.
    for _ in 0..20 {
        let next = source.at(kind?, left)?;
        match next.tag {
            VOLATILE => return Some(Declared::Volatile),
            BASE | ENUMERATION | POINTER => return Some(found),
            CONST => (found, kind) = (Declared::Const, next.kind),
            TYPEDEF => kind = next.kind,
            _ => return None,
        }
    }
    None
}

/// Whether variables are declared `volatile`, for those whose type is a
/// number, a pointer or an enumeration. Members of a structure are not known.
pub fn volatile(elf: &Elf, wanted: &BTreeSet<u32>) -> BTreeMap<u32, bool> {
    let mut found = BTreeMap::new();
    visit(elf, &mut |source, entry, left| {
        let Some(address) = entry.address.filter(|at| wanted.contains(at)) else {
            return;
        };
        if entry.tag != VARIABLE {
            return;
        }
        match declared(source, entry, left) {
            Some(Declared::Volatile) => {
                found.insert(address, true);
            }
            Some(_) => {
                found.entry(address).or_insert(false);
            }
            None => {}
        }
    });
    found
}

/// What the compiler was told about some functions, and left out near them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Told {
    /// The function gives something back to its caller.
    pub returns: bool,
    /// Variables of the same file that are nowhere in the firmware. They are
    /// `static`, and neither `volatile` nor `const`.
    pub removed: Vec<String>,
}

/// More names than these help nobody.
const MOST_REMOVED: usize = 5;

pub fn told(elf: &Elf, wanted: &BTreeSet<u32>) -> BTreeMap<u32, Told> {
    let mut found: BTreeMap<u32, Told> = BTreeMap::new();
    let mut here: BTreeSet<u32> = BTreeSet::new();
    let mut removed: Vec<String> = Vec::new();
    let mut close = |here: &mut BTreeSet<u32>, removed: &mut Vec<String>| {
        for address in std::mem::take(here) {
            found
                .entry(address)
                .or_default()
                .removed
                .clone_from(removed);
        }
        removed.clear();
    };
    let mut returns: BTreeMap<u32, bool> = BTreeMap::new();
    visit(elf, &mut |source, entry, left| match entry.tag {
        COMPILE_UNIT => close(&mut here, &mut removed),
        SUBPROGRAM => {
            if let Some(address) = entry.address.map(|a| a & !1).filter(|a| wanted.contains(a)) {
                let typed = entry.kind.is_some()
                    || entry
                        .declared
                        .and_then(|at| source.at(at, left))
                        .is_some_and(|d| d.kind.is_some());
                returns.insert(address, typed);
                here.insert(address);
            }
        }
        VARIABLE
            if entry.depth == 1
                && !entry.present
                && removed.len() < MOST_REMOVED
                && (1..LONGEST).contains(&entry.name.len())
                && declared(source, entry, left) == Some(Declared::Plain) =>
        {
            removed.push(String::from_utf8_lossy(entry.name).into_owned());
        }
        _ => {}
    });
    close(&mut here, &mut removed);
    for (address, typed) in returns {
        found.entry(address).or_default().returns = typed;
    }
    found
}
