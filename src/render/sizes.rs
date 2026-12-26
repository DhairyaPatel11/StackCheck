//! `stackcheck sizes`: the tree of folders, files and names.

use super::{cell, clean, Format};
use crate::json::{document, object, Value};
use crate::sizes::Node;
use std::fmt::Write as _;

fn bytes_of(size: u64) -> String {
    format!("{size} B")
}

/// Of smaller rows, only the sum is shown: 1/100 of the flash and of the RAM.
const PART: u64 = 100;

fn json(node: &Node) -> Value {
    let children: Vec<Value> = node.children.iter().map(json).collect();
    object([
        ("name", node.name.clone().into()),
        ("flash", node.flash.into()),
        ("ram", node.ram.into()),
        ("children", children.into()),
    ])
}

/// The same tree with its small rows added up. The sums stay right.
fn short(node: &Node, whole: &Node) -> Vec<Node> {
    let (large, small): (Vec<&Node>, Vec<&Node>) = node
        .children
        .iter()
        .partition(|n| n.flash * PART >= whole.flash.max(1) || n.ram * PART >= whole.ram.max(1));
    // A row for the rest of a file without a large function helps nobody.
    if large.is_empty() && !std::ptr::eq(node, whole) {
        return Vec::new();
    }
    let mut out: Vec<Node> = large
        .into_iter()
        .map(|n| Node {
            children: short(n, whole),
            name: n.name.clone(),
            ..*n
        })
        .collect();
    if !small.is_empty() {
        out.push(Node {
            name: format!("{} smaller", small.len()),
            flash: small.iter().map(|n| n.flash).sum(),
            ram: small.iter().map(|n| n.ram).sum(),
            children: Vec::new(),
        });
    }
    out
}

fn rows(nodes: &[Node], depth: usize, row: &mut dyn FnMut(usize, &Node)) {
    for node in nodes {
        row(depth, node);
        rows(&node.children, depth + 1, row);
    }
}

/// For AI agents: only what is large.
pub fn large(tree: &Node) -> Value {
    json(&Node {
        name: "All".into(),
        children: short(tree, tree),
        ..*tree
    })
}

pub fn sizes(tree: &Node, all: bool, format: Format) -> String {
    let mut out = String::new();
    let shown = match all {
        true => tree.children.clone(),
        false => short(tree, tree),
    };
    match format {
        Format::Json => return document(json(tree)),
        Format::Markdown => {
            out += "### StackCheck: sizes\n\n| Flash | RAM | Where |\n|--:|--:|---|\n";
            rows(&shown, 0, &mut |depth, node| {
                let space = "&nbsp;&nbsp;".repeat(depth);
                let _ = writeln!(
                    out,
                    "| {} | {} | {space}{} |",
                    node.flash,
                    node.ram,
                    cell(&node.name)
                );
            });
            let _ = writeln!(out, "| **{}** | **{}** | **All** |", tree.flash, tree.ram);
        }
        Format::Text | Format::Github => {
            let _ = writeln!(out, "{:>11} {:>11}", "Flash", "RAM");
            rows(&shown, 0, &mut |depth, node| {
                let _ = writeln!(
                    out,
                    "{:>11} {:>11}  {}{}",
                    bytes_of(node.flash),
                    bytes_of(node.ram),
                    "  ".repeat(depth),
                    clean(&node.name)
                );
            });
            let _ = writeln!(
                out,
                "{:>11} {:>11}  All",
                bytes_of(tree.flash),
                bytes_of(tree.ram)
            );
        }
    }
    out
}
