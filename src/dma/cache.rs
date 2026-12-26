//! The data cache of the Cortex-M7. The DMA does not see it, so the program
//! must write it back before a transfer and discard it after one. Both work on
//! whole lines of 32 bytes.

use super::Family;
use crate::constants::{Facts, Known};
use crate::elf::Elf;

const LINE: u32 = 32;
/// Switches the caches on and off.
const CONTROL: u32 = 0xe000_ed14;
/// Discards one line by its number, as is done before the cache is on.
const DISCARD: u32 = 0xe000_ef60;
/// DCIMVAC, DCCMVAU, DCCMVAC, DCCSW, DCCIMVAC and DCCISW: write back or discard
const CARE: [u32; 6] = [
    0xe000_ef5c,
    0xe000_ef64,
    0xe000_ef68,
    0xe000_ef6c,
    0xe000_ef70,
    0xe000_ef74,
];
/// Regions of the memory protection unit, which can keep memory out of the cache
const REGIONS: std::ops::Range<u32> = 0xe000_ed9c..0xe000_edbc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Cache {
    /// Something is written back or discarded.
    pub care: bool,
    /// Some memory may be left out.
    pub regions: bool,
}

/// `None` if no code that switches the data cache on was found.
pub(super) fn find<'a>(all: impl Iterator<Item = &'a Facts>) -> Option<Cache> {
    let mut on = false;
    let mut cache = Cache {
        care: false,
        regions: false,
    };
    for facts in all {
        let changes = |address: &u32| facts.changes.contains(address);
        let switches = changes(&CONTROL) && changes(&DISCARD);
        on |= switches;
        // Discarding it all once more, after or without switching it on
        let discards = facts.stores.iter().filter(|s| match s.base {
            Known::Const(base) => base.wrapping_add(s.offset) == DISCARD,
            _ => false,
        });
        cache.care |= CARE.iter().any(changes) || discards.count() > usize::from(switches);
        cache.regions |= facts.changes.range(REGIONS).next().is_some();
    }
    on.then_some(cache)
}

/// Whether this RAM goes through the cache, as long as no region says
/// otherwise. `None` if that depends on the microcontroller.
pub(super) fn is_cached(family: Family, chip: &str, address: u32) -> Option<bool> {
    let chip = chip.to_ascii_uppercase();
    match (family, address) {
        (Family::H7, 0x2400_0000..=0x3fff_ffff) => Some(true),
        (Family::F7 | Family::F4, 0x2002_0000..=0x2007_ffff) => Some(true),
        // The RAM next to the processor has 64 KB, or 128 KB in the F76 and F77.
        (Family::F7 | Family::F4, 0x2001_0000..=0x2001_ffff) => {
            let small = ["STM32F72", "STM32F73", "STM32F74", "STM32F75"];
            let large = ["STM32F76", "STM32F77"];
            let is = |all: &[&str]| all.iter().any(|start| chip.starts_with(start));
            (is(&small) || is(&large)).then(|| is(&small))
        }
        _ => Some(false),
    }
}

/// Variables in the first and the last line of the buffer at `address`. `None`
/// if it is only a part of a variable.
pub(super) fn neighbours(elf: &Elf, address: u32) -> Option<Vec<String>> {
    let (start, size) = elf.variable_at(address)?;
    if start != address {
        return None;
    }
    let end = start.checked_add(size)?;
    let first = start / LINE * LINE;
    let last = end.checked_add(LINE - 1)? / LINE * LINE;
    // Another variable can begin far before the line.
    let before = elf.variables.range(..start).next_back();
    let after = elf.variables.range(end..last);
    let near = before
        .into_iter()
        .filter(|(at, (size, _))| at.saturating_add(*size) > first)
        .chain(after)
        .filter(|(_, (size, _))| *size > 0);
    Some(near.map(|(_, (_, name))| name.clone()).collect())
}

/// Whether the DMA writes to this argument of a function of ST's HAL.
pub(super) fn receives(user: &str, argument: u8) -> bool {
    let both = ["TransmitReceive", "DMA_Start", "SRAM_Read", "SDRAM_Read"];
    if both.iter().any(|name| user.contains(name)) && !user.contains("ADC_Start") {
        return argument == 2;
    }
    let names = [
        "Receive",
        "ReadBlocks",
        "ReadStart",
        "ADC_Start",
        "ADCEx_MultiModeStart",
        "DFSDM_Filter",
        "DCMI_Start",
        "TIM_IC_Start",
        "TIM_Encoder_Start",
        "HallSensor_Start",
    ];
    names.iter().any(|name| user.contains(name))
}
