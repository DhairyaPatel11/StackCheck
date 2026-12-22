//! Reader for linked, unstripped, little-endian 32-bit ARM ELF executables.
//!
//! Every offset comes from an untrusted file, so all reads are bounds-checked.

use crate::{err, Error, Result};
use std::collections::{BTreeMap, BTreeSet};

const SHT_SYMTAB: u32 = 2;
const SHT_NOBITS: u32 = 8;
const SHF_ALLOC: u32 = 2;
const SHF_EXECINSTR: u32 = 4;
const SHN_LORESERVE: u16 = 0xff00;
const STT_NOTYPE: u8 = 0;
const STT_FUNC: u8 = 2;
const STT_FILE: u8 = 4;
const STB_LOCAL: u8 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    /// Instruction address, with the Thumb bit cleared.
    pub address: u32,
    pub thumb: bool,
    pub size: u32,
    /// Source file name from the preceding `STT_FILE` symbol. Only `static`
    /// functions have one: ELF does not record it for global symbols.
    pub source: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct Section {
    kind: u32,
    flags: u32,
    address: u32,
    offset: u32,
    size: u32,
    link: u32,
    entry_size: u32,
}

#[derive(Debug)]
pub struct Elf {
    data: Vec<u8>,
    sections: Vec<Section>,
    pub functions: Vec<Function>,
    /// `$t` / `$d` / `$a` mapping symbols: address -> "contains data".
    data_regions: BTreeMap<u32, bool>,
}

/// The name Puncover gives a symbol: compiler suffixes such as
/// `.constprop.0` and `.isra.2` are cut off at the first dot after the start.
pub fn puncover_name(symbol: &str) -> &str {
    match symbol.char_indices().skip(1).find(|(_, c)| *c == '.') {
        Some((dot, _)) => &symbol[..dot],
        None => symbol,
    }
}

fn u16_at(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes(bytes.try_into().ok()?))
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn slice(data: &[u8], offset: u32, size: u32) -> Option<&[u8]> {
    let start = offset as usize;
    data.get(start..start.checked_add(size as usize)?)
}

fn string_at(table: &[u8], offset: u32) -> Option<String> {
    let tail = table.get(offset as usize..)?;
    let end = tail.iter().position(|b| *b == 0)?;
    Some(String::from_utf8_lossy(&tail[..end]).into_owned())
}

impl Elf {
    pub fn read(path: &str) -> Result<Self> {
        let data = std::fs::read(path).map_err(|e| Error(format!("cannot read {path}: {e}")))?;
        Self::parse(data).map_err(|e| Error(format!("{path}: {e}")))
    }

    pub fn parse(data: Vec<u8>) -> Result<Self> {
        if data.get(..4) != Some(b"\x7fELF") {
            return err("not an ELF file");
        }
        if data.get(4) != Some(&1) {
            return err("unsupported ELF: only 32-bit files are supported");
        }
        if data.get(5) != Some(&1) {
            return err("unsupported ELF: only little-endian files are supported");
        }
        let truncated = || Error("truncated or corrupt ELF".into());
        let half = |offset| u16_at(&data, offset).ok_or_else(truncated);
        let word = |offset| u32_at(&data, offset).ok_or_else(truncated);

        if half(18)? != 40 {
            return err("unsupported ELF: only ARM (EM_ARM) firmware is supported");
        }
        if half(16)? != 2 {
            return err("not a linked executable: pass the final .elf, not an object file");
        }

        let table = word(32)? as usize;
        let entry_size = half(46)? as usize;
        let count = half(48)? as usize;
        if table == 0 || count == 0 {
            return err("no section table: StackCheck needs an unstripped ELF");
        }
        if entry_size < 40 {
            return Err(truncated());
        }
        let mut sections = Vec::with_capacity(count);
        for index in 0..count {
            let base = index
                .checked_mul(entry_size)
                .and_then(|o| o.checked_add(table))
                .ok_or_else(truncated)?;
            let field = |n: usize| base.checked_add(n).ok_or_else(truncated).and_then(word);
            sections.push(Section {
                kind: field(4)?,
                flags: field(8)?,
                address: field(12)?,
                offset: field(16)?,
                size: field(20)?,
                link: field(24)?,
                entry_size: field(36)?,
            });
        }

        let Some(symtab) = sections.iter().find(|s| s.kind == SHT_SYMTAB) else {
            return err("no symbol table: StackCheck needs an unstripped ELF");
        };
        if symtab.entry_size != 16 || symtab.size % 16 != 0 {
            return err("corrupt ELF: unexpected symbol table layout");
        }
        let symbols = slice(&data, symtab.offset, symtab.size).ok_or_else(truncated)?;
        let names = sections
            .get(symtab.link as usize)
            .and_then(|s| slice(&data, s.offset, s.size))
            .ok_or_else(truncated)?;

        let mut functions = Vec::new();
        let mut data_regions = BTreeMap::new();
        let mut current_file: Option<String> = None;
        for symbol in symbols.chunks_exact(16) {
            let value = u32_at(symbol, 4).ok_or_else(truncated)?;
            let size = u32_at(symbol, 8).ok_or_else(truncated)?;
            let section = u16_at(symbol, 14).ok_or_else(truncated)?;
            let (binding, kind) = (symbol[12] >> 4, symbol[12] & 0xf);
            if !matches!(kind, STT_NOTYPE | STT_FUNC | STT_FILE) {
                continue;
            }
            let name =
                string_at(names, u32_at(symbol, 0).ok_or_else(truncated)?).ok_or_else(truncated)?;
            match kind {
                STT_FILE => current_file = (!name.is_empty()).then_some(name),
                // Undefined functions have no code; reserved indices (such as
                // SHN_ABS) point at code outside this image.
                STT_FUNC if section != 0 && section < SHN_LORESERVE && !name.is_empty() => {
                    functions.push(Function {
                        name,
                        address: value & !1,
                        thumb: value & 1 == 1,
                        size,
                        source: current_file.clone().filter(|_| binding == STB_LOCAL),
                    });
                }
                STT_NOTYPE if name.starts_with('$') => {
                    data_regions.insert(value & !1, name.starts_with("$d"));
                }
                _ => {}
            }
        }
        if functions.is_empty() {
            return err("no function symbols: StackCheck needs an unstripped ELF");
        }
        Ok(Self {
            data,
            sections,
            functions,
            data_regions,
        })
    }

    /// Functions Puncover would report under `name`, one per code address.
    pub fn candidates(&self, name: &str) -> Vec<&Function> {
        let by_address: BTreeMap<u32, &Function> = self
            .functions
            .iter()
            .filter(|f| f.name == name || puncover_name(&f.name) == name)
            .map(|f| (f.address, f))
            .collect();
        by_address.into_values().collect()
    }

    /// Exact symbol names that are defined at more than one address.
    pub fn ambiguous_names(&self) -> BTreeMap<&str, Vec<&Function>> {
        self.collisions(|f| &f.name)
    }

    /// Names that only collide once Puncover drops compiler suffixes.
    pub fn clone_collisions(&self) -> BTreeMap<&str, Vec<&Function>> {
        let exact = self.ambiguous_names();
        let mut merged = self.collisions(|f| puncover_name(&f.name));
        merged.retain(|name, found| {
            exact
                .get(name)
                .map_or(true, |known| known.len() != found.len())
        });
        merged
    }

    fn collisions<'a>(
        &'a self,
        key: impl Fn(&'a Function) -> &'a str,
    ) -> BTreeMap<&'a str, Vec<&'a Function>> {
        let mut groups: BTreeMap<&str, BTreeMap<u32, &Function>> = BTreeMap::new();
        for function in &self.functions {
            groups
                .entry(key(function))
                .or_default()
                .entry(function.address)
                .or_insert(function);
        }
        groups
            .into_iter()
            .filter(|(_, found)| found.len() > 1)
            .map(|(name, found)| (name, found.into_values().collect()))
            .collect()
    }

    pub fn distinct_names(&self) -> usize {
        let names: BTreeSet<&str> = self.functions.iter().map(|f| f.name.as_str()).collect();
        names.len()
    }

    /// Machine code of a function, or `None` if the file does not contain it.
    pub fn code(&self, function: &Function) -> Option<&[u8]> {
        let end = function.address.checked_add(function.size)?;
        let section = self.sections.iter().find(|s| {
            s.flags & SHF_EXECINSTR != 0
                && s.kind != SHT_NOBITS
                && s.address <= function.address
                && s.address.checked_add(s.size).is_some_and(|e| end <= e)
        })?;
        let offset = section
            .offset
            .checked_add(function.address - section.address)?;
        slice(&self.data, offset, function.size)
    }

    /// The 32-bit value stored at `address`, for example in a constant table.
    pub fn word(&self, address: u32) -> Option<u32> {
        let section = self.sections.iter().find(|s| {
            s.kind != SHT_NOBITS
                && s.flags & SHF_ALLOC != 0
                && s.address <= address
                && address - s.address < s.size
        })?;
        let bytes = slice(&self.data, section.offset, section.size)?;
        u32_at(bytes, (address - section.address) as usize)
    }

    /// Whether `address` lies in a literal pool rather than in instructions.
    pub fn is_data(&self, address: u32) -> bool {
        self.data_regions
            .range(..=address)
            .next_back()
            .is_some_and(|(_, data)| *data)
    }
}
