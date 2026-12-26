//! Reader for linked, unstripped, little-endian 32-bit ARM ELF executables.
//!
//! Every offset comes from an untrusted file, so all reads are bounds-checked.

use crate::mcu::Part;
use crate::{err, Error, Result};
use std::collections::{BTreeMap, BTreeSet};

const SHT_SYMTAB: u32 = 2;
/// Followed by `SHT_FINI_ARRAY` and `SHT_PREINIT_ARRAY`.
const SHT_INIT_ARRAY: u32 = 14;
const SHT_PREINIT_ARRAY: u32 = 16;
const SHT_NOBITS: u32 = 8;
const SHT_ARM_ATTRIBUTES: u32 = 0x7000_0003;
const SHF_WRITE: u32 = 1;
const SHF_ALLOC: u32 = 2;
const SHF_EXECINSTR: u32 = 4;
const SHF_TLS: u32 = 0x400;
const SHF_COMPRESSED: u32 = 0x800;
const PT_LOAD: u32 = 1;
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

/// Linker symbols that say where the stack is, and the interrupt tables that
/// Zephyr generates.
const PLACES: [&str; 11] = [
    "_Min_Stack_Size",
    "__StackLimit",
    "__stack_limit",
    "_sstack",
    "_sw_isr_table",
    "z_sw_isr_table",
    "_interrupt_stack",
    "z_interrupt_stacks",
    "_sbrk",
    "_vector_end",
    "__Vectors_End",
];

/// Names the linker script gives to the end of the variables, where
/// the heap begins.
pub const HEAP_STARTS: [&str; 10] = [
    "end",
    "_end",
    "__end__",
    "_ebss",
    "__bss_end__",
    "__bss_end",
    "__HeapBase",
    "__heap_start__",
    "__heap_start",
    "_heap_start",
];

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
    name: u32,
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
    /// Values of the symbols in `PLACES` and `HEAP_STARTS`.
    pub places: BTreeMap<String, u32>,
    /// Names without a type, as labels in assembly have.
    pub labels: BTreeMap<u32, String>,
    /// Address and size of every variable.
    pub objects: Vec<(u32, u32)>,
    /// Size and name of the variable at an address.
    pub variables: BTreeMap<u32, (u32, String)>,
    pub build: Build,
    /// Section with the names of the sections.
    names: u16,
    /// Address the processor starts at.
    pub entry: u32,
}

/// What `.ARM.attributes` says the code was compiled for; zero if nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Build {
    /// `Tag_CPU_arch`
    pub architecture: u32,
    /// `Tag_CPU_arch_profile`
    pub profile: u32,
    /// `Tag_FP_arch`
    pub floating_point: u32,
    /// `Tag_ABI_HardFP_use`; 1 is single precision only.
    pub hardware_floats: u32,
}

/// The name the original gives a symbol: compiler suffixes such as
/// `.constprop.0` and `.isra.2` are cut off at the first dot after the start.
pub fn plain_name(symbol: &str) -> &str {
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

/// Reads the first block of build attributes.
fn build(data: &[u8]) -> Build {
    let mut found = Build::default();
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
            Some(6) => found.architecture = value,
            Some(7) => found.profile = value,
            Some(10) => found.floating_point = value,
            Some(27) => found.hardware_floats = value,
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
                name: field(0)?,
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
        let mut places = BTreeMap::new();
        let mut labels = BTreeMap::new();
        let mut objects = Vec::new();
        let mut variables: BTreeMap<u32, (u32, String)> = BTreeMap::new();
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
                if PLACES.contains(&name.as_str()) || HEAP_STARTS.contains(&name.as_str()) {
                    places.insert(name.clone(), value);
                }
                if kind == STT_NOTYPE && !name.starts_with('$') {
                    labels.insert(value, name.clone());
                }
                if kind == STT_OBJECT && size > 0 {
                    objects.push((value, size));
                }
                // GCC gives some static variables no type.
                let variable = kind == STT_OBJECT || kind == STT_NOTYPE && !name.starts_with('$');
                let larger = variables.get(&value).map_or(true, |(old, _)| *old < size);
                if variable && size > 0 && larger {
                    variables.insert(value, (size, name.clone()));
                }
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
        let build = sections
            .iter()
            .find(|s| s.kind == SHT_ARM_ATTRIBUTES)
            .and_then(|s| slice(&data, s.offset, s.size))
            .map_or_else(Build::default, build);
        let entry = word(24)? & !1;
        let names_at = half(50)?;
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
            places,
            labels,
            objects,
            variables,
            build,
            names: names_at,
            entry,
        };
        let sizes: BTreeMap<u32, u32> = elf.functions.iter().map(|f| (f.address, f.size)).collect();
        let code: u64 = sizes.values().map(|size| u64::from(*size)).sum();
        // Assembly symbols may have odd sizes, but then the code is not there.
        if code > MAX_CODE && code > 8 * elf.data.len() as u64 {
            return err("corrupt ELF: the functions overlap");
        }
        Ok(elf)
    }

    /// Sections that take up flash or RAM.
    pub fn memory_parts(&self) -> Vec<Part> {
        let data = &self.data;
        let half = |at| u16_at(data, at).unwrap_or(0) as usize;
        let word = |at| u32_at(data, at).unwrap_or(0);
        let names = self.sections.get(half(50));
        let names = names.and_then(|s| slice(data, s.offset, s.size));
        // (address, size in memory, address its contents are stored at)
        let segments: Vec<[u32; 3]> = (0..half(44))
            .filter_map(|i| (word(28) as usize).checked_add(i.checked_mul(half(42))?))
            .filter(|at| u32_at(data, *at) == Some(PT_LOAD))
            .filter_map(|at| {
                let field = |n: usize| u32_at(data, at.checked_add(n)?);
                Some([field(8)?, field(20)?, field(12)?])
            })
            .take(1000) // real firmware has a few
            .collect();
        let used = self.sections.iter().filter(|s| {
            // Zeroed thread-local data has no place of its own.
            let template = s.flags & SHF_TLS != 0 && s.kind == SHT_NOBITS;
            s.flags & SHF_ALLOC != 0 && s.size > 0 && !template
        });
        // Zephyr marks constants, and even code, as writable. They stay in the
        // flash if the firmware starts there and has its RAM elsewhere.
        let sram = |address: u32| (0x2000_0000..0x4000_0000).contains(&address);
        let elsewhere = used
            .clone()
            .any(|s| s.kind == SHT_NOBITS && sram(s.address));
        let holds = |segment: &&[u32; 3], address: u32| {
            address
                .checked_sub(segment[0])
                .is_some_and(|offset| offset < segment[1])
        };
        let start = segments.iter().find(|s| holds(s, self.entry & !1));
        let start = start.filter(|s| elsewhere && s[0] == s[2] && s[0] < 0x1000_0000);
        used.map(|s| {
            let inside = |[start, size, _]: &&[u32; 3]| {
                let offset = s.address.checked_sub(*start);
                offset.is_some_and(|offset| offset < *size)
            };
            let stored_at = segments.iter().find(inside);
            let stored_at = stored_at.map_or(s.address, |[start, _, stored]| {
                stored.wrapping_add(s.address - start)
            });
            let flash = s.kind != SHT_NOBITS;
            let writable = s.flags & SHF_WRITE != 0;
            let constant = flash && start.is_some_and(|start| holds(&start, s.address));
            Part {
                name: names.map_or(String::new(), |names| {
                    let name = names.get(s.name as usize..).unwrap_or_default();
                    let name = name.iter().take(64).take_while(|b| **b != 0);
                    String::from_utf8_lossy(&name.copied().collect::<Vec<u8>>()).into_owned()
                }),
                address: s.address,
                stored_at,
                size: u64::from(s.size),
                flash,
                ram: writable && !constant || sram(s.address) || flash && stored_at != s.address,
            }
        })
        .collect()
    }

    pub fn is_cortex_m(&self) -> bool {
        // Armv6-M, Armv6S-M and Armv7E-M need no profile.
        matches!(self.build.architecture, 11..=13) || self.build.profile == u32::from(b'M')
    }

    /// Armv8.1-M, which can sign return addresses.
    pub fn has_pointer_authentication(&self) -> bool {
        self.build.architecture >= 21
    }

    /// Functions the original would report under `name`, one per code address.
    pub fn candidates(&self, name: &str) -> Vec<&Function> {
        let by_address: BTreeMap<u32, &Function> = self
            .functions
            .iter()
            .filter(|f| f.name == name || plain_name(&f.name) == name)
            .map(|f| (f.address, f))
            .collect();
        by_address.into_values().collect()
    }

    /// Exact symbol names that are defined at more than one address.
    pub fn ambiguous_names(&self) -> BTreeMap<&str, Vec<&Function>> {
        self.collisions(|f| &f.name)
    }

    /// Names that only collide once the original drops compiler suffixes.
    pub fn clone_collisions(&self) -> BTreeMap<&str, Vec<&Function>> {
        let exact = self.ambiguous_names();
        let mut merged = self.collisions(|f| plain_name(&f.name));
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

    /// Start and size of the variable that contains `address`. The lists of
    /// functions that run at the start have no name, only a section.
    pub fn variable_at(&self, address: u32) -> Option<(u32, u32)> {
        let named = self.variables.range(..=address).next_back();
        let named = named.map(|(start, (size, _))| (*start, *size));
        let inside = |(start, size): &(u32, u32)| address - start < *size;
        named.filter(inside).or_else(|| {
            let lists = self.sections.iter().filter(|s| {
                matches!(s.kind, SHT_INIT_ARRAY..=SHT_PREINIT_ARRAY) && s.address <= address
            });
            lists.map(|s| (s.address, s.size)).find(inside)
        })
    }

    /// Address and size of the lists of functions that run before `main`.
    pub fn start_lists(&self) -> Vec<(u32, u32)> {
        let lists = self.sections.iter().filter(|s| {
            matches!(s.kind, SHT_INIT_ARRAY | SHT_PREINIT_ARRAY) && s.flags & SHF_ALLOC != 0
        });
        lists.map(|s| (s.address, s.size)).collect()
    }

    /// Whether this value is stored anywhere in the program, or is built by
    /// two instructions.
    pub fn has_word(&self, wanted: u32) -> bool {
        let loaded = self
            .sections
            .iter()
            .filter(|s| s.flags & SHF_ALLOC != 0 && s.kind != SHT_NOBITS);
        let stored = loaded.clone().any(|s| {
            let bytes = slice(&self.data, s.offset, s.size).unwrap_or_default();
            let skipped = (s.address.wrapping_neg() & 3) as usize;
            let mut words = bytes.get(skipped..).unwrap_or_default().chunks_exact(4);
            words.any(|w| w == wanted.to_le_bytes())
        });
        let (low, high) = self.immediate_halves();
        stored || low.contains(&(wanted as u16)) && high.contains(&((wanted >> 16) as u16))
    }

    /// Whether these bytes are stored anywhere in the program.
    pub fn has_bytes(&self, wanted: &[u8]) -> bool {
        let loaded = |s: &&Section| s.flags & SHF_ALLOC != 0 && s.kind != SHT_NOBITS;
        self.sections.iter().filter(loaded).any(|s| {
            let bytes = slice(&self.data, s.offset, s.size).unwrap_or_default();
            bytes.windows(wanted.len().max(1)).any(|w| w == wanted)
        })
    }

    /// Whether instructions are stored at `address`.
    pub fn is_code(&self, address: u32) -> bool {
        let mut sections = self.sections.iter();
        !self.is_data(address)
            && sections.any(|s| {
                s.flags & SHF_EXECINSTR != 0 && s.address <= address && address - s.address < s.size
            })
    }

    /// Words outside the instructions that hold the address of a Thumb
    /// function, with the place of each.
    pub fn stored_functions(&self) -> Vec<(u32, u32)> {
        let known: BTreeSet<u32> = self.functions.iter().map(|f| f.address).collect();
        let mut found = Vec::new();
        for s in &self.sections {
            if s.kind == SHT_NOBITS || s.flags & SHF_ALLOC == 0 {
                continue;
            }
            let skipped = s.address.wrapping_neg() & 3;
            let bytes = s
                .offset
                .checked_add(skipped)
                .zip(s.size.checked_sub(skipped))
                .and_then(|(start, size)| slice(&self.data, start, size));
            for (n, b) in bytes.unwrap_or_default().chunks_exact(4).enumerate() {
                let word = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                if word & 1 == 0 || !known.contains(&(word & !1)) {
                    continue;
                }
                let place = s.address.wrapping_add(skipped + 4 * n as u32);
                if s.flags & SHF_EXECINSTR == 0 || self.is_data(place) {
                    found.push((place, word & !1));
                }
            }
        }
        found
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

    /// Size of the code at every function address. Assembly code often records
    /// none; then it ends where the next symbol starts.
    pub fn code_sizes(&self) -> BTreeMap<u32, u32> {
        let mut sizes: BTreeMap<u32, u32> = BTreeMap::new();
        for function in &self.functions {
            let size = sizes.entry(function.address).or_default();
            *size = function.size.max(*size);
        }
        let mut starts: BTreeSet<u32> = sizes.keys().copied().collect();
        starts.extend(self.objects.iter().map(|(at, _)| *at));
        for (address, size) in sizes.iter_mut().filter(|(_, size)| **size == 0) {
            let section = self.sections.iter().find(|s| {
                s.flags & SHF_EXECINSTR != 0
                    && *address >= s.address
                    && address - s.address < s.size
            });
            let end = section.map_or(*address, |s| s.address.saturating_add(s.size));
            let next = starts.range(address.saturating_add(1)..).next();
            let end = next.map_or(end, |next| end.min(*next));
            // Real assembly functions are short.
            *size = (end - address).min(4096);
        }
        sizes
    }

    /// Words of the firmware's image that are aligned like a vector table.
    pub fn table_places(&self) -> Vec<u32> {
        let stored = self.sections.iter().filter(|s| {
            s.kind != SHT_NOBITS
                && s.flags & SHF_ALLOC != 0
                && slice(&self.data, s.offset, s.size).is_some()
        });
        let mut found: Vec<u32> = stored
            .flat_map(|s| {
                let end = s.address.saturating_add(s.size);
                let start = s.address.checked_next_multiple_of(128).unwrap_or(end);
                (start..end).step_by(128)
            })
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Halves of numbers that `movw` and `movt` instructions load.
    pub fn immediate_halves(&self) -> (BTreeSet<u16>, BTreeSet<u16>) {
        let (mut low, mut high) = (BTreeSet::new(), BTreeSet::new());
        let code = self.sections.iter().filter(|s| {
            let wanted = SHF_ALLOC | SHF_EXECINSTR;
            s.kind != SHT_NOBITS && s.flags & wanted == wanted
        });
        for section in code {
            let bytes = slice(&self.data, section.offset, section.size).unwrap_or_default();
            for four in bytes.windows(4).step_by(2) {
                let first = u16::from_le_bytes([four[0], four[1]]);
                let second = u16::from_le_bytes([four[2], four[3]]);
                let value = (first & 0xf) << 12
                    | (first >> 10 & 1) << 11
                    | (second >> 12 & 7) << 8
                    | second & 0xff;
                match first & 0xfbf0 {
                    0xf240 => low.insert(value),
                    0xf2c0 => high.insert(value),
                    _ => false,
                };
            }
        }
        (low, high)
    }

    /// What GCC wrote about itself in the debug information, such as
    /// `GNU C17 11.3.1 -mcpu=cortex-m4 -O2`.
    pub fn compiler_options(&self) -> BTreeSet<String> {
        let data = self.sections.iter().filter(|s| {
            // Debug information is not loaded; skip symbols and their names.
            s.flags & SHF_ALLOC == 0 && s.kind == 1
        });
        let mut found = BTreeSet::new();
        for section in data {
            let bytes = slice(&self.data, section.offset, section.size).unwrap_or_default();
            for text in bytes.split(|b| *b == 0) {
                if text.starts_with(b"GNU C") && text.len() < 4096 && found.len() < 1000 {
                    found.insert(String::from_utf8_lossy(text).into_owned());
                }
            }
        }
        found
    }

    /// Contents of a section that is not loaded, such as `.debug_line`.
    /// `None` also if it is compressed.
    pub fn section(&self, name: &str) -> Option<&[u8]> {
        let names = self.sections.get(usize::from(self.names))?;
        let names = slice(&self.data, names.offset, names.size)?;
        let named = |s: &&Section| {
            let tail = names.get(s.name as usize..).unwrap_or_default();
            tail.starts_with(name.as_bytes()) && tail.get(name.len()) == Some(&0)
        };
        let found = self.sections.iter().find(named)?;
        let plain = found.flags & SHF_COMPRESSED == 0 && found.kind != SHT_NOBITS;
        slice(&self.data, found.offset, found.size).filter(|_| plain)
    }

    /// Whether `address` lies in a literal pool rather than in instructions.
    pub fn is_data(&self, address: u32) -> bool {
        self.data_regions
            .range(..=address)
            .next_back()
            .is_some_and(|(_, data)| *data)
    }
}
