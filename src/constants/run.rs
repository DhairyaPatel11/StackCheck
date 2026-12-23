//! Runs a function step by step, as far as that is possible without knowing
//! what the hardware or other tasks do.
//!
//! As long as a branch's condition is known, only the way that is taken is
//! followed, so everything on it certainly happens. Where the condition is not
//! known, all ways are followed up to the next instruction that every one of
//! them must pass. What happens in between is only possible, not certain.

use super::{join, join_registers, misuses, step, sweep, Instruction, State};
use super::{start, Const, Frame, Known, Stack, Unknown};
use crate::calls::wide_immediate;
use crate::elf::{Elf, Function};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;

/// Instructions in one function before a loop is no longer counted exactly,
/// and in total.
const LONGEST: u32 = 10_000;
const TOTAL: u32 = 500_000;
const DEEPEST: usize = 48;
/// For everything that is followed on its own, together.
const ALTOGETHER: u32 = 8 * TOTAL;
/// Notes in one loop, before it is taken for one without an end.
const BUSY: usize = 100;

/// What is decided outside when a function is called.
pub enum Call {
    /// Follow the function.
    Enter,
    /// It returns this value.
    Returns(Known),
    /// It never comes back.
    Stops,
    /// Follow it; then nothing else happens in this run.
    Last,
}

/// Whether a call happens when the run gets that far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sure {
    Yes,
    /// It depends on something that is not known.
    Maybe,
    /// Only a look ahead. The same call may come again, so nothing is noted.
    Ahead,
}

/// Decides about calls, and takes notes.
pub trait Watcher {
    fn call(&mut self, from: u32, to: u32, arguments: &[Known; 4], sure: Sure) -> Call;
    /// The function that was entered last is finished.
    fn left(&mut self);
    /// What was noted since `mark` is wrong; the function is run once more.
    fn mark(&self) -> usize;
    fn forget(&mut self, mark: usize);
}

/// How a function ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub returns: bool,
    /// Got to a call with `Call::Last`.
    pub finished: bool,
    pub value: Known,
}

const RETURNS: Outcome = Outcome {
    returns: true,
    finished: false,
    value: Unknown,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Flags {
    n: Option<bool>,
    z: Option<bool>,
    c: Option<bool>,
    v: Option<bool>,
}

impl Flags {
    fn holds(self, condition: u16) -> Option<bool> {
        let same = || Some(self.n? == self.v?);
        let value = match condition >> 1 {
            0 => self.z,
            1 => self.c,
            2 => self.n,
            3 => self.v,
            4 => match (self.c, self.z) {
                (Some(c), Some(z)) => Some(c && !z),
                (Some(false), _) | (_, Some(true)) => Some(false),
                _ => None,
            },
            5 => same(),
            6 => match (same(), self.z) {
                (Some(same), Some(z)) => Some(same && !z),
                (Some(false), _) | (_, Some(true)) => Some(false),
                _ => None,
            },
            _ => return Some(true),
        };
        value.map(|v| v == (condition & 1 == 0))
    }

    fn join(self, other: Flags) -> Flags {
        let same = |a: Option<bool>, b| a.filter(|_| a == b);
        Flags {
            n: same(self.n, other.n),
            z: same(self.z, other.z),
            c: same(self.c, other.c),
            v: same(self.v, other.v),
        }
    }

    /// Of a result, when carry and overflow are not worked out.
    fn of(value: u32) -> Flags {
        Flags {
            n: Some(value >> 31 == 1),
            z: Some(value == 0),
            c: None,
            v: None,
        }
    }

    fn sum(a: u32, b: u32, carry: bool) -> (u32, Flags) {
        let wide = u64::from(a) + u64::from(b) + u64::from(carry);
        let value = wide as u32;
        let overflow = (a ^ value) & (b ^ value) >> 31 << 31;
        let flags = Flags {
            c: Some(wide >> 32 != 0),
            v: Some(overflow >> 31 == 1),
            ..Flags::of(value)
        };
        (value, flags)
    }

    fn difference(a: u32, b: u32) -> (u32, Flags) {
        Flags::sum(a, !b, true)
    }
}

/// What an instruction calculates.
struct Result {
    to: Option<usize>,
    value: Option<u32>,
    /// `None`: they stay as they are.
    flags: Option<Flags>,
}

const NOTHING: Result = Result {
    to: None,
    value: None,
    flags: None,
};

fn known(value: Known) -> Option<u32> {
    match value {
        Const(value) => Some(value),
        _ => None,
    }
}

/// and, bic, orr, orn, eor, add, adc, sbc, sub, rsb: the numbers of the wide forms.
fn wide_operation(op: u16, a: Option<u32>, b: Option<u32>, old: Flags) -> Option<(u32, Flags)> {
    let logic = |value: u32| Some((value, Flags::of(value)));
    match op {
        0 if a == Some(0) || b == Some(0) => logic(0),
        0 => logic(a? & b?),
        1 => logic(a? & !b?),
        2 => logic(a? | b?),
        3 => logic(a? | !b?),
        4 => logic(a? ^ b?),
        8 => Some(Flags::sum(a?, b?, false)),
        10 => Some(Flags::sum(a?, b?, old.c?)),
        11 => Some(Flags::sum(a?, !b?, old.c?)),
        13 => Some(Flags::difference(a?, b?)),
        14 => Some(Flags::difference(b?, a?)),
        _ => None,
    }
}

fn shift(kind: u16, value: u32, by: u32) -> u32 {
    match (kind, by) {
        (_, 0) => value,
        (0, 1..=31) => value << by,
        (1, 1..=31) => value >> by,
        (2, _) => ((value as i32) >> by.min(31)) as u32,
        (3, _) => value.rotate_right(by % 32),
        _ => 0,
    }
}

fn narrow(op: u16, r: &[Known; 16], old: Flags) -> Result {
    let low = |place: u16| known(r[usize::from(op >> place & 7)]);
    let rd = usize::from(op & 7);
    let result = |to: usize, found: Option<(u32, Flags)>| Result {
        to: Some(to),
        value: found.map(|f| f.0),
        flags: Some(found.map_or(Flags::default(), |f| f.1)),
    };
    let compare = |found: Option<(u32, Flags)>| Result {
        flags: Some(found.map_or(Flags::default(), |f| f.1)),
        ..NOTHING
    };
    let logic = |value: Option<u32>| value.map(|v| (v, Flags::of(v)));
    let both = |a: Option<u32>, b: Option<u32>| a.zip(b);
    let number = u32::from(op & 0xff);
    let high = usize::from(op >> 8 & 7);
    match op {
        0x0000..=0x17ff => {
            let kind = op >> 11;
            // A shift by 0 means 32, except to the left.
            let by = match (kind, u32::from(op >> 6 & 31)) {
                (1 | 2, 0) => 32,
                (_, by) => by,
            };
            result(rd, logic(low(3).map(|v| shift(kind, v, by))))
        }
        0x1800..=0x1fff => {
            let b = match op & 0x400 {
                0 => low(6),
                _ => Some(u32::from(op >> 6 & 7)),
            };
            let pair = both(low(3), b);
            let less = op & 0x200 != 0;
            result(
                rd,
                pair.map(|(a, b)| match less {
                    true => Flags::difference(a, b),
                    false => Flags::sum(a, b, false),
                }),
            )
        }
        0x2000..=0x27ff => result(high, Some((number, Flags::of(number)))),
        0x2800..=0x2fff => compare(low(8).map(|a| Flags::difference(a, number))),
        0x3000..=0x37ff => result(high, low(8).map(|a| Flags::sum(a, number, false))),
        0x3800..=0x3fff => result(high, low(8).map(|a| Flags::difference(a, number))),
        0x4000..=0x43ff => {
            let (a, b) = (low(0), low(3));
            let shifted = |kind| logic(both(a, b).map(|(a, b)| shift(kind, a, b & 0xff)));
            match op >> 6 & 15 {
                0 => result(rd, wide_operation(0, a, b, old)),
                1 => result(rd, wide_operation(4, a, b, old)),
                2 => result(rd, shifted(0)),
                3 => result(rd, shifted(1)),
                4 => result(rd, shifted(2)),
                5 => result(rd, wide_operation(10, a, b, old)),
                6 => result(rd, wide_operation(11, a, b, old)),
                7 => result(rd, shifted(3)),
                8 => compare(wide_operation(0, a, b, old)),
                9 => result(rd, b.map(|b| Flags::difference(0, b))),
                10 => compare(both(a, b).map(|(a, b)| Flags::difference(a, b))),
                11 => compare(both(a, b).map(|(a, b)| Flags::sum(a, b, false))),
                12 => result(rd, wide_operation(2, a, b, old)),
                13 => result(rd, logic(both(a, b).map(|(a, b)| a.wrapping_mul(b)))),
                14 => result(rd, wide_operation(1, a, b, old)),
                15 => result(rd, logic(b.map(|b| !b))),
                _ => result(rd, None),
            }
        }
        0x4500..=0x45ff => {
            let a = known(r[usize::from(op >> 4 & 8 | op & 7)]);
            let b = known(r[usize::from(op >> 3 & 15)]);
            compare(both(a, b).map(|(a, b)| Flags::difference(a, b)))
        }
        0xb200..=0xb2ff => Result {
            to: Some(rd),
            value: low(3).map(|v| match op >> 6 & 3 {
                0 => v as u16 as i16 as u32,
                1 => v as u8 as i8 as u32,
                2 => v & 0xffff,
                _ => v & 0xff,
            }),
            flags: None,
        },
        _ => NOTHING,
    }
}

fn wide(first: u16, second: u16, r: &[Known; 16], old: Flags) -> Result {
    let reg = |n: u16| known(r[usize::from(n & 15)]);
    let (rn, rm) = (first & 15, second & 15);
    let rd = usize::from(second >> 8 & 15);
    let plain = |to: usize, value: Option<u32>| Result {
        to: Some(to),
        value,
        flags: None,
    };
    let modified = first & 0xfa00 == 0xf000 && second & 0x8000 == 0;
    if modified || first & 0xfe00 == 0xea00 {
        let op = first >> 5 & 15;
        let b = if modified {
            Some(wide_immediate(first, second) as u32)
        } else {
            let by = u32::from(second >> 12 & 7) << 2 | u32::from(second >> 6 & 3);
            match (second >> 4 & 3, by) {
                (1 | 2, 0) => reg(rm).map(|v| shift(second >> 4 & 3, v, 32)),
                (3, 0) => None, // rrx
                (kind, by) => reg(rm).map(|v| shift(kind, v, by)),
            }
        };
        // mov and mvn
        let a = match (op, rn) {
            (2 | 3, 15) => Some(0),
            _ => reg(rn),
        };
        let found = wide_operation(op, a, b, old);
        let sets = first & 0x10 != 0;
        return Result {
            to: (rd != 15).then_some(rd),
            value: found.map(|f| f.0),
            flags: sets.then(|| found.map_or(Flags::default(), |f| f.1)),
        };
    }
    let (a, b) = (reg(rn), reg(rm));
    let both = a.zip(b);
    let added = reg(second >> 12);
    match first & 0xfff0 {
        // mul, mla and mls
        0xfb00 if second & 0xe0 == 0 => {
            let product = both.map(|(a, b)| a.wrapping_mul(b));
            let value = match (second >> 12, second & 0x10) {
                (15, _) => product,
                (_, 0) => product.zip(added).map(|(p, a)| a.wrapping_add(p)),
                _ => product.zip(added).map(|(p, a)| a.wrapping_sub(p)),
            };
            plain(rd, value)
        }
        0xfbb0 => plain(rd, both.map(|(a, b)| a.checked_div(b).unwrap_or(0))),
        // lsl.w and the others with a register
        0xfa00..=0xfa70 if second & 0xf0f0 == 0xf000 => {
            let value = both.map(|(a, b)| shift(first >> 5 & 3, a, b & 0xff));
            Result {
                flags: (first & 0x10 != 0).then(|| value.map_or(Flags::default(), Flags::of)),
                ..plain(rd, value)
            }
        }
        // ubfx
        0xf3c0 if second & 0x8000 == 0 => {
            let low = u32::from(second >> 12 & 7) << 2 | u32::from(second >> 6 & 3);
            let mask = u32::MAX >> (31 - u32::from(second & 31));
            plain(rd, a.map(|a| a >> low & mask))
        }
        // The number of the interrupt, and what holds interrupts back. All are
        // 0 in a task and at the start.
        0xf3e0 if matches!(second & 0xff, 5 | 16 | 17 | 19) => plain(rd, Some(0)),
        // The flags come from a comparison of floating-point numbers, or out
        // of a register: vmrs APSR_nzcv, fpscr and msr APSR.
        0xeef0 if first & 15 == 1 && second & 0xff00 == 0xfa00 => Result {
            flags: Some(Flags::default()),
            ..NOTHING
        },
        0xf380 if second & 0xf0fc == 0x8000 => Result {
            flags: Some(Flags::default()),
            ..NOTHING
        },
        _ => NOTHING,
    }
}

type Code = Rc<BTreeMap<u32, Instruction>>;

/// Where the ways from an unknown branch come together.
enum Meeting {
    At(u32, Box<State>, Flags),
    Ends(Outcome),
}

/// A load or store without a sign, at a fixed distance from a register.
struct Access {
    base: Known,
    at: u32,
    bytes: u32,
    stores: bool,
    register: usize,
}

fn access(one: &Instruction, r: &[Known; 16]) -> Option<Access> {
    let (op, second) = (one.first, one.second);
    let number = u32::from(op >> 6 & 31);
    let (base, offset, bytes, stores, register) = match (one.length, op) {
        (2, 0x6000..=0x8fff) => {
            let bytes = [4, 1, 2][usize::from(op >> 12) - 6];
            let register = usize::from(op & 7);
            (
                r[usize::from(op >> 3 & 7)],
                number * bytes,
                bytes,
                op & 0x800 == 0,
                register,
            )
        }
        (2, 0x9000..=0x9fff) => {
            let register = usize::from(op >> 8 & 7);
            (
                r[13],
                u32::from(op & 0xff) * 4,
                4,
                op & 0x800 == 0,
                register,
            )
        }
        (4, 0xf800..=0xf8df) if op & 15 != 15 => {
            let offset = match (op & 0x80, second & 0x0f00) {
                (0, 0x0c00) => u32::from(second & 0xff).wrapping_neg(),
                (0, _) => return None,
                _ => u32::from(second & 0xfff),
            };
            let bytes = 1 << (op >> 5 & 3);
            (
                r[usize::from(op & 15)],
                offset,
                bytes,
                op & 0x10 == 0,
                usize::from(second >> 12),
            )
        }
        _ => return None,
    };
    let (Frame(place) | Const(place)) = base else {
        return None;
    };
    Some(Access {
        base,
        at: place.wrapping_add(offset),
        bytes,
        stores,
        register,
    })
}

/// Whether it can be a store to the stack.
fn changes_stack(one: &Instruction, r: &[Known; 16]) -> bool {
    let op = one.first;
    let base = match one.length {
        2 if matches!(op, 0x5000..=0x97ff) => op >> 3 & 7,
        2 if matches!(op, 0xc000..=0xc7ff) => op >> 8 & 7,
        4 if matches!(op, 0xe800..=0xe9ff | 0xf800..=0xf8ff | 0xec00..=0xedff) => op & 15,
        _ => return false,
    };
    matches!(r[usize::from(base)], Frame(_) | Stack)
}

/// Whether the instruction stores this register, except to keep it in `push`.
fn stores(one: &Instruction, n: usize) -> bool {
    let (op, second) = (one.first, one.second);
    let place = |shift: u16| usize::from(second >> shift & 15) == n;
    match one.length {
        2 => match op {
            0x5000..=0x51ff | 0x6000..=0x67ff => usize::from(op & 7) == n,
            0x9000..=0x97ff => usize::from(op >> 8 & 7) == n,
            0xc000..=0xc7ff => op >> n & 1 == 1 && n < 8,
            _ => false,
        },
        _ => match op {
            _ if op & 0xff70 == 0xf840 => place(12),
            _ if op & 0xfe50 == 0xe840 && op & 0x0120 != 0 => place(12) || place(8),
            0xe880..=0xe8bf | 0xe900..=0xe92c => second >> n & 1 == 1,
            _ => false,
        },
    }
}

/// Whether it adds something unknown to a stack address, as for an array.
fn adds_unknown(one: &Instruction, r: &[Known; 16]) -> bool {
    let op = one.first;
    let reg = |n: u16| r[usize::from(n & 15)];
    let pair = match (one.length, op) {
        (2, 0x1800..=0x19ff) => (reg(op >> 3 & 7), reg(op >> 6 & 7)),
        (2, 0x4400..=0x44ff) => (reg(op >> 4 & 8 | op & 7), reg(op >> 3)),
        (4, 0xeb00..=0xeb1f) => (reg(op), Unknown),
        _ => return false,
    };
    match pair {
        (Frame(_), other) | (other, Frame(_)) => known(other).is_none(),
        _ => false,
    }
}

/// Where an instruction leads to.
#[derive(Default)]
struct Next {
    go: Vec<(u32, State, Flags)>,
    /// The value it returns with.
    returns: Option<Known>,
    finished: bool,
    exposed: bool,
}

pub struct Machine<'a, W: Watcher> {
    elf: &'a Elf,
    functions: &'a BTreeMap<u32, Function>,
    pub watcher: W,
    code: HashMap<u32, Code>,
    /// Functions in which slots on the stack mean nothing.
    exposed: HashSet<u32>,
    running: Vec<u32>,
    steps: u32,
    /// Those before the last `rest`.
    earlier: u32,
    /// Functions of which a part was not followed.
    pub gaps: BTreeSet<u32>,
    /// All functions that were followed.
    pub visited: BTreeSet<u32>,
    /// Something in a loop without an end was forgotten, except for one turn.
    pub repeats: bool,
    /// How many unknown branches the run is inside of.
    unsure: u32,
    /// How many looks ahead it is inside of.
    ahead: u32,
    seen: HashMap<(u32, [Known; 4], Sure), Outcome>,
}

impl<'a, W: Watcher> Machine<'a, W> {
    pub fn new(elf: &'a Elf, functions: &'a BTreeMap<u32, Function>, watcher: W) -> Self {
        Machine {
            elf,
            functions,
            watcher,
            code: HashMap::new(),
            exposed: HashSet::new(),
            running: Vec::new(),
            steps: 0,
            earlier: 0,
            gaps: BTreeSet::new(),
            visited: BTreeSet::new(),
            repeats: false,
            unsure: 0,
            ahead: 0,
            seen: HashMap::new(),
        }
    }

    /// Too much to follow, so the end is missing.
    pub fn tired(&self) -> bool {
        self.steps >= TOTAL
    }

    fn sure(&self) -> Sure {
        match (self.ahead, self.unsure) {
            (0, 0) => Sure::Yes,
            (0, _) => Sure::Maybe,
            _ => Sure::Ahead,
        }
    }

    /// Starts counting again, for something that runs on its own.
    pub fn rest(&mut self) {
        self.earlier = self.earlier.saturating_add(self.steps);
        self.steps = match self.earlier < ALTOGETHER {
            true => 0,
            false => TOTAL,
        };
    }

    /// Keeps only the first turn of a loop.
    fn once(&mut self, first: usize) {
        if self.watcher.mark() > first {
            self.watcher.forget(first);
            self.repeats = true;
        }
    }

    pub fn run(&mut self, address: u32, arguments: &[Known; 4]) -> Outcome {
        let missing = !self.functions.contains_key(&address);
        if missing || self.running.len() >= DEEPEST || self.running.contains(&address) {
            if !missing {
                self.gaps.insert(address);
            }
            return RETURNS;
        }
        self.visited.insert(address);
        let arguments = arguments.map(|a| match a {
            // Places on another function's stack mean nothing here.
            Const(_) | Known::Near(_) => a,
            _ => Unknown,
        });
        let key = (address, arguments, self.sure());
        if self.unsure > 0 {
            if let Some(outcome) = self.seen.get(&key) {
                return *outcome;
            }
        }
        self.running.push(address);
        let mark = self.watcher.mark();
        let first = !self.exposed.contains(&address);
        let mut found = self.follow(address, &arguments, first);
        if found.is_none() {
            self.exposed.insert(address);
            self.watcher.forget(mark);
            found = self.follow(address, &arguments, false);
        }
        self.running.pop();
        let found = found.unwrap_or(RETURNS);
        if self.unsure > 0 {
            self.seen.insert(key, found);
        }
        found
    }

    fn code(&mut self, address: u32) -> Code {
        let (elf, functions) = (self.elf, self.functions);
        let read = || Rc::new(sweep(elf, &functions[&address]));
        Rc::clone(self.code.entry(address).or_insert_with(read))
    }

    /// `None`: `slots` cannot be used.
    fn follow(&mut self, address: u32, arguments: &[Known; 4], slots: bool) -> Option<Outcome> {
        let code = self.code(address);
        let mut state = start(slots);
        state.r[..4].copy_from_slice(arguments);
        let mut flags = Flags::default();
        let mut at = address;
        // Conditions of the instructions that an `it` belongs to
        let mut conditions = VecDeque::new();
        let mut own = 0;
        // What was known when a loop began again
        let mut turns = HashMap::new();
        // For each beginning of a loop: what was noted when it was reached for
        // the second time, and the last step at which it was.
        let mut heads: BTreeMap<u32, (usize, u32)> = BTreeMap::new();
        // The loop that a run of `own` steps ends in
        let endless = |heads: &BTreeMap<u32, (usize, u32)>, own: u32| {
            let still = heads.values().filter(|(_, last)| *last > own / 2);
            still.map(|(mark, _)| *mark).min()
        };
        loop {
            if self.tired() {
                if let Some(first) = endless(&heads, own) {
                    self.once(first);
                }
                return Some(RETURNS);
            }
            let Some(one) = code.get(&at) else {
                self.gaps.insert(address);
                return Some(RETURNS);
            };
            let condition = conditions.pop_front();
            if one.length == 2 && one.first & 0xff00 == 0xbf00 && one.first & 15 != 0 {
                conditions = after_it(one.first);
                self.steps += 1;
                at = at.wrapping_add(2);
                continue;
            }
            own += 1;
            // A loop that takes too long is followed like one with an unknown end.
            // Without a branch in it, there is no end at all.
            let branch = branch_condition(one).is_some();
            let mark = self.watcher.mark();
            let busy = branch && heads.values().any(|(first, _)| mark > first + BUSY);
            if !busy && own <= if branch { LONGEST } else { 2 * LONGEST } {
                let next = self.next(address, at, one, &state, flags, condition);
                if next.exposed && slots {
                    return None;
                }
                let ends = next.returns.is_some() || next.finished && next.go.is_empty();
                match (&next.go[..], ends) {
                    ([], _) => {
                        return Some(Outcome {
                            returns: next.returns.is_some(),
                            finished: next.finished,
                            value: next.returns.unwrap_or(Unknown),
                        })
                    }
                    // `b .`
                    ([(to, ..)], false) if *to == at => {
                        return Some(Outcome {
                            returns: false,
                            ..RETURNS
                        })
                    }
                    ([_], false) => {
                        let from = at;
                        (at, state, flags) = next.go.into_iter().next()?;
                        // Nothing has changed since the last time, so it goes
                        // on like this forever.
                        if at <= from {
                            let mark = self.watcher.mark();
                            heads.entry(at).or_insert((mark, own)).1 = own;
                            let now = (state.clone(), flags);
                            if turns.get(&at) == Some(&now) {
                                let first = heads[&at].0;
                                self.once(first);
                                return Some(Outcome {
                                    returns: false,
                                    ..RETURNS
                                });
                            }
                            turns.insert(at, now);
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            // Not known which way it goes
            if let Some(first) = endless(&heads, own).filter(|_| busy || own > LONGEST) {
                self.once(first);
            }
            heads.clear();
            conditions.clear();
            own = 0;
            self.unsure += 1;
            let found = self.meet(address, at, &code, &state, flags, slots);
            self.unsure -= 1;
            match found? {
                Meeting::At(to, new, new_flags) => (at, state, flags) = (to, *new, new_flags),
                Meeting::Ends(outcome) => return Some(outcome),
            }
        }
    }

    /// Follows all ways from an unknown branch. Gives the next instruction
    /// that all of them pass, or how the function ends if there is none.
    fn meet(
        &mut self,
        function: u32,
        from: u32,
        code: &Code,
        state: &State,
        flags: Flags,
        slots: bool,
    ) -> Option<Meeting> {
        self.ahead += 1;
        let all = self.explore(function, from, code, state, flags, None, slots);
        self.ahead -= 1;
        let all = all?;
        let ends = |at: u32, all: &Explored| all.ends.contains_key(&at);
        // One way from here to an end; whatever all ways pass is on it.
        let mut before = HashMap::from([(from, from)]);
        let mut queue = VecDeque::from([from]);
        let mut last = None;
        while let Some(at) = queue.pop_front() {
            if ends(at, &all) {
                last = Some(at);
                break;
            }
            for to in all.ways.get(&at).into_iter().flatten() {
                before.entry(*to).or_insert_with(|| {
                    queue.push_back(*to);
                    at
                });
            }
        }
        let Some(mut at) = last else {
            self.explore(function, from, code, state, flags, None, slots)?;
            return Some(Meeting::Ends(Outcome {
                returns: false,
                ..RETURNS
            }));
        };
        let mut way = Vec::new();
        while at != from {
            way.push(at);
            at = before[&at];
        }
        way.reverse();
        let must_pass = |without: u32| {
            let mut seen = HashSet::from([from, without]);
            let mut queue = vec![from];
            while let Some(at) = queue.pop() {
                if ends(at, &all) {
                    return false;
                }
                let ways = all.ways.get(&at).into_iter().flatten();
                queue.extend(ways.filter(|to| seen.insert(**to)));
            }
            true
        };
        for to in way {
            self.steps = self.steps.saturating_add(all.ways.len() as u32 / 8);
            if self.tired() {
                break;
            }
            if must_pass(to) {
                let mut part = self.explore(function, from, code, state, flags, Some(to), slots)?;
                let (state, flags) = part.states.remove(&to)?;
                return Some(Meeting::At(to, Box::new(state), flags));
            }
        }
        self.explore(function, from, code, state, flags, None, slots)?;
        let mut found = Outcome {
            returns: false,
            finished: false,
            value: Unknown,
        };
        for (returns, finished) in all.ends.values() {
            found.finished |= finished;
            if let Some(value) = returns {
                found.value = match found.returns {
                    false => *value,
                    true => join_registers(self.elf, [found.value; 16], [*value; 16])[0],
                };
                found.returns = true;
            }
        }
        Some(Meeting::Ends(found))
    }

    #[allow(clippy::too_many_arguments)]
    fn explore(
        &mut self,
        function: u32,
        from: u32,
        code: &Code,
        state: &State,
        flags: Flags,
        stop: Option<u32>,
        slots: bool,
    ) -> Option<Explored> {
        let mut found = Explored::default();
        found.states.insert(from, (state.clone(), flags));
        let mut queue = BTreeSet::from([from]);
        while let Some(at) = queue.pop_first() {
            if Some(at) == stop {
                continue;
            }
            let Some(one) = code.get(&at).filter(|_| !self.tired()) else {
                self.gaps.insert(function);
                found.ends.insert(at, (Some(Unknown), false));
                continue;
            };
            let (state, flags) = found.states[&at].clone();
            let next = self.next(function, at, one, &state, flags, None);
            if next.exposed && slots {
                return None;
            }
            if next.returns.is_some() || next.finished {
                found.ends.insert(at, (next.returns, next.finished));
            }
            found.ways.insert(at, next.go.iter().map(|g| g.0).collect());
            for (to, state, flags) in next.go {
                let merged = match found.states.get(&to) {
                    None => (state, flags),
                    Some((old, old_flags)) => {
                        let state = join(self.elf, old.clone(), &state);
                        (state, old_flags.join(flags))
                    }
                };
                if found.states.get(&to) != Some(&merged) {
                    found.states.insert(to, merged);
                    queue.insert(to);
                }
            }
        }
        Some(found)
    }

    /// Runs one instruction. `condition` comes from an `it`.
    fn next(
        &mut self,
        function: u32,
        at: u32,
        one: &Instruction,
        state: &State,
        flags: Flags,
        condition: Option<u16>,
    ) -> Next {
        self.steps += 1;
        let after = at.wrapping_add(one.length);
        let runs = match one.conditional {
            true => condition.and_then(|c| flags.holds(c)),
            false => Some(true),
        };
        let mut next = Next::default();
        if runs == Some(false) {
            next.go.push((after, state.clone(), flags));
            return next;
        }
        let r = state.r;
        let mut new = state.clone();
        let mut new_flags = flags;
        let flow = step(self.elf, at, one, &mut new);
        let result = match one.length {
            2 => narrow(one.first, &r, flags),
            _ => wide(one.first, one.second, &r, flags),
        };
        if let Some(to) = result.to {
            // Nothing else changes, which `step` does not know for all of them.
            let value = result.value.map_or(new.r[to], Const);
            new.r = r;
            new.r[to] = value;
        }
        // umull, for which two registers change
        if one.length == 4 && one.first & 0xfff0 == 0xfba0 {
            let of = |n: u16| known(r[usize::from(n & 15)]);
            if let Some((a, b)) = of(one.first).zip(of(one.second)) {
                let product = u64::from(a) * u64::from(b);
                new.r = r;
                new.r[usize::from(one.second >> 12)] = Const(product as u32);
                new.r[usize::from(one.second >> 8 & 15)] = Const((product >> 32) as u32);
            }
        }
        if let Some(flags) = result.flags {
            // Narrow instructions under a condition leave the flags alone,
            // except those that only compare.
            if !one.conditional || result.to.is_none() || one.length == 4 {
                new_flags = flags;
            }
        }
        let adds = one.length == 2 && matches!(one.first, 0x1800..=0x19ff);
        self.small(one, &r, &mut new);
        next.exposed = misuses(one, &r) && !adds || adds_unknown(one, &r);
        new.exposed = false;
        for (n, value) in r.iter().enumerate() {
            let given = stores(one, n) || flow.call.is_some() && n < 4;
            if let (Frame(at), true) = (value, given) {
                let at = *at as i32;
                new.escaped = Some(new.escaped.map_or(at, |old| old.min(at)));
            }
        }
        // Whoever has the address can change this variable, or an array that
        // goes on behind it, but nothing below.
        if let Some(lowest) = new.escaped {
            new.slots.retain(|at, _| (*at as i32) < lowest);
            new.small.retain(|at, _| (*at as i32) < lowest);
        }
        if runs.is_none() {
            next.go.push((after, state.clone(), flags));
        }

        if let Some((to, _)) = flow.call {
            let name = self.functions.get(&to).map_or("", |f| f.name.as_str());
            if let Some(kind) = name.strip_prefix("__gnu_thumb1_case_") {
                match known(r[0]).and_then(|n| self.case(kind, after, n)) {
                    Some(to) => next.add(self.elf, to, new, Flags::default()),
                    None => {
                        self.gaps.insert(function);
                        next.returns = Some(Unknown);
                    }
                }
                return next;
            }
            let helper = self.helper(to, &r);
            if let (Some((low, high)), Some(true), true) = (helper, runs, flow.falls) {
                (new.r[0], new.r[1]) = (Const(low), Const(high));
                next.go.push((after, new, Flags::default()));
                return next;
            }
            self.unsure += u32::from(runs.is_none());
            let outcome = self.call(function, to, &r);
            self.unsure -= u32::from(runs.is_none());
            new.r[0] = outcome.value;
            next.finished = outcome.finished;
            match (outcome.returns, flow.falls) {
                (false, _) => {}
                (true, false) => next.returns = Some(outcome.value),
                (true, true) => next.add(self.elf, after, new, Flags::default()),
            }
            return next;
        }
        if flow.lost || flow.stored {
            self.gaps.insert(function);
            next.returns = Some(Unknown);
            return next;
        }
        let size = self.functions.get(&function).map_or(0, |f| f.size);
        let inside = function..function.saturating_add(size);
        let taken = branch_condition(one).map(|c| match c {
            Branch::When(condition) => flags.holds(condition),
            Branch::Zero(n, zero) => known(r[n]).map(|v| (v == 0) == zero),
        });
        let jumps = flow.jumps.iter().copied().chain(flow.far);
        let mut any = false;
        for to in jumps.filter(|_| taken != Some(Some(false))) {
            any = true;
            if inside.contains(&to) {
                next.add(self.elf, to, new.clone(), new_flags);
                continue;
            }
            // Ends with a call
            let possible = matches!(taken, Some(None)) || runs.is_none();
            self.unsure += u32::from(possible);
            let outcome = self.call(function, to, &new.r);
            self.unsure -= u32::from(possible);
            next.finished |= outcome.finished;
            if outcome.returns {
                next.returns = Some(outcome.value);
            }
        }
        if flow.falls && taken != Some(Some(true)) {
            next.add(self.elf, after, new, new_flags);
        } else if !any && !flow.falls {
            // bx lr, or a jump through a pointer
            let through = one.length == 2 && one.first & 0xff80 == 0x4700;
            let back = !through || one.first >> 3 & 15 == 14;
            next.returns = Some(if back { new.r[0] } else { Unknown });
            // udf
            if one.length == 2 && one.first >> 8 == 0xde {
                next.returns = None;
            }
        }
        next
    }

    /// Where a `switch` goes on Cortex-M0. The table is behind the call.
    fn case(&self, kind: &str, table: u32, number: u32) -> Option<u32> {
        let byte = |at: u32| {
            let word = self.elf.word(at & !3)?;
            Some(word.to_le_bytes()[(at & 3) as usize])
        };
        let half = |at: u32| Some(u16::from_le_bytes([byte(at)?, byte(at.checked_add(1)?)?]));
        let places = |size: u32| table.checked_add(number.checked_mul(size)?);
        let distance = match kind {
            "uqi" => u32::from(byte(places(1)?)?) * 2,
            "sqi" => (i32::from(byte(places(1)?)? as i8) * 2) as u32,
            "uhi" => u32::from(half(places(2)?)?) * 2,
            "shi" => (i32::from(half(places(2)?)? as i16) * 2) as u32,
            "si" => {
                let table = table.checked_add(3)? & !3;
                let word = self.elf.word(table.checked_add(number.checked_mul(4)?)?)?;
                return Some(table.wrapping_add(word) & !1);
            }
            _ => return None,
        };
        Some(table.wrapping_add(distance))
    }

    /// What GCC's own functions calculate on processors that cannot.
    fn helper(&self, to: u32, r: &[Known; 16]) -> Option<(u32, u32)> {
        let name = self.functions.get(&to)?.name.as_str();
        let (a, b) = (known(r[0]), known(r[1]));
        match name {
            "__aeabi_lmul" | "__muldi3" => {
                let wide = |low: u32, high: u32| u64::from(high) << 32 | u64::from(low);
                let product = wide(a?, b?).wrapping_mul(wide(known(r[2])?, known(r[3])?));
                Some((product as u32, (product >> 32) as u32))
            }
            "__aeabi_uidiv" | "__aeabi_uidivmod" | "__udivsi3" => {
                Some((a?.checked_div(b?)?, a? % b?))
            }
            "__aeabi_idiv" | "__aeabi_idivmod" | "__divsi3" => {
                let (a, b) = (a? as i32, b? as i32);
                Some((a.checked_div(b)? as u32, a.checked_rem(b)? as u32))
            }
            _ => None,
        }
    }

    /// Numbers of one and two bytes, which `step` does not follow.
    fn small(&self, one: &Instruction, r: &[Known; 16], new: &mut State) {
        let Some(access) = access(one, r) else {
            // A store that is not read here could change any of them.
            let pushes = one.first & 0xfe00 == 0xb400 || one.first == 0xe92d;
            if !pushes && changes_stack(one, r) {
                new.small.clear();
            }
            return;
        };
        let Access {
            register, bytes, ..
        } = access;
        let at = access.at;
        match (access.base, access.stores) {
            (Frame(_), true) => {
                for near in 0..bytes + 3 {
                    let place = at.wrapping_add(bytes - 1).wrapping_sub(near);
                    let size = new.small.get(&place).map_or(0, |s| s.0);
                    if near < bytes || size > near - (bytes - 1) {
                        new.small.remove(&place);
                    }
                }
                if let (1 | 2, Const(value)) = (bytes, r[register]) {
                    let value = value & if bytes == 1 { 0xff } else { 0xffff };
                    new.small.insert(at, (bytes, value));
                }
            }
            (Frame(_), false) => {
                if let Some((_, value)) = new.small.get(&at).filter(|s| s.0 == bytes) {
                    new.r[register] = Const(*value);
                }
            }
            (Const(_), false) if bytes < 4 => {
                if let Some(word) = self.elf.constant(at & !3) {
                    let value = word >> (8 * (at & 3)) & if bytes == 1 { 0xff } else { 0xffff };
                    if at % bytes == 0 {
                        new.r[register] = Const(value);
                    }
                }
            }
            _ => {}
        }
    }

    fn call(&mut self, from: u32, to: u32, r: &[Known; 16]) -> Outcome {
        let hide = |value: Known| match value {
            Frame(_) | Stack => Unknown,
            _ => value,
        };
        let arguments = [r[0], r[1], r[2], r[3]].map(hide);
        let sure = self.sure();
        match self.watcher.call(from, to, &arguments, sure) {
            Call::Returns(value) => Outcome { value, ..RETURNS },
            Call::Stops => Outcome {
                returns: false,
                ..RETURNS
            },
            Call::Enter => {
                let outcome = self.run(to, &arguments);
                self.watcher.left();
                outcome
            }
            Call::Last => {
                self.run(to, &arguments);
                self.watcher.left();
                Outcome {
                    returns: false,
                    finished: true,
                    value: Unknown,
                }
            }
        }
    }
}

impl Next {
    fn add(&mut self, elf: &Elf, to: u32, state: State, flags: Flags) {
        match self.go.iter_mut().find(|g| g.0 == to) {
            Some((_, old, old_flags)) => {
                *old = join(elf, old.clone(), &state);
                *old_flags = old_flags.join(flags);
            }
            None => self.go.push((to, state, flags)),
        }
    }
}

#[derive(Default)]
struct Explored {
    states: HashMap<u32, (State, Flags)>,
    ways: HashMap<u32, Vec<u32>>,
    /// Instructions that leave the function: value, and whether it is `Last`.
    ends: BTreeMap<u32, (Option<Known>, bool)>,
}

enum Branch {
    When(u16),
    /// `cbz` or `cbnz` with this register
    Zero(usize, bool),
}

fn branch_condition(one: &Instruction) -> Option<Branch> {
    let (first, second) = (one.first, one.second);
    match one.length {
        2 if matches!(first, 0xd000..=0xddff) => Some(Branch::When(first >> 8 & 15)),
        2 if first & 0xf500 == 0xb100 => {
            Some(Branch::Zero(usize::from(first & 7), first & 0x800 == 0))
        }
        4 if first & 0xf800 == 0xf000 && second & 0xd000 == 0x8000 && first >> 7 & 7 != 7 => {
            Some(Branch::When(first >> 6 & 15))
        }
        _ => None,
    }
}

fn after_it(op: u16) -> VecDeque<u16> {
    let (first, mask) = (op >> 4 & 15, op & 15);
    let count = 4 - mask.trailing_zeros() as u16;
    let other = (1..count).map(|n| first & 14 | mask >> (4 - n) & 1);
    std::iter::once(first).chain(other).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions_are_those_of_the_processor() {
        // it eq; ite ne; itttt cs
        assert_eq!(after_it(0xbf08), [0]);
        assert_eq!(after_it(0xbf14), [1, 0]);
        assert_eq!(after_it(0xbf2f), [2, 3, 3, 3]);
        let (value, flags) = Flags::difference(3, 5);
        assert_eq!(value, -2i32 as u32);
        // lower, lower or same, less, not equal
        for condition in [3, 9, 11, 1] {
            assert_eq!(flags.holds(condition), Some(true));
            assert_eq!(flags.holds(condition ^ 1), Some(false));
        }
        let (_, flags) = Flags::difference(0x8000_0000, 1);
        assert_eq!((flags.holds(11), flags.holds(8)), (Some(true), Some(true)));
        assert_eq!(Flags::of(0).holds(8), Some(false));
        assert_eq!(Flags::default().holds(0), None);
    }

    #[test]
    fn calculations_are_right() {
        let mut r = [Unknown; 16];
        (r[0], r[1], r[2]) = (Const(6), Const(7), Const(0xffff_fff0));
        // lsls r3, r0, #2; muls r1, r0; subs r3, r0, r1; uxtb r3, r2
        assert_eq!(narrow(0x0083, &r, Flags::default()).value, Some(24));
        assert_eq!(narrow(0x4341, &r, Flags::default()).value, Some(42));
        assert_eq!(
            narrow(0x1a43, &r, Flags::default()).value,
            Some(-1i32 as u32)
        );
        assert_eq!(narrow(0xb2d3, &r, Flags::default()).value, Some(0xf0));
        // add.w r3, r0, r1, lsl #2; mla r3, r0, r1, r2; ubfx r3, r2, #4, #8
        assert_eq!(wide(0xeb00, 0x0381, &r, Flags::default()).value, Some(34));
        assert_eq!(wide(0xfb00, 0x2301, &r, Flags::default()).value, Some(26));
        assert_eq!(wide(0xf3c2, 0x1307, &r, Flags::default()).value, Some(0xff));
        // Something that is not known
        assert_eq!(narrow(0x192b, &r, Flags::default()).value, None);
    }
}
