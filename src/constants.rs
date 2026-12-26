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

pub mod growth;
pub mod position;
pub mod run;
pub mod variadic;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Known {
    Const(u32),
    /// The function's own argument, 0 to 3, unchanged.
    Argument(u8),
    /// Some address among the processor's own registers.
    System,
    /// A constant address plus an unknown amount, as in `table[i]`.
    Near(u32),
    /// Read from memory that can change, or from an unknown place (`whole`)
    /// in the variable at this address.
    Memory {
        at: u32,
        whole: bool,
    },
    /// An address on the function's own stack, from where it started.
    Frame(u32),
    /// Somewhere on the stack, in a function whose stack is not followed.
    Stack,
    /// `argument->first`, or `argument->first->then`, by offset.
    Field {
        argument: u8,
        first: u16,
        then: Option<u16>,
    },
    Unknown,
}
use Known::{Argument, Const, Field, Frame, Memory, Near, Stack, System, Unknown};

/// Smaller constants are offsets, not addresses of variables.
const FIRST_VARIABLE: u32 = 0x1000;
/// Larger ones are small negative numbers.
const LAST_VARIABLE: u32 = 0xffff_0000;

/// The registers that control interrupts, among others.
const SYSTEM: std::ops::Range<u32> = 0xe000_e000..0xe000_f000;

impl Known {
    fn is_system(self) -> bool {
        self == System || matches!(self, Const(address) if SYSTEM.contains(&address))
    }

    /// The sum of two values. An index into the processor's registers stays there.
    pub fn plus(self, other: Known) -> Known {
        match (self, other) {
            (Const(a), Const(b)) => Const(a.wrapping_add(b)),
            _ if self.is_system() || other.is_system() => System,
            (Frame(a), Const(b)) | (Const(b), Frame(a)) => Frame(a.wrapping_add(b)),
            // Somewhere on the stack; `State::watch` notices it.
            (Frame(a), _) | (_, Frame(a)) => Frame(a),
            (Stack, _) | (_, Stack) => Stack,
            (Near(_), Near(_)) => Unknown,
            (Near(a), Const(b)) | (Const(b), Near(a)) => Near(a.wrapping_add(b)),
            (Near(a), _) | (_, Near(a)) => Near(a),
            (Const(a), _) | (_, Const(a)) if (FIRST_VARIABLE..LAST_VARIABLE).contains(&a) => {
                Near(a)
            }
            _ => Unknown,
        }
    }

    /// The word that is stored `offset` bytes after this address.
    pub fn load(self, elf: &Elf, offset: u32) -> Known {
        match (self, u16::try_from(offset)) {
            (Argument(argument), Ok(first)) => Field {
                argument,
                first,
                then: None,
            },
            (
                Field {
                    argument,
                    first,
                    then: None,
                },
                Ok(then),
            ) => Field {
                argument,
                first,
                then: Some(then),
            },
            (Const(base), _) => {
                let at = base.wrapping_add(offset);
                elf.constant(at).map_or(Memory { at, whole: false }, Const)
            }
            (Near(base), _) => Memory {
                at: base.wrapping_add(offset),
                whole: true,
            },
            _ => Unknown,
        }
    }

    /// The same value as the caller sees it, which passed `arguments`.
    pub fn in_caller(self, elf: &Elf, arguments: &[Known; 4]) -> Known {
        match self {
            Argument(n) => arguments[usize::from(n & 3)],
            Field {
                argument,
                first,
                then,
            } => {
                let value = arguments[usize::from(argument & 3)].load(elf, u32::from(first));
                then.map_or(value, |then| value.load(elf, u32::from(then)))
            }
            other => other,
        }
    }
}

/// A store to one of the processor's own registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    /// `None` if only the area is known.
    pub to: Option<u32>,
    pub bytes: u32,
    pub value: Known,
}

/// A word stored at `base` plus `offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Store {
    pub base: Known,
    pub offset: u32,
    pub value: Known,
}

/// What a function does that matters for interrupts, and its calls.
#[derive(Debug, Default)]
pub struct Facts {
    pub sites: Vec<Site>,
    /// Where calls and jumps through a register go, by address.
    pub pointers: BTreeMap<u32, Known>,
    /// Stores of whole words to memory, except on the stack.
    pub stores: Vec<Store>,
    /// Constants built by `movt`, which are mostly addresses.
    pub built: BTreeSet<u32>,
    /// Everything large enough to be an address that was in a register.
    pub numbers: BTreeSet<u32>,
    /// Fixed addresses that words are read from.
    pub reads: BTreeSet<u32>,
    /// Fixed addresses of variables of any size, by the instruction that reads.
    pub loads: BTreeMap<u32, u32>,
    /// Fixed addresses that something of any size is written to.
    pub changes: BTreeSet<u32>,
    /// Arguments that are used as an address to read or write.
    pub followed: BTreeSet<u8>,
    pub writes: Vec<Write>,
    /// Values given to `basepri`, which holds back less urgent interrupts.
    pub masks: Vec<Known>,
    /// Reads the number of the running interrupt.
    pub asks_for_interrupt: bool,
}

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

/// Everything known at one instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    r: Registers,
    /// Words that the function saved on its own stack. Without optimisation,
    /// all values go through there.
    slots: BTreeMap<u32, Known>,
    /// The address of something on the stack is used in a way that could
    /// change a slot unnoticed, so slots mean nothing in this function.
    exposed: bool,
    /// The lowest variable whose address was given away. Only `run` uses it.
    escaped: Option<i32>,
    /// Numbers of one or two bytes on the stack, by address: size and value.
    /// Only `run` uses them.
    small: BTreeMap<u32, (u32, u32)>,
}

/// Registers that may point to the function's stack: r7 and sp.
const FRAME_REGISTERS: [usize; 2] = [7, 13];

impl State {
    fn load(&self, elf: &Elf, base: Known, offset: u32) -> Known {
        match base {
            Frame(at) => {
                let slot = self.slots.get(&at.wrapping_add(offset));
                slot.copied().unwrap_or(Unknown)
            }
            _ => base.load(elf, offset),
        }
    }

    fn store(&mut self, base: Known, offset: u32, value: Known, bytes: u32) {
        self.exposed |= matches!(value, Frame(_));
        let Frame(at) = base else { return };
        let at = at.wrapping_add(offset);
        // Anything that overlaps is gone.
        for near in 0..4 {
            self.slots.remove(&at.wrapping_sub(near));
        }
        for near in 1..bytes {
            self.slots.remove(&at.wrapping_add(near));
        }
        if bytes == 4 && at % 4 == 0 {
            self.slots.insert(at, value);
        }
    }

    /// `push`, or `stmdb sp!`
    fn push(&mut self, list: u16) {
        self.r[13] = self.r[13].plus(Const((4 * list.count_ones()).wrapping_neg()));
        let listed = (0..16usize).filter(|n| list >> n & 1 == 1);
        for (place, n) in listed.enumerate() {
            // The caller's r7 is only kept for later.
            let value = if n == 13 { Unknown } else { self.r[n] };
            let exposed = self.exposed;
            self.store(self.r[13], 4 * place as u32, value, 4);
            self.exposed = exposed;
        }
    }

    /// Looks for stack addresses that got into other registers.
    fn watch(&mut self, one: &Instruction, before: &Registers) {
        self.exposed |= misuses(one, before);
        let frame = |(n, value): (usize, &Known)| {
            matches!(value, Frame(_)) && !FRAME_REGISTERS.contains(&n)
        };
        self.exposed |= self.r.iter().enumerate().any(frame);
    }
}

/// Whether the instruction uses a stack address in a way that is not followed.
fn misuses(one: &Instruction, before: &Registers) -> bool {
    let stack = |n: u16| matches!(before[usize::from(n & 15)], Frame(_));
    let (op, second) = (one.first, one.second);
    if one.length == 2 {
        match op {
            0x0040..=0x17ff => stack(op >> 3 & 7),
            0x1800..=0x1bff => stack(op >> 3 & 7) || stack(op >> 6 & 7),
            0x4000..=0x43ff => stack(op & 7) || stack(op >> 3 & 7),
            // A store with an unknown index
            0x5000..=0x55ff => stack(op >> 3 & 7) || stack(op >> 6 & 7),
            0xc000..=0xcfff => stack(op >> 8 & 7),
            _ => false,
        }
    } else {
        let add = second & 0x8000 == 0 && matches!(op & 0xfbe0, 0xf100 | 0xf1a0);
        match op >> 8 {
            0xf0..=0xf7 if second & 0x8000 == 0 => stack(op) && !add,
            0xea | 0xeb | 0xfa | 0xfb => stack(op) || stack(second),
            // Several words, and anything exclusive
            0xe8 | 0xe9 => {
                let known = matches!(op, 0xe92d | 0xe8bd) || op & 0xff60 == 0xe940;
                stack(op) && !known
            }
            0xf8 => {
                let simple = op & 0x80 != 0 || second & 0x0800 != 0;
                stack(op) && !simple && op & 0xff10 != 0xf810
            }
            // Floating-point stores go to words that hold no pointers,
            // but may replace one.
            0xed if op & 0x20 == 0 => false,
            0xec | 0xed => stack(op) && op & 0x10 == 0 && op & 0xffbf != 0xed2d,
            _ => false,
        }
    }
}

/// Address of an instruction, and a register that holds several places in one
/// variable there.
type Walking = BTreeSet<(u32, usize)>;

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

/// `slots`: whether to follow values on the stack.
fn start(slots: bool) -> State {
    let mut registers = [Unknown; 16];
    for (n, register) in registers.iter_mut().take(4).enumerate() {
        *register = Argument(n as u8);
    }
    registers[13] = if slots { Frame(0) } else { Stack };
    State {
        r: registers,
        slots: BTreeMap::new(),
        exposed: false,
        escaped: None,
        small: BTreeMap::new(),
    }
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
    facts(elf, function, stored, is_switch).sites
}

/// The same, together with what the function does to the processor's registers.
pub fn facts(
    elf: &Elf,
    function: &Function,
    stored: &BTreeSet<u32>,
    is_switch: &dyn Fn(u32) -> bool,
) -> Facts {
    let end = function.address.saturating_add(function.size);
    let code = sweep(elf, function);
    // A loop that walks through a table is first seen at the first entry, so
    // values read from there would look constant. Such registers are noted, and
    // the function is read again.
    let mut walking = Walking::new();
    let mut states = BTreeMap::new();
    let mut lost = false;
    let mut slots = true;
    let mut rounds = 0;
    while rounds < 12 && !lost {
        rounds += 1;
        let mut exposed = false;
        let known = walking.len();
        states = BTreeMap::from([(function.address, start(slots))]);
        let mut queue = vec![function.address];
        while let Some(at) = queue.pop() {
            let (Some(one), Some(before)) = (code.get(&at), states.get(&at).cloned()) else {
                continue;
            };
            let mut after = before.clone();
            let mut flow = step(elf, at, one, &mut after);
            exposed |= after.exposed;
            if exposed {
                break;
            }
            if flow.stored {
                flow.jumps.extend(stored.range(function.address..end));
            }
            flow.jumps.extend(flow.far);
            lost |= flow.lost || flow.call.is_some_and(|(to, _)| is_switch(to));
            if lost {
                break;
            }
            if one.conditional {
                after = join(elf, before, &after);
            }
            let next = (flow.falls || one.conditional).then_some(at.wrapping_add(one.length));
            for to in flow.jumps.into_iter().chain(next) {
                if !code.contains_key(&to) {
                    continue;
                }
                let mut after = after.clone();
                for (_, n) in walking.range((to, 0)..=(to, 15)) {
                    if let Some((start, _)) = place(elf, after.r[*n]) {
                        after.r[*n] = Near(start);
                    }
                }
                let merged = match states.get(&to) {
                    None => after,
                    Some(old) => {
                        let merged = join(elf, old.clone(), &after);
                        for n in 0..16 {
                            if matches!((old.r[n], merged.r[n]), (Const(_), Near(_))) {
                                walking.insert((to, n));
                            }
                        }
                        merged
                    }
                };
                if states.get(&to) != Some(&merged) {
                    states.insert(to, merged);
                    queue.push(to);
                }
            }
        }
        if exposed {
            // Without slots this cannot happen again.
            slots = false;
            rounds = 1;
            walking.clear();
        } else if walking.len() == known {
            break;
        }
    }
    let mut found = Facts::default();
    for (at, one) in &code {
        // Code that no path reached may still run, so nothing is known there.
        let state = states.get(at).filter(|_| !lost);
        let state = state.cloned().unwrap_or(State {
            r: [Unknown; 16],
            slots: BTreeMap::new(),
            exposed: false,
            escaped: None,
            small: BTreeMap::new(),
        });
        let before = state.r;
        found.writes.extend(write(one, &before));
        let stored = stores(one, &before);
        let small = |(base, offset): (Known, u32)| (base, offset, true);
        let whole = stored.iter().map(|s| (s.base, s.offset, true));
        let read = access(one, &before).map(|(base, offset)| (base, offset, false));
        for (base, offset, is_store) in whole
            .chain(small_store(one, &before).map(small))
            .chain(read)
        {
            if let Argument(n) = base {
                found.followed.insert(n);
            }
            if let Const(base) = base {
                let address = base.wrapping_add(offset);
                if is_store {
                    found.changes.insert(address);
                } else {
                    found.loads.insert(*at, address);
                }
            }
        }
        found.stores.extend(stored);
        // ldr rT, [rN, #offset]
        let (base, offset) = match (one.length, one.first) {
            (2, 0x6800..=0x6fff) => (one.first >> 3 & 7, one.first >> 4 & 0x7c),
            (4, 0xf8d0..=0xf8df) => (one.first & 15, one.second & 0xfff),
            _ => (15, 0),
        };
        if let (0..=14, Const(base)) = (base, before[usize::from(base)]) {
            found.reads.insert(base.wrapping_add(u32::from(offset)));
        }
        if let Some(value) = pointer(elf, one, &before) {
            found.pointers.insert(*at, value);
        }
        if one.length == 4 && one.first & 0xfff0 == 0xf380 && matches!(one.second, 0x8811 | 0x8812)
        {
            found.masks.push(before[usize::from(one.first & 15)]);
        }
        // mrs rN, ipsr
        found.asks_for_interrupt |= one.first == 0xf3ef && one.second & 0xf0ff == 0x8005;
        let mut after = state;
        let flow = step(elf, *at, one, &mut after);
        for (old, new) in before.iter().zip(&after.r) {
            match new {
                Const(value) | Near(value) if old != new && *value >= FIRST_VARIABLE => {
                    found.numbers.insert(*value);
                }
                _ => {}
            }
        }
        if one.length == 4 && one.first & 0xfbf0 == 0xf2c0 && one.second & 0x8000 == 0 {
            if let Const(value) = after.r[usize::from(one.second >> 8 & 15)] {
                found.built.insert(value);
            }
        }
        let outside = |to: &u32| !(function.address..end).contains(to);
        let jumps = flow.jumps.into_iter().filter(outside).map(|to| (to, false));
        let far = flow.far.filter(outside).map(|to| (to, true));
        for (to, through_register) in flow.call.into_iter().chain(jumps).chain(far) {
            found.sites.push(Site {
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

/// Whether the function has no instruction that could leave it, except calls.
/// `stops` says whether a function that it calls at its end returns.
pub fn never_returns(elf: &Elf, function: &Function, stops: &dyn Fn(u32) -> bool) -> bool {
    let code = sweep(elf, function);
    let inside = function.address..function.address.saturating_add(function.size);
    let leaves = |(at, one): (&u32, &Instruction)| {
        if let (_, Some(Branch::Jump(to))) = decode(*at, one.first, Some(one.second)) {
            return !inside.contains(&to);
        }
        match one.length {
            // bx, a move to pc, pop {.., pc}
            2 => {
                one.first & 0xff80 == 0x4700
                    || matches!(one.first & 0xff87, 0x4487 | 0x4687)
                    || one.first & 0xff00 == 0xbd00
            }
            // ldm with pc, ldr pc, and table branches, which stay inside
            _ => {
                one.first & 0xfe50 == 0xe810 && one.second & 0x8000 != 0
                    || one.first & 0xff70 == 0xf850 && one.second >> 12 == 15
            }
        }
    };
    // Padding at the end does not run.
    let padding = |one: &Instruction| matches!(one.first, 0xbf00 | 0x46c0 | 0);
    let mut ends = code.iter().rev().skip_while(|(_, one)| padding(one));
    let falls_out = ends.next().map_or(true, |(at, one)| {
        match decode(*at, one.first, Some(one.second)).1 {
            Some(Branch::Jump(_)) => false,
            Some(Branch::Call(to)) => !stops(to),
            None => true,
        }
    });
    !falls_out && !code.iter().any(leaves)
}

/// Where the jump table at `from` leads, which a helper of GCC for processors
/// without `tbb` reads. It ends where the first of its targets begins.
fn cases(elf: &Elf, kind: &str, from: u32, end: u32) -> Option<Vec<u32>> {
    let (start, size) = match kind {
        "si" => (from.checked_add(3)? & !3, 4),
        "uhi" | "shi" => (from, 2),
        "uqi" | "sqi" => (from, 1),
        _ => return None,
    };
    let mut targets = Vec::new();
    let mut first = end;
    let mut at = start;
    while at < first {
        let word = elf.word(at & !3)? >> (8 * (at & 3));
        let distance = match kind {
            "si" => word,
            "uhi" => (word & 0xffff) * 2,
            "shi" => (i32::from(word as u16 as i16) * 2) as u32,
            "uqi" => (word & 0xff) * 2,
            _ => (i32::from(word as u8 as i8) * 2) as u32,
        };
        let to = start.wrapping_add(distance) & !1;
        if to >= start {
            first = first.min(to);
        }
        targets.push(to);
        at += size;
    }
    // Without a target behind it, the end of the table is not known.
    (first < end).then_some(targets)
}

/// Where the function can return to its caller. `comes_back` tells whether the
/// call at an address does, to a function or through a pointer. `doubt` is
/// what to assume if the way through the function is lost. `table` has the kind
/// of jump table that a called compiler helper reads.
pub fn exit(
    elf: &Elf,
    function: &Function,
    stored: &BTreeSet<u32>,
    comes_back: &dyn Fn(u32, Option<u32>) -> bool,
    table: &dyn Fn(u32) -> Option<String>,
    doubt: bool,
) -> Option<u32> {
    let end = function.address.saturating_add(function.size);
    let code = sweep(elf, function);
    let mut seen = BTreeSet::from([function.address]);
    let mut queue = vec![function.address];
    while let Some(at) = queue.pop() {
        // After a call that does not come back, there can be data.
        let Some(one) = code.get(&at) else { continue };
        let mut state = start(false);
        let flow = step(elf, at, one, &mut state);
        if let Some(kind) = flow.call.and_then(|(to, _)| table(to)) {
            match cases(elf, &kind, at.wrapping_add(one.length), end) {
                Some(targets) => queue.extend(targets.into_iter().filter(|to| seen.insert(*to))),
                None if doubt => return Some(at),
                None => {}
            }
            continue;
        }
        let (first, second) = (one.first, one.second);
        let returns = match one.length {
            // bx lr; mov pc, lr; pop {.., pc}
            2 => first & 0xfff8 == 0x4770 || first == 0x46f7 || first & 0xff00 == 0xbd00,
            // ldm sp!, {.., pc}; ldr pc, [sp], #n
            _ => first == 0xe8bd && second & 0x8000 != 0 || first == 0xf85d && second >> 12 == 15,
        };
        let outside = |to: &u32| !(function.address..end).contains(to);
        let leaves = flow.jumps.iter().chain(&flow.far).find(|to| outside(to));
        let pointer = one.length == 2 && matches!(first, 0x4700..=0x47ff)
            || one.length == 4 && first & 0xff70 == 0xf850 && second >> 12 == 15 && !flow.stored;
        let gone = match (flow.call, leaves) {
            _ if returns => true,
            (_, Some(to)) => comes_back(at, Some(*to)),
            (None, None) if pointer && !flow.falls => comes_back(at, None),
            _ => false,
        };
        if gone || flow.lost && doubt {
            return Some(at);
        }
        let falls = match flow.call {
            Some((to, _)) => comes_back(at, Some(to)),
            None if pointer && flow.falls => comes_back(at, None),
            None => flow.falls,
        };
        let mut next = flow.jumps;
        if flow.stored {
            next.extend(stored.range(function.address..end));
        }
        next.extend((falls || one.conditional).then_some(at.wrapping_add(one.length)));
        queue.extend(next.into_iter().filter(|to| seen.insert(*to)));
    }
    None
}

/// Whether the function has an `svc` instruction.
pub fn calls_supervisor(elf: &Elf, function: &Function) -> bool {
    let code = sweep(elf, function);
    let mut all = code.values();
    all.any(|one| one.length == 2 && one.first & 0xff00 == 0xdf00)
}

/// Whether the function has this instruction of 16 bits.
pub fn has(elf: &Elf, function: &Function, instruction: u16) -> bool {
    let code = sweep(elf, function);
    let mut all = code.values();
    all.any(|one| one.length == 2 && one.first == instruction)
}

/// The first place where the function calls or jumps to `to`.
pub fn call_to(elf: &Elf, function: &Function, to: u32) -> Option<u32> {
    let code = sweep(elf, function);
    let mut all = code.iter();
    let found = all.find(|(at, one)| crate::places::is_call(**at, one.first, one.second, to));
    found.map(|(at, _)| *at)
}

/// By how many bits the function shifts values to the left.
pub fn left_shifts(elf: &Elf, function: &Function) -> BTreeSet<u32> {
    let code = sweep(elf, function);
    let shifts = code.values().filter_map(|one| match one.first {
        0x0040..=0x07ff if one.length == 2 => Some(u32::from(one.first >> 6 & 31)),
        // mov.w with a shift
        0xea4f | 0xea5f if one.second & 0x30 == 0 => {
            Some(u32::from(one.second >> 12 & 7) << 2 | u32::from(one.second >> 6 & 3))
        }
        _ => None,
    });
    shifts.collect()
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

/// The variable that an address points into.
fn place(elf: &Elf, known: Known) -> Option<(u32, u32)> {
    match known {
        Const(at) | Near(at) if at >= FIRST_VARIABLE => elf.variable_at(at),
        _ => None,
    }
}

fn join(elf: &Elf, mut a: State, b: &State) -> State {
    a.exposed |= b.exposed;
    a.small.retain(|at, value| b.small.get(at) == Some(value));
    a.escaped = a.escaped.into_iter().chain(b.escaped).min();
    a.slots.retain(|at, value| b.slots.get(at) == Some(value));
    a.r = join_registers(elf, a.r, b.r);
    a
}

fn join_registers(elf: &Elf, mut a: Registers, b: Registers) -> Registers {
    for (a, b) in a.iter_mut().zip(b) {
        if *a != b {
            let system = a.is_system() || b.is_system();
            // Two places in one variable, as when a loop walks through a table
            if let (Memory { at, whole: true }, Memory { at: b, whole: true }) = (*a, b) {
                let variable = elf.variable_at(at);
                *a = match variable.filter(|_| variable == elf.variable_at(b)) {
                    Some((at, _)) => Memory { at, whole: true },
                    None => Unknown,
                };
                continue;
            }
            *a = match (place(elf, *a), place(elf, b)) {
                _ if system => System,
                (Some(one), Some(other)) if one == other => Near(one.0),
                _ => Unknown,
            };
        }
    }
    a
}

fn step(elf: &Elf, at: u32, one: &Instruction, state: &mut State) -> Flow {
    let mut flow = Flow {
        falls: true,
        ..Flow::default()
    };
    // The program counter is never a useful value.
    state.r[15] = Unknown;
    let before = state.r;
    if one.length == 2 {
        narrow(elf, at, one.first, state, &mut flow);
    } else {
        wide(elf, at, one.first, one.second, state, &mut flow);
    }
    if flow.call.is_some() {
        after_call(&mut state.r);
    }
    state.watch(one, &before);
    // An index can lead anywhere in a variable, but not out of it.
    for (value, old) in state.r.iter_mut().zip(before) {
        if let (Near(_), Some((start, _))) = (*value, place(elf, *value)) {
            if *value != old {
                *value = Near(start);
            }
        }
    }
    flow
}

/// The store that an instruction makes, if it can go to the processor's registers.
fn write(one: &Instruction, r: &Registers) -> Option<Write> {
    let (op, second) = (one.first, one.second);
    let reg = |shift: u16| r[usize::from(op >> shift & 7)];
    let near = |n: u16| Const(u32::from(n));
    let (to, value, bytes) = if one.length == 2 {
        let offset = op >> 6 & 31;
        match op {
            0x5000..=0x51ff => (reg(3).plus(reg(6)), reg(0), 4),
            0x5200..=0x53ff => (reg(3).plus(reg(6)), reg(0), 2),
            0x5400..=0x55ff => (reg(3).plus(reg(6)), reg(0), 1),
            0x6000..=0x67ff => (reg(3).plus(near(offset * 4)), reg(0), 4),
            0x7000..=0x77ff => (reg(3).plus(near(offset)), reg(0), 1),
            0x8000..=0x87ff => (reg(3).plus(near(offset * 2)), reg(0), 2),
            _ => return None,
        }
    } else {
        // str.w, strh.w and strb.w
        if op & 0xff10 != 0xf800 || op & 0x60 == 0x60 {
            return None;
        }
        let base = r[usize::from(op & 15)];
        let byte = second & 0xff;
        let to = if op & 0x80 != 0 {
            base.plus(near(second & 0xfff))
        } else if second & 0x0fc0 == 0 {
            match r[usize::from(second & 15)] {
                Const(index) => base.plus(Const(index << (second >> 4 & 3))),
                index => base.plus(index),
            }
        } else if second & 0x0400 == 0 {
            base // the address changes afterwards
        } else if second & 0x0200 != 0 {
            base.plus(near(byte))
        } else {
            base.plus(Const(u32::from(byte).wrapping_neg()))
        };
        (to, r[usize::from(second >> 12)], 1 << (op >> 5 & 3))
    };
    to.is_system().then_some(Write {
        to: match to {
            Const(address) => Some(address),
            _ => None,
        },
        bytes,
        value,
    })
}

/// Where an instruction goes that calls or jumps through a register.
fn pointer(elf: &Elf, one: &Instruction, r: &Registers) -> Option<Known> {
    let base = usize::from(one.first & 15);
    match one.length {
        2 if one.first & 0xff00 == 0x4700 => Some(r[usize::from(one.first >> 3 & 15)]),
        4 if one.first & 0xff70 == 0xf850 && one.second >> 12 == 15 && base < 13 => {
            Some(word_load(elf, one.first, one.second, r).0)
        }
        _ => None,
    }
}

/// Value and new base address of `ldr.w` with a base register.
fn word_load(elf: &Elf, first: u16, second: u16, r: &Registers) -> (Known, Known) {
    let base = r[usize::from(first & 15)];
    let byte = u32::from(second & 0xff);
    if first & 0x80 != 0 {
        return (base.load(elf, u32::from(second & 0xfff)), base);
    }
    if second & 0x0800 == 0 {
        let index = match r[usize::from(second & 15)] {
            Const(index) => Const(index << (second >> 4 & 3)),
            _ => Unknown,
        };
        return (base.plus(index).load(elf, 0), base);
    }
    let change = if second & 0x0200 != 0 {
        byte
    } else {
        byte.wrapping_neg()
    };
    let moved = base.plus(Const(change));
    let value = match second & 0x0400 != 0 {
        true if second & 0x0200 != 0 => base.load(elf, byte),
        true => moved.load(elf, 0),
        false => base.load(elf, 0),
    };
    (value, if second & 0x0100 != 0 { moved } else { base })
}

/// The words that an instruction stores through a register other than `sp`.
fn stores(one: &Instruction, r: &Registers) -> Vec<Store> {
    let (op, second) = (one.first, one.second);
    let low = |shift: u16| r[usize::from(op >> shift & 7)];
    let base = r[usize::from(op & 15)];
    let several = |base: Known, list: u16| {
        let listed = (0..16usize).filter(|n| list >> n & 1 == 1);
        let store = |(place, n): (usize, usize)| Store {
            base,
            offset: 4 * place as u32,
            value: r[n],
        };
        listed.enumerate().map(store).collect()
    };
    let (base, offset, value) = match one.length {
        2 => match op {
            0x5000..=0x51ff => (low(3).plus(low(6)), 0, low(0)),
            0x6000..=0x67ff => (low(3), u32::from(op >> 6 & 31) * 4, low(0)),
            0xc000..=0xc7ff => return several(low(8), op & 0xff),
            _ => return Vec::new(),
        },
        _ if op & 15 == 13 => return Vec::new(),
        _ => match op & 0xfff0 {
            0xf8c0 => (
                base,
                u32::from(second & 0xfff),
                r[usize::from(second >> 12)],
            ),
            0xf840 if second & 0x0fc0 == 0 => {
                let index = r[usize::from(second & 15)];
                let value = r[usize::from(second >> 12)];
                (
                    base.plus(if second & 0x30 == 0 { index } else { Unknown }),
                    0,
                    value,
                )
            }
            0xf840 if second & 0x0e00 == 0x0e00 => {
                (base, u32::from(second & 0xff), r[usize::from(second >> 12)])
            }
            0xf840 if second & 0x0c00 == 0x0800 => (base, 0, r[usize::from(second >> 12)]),
            // strd
            0xe9c0 | 0xe9e0 => {
                let offset = u32::from(second & 0xff) * 4;
                let store = |offset, n: u16| Store {
                    base,
                    offset,
                    value: r[usize::from(n & 15)],
                };
                return vec![store(offset, second >> 12), store(offset + 4, second >> 8)];
            }
            0xe880 | 0xe8a0 => return several(base, second),
            _ => return Vec::new(),
        },
    };
    vec![Store {
        base,
        offset,
        value,
    }]
}

/// Base and offset of a number that an instruction loads.
fn access(one: &Instruction, r: &Registers) -> Option<(Known, u32)> {
    let op = one.first;
    let low = |shift: u16| r[usize::from(op >> shift & 7)];
    let offset = u32::from(op >> 6 & 31);
    match (one.length, op) {
        (2, 0x5600..=0x5fff) => Some((low(3).plus(low(6)), 0)),
        (2, 0x6800..=0x6fff) => Some((low(3), offset * 4)),
        (2, 0x7800..=0x7fff) => Some((low(3), offset)),
        (2, 0x8800..=0x8fff) => Some((low(3), offset * 2)),
        (4, _)
            if matches!(op & 0xfff0, 0xf8d0 | 0xf890 | 0xf8b0 | 0xf990 | 0xf9b0)
                && op & 15 < 13 =>
        {
            Some((r[usize::from(op & 15)], u32::from(one.second & 0xfff)))
        }
        _ => None,
    }
}

/// Base and offset of one or two bytes that an instruction stores.
fn small_store(one: &Instruction, r: &Registers) -> Option<(Known, u32)> {
    let op = one.first;
    let low = |shift: u16| r[usize::from(op >> shift & 7)];
    let offset = u32::from(op >> 6 & 31);
    match (one.length, op) {
        (2, 0x5200..=0x55ff) => Some((low(3).plus(low(6)), 0)),
        (2, 0x7000..=0x77ff) => Some((low(3), offset)),
        (2, 0x8000..=0x87ff) => Some((low(3), offset * 2)),
        (4, _) if matches!(op & 0xfff0, 0xf880 | 0xf8a0) && op & 15 < 13 => {
            Some((r[usize::from(op & 15)], u32::from(one.second & 0xfff)))
        }
        _ => None,
    }
}

/// Registers that a called function may change.
fn after_call(r: &mut Registers) {
    for n in [0, 1, 2, 3, 12, 14] {
        r[n] = Unknown;
    }
}

/// `ldmia`: fills the listed registers from one address on.
fn load_several(elf: &Elf, state: &mut State, base: usize, list: u16, moves: bool) {
    let from = state.r[base];
    if moves {
        state.r[base] = from.plus(Const(4 * list.count_ones()));
    }
    let listed = (0..16usize).filter(|n| list >> n & 1 == 1);
    for (place, n) in listed.enumerate() {
        state.r[n] = state.load(elf, from, 4 * place as u32);
    }
}

/// `pop`, or `ldmia sp!`
fn pop(elf: &Elf, state: &mut State, list: u16) {
    let from = state.r[13];
    state.r[13] = from.plus(Const(4 * list.count_ones()));
    let listed = (0..15usize).filter(|n| list >> n & 1 == 1);
    for (place, n) in listed.enumerate() {
        state.r[n] = state.load(elf, from, 4 * place as u32);
    }
}

fn forget(r: &mut Registers, list: u16) {
    for (n, register) in r.iter_mut().enumerate() {
        if list >> n & 1 == 1 {
            *register = Unknown;
        }
    }
}

fn narrow(elf: &Elf, at: u32, op: u16, state: &mut State, flow: &mut Flow) {
    let r = &mut state.r;
    let low = usize::from(op & 7);
    let high = usize::from(op >> 8 & 7);
    let source = usize::from(op >> 3 & 15);
    let value = u32::from(op & 0xff);
    let pc = at.wrapping_add(4);
    match op {
        // movs rd, rm
        0x0000..=0x003f => r[low] = r[source],
        // lsls, as in `movs r3, #202; lsls r3, r3, #2` for a number above 255
        0x0040..=0x07ff => {
            r[low] = match r[source] {
                Const(value) => Const(value << (op >> 6 & 31)),
                _ => Unknown,
            }
        }
        0x0800..=0x17ff => r[low] = Unknown,
        // adds and subs with a register or a small number
        0x1800..=0x1fff => {
            let small = u32::from(op >> 6 & 7);
            let from = r[usize::from(op >> 3 & 7)];
            r[low] = match op {
                0x1800..=0x19ff => from.plus(r[small as usize]),
                0x1a00..=0x1bff => Unknown,
                0x1c00..=0x1dff => from.plus(Const(small)),
                _ => from.plus(Const(small.wrapping_neg())),
            }
        }
        0x2000..=0x27ff => r[high] = Const(value),
        // cmp rn, #n
        0x2800..=0x2fff => {}
        0x3000..=0x3fff => {
            let change = if op < 0x3800 {
                value
            } else {
                value.wrapping_neg()
            };
            r[high] = r[high].plus(Const(change));
        }
        // tst, cmp and cmn only compare
        0x4200..=0x423f | 0x4280..=0x42ff => {}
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
                        0x4400 => r[to].plus(r[source]),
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
        // str, strh, strb with a register offset; `watch` sees the stack
        0x5000..=0x55ff => {}
        0x5800..=0x59ff => {
            let from = r[usize::from(op >> 3 & 7)].plus(r[usize::from(op >> 6 & 7)]);
            r[low] = from.load(elf, 0);
        }
        0x5600..=0x5fff => r[low] = Unknown,
        0x6000..=0x8fff if op & 0x0800 == 0 => {
            let bytes = [4, 1, 2][usize::from(op >> 12) - 6];
            let base = r[usize::from(op >> 3 & 7)];
            let value = r[low];
            state.store(base, u32::from(op >> 6 & 31) * bytes, value, bytes);
        }
        0x6800..=0x6fff => {
            let offset = u32::from(op >> 6 & 31) * 4;
            state.r[low] = state.load(elf, state.r[usize::from(op >> 3 & 7)], offset);
        }
        0x6000..=0x8fff => r[low] = Unknown,
        0x9000..=0x97ff => {
            let (base, stored) = (r[13], r[high]);
            state.store(base, value * 4, stored, 4);
        }
        0x9800..=0x9fff => state.r[high] = state.load(elf, state.r[13], value * 4),
        0xa000..=0xa7ff => r[high] = Unknown,
        // add rd, sp, #n
        0xa800..=0xafff => r[high] = r[13].plus(Const(value * 4)),
        0xb000..=0xb0ff => {
            let change = u32::from(op & 0x7f) * 4;
            let less = op & 0x80 != 0;
            let change = if less { change.wrapping_neg() } else { change };
            r[13] = r[13].plus(Const(change));
        }
        // cbz and cbnz
        _ if op & 0xf500 == 0xb100 => {
            let offset = u32::from(op >> 9 & 1) << 6 | u32::from(op >> 3 & 31) << 1;
            flow.jumps.push(pc.wrapping_add(offset));
        }
        // push
        0xb400..=0xb5ff => state.push(op & 0xff | (op & 0x100) << 6),
        0xbc00..=0xbdff => {
            pop(elf, state, op & 0xff | (op & 0x100) << 7);
            flow.falls = op & 0x100 == 0;
        }
        0xbf00..=0xbfff => {}
        0xb100..=0xbfff => r[low] = Unknown,
        // stm and ldm
        0xc000..=0xc7ff => r[high] = r[high].plus(Const(4 * (op & 0xff).count_ones())),
        0xc800..=0xcfff => load_several(elf, state, high, op & 0xff, true),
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

fn wide(elf: &Elf, at: u32, first: u16, second: u16, state: &mut State, flow: &mut Flow) {
    let r = &mut state.r;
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
    } else if first & 0xfbef == 0xf06f && plain {
        r[middle] = Const(!(wide_immediate(first, second) as u32)); // mvn
    } else if plain && base != 15 && matches!(first & 0xfbe0, 0xf100 | 0xf1a0) {
        // add.w and sub.w; without a destination they only compare
        let value = wide_immediate(first, second) as u32;
        let less = first & 0x00a0 == 0x00a0;
        let change = if less { value.wrapping_neg() } else { value };
        if middle != 15 {
            r[middle] = r[base].plus(Const(change));
        }
    } else if plain && first & 0xffe0 == 0xeb00 {
        // add.w with a register, which may be shifted
        let index = r[usize::from(second & 15)];
        r[middle] = match r[base].plus(index) {
            Const(sum) if second & 0x70f0 == 0 => Const(sum),
            Const(sum) if SYSTEM.contains(&sum) => System,
            System => System,
            _ if r[base].is_system() => System,
            sum @ Near(_) => sum,
            // The shifted index is another number.
            Const(_) => r[base].plus(Unknown),
            _ => Unknown,
        };
    } else if first & 0xf800 == 0xf000 && !plain && second & 0x4000 != 0 {
        // Low-overhead loops and calls into ARM code.
        flow.lost = true;
    } else if first & 0xff10 == 0xf800 {
        // str, strh, strb; some forms also change the base register
        let (address, value) = (r[base], r[top]);
        let bytes = 1 << (first >> 5 & 3);
        let byte = u32::from(second & 0xff);
        if first & 0x80 != 0 {
            state.store(address, u32::from(second & 0xfff), value, bytes);
        } else if second & 0x0800 != 0 {
            let less = second & 0x0200 == 0;
            let change = if less { byte.wrapping_neg() } else { byte };
            let offset = if second & 0x0400 != 0 { change } else { 0 };
            state.store(address, offset, value, bytes);
            if second & 0x0100 != 0 {
                state.r[base] = address.plus(Const(change));
            }
        }
    } else if first & 0xfe50 == 0xe840 && first & 0x0120 != 0 {
        // strd
        let (address, one, two) = (r[base], r[top], r[middle]);
        let byte = u32::from(second & 0xff) * 4;
        let less = first & 0x80 == 0;
        let change = if less { byte.wrapping_neg() } else { byte };
        let offset = if first & 0x100 != 0 { change } else { 0 };
        state.store(address, offset, one, 4);
        state.store(address, offset.wrapping_add(4), two, 4);
        if first & 0x20 != 0 {
            state.r[base] = address.plus(Const(change));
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
        if first == 0xe92d {
            state.push(second);
        } else if first == 0xe8bd {
            pop(elf, state, second);
        } else if matches!(first & 0xffd0, 0xe890) && base != 13 {
            load_several(elf, state, base, second & 0x7fff, first & 0x20 != 0);
        } else {
            forget(r, second | 1 << base);
        }
        flow.falls = first & 0x10 == 0 || second & 0x8000 == 0;
    } else if first & 0xf800 == 0xf000 && plain || first & 0xfe00 == 0xea00 {
        // Arithmetic writes one register.
        r[middle] = Unknown;
    } else if first & 0xff70 == 0xf850 {
        let (mut value, moved) = word_load(elf, first, second, r);
        if let Frame(_) = r[base] {
            let byte = u32::from(second & 0xff);
            value = match (first & 0x80 != 0, second & 0x0f00) {
                (true, _) => state.load(elf, state.r[base], u32::from(second & 0xfff)),
                (_, 0x0c00) => state.load(elf, state.r[base], byte.wrapping_neg()),
                (_, 0x0b00) => state.load(elf, state.r[base], 0),
                _ => Unknown,
            };
        }
        let r = &mut state.r;
        r[base] = moved;
        r[top] = value;
    } else if first & 0xfe10 == 0xf810 {
        // Loads; the same forms as for str change the base register.
        r[top] = Unknown;
        if first & 0x80 == 0 && second & 0x0900 == 0x0900 {
            r[base] = Unknown;
        }
    } else if first & 0xfe50 == 0xe850 && first & 0x0120 != 0 {
        // ldrd
        let from = r[base];
        let offset = u32::from(second & 0xff) * 4;
        if first & 0x20 != 0 {
            r[base] = Unknown;
        }
        let pair = match first & 0x01a0 {
            0x0180 => (
                state.load(elf, from, offset),
                state.load(elf, from, offset + 4),
            ),
            _ => (Unknown, Unknown),
        };
        (state.r[top], state.r[middle]) = pair;
    } else if first & 0xff20 == 0xed00 {
        // vldr and vstr
        if first & 0x10 == 0 {
            let byte = u32::from(second & 0xff) * 4;
            let less = first & 0x80 == 0;
            let offset = if less { byte.wrapping_neg() } else { byte };
            let address = r[base];
            state.store(address, offset, Unknown, 8);
        }
    } else if first & 0xfff0 == 0xfb00 && second & 0xe0 == 0 {
        // mul, mla and mls
        let added = if top == 15 { Unknown } else { r[top] };
        r[middle] = added.plus(Unknown);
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
