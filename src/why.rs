//! Why a function or variable is in the firmware: the shortest chain of
//! references from the start of the program, and how much would go with it.
//!
//! The linker keeps what something refers to, so a call and an address in a
//! table count the same.

use crate::calls::{decode, wide_immediate, Branch};
use crate::elf::{puncover_name, Elf, Function};
use crate::lines::{self, Line};
use crate::mcu::Part;
use crate::{err, Result};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Real firmware has some ten thousand.
const MOST: usize = 500_000;

/// newlib-nano refers to these only weakly, so they are in the firmware only
/// if the option `-u` asks for them. Then they stay, whoever uses them.
const ASKED_FOR: [&str; 2] = ["_printf_float", "_scanf_float"];

const UNNAMED: &str = "data without a name in";

/// Smaller numbers are rarely addresses of variables.
const FIRST_VARIABLE: u32 = 0x1000_0000;

/// A function, a variable, or the space without a name between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub address: u32,
    pub size: u32,
    pub function: bool,
    pub flash: u64,
    pub ram: u64,
    /// Everything that only this one needs, with itself. Zero if nothing
    /// refers to it.
    pub with_all: [u64; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Link {
    to: usize,
    /// The instruction or word that refers to it.
    at: u32,
    /// Only between two marks of the linker script, such as `_sdata`.
    range: bool,
}

/// Something that refers to an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct User {
    pub item: usize,
    pub at: u32,
    pub range: bool,
}

#[derive(Debug)]
pub struct Why {
    pub items: Vec<Item>,
    links: Vec<Vec<Link>>,
    starts: Vec<usize>,
    /// The first reference on the shortest way from a start.
    before: Vec<Option<User>>,
    reached: Vec<bool>,
}

impl Why {
    pub fn new(elf: &Elf) -> Result<Self> {
        let parts = elf.memory_parts();
        let whole = items(elf, &parts);
        if whole.len() > MOST {
            return err("too many functions and variables for this");
        }
        let code: Vec<Code> = whole
            .iter()
            .filter(|i| i.function)
            .map(|i| in_code(elf, i))
            .collect();
        let items = split(elf, whole, &code);
        let mut why = Self {
            links: vec![Vec::new(); items.len()],
            starts: Vec::new(),
            before: vec![None; items.len()],
            reached: vec![false; items.len()],
            items,
        };
        why.starts = why.find_starts(elf);
        let entries: BTreeSet<u32> = elf.functions.iter().map(|f| f.address).collect();
        let mut ranges = Vec::new();
        let mut code = code.iter();
        for index in 0..why.items.len() {
            let item = &why.items[index];
            let mut found = Vec::new();
            if item.function {
                let Some(code) = code.next() else { break };
                let links = code.addresses.iter();
                found.extend(links.filter_map(|(at, to)| why.link(&entries, *at, *to)));
                let pairs = code.marks.windows(2);
                ranges.extend(pairs.map(|two| (index, two[0], two[1].1)));
            } else {
                let words = words(elf, item);
                found.extend(words.filter_map(|(at, word)| why.link(&entries, at, word)));
            }
            // Of several references to the same, the first is enough.
            let mut seen = BTreeSet::from([index]);
            found.retain(|link| seen.insert(link.to));
            why.links[index] = found;
        }
        why.walk();
        why.add_ranges(&ranges);
        why.weigh();
        Ok(why)
    }

    /// The item that contains an address.
    pub fn at(&self, address: u32) -> Option<usize> {
        let next = self.items.partition_point(|i| i.address <= address);
        let index = next.checked_sub(1)?;
        let item = &self.items[index];
        (address - item.address < item.size).then_some(index)
    }

    /// `entries` has the start of every function. In assembly, one can be
    /// inside another.
    fn link(&self, entries: &BTreeSet<u32>, at: u32, value: u32) -> Option<Link> {
        // Functions have the Thumb bit set.
        let function = self.at(value & !1).filter(|to| {
            let item = &self.items[*to];
            item.function && value & 1 == 1 && entries.contains(&(value & !1))
        });
        let to = function.or_else(|| self.at(value))?;
        let item = &self.items[to];
        // Of the many numbers that could be a low address, only the start of
        // something with a name is taken for one.
        let start = value == item.address || item.name.starts_with(UNNAMED);
        let right = function.is_some()
            || !item.function && (value >= FIRST_VARIABLE || start && value >= 0x100);
        right.then_some(Link {
            to,
            at,
            range: false,
        })
    }

    /// The vector table, the first function, and the lists of constructors.
    fn find_starts(&self, elf: &Elf) -> Vec<usize> {
        let entry = elf.entry | 1;
        let is_function = |word: u32| {
            let found = self.at(word & !1).map(|i| &self.items[i]);
            word & 1 == 1 && found.is_some_and(|i| i.function && i.address == word & !1)
        };
        let mut places = elf.table_places();
        places.retain(|at| {
            let word = |n: u32| at.checked_add(n).and_then(|at| elf.word(at)).unwrap_or(0);
            *at < 0x2000_0000 && word(0) >= 0x1000_0000 && word(0) % 4 == 0 && is_function(word(4))
        });
        let own = |at: &&u32| elf.word(**at + 4) == Some(entry);
        let table = places.iter().find(own).or(places.first()).copied();
        let lists = elf.start_lists();
        let mut starts: Vec<usize> = Vec::new();
        for address in table.into_iter().chain([entry & !1]) {
            starts.extend(self.at(address));
        }
        for (start, size) in lists {
            let first = self.items.partition_point(|i| i.address < start);
            let inside = |i: &&Item| i.address - start < size;
            starts.extend(first..first + self.items[first..].iter().take_while(inside).count());
        }
        let asked = |i: &usize| ASKED_FOR.contains(&self.items[*i].name.as_str());
        starts.extend((0..self.items.len()).filter(asked));
        let mut seen = BTreeSet::new();
        starts.retain(|index| seen.insert(*index));
        starts
    }

    /// Finds the shortest way to everything that was not reached yet.
    fn walk(&mut self) {
        let mut queue: VecDeque<usize> = VecDeque::new();
        for start in self.starts.clone() {
            if !std::mem::replace(&mut self.reached[start], true) {
                queue.push_back(start);
            }
        }
        // A second walk goes on from where the first one ended.
        if queue.is_empty() {
            queue.extend((0..self.items.len()).filter(|i| self.reached[*i]));
        }
        while let Some(index) = queue.pop_front() {
            for link in &self.links[index] {
                if !std::mem::replace(&mut self.reached[link.to], true) {
                    self.before[link.to] = Some(User {
                        item: index,
                        at: link.at,
                        range: link.range,
                    });
                    queue.push_back(link.to);
                }
            }
        }
    }

    /// Startup code goes through lists whose ends are marks of the linker
    /// script. That counts only for what nothing else refers to.
    fn add_ranges(&mut self, ranges: &[(usize, (u32, u32), u32)]) {
        let mut taken = self.reached.clone();
        let mut left = 4 * MOST;
        for (index, (at, start), end) in ranges {
            let first = self.items.partition_point(|i| i.address < *start);
            for to in first..self.items.len() {
                left = left.saturating_sub(1);
                if self.items[to].address >= *end || left == 0 {
                    break;
                }
                if to != *index && !std::mem::replace(&mut taken[to], true) {
                    self.links[*index].push(Link {
                        to,
                        at: *at,
                        range: true,
                    });
                }
            }
        }
        self.walk();
    }

    /// Adds up what each item alone keeps, from the tree of dominators
    /// (Cooper, Harvey and Kennedy).
    fn weigh(&mut self) {
        let root = self.items.len();
        let next = |node: usize, n: usize| match node == root {
            true => self.starts.get(n).copied(),
            false => self.links[node].get(n).map(|link| link.to),
        };
        let mut order = Vec::new();
        let mut seen = vec![false; root + 1];
        let mut stack = vec![(root, 0)];
        seen[root] = true;
        while let Some((node, n)) = stack.last_mut() {
            match next(*node, *n) {
                Some(to) => {
                    *n += 1;
                    if !std::mem::replace(&mut seen[to], true) {
                        stack.push((to, 0));
                    }
                }
                None => {
                    order.push(*node);
                    stack.pop();
                }
            }
        }
        // The root has the highest number.
        let mut number = vec![0usize; root + 1];
        for (n, node) in order.iter().enumerate() {
            number[*node] = n;
        }
        let mut users: Vec<Vec<usize>> = vec![Vec::new(); order.len()];
        for node in &order {
            let mut n = 0;
            while let Some(to) = next(*node, n) {
                users[number[to]].push(number[*node]);
                n += 1;
            }
        }
        const NONE: usize = usize::MAX;
        let top = order.len() - 1;
        let mut above = vec![NONE; order.len()];
        above[top] = top;
        let mut changed = true;
        while std::mem::take(&mut changed) {
            for node in (0..top).rev() {
                let known = users[node].iter().copied().filter(|u| above[*u] != NONE);
                let common = known.reduce(|mut a, mut b| {
                    while a != b {
                        while a < b {
                            a = above[a];
                        }
                        while b < a {
                            b = above[b];
                        }
                    }
                    a
                });
                let common = common.unwrap_or(NONE);
                if above[node] != common {
                    above[node] = common;
                    changed = true;
                }
            }
        }
        let own = |node: &usize| self.items.get(*node).map_or([0; 2], |i| [i.flash, i.ram]);
        let mut sums: Vec<[u64; 2]> = order.iter().map(own).collect();
        for node in 0..top {
            let sum = sums[node];
            if let Some(over) = sums.get_mut(above[node]) {
                over[0] += sum[0];
                over[1] += sum[1];
            }
        }
        for (sum, node) in sums.iter().zip(&order) {
            if let Some(item) = self.items.get_mut(*node) {
                item.with_all = *sum;
            }
        }
    }

    /// Why an item without a user is there.
    pub fn start(&self, item: usize) -> &'static str {
        match ASKED_FOR.contains(&self.items[item].name.as_str()) {
            true => "kept by the option -u",
            false => "start of the program",
        }
    }

    pub fn is_reached(&self, item: usize) -> bool {
        self.reached[item]
    }

    /// From a start of the program to this item. The place is where the one
    /// before refers to it. Empty if nothing leads there.
    pub fn path(&self, item: usize) -> Vec<(usize, Option<User>)> {
        let mut path = Vec::new();
        let mut next = self.reached[item].then_some(item);
        while let Some(item) = next {
            path.push((item, self.before[item]));
            next = self.before[item].map(|user| user.item);
        }
        path.reverse();
        path
    }

    /// Everything that refers to this item, by address.
    pub fn users(&self, item: usize) -> Vec<User> {
        let all = self.links.iter().enumerate();
        let to = |(index, links): (usize, &Vec<Link>)| {
            let link = links.iter().find(|link| link.to == item)?;
            Some(User {
                item: index,
                at: link.at,
                range: link.range,
            })
        };
        all.filter_map(to).collect()
    }

    /// Those that keep the most flash and RAM.
    pub fn largest(&self, most: usize) -> Vec<usize> {
        let mut all: Vec<usize> = (0..self.items.len())
            .filter(|i| self.reached[*i] && !self.items[*i].name.starts_with(UNNAMED))
            .collect();
        let weight = |i: &usize| self.items[*i].with_all.iter().sum::<u64>();
        all.sort_by_key(|i| (std::cmp::Reverse(weight(i)), *i));
        all.truncate(most);
        all
    }
}

/// Every byte of the sections has one owner, in the order of addresses.
fn items(elf: &Elf, parts: &[Part]) -> Vec<Item> {
    let mut named: BTreeMap<u32, (u32, &str, bool)> = BTreeMap::new();
    let sizes = elf.code_sizes();
    for (address, (size, name)) in &elf.variables {
        named.insert(*address, (*size, name, false));
    }
    for f in elf.functions.iter().rev() {
        let size = sizes.get(&f.address).copied().unwrap_or(f.size);
        named.insert(f.address, (size, &f.name, f.thumb));
    }
    let mut parts: Vec<&Part> = parts.iter().collect();
    parts.sort_by_key(|p| p.address);
    let mut out = Vec::new();
    let mut end = 0u64;
    for part in parts {
        let start = u64::from(part.address).max(end);
        end = end.max(u64::from(part.address) + part.size);
        let mut at = start;
        let mut add = |name: String, from: u64, to: u64, function: bool| {
            if from < to && from <= u64::from(u32::MAX) {
                let of = |there: bool| if there { to - from } else { 0 };
                out.push(Item {
                    name,
                    address: from as u32,
                    size: (to - from) as u32,
                    function,
                    flash: of(part.flash),
                    ram: of(part.ram),
                    with_all: [0; 2],
                });
            }
        };
        let without = || format!("{UNNAMED} {}", part.name);
        let inside = u32::try_from(start).ok().into_iter();
        for (address, (size, name, function)) in inside.flat_map(|s| named.range(s..)) {
            let address = u64::from(*address);
            if address >= end {
                break;
            }
            let stop = (address + u64::from(*size)).min(end);
            // Where names overlap, the first one counts.
            if address < at || stop <= at {
                continue;
            }
            add(without(), at, address, false);
            add((*name).to_owned(), address, stop, *function);
            at = stop;
        }
        add(without(), at, end, false);
    }
    out
}

/// The aligned words of a variable that has contents.
fn words<'a>(elf: &'a Elf, item: &Item) -> impl Iterator<Item = (u32, u32)> + 'a {
    let first = item.address.checked_next_multiple_of(4);
    let first = first.filter(|_| item.flash > 0).into_iter();
    let end = item.address.saturating_add(item.size);
    let places = first.flat_map(move |first| (first..end).step_by(4));
    places.filter_map(|at| Some((at, elf.word(at)?)))
}

/// Libraries often come without the names of their tables, and texts never
/// have one. Each address that is used starts another.
fn split(elf: &Elf, whole: Vec<Item>, code: &[Code]) -> Vec<Item> {
    let mut used: BTreeSet<u32> = BTreeSet::new();
    let mut add = |value: u32| {
        let at = whole.partition_point(|i| i.address <= value);
        let item = at.checked_sub(1).map(|at| &whole[at]);
        let inside = |i: &Item| !i.function && value - i.address < i.size;
        if value >= 0x100
            && used.len() < MOST
            && item.is_some_and(|i| inside(i) && i.name.starts_with(UNNAMED))
        {
            used.insert(value);
        }
    };
    let code = code.iter().flat_map(|c| c.addresses.iter().chain(&c.marks));
    code.for_each(|(_, value)| add(*value));
    for item in whole.iter().filter(|i| !i.function) {
        words(elf, item).for_each(|(_, value)| add(value));
    }
    let mut out = Vec::with_capacity(whole.len() + used.len());
    for item in whole {
        let end = item.address.saturating_add(item.size);
        let first = item.address;
        let inner = used.range(first..end).copied().filter(|at| *at > first);
        let mut starts: Vec<u32> = std::iter::once(first).chain(inner).collect();
        starts.push(end);
        for two in starts.windows(2) {
            let size = two[1] - two[0];
            out.push(Item {
                address: two[0],
                size,
                flash: if item.flash > 0 { size.into() } else { 0 },
                ram: if item.ram > 0 { size.into() } else { 0 },
                ..item.clone()
            });
        }
    }
    out
}

/// What the instructions of a function refer to, each with the address of the
/// instruction.
struct Code {
    addresses: Vec<(u32, u32)>,
    /// Marks of the linker script.
    marks: Vec<(u32, u32)>,
}

fn in_code(elf: &Elf, item: &Item) -> Code {
    let function = Function {
        name: String::new(),
        address: item.address,
        thumb: true,
        size: item.size,
        source: None,
    };
    let code = elf.code(&function).unwrap_or_default();
    let half = |at: usize| {
        let two = code.get(at..at + 2)?;
        Some(u16::from_le_bytes([two[0], two[1]]))
    };
    let mut found = Vec::new();
    let mut low = [0u16; 16];
    let mut at = 0;
    while let Some(first) = half(at) {
        let address = item.address.wrapping_add(at as u32);
        if elf.is_data(address) {
            // The table of a hand-written jump has addresses as well.
            let word = elf.word(address).filter(|w| address % 4 == 0 && w & 1 == 1);
            found.extend(word.map(|word| (address, word)));
            at += 2;
            continue;
        }
        let (length, branch) = decode(address, first, half(at + 2));
        at += length as usize;
        if let Some(Branch::Call(to) | Branch::Jump(to)) = branch {
            found.push((address, to | 1));
            continue;
        }
        let base = address.wrapping_add(4) & !3;
        let load = |place: u32| Some((address, elf.word(place)?));
        if first >> 11 == 0b01001 {
            // ldr r0, [pc, #n]
            found.extend(load(base.wrapping_add(u32::from(first & 0xff) * 4)));
        }
        let Some(second) = half(at.wrapping_sub(2)).filter(|_| length == 4) else {
            continue;
        };
        let register = usize::from(second >> 8 & 15);
        let value = || (first & 15) << 12 | (wide_immediate(first | 0x0200, second) as u16 & 0xfff);
        if first & 0xff7f == 0xf85f {
            // ldr.w r0, [pc, #n], also to jump
            let offset = u32::from(second & 0xfff);
            found.extend(load(match first & 0x80 {
                0 => base.wrapping_sub(offset),
                _ => base.wrapping_add(offset),
            }));
        } else if first & 0xfbf0 == 0xf240 && second & 0x8000 == 0 {
            low[register] = value(); // movw
        } else if first & 0xfbf0 == 0xf2c0 && second & 0x8000 == 0 {
            let high = u32::from(value()) << 16; // movt
            found.push((address, high | u32::from(low[register])));
        } else if first & 0xfbef == 0xf04f && second & 0x8000 == 0 {
            found.push((address, wide_immediate(first, second) as u32)); // mov.w
        }
    }
    let (mut marks, mut rest): (Vec<_>, Vec<_>) = found
        .into_iter()
        .partition(|(_, value)| value & 1 == 0 && elf.labels.contains_key(value));
    marks.sort_by_key(|(_, value)| *value);
    marks.dedup_by_key(|(_, value)| *value);
    // One alone is an address like any other.
    if marks.len() == 1 {
        rest.append(&mut marks);
    }
    Code {
        addresses: rest,
        marks,
    }
}

/// Where a piece is used, for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub item: usize,
    /// Where the one before refers to it, if the firmware says so.
    pub line: Option<Line>,
    /// It is only part of a list that the one before goes through.
    pub range: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub item: usize,
    /// From the start of the program. Empty if nothing leads there.
    pub path: Vec<Step>,
    /// Everything that refers to it, with the line where it does.
    pub users: Vec<Step>,
}

impl Why {
    /// Functions and variables with this name. In C++ this is the long name.
    pub fn find(&self, elf: &Elf, name: &str) -> Vec<usize> {
        let functions = elf.candidates(name).into_iter().map(|f| f.address);
        let same = |found: &str| found == name || puncover_name(found) == name;
        let variables = elf.variables.iter().filter(|(_, (_, n))| same(n));
        let all = functions.chain(variables.map(|(address, _)| *address));
        let found: BTreeSet<usize> = all.filter_map(|address| self.at(address)).collect();
        found.into_iter().collect()
    }

    pub fn reason(&self, elf: &Elf, item: usize) -> Reason {
        let path = self.path(item);
        let users = self.users(item);
        let from = path.iter().map(|(_, user)| user.as_ref());
        let places: Vec<Option<&User>> = from.chain(users.iter().map(Some)).collect();
        // The address of a word in a table has no line.
        let code = |user: &User| self.items[user.item].function.then_some(user.at);
        let addresses: Vec<u32> = places
            .iter()
            .map(|user| user.and_then(code).unwrap_or(0))
            .collect();
        let lines = lines::find(elf, &addresses).into_iter().zip(&addresses);
        let mut lines = lines.map(|(line, address)| line.filter(|_| *address != 0));
        let mut step = |item: usize, range: bool| Step {
            item,
            line: lines.next().flatten(),
            range,
        };
        let path = path
            .iter()
            .map(|(item, user)| step(*item, user.is_some_and(|u| u.range)))
            .collect();
        let users = users.iter().map(|u| step(u.item, u.range)).collect();
        Reason { item, path, users }
    }
}
