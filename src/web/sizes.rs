//! The page about where the flash and the RAM went.

use super::html::{bytes, Pages};
use super::pages::{share, text};
use crate::mcu::show;
use crate::sizes::{Node, UNKNOWN, UNNAMED};
use std::fmt::Write;

/// Boxes with less than this part of the picture (1/300) are drawn together.
const SMALL: u64 = 300;

/// Position and size in thousandths of a percent.
#[derive(Clone, Copy)]
struct Area {
    left: u64,
    top: u64,
    width: u64,
    height: u64,
}

const WHOLE: u64 = 100_000;

/// Splits the area so that each one gets its share, along the longer side.
fn place<'a>(all: &[(&'a Node, u64)], area: Area, out: &mut Vec<(&'a Node, u64, Area)>) {
    if let [(node, size)] = all {
        out.push((node, *size, area));
        return;
    }
    let sum: u64 = all.iter().map(|(_, size)| size).sum();
    if sum == 0 {
        return;
    }
    let mut first = 0;
    let mut count = 0;
    for (_, size) in &all[..all.len() - 1] {
        if count > 0 && first + size / 2 > sum / 2 {
            break;
        }
        first += size;
        count += 1;
    }
    let part = |length: u64| (u128::from(length) * u128::from(first) / u128::from(sum)) as u64;
    // The picture is about 2.4 times as wide as it is high.
    let (mut a, mut b) = (area, area);
    if area.width * 12 >= area.height * 5 {
        a.width = part(area.width);
        b.left += a.width;
        b.width -= a.width;
    } else {
        a.height = part(area.height);
        b.top += a.height;
        b.height -= a.height;
    }
    place(&all[..count], a, out);
    place(&all[count..], b, out);
}

fn picture(tree: &Node, size: fn(&Node) -> u64) -> String {
    let whole = size(tree);
    let mut out = String::from("<div class=\"boxes\">\n");
    let area = Area {
        left: 0,
        top: 0,
        width: WHOLE,
        height: WHOLE,
    };
    let mut open = vec![(tree, String::new(), area)];
    while let Some((node, path, area)) = open.pop() {
        let mut inside: Vec<(&Node, u64)> = Vec::new();
        let mut small = 0;
        for child in &node.children {
            match size(child) {
                0 => {}
                n if n * SMALL < whole => small += n,
                n => inside.push((child, n)),
            }
        }
        let rest = Node {
            name: "smaller ones".into(),
            flash: small,
            ram: small,
            ..Node::default()
        };
        inside.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        if small > 0 {
            inside.push((&rest, small));
        }
        let mut placed = Vec::new();
        if !inside.is_empty() {
            place(&inside, area, &mut placed);
        }
        for (child, bytes, area) in placed {
            let path = match path.is_empty() {
                true => child.name.clone(),
                false => format!("{path}/{}", child.name),
            };
            // Down to files; what is in them is in the table.
            let folder =
                child.name != UNKNOWN && child.children.iter().any(|c| !c.children.is_empty());
            if folder && bytes * SMALL >= whole {
                if let Some(real) = node.children.iter().find(|n| std::ptr::eq(*n, child)) {
                    open.push((real, path, area));
                    continue;
                }
            }
            // A name that does not fit is only in the tooltip.
            let letters = child.name.chars().count() as u64;
            let fits = area.width >= 1300 * letters.min(12) + 1500 && area.height >= 8000;
            let label = if fits {
                text(&child.name)
            } else {
                String::new()
            };
            let class = if path.starts_with(UNNAMED) {
                " class=\"plain\""
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "<div{class} style=\"left:{};top:{};width:{};height:{}\" title=\"{}: {}\">{}</div>",
                share(area.left, WHOLE),
                share(area.top, WHOLE),
                share(area.width, WHOLE),
                share(area.height, WHOLE),
                text(&path),
                show(bytes),
                label
            );
        }
    }
    out + "</div>\n"
}

fn row(node: &Node, whole: &Node) -> String {
    let bar = |class: &str, part: u64, whole: u64| match part {
        0 => "<span class=\"bar\"></span>".to_owned(),
        _ => format!(
            "<span class=\"bar\"><i class=\"{class}\" style=\"width:{}\"></i></span>",
            share(part, whole)
        ),
    };
    format!(
        "<span class=\"n\">{}</span> <span class=\"n\">{}</span> {} {}",
        bytes(node.flash),
        bytes(node.ram),
        bar("c-code", node.flash, whole.flash),
        bar("c-bss", node.ram, whole.ram)
    )
}

impl Pages<'_> {
    fn branch(&self, node: &Node, whole: &Node, depth: usize, out: &mut String) {
        if node.children.is_empty() {
            let _ = writeln!(
                out,
                "<div class=\"leaf\"><span class=\"what\" style=\"--in:{depth}\">{}</span> {}</div>",
                self.link(&node.name),
                row(node, whole)
            );
            return;
        }
        // Folders are open while they are a large part of the whole.
        let folder = node.children.iter().any(|c| !c.children.is_empty());
        let large = node.flash * 10 >= whole.flash.max(1) || node.ram * 10 >= whole.ram.max(1);
        let open = if folder && large && depth < 4 {
            " open"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "<details{open}><summary><span class=\"what\" style=\"--in:{depth}\">{}</span> {}</summary>",
            text(&node.name),
            row(node, whole)
        );
        for child in &node.children {
            self.branch(child, whole, depth + 1, out);
        }
        *out += "</details>\n";
    }

    pub fn size_page(&self) -> String {
        let Some(tree) = &self.collector.tree else {
            return self.page("Size", "<p>Not known for this firmware.</p>\n");
        };
        let mut out = format!(
            "<p>Every byte is counted once: the {} of flash and {} of RAM are what the \
             firmware needs. Variables with start values are in both. \
             Point at a box to see its name and size, or look in the table below.</p>\n",
            show(tree.flash),
            show(tree.ram)
        );
        out += "<div class=\"two even\">\n<section>\n<h2>Flash</h2>\n";
        out += &picture(tree, |n| n.flash);
        out += "</section>\n<section>\n<h2>RAM</h2>\n";
        out += &picture(tree, |n| n.ram);
        out += "</section>\n</div>\n";
        out += &self.keepers();
        out += "<h2>Folders, files and names</h2>\n<div class=\"tree\">\n\
                <div class=\"leaf head\"><span class=\"what\">Where</span> <span class=\"n\">Flash</span> \
                <span class=\"n\">RAM</span> <span>Part of the flash</span> <span>Part of the RAM</span></div>\n";
        for child in &tree.children {
            self.branch(child, tree, 0, &mut out);
        }
        out += "</div>\n<p>Constants such as texts often have no name of their own, and are listed by \
                section. A source file is known only for code that was built with <code>-g</code>.</p>\n";
        self.page("Size", &out)
    }
}
