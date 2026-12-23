//! Independent lower-bound estimate of stack depth below a function.
//!
//! Direct calls are decoded from the machine code, and frames come from `.su`
//! files. Everything unknown (indirect calls, assembly, ARM-mode code) counts
//! as zero, so the result can be too small but should not be too large.

use crate::circles::{self, Circle};
use crate::elf::{Elf, Function};
use crate::graph::components;
use crate::su::StackUsage;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Branch {
    /// `bl`: the caller's frame stays on the stack.
    Call(u32),
    /// `b` to another function: the caller's frame is already gone.
    Jump(u32),
}

/// Decodes one Thumb instruction; returns its length and any direct branch.
pub fn decode(address: u32, first: u16, second: Option<u16>) -> (u32, Option<Branch>) {
    let (h1, pc) = (u32::from(first), address.wrapping_add(4));
    if h1 >> 11 < 0b11101 {
        let jump = (h1 >> 11 == 0b11100)
            .then(|| Branch::Jump(pc.wrapping_add(sign_extend((h1 & 0x7ff) << 1, 12))));
        return (2, jump);
    }
    let Some(h2) = second.map(u32::from) else {
        return (4, None);
    };
    if h1 >> 11 != 0b11110 || h2 & 0x8000 == 0 {
        return (4, None);
    }
    let (s, j1, j2) = (h1 >> 10 & 1, h2 >> 13 & 1, h2 >> 11 & 1);
    let low = (h2 & 0x7ff) << 1;
    if h2 & 0x1000 != 0 {
        let (i1, i2) = (1 ^ j1 ^ s, 1 ^ j2 ^ s);
        let offset = s << 24 | i1 << 23 | i2 << 22 | (h1 & 0x3ff) << 12 | low;
        let target = pc.wrapping_add(sign_extend(offset, 25));
        let call = h2 & 0x4000 != 0;
        return (
            4,
            Some(if call {
                Branch::Call(target)
            } else {
                Branch::Jump(target)
            }),
        );
    }
    // Conditional b.w; condition codes 14 and 15 encode other instructions.
    if h2 & 0x4000 == 0 && h1 >> 6 & 0xf < 14 {
        let offset = s << 20 | j2 << 19 | j1 << 18 | (h1 & 0x3f) << 12 | low;
        return (
            4,
            Some(Branch::Jump(pc.wrapping_add(sign_extend(offset, 21)))),
        );
    }
    (4, None)
}

fn sign_extend(value: u32, bits: u32) -> u32 {
    let shift = 32 - bits;
    ((value << shift) as i32 >> shift) as u32
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Depth {
    pub bytes: u64,
    /// Functions on the deepest path, starting with the one asked about.
    pub path: Vec<String>,
}

struct Node<'a> {
    name: &'a str,
    frame: u64,
    branches: Vec<Branch>,
    /// Calls or leaves through a function pointer.
    indirect: bool,
    /// How many different sizes the `.su` files give for this name.
    sizes: usize,
    unbounded: bool,
    /// The machine code could be decoded.
    readable: bool,
    /// Calls code that no function symbol covers.
    unnamed: Vec<u32>,
}

impl Node<'_> {
    fn targets(&self) -> impl Iterator<Item = u32> + '_ {
        self.branches
            .iter()
            .map(|(Branch::Call(to) | Branch::Jump(to))| *to)
    }
}

/// Functions in a cycle that contains at least one real call. A cycle made
/// only of tail jumps reuses the same stack, so it does not count.
fn call_cycles(nodes: &HashMap<u32, Node<'_>>) -> HashSet<u32> {
    let addresses: Vec<u32> = nodes.keys().copied().collect();
    let group = components(&addresses, |address| {
        nodes[&address].targets().collect::<Vec<_>>()
    });
    let growing: HashSet<u32> = nodes
        .iter()
        .flat_map(|(from, node)| node.branches.iter().map(move |b| (from, b)))
        .filter_map(|(from, branch)| match branch {
            Branch::Call(to) if group[from] == group[to] => Some(group[from]),
            _ => None,
        })
        .collect();
    group
        .into_iter()
        .filter(|(_, root)| growing.contains(root))
        .map(|(address, _)| address)
        .collect()
}

pub struct CallGraph<'a> {
    nodes: HashMap<u32, Node<'a>>,
    recursive: HashSet<u32>,
    /// Functions that call themselves directly.
    itself: HashSet<u32>,
    /// Circles whose stack is known, and which one a function is in.
    circles: Vec<Circle>,
    circle_of: HashMap<u32, usize>,
    /// Calls that go through a pointer, from and to.
    pointed: HashSet<(u32, u32)>,
}

/// What the static analysis cannot bound below a function.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Limits {
    pub indirect: BTreeSet<String>,
    pub recursive: BTreeSet<String>,
    /// Frames of variable size.
    pub unbounded: BTreeSet<String>,
    /// Functions without a `.su` line, and calls to unnamed code.
    pub unknown: BTreeSet<String>,
    /// Calls in these were not decoded.
    pub unread: BTreeSet<String>,
    /// Several `.su` sizes fit, and the smallest is used.
    pub unsure: BTreeSet<String>,
}

impl Limits {
    /// Whether `depth` is the real maximum and not only a minimum.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl<'a> CallGraph<'a> {
    pub fn new(elf: &'a Elf, usage: &StackUsage) -> Self {
        Self::build(elf, usage, false)
    }

    /// The same, but a function without a `.su` line counts with everything
    /// that its machine code puts on the stack. That can be too much, but not
    /// too little.
    pub fn with_estimates(elf: &'a Elf, usage: &StackUsage) -> Self {
        Self::build(elf, usage, true)
    }

    fn build(elf: &'a Elf, usage: &StackUsage, estimate: bool) -> Self {
        let mut nodes: HashMap<u32, Node<'a>> = HashMap::new();
        let measured = if estimate {
            elf.code_sizes()
        } else {
            Default::default()
        };
        for original in &elf.functions {
            let mut sized = original.clone();
            if let Some(size) = measured.get(&original.address).filter(|_| sized.size == 0) {
                sized.size = *size;
            }
            let function = &sized;
            // `.su` sizes leave out saved arguments, so the code can prove more.
            let frame = usage
                .frame(function)
                .map(|size| size.max(entry_growth(elf, function)));
            let sizes = usage.sizes(function, &[]).len();
            let (frame, sizes) = match frame {
                None if estimate => match all_growth(elf, function) {
                    Some(size) => (Some(size), 1),
                    None => (None, 0),
                },
                // Of several sizes, only the largest is safe.
                Some(size) if estimate && sizes > 1 => {
                    let largest = usage.sizes(function, &[]).into_iter().max();
                    (largest.map(|n| n.max(size) + alignment(elf, function)), 1)
                }
                // GCC says 0 for functions that are written in assembly.
                Some(0) if estimate => (all_growth(elf, function), sizes),
                Some(size) if estimate => (Some(size + alignment(elf, function)), sizes),
                known => (known, sizes),
            };
            match nodes.get_mut(&function.address) {
                // Aliases share code; keep whichever name has a known frame.
                Some(node) if node.frame == 0 && frame.is_some() => {
                    node.name = &original.name;
                    node.frame = frame.unwrap_or(0);
                    node.sizes = sizes;
                    node.unbounded = usage.is_unbounded(function);
                }
                Some(_) => {}
                None => {
                    let (branches, through_pointer) = scan(elf, function);
                    let readable = function.thumb && elf.code(function).is_some();
                    nodes.insert(
                        function.address,
                        Node {
                            name: &original.name,
                            frame: frame.unwrap_or(0),
                            branches,
                            indirect: !through_pointer.is_empty(),
                            sizes,
                            unbounded: usage.is_unbounded(function),
                            readable: readable && function.size > 0,
                            unnamed: Vec::new(),
                        },
                    );
                }
            }
        }
        let ends: HashMap<u32, u32> = elf
            .functions
            .iter()
            .map(|f| {
                let size = measured.get(&f.address).copied().unwrap_or(f.size);
                (f.address, f.address.saturating_add(size.max(f.size)))
            })
            .collect();
        let mut recursive = HashSet::new();
        for address in nodes.keys().copied().collect::<Vec<_>>() {
            if nodes[&address].branches.contains(&Branch::Call(address)) {
                recursive.insert(address);
            }
            let end = ends.get(&address).copied().unwrap_or(address);
            let unnamed = nodes[&address]
                .targets()
                .filter(|to| !nodes.contains_key(to) && !(address..end).contains(to))
                .collect();
            let kept = nodes[&address]
                .branches
                .iter()
                .copied()
                .filter(|(Branch::Call(to) | Branch::Jump(to))| {
                    *to != address && nodes.contains_key(to)
                })
                .collect();
            if let Some(node) = nodes.get_mut(&address) {
                node.branches = kept;
                node.unnamed = unnamed;
            }
        }
        let itself = recursive.clone();
        recursive.extend(call_cycles(&nodes));
        Self {
            nodes,
            recursive,
            itself,
            circles: Vec::new(),
            circle_of: HashMap::new(),
            pointed: HashSet::new(),
        }
    }

    /// Adds a call through a pointer. The end of a function may be a jump.
    pub fn add(&mut self, from: u32, to: u32, jump: bool) {
        let branch = if jump {
            Branch::Jump(to)
        } else {
            Branch::Call(to)
        };
        let known = self.nodes.contains_key(&to);
        let Some(node) = self.nodes.get_mut(&from) else {
            return;
        };
        if !known {
            node.unnamed.push(to);
        } else if to == from {
            self.recursive.insert(from);
            self.itself.insert(from);
        } else if !node.branches.contains(&branch) {
            if !node.targets().any(|direct| direct == to) {
                self.pointed.insert((from, to));
            }
            node.branches.push(branch);
        }
    }

    /// All calls through pointers in this function are known.
    pub fn settle(&mut self, address: u32) {
        if let Some(node) = self.nodes.get_mut(&address) {
            node.indirect = false;
        }
    }

    /// To be called after the last `add`.
    pub fn find_recursion(&mut self) {
        self.recursive.extend(call_cycles(&self.nodes));
    }

    /// Uses limits for how many calls of a function can be open at once. To be
    /// called last. Returns the functions with a limit that call themselves
    /// also through others that need one, with those others.
    pub fn bound(&mut self, limits: &BTreeMap<u32, u64>) -> Vec<(u32, BTreeSet<u32>)> {
        let mut open = Vec::new();
        let addresses: Vec<u32> = self.nodes.keys().copied().collect();
        let group = components(&addresses, |address| {
            self.nodes[&address].targets().collect::<Vec<_>>()
        });
        let mut groups: BTreeMap<u32, u32> = BTreeMap::new();
        for address in limits.keys().filter(|a| self.recursive.contains(a)) {
            groups.entry(group[address]).or_insert(*address);
        }
        for (root, first) in groups {
            let members = self.nodes.iter().filter(|(at, _)| group[at] == root);
            let member = |(at, node): (&u32, &'_ Node<'a>)| {
                let itself = self.itself.contains(at);
                (*at, node.frame, itself, node.branches.clone())
            };
            let members: Vec<_> = members.map(member).collect();
            let members = members.iter().map(|(at, frame, itself, branches)| {
                let member = circles::Member {
                    frame: *frame,
                    branches,
                    itself: *itself,
                };
                (*at, member)
            });
            let members: BTreeMap<u32, _> = members.collect();
            match circles::count(&members, limits) {
                Ok(circle) => {
                    for at in members.keys() {
                        self.recursive.remove(at);
                        self.circle_of.insert(*at, self.circles.len());
                    }
                    self.circles.push(circle);
                }
                Err(others) => open.push((first, others)),
            }
        }
        open
    }

    /// Names of the functions whose recursion `depth` counts in full.
    pub fn bounded(&self) -> BTreeSet<String> {
        let names = self.circle_of.keys().map(|at| self.nodes[at].name);
        names.map(str::to_owned).collect()
    }

    /// What `address` needs without the functions of `step`.
    fn own(&self, address: u32) -> u64 {
        match self.circle_of.get(&address) {
            Some(circle) => self.circles[*circle].own[&address],
            None => self.nodes[&address].frame,
        }
    }

    /// The function called at this place in the list, and the bytes that are in
    /// use then. A circle that is counted is one step.
    fn step(&self, address: u32, index: usize) -> Option<(u32, u64)> {
        if let Some(circle) = self.circle_of.get(&address) {
            let (to, free) = self.circles[*circle].exits.get(index)?;
            return Some((*to, self.own(address).saturating_sub(*free)));
        }
        let node = &self.nodes[&address];
        node.branches.get(index).map(|branch| match branch {
            Branch::Call(to) => (*to, node.frame),
            Branch::Jump(to) => (*to, 0),
        })
    }

    fn steps(&self, address: u32) -> impl Iterator<Item = (u32, u64)> + '_ {
        (0..).map_while(move |index| self.step(address, index))
    }

    /// Whether `from` calls `to` only through a pointer.
    pub fn is_pointed(&self, from: u32, to: u32) -> bool {
        self.pointed.contains(&(from, to))
    }

    /// The functions that `address` calls or jumps to, by address.
    pub fn callees(&self, address: u32) -> Vec<u32> {
        let node = self.nodes.get(&address);
        node.map_or(Vec::new(), |n| n.targets().collect())
    }

    /// Everything reachable from `start` that `depth` cannot fully count.
    pub fn limits(&self, start: u32) -> Limits {
        let mut limits = Limits::default();
        let mut seen = HashSet::from([start]);
        let mut queue = vec![start];
        while let Some(address) = queue.pop() {
            let Some(node) = self.nodes.get(&address) else {
                continue;
            };
            let note = |set: &mut BTreeSet<String>, found: bool| {
                if found {
                    set.insert(node.name.to_owned());
                }
            };
            note(&mut limits.indirect, node.indirect);
            note(&mut limits.unbounded, node.unbounded);
            note(&mut limits.unknown, node.sizes == 0);
            note(&mut limits.unread, !node.readable);
            note(&mut limits.unsure, node.sizes > 1);
            for to in &node.unnamed {
                let place = format!("code at 0x{to:X} called by {}", node.name);
                limits.unknown.insert(place);
            }
            if self.recursive.contains(&address) {
                limits.recursive.insert(node.name.to_owned());
            }
            queue.extend(node.targets().filter(|to| seen.insert(*to)));
        }
        limits
    }

    /// Every function called from `start`, and whether that is all of them.
    pub fn reachable(&self, start: u32) -> (HashSet<u32>, bool) {
        let mut closed = true;
        let mut seen = HashSet::from([start]);
        let mut queue = vec![start];
        while let Some(address) = queue.pop() {
            let Some(node) = self.nodes.get(&address) else {
                closed = false;
                continue;
            };
            closed &= !node.indirect && node.readable && node.unnamed.is_empty();
            queue.extend(node.targets().filter(|to| seen.insert(*to)));
        }
        (seen, closed)
    }

    /// The function's own frame, if anything says how large it is.
    pub fn known_frame(&self, address: u32) -> Option<u64> {
        let node = self.nodes.get(&address)?;
        (node.sizes > 0).then_some(node.frame)
    }

    /// Whether it is part of a circle of calls.
    pub fn calls_itself(&self, address: u32) -> bool {
        self.recursive.contains(&address)
    }

    pub fn name(&self, address: u32) -> Option<&str> {
        self.nodes.get(&address).map(|node| node.name)
    }

    /// The function's own frame, 0 if it is not known.
    pub fn frame(&self, address: u32) -> u64 {
        self.nodes.get(&address).map_or(0, |node| node.frame)
    }

    /// The same bytes as `depth` for every function, and whether `limits` is
    /// empty. `None` if recursion makes that too much work.
    pub fn depths(&self) -> Option<Vec<(u32, u64, bool)>> {
        const MOST_WORK: usize = 50_000_000;
        let mut callers: HashMap<u32, Vec<u32>> = HashMap::new();
        for (from, node) in &self.nodes {
            for to in node.targets() {
                callers.entry(to).or_default().push(*from);
            }
        }
        // Everything that leads to one of these.
        let above = |mut queue: Vec<u32>| {
            let mut seen: HashSet<u32> = queue.iter().copied().collect();
            while let Some(at) = queue.pop() {
                let next = callers.get(&at).into_iter().flatten();
                queue.extend(next.filter(|from| seen.insert(**from)));
            }
            seen
        };
        let limited = self.nodes.iter().filter(|(address, node)| {
            node.indirect
                || node.unbounded
                || node.sizes != 1
                || !node.readable
                || !node.unnamed.is_empty()
                || self.recursive.contains(address)
        });
        let limited = above(limited.map(|(address, _)| *address).collect());
        // What is below a circle depends on where it is entered.
        let addresses: Vec<u32> = self.nodes.keys().copied().collect();
        let group = components(&addresses, |address| {
            self.steps(address).map(|(to, _)| to).collect::<Vec<_>>()
        });
        let mut members: HashMap<_, usize> = HashMap::new();
        for root in group.values() {
            *members.entry(*root).or_default() += 1;
        }
        let circles = group.iter().filter(|(_, root)| members[*root] > 1);
        let circular = above(circles.map(|(address, _)| *address).collect());
        let mut shared = HashMap::new();
        let mut work = 0usize;
        let mut all = Vec::with_capacity(addresses.len());
        for address in addresses {
            let bytes = if circular.contains(&address) {
                let mut own = HashMap::new();
                self.explore(address, &mut own);
                work += own.len();
                if work > MOST_WORK {
                    return None;
                }
                own[&address].0
            } else {
                if !shared.contains_key(&address) {
                    self.explore(address, &mut shared);
                }
                shared[&address].0
            };
            all.push((address, bytes, !limited.contains(&address)));
        }
        Some(all)
    }

    /// Deepest known stack use from `start` downwards. Recursion is cut, not
    /// multiplied, except with `bound`.
    pub fn depth(&self, start: u32) -> Option<Depth> {
        self.nodes.get(&start)?;
        let mut best = HashMap::new();
        self.explore(start, &mut best);
        let mut path = Vec::new();
        let mut at = Some(start);
        while let Some(address) = at {
            let name = |at: &u32| self.nodes[at].name.to_owned();
            match self.circle_of.get(&address) {
                Some(circle) => {
                    let names = self.circles[*circle].path(address).into_iter();
                    path.extend(names.map(|(at, times)| match times {
                        1 => name(&at),
                        _ => format!("{} (up to {times} times)", name(&at)),
                    }));
                }
                None => path.push(name(&address)),
            }
            at = best[&address].1;
        }
        Some(Depth {
            bytes: best[&start].0,
            path,
        })
    }

    /// Adds `start` and everything below it to `best`, each with its bytes and
    /// the next function on its deepest path. Iterative, because call chains
    /// come from an untrusted file.
    fn explore(&self, start: u32, best: &mut HashMap<u32, (u64, Option<u32>)>) {
        let mut open = std::collections::HashSet::from([start]);
        let mut stack = vec![(start, 0usize)];
        while let Some((address, next)) = stack.last_mut() {
            if let Some((to, _)) = self.step(*address, *next) {
                *next += 1;
                if !best.contains_key(&to) && open.insert(to) {
                    stack.push((to, 0));
                }
                continue;
            }
            let mut result = (self.own(*address), None);
            for (to, base) in self.steps(*address) {
                if let Some((below, _)) = best.get(&to) {
                    if base.saturating_add(*below) > result.0 {
                        result = (base.saturating_add(*below), Some(to));
                    }
                }
            }
            open.remove(address);
            best.insert(*address, result);
            stack.pop();
        }
    }
}

/// Bytes that the first instructions of a function certainly put on the stack.
/// Stops at the first instruction that is not known to be harmless.
fn entry_growth(elf: &Elf, function: &Function) -> u64 {
    let Some(code) = elf.code(function).filter(|_| function.thumb) else {
        return 0;
    };
    let mut halves = code
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]));
    let mut bytes = 0;
    while let Some(first) = halves.next() {
        bytes += match first {
            // push {...}
            0xb400..=0xb5ff => 4 * u64::from((first & 0x1ff).count_ones()),
            // sub sp, #n
            0xb080..=0xb0ff => 4 * u64::from(first & 0x7f),
            // Moves, shifts and arithmetic on r0 to r7, loads, stores, and
            // `add r0, sp, #n`: none can write sp.
            0x0000..=0x43ff | 0x4800..=0x9fff | 0xa800..=0xafff => 0,
            // stmdb sp!, {...}
            0xe92d => match halves.next() {
                Some(list) => 4 * u64::from(list.count_ones()),
                None => break,
            },
            // sub.w sp, sp, #n and subw sp, sp, #n
            0xf1ad | 0xf5ad | 0xf2ad | 0xf6ad => match halves.next() {
                Some(second) if second & 0x8f00 == 0x0d00 => wide_immediate(first, second),
                _ => break,
            },
            _ => break,
        };
    }
    bytes
}

/// GCC starts functions marked `interrupt` with `mov r0, sp`,
/// `bic.w r1, r0, #7` and `mov sp, r1`, with other instructions in between.
/// That can take one word, which `.su` files leave out.
fn alignment(elf: &Elf, function: &Function) -> u64 {
    let code = elf.code(function).filter(|_| function.thumb);
    let halves = code.unwrap_or_default().chunks_exact(2).take(16);
    let halves: Vec<u16> = halves.map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let rounds = halves.windows(2).position(|two| two == [0xf020, 0x0107]);
    let set = halves.iter().position(|half| *half == 0x468d);
    match (halves.first(), rounds, set) {
        (Some(0x4668), Some(rounds), Some(set)) if rounds < set => 4,
        _ => 0,
    }
}

/// Bytes that all instructions of a function together put on the stack, or
/// `None` if one moves the stack pointer by an amount that is not known.
fn all_growth(elf: &Elf, function: &Function) -> Option<u64> {
    let whole = function.thumb && function.size > 0;
    let code = elf.code(function).filter(|_| whole)?;
    let half = |at: usize| {
        let pair = code.get(at..at + 2)?;
        Some(u16::from_le_bytes([pair[0], pair[1]]))
    };
    let mut at = 0usize;
    let mut bytes = alignment(elf, function);
    // These put the old stack pointer back at the end.
    let aligned = bytes > 0;
    while let Some(first) = half(at) {
        let address = function.address.wrapping_add(at as u32);
        if elf.is_data(address) {
            at += 2;
            continue;
        }
        let (length, _) = decode(address, first, half(at + 2));
        at += length as usize;
        if length == 2 {
            bytes += match first {
                0xb400..=0xb5ff => 4 * u64::from((first & 0x1ff).count_ones()),
                0xb080..=0xb0ff => 4 * u64::from(first & 0x7f),
                // add sp, rN and mov sp, rN. Going back to a frame pointer
                // frees memory, but other values are not known.
                _ if first & 0xff87 == 0x4485 => return None,
                _ if first & 0xff87 == 0x4685 && first >> 3 & 15 != 7 && !aligned => return None,
                _ => 0,
            };
            continue;
        }
        let second = half(at - 2)?;
        let (base, to) = (first & 15, second >> 8 & 15);
        bytes += match first {
            0xe92d => 4 * u64::from(second.count_ones()),
            0xf1ad | 0xf5ad | 0xf2ad | 0xf6ad if second & 0x8f00 == 0x0d00 => {
                wide_immediate(first, second)
            }
            // str and strd with the address written back: `[sp, #-n]!`
            _ if base == 13 && first & 0xff90 == 0xf800 && second & 0x0f00 == 0x0d00 => {
                u64::from(second & 0xff)
            }
            _ if base == 13 && first & 0xfff0 == 0xe960 => 4 * u64::from(second & 0xff),
            // vpush
            _ if first & 0xffbf == 0xed2d && matches!(second >> 8 & 15, 9..=11) => {
                4 * u64::from(second & 0xff)
            }
            // add.w and addw only free memory.
            0xf10d | 0xf50d | 0xf20d | 0xf60d => 0,
            // Other arithmetic that writes the stack pointer
            _ if first & 0xf800 == 0xf000 && second & 0x8000 == 0 && to == 13 => return None,
            _ if first & 0xfe00 == 0xea00 && to == 13 => return None,
            _ => 0,
        };
    }
    Some(bytes)
}

/// The constant of `sub.w` (encoded) or `subw` (plain 12 bits).
pub(crate) fn wide_immediate(first: u16, second: u16) -> u64 {
    let (first, second) = (u32::from(first), u32::from(second));
    let low = second & 0xff;
    let value = (first >> 10 & 1) << 11 | (second >> 12 & 7) << 8 | low;
    if first & 0x0200 != 0 {
        return u64::from(value);
    }
    u64::from(match value >> 8 {
        0 => low,
        1 => low << 16 | low,
        2 => low << 24 | low << 8,
        3 => low << 24 | low << 16 | low << 8 | low,
        _ => (0x80 | low & 0x7f).rotate_right(value >> 7),
    })
}

/// Destination of `ldr.w pc, [pc, #n]`.
pub(crate) fn long_jump(elf: &Elf, address: u32, first: u16, second: u16) -> Option<u32> {
    let base = address.checked_add(4)? & !3;
    let offset = u32::from(second & 0xfff);
    let at = if first & 0x80 != 0 {
        base.checked_add(offset)?
    } else {
        base.checked_sub(offset)?
    };
    elf.word(at).map(|word| word & !1)
}

/// Address of every instruction that goes through a pointer, and whether it
/// leaves the function for good.
pub fn pointer_sites(elf: &Elf, function: &Function) -> Vec<(u32, bool)> {
    scan(elf, function).1
}

/// Direct branches in a function, and its calls through pointers.
fn scan(elf: &Elf, function: &Function) -> (Vec<Branch>, Vec<(u32, bool)>) {
    let Some(code) = elf.code(function).filter(|_| function.thumb) else {
        return (Vec::new(), Vec::new());
    };
    let half = |at: usize| {
        code.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let mut found = Vec::new();
    let mut indirect = Vec::new();
    // Low registers whose value was just popped: `pop {r3}; bx r3` returns.
    let mut popped = 0u16;
    let mut at = 0usize;
    while let Some(first) = half(at) {
        let address = function.address.wrapping_add(at as u32);
        if elf.is_data(address) {
            at += 2;
            continue;
        }
        let (length, branch) = decode(address, first, half(at + 2));
        found.extend(branch);
        let register = first >> 3 & 15;
        // blx, blxns, bx and bxns
        if first & 0xff83 == 0x4780 {
            indirect.push((address, false));
        } else if first & 0xff83 == 0x4700
            && register != 14
            && (register > 7 || popped >> register & 1 == 0)
        {
            indirect.push((address, true));
        }
        popped = match first {
            0xbc00..=0xbdff => popped | first & 0xff,
            // add sp, #n
            0xb000..=0xb07f => popped,
            _ => 0,
        };
        // ldr.w pc, [...]
        if let Some(second) = half(at + 2).filter(|h| first & 0xff70 == 0xf850 && h >> 12 == 15) {
            match first & 15 {
                // From the stack: a return
                13 => {}
                // A long jump that the linker inserted
                15 => match long_jump(elf, address, first, second) {
                    Some(to) => found.push(Branch::Jump(to)),
                    None => indirect.push((address, true)),
                },
                // `[r0, r2, lsl #2]` is a jump table of a switch.
                _ if first & 0x80 == 0 && second & 0x0fc0 == 0 => {}
                _ => indirect.push((address, true)),
            }
        }
        at += length as usize;
    }
    (found, indirect)
}
