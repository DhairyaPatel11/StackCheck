//! Source files and lines of addresses, from the `.debug_line` section that
//! `gcc -g` writes. Versions 2 to 5 of DWARF, 32-bit.

use crate::elf::Elf;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// As the compiler wrote it.
    pub file: String,
    pub line: u32,
}

impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    pub(crate) fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    pub(crate) fn half(&mut self) -> Option<u16> {
        let bytes = self.take(2)?;
        Some(u16::from_le_bytes(bytes.try_into().ok()?))
    }

    pub(crate) fn word(&mut self) -> Option<u32> {
        let bytes = self.take(4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    /// ULEB128; bits beyond 64 are lost.
    pub(crate) fn number(&mut self) -> Option<u64> {
        let (mut value, mut shift) = (0u64, 0);
        loop {
            let byte = self.byte()?;
            if shift < 64 {
                value |= u64::from(byte & 0x7f) << shift;
            }
            shift += 7;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
    }

    /// SLEB128
    pub(crate) fn signed(&mut self) -> Option<i64> {
        let (mut value, mut shift) = (0i64, 0);
        loop {
            let byte = self.byte()?;
            if shift < 64 {
                value |= i64::from(byte & 0x7f) << shift;
            }
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    value |= -1 << shift;
                }
                return Some(value);
            }
        }
    }

    pub(crate) fn string(&mut self) -> Option<&'a [u8]> {
        let end = self.0.iter().position(|b| *b == 0)?;
        let text = self.take(end)?;
        self.take(1)?;
        Some(text)
    }
}

/// Strings are looked up only when they are needed: a small damaged file can
/// name one long string many times.
#[derive(Clone, Copy)]
enum Text<'a> {
    Here(&'a [u8]),
    There(&'a [u8], usize),
}

impl Text<'_> {
    fn get(&self) -> Option<String> {
        let bytes = match self {
            Text::Here(bytes) => bytes,
            Text::There(table, at) => Reader(table.get(*at..)?).string()?,
        };
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

#[derive(Default)]
struct Names<'a> {
    folders: Vec<Text<'a>>,
    files: Vec<(Text<'a>, usize)>,
    /// Since version 5, files count from 0, and folder 0 is where GCC ran.
    from_zero: bool,
}

impl Names<'_> {
    fn file(&self, number: u64) -> Option<String> {
        let number = usize::try_from(number).ok()?;
        let first = usize::from(!self.from_zero);
        let (name, folder) = self.files.get(number.checked_sub(first)?)?;
        let name = name.get()?;
        let absolute = name.starts_with('/') || name.starts_with('\\') || name.contains(':');
        if absolute || *folder == 0 {
            return Some(name);
        }
        let folder = self.folders.get(folder - first)?.get()?;
        Some(format!("{folder}/{name}"))
    }
}

struct Sections<'a> {
    strings: &'a [u8],
    line_strings: &'a [u8],
}

/// One of the two lists of version 5.
fn entries<'a>(unit: &mut Reader<'a>, all: &Sections<'a>) -> Option<Vec<(Text<'a>, usize)>> {
    let mut format = Vec::new();
    for _ in 0..unit.byte()? {
        format.push((unit.number()?, unit.number()?));
    }
    let count = unit.number()?;
    let mut found = Vec::new();
    if format.is_empty() {
        return (count == 0).then_some(found);
    }
    for _ in 0..count {
        let (mut name, mut folder) = (Text::Here(b""), 0);
        for (kind, form) in &format {
            let mut text = None;
            let mut number = 0;
            // Every form takes at least one byte, so the loop ends.
            match form {
                0x08 => text = Some(Text::Here(unit.string()?)),
                0x0e => text = Some(Text::There(all.strings, unit.word()? as usize)),
                0x1f => text = Some(Text::There(all.line_strings, unit.word()? as usize)),
                0x0f => number = unit.number()?,
                0x0b => number = unit.byte()?.into(),
                0x05 => number = unit.half()?.into(),
                0x06 => number = unit.word()?.into(),
                0x07 => drop(unit.take(8)?),
                0x1e => drop(unit.take(16)?),
                0x09 => {
                    let size = usize::try_from(unit.number()?).ok()?;
                    unit.take(size)?;
                }
                _ => return None,
            }
            match (kind, text) {
                (1, Some(text)) => name = text,
                (2, _) => folder = usize::try_from(number).ok()?,
                _ => {}
            }
        }
        found.push((name, folder));
    }
    Some(found)
}

/// Finds the lines of all `addresses` in one pass. `None` if the debug
/// information does not say.
pub fn find(elf: &Elf, addresses: &[u32]) -> Vec<Option<Line>> {
    let mut found = vec![None; addresses.len()];
    let Some(data) = elf.section(".debug_line") else {
        return found;
    };
    let all = Sections {
        strings: elf.section(".debug_str").unwrap_or_default(),
        line_strings: elf.section(".debug_line_str").unwrap_or_default(),
    };
    // Code that the linker removed is still described, at address 0.
    let starts: BTreeSet<u32> = elf.functions.iter().map(|f| f.address).collect();
    let real = |start: u32| start != 0 || starts.contains(&0);
    let mut rest = Reader(data);
    while let Some(size) = rest.word() {
        // Larger values announce the 64-bit format, which GCC does not use here.
        let Some(unit) = rest.take(size as usize) else {
            break;
        };
        // What cannot be read has no lines; the next unit may be fine.
        let _ = read_unit(unit, &all, addresses, &real, &mut found);
    }
    found
}

fn read_unit<'a>(
    unit: &'a [u8],
    all: &Sections<'a>,
    addresses: &[u32],
    real: &dyn Fn(u32) -> bool,
    found: &mut [Option<Line>],
) -> Option<()> {
    let mut unit = Reader(unit);
    let version = unit.half()?;
    if !(2..=5).contains(&version) {
        return None;
    }
    if version == 5 && unit.take(2)? != [4, 0] {
        return None;
    }
    let header = unit.word()? as usize;
    let mut program = Reader(unit.0.get(header..)?);
    let shortest = u32::from(unit.byte()?);
    // Very long instruction words do not exist on ARM.
    if version >= 4 && unit.byte()? != 1 {
        return None;
    }
    unit.byte()?;
    let line_base = i64::from(unit.byte()? as i8);
    let line_range = unit.byte().filter(|r| *r > 0)?;
    let opcode_base = unit.byte().filter(|b| *b > 0)?;
    let lengths = unit.take(usize::from(opcode_base) - 1)?;
    let mut names = Names::default();
    if version == 5 {
        names.from_zero = true;
        let folders = entries(&mut unit, all)?;
        names.folders = folders.into_iter().map(|(name, _)| name).collect();
        names.files = entries(&mut unit, all)?;
    } else {
        while let Some(folder) = unit.string().filter(|f| !f.is_empty()) {
            names.folders.push(Text::Here(folder));
        }
        while let Some(file) = unit.string().filter(|f| !f.is_empty()) {
            let folder = usize::try_from(unit.number()?).ok()?;
            unit.number()?;
            unit.number()?;
            names.files.push((Text::Here(file), folder));
        }
    }

    let (mut address, mut file, mut line) = (0u32, 1u64, 1i64);
    // Start of the sequence, and the row before this one
    let mut start = None;
    let mut before: Option<(u32, u64, i64)> = None;
    let advance = |special: u8| u32::from(special / line_range).wrapping_mul(shortest);
    while let Some(opcode) = program.byte() {
        let (mut row, mut end) = (false, false);
        match opcode {
            0 => {
                let size = usize::try_from(program.number()?).ok()?;
                let mut extended = Reader(program.take(size)?);
                match extended.byte() {
                    Some(1) => (row, end) = (true, true),
                    Some(2) => address = extended.word()?,
                    Some(3) => {
                        let name = extended.string()?;
                        let folder = usize::try_from(extended.number()?).ok()?;
                        names.files.push((Text::Here(name), folder));
                    }
                    _ => {}
                }
            }
            special if special >= opcode_base => {
                let special = special - opcode_base;
                address = address.wrapping_add(advance(special));
                line = line.wrapping_add(line_base + i64::from(special % line_range));
                row = true;
            }
            1 => row = true,
            2 => address = address.wrapping_add((program.number()? as u32).wrapping_mul(shortest)),
            3 => line = line.wrapping_add(program.signed()?),
            4 => file = program.number()?,
            8 => address = address.wrapping_add(advance(255 - opcode_base)),
            9 => address = address.wrapping_add(program.half()?.into()),
            // Columns, blocks and marks
            other => {
                for _ in 0..lengths[usize::from(other) - 1] {
                    program.number()?;
                }
            }
        }
        if !row {
            continue;
        }
        let first = *start.get_or_insert(address);
        if let Some((from, file, line)) = before.filter(|_| real(first)) {
            for (wanted, found) in addresses.iter().zip(found.iter_mut()) {
                if found.is_none() && (from..address).contains(wanted) {
                    // Line 0: code that belongs to no line
                    let line = u32::try_from(line).ok().filter(|l| *l > 0);
                    *found = line.and_then(|line| {
                        let file = names.file(file)?;
                        Some(Line { file, line })
                    });
                }
            }
        }
        before = Some((address, file, line));
        if end {
            (address, file, line) = (0, 1, 1);
            (start, before) = (None, None);
        }
    }
    Some(())
}
