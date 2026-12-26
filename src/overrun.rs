//! Serial interrupts of STM32 microcontrollers that read the data, but never
//! clear an overrun. A byte that comes before the last one was read sets a flag
//! that keeps the interrupt active, so nothing less urgent runs any more.
//!
//! The older chips clear the flag when the status and then the data are read,
//! the newer ones when a register for that is written.

use crate::constants::{Facts, Known, Site};
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

/// Name, address and interrupt numbers, which differ between families. Both
/// must fit, so that other makers' chips are not judged.
const PORTS: [(&str, u32, &[u32]); 12] = [
    ("USART1", 0x4001_1000, &[37]),
    ("USART1", 0x4001_3800, &[27, 37]),
    ("USART2", 0x4000_4400, &[28, 38]),
    ("USART3", 0x4000_4800, &[29, 39]),
    ("UART4", 0x4000_4c00, &[29, 48, 52]),
    ("UART5", 0x4000_5000, &[29, 49, 53]),
    ("USART6", 0x4001_1400, &[29, 71]),
    ("USART7", 0x4001_1800, &[29]),
    ("USART8", 0x4001_1c00, &[29]),
    ("UART7", 0x4000_7800, &[82]),
    ("UART8", 0x4000_7c00, &[83]),
    ("LPUART1", 0x4000_8000, &[70]),
];

/// Data register of the older chips, whose status register comes first.
const DATA: u32 = 4;
const OLD_CONTROL: u32 = 0xc;
/// The same for the newer chips, whose first register is for control.
const NEW_DATA: u32 = 0x24;
const CLEAR: u32 = 0x20;
const CLEARS_OVERRUN: u32 = 1 << 3;
const CONTROL_3: u32 = 8;
const NO_OVERRUN: u32 = 1 << 12;
/// Registers that only the newer chips have.
const ONLY_NEW: Range<u32> = 0x1c..0x2c;

/// ST's functions that get the port as a pointer, so what they do to it is not
/// seen.
const LIBRARY: [&str; 8] = [
    "HAL_UART",
    "HAL_USART",
    "HAL_LIN",
    "HAL_IRDA",
    "HAL_SMARTCARD",
    "HAL_RS485",
    "LL_USART_",
    "LL_LPUART_",
];

#[derive(Debug, PartialEq, Eq)]
pub struct Overrun {
    pub message: String,
    /// The instruction that reads the data.
    pub at: u32,
    /// Why it may still be right.
    pub doubt: Option<&'static str>,
}

/// What some functions do to registers at fixed addresses.
struct Use<'a> {
    all: Vec<&'a Facts>,
}

impl Use<'_> {
    fn read(&self, address: u32) -> Option<u32> {
        let loads = self.all.iter().flat_map(|f| &f.loads);
        loads
            .filter(|(_, to)| **to == address)
            .map(|(at, _)| *at)
            .min()
    }

    fn touches(&self, addresses: Range<u32>) -> bool {
        self.all.iter().any(|f| {
            f.changes.range(addresses.clone()).next().is_some()
                || f.loads.values().any(|to| addresses.contains(to))
        })
    }

    /// Whether a write to this register can set the bits. `None` if the value
    /// is not known.
    fn sets(&self, address: u32, bits: u32) -> Option<bool> {
        let mut unknown = false;
        for facts in self.all.iter().filter(|f| f.changes.contains(&address)) {
            let mut seen = false;
            for store in &facts.stores {
                let Known::Const(base) = store.base else {
                    continue;
                };
                if base.wrapping_add(store.offset) != address {
                    continue;
                }
                seen = true;
                match store.value {
                    Known::Const(value) if value & bits != 0 => return Some(true),
                    Known::Const(_) => {}
                    _ => unknown = true,
                }
            }
            // One or two bytes, whose value is not noted
            unknown |= !seen;
        }
        (!unknown).then_some(false)
    }

    /// Whether the status is read, also through the second address that each
    /// bit has in the older chips.
    fn reads_status(&self, base: u32) -> bool {
        let bits = 0x4200_0000 + (base - 0x4000_0000) * 32;
        let mut loads = self.all.iter().flat_map(|f| f.loads.values());
        loads.any(|to| (base..base + DATA).contains(to) || (bits..bits + 128).contains(to))
    }
}

/// Whether a call hands over this value, and the function uses it as an address.
/// Otherwise it is only what an earlier instruction left in the register.
fn gives(facts: &BTreeMap<u32, Facts>, site: &Site, value: Known) -> bool {
    let places = |site: &Site, value| -> Vec<u8> {
        let all = (0..).zip(site.arguments);
        all.filter(|(_, a)| *a == value).map(|(n, _)| n).collect()
    };
    let mut open: Vec<(u32, u8)> = Vec::new();
    open.extend(places(site, value).into_iter().map(|n| (site.to, n)));
    let mut seen = HashSet::new();
    while let Some((function, argument)) = open.pop() {
        if !seen.insert((function, argument)) {
            continue;
        }
        let Some(found) = facts.get(&function) else {
            return true;
        };
        if found.followed.contains(&argument) {
            return true;
        }
        for site in &found.sites {
            let on = places(site, Known::Argument(argument));
            open.extend(on.into_iter().map(|n| (site.to, n)));
        }
    }
    false
}

/// `interrupt` is the number without the processor's own, `below` what the
/// handler can reach, and `closed` whether that is all. `old` is whether the
/// processor is one that chips with the older registers have.
pub fn check(
    interrupt: u32,
    facts: &BTreeMap<u32, Facts>,
    below: &HashSet<u32>,
    closed: bool,
    old: bool,
    name: &dyn Fn(u32) -> String,
) -> Vec<Overrun> {
    let ports = PORTS.iter().filter(|(_, _, all)| all.contains(&interrupt));
    let ports: Vec<_> = ports.collect();
    // These numbers are timers in the chips with a Cortex-M3 or M4.
    if ports.is_empty() || old && interrupt < 30 {
        return Vec::new();
    }
    let library = |f: &u32| {
        let name = name(*f);
        LIBRARY.iter().any(|start| name.starts_with(start))
    };
    if below.iter().any(library) {
        return Vec::new();
    }
    let handler = Use {
        all: below.iter().filter_map(|f| facts.get(f)).collect(),
    };
    let everything = Use {
        all: facts.values().collect(),
    };
    let new = |base: u32| base + ONLY_NEW.start..base + ONLY_NEW.end;
    let is_new = !old
        || PORTS
            .iter()
            .any(|(_, base, _)| everything.touches(new(*base)));
    let mut found = Vec::new();
    for (port, base, _) in ports {
        let data = base + if is_new { NEW_DATA } else { DATA };
        let Some(at) = handler.read(data) else {
            continue;
        };
        // In the F1, this is the address of pins, and USART1 is elsewhere.
        if *base == 0x4001_1000 && handler.touches(0x4001_3800..0x4001_382c) {
            continue;
        }
        let mut doubt = None;
        let message = if is_new {
            if handler.sets(base + CLEAR, CLEARS_OVERRUN) != Some(false) {
                continue;
            }
            match everything.sets(base + CONTROL_3, NO_OVERRUN) {
                Some(true) => continue,
                None => doubt = Some("some code may set OVRDIS in CR3, which switches that off"),
                Some(false) if facts.keys().any(library) => {
                    doubt =
                        Some("ST's library may have set OVRDIS in CR3, which switches that off");
                }
                Some(false) => {}
            }
            format!(
                "It reads the data of {port}, but never clears an overrun. If a byte comes before \
                 the last one was read, this interrupt starts again and again, and nothing less \
                 urgent runs any more. Write USART_ICR_ORECF to ICR each time."
            )
        } else {
            if handler.reads_status(*base) {
                continue;
            }
            format!(
                "It reads the data of {port}, but never the status. If a byte comes before the \
                 last one was read, this interrupt starts again and again, and nothing less \
                 urgent runs any more. Read SR and then DR, which clears the overrun."
            )
        };
        let control = base + if is_new { 0 } else { OLD_CONTROL };
        let mut sites = handler.all.iter().flat_map(|f| &f.sites);
        if handler.touches(control..control + 4) {
            doubt = Some("it also changes CR1, and may switch the receiver off");
        } else if sites.any(|site| gives(facts, site, Known::Const(*base))) {
            doubt = Some("it gives the port to another function, which may do that");
        } else if !closed {
            doubt = Some("it calls functions that are not known, which may do that");
        }
        found.push(Overrun { message, at, doubt });
    }
    found
}
