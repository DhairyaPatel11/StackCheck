//! Follows the calls on a stack that was printed after a crash.
//!
//! Nothing is taken only because it looks like a return address: old ones stay
//! on every stack. The machine code says how much stack each function uses at
//! that place and where its return address is. What is there must lead behind
//! a call of this function.

use super::{Finder, Place, Register, Registers};
use crate::calls::{self, Branch};
use crate::constants::position::positions;
pub use crate::constants::position::{Back, Position};
use crate::elf::{Elf, Function};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Deeper recursion is cut.
const MOST: usize = 1000;
/// Return addresses that are shown if the calls cannot be followed.
const POSSIBLE: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub place: Place,
    /// Stack that the function used at this place
    pub bytes: Option<u32>,
    /// It did not make a call here, but was interrupted.
    pub interrupted: bool,
}

/// The calls on the stack, the last one first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chain {
    pub steps: Vec<Step>,
    /// Why it ends there
    pub end: String,
    /// The calls could not be followed. These are return addresses on the
    /// stack, and some may be old.
    pub possible: Vec<Place>,
    /// Another start on the stack would also give a chain.
    pub unsure: bool,
}

impl Chain {
    /// For each step, how many rounds of how many steps start there, if the
    /// same calls repeat.
    pub fn rounds(&self) -> Vec<(usize, usize, usize)> {
        let at = |n: usize| self.steps.get(n).map(|s| s.place.address);
        let mut found = Vec::new();
        let mut start = 0;
        while start < self.steps.len() {
            let repeats = |size: usize| {
                let same =
                    (start..).take_while(|n| at(n + size).is_some() && at(*n) == at(n + size));
                same.count() / size + 1
            };
            let best = (1..=4).map(|size| (repeats(size), size));
            let (times, size) = best
                .max_by_key(|(times, size)| (*times > 2, times * size, usize::MAX - size))
                .filter(|(times, _)| *times > 2)
                .unwrap_or((1, 1));
            found.push((start, size, times));
            start += size * times;
        }
        found
    }
}

/// Where the stack pointer and the return address are at each instruction of
/// `function`, as far as that is certain.
pub fn frame(elf: &Elf, function: &Function) -> BTreeMap<u32, Position> {
    positions(elf, function, &elf.stored_code_addresses())
}

/// A word that is an address in the RAM, with or without `0x`.
fn word(text: &str) -> Option<u32> {
    let digits = text.strip_prefix("0x").or(text.strip_prefix("0X"));
    let digits = digits.unwrap_or(text);
    let whole = digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    u32::from_str_radix(digits, 16).ok().filter(|_| whole)
}

/// An address and the words from there on, if the line is from a dump:
/// `20001fd0: 08000123 ...`, as GDB, NuttX, CmBacktrace or a hex editor print
/// it, also byte by byte.
pub fn line(text: &str) -> Option<(u32, Vec<u32>)> {
    let spaced = text.replace(':', " : ").replace([',', '|', '-'], " ");
    let mut parts = spaced.split_whitespace().peekable();
    let ram = |a: &u32| (0x1000_0000..0x4000_0000).contains(a) && a % 4 == 0;
    let address = parts.by_ref().find_map(|p| word(p).filter(ram))?;
    // GDB names the variable, and CmBacktrace writes `data`.
    let mut sure = false;
    while let Some(next) = parts.next_if(|p| *p == ":" || *p == "data" || p.starts_with('<')) {
        sure |= next == ":" || next.starts_with('<');
    }
    let mut words = Vec::new();
    while let Some(value) = parts.peek().and_then(|p| word(p)) {
        words.push(value);
        parts.next();
    }
    if words.is_empty() {
        let mut bytes = Vec::new();
        while let Some(part) = parts.next_if(|p| p.len() == 2) {
            match u8::from_str_radix(part, 16) {
                Ok(byte) if bytes.len() < 32 => bytes.push(byte),
                _ => break,
            }
        }
        sure |= bytes.len() >= 4;
        let whole = bytes.chunks_exact(4);
        words.extend(whole.map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])));
    }
    (sure && !words.is_empty()).then_some((address, words))
}

/// Why the calls cannot be followed any further.
enum Stop {
    /// A good end
    Start(String),
    Open(String),
    /// The stack does not fit the code.
    Broken(String),
}

struct Walk<'a, 'b> {
    finder: &'a Finder<'b>,
    stack: &'a BTreeMap<u32, u32>,
    stored: BTreeSet<u32>,
    known: HashMap<u32, BTreeMap<u32, Position>>,
    passed: HashMap<(u32, u32), bool>,
}

/// Where the walk begins: an instruction, LR and SP.
#[derive(Clone, Copy)]
struct From {
    at: u32,
    lr: Option<u32>,
    sp: u32,
}

impl Walk<'_, '_> {
    fn read(&self, address: u32) -> Option<u32> {
        self.stack.get(&address).copied()
    }

    fn position(&mut self, function: &Function, at: u32) -> Option<Position> {
        let (elf, stored) = (self.finder.elf, &self.stored);
        let new = || positions(elf, function, stored);
        let all = self.known.entry(function.address).or_insert_with(new);
        all.get(&at).copied()
    }

    /// Whether a call of `to` can end up in `function`, by jumps.
    fn passes(&mut self, to: u32, function: &Function) -> bool {
        let key = (to, function.address);
        if let Some(known) = self.passed.get(&key) {
            return *known;
        }
        let passes = self.jumps(to, function);
        self.passed.insert(key, passes);
        passes
    }

    fn jumps(&self, to: u32, function: &Function) -> bool {
        let mut seen = BTreeSet::from([to]);
        let mut queue = vec![to];
        while let Some(at) = queue.pop() {
            if at == function.address {
                return true;
            }
            let Some(next) = self.finder.function(at).filter(|_| seen.len() < 50) else {
                continue;
            };
            if next.name.ends_with("_veneer") {
                return next.name == format!("__{}_veneer", function.name);
            }
            let inside = next.address..next.address.saturating_add(next.size);
            let mut at = next.address;
            while inside.contains(&at) {
                let Some(first) = self.finder.half(at) else {
                    break;
                };
                if self.finder.elf.is_data(at) {
                    at += 2;
                    continue;
                }
                let second = self.finder.half(at.wrapping_add(2));
                let (length, branch) = calls::decode(at, first, second);
                if let Some(Branch::Jump(to)) = branch {
                    if !inside.contains(&to) && seen.insert(to) {
                        queue.push(to);
                    }
                }
                // bx to anything but lr
                if first & 0xff87 == 0x4700 && first != 0x4770 {
                    return true;
                }
                at += length;
            }
        }
        false
    }

    /// Follows the calls. Also returns how many were confirmed by the stack.
    fn walk(&mut self, from: From) -> (Vec<Step>, Stop, usize) {
        let From {
            mut at,
            mut lr,
            mut sp,
        } = from;
        let mut steps: Vec<Step> = Vec::new();
        let mut confirmed = 0;
        let mut interrupted = false;
        loop {
            let Some(function) = self.finder.function(at) else {
                let text = format!("0x{at:08x} is not in this firmware's code");
                return (steps, Stop::Broken(text), confirmed);
            };
            let position = self.position(function, at);
            steps.push(Step {
                place: self.finder.place(at, function),
                bytes: position.map(|p| p.used),
                interrupted: std::mem::take(&mut interrupted),
            });
            let name = &function.name;
            let open = |text: String| Stop::Open(text);
            let Some(position) = position else {
                let text =
                    format!("the machine code does not show how much stack {name} uses there");
                return (steps, open(text), confirmed);
            };
            let before = sp.wrapping_add(position.used);
            let place = match position.back {
                Back::Saved(below) => Some(before.wrapping_sub(below)),
                _ => None,
            };
            let back = match (place, position.back) {
                (Some(place), _) => match self.read(place) {
                    Some(value) => value,
                    None => {
                        let text = format!(
                            "the return address of {name} is at 0x{place:08x}, which is not in \
                             the dump; print more of the stack to see the rest"
                        );
                        return (steps, open(text), confirmed);
                    }
                },
                (None, Back::Lost) => {
                    let text = format!(
                        "{name} did not keep its return address, as functions do that never return"
                    );
                    return (steps, Stop::Start(text), confirmed);
                }
                (None, Back::Register) if lr.is_some() => lr.unwrap_or(0),
                _ => {
                    let text = format!("the machine code does not show where {name} returns to");
                    return (steps, open(text), confirmed);
                }
            };
            lr = None;
            if matches!(back, 0 | 0xffff_ffff) {
                let text = format!("{name} was called by nobody: this is where it all starts");
                return (steps, Stop::Start(text), confirmed);
            }
            if back >= 0xffff_ff00 {
                if back >> 2 & 1 == 1 {
                    let text = format!(
                        "{name} is an interrupt handler, and it interrupted a task, which has a \
                         stack of its own"
                    );
                    return (steps, Stop::Start(text), confirmed);
                }
                let saved = [20, 24, 28].map(|offset| self.read(before.wrapping_add(offset)));
                let [Some(old), Some(pc), Some(xpsr)] = saved else {
                    let text = format!(
                        "{name} is an interrupt handler; print more of the stack to see what it \
                         interrupted"
                    );
                    return (steps, open(text), confirmed);
                };
                let float = if back >> 4 & 1 == 0 { 72 } else { 0 };
                (at, lr) = (pc & !1, Some(old));
                sp = before.wrapping_add(32 + float + (xpsr >> 9 & 1) * 4);
                interrupted = true;
                confirmed += 1;
            } else {
                let target = back & !1;
                let whence = match place {
                    Some(place) => format!("the return address of {name} at 0x{place:08x}"),
                    None => format!("the return address of {name} in LR"),
                };
                let call = self.finder.call_before(target).filter(|_| back & 1 == 1);
                let to = call.and_then(|call| self.finder.target(call));
                let fits = call.is_some() && to.map_or(true, |to| self.passes(to, function));
                let start = |f: &&Function| f.address == target;
                if let Some(end) = self.finder.function(target).filter(start).filter(|_| !fits) {
                    let text = format!(
                        "{name} is where the task starts (it would return to {})",
                        end.name
                    );
                    return (steps, Stop::Start(text), confirmed);
                }
                let Some(call) = call else {
                    let text = format!(
                        "{whence} is 0x{back:08x}, which is not behind a call. If this is the \
                         right firmware, something wrote over the stack there"
                    );
                    return (steps, Stop::Broken(text), confirmed);
                };
                if !fits {
                    let text = format!(
                        "{whence} leads behind a call of {}, not of {name}",
                        self.finder.name(to.unwrap_or(0))
                    );
                    return (steps, Stop::Broken(text), confirmed);
                }
                confirmed += usize::from(place.is_some());
                (at, sp) = (call, before);
            }
            if steps.len() >= MOST {
                let text = format!("there are more than {MOST} calls");
                return (steps, open(text), confirmed);
            }
        }
    }
}

/// Where the stack was before the processor saved the registers on it, if they
/// are in the dump.
fn saved(registers: &Registers, pc: u32) -> Vec<u32> {
    let order = [
        Register::R(0),
        Register::R(1),
        Register::R(2),
        Register::R(3),
        Register::R(12),
        Register::Lr,
        Register::Pc,
        Register::Xpsr,
    ];
    let given = [Register::Sp, Register::Psp, Register::Msp];
    let given = given.into_iter().filter_map(|r| registers.get(r));
    let fits = |start: &u32| {
        let mut same = 0;
        for (offset, register) in (0u32..).step_by(4).zip(order) {
            let word = registers.stack.get(&start.wrapping_add(offset)).copied();
            match (word, registers.get(register)) {
                (Some(word), Some(_)) if register == Register::Pc => {
                    if word & !1 != pc {
                        return false;
                    }
                    same += 1;
                }
                (Some(word), Some(value)) if word == value => same += 1,
                (Some(_), Some(_)) | (None, _) => return false,
                (Some(_), None) => {}
            }
        }
        same > 1
    };
    let all = registers.stack.keys().copied();
    let Some(start) = given.chain(all).find(fits) else {
        return Vec::new();
    };
    // Bit 9 of the xPSR says whether a word was left out to align the stack.
    let xpsr = registers.stack.get(&start.wrapping_add(28));
    let word = xpsr.map_or(0, |x| (x >> 9 & 1) * 4);
    let sizes: &[u32] = match registers.get(Register::ExcReturn) {
        Some(value) if value >> 4 & 1 == 0 => &[104],
        Some(_) => &[32],
        None => &[32, 104],
    };
    let after = sizes.iter().map(|size| start.wrapping_add(size + word));
    after.collect()
}

/// `None` without a dump.
pub(super) fn chain(finder: &Finder<'_>) -> Option<Chain> {
    let registers = finder.registers;
    let stack = &registers.stack;
    let (first, _) = stack.first_key_value()?;
    let pc = registers.get(Register::Pc)? & !1;
    let lr = registers.get(Register::Lr);
    let mut walk = Walk {
        finder,
        stack,
        stored: finder.elf.stored_code_addresses(),
        known: HashMap::new(),
        passed: HashMap::new(),
    };
    // After a jump to nowhere, LR still says where it was made.
    let (at, lr) = match finder.function(pc) {
        Some(_) => (pc, lr),
        None => (finder.call_before(lr? & !1)?, None),
    };
    // The registers that the processor saved are the best sign. Otherwise SP
    // may mean the place before or after they were put there.
    let mut starts = saved(registers, pc);
    if starts.is_empty() {
        let given = [Register::Sp, Register::Psp, Register::Msp];
        let given = given.into_iter().filter_map(|r| registers.get(r));
        for start in given.chain([*first]) {
            starts.extend([0, 32, 36, 104, 108].map(|more| start.wrapping_add(more)));
        }
    }
    // Old frames can look right too, so this is not a search for the longest.
    let mut found: Option<(Vec<Step>, Stop, usize)> = None;
    let mut others = false;
    let mut tried = BTreeSet::new();
    for sp in starts.into_iter().filter(|sp| tried.insert(*sp)) {
        let new = walk.walk(From { at, lr, sp });
        let good = |(_, stop, confirmed): &(Vec<Step>, Stop, usize)| {
            *confirmed > 0 || matches!(stop, Stop::Start(_))
        };
        match &found {
            Some(old) if good(old) => others |= new.2 >= old.2.max(1) && new.0 != old.0,
            None => found = Some(new),
            Some(_) if good(&new) => found = Some(new),
            Some(_) => {}
        }
    }
    let (steps, stop, confirmed) = found?;
    let started = matches!(stop, Stop::Start(_));
    let (Stop::Start(end) | Stop::Open(end) | Stop::Broken(end)) = stop;
    let mut chain = Chain {
        steps,
        end,
        possible: Vec::new(),
        unsure: others,
    };
    if confirmed == 0 && !started {
        let behind = stack.iter().filter(|(_, value)| *value & 1 == 1);
        let calls = behind.filter_map(|(_, value)| finder.call_before(value & !1));
        let places = calls.filter_map(|at| Some(finder.place(at, finder.function(at)?)));
        chain.possible = places.take(POSSIBLE).collect();
        chain.steps.clear();
    }
    Some(chain)
}
