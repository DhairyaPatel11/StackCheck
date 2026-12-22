//! Independent lower-bound estimate of stack depth below a function.
//!
//! Direct calls are decoded from the machine code, and frames come from `.su`
//! files. Everything unknown (indirect calls, assembly, ARM-mode code) counts
//! as zero, so the result can be too small but should not be too large.

use crate::elf::{Elf, Function};
use crate::graph::components;
use crate::su::StackUsage;
use std::collections::{BTreeSet, HashMap, HashSet};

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
    /// Contains `blx <register>`: a call through a function pointer.
    indirect: bool,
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
}

/// What the static analysis cannot bound below a function.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Limits {
    pub indirect: BTreeSet<String>,
    pub recursive: BTreeSet<String>,
}

impl<'a> CallGraph<'a> {
    pub fn new(elf: &'a Elf, usage: &StackUsage) -> Self {
        let mut nodes: HashMap<u32, Node<'a>> = HashMap::new();
        for function in &elf.functions {
            // `.su` sizes leave out saved arguments, so the code can prove more.
            let frame = usage
                .frame(function)
                .map(|size| size.max(entry_growth(elf, function)));
            match nodes.get_mut(&function.address) {
                // Aliases share code; keep whichever name has a known frame.
                Some(node) if node.frame == 0 && frame.is_some() => {
                    node.name = &function.name;
                    node.frame = frame.unwrap_or(0);
                }
                Some(_) => {}
                None => {
                    let (branches, indirect) = scan(elf, function);
                    nodes.insert(
                        function.address,
                        Node {
                            name: &function.name,
                            frame: frame.unwrap_or(0),
                            branches,
                            indirect,
                        },
                    );
                }
            }
        }
        let mut recursive = HashSet::new();
        for address in nodes.keys().copied().collect::<Vec<_>>() {
            if nodes[&address].branches.contains(&Branch::Call(address)) {
                recursive.insert(address);
            }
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
            }
        }
        recursive.extend(call_cycles(&nodes));
        Self { nodes, recursive }
    }

    /// Function-pointer calls and recursion reachable from `start`.
    pub fn limits(&self, start: u32) -> Limits {
        let mut limits = Limits::default();
        let mut seen = HashSet::from([start]);
        let mut queue = vec![start];
        while let Some(address) = queue.pop() {
            let Some(node) = self.nodes.get(&address) else {
                continue;
            };
            if node.indirect {
                limits.indirect.insert(node.name.to_owned());
            }
            if self.recursive.contains(&address) {
                limits.recursive.insert(node.name.to_owned());
            }
            queue.extend(node.targets().filter(|to| seen.insert(*to)));
        }
        limits
    }

    /// Deepest known stack use from `start` downwards. Recursion is cut, not
    /// multiplied. Iterative, because call chains come from an untrusted file.
    pub fn depth(&self, start: u32) -> Option<Depth> {
        self.nodes.get(&start)?;
        let mut best: HashMap<u32, (u64, Option<u32>)> = HashMap::new();
        let mut open = std::collections::HashSet::from([start]);
        let mut stack = vec![(start, 0usize)];
        while let Some((address, next)) = stack.last_mut() {
            let node = &self.nodes[address];
            if let Some(Branch::Call(to) | Branch::Jump(to)) = node.branches.get(*next) {
                *next += 1;
                if !best.contains_key(to) && open.insert(*to) {
                    stack.push((*to, 0));
                }
                continue;
            }
            let mut result = (node.frame, None);
            for branch in &node.branches {
                let (to, base) = match branch {
                    Branch::Call(to) => (to, node.frame),
                    Branch::Jump(to) => (to, 0),
                };
                if let Some((below, _)) = best.get(to) {
                    if base.saturating_add(*below) > result.0 {
                        result = (base.saturating_add(*below), Some(*to));
                    }
                }
            }
            open.remove(address);
            best.insert(*address, result);
            stack.pop();
        }
        let mut path = Vec::new();
        let mut at = Some(start);
        while let Some(address) = at {
            path.push(self.nodes[&address].name.to_owned());
            at = best[&address].1;
        }
        Some(Depth {
            bytes: best[&start].0,
            path,
        })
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

/// The constant of `sub.w` (encoded) or `subw` (plain 12 bits).
fn wide_immediate(first: u16, second: u16) -> u64 {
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

/// Direct branches in a function, and whether it calls through a pointer.
fn scan(elf: &Elf, function: &Function) -> (Vec<Branch>, bool) {
    let Some(code) = elf.code(function).filter(|_| function.thumb) else {
        return (Vec::new(), false);
    };
    let half = |at: usize| {
        code.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let mut found = Vec::new();
    let mut indirect = false;
    let mut at = 0usize;
    while let Some(first) = half(at) {
        let address = function.address.wrapping_add(at as u32);
        if elf.is_data(address) {
            at += 2;
            continue;
        }
        let (length, branch) = decode(address, first, half(at + 2));
        found.extend(branch);
        indirect |= first & 0xff87 == 0x4780;
        at += length as usize;
    }
    (found, indirect)
}
