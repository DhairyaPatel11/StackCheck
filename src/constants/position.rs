//! How far a function has moved the stack pointer at an instruction, and where
//! it keeps the address to return to.

use super::{cases, join, start, step, sweep, Const, Frame, Instruction, State, Unknown};
use crate::elf::{Elf, Function};
use std::collections::{BTreeMap, BTreeSet};

/// Where the return address is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Back {
    /// Still in LR
    Register,
    /// On the stack, this many bytes below where it was at the start
    Saved(u32),
    /// Overwritten by a call, as in functions that never return
    Lost,
    /// It depends on the way to this place.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// Bytes on the stack since the start of the function
    pub used: u32,
    pub back: Back,
}

fn used(state: &State) -> Option<u32> {
    match state.r[13] {
        Frame(at) => Some(at.wrapping_neg()).filter(|used| *used < 1 << 28),
        _ => None,
    }
}

/// `back` after an instruction. `state` is from before it.
fn follow(one: &Instruction, state: &State, back: Back) -> Back {
    let (first, second) = (one.first, one.second);
    // LR is the highest register in a list, so it comes first on the stack.
    let saves = match one.length {
        2 => (first & 0xff00 == 0xb500).then_some(4),
        _ if first == 0xe92d && second & 0x4000 != 0 => Some(4),
        // str lr, [sp, #-n]!
        _ if first == 0xf84d && second & 0xff00 == 0xed00 => Some(u32::from(second & 0xff)),
        _ => None,
    };
    if let Some(bytes) = saves {
        return match (back, used(state)) {
            (Back::Register, Some(used)) => Back::Saved(used + bytes),
            // Saved before, so this is some other value.
            _ => back,
        };
    }
    let restored = one.length == 4
        && (first == 0xe8bd && second & 0x4000 != 0
            || first == 0xf85d && second & 0xff00 == 0xeb00);
    if restored {
        return Back::Register;
    }
    // add lr, ..., as in the helpers for jump tables
    if one.length == 2 && first & 0xff87 == 0x4486 && back == Back::Register {
        return Back::Unknown;
    }
    // Any other instruction that writes LR
    let writes = match one.length {
        2 => first & 0xff87 == 0x4686 || first & 0xff80 == 0x4780,
        _ => first & 0xf800 == 0xf000 && second & 0xc000 == 0xc000,
    };
    match back {
        Back::Register if writes => Back::Lost,
        back => back,
    }
}

/// Whether the stack pointer moves by a value that is not known.
fn moves_unknown(one: &Instruction, state: &State) -> bool {
    let (first, second) = (one.first, one.second);
    if one.length == 2 {
        let by = state.r[usize::from(first >> 3 & 15)];
        // add sp, rm; and mov sp, rm
        first & 0xff87 == 0x4485 && !matches!(by, Const(_))
            || first & 0xff87 == 0x4685 && !matches!(by, Frame(_))
    } else {
        // add.w and sub.w with a register
        first & 0xfe00 == 0xea00 && second >> 8 & 15 == 13
    }
}

/// For each instruction that can be reached. Those where the stack pointer is
/// not certain are left out.
pub fn positions(
    elf: &Elf,
    function: &Function,
    stored: &BTreeSet<u32>,
) -> BTreeMap<u32, Position> {
    let states = states(elf, function, stored).into_iter();
    let known = states.filter_map(|(at, (state, back))| {
        let used = used(&state)?;
        Some((at, Position { used, back }))
    });
    known.collect()
}

/// What is known before each instruction that can be reached. Empty if the way
/// through the function is not clear.
pub(super) fn states(
    elf: &Elf,
    function: &Function,
    stored: &BTreeSet<u32>,
) -> BTreeMap<u32, (State, Back)> {
    let end = function.address.saturating_add(function.size);
    let code = sweep(elf, function);
    let helpers = elf.functions.iter().filter_map(|f| {
        let kind = f.name.strip_prefix("__gnu_thumb1_case_")?;
        Some((f.address, kind))
    });
    let helpers: BTreeMap<u32, &str> = helpers.collect();
    let first = (start(true), Back::Register);
    let mut states = BTreeMap::from([(function.address, first)]);
    let mut queue = vec![function.address];
    let mut work = code.len().saturating_mul(50);
    while let Some(at) = queue.pop() {
        if work == 0 {
            return BTreeMap::new();
        }
        work -= 1;
        let (Some(one), Some((before, back))) = (code.get(&at), states.get(&at).cloned()) else {
            continue;
        };
        let mut after = before.clone();
        let mut flow = step(elf, at, one, &mut after);
        if moves_unknown(one, &before) {
            after.r[13] = Unknown;
        }
        let mut then = follow(one, &before, back);
        if one.conditional {
            after = join(elf, before, &after);
            then = if then == back { back } else { Back::Unknown };
        }
        let mut next = flow.jumps;
        // A helper of GCC that goes on where a table behind the call says
        let helper = flow.call.and_then(|(to, _)| helpers.get(&(to & !1)));
        if let Some(kind) = helper {
            let from = at.wrapping_add(one.length);
            flow.falls = false;
            match cases(elf, kind, from, end) {
                Some(targets) => next.extend(targets),
                None => return BTreeMap::new(),
            }
        }
        if flow.stored {
            next.extend(stored.range(function.address..end));
        }
        next.extend((flow.falls || one.conditional).then_some(at.wrapping_add(one.length)));
        for to in next.into_iter().filter(|to| code.contains_key(to)) {
            let merged = match states.get(&to) {
                None => (after.clone(), then),
                Some((old, old_back)) => {
                    let back = if *old_back == then {
                        then
                    } else {
                        Back::Unknown
                    };
                    (join(elf, old.clone(), &after), back)
                }
            };
            if states.get(&to) != Some(&merged) {
                states.insert(to, merged);
                queue.push(to);
            }
        }
    }
    states
}
