//! How much memory the firmware needs, and which microcontrollers have it.

use crate::elf::Elf;
use crate::{err, Result};

const KB: u64 = 1024;
/// Smaller gaps between sections are alignment, and cannot be used.
const MAX_GAP: u64 = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Core {
    M0,
    M0Plus,
    M3,
    M4F,
    /// Floating point in single precision only.
    M7,
    /// Double precision as well.
    M7D,
    M33,
}

impl Core {
    pub fn name(self) -> &'static str {
        match self {
            Core::M0 => "Cortex-M0",
            Core::M0Plus => "Cortex-M0+",
            Core::M3 => "Cortex-M3",
            Core::M4F => "Cortex-M4F",
            Core::M7 | Core::M7D => "Cortex-M7",
            Core::M33 => "Cortex-M33",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mcu {
    pub name: String,
    pub board: String,
    /// Not known for sizes the user typed.
    pub core: Option<Core>,
    pub flash: u64,
    /// The largest block of RAM.
    pub ram: u64,
    /// Other blocks, at other addresses. Normal variables do not go there.
    pub extra_ram: u64,
}

// Sizes in KB. On boards with separate flash, as much as programs can use.
// Sources are listed in docs/FINDINGS.md.
const KNOWN: [(&str, &str, Core, u64, u64, u64); 25] = [
    ("STM32F030R8", "Nucleo-F030R8", Core::M0, 64, 8, 0),
    ("STM32F072RB", "Nucleo-F072RB", Core::M0, 128, 16, 0),
    ("STM32F103C8", "Blue Pill", Core::M3, 64, 20, 0),
    ("STM32F303RE", "Nucleo-F303RE", Core::M4F, 512, 64, 0),
    ("STM32F401RE", "Nucleo-F401RE", Core::M4F, 512, 96, 0),
    ("STM32F407VG", "STM32F4 Discovery", Core::M4F, 1024, 128, 64),
    ("STM32F411CE", "Black Pill", Core::M4F, 512, 128, 0),
    ("STM32F429ZI", "Nucleo-F429ZI", Core::M4F, 2048, 192, 64),
    ("STM32F446RE", "Nucleo-F446RE", Core::M4F, 512, 128, 0),
    ("STM32F746ZG", "Nucleo-F746ZG", Core::M7, 1024, 320, 0),
    ("STM32G071RB", "Nucleo-G071RB", Core::M0Plus, 128, 36, 0),
    ("STM32G431KB", "Nucleo-G431KB", Core::M4F, 128, 32, 0),
    ("STM32G474RE", "Nucleo-G474RE", Core::M4F, 512, 128, 0),
    ("STM32H743ZI", "Nucleo-H743ZI", Core::M7D, 2048, 512, 544),
    ("STM32L432KC", "Nucleo-L432KC", Core::M4F, 256, 64, 0),
    ("STM32L476RG", "Nucleo-L476RG", Core::M4F, 1024, 96, 32),
    ("nRF52832", "nRF52 DK", Core::M4F, 512, 64, 0),
    ("nRF52840", "nRF52840 DK", Core::M4F, 1024, 256, 0),
    ("nRF9160", "nRF9160 DK", Core::M33, 1024, 256, 0),
    ("RP2040", "Raspberry Pi Pico", Core::M0Plus, 2048, 264, 0),
    ("RP2350", "Raspberry Pi Pico 2", Core::M33, 4096, 520, 0),
    ("SAMD21G18", "Arduino Zero", Core::M0Plus, 256, 32, 0),
    ("SAMD51J19", "Feather M4 Express", Core::M4F, 512, 192, 0),
    ("i.MX RT1062 (4.0)", "Teensy 4.0", Core::M7D, 1984, 512, 512),
    ("i.MX RT1062 (4.1)", "Teensy 4.1", Core::M7D, 7936, 512, 512),
];

pub fn all() -> Vec<Mcu> {
    let make = |(name, board, core, flash, ram, extra): (&str, &str, Core, u64, u64, u64)| Mcu {
        name: name.to_owned(),
        board: board.to_owned(),
        core: Some(core),
        flash: flash * KB,
        ram: ram * KB,
        extra_ram: extra * KB,
    };
    KNOWN.into_iter().map(make).collect()
}

/// Finds a microcontroller by its name or board. Part of either is enough if
/// only one matches; `STM32F407VGT6` with the package at the end works too.
pub fn find(wanted: &str) -> Result<Mcu> {
    let plain = |text: &str| -> String {
        let kept = text.chars().filter(|c| c.is_ascii_alphanumeric());
        kept.map(|c| c.to_ascii_lowercase()).collect()
    };
    let key = plain(wanted);
    let known = all();
    let names = |found: &[Mcu]| {
        let names: Vec<&str> = found.iter().map(|m| m.name.as_str()).collect();
        names.join(", ")
    };
    if key.is_empty() {
        return err("name a microcontroller or board");
    }
    let exact = |m: &&Mcu| plain(&m.name) == key || plain(&m.board) == key;
    if let Some(found) = known.iter().find(exact) {
        return Ok(found.clone());
    }
    let near = |m: &&Mcu| {
        let name = plain(&m.name);
        name.contains(&key) || plain(&m.board).contains(&key) || key.starts_with(&name)
    };
    let mut found: Vec<Mcu> = known.iter().filter(near).cloned().collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => err(format!(
            "unknown microcontroller; known are {}. For another one, give its flash and RAM size",
            names(&known)
        )),
        _ => err(format!("several match: {}", names(&found))),
    }
}

/// A microcontroller that is not in the list.
pub fn custom(flash: u64, ram: u64) -> Mcu {
    Mcu {
        name: "Your microcontroller".into(),
        board: String::new(),
        core: None,
        flash,
        ram,
        extra_ram: 0,
    }
}

/// Reads `65536`, `64K` or `1M`.
pub fn size(text: &str) -> Result<u64> {
    let text = text.trim();
    let upper = text.to_ascii_uppercase();
    let upper = upper.strip_suffix('B').unwrap_or(&upper);
    let (digits, unit) = match upper.strip_suffix(['K', 'M']) {
        Some(digits) if upper.ends_with('K') => (digits, KB),
        Some(digits) => (digits, KB * KB),
        None => (upper, 1),
    };
    let value = digits.trim().parse::<u64>().ok();
    match value.and_then(|v| v.checked_mul(unit)) {
        Some(value) if value > 0 && value <= 1 << 32 => Ok(value),
        _ => err("a memory size looks like 65536, 64K or 1M"),
    }
}

/// `131072` as `128 KB`.
pub fn show(bytes: u64) -> String {
    match bytes {
        0..=9999 => format!("{bytes} B"),
        // More than a microcontroller has
        0x400_0000.. => format!("{} MB", bytes.div_ceil(KB * KB)),
        _ if bytes % KB == 0 => format!("{} KB", bytes / KB),
        _ => {
            // Rounded up, so that a full memory never looks smaller.
            let tenths = (u128::from(bytes) * 10).div_ceil(u128::from(KB));
            format!("{}.{} KB", tenths / 10, tenths % 10)
        }
    }
}

pub fn percent(part: u64, whole: u64) -> u64 {
    match whole {
        0 => 100,
        _ => u64::try_from((u128::from(part) * 100).div_ceil(u128::from(whole))).unwrap_or(100),
    }
}

/// One section of the firmware that takes up memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub address: u32,
    /// Where its contents are stored; differs for data copied at the start.
    pub stored_at: u32,
    pub size: u64,
    pub flash: bool,
    pub ram: bool,
}

/// What the linked firmware occupies. The main stack and a heap that grows at
/// run time are included only if the linker script reserves them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Need {
    pub parts: Vec<Part>,
    pub flash: u64,
    pub ram: u64,
    /// The largest amount in one block of RAM.
    pub largest_ram: u64,
}

pub fn need(elf: &Elf) -> Need {
    let parts = elf.memory_parts();
    let used = |mut ranges: Vec<(u64, u64)>| {
        ranges.sort_unstable();
        let (mut total, mut end) = (0u64, 0u64);
        for (start, size) in ranges {
            let stop = start.saturating_add(size);
            let gap = start.saturating_sub(end);
            if total > 0 && gap < MAX_GAP {
                total += gap;
            }
            // Overlapping sections occupy the memory once.
            total += stop.saturating_sub(start.max(end));
            end = end.max(stop);
        }
        total
    };
    let flash = parts.iter().filter(|p| p.flash);
    let ram = |block: Option<u32>| {
        let found = parts.iter().filter(|p| p.ram);
        let found = found.filter(|p| block.map_or(true, |b| p.address >> 24 == b));
        used(found.map(|p| (u64::from(p.address), p.size)).collect())
    };
    Need {
        flash: used(flash.map(|p| (u64::from(p.stored_at), p.size)).collect()),
        ram: ram(None),
        largest_ram: (0..256).map(|b| ram(Some(b))).max().unwrap_or(0),
        parts,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Fits,
    /// Enough RAM in total, but not in one piece.
    Split,
    TooBig,
    WrongCore,
}

impl Verdict {
    pub fn code(self) -> &'static str {
        match self {
            Verdict::Fits => "FITS",
            Verdict::Split => "RAM_SPLIT",
            Verdict::TooBig => "TOO_BIG",
            Verdict::WrongCore => "WRONG_CORE",
        }
    }
}

/// Compares the firmware with a microcontroller. The text says why.
pub fn check(elf: &Elf, need: &Need, mcu: &Mcu) -> (Verdict, Vec<String>) {
    let mut reasons = Vec::new();
    let mut verdict = Verdict::Fits;
    if need.largest_ram > mcu.ram && need.ram <= mcu.ram + mcu.extra_ram {
        verdict = Verdict::Split;
        reasons.push(format!(
            "The main RAM is {} too small. It fits only if you move that much into the other {} of RAM with the linker script.",
            show(need.largest_ram - mcu.ram),
            show(mcu.extra_ram)
        ));
    }
    for (what, needed, there) in [
        ("flash", need.flash, mcu.flash),
        ("RAM", need.ram, mcu.ram + mcu.extra_ram),
    ] {
        if needed > there {
            verdict = Verdict::TooBig;
            reasons.push(format!("{} of {what} missing.", show(needed - there)));
        }
    }
    if let Some(reason) = mcu.core.and_then(|core| wrong_core(elf, core)) {
        verdict = Verdict::WrongCore;
        reasons.push(reason);
    }
    (verdict, reasons)
}

/// Why this processor cannot run the firmware as it was compiled.
fn wrong_core(elf: &Elf, core: Core) -> Option<String> {
    let build = elf.build;
    let small = matches!(core, Core::M0 | Core::M0Plus);
    let built_for = match build.architecture {
        // Armv6-M runs everywhere.
        0 | 11 | 12 => None,
        10 if small => Some("Cortex-M3 or later"),
        13 if small || core == Core::M3 => Some("Cortex-M4 or M7"),
        16 | 17 if core != Core::M33 => Some("Armv8-M"),
        21.. => Some("Armv8.1-M"),
        _ => None,
    };
    if let Some(built_for) = built_for {
        return Some(format!(
            "The code was compiled for {built_for}; compile it again for {}.",
            core.name()
        ));
    }
    let has_unit = !small && core != Core::M3;
    let double = build.floating_point != 0 && build.hardware_floats != 1;
    if build.floating_point != 0 && !has_unit || double && core != Core::M7D {
        return Some(format!(
            "The code uses floating-point instructions that {} does not have; compile it again.",
            core.name()
        ));
    }
    None
}
