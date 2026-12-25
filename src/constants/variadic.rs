//! Functions with `...`, such as a log function that calls `vsnprintf`. They
//! first save r0 to r3 on the stack, and then use an address in there, so
//! `facts` no longer follows what is on the stack.

use super::position::states;
use super::{step, sweep, Argument, Frame, Known, Site, Unknown};
use crate::elf::{Elf, Function};
use std::collections::BTreeSet;

/// The calls of such a function that pass on one of its own arguments. Empty
/// for any other function. Only `Argument` in the result means something.
pub fn variadic(elf: &Elf, function: &Function, stored: &BTreeSet<u32>) -> Vec<Site> {
    let code = sweep(elf, function);
    let first = code.get(&function.address).map(|one| one.first);
    // push {r0-r3}, {r1-r3}, {r2, r3} or {r3}
    if !matches!(first, Some(0xb40f | 0xb40e | 0xb40c | 0xb408)) {
        return Vec::new();
    }
    let states = states(elf, function, stored);
    let end = function.address.saturating_add(function.size);
    // An argument whose own address is stored or given to another function
    // could be changed anywhere. Reading through its address is fine.
    let mut taken = [false; 4];
    let mut take = |value: &Known| {
        if let Frame(at) = value {
            let place = at.wrapping_add(16);
            if let (Some(taken), 0) = (taken.get_mut(place as usize / 4), place % 4) {
                *taken = true;
            }
        }
    };
    for (at, (state, _)) in &states {
        state.slots.values().for_each(&mut take);
        let flow = code
            .get(at)
            .map(|one| step(elf, *at, one, &mut state.clone()));
        if flow.is_some_and(|flow| flow.call.is_some() || !flow.falls) {
            state.r[..4].iter().for_each(&mut take);
        }
    }
    let mut found = Vec::new();
    for (at, (state, _)) in &states {
        let Some(one) = code.get(at) else { continue };
        let r = &state.r;
        let arguments = [r[0], r[1], r[2], r[3]].map(|value| match value {
            Argument(n) if !taken[usize::from(n & 3)] => value,
            _ => Unknown,
        });
        let flow = step(elf, *at, one, &mut state.clone());
        let jumps = flow.jumps.into_iter().map(|to| (to, false));
        let jumps = jumps.filter(|(to, _)| !(function.address..end).contains(to));
        for (to, through_register) in flow.call.into_iter().chain(jumps) {
            found.push(Site {
                address: *at,
                to,
                arguments,
                through_register,
            });
        }
    }
    found
}
