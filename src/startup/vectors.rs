//! What must be right before `main` runs: the vector table, the start of the
//! stack, the FPU and the constructors of C++.

use super::{all_functions, Row, Startup};
use crate::calls::CallGraph;
use crate::constants::{self, Facts, Known};
use crate::elf::{Elf, Function};
use crate::interrupts;
use crate::mcu::{show, Mcu};
use crate::pointers::Pointers;
use crate::su::StackUsage;
use crate::verify::{Issue, Status};
use std::collections::{BTreeMap, BTreeSet};

/// Vector Table Offset Register
const VTOR: u32 = 0xe000_ed08;
/// Coprocessor Access Control Register: switches the FPU on.
const CPACR: u32 = 0xe000_ed88;
const LONGEST: u32 = 512;

/// GCC adds these to every program; without them nothing is missing.
const HARMLESS: [&str; 3] = ["frame_dummy", "register_tm_clones", "__do_global_dtors_aux"];

fn row(function: &str, status: Status, message: String) -> Row {
    Row {
        function: function.to_owned(),
        issues: vec![Issue::new(status, message)],
    }
}

pub fn check(elf: &Elf, pointers: &Pointers, found: &mut Startup) {
    let functions = all_functions(elf);
    let stored = elf.stored_code_addresses();
    let facts: BTreeMap<u32, Facts> = functions
        .iter()
        .map(|(at, f)| (*at, constants::facts(elf, f, &stored, &|_| false)))
        .collect();
    let mut graph = CallGraph::with_estimates(elf, &StackUsage::default());
    pointers.connect(&mut graph, &BTreeSet::new());
    // From the start, and from everything whose address is used
    let built = facts.values().flat_map(|f| &f.built).copied();
    let taken = built.filter(|a| a & 1 == 1).map(|a| a & !1);
    let mut used: BTreeSet<u32> = taken.chain(stored).chain([elf.entry & !1]).collect();
    used.retain(|a| functions.contains_key(a));
    let mut queue: Vec<u32> = used.iter().copied().collect();
    while let Some(at) = queue.pop() {
        queue.extend(graph.callees(at).into_iter().filter(|to| used.insert(*to)));
    }

    if let Some(table) = interrupts::table(elf).or_else(|| misaligned(elf, &functions)) {
        stack(elf, table, found);
        entries(elf, table, &functions, found);
        if table % 128 == 0 {
            place(table, &functions, &facts, found);
        }
    }
    fpu(elf, &functions, &facts, &used, found);
    constructors(elf, &functions, &facts, &used, found);
}

/// A variable that looks like the vector table, but where no table can be.
fn misaligned(elf: &Elf, functions: &BTreeMap<u32, Function>) -> Option<u32> {
    let handler = |at: u32| {
        let word = elf.word(at)?;
        (word & 1 == 1 && functions.contains_key(&(word & !1))).then_some(word & !1)
    };
    let mut tables = elf.objects.iter().filter(|(at, size)| {
        *size >= 64
            && at % 128 != 0
            && at.checked_add(16).is_some()
            && elf
                .word(*at)
                .is_some_and(|top| (0x1000_0000..0x4000_0000).contains(&top))
            && handler(at + 4) == Some(elf.entry & !1)
            && handler(at + 8).is_some()
            && handler(at + 12).is_some()
    });
    let first = tables.next()?.0;
    tables.next().is_none().then_some(first)
}

fn stack(elf: &Elf, table: u32, found: &mut Startup) {
    let Some(top) = elf.word(table).filter(|top| top % 8 != 0) else {
        return;
    };
    let hint = match top % 8 {
        7 => " The last address of the RAM is one too low; use its end.",
        _ => "",
    };
    found.rows.push(row(
        "main stack",
        Status::BadStackStart,
        format!(
            "It starts at 0x{top:08X}, which is not a multiple of 8. Numbers of 64 bits, such as a \
             double in printf, can then come out wrong. Change it in the linker script.{hint}"
        ),
    ));
}

/// Whether the main stack starts behind the RAM of this chip.
pub fn outside(elf: &Elf, mcu: &Mcu) -> Option<Row> {
    const START: u32 = 0x2000_0000;
    let top = elf.word(interrupts::table(elf)?)?;
    let size = mcu.ram + mcu.extra_ram;
    // Other blocks of RAM have addresses that are not known here.
    let used = u64::from(top.checked_sub(START).filter(|u| *u < 0x100_0000)?);
    (used > size).then(|| {
        row(
            "main stack",
            Status::BadStackStart,
            format!(
                "It starts at 0x{top:08X}, but the {} has only {} of RAM. The first use of the stack \
                 fails. Is this the linker script for another chip?",
                mcu.name,
                show(size)
            ),
        )
    })
}

/// Handlers whose address lacks the bit for Thumb code.
fn entries(elf: &Elf, table: u32, functions: &BTreeMap<u32, Function>, found: &mut Startup) {
    let size = elf.variables.get(&table).map(|(size, _)| *size);
    // The processor puts the number of the handler into the low bits.
    let needed = size
        .unwrap_or(0)
        .clamp(128, LONGEST * 4)
        .next_power_of_two();
    let size = size.unwrap_or(LONGEST * 4);
    if table % needed != 0 {
        found.rows.push(row(
            "vector table",
            Status::BadVectorTable,
            format!(
                "It is at 0x{table:08X}. The processor needs a multiple of at least {needed} (0x{needed:X}), or it \
                 calls the wrong handlers. Align it in the linker script."
            ),
        ));
    }
    let mut wrong: Vec<(u32, String)> = Vec::new();
    for number in 2..(size / 4).min(LONGEST) {
        let Some(at) = table.checked_add(number * 4) else {
            break;
        };
        let Some(word) = elf.word(at).filter(|_| !functions.contains_key(&at)) else {
            break; // code follows
        };
        match functions.get(&(word & !1)) {
            Some(function) if word & 1 == 0 => wrong.push((number, function.name.clone())),
            Some(_) => {}
            // A label in assembly without a type
            None if word & 1 == 0 && word != 0 && elf.is_code(word) => {
                let name = elf.labels.get(&word).cloned();
                wrong.push((number, name.unwrap_or_else(|| format!("0x{word:08X}"))));
            }
            None if word == 0 => {}
            // Reserved places may hold a sum or a mark for the boot ROM.
            None if number < 16 => {}
            None => break,
        }
    }
    for (number, name) in wrong {
        let which = match number {
            16.. => format!("IRQ {}", number - 16),
            _ => format!("exception {number}"),
        };
        found.rows.push(row(
            &name,
            Status::BadVectorTable,
            format!(
                "Its address in the vector table ({which}) has the lowest bit clear, so this \
                 interrupt ends in a HardFault. In assembly, write .thumb_func or \
                 \".type {name}, %function\" before the label."
            ),
        ));
    }
}

/// Whether VTOR is set to where the table is.
fn place(
    table: u32,
    functions: &BTreeMap<u32, Function>,
    facts: &BTreeMap<u32, Facts>,
    found: &mut Startup,
) {
    let mut values = Vec::new();
    for (at, facts) in facts {
        for write in facts.writes.iter().filter(|w| w.to == Some(VTOR)) {
            match write.value {
                Known::Const(value) => values.push((*at, value)),
                // Worked out while running
                _ => return,
            }
        }
    }
    let start = table & 0xff_ffff == 0;
    let Some((at, value)) = values.first() else {
        if !start {
            found.notes.push(format!(
                "The vector table is at 0x{table:08X}, and nothing here writes SCB->VTOR. The boot \
                 ROM or bootloader must do that before it starts this firmware."
            ));
        }
        return;
    };
    // Address 0 often shows the start of the flash. A bootloader sets the
    // address of the next program, which is further back.
    let right = |value: u32| value >= table || value == 0 && start;
    if values.iter().any(|(_, value)| right(*value)) {
        return;
    }
    found.rows.push(row(
        functions.get(at).map_or("?", |f| &f.name),
        Status::BadVectorTable,
        format!(
            "It sets SCB->VTOR to 0x{value:08X}, but the vector table is at 0x{table:08X}. Interrupts \
             then go to the bootloader. With STM32Cube, set VECT_TAB_OFFSET."
        ),
    ));
}

fn fpu(
    elf: &Elf,
    functions: &BTreeMap<u32, Function>,
    facts: &BTreeMap<u32, Facts>,
    used: &BTreeSet<u32>,
    found: &mut Startup,
) {
    let on = facts.values().any(|f| {
        f.writes.iter().any(|w| w.to == Some(CPACR))
            || f.reads.contains(&CPACR)
            || f.numbers.contains(&CPACR)
    });
    if on || elf.has_word(CPACR) {
        return;
    }
    let mut using = used.iter().filter_map(|a| functions.get(a));
    let Some(first) = using.find(|f| constants::floating_point(elf, f).0) else {
        return;
    };
    found.rows.push(row(
        &first.name,
        Status::FpuOff,
        "It has instructions for the FPU, but nothing here switches the FPU on, so the first one is \
         a HardFault. Set CP10 and CP11 in SCB->CPACR at the start of the reset handler; SystemInit \
         of CMSIS does it if __FPU_USED is 1. Only a bootloader that does it already makes this right."
            .into(),
    ));
}

/// Functions that must run before `main`, if nothing uses their list.
fn constructors(
    elf: &Elf,
    functions: &BTreeMap<u32, Function>,
    facts: &BTreeMap<u32, Facts>,
    used: &BTreeSet<u32>,
    found: &mut Startup,
) {
    for (start, size) in elf.start_lists() {
        let entries = (0..size / 4).filter_map(|n| elf.word(start.checked_add(n * 4)?));
        let entries = entries.filter_map(|word| functions.get(&(word & !1)));
        let wanted: Vec<&str> = entries
            .map(|f| f.name.as_str())
            .filter(|name| !HARMLESS.contains(name))
            .collect();
        let Some(first) = wanted.first() else {
            continue;
        };
        let ends = [start, start.wrapping_add(size)];
        let names = |address: &u32| {
            let words = functions
                .get(address)
                .and_then(|f| elf.code(f))
                .unwrap_or_default();
            let odd = (address & 3) as usize;
            let mut words = words.get(odd..).unwrap_or_default().chunks_exact(4);
            let facts = facts.get(address);
            words.any(|w| ends.contains(&u32::from_le_bytes([w[0], w[1], w[2], w[3]])))
                || facts.is_some_and(|f| ends.iter().any(|e| f.numbers.contains(e)))
        };
        let users: Vec<u32> = functions.keys().copied().filter(names).collect();
        let runs = match users.is_empty() {
            // Something that is no function may still know it.
            true => ends.iter().any(|e| elf.has_word(*e)),
            false => users.iter().any(|u| used.contains(u)),
        };
        if runs {
            continue;
        }
        let more = match wanted.len() {
            1 => String::new(),
            n => format!(" and {} more", n - 1),
        };
        found.rows.push(row(
            first,
            Status::ConstructorsNotRun,
            format!(
                "This{more} must run before main, but nothing calls the functions in .init_array. \
                 Global C++ objects then stay empty. Call __libc_init_array in the reset handler."
            ),
        ));
    }
}
