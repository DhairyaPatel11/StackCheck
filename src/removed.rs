//! Waits of which nothing is left. After `ready = 0; while (!ready);` GCC knows
//! the value, so it makes an empty endless loop. If nothing else needs the
//! variable, that is not in the firmware either.
//!
//! Firmware also stops on purpose in such loops. What the compiler was told
//! tells them apart: a function that has to return a value should return.

use crate::constants;
use crate::elf::{puncover_name, Elf, Function};
use crate::startup::{Row, Startup};
use crate::verify::{Issue, Status};
use crate::{units, waits};
use std::collections::{BTreeMap, BTreeSet};

/// Parts of names of functions that stop on purpose.
const STOPS: [&str; 16] = [
    "abort", "assert", "crash", "dead", "die", "error", "exit", "fail", "fatal", "fault", "halt",
    "handler", "hang", "panic", "reset", "trap",
];

/// Whether a name says that the function stops on purpose.
pub fn stops(name: &str) -> bool {
    let name = name.to_lowercase();
    STOPS.iter().any(|part| name.contains(part))
}

/// Functions that can only end in an empty endless loop, and where that is. With
/// `true`, the loop tests a value that cannot change, as at `-O1`.
pub fn loops(elf: &Elf, functions: &BTreeMap<u32, Function>) -> BTreeMap<u32, (u32, bool)> {
    let stored = elf.stored_code_addresses();
    let mut loops = BTreeMap::new();
    for (address, function) in functions {
        let facts = constants::facts(elf, function, &stored, &|_| false);
        let waits = waits::find(elf, function, &facts);
        // `main` may stay in its last loop, although it returns an `int`.
        let ends = puncover_name(&function.name) != "main"
            && constants::never_returns(elf, function, &|_| false);
        let mut empty = waits.iter().filter(|w| w.reads.is_empty());
        if let Some(wait) = empty.find(|w| w.tests || ends) {
            loops.insert(*address, (wait.at, wait.tests));
        }
    }
    loops
}

pub fn check(elf: &Elf, functions: &BTreeMap<u32, Function>, found: &mut Startup) {
    let mut loops = loops(elf, functions);
    loops.retain(|_, (_, tests)| !*tests);
    if loops.is_empty() {
        return;
    }
    let wanted: BTreeSet<u32> = loops.keys().copied().collect();
    for (address, told) in units::told(elf, &wanted) {
        let (Some((at, _)), Some(function)) = (loops.get(&address), functions.get(&address)) else {
            continue;
        };
        let name = &function.name;
        let mut names = told.removed;
        if names.is_empty() {
            continue;
        }
        let more = names.len() > 4;
        names.truncate(4);
        let mut list = names.join(", ");
        if more {
            list += " and more";
        }
        if told.returns {
            let message = format!(
                "It has to return a value, but stays in an empty endless loop. From the same file, \
                 the compiler removed {list}. If the loop waits for one of these, that must be \
                 volatile."
            );
            found.rows.push(Row {
                function: name.clone(),
                issues: vec![Issue::new(Status::MissingVolatile, message).after(vec![*at])],
            });
            continue;
        }
        // Without anything before the loop, there is nothing to wait for.
        if !stops(name) && *at != address {
            found.notes.push(format!(
                "{name} stays in an empty endless loop. If it is meant to wait there, the variable \
                 must be volatile. From the same file, the compiler removed {list}."
            ));
        }
    }
}
