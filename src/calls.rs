//! Independent lower-bound estimate of stack depth below a function.
//!
//! Direct calls are decoded from the machine code, and frames come from `.su`
//! files. Everything unknown (indirect calls, assembly, ARM-mode code) counts
//! as zero, so the result can be too small but should not be too large.

use crate::elf::{Elf, Function};
use crate::su::StackUsage;
use std::collections::HashMap;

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
}

pub struct CallGraph<'a> {
    nodes: HashMap<u32, Node<'a>>,
}

impl<'a> CallGraph<'a> {
    pub fn new(elf: &'a Elf, usage: &StackUsage) -> Self {
        let mut nodes: HashMap<u32, Node<'a>> = HashMap::new();
        for function in &elf.functions {
            let frame = usage.frame(function);
            match nodes.get_mut(&function.address) {
                // Aliases share code; keep whichever name has a known frame.
                Some(node) if node.frame == 0 && frame.is_some() => {
                    node.name = &function.name;
                    node.frame = frame.unwrap_or(0);
                }
                Some(_) => {}
                None => {
                    nodes.insert(
                        function.address,
                        Node {
                            name: &function.name,
                            frame: frame.unwrap_or(0),
                            branches: branches(elf, function),
                        },
                    );
                }
            }
        }
        for address in nodes.keys().copied().collect::<Vec<_>>() {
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
        Self { nodes }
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

fn branches(elf: &Elf, function: &Function) -> Vec<Branch> {
    let Some(code) = elf.code(function).filter(|_| function.thumb) else {
        return Vec::new();
    };
    let half = |at: usize| {
        code.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let mut found = Vec::new();
    let mut at = 0usize;
    while let Some(first) = half(at) {
        let address = function.address.wrapping_add(at as u32);
        if elf.is_data(address) {
            at += 2;
            continue;
        }
        let (length, branch) = decode(address, first, half(at + 2));
        found.extend(branch);
        at += length as usize;
    }
    found
}
