//! Every function with the stack it needs together with everything it calls.

use crate::calls::{CallGraph, Limits};
use crate::elf::Elf;
use crate::pointers::{self, Given};
use crate::su::StackUsage;
use crate::{err, Result};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub function: String,
    pub address: u32,
    /// Its own frame.
    pub own: u64,
    /// With the deepest calls below it.
    pub bytes: u64,
    /// Functions on the deepest path, starting with this one.
    pub path: Vec<String>,
    /// What could not be counted. If there is any, `bytes` is a minimum.
    pub limits: Limits,
}

#[derive(Debug, Default)]
pub struct Deepest {
    /// Deepest first.
    pub rows: Vec<Row>,
    /// How many functions the firmware has.
    pub all: usize,
    /// How many of them have a stack use that is only a minimum.
    pub open: usize,
}

/// The `most` functions that need the most stack.
pub fn find(
    elf: &Elf,
    usage: Option<&StackUsage>,
    calls: &[Given],
    most: usize,
) -> Result<Deepest> {
    let nothing = StackUsage::default();
    let mut graph = CallGraph::with_estimates(elf, usage.unwrap_or(&nothing));
    pointers::find(elf, calls)?.connect(&mut graph, &BTreeSet::new());
    let names: BTreeMap<u32, &str> = elf
        .functions
        .iter()
        .rev()
        .map(|f| (f.address, f.name.as_str()))
        .collect();
    let Some(depths) = graph.depths() else {
        return err("too many functions call each other in circles to compare them all");
    };
    let mut order: Vec<(u32, u64, bool)> = depths;
    order.sort_by_key(|(at, bytes, _)| (Reverse(*bytes), names.get(at), *at));
    let open = order.iter().filter(|(.., closed)| !closed).count();
    let all = order.len();
    let rows = order.into_iter().take(most).filter_map(|(address, ..)| {
        let depth = graph.depth(address)?;
        Some(Row {
            function: graph.name(address)?.to_owned(),
            address,
            own: graph.frame(address),
            bytes: depth.bytes,
            path: depth.path,
            limits: graph.limits(address),
        })
    });
    Ok(Deepest {
        rows: rows.collect(),
        all,
        open,
    })
}
