//! What keeps `_sbrk`, which gives `malloc` its memory, from going too far.

use super::position::states;
use super::{step, sweep, Const, Frame, Known};
use crate::elf::{Elf, Function, HEAP_STARTS};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// Nothing is compared, except with 0.
    Missing,
    /// The stack pointer of whoever asks for memory
    StackPointer,
    /// Something else, which is usually right
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Growth {
    pub limit: Limit,
    /// Where the heap begins
    pub start: Option<u32>,
}

/// Called when there is no memory left
fn reports(name: &str) -> bool {
    ["errno", "write", "abort", "exit", "puts", "print"]
        .iter()
        .any(|part| name.contains(part))
}

/// `None` if the machine code does not settle it.
pub fn growth(elf: &Elf, function: &Function, stored: &BTreeSet<u32>) -> Option<Growth> {
    let code = sweep(elf, function);
    let states = states(elf, function, stored);
    let mut limit = Limit::Missing;
    let mut keeps = false;
    let mut calls = false;
    let mut special = false;
    let mut starts = BTreeSet::new();
    for (at, (state, _)) in &states {
        let one = code.get(at)?;
        let (first, second) = (one.first, one.second);
        let r = |n: u16| state.r[usize::from(n & 15)];
        let mut after = state.clone();
        step(elf, *at, one, &mut after);
        starts.extend(after.r.iter().filter_map(|value| {
            match value {
                Const(value) => HEAP_STARTS
                    .iter()
                    .any(|name| elf.places.get(*name) == Some(value))
                    .then_some(*value),
                _ => None,
            }
        }));
        // What is compared, and what a store writes
        let mut compared: Option<(Known, Known)> = None;
        let mut written: Option<(Known, Known)> = None;
        if one.length == 2 {
            match first {
                0x2800..=0x2fff => {
                    compared = Some((r(first >> 8 & 7), Const(u32::from(first & 0xff))));
                }
                0x4280..=0x42ff => compared = Some((r(first >> 3 & 7), r(first & 7))),
                0x4500..=0x45ff => {
                    compared = Some((r(first >> 3 & 15), r(first >> 4 & 8 | first & 7)));
                }
                // subs with registers, whose flags may be used
                0x1a00..=0x1bff => compared = Some((r(first >> 3 & 7), r(first >> 6 & 7))),
                0x6000..=0x67ff | 0x5000..=0x51ff => {
                    written = Some((r(first >> 3 & 7), r(first & 7)));
                }
                0x4780..=0x47ff => calls = true,
                _ => {}
            }
        } else {
            match first & 0xfff0 {
                // cmp.w and cmn.w, and subs.w with registers
                0xebb0 | 0xeb10 => compared = Some((r(first), r(second))),
                0xf1b0 | 0xf5b0 | 0xf110 | 0xf510 if second & 0x0f00 == 0x0f00 => {
                    compared = Some((r(first), Const(1)));
                }
                0xf8c0 | 0xf840 => written = Some((r(first), r(second >> 12))),
                _ => special |= first == 0xf3ef,
            }
            if first & 0xf800 == 0xf000 && second & 0xd000 == 0xd000 {
                let (_, branch) = crate::calls::decode(*at, first, Some(second));
                let to = match branch {
                    Some(crate::calls::Branch::Call(to)) => to,
                    _ => continue,
                };
                let called = elf.functions.iter().find(|f| f.address == to);
                calls |= !called.is_some_and(|f| reports(&f.name));
            }
        }
        match compared {
            None | Some((_, Const(0))) | Some((Const(0), _)) => {}
            Some((Frame(_), Frame(_))) => {}
            Some((Frame(_), _)) | Some((_, Frame(_))) => limit = Limit::StackPointer,
            Some(_) if limit == Limit::Missing => limit = Limit::Other,
            Some(_) => {}
        }
        keeps |= written.is_some_and(|(place, value)| {
            !matches!(place, Frame(_)) && !matches!(value, Const(_) | Frame(_))
        });
    }
    // A function that only says that there is no memory keeps nothing. After
    // other calls, or in an interrupt, something else may count.
    let settled = match limit {
        Limit::Other => true,
        Limit::Missing => keeps && !calls && !special,
        Limit::StackPointer => !calls && !special,
    };
    let mut starts = starts.into_iter();
    let start = starts.next().filter(|_| starts.next().is_none());
    settled.then_some(Growth { limit, start })
}
