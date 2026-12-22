//! Reader for linked, unstripped, little-endian 32-bit ARM ELF executables.
//!
//! Every offset comes from an untrusted file, so all reads are bounds-checked.

use crate::{err, Error, Result};
use std::collections::{BTreeMap, BTreeSet};

const SHT_SYMTAB: u32 = 2;
const SHT_NOBITS: u32 = 8;
const SHT_ARM_ATTRIBUTES: u32 = 0x7000_0003;
const SHF_WRITE: u32 = 1;
const SHF_ALLOC: u32 = 2;
const SHF_EXECINSTR: u32 = 4;
const SHN_LORESERVE: u16 = 0xff00;
const STT_NOTYPE: u8 = 0;
const STT_OBJECT: u8 = 1;
const STT_FUNC: u8 = 2;
const STT_FILE: u8 = 4;
const STB_LOCAL: u8 = 0;

// Far more than real firmware has. A small crafted file can otherwise name one
// long string, or one large piece of code, millions of times.
const MAX_NAMES: usize = 256 << 20;
const MAX_CODE: u64 = 256 << 20;

/// Record that Zephyr's `K_THREAD_DEFINE(name, ...)` creates.
const STATIC_THREAD: &str = "_k_thread_data_";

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
    /// Name and address of Zephyr's static thread records.
    pub static_threads: Vec<(String, u32)>,
    /// Size of the table that holds them.
    pub static_thread_bytes: u32,
    /// `Tag_CPU_arch` and `Tag_CPU_arch_profile` of `.ARM.attributes`.
    architecture: (u32, u32),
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

/// Reads `Tag_CPU_arch` (6) and `Tag_CPU_arch_profile` (7) from the first
/// block of build attributes. Zero means not recorded.
fn architecture(data: &[u8]) -> (u32, u32) {
    let mut found = (0, 0);
    let header = b"aeabi\0";
    if data.first() != Some(&b'A') || data.get(5..11) != Some(header) || data.get(11) != Some(&1) {
        return found;
    }
    let mut rest = data.get(16..).unwrap_or_default().iter();
    let mut number = || {
        let mut value = 0u32;
        for shift in (0..32).step_by(7) {
            let byte = *rest.next()?;
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    };
    let mut text = false;
    let mut tag = None;
    while let Some(value) = number() {
        // Strings end with a zero, and no character needs more than one byte
        // in this encoding unless it is not ASCII.
        if text {
            text = value != 0;
            continue;
        }
        match tag.take() {
            None if matches!(value, 4 | 5) || value > 32 && value % 2 == 1 => text = true,
            None => tag = Some(value),
            Some(6) => found.0 = value,
            Some(7) => found.1 = value,
            Some(32) => text = true,
            Some(_) => {}
        }
    }
    found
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
        let mut static_threads = Vec::new();
        let mut table = (None, None);
        let mut named = 0usize;
        for symbol in symbols.chunks_exact(16) {
            let value = u32_at(symbol, 4).ok_or_else(truncated)?;
            let size = u32_at(symbol, 8).ok_or_else(truncated)?;
            let section = u16_at(symbol, 14).ok_or_else(truncated)?;
            let (binding, kind) = (symbol[12] >> 4, symbol[12] & 0xf);
            if !matches!(kind, STT_NOTYPE | STT_OBJECT | STT_FUNC | STT_FILE) {
                continue;
            }
            let name =
                string_at(names, u32_at(symbol, 0).ok_or_else(truncated)?).ok_or_else(truncated)?;
            named = named.saturating_add(name.len());
            if named > MAX_NAMES {
                return err("corrupt ELF: the symbol names are too long");
            }
            if kind != STT_FILE && section != 0 {
                let plain = name.trim_start_matches('_');
                if let Some(thread) = name.strip_prefix(STATIC_THREAD) {
                    static_threads.push((thread.to_owned(), value));
                } else if plain == "static_thread_data_list_start" {
                    table.0 = Some(value);
                } else if plain == "static_thread_data_list_end" {
                    table.1 = Some(value);
                }
            }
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
        let architecture = sections
            .iter()
            .find(|s| s.kind == SHT_ARM_ATTRIBUTES)
            .and_then(|s| slice(&data, s.offset, s.size))
            .map_or((0, 0), architecture);
        let elf = Self {
            data,
            sections,
            functions,
            data_regions,
            static_threads,
            static_thread_bytes: match table {
                (Some(start), Some(end)) => end.saturating_sub(start),
                _ => 0,
            },
            architecture,
        };
        let sizes: BTreeMap<u32, u32> = elf.functions.iter().map(|f| (f.address, f.size)).collect();
        let code: u64 = sizes.values().map(|size| u64::from(*size)).sum();
        // Assembly symbols may have odd sizes, but then the code is not there.
        if code > MAX_CODE && code > 8 * elf.data.len() as u64 {
            return err("corrupt ELF: the functions overlap");
        }
        Ok(elf)
    }

    pub fn is_cortex_m(&self) -> bool {
        // Armv6-M, Armv6S-M and Armv7E-M need no profile.
        matches!(self.architecture.0, 11..=13) || self.architecture.1 == u32::from(b'M')
    }

    /// Armv8.1-M, which can sign return addresses.
    pub fn has_pointer_authentication(&self) -> bool {
        self.architecture.0 >= 21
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
        self.stored(address, SHF_ALLOC)
    }

    /// The same, but only if the program cannot change it.
    pub fn constant(&self, address: u32) -> Option<u32> {
        self.stored(address, SHF_ALLOC | SHF_WRITE)
            .is_none()
            .then(|| self.word(address))
            .flatten()
    }

    fn stored(&self, address: u32, flags: u32) -> Option<u32> {
        let section = self.sections.iter().find(|s| {
            s.kind != SHT_NOBITS
                && s.flags & flags == flags
                && s.address <= address
                && address - s.address < s.size
        })?;
        let bytes = slice(&self.data, section.offset, section.size)?;
        u32_at(bytes, (address - section.address) as usize)
    }

    /// Every address of code that is stored somewhere, such as in a jump table
    /// or a constant pool. The Thumb bit is cleared.
    pub fn stored_code_addresses(&self) -> BTreeSet<u32> {
        let ranges = |wanted: u32| {
            let found = self.sections.iter();
            found.filter(move |s| s.kind != SHT_NOBITS && s.flags & wanted == wanted)
        };
        let is_code = |word: u32| {
            ranges(SHF_ALLOC | SHF_EXECINSTR)
                .any(|s| word >= s.address && word - s.address < s.size)
        };
        ranges(SHF_ALLOC)
            .filter_map(|s| {
                // Values are aligned by address, not by place in the file.
                let skipped = s.address.wrapping_neg() & 3;
                let start = s.offset.checked_add(skipped)?;
                slice(&self.data, start, s.size.checked_sub(skipped)?)
            })
            .flat_map(|bytes| bytes.chunks_exact(4))
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .filter(|word| is_code(*word))
            .map(|word| word & !1)
            .collect()
    }

    /// Whether `address` lies in a literal pool rather than in instructions.
    pub fn is_data(&self, address: u32) -> bool {
        self.data_regions
            .range(..=address)
            .next_back()
            .is_some_and(|(_, data)| *data)
    }
}
