//! Loops that wait for a variable but read it only once, because it is not
//! `volatile`. From `while (!ready);` GCC makes a load, a test, and then an
//! instruction that jumps to itself: no interrupt can end that.

use crate::calls::{decode, Branch};
use crate::constants::Facts;
use crate::elf::{Elf, Function};
use std::collections::BTreeSet;

/// Instructions between the load of the variable and the loop.
const BEFORE: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wait {
    /// First instruction of the loop.
    pub at: u32,
    /// Fixed addresses that decide whether the loop is entered, each with the
    /// instruction that reads it.
    pub reads: Vec<(u32, u32)>,
    /// The loop tests a value that cannot change any more. Otherwise it only
    /// jumps to itself, as in `if (failed) for (;;);`.
    pub tests: bool,
}

/// An instruction of a function, as far as it matters here.
struct One {
    at: u32,
    first: u16,
    second: u16,
    /// Where it jumps to, and whether it always does.
    jump: Option<(u32, bool)>,
    /// It ends what is known: a call, a return, a jump through a register.
    ends: bool,
}

impl One {
    /// The register that a load of a variable fills.
    fn loads(&self) -> Option<u16> {
        match self.first {
            0x5600..=0x5fff | 0x6800..=0x6fff | 0x7800..=0x7fff | 0x8800..=0x8fff => {
                Some(self.first & 7)
            }
            _ => match self.first & 0xfff0 {
                0xf8d0 | 0xf890 | 0xf8b0 | 0xf990 | 0xf9b0 => Some(self.second >> 12),
                _ => None,
            },
        }
    }

    /// Registers that a test reads, and one that it writes. `None` for
    /// anything that may do more.
    fn test(&self) -> Option<(Vec<u16>, Option<u16>)> {
        let (op, second) = (self.first, self.second);
        let low = |shift: u16| op >> shift & 7;
        Some(match op {
            0xbf00 | 0xbf10 | 0xbf20 | 0xbf30 => (vec![], None), // nop, yield, wfe, wfi
            0x2800..=0x2fff => (vec![low(8)], None),             // cmp r, #n
            // tst, cmp and cmn
            0x4200..=0x423f | 0x4280..=0x42ff => (vec![low(0), low(3)], None),
            0x4500..=0x45ff => (vec![low(0) | op >> 4 & 8, op >> 3 & 15], None),
            // A test of one bit
            0x0000..=0x17ff => (vec![low(3)], Some(low(0))),
            0x1a00..=0x1bff => (vec![low(3), low(6)], Some(low(0))), // subs
            _ => match (op & 0xfbf0, second & 0x8f00) {
                // tst.w, cmp.w and cmn.w with a number
                (0xf010 | 0xf1b0 | 0xf110, 0x0f00) => (vec![op & 15], None),
                _ => return None,
            },
        })
    }
}

fn decoded(elf: &Elf, function: &Function) -> Vec<One> {
    let code = elf.code(function).filter(|_| function.thumb);
    let code = code.unwrap_or_default();
    let half = |at: usize| {
        let two = code.get(at..at + 2)?;
        Some(u16::from_le_bytes([two[0], two[1]]))
    };
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(first) = half(at) {
        let address = function.address.wrapping_add(at as u32);
        if elf.is_data(address) {
            at += 2;
            continue;
        }
        let second = half(at + 2);
        let (length, branch) = decode(address, first, second);
        let second = second.unwrap_or(0);
        let near = |offset: u32| address.wrapping_add(4).wrapping_add(offset);
        let jump = match (first, branch) {
            // Conditional: b<c>
            (0xd000..=0xddff, _) => {
                let offset = i32::from(first as u8 as i8) * 2;
                Some((near(offset as u32), false))
            }
            // cbz and cbnz
            _ if first & 0xf500 == 0xb100 => {
                let offset = first >> 3 & 0x40 | first >> 2 & 0x3e;
                Some((near(offset.into()), false))
            }
            (_, Some(Branch::Jump(to))) => Some((to, length == 2 || second & 0x1000 != 0)),
            _ => None,
        };
        found.push(One {
            at: address,
            first,
            second,
            jump,
            ends: matches!(branch, Some(Branch::Call(_)))
                || first & 0xff00 == 0x4700
                || first & 0xff00 == 0xbd00
                || first & 0xffd0 == 0xe890,
        });
        at += length as usize;
    }
    found
}

/// Variables that are read shortly before the instruction with this index,
/// and the register that each fills.
fn before(code: &[One], facts: &Facts, index: usize) -> Vec<(u16, (u32, u32))> {
    let mut found = Vec::new();
    for one in code[..index].iter().rev().take(BEFORE) {
        if one.ends || one.jump.is_some_and(|(_, always)| always) {
            break;
        }
        if let (Some(register), Some(address)) = (one.loads(), facts.loads.get(&one.at)) {
            found.push((register, (*address, one.at)));
        }
    }
    found
}

pub fn find(elf: &Elf, function: &Function, facts: &Facts) -> Vec<Wait> {
    let code = decoded(elf, function);
    let mut found = Vec::new();
    for (end, last) in code.iter().enumerate() {
        let Some((to, always)) = last.jump.filter(|(to, _)| *to <= last.at) else {
            continue;
        };
        let Ok(start) = code.binary_search_by_key(&to, |one| one.at) else {
            continue;
        };
        let Some(body) = code.get(start..end).filter(|b| b.len() < 6) else {
            continue;
        };
        let Some(tests) = body.iter().map(One::test).collect::<Option<Vec<_>>>() else {
            continue;
        };
        let reads: BTreeSet<u16> = tests.iter().flat_map(|(reads, _)| reads).copied().collect();
        let written = |r: &u16| reads.contains(r);
        if tests.iter().filter_map(|(_, w)| w.as_ref()).any(written) {
            continue;
        }
        let mut variables = Vec::new();
        if always {
            if !reads.is_empty() {
                continue;
            }
            // Whatever comes here under a condition
            for (index, one) in code.iter().enumerate() {
                let falls = index + 1 == start && one.jump.is_some_and(|(_, always)| !always);
                let jumps = one.jump == Some((to, false));
                if falls || jumps {
                    let near = before(&code, facts, index);
                    variables.extend(near.into_iter().map(|(_, read)| read));
                }
            }
        } else {
            // The last load of each register that the loop tests
            let mut open = reads;
            for (register, read) in before(&code, facts, start) {
                if open.remove(&register) {
                    variables.push(read);
                }
            }
        }
        variables.sort_unstable();
        variables.dedup();
        found.push(Wait {
            at: to,
            reads: variables,
            tests: !always,
        });
    }
    found
}
