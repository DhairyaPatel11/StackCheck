//! Mistakes that stop the firmware as soon as it runs without a debugger.

mod vectors;

pub use vectors::outside;

use crate::calls::CallGraph;
use crate::constants;
use crate::elf::{puncover_name, Elf, Function};
use crate::formats;
use crate::interrupts::FAILURE;
use crate::mcu::{show, Part};
use crate::places::along;
use crate::pointers::Pointers;
use crate::su::StackUsage;
use crate::verify::{Issue, Status};
use crate::{err, removed, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

/// `bkpt 0xab` asks the debugger to do something, such as to print. Without
/// one, the processor goes to the HardFault handler.
const SEMIHOSTING: u16 = 0xbeab;
/// Debug Halting Control and Status Register: says whether there is a debugger.
const DEBUG_STATUS: u32 = 0xe000_edf0;

/// Gaps in the flash can be on purpose, such as before a file system.
const FAR: u64 = 32 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub function: String,
    pub issues: Vec<Issue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Startup {
    pub rows: Vec<Row>,
    pub notes: Vec<String>,
}

impl Startup {
    pub fn passed(&self) -> bool {
        self.rows.iter().all(|r| r.issues.is_empty())
    }
}

/// Every function once, with the size of its code.
fn all_functions(elf: &Elf) -> BTreeMap<u32, Function> {
    let sizes = elf.code_sizes();
    let mut functions: BTreeMap<u32, Function> = BTreeMap::new();
    for function in &elf.functions {
        functions.entry(function.address).or_insert_with(|| {
            let mut whole = function.clone();
            whole.size = sizes.get(&function.address).copied().unwrap_or(whole.size);
            whole
        });
    }
    functions
}

/// The functions with semihosting, whether something uses them or not.
pub fn asking(elf: &Elf) -> Vec<String> {
    let functions = all_functions(elf).into_values();
    let asking = functions.filter(|f| constants::has(elf, f, SEMIHOSTING));
    asking.map(|f| f.name).collect()
}

/// `skipped` are functions with semihosting that never run without a debugger.
pub fn check(elf: &Elf, pointers: &Pointers, skipped: &[String]) -> Result<Startup> {
    if !elf.is_cortex_m() {
        return err("startup needs firmware for a Cortex-M processor");
    }
    let mut found = Startup::default();
    let functions = all_functions(elf);
    semihosting(elf, &functions, pointers, skipped, &mut found)?;
    stored(elf, &mut found);
    vectors::check(elf, pointers, &mut found);
    removed::check(elf, &functions, &mut found);
    found.rows.extend(formats::check(elf, &functions));
    Ok(found)
}

/// Contents that are stored far away from the code. A `.bin` file is one piece,
/// so it is filled up to there.
fn stored(elf: &Elf, found: &mut Startup) {
    let mut parts = elf.memory_parts();
    parts.retain(|p| p.flash);
    parts.sort_by_key(|p| p.stored_at);
    let end = |p: &Part| u64::from(p.stored_at) + p.size;
    let mut groups: Vec<Vec<Part>> = Vec::new();
    for part in parts {
        let last = groups.last().map(|g| g.iter().map(end).max().unwrap_or(0));
        match (last, groups.last_mut()) {
            (Some(last), Some(group)) if u64::from(part.stored_at) < last + FAR => group.push(part),
            _ => groups.push(vec![part]),
        }
    }
    let inside = |p: &Part| {
        let offset = elf.entry.checked_sub(p.address);
        offset.is_some_and(|o| u64::from(o) < p.size)
    };
    let Some(home) = groups.iter().position(|g| g.iter().any(inside)) else {
        return;
    };
    let is_ram = |address: u32| (0x2000_0000..0x4000_0000).contains(&address);
    // Firmware that is loaded into RAM as a whole
    if is_ram(elf.entry) || groups.len() < 2 {
        return;
    }
    let first = u64::from(groups[0][0].stored_at);
    let last = groups.iter().flatten().map(end).max().unwrap_or(0);
    let file = show(last - first);
    for (n, group) in groups.iter().enumerate() {
        if n == home {
            continue;
        }
        let (ram, other): (Vec<&Part>, Vec<&Part>) =
            group.iter().partition(|p| is_ram(p.stored_at));
        for part in ram {
            found.rows.push(Row {
                function: part.name.clone(),
                issues: vec![Issue::new(Status::NotInFlash, format!(
                        "Its {} B are to be stored at 0x{:08X}, which is RAM, so they are gone after \
                         power-off, and a .bin file has {file}. Add AT> FLASH in the linker script, \
                         or (NOLOAD) if it needs no start values.",
                        part.size, part.stored_at
                    ))],
            });
        }
        if !other.is_empty() {
            let names: Vec<&str> = other.iter().take(4).map(|p| p.name.as_str()).collect();
            found.notes.push(format!(
                "{} is stored at 0x{:08X}, far from the code. A .bin file has {file}; use the .hex or \
                 .elf file if that is too much.",
                names.join(", "),
                other[0].stored_at
            ));
        }
    }
}

fn semihosting(
    elf: &Elf,
    functions: &BTreeMap<u32, Function>,
    pointers: &Pointers,
    skipped: &[String],
    found: &mut Startup,
) -> Result<()> {
    let asking: BTreeSet<u32> = functions
        .iter()
        .filter(|(_, f)| constants::has(elf, f, SEMIHOSTING))
        .map(|(address, _)| *address)
        .collect();
    let name = |address: u32| functions.get(&address).map_or("?", |f| f.name.as_str());
    for skip in skipped {
        if !asking.iter().any(|a| name(*a) == skip) {
            return err(format!("--skip {skip}: it has no semihosting"));
        }
    }
    let asking: BTreeSet<u32> = asking
        .into_iter()
        .filter(|a| !skipped.iter().any(|s| s == name(*a)))
        .collect();
    if asking.is_empty() {
        return Ok(());
    }

    let stored = elf.stored_code_addresses();
    let mut handles = BTreeSet::new();
    let mut careful = BTreeSet::new();
    let mut taken = stored.clone();
    for (address, function) in functions {
        let facts = constants::facts(elf, function, &stored, &|_| false);
        // Two instructions build the address, without a constant in between.
        let built = facts.built.iter().filter(|a| *a & 1 == 1).map(|a| a & !1);
        taken.extend(built);
        if facts.numbers.contains(&u32::from(SEMIHOSTING)) {
            handles.insert(*address);
        }
        if facts.reads.contains(&DEBUG_STATUS) {
            careful.insert(*address);
        }
    }

    let mut graph = CallGraph::with_estimates(elf, &StackUsage::default());
    pointers.connect(&mut graph, &BTreeSet::new());
    // A HardFault handler can recognise the instruction and continue behind it.
    let hard_fault = functions.iter().filter(|(_, f)| {
        let name = f.name.to_lowercase().replace('_', "");
        name.contains("hardfault")
    });
    let mut seen: BTreeSet<u32> = hard_fault.map(|(address, _)| *address).collect();
    let mut queue: Vec<u32> = seen.iter().copied().collect();
    while let Some(at) = queue.pop() {
        queue.extend(graph.callees(at).into_iter().filter(|to| seen.insert(*to)));
    }
    let handled = seen.intersection(&handles).next();
    // From the start first, then from what only an address leads to.
    let entry = elf.entry & !1;
    let first = [entry].into_iter().filter(|a| functions.contains_key(a));
    let others = taken.iter().copied().filter(|a| functions.contains_key(a));
    let mut before: HashMap<u32, Option<u32>> = HashMap::new();
    let mut reached: Vec<u32> = Vec::new();
    for root in first.chain(others) {
        if before.contains_key(&root) || skip_failure(name(root)) {
            continue;
        }
        before.insert(root, None);
        let mut queue = VecDeque::from([root]);
        while let Some(at) = queue.pop_front() {
            if asking.contains(&at) {
                reached.push(at);
            }
            for to in graph.callees(at) {
                if !before.contains_key(&to) && !skip_failure(name(to)) {
                    before.insert(to, Some(at));
                    queue.push_back(to);
                }
            }
        }
    }
    reached.retain(|a| !careful.contains(a));
    let Some(one) = reached.first() else {
        let names: Vec<&str> = asking.iter().take(4).map(|a| name(*a)).collect();
        found.notes.push(format!(
            "Semihosting is linked ({}), but is not used, only after a failure, or only if there is a debugger.",
            names.join(", ")
        ));
        return Ok(());
    };
    let path: Vec<&str> = before_that(&before, *one).into_iter().map(name).collect();
    let checks = before_that(&before, *one)
        .into_iter()
        .find(|a| careful.contains(a));
    let hint = checks.map_or(String::new(), |a| {
        format!(" {} seems to look for a debugger. If it does so before this, add --skip for the functions with semihosting.", name(a))
    });
    let more = match reached.len() {
        1 => String::new(),
        2 => " 1 more function does the same.".into(),
        n => format!(" {} more functions do the same.", n - 1),
    };
    if let Some(address) = handled {
        found.notes.push(format!(
            "{} seems to handle semihosting without a debugger ({}).",
            name(*address),
            path.join(" -> ")
        ));
        return Ok(());
    }
    found.rows.push(Row {
        function: name(*one).to_owned(),
        issues: vec![Issue::new(Status::Semihosting, format!(
                "It uses semihosting ({}), which needs a debugger. Without one, the firmware stops here.{more} Link with --specs=nosys.specs instead of rdimon.specs, and leave out initialise_monitor_handles.{hint}",
                path.join(" -> ")
            )).after(along(elf, &before_that(&before, *one)))],
    });
    Ok(())
}

/// The way to a function, from where it starts.
fn before_that(before: &HashMap<u32, Option<u32>>, last: u32) -> Vec<u32> {
    let mut path = vec![last];
    let mut at = last;
    while let Some(Some(caller)) = before.get(&at) {
        path.push(*caller);
        at = *caller;
    }
    path.reverse();
    path
}

/// After these, the firmware has stopped anyway.
fn skip_failure(name: &str) -> bool {
    FAILURE.contains(&puncover_name(name))
}
