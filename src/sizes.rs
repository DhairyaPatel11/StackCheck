//! Where all the flash and RAM went, as a tree of folders, files and names.
//! Every byte is counted once, so the sum is what the firmware needs.

use crate::elf::{puncover_name, Elf};
use crate::mcu::{self, Part};
use crate::{lines, units};
use std::collections::BTreeMap;

pub const UNKNOWN: &str = "Source file not known";
pub const UNNAMED: &str = "Without a name";
pub const GAPS: &str = "Gaps between sections";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub flash: u64,
    pub ram: u64,
    /// The largest first.
    pub children: Vec<Node>,
}

type Sizes = [u64; 2];
type Leaves = BTreeMap<Vec<String>, Sizes>;

/// The whole firmware.
pub fn tree(elf: &Elf) -> Node {
    let need = mcu::need(elf);
    let names = names(elf);
    let mut leaves = Leaves::new();
    let mut known: Sizes = [0; 2];
    for memory in [0, 1] {
        let mut parts: Vec<(u32, &Part)> = need
            .parts
            .iter()
            .filter(|p| [p.flash, p.ram][memory])
            .map(|p| ([p.stored_at, p.address][memory], p))
            .collect();
        parts.sort_by_key(|(start, part)| (*start, part.size));
        let mut end = 0u64;
        for (start, part) in parts {
            // Sections that overlap occupy the memory once.
            let hidden = end.saturating_sub(start.into()).min(part.size);
            end = end.max(u64::from(start) + part.size);
            known[memory] += part.size - hidden;
            share(part, hidden, &names, &mut |path, size| {
                leaves.entry(path).or_default()[memory] += size;
            });
        }
    }
    let gaps = [
        need.flash.saturating_sub(known[0]),
        need.ram.saturating_sub(known[1]),
    ];
    if gaps != [0; 2] {
        leaves.insert(vec![GAPS.into()], gaps);
    }
    let all: Vec<(&[String], Sizes)> = leaves.iter().map(|(p, s)| (&p[..], *s)).collect();
    Node {
        name: String::new(),
        flash: need.flash,
        ram: need.ram,
        children: children(&all),
    }
}

/// Address, size and path of everything with a name, in order.
fn names(elf: &Elf) -> Vec<(u32, u32, Vec<String>)> {
    let files = units::files(elf);
    let code = elf.code_sizes();
    let mut all: BTreeMap<u32, (u32, &str, Option<&str>)> = BTreeMap::new();
    for function in &elf.functions {
        let size = code
            .get(&function.address)
            .copied()
            .unwrap_or(function.size);
        let source = function.source.as_deref();
        all.entry(function.address)
            .or_insert((size, &function.name, source));
    }
    for (address, (size, name)) in &elf.variables {
        all.entry(*address).or_insert((*size, name, None));
    }
    all.retain(|_, (size, ..)| *size > 0);
    // Assembly has lines, but its functions are not described.
    let open = || {
        all.keys()
            .filter(|a| !files.contains_key(a) && code.contains_key(a))
    };
    let addresses: Vec<u32> = open().copied().collect();
    let lines = lines::find(elf, &addresses);
    let lines: BTreeMap<u32, String> = addresses
        .into_iter()
        .zip(lines)
        .filter_map(|(at, line)| Some((at, line?.file)))
        .filter(|(_, file)| file.len() < 600)
        .map(|(at, file)| (at, file.replace('\\', "/")))
        .collect();
    all.into_iter()
        .map(|(address, (size, name, source))| {
            let mut path = match files.get(&address).or_else(|| lines.get(&address)) {
                Some(file) => split(file),
                None => std::iter::once(UNKNOWN.to_owned())
                    .chain(source.map(str::to_owned))
                    .collect(),
            };
            path.push(puncover_name(name).to_owned());
            (address, size, path)
        })
        .collect()
}

/// Real paths are not deeper; the last folders say the most.
const DEEPEST: usize = 40;

/// Folders and file, without `.` and `..`.
fn split(file: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (n, part) in file.split('/').enumerate() {
        match part {
            "" if n == 0 => out.push("/".into()),
            "" | "." => {}
            ".." if out.last().is_some_and(|last| last != "..") => {
                out.pop();
            }
            _ => out.push(part.to_owned()),
        }
    }
    out.split_off(out.len().saturating_sub(DEEPEST))
}

/// Gives every byte of the section after the first `hidden` to one owner.
fn share(
    part: &Part,
    hidden: u64,
    names: &[(u32, u32, Vec<String>)],
    add: &mut dyn FnMut(Vec<String>, u64),
) {
    let start = u64::from(part.address);
    let end = start + part.size;
    let mut at = start + hidden;
    let mut unnamed = 0;
    let from = names.partition_point(|(address, ..)| u64::from(*address) < start);
    for (address, size, path) in &names[from..] {
        let address = u64::from(*address);
        if address >= end {
            break;
        }
        // Where names overlap, the first one counts.
        let stop = (address + u64::from(*size)).min(end);
        if stop <= at {
            continue;
        }
        unnamed += address.saturating_sub(at);
        add(path.clone(), stop - address.max(at));
        at = stop;
    }
    unnamed += end.saturating_sub(at);
    if unnamed > 0 {
        add(vec![UNNAMED.into(), part.name.clone()], unnamed);
    }
}

/// `all` is sorted, and every path in it has at least one step.
fn children(all: &[(&[String], Sizes)]) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::new();
    for group in all.chunk_by(|a, b| a.0[0] == b.0[0]) {
        let sum = |memory: usize| group.iter().map(|(_, sizes)| sizes[memory]).sum();
        let below: Vec<_> = group.iter().filter(|(path, _)| path.len() > 1).collect();
        let below: Vec<_> = below
            .into_iter()
            .map(|(path, sizes)| (&path[1..], *sizes))
            .collect();
        let mut node = Node {
            name: group[0].0[0].clone(),
            flash: sum(0),
            ram: sum(1),
            children: children(&below),
        };
        // A folder that only has another one shares a row with it.
        if let [only] = &node.children[..] {
            if !only.children.is_empty() && node.name != UNKNOWN {
                let mut only = node.children.remove(0);
                only.name = format!("{}/{}", node.name.trim_end_matches('/'), only.name);
                node = only;
            }
        }
        out.push(node);
    }
    out.sort_by(|a, b| (b.flash + b.ram, &a.name).cmp(&(a.flash + a.ram, &b.name)));
    out
}
