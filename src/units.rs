//! Which source file each function and variable comes from, from the
//! `.debug_info` section that `gcc -g` writes. Versions 2 to 5 of DWARF, 32-bit.

use crate::elf::Elf;
use crate::lines::Reader;
use std::collections::{BTreeMap, HashMap};

/// Attributes that are read in all; more than any firmware has.
const MOST: usize = 200_000_000;
/// Declarations of entries that are read in all, as units may share them.
const MOST_KINDS: usize = 20_000_000;

const COMPILE_UNIT: u64 = 0x11;
const SUBPROGRAM: u64 = 0x2e;
const VARIABLE: u64 = 0x34;
const LOCATION: u64 = 0x02;
const NAME: u64 = 0x03;
const LOW_PC: u64 = 0x11;
const COMP_DIR: u64 = 0x1b;

/// One kind of entry: its tag, and each attribute with its form.
type Kinds = HashMap<u64, (u64, Vec<(u64, u64)>)>;

enum Data<'a> {
    Text(&'a [u8]),
    Address(u32),
    Block(&'a [u8]),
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
        0x0d | 0x0f | 0x15 | 0x1a | 0x1b | 0x22 | 0x23 => {
            info.number()?;
            Some(Data::Other)
        }
        // Flags that are only present, and values kept with the declaration
        0x19 | 0x21 => Some(Data::Other),
        0x0b | 0x0c | 0x11 | 0x25 | 0x29 => skip(info, 1),
        0x05 | 0x12 | 0x26 | 0x2a => skip(info, 2),
        0x27 | 0x2b => skip(info, 3),
        // In version 2, a reference has the size of an address.
        0x10 if unit.version == 2 => skip(info, unit.address.into()),
        0x06 | 0x10 | 0x13 | 0x17 | 0x1c | 0x1d | 0x28 | 0x2c | 0x1f20 | 0x1f21 => skip(info, 4),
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
        table.byte()?; // whether it has children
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
        found.insert(code, (tag, attributes));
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

/// The source file for the address of each function and variable.
pub fn files(elf: &Elf) -> BTreeMap<u32, String> {
    let mut found = BTreeMap::new();
    let (Some(info), Some(all_kinds)) = (elf.section(".debug_info"), elf.section(".debug_abbrev"))
    else {
        return found;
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
            let kinds = kinds.as_ref()?;
            let unit = Unit { version, address };
            let mut file = None;
            while !info.0.is_empty() {
                let code = info.number()?;
                if code == 0 {
                    continue;
                }
                let (tag, attributes) = kinds.get(&code)?;
                left = left.checked_sub(attributes.len() + 1)?;
                let (mut name, mut folder): (&[u8], &[u8]) = (b"", b"");
                for (attribute, form) in attributes {
                    let data = read(&mut info, *form, &unit, strings, line_strings)?;
                    let place = match (*tag, *attribute, data) {
                        (COMPILE_UNIT, NAME, Data::Text(text)) => {
                            name = text;
                            continue;
                        }
                        (COMPILE_UNIT, COMP_DIR, Data::Text(text)) => {
                            folder = text;
                            continue;
                        }
                        (SUBPROGRAM, LOW_PC, Data::Address(at)) => at,
                        // DW_OP_addr and nothing else
                        (VARIABLE, LOCATION, Data::Block([0x03, a, b, c, d])) => {
                            u32::from_le_bytes([*a, *b, *c, *d])
                        }
                        _ => continue,
                    };
                    // Code that the linker removed is still described, at 0.
                    if let Some(file) = file.as_ref().filter(|_| place != 0) {
                        found.entry(place).or_insert_with(|| String::clone(file));
                    }
                }
                if *tag == COMPILE_UNIT {
                    file = (1..LONGEST)
                        .contains(&(name.len() + folder.len()))
                        .then(|| path(name, folder))
                        .filter(|_| !name.is_empty());
                }
            }
            Some(())
        };
        let _ = read_unit();
        if left == 0 || kinds_left == 0 {
            break;
        }
    }
    found
}
