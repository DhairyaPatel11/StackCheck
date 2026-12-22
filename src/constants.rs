//! Which constants a Thumb function passes to the functions it calls.
//!
//! Follows register values through the machine code, joining them where paths
//! meet. A value that is not the same on every path is `Unknown`, and so is
//! everything in a function whose jumps cannot be followed. No guess is made.
//!
//! A jump to a stored address (a `switch` at `-O0`) may go to every address in
//! the function that is stored anywhere in the firmware.

use crate::calls::{decode, long_jump, wide_immediate, Branch};
use crate::elf::{Elf, Function};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Known {
    Const(u32),
    /// The function's own argument, 0 to 3, unchanged.
    Argument(u8),
    Unknown,
}
use Known::{Argument, Const, Unknown};

/// A call, or a jump to another function, with registers r0 to r3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub address: u32,
    pub to: u32,
    pub arguments: [Known; 4],
    /// The address came from a constant: `ldr r3, =f; blx r3`.
    pub through_register: bool,
}

type Registers = [Known; 16];

struct Instruction {
    first: u16,
    second: u16,
    length: u32,
    /// Runs only under a condition set by `it`.
    conditional: bool,
}

/// What an instruction does to the flow of the function.
#[derive(Default)]
struct Flow {
    /// Continues with the next instruction.
    falls: bool,
    jumps: Vec<u32>,
    call: Option<(u32, bool)>,
    /// Goes to an address that is stored somewhere.
    stored: bool,
    /// Leaves through an address in a constant pool.
    far: Option<u32>,
    /// Goes somewhere this module cannot follow.
    lost: bool,
}

fn start() -> Registers {
    let mut registers = [Unknown; 16];
    for (n, register) in registers.iter_mut().take(4).enumerate() {
        *register = Argument(n as u8);
    }
    registers
}

/// Every direct call in `function`. `stored` holds all code addresses found in
/// the firmware's data. `is_switch` tells whether a called address
/// is a compiler helper that reads a jump table placed after the call.
pub fn sites(
    elf: &Elf,
    function: &Function,
    stored: &BTreeSet<u32>,
    is_switch: &dyn Fn(u32) -> bool,
) -> Vec<Site> {
    let end = function.address.saturating_add(function.size);
    let code = sweep(elf, function);
    let mut states: BTreeMap<u32, Registers> = BTreeMap::from([(function.address, start())]);
    let mut queue = vec![function.address];
    let mut lost = false;
    while let Some(at) = queue.pop() {
        let (Some(one), Some(before)) = (code.get(&at), states.get(&at).copied()) else {
            continue;
        };
        let mut after = before;
        let mut flow = step(elf, at, one, &mut after);
        if flow.stored {
            flow.jumps.extend(stored.range(function.address..end));
        }
        flow.jumps.extend(flow.far);
        lost |= flow.lost || flow.call.is_some_and(|(to, _)| is_switch(to));
        if lost {
            break;
        }
        if one.conditional {
            after = join(before, after);
        }
        let next = (flow.falls || one.conditional).then_some(at.wrapping_add(one.length));
        for to in flow.jumps.into_iter().chain(next) {
            if !code.contains_key(&to) {
                continue;
            }
            let merged = states.get(&to).map_or(after, |old| join(*old, after));
            if states.get(&to) != Some(&merged) {
                states.insert(to, merged);
                queue.push(to);
            }
        }
    }
    let mut found = Vec::new();
    for (at, one) in &code {
        // Code that no path reached may still run, so nothing is known there.
        let state = states.get(at).filter(|_| !lost);
        let before = state.copied().unwrap_or([Unknown; 16]);
        let flow = step(elf, *at, one, &mut before.clone());
        let outside = |to: &u32| !(function.address..end).contains(to);
        let jumps = flow.jumps.into_iter().filter(outside).map(|to| (to, false));
        let far = flow.far.filter(outside).map(|to| (to, true));
        for (to, through_register) in flow.call.into_iter().chain(jumps).chain(far) {
            found.push(Site {
                address: *at,
                to,
                arguments: [before[0], before[1], before[2], before[3]],
                through_register,
            });
        }
    }
    found
}

/// Whether the function uses the floating-point (or vector) unit.
/// `saves_context` is set for code that stores s16 to s31, as an RTOS does.
pub fn floating_point(elf: &Elf, function: &Function) -> (bool, bool) {
    let mut found = (false, false);
    for one in sweep(elf, function).values().filter(|i| i.length == 4) {
        let coprocessor = one.second >> 8 & 15;
        found.0 |= match one.first >> 8 {
            0xec | 0xed | 0xee | 0xfc | 0xfd | 0xfe => (8..12).contains(&coprocessor),
            0xef | 0xff => true,
            _ => false,
        };
        // vstmdb rN!, {s16-s31}
        found.1 |= one.first & 0xfff0 == 0xed20 && one.second == 0x8a10;
    }
    found
}

/// Decodes from start to end, skipping constant pools.
fn sweep(elf: &Elf, function: &Function) -> BTreeMap<u32, Instruction> {
    let mut code = BTreeMap::new();
    let Some(bytes) = elf.code(function).filter(|_| function.thumb) else {
        return code;
    };
    let half = |at: usize| {
        let pair = bytes.get(at..at + 2)?;
        Some(u16::from_le_bytes([pair[0], pair[1]]))
    };
    let (mut at, mut conditional) = (0usize, 0);
    while let Some(first) = half(at) {
        let address = function.address.wrapping_add(at as u32);
        if elf.is_data(address) {
            at += 2;
            continue;
        }
        let second = half(at + 2);
        let (length, _) = decode(address, first, second);
        code.insert(
            address,
            Instruction {
                first,
                second: second.unwrap_or(0),
                length,
                conditional: conditional > 0,
            },
        );
        conditional = if first & 0xff00 == 0xbf00 && first & 15 != 0 {
            4 - (first & 15).trailing_zeros()
        } else {
            u32::saturating_sub(conditional, 1)
        };
        at += length as usize;
    }
    code
}

fn join(mut a: Registers, b: Registers) -> Registers {
    for (a, b) in a.iter_mut().zip(b) {
        if *a != b {
            *a = Unknown;
        }
    }
    a
}

fn step(elf: &Elf, at: u32, one: &Instruction, r: &mut Registers) -> Flow {
    let mut flow = Flow {
        falls: true,
        ..Flow::default()
    };
    // The program counter is never a useful value.
    r[15] = Unknown;
    if one.length == 2 {
        narrow(elf, at, one.first, r, &mut flow);
    } else {
        wide(elf, at, one.first, one.second, r, &mut flow);
    }
    if flow.call.is_some() {
        after_call(r);
    }
    flow
}

/// Registers that a called function may change.
fn after_call(r: &mut Registers) {
    for n in [0, 1, 2, 3, 12, 14] {
        r[n] = Unknown;
    }
}

fn forget(r: &mut Registers, list: u16) {
    for (n, register) in r.iter_mut().enumerate() {
        if list >> n & 1 == 1 {
            *register = Unknown;
        }
    }
}

fn narrow(elf: &Elf, at: u32, op: u16, r: &mut Registers, flow: &mut Flow) {
    let low = usize::from(op & 7);
    let high = usize::from(op >> 8 & 7);
    let source = usize::from(op >> 3 & 15);
    let value = u32::from(op & 0xff);
    let pc = at.wrapping_add(4);
    match op {
        // movs rd, rm
        0x0000..=0x003f => r[low] = r[source],
        0x0040..=0x1fff => r[low] = Unknown,
        0x2000..=0x27ff => r[high] = Const(value),
        // cmp rn, #n
        0x2800..=0x2fff => {}
        0x3000..=0x3fff => {
            r[high] = match r[high] {
                Const(old) if op < 0x3800 => Const(old.wrapping_add(value)),
                Const(old) => Const(old.wrapping_sub(value)),
                _ => Unknown,
            }
        }
        0x4000..=0x43ff => r[low] = Unknown,
        // add, cmp and mov with any register
        0x4400..=0x46ff => {
            let to = usize::from(op >> 4 & 8 | op & 7);
            if op & 0xff00 != 0x4500 {
                if to == 15 {
                    // add pc, rN has no stored address
                    let moved = op & 0xff00 == 0x4600;
                    (flow.falls, flow.stored, flow.lost) = (false, moved, !moved);
                } else {
                    r[to] = match op & 0xff00 {
                        0x4600 if source != 15 => r[source],
                        _ => Unknown,
                    };
                }
            }
        }
        // bx and blx
        0x4700..=0x47ff => {
            let call = op & 0x80 != 0;
            flow.falls = call;
            match r[source] {
                Const(to) => flow.call = Some((to & !1, true)),
                _ if call => after_call(r),
                _ => {}
            }
        }
        // ldr rt, [pc, #n]
        0x4800..=0x4fff => {
            let place = (pc & !3).wrapping_add(value * 4);
            r[high] = elf.word(place).map_or(Unknown, Const);
        }
        // str, strh, strb with a register offset
        0x5000..=0x55ff => {}
        0x5600..=0x5fff => r[low] = Unknown,
        0x6000..=0x8fff if op & 0x0800 == 0 => {}
        0x6000..=0x8fff => r[low] = Unknown,
        0x9000..=0x97ff => {}
        0x9800..=0xafff => r[high] = Unknown,
        0xb000..=0xb0ff => {}
        // cbz and cbnz
        _ if op & 0xf500 == 0xb100 => {
            let offset = u32::from(op >> 9 & 1) << 6 | u32::from(op >> 3 & 31) << 1;
            flow.jumps.push(pc.wrapping_add(offset));
        }
        // push
        0xb400..=0xb5ff => {}
        0xbc00..=0xbdff => {
            forget(r, op & 0xff);
            flow.falls = op & 0x100 == 0;
        }
        0xbf00..=0xbfff => {}
        0xb100..=0xbfff => r[low] = Unknown,
        // stm and ldm
        0xc000..=0xcfff => forget(r, 1 << high | if op < 0xc800 { 0 } else { op & 0xff }),
        0xde00..=0xdeff => flow.falls = false,
        // svc
        0xdf00..=0xdfff => after_call(r),
        0xd000..=0xddff => {
            let offset = i32::from(op as u8 as i8) * 2;
            flow.jumps.push(pc.wrapping_add_signed(offset));
        }
        _ => {
            flow.falls = false;
            if let (_, Some(Branch::Jump(to))) = decode(at, op, None) {
                flow.jumps.push(to);
            }
        }
    }
}

fn wide(elf: &Elf, at: u32, first: u16, second: u16, r: &mut Registers, flow: &mut Flow) {
    match decode(at, first, Some(second)).1 {
        Some(Branch::Call(to)) => {
            flow.call = Some((to, false));
            return;
        }
        Some(Branch::Jump(to)) => {
            flow.jumps.push(to);
            // Only the conditional form can also continue.
            flow.falls = second & 0x1000 == 0;
            return;
        }
        None => {}
    }
    let base = usize::from(first & 15);
    let (top, middle) = (usize::from(second >> 12), usize::from(second >> 8 & 15));
    let plain = second & 0x8000 == 0;
    let constant =
        u32::from(first & 15) << 12 | (wide_immediate(first | 0x0200, second) as u32 & 0xfff);
    if first & 0xfbf0 == 0xf240 && plain {
        r[middle] = Const(constant); // movw
    } else if first & 0xfbf0 == 0xf2c0 && plain {
        r[middle] = match r[middle] {
            Const(old) => Const(constant << 16 | old & 0xffff), // movt
            _ => Unknown,
        };
    } else if first & 0xfbef == 0xf04f && plain {
        r[middle] = Const(wide_immediate(first, second) as u32); // mov.w
    } else if first & 0xf800 == 0xf000 && !plain && second & 0x4000 != 0 {
        // Low-overhead loops and calls into ARM code.
        flow.lost = true;
    } else if first & 0xff10 == 0xf800 {
        // str, strh, strb; some forms also change the base register
        if first & 0x80 == 0 && second & 0x0900 == 0x0900 {
            r[base] = Unknown;
        }
    } else if first & 0xfe50 == 0xe840 && first & 0x0120 != 0 {
        // strd
        if first & 0x20 != 0 {
            r[base] = Unknown;
        }
    } else if first & 0xff70 == 0xf850 && top == 15 {
        match base {
            13 => flow.falls = false, // return
            15 => {
                flow.falls = false;
                match long_jump(elf, at, first, second) {
                    Some(to) => flow.far = Some(to),
                    None => flow.lost = true,
                }
            }
            _ if first & 0x80 == 0 && second & 0x0fc0 == 0 => {
                (flow.falls, flow.stored) = (false, true);
            }
            _ => flow.falls = false, // leaves through a pointer
        }
    } else if first & 0xff7f == 0xf85f {
        let place = long_jump_place(at, first, second);
        r[top] = place.and_then(|p| elf.word(p)).map_or(Unknown, Const);
    } else if first & 0xfff0 == 0xe8d0 && second & 0xffe0 == 0xf000 {
        // tbb and tbh
        flow.falls = false;
        match jump_table(elf, at, second & 0x10 != 0).filter(|_| base == 15) {
            Some(targets) => flow.jumps = targets,
            None => flow.lost = true,
        }
    } else if first & 0xfe40 == 0xe800 {
        // ldm, stm, and exception returns
        forget(r, second | 1 << base);
        flow.falls = first & 0x10 == 0 || second & 0x8000 == 0;
    } else if first & 0xf800 == 0xf000 && plain || first & 0xfe00 == 0xea00 {
        // Arithmetic writes one register.
        r[middle] = Unknown;
    } else if first & 0xfe10 == 0xf810 {
        // Loads; the same forms as for str change the base register.
        r[top] = Unknown;
        if first & 0x80 == 0 && second & 0x0900 == 0x0900 {
            r[base] = Unknown;
        }
    } else if first & 0xfe50 == 0xe850 && first & 0x0120 != 0 {
        // ldrd
        (r[top], r[middle]) = (Unknown, Unknown);
        if first & 0x20 != 0 {
            r[base] = Unknown;
        }
    } else {
        // Every other instruction names the registers it writes in one of
        // these four places.
        for n in [base, top, middle, usize::from(second & 15)] {
            r[n] = Unknown;
        }
    }
}

/// Address used by `ldr.w rt, [pc, #n]`.
fn long_jump_place(at: u32, first: u16, second: u16) -> Option<u32> {
    let base = at.checked_add(4)? & !3;
    let offset = u32::from(second & 0xfff);
    if first & 0x80 != 0 {
        base.checked_add(offset)
    } else {
        base.checked_sub(offset)
    }
}

/// Destinations of a table placed right after `tbb` or `tbh`. The table's
/// length is not recorded, so constants behind it are read too; those only
/// make the result less precise.
fn jump_table(elf: &Elf, at: u32, halves: bool) -> Option<Vec<u32>> {
    let base = at.checked_add(4)?;
    if !elf.is_data(base) {
        return None;
    }
    let mut targets = Vec::new();
    // The largest table that can be reached.
    for index in 0..0x1_0000u32 {
        let place = base.checked_add(if halves { index * 2 } else { index })?;
        if !elf.is_data(place) {
            return Some(targets);
        }
        let Some(word) = elf.word(place & !3) else {
            return Some(targets);
        };
        let entry = word >> (8 * (place & 3)) & if halves { 0xffff } else { 0xff };
        targets.push(base.wrapping_add(entry * 2));
    }
    None
}
