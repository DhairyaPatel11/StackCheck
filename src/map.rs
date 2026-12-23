//! Reads the map file of the GNU linker, which exists even when the firmware
//! was too big to be linked, and finds what takes the space.

use crate::{err, Error, Result};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;

/// Maps of large projects have tens of megabytes.
const MAX_SIZE: u64 = 512 << 20;

/// No address or size of a microcontroller is beyond this.
const LARGEST: u64 = 1 << 40;

/// Sections that are only for debuggers and other tools.
const NOT_IN_MEMORY: [&str; 12] = [
    ".debug",
    ".zdebug",
    ".comment",
    ".stab",
    ".line",
    ".gnu.attributes",
    ".gnu.build",
    ".gnu.lto",
    ".note.GNU-stack",
    ".ARM.attributes",
    ".riscv.attributes",
    ".xt",
];

/// A block of memory from the linker script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub name: String,
    pub start: u64,
    pub length: u64,
    /// From the start of the region to the last byte in use.
    pub used: u64,
    /// Largest first.
    pub files: Vec<(String, u64)>,
    pub pieces: Vec<Piece>,
    /// Alignment between the pieces.
    pub rest: u64,
    /// Another region that begins where this one ends too late.
    pub overlaps: Option<String>,
}

impl Region {
    pub fn excess(&self) -> u64 {
        self.used.saturating_sub(self.length)
    }
}

/// A part of one object file, usually one function or variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub name: String,
    pub file: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Map {
    pub regions: Vec<Region>,
    /// What could make the firmware smaller.
    pub ideas: Vec<String>,
}

impl Map {
    pub fn fits(&self) -> bool {
        self.regions.iter().all(|r| r.excess() == 0)
    }
}

/// A section of the firmware.
#[derive(Debug)]
struct Output<'a> {
    name: &'a str,
    start: u64,
    size: u64,
    /// Where a copy is stored, for variables with a start value.
    load: Option<u64>,
    inputs: Vec<Input<'a>>,
    /// Holds something that has to be stored.
    content: bool,
}

#[derive(Debug, Clone, Copy)]
struct Input<'a> {
    section: &'a str,
    file: &'a str,
    size: u64,
}

pub fn read(path: &str) -> Result<Map> {
    let fail = |e: std::io::Error| Error(format!("cannot read {path}: {e}"));
    let file = std::fs::File::open(path).map_err(fail)?;
    let mut data = Vec::new();
    file.take(MAX_SIZE + 1)
        .read_to_end(&mut data)
        .map_err(fail)?;
    if data.len() as u64 > MAX_SIZE {
        return err(format!("{path} is too large for a map file"));
    }
    parse(&String::from_utf8_lossy(&data)).map_err(|e| Error(format!("{path}: {e}")))
}

fn hex(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x")?, 16).ok()
}

/// The next word, and the text after it.
fn word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    text.split_at(text.find(char::is_whitespace).unwrap_or(text.len()))
}

/// Address, size and what follows.
fn place(text: &str) -> Option<(u64, u64, &str)> {
    let (address, text) = word(text);
    let (size, text) = word(text);
    Some((hex(address)?, hex(size)?, text.trim()))
}

fn is_empty_data(section: &str) -> bool {
    let starts = |prefix: &&str| section.starts_with(prefix);
    [".bss", ".sbss", ".tbss", ".dynbss", ".noinit", "COMMON"]
        .iter()
        .any(starts)
}

pub fn parse(text: &str) -> Result<Map> {
    let mut lines = text.lines();
    if !lines.any(|line| line.trim_end() == "Memory Configuration") {
        return err("not a map file of the GNU linker; create it with -Wl,-Map=firmware.map");
    }
    let mut regions = Vec::new();
    let mut complete = false;
    for line in lines.by_ref() {
        if line.starts_with("Linker script and memory map") {
            complete = true;
            break;
        }
        let (name, rest) = word(line);
        if let (Some((start, length, _)), false) = (place(rest), name == "*default*") {
            regions.push(Region {
                name: name.to_owned(),
                start,
                length,
                used: 0,
                files: Vec::new(),
                pieces: Vec::new(),
                rest: 0,
                overlaps: None,
            });
        }
    }
    if !complete {
        return err("the map file is not complete");
    }
    if regions.is_empty() {
        return err(
            "the linker script has no MEMORY block, so the sizes of flash and RAM are not known",
        );
    }
    // The linker writes this last, also if the firmware is too big.
    if !text.lines().any(|line| line.starts_with("OUTPUT(")) {
        return err("the map file is not complete");
    }
    let outputs = sections(lines);
    if outputs.iter().all(|o| o.size == 0) {
        return err(
            "the map file lists no sections; the link failed before the linker placed them",
        );
    }

    let sections = outputs.iter().map(|o| (o.start, o.size));
    let mut all = sections.chain(regions.iter().map(|r| (r.start, r.length)));
    if all.any(|(start, size)| start > LARGEST || size > LARGEST) {
        return err("the map file has impossible addresses or sizes");
    }

    let mut total: Vec<BTreeMap<(&str, &str), u64>> = vec![BTreeMap::new(); regions.len()];
    for output in &outputs {
        let stored = output.load.filter(|_| output.content);
        for start in [Some(output.start), stored].into_iter().flatten() {
            let Some(index) = region_of(&regions, start) else {
                continue;
            };
            let end = start.saturating_add(output.size);
            let region = &mut regions[index];
            region.used = region.used.max(end - region.start);
            for input in &output.inputs {
                *total[index].entry((input.section, input.file)).or_default() += input.size;
            }
        }
    }
    let names = short_names(&outputs);
    for (region, total) in regions.iter_mut().zip(&total) {
        let mut files: BTreeMap<&str, u64> = BTreeMap::new();
        for ((section, file), size) in total {
            let short = names.get(file).map_or(*file, String::as_str);
            *files.entry(short).or_default() += size;
            region.pieces.push(Piece {
                name: piece_name(section).to_owned(),
                file: short.to_owned(),
                size: *size,
            });
        }
        region.files = files.iter().map(|(n, s)| ((*n).to_owned(), *s)).collect();
        region
            .files
            .sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        region.pieces.sort_by_key(|p| std::cmp::Reverse(p.size));
        let sum: u64 = files.values().sum();
        region.rest = region.used.saturating_sub(sum);
    }
    let starts: Vec<(String, u64)> = regions.iter().map(|r| (r.name.clone(), r.start)).collect();
    for region in regions.iter_mut().filter(|r| r.excess() > 0) {
        let (end, used) = (region.start + region.length, region.start + region.used);
        let mut inside = starts.iter().filter(|(_, s)| (end..used).contains(s));
        region.overlaps = inside.next().map(|(name, _)| name.clone());
    }
    let discarded = text
        .split("Linker script and memory map")
        .next()
        .unwrap_or_default();
    let ideas = ideas(&regions, &outputs, discarded);
    Ok(Map { regions, ideas })
}

/// Reads the part after "Linker script and memory map".
fn sections<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<Output<'a>> {
    let mut outputs: Vec<Output<'a>> = Vec::new();
    // A long name stands alone, and its numbers on the next line.
    let mut waiting: Option<(&str, bool)> = None;
    // Up to where the current section has been counted.
    let mut counted = 0;
    let finish = |output: Option<&mut Output<'a>>| {
        let Some(output) = output else { return };
        let sum: u64 = output.inputs.iter().map(|i| i.size).sum();
        // Such as the space that a linker script reserves for the heap.
        let size = output.size.saturating_sub(sum);
        if size > 0 {
            output.inputs.push(Input {
                section: output.name,
                file: "linker script",
                size,
            });
        }
    };
    for line in lines {
        if line.starts_with("Cross Reference Table") {
            break;
        }
        let before = waiting.take();
        let indent = line.len() - line.trim_start_matches(' ').len();
        let (name, rest) = match (indent, before) {
            (0 | 1, _) => word(line),
            (_, Some((name, _))) => (name, line),
            // `LONG 0x1` and the like in the linker script
            _ => {
                if let (Some((_, 1.., rest)), Some(output)) = (place(line), outputs.last_mut()) {
                    let kind = word(rest).0;
                    if ["BYTE", "SHORT", "LONG", "QUAD", "SQUAD"].contains(&kind) {
                        output.content = true;
                    }
                }
                continue;
            }
        };
        let is_output = if indent > 1 {
            before.is_some_and(|(_, output)| output)
        } else {
            indent == 0
        };
        if name.is_empty() {
            continue;
        }
        let Some((start, size, rest)) = place(rest) else {
            if indent < 2 && rest.trim().is_empty() {
                waiting = Some((name, is_output));
            }
            continue;
        };
        if is_output {
            finish(outputs.last_mut());
            let load = rest.strip_prefix("load address").map(|r| word(r).0);
            counted = start;
            outputs.push(Output {
                name,
                start,
                size,
                load: load.and_then(hex),
                inputs: Vec::new(),
                content: false,
            });
        } else if let Some(output) = outputs.last_mut() {
            // Strings that were merged are listed again with every file.
            let end = start.saturating_add(size);
            let last = output.start.saturating_add(output.size);
            let size = end.min(last).saturating_sub(start.max(counted));
            counted = counted.max(end.min(last));
            if size == 0 {
                continue;
            }
            let padding = name == "*fill*";
            output.content |= !padding && !is_empty_data(name);
            output.inputs.push(Input {
                section: name,
                file: if padding { "" } else { rest },
                size,
            });
        }
    }
    finish(outputs.last_mut());
    for output in &mut outputs {
        output.inputs.retain(|i| !i.file.is_empty());
    }
    // They have no address. Something in memory may have such a name too.
    let tool = |name: &str| NOT_IN_MEMORY.iter().any(|p| name.starts_with(p));
    outputs.retain(|o| o.size > 0 && (o.start > 0 || !tool(o.name)));
    // Everything else that is not in memory has address 0 as well.
    let mut at_zero = 0;
    outputs.retain(|o| {
        at_zero += usize::from(o.start == 0);
        o.start != 0 || at_zero < 2
    });
    outputs
}

/// Where something that starts here belongs. What begins after the end of all
/// regions follows something that was too big already.
fn region_of(regions: &[Region], start: u64) -> Option<usize> {
    let inside = |r: &Region| start >= r.start && start - r.start < r.length;
    let found = regions.iter().enumerate();
    let exact = found.clone().filter(|(_, r)| inside(r));
    if let Some((index, _)) = exact.min_by_key(|(_, r)| r.length) {
        return Some(index);
    }
    let near = found.filter(|(_, r)| start >= r.start && r.used >= r.length);
    near.max_by_key(|(_, r)| r.start).map(|(index, _)| index)
}

/// Library or file name without its folder, unless two files share a name.
fn short_names<'a>(outputs: &[Output<'a>]) -> BTreeMap<&'a str, String> {
    let base = |file: &'a str| -> &'a str {
        // Member of a library: folder/libc.a(printf.o)
        let library = file.split_once(".a(").map(|(l, _)| &file[..l.len() + 2]);
        let file = library.unwrap_or(file);
        file.rsplit(['/', '\\']).next().unwrap_or(file)
    };
    let files: HashSet<&'a str> = outputs
        .iter()
        .flat_map(|o| o.inputs.iter().map(|i| i.file))
        .collect();
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for file in &files {
        *count.entry(base(file)).or_default() += 1;
    }
    let name = |file: &'a str| {
        let short = base(file);
        if count.get(short).is_some_and(|c| *c > 1) && !short.ends_with(".a") {
            file.to_owned()
        } else {
            short.to_owned()
        }
    };
    files.into_iter().map(|file| (file, name(file))).collect()
}

/// `.text.startup.main` is `main`; `.text` stays as it is.
fn piece_name(section: &str) -> &str {
    let kinds = [
        ".text.",
        ".rodata.",
        ".data.",
        ".bss.",
        ".literal.",
        ".iram1.",
        ".dram1.",
    ];
    let Some(name) = kinds.iter().find_map(|k| section.strip_prefix(k)) else {
        return section;
    };
    if ["str", "cst"].iter().any(|p| name.starts_with(p)) && name.contains('.') {
        return "strings and constants";
    }
    let groups = [
        "startup.",
        "unlikely.",
        "hot.",
        "exit.",
        "rel.ro.",
        "rel.",
        "local.",
    ];
    let name = groups
        .iter()
        .find_map(|g| name.strip_prefix(g))
        .unwrap_or(name);
    if name.is_empty() {
        section
    } else {
        name
    }
}

/// Only what the map shows, and only where flash is short.
fn ideas(regions: &[Region], outputs: &[Output<'_>], discarded: &str) -> Vec<String> {
    let mut ideas: Vec<(u64, String)> = Vec::new();
    let full: Vec<usize> = (0..regions.len())
        .filter(|i| regions[*i].excess() > 0)
        .collect();
    let inputs = || {
        let there = outputs.iter().filter(|o| {
            let stored = o.load.filter(|_| o.content);
            let places = [Some(o.start), stored].into_iter().flatten();
            let mut found = places.filter_map(|start| region_of(regions, start));
            found.any(|index| full.contains(&index))
        });
        there.flat_map(|o| o.inputs.iter())
    };
    let sum = |wanted: &dyn Fn(&Input<'_>) -> bool| -> u64 {
        inputs().filter(|i| wanted(i)).map(|i| i.size).sum()
    };
    let library = |i: &Input<'_>, name: &str| {
        let end = i.file.split_once(".a(").map(|(l, _)| l);
        end.is_some_and(|l| l.rsplit(['/', '\\']).next() == Some(name))
    };
    let member = |i: &Input<'_>, names: &[&str]| {
        let inside = i.file.rsplit_once('(').map_or("", |(_, m)| m);
        names.iter().any(|n| inside.contains(n))
    };
    let show = crate::mcu::show;

    let own = |i: &Input<'_>| !i.file.contains(".a(") && i.file != "linker script";
    let whole = sum(&|i| own(i) && i.section == ".text");
    let single = sum(&|i| own(i) && i.section.starts_with(".text."));
    if whole > single {
        ideas.push((whole, format!(
            "{} of your code is not split into functions, so unused functions stay in. Compile with -ffunction-sections -fdata-sections and link with -Wl,--gc-sections.",
            show(whole)
)));
    } else if single > 0 && !discarded.contains("\n .text.") {
        ideas.push((
            single,
            "The linker removed no unused functions. Link with -Wl,--gc-sections.".to_owned(),
        ));
    }
    let libc = sum(&|i| library(i, "libc") || library(i, "libg"));
    if libc > 0 {
        ideas.push((
            libc,
            format!(
                "The large C library takes {}. The small one is chosen with --specs=nano.specs.",
                show(libc)
            ),
        ));
    }
    let nano = |i: &Input<'_>| library(i, "libc_nano") || library(i, "libg_nano");
    let float = sum(&|i| nano(i) && member(i, &["printf_float", "dtoa", "mprec"]));
    if float > 0 {
        ideas.push((float, format!(
            "Printing or converting numbers with a decimal point takes {}. Without -u _printf_float and %f it is not needed.",
            show(float)
)));
    }
    let double = sum(&|i| library(i, "libgcc") && member(i, &["muldf3", "addsubdf3", "divdf3"]));
    if double > 0 {
        ideas.push((double, format!(
            "Calculating with double in software takes {}. Use float, constants such as 0.1f, and sinf instead of sin.",
            show(double)
)));
    }
    let demangle = sum(&|i| member(i, &["cp-demangle"]));
    if demangle > 0 {
        ideas.push((demangle, format!(
            "Code that prints C++ names after an unhandled exception takes {}. Define your own __gnu_cxx::__verbose_terminate_handler to leave it out.",
            show(demangle)
)));
    }
    // The one that concerns the most bytes first.
    ideas.sort_by_key(|(size, _)| std::cmp::Reverse(*size));
    ideas.into_iter().map(|(_, text)| text).collect()
}
