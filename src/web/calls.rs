//! A tree of the calls below a function, with the stack at each step.

use super::html::{bytes, Pages};
use super::pages::text;
use std::collections::BTreeSet;
use std::fmt::Write;

/// More rows than these are not on one page.
const MOST_ROWS: usize = 300;
/// In a folder of saved pages, every function has its tree at the same time.
const MOST_ROWS_SAVED: usize = 80;
/// Browsers stop nesting elements at some depth.
const MOST_DEPTH: usize = 60;

struct Tree {
    out: String,
    rows: usize,
    most: usize,
    /// Each function is opened only once, so the tree ends.
    opened: BTreeSet<usize>,
    deepest: BTreeSet<usize>,
    uncertain: BTreeSet<usize>,
}

impl Pages<'_> {
    /// Empty if the function calls nothing.
    pub(super) fn call_tree(&self, id: usize) -> String {
        if self.collector.symbols[id].callees.is_empty() {
            return String::new();
        }
        let mut tree = Tree {
            out: "<h2>All calls below</h2>\n<p>In bytes. The deepest calls come first and are open. \
                  <b>So far</b> is the stack from here down to that function, <b>with calls</b> what \
                  it needs with everything below it. &ge; marks a lower limit.</p>\n\
                  <div class=\"tree calls\">\n<div class=\"leaf head\"><span class=\"what\">Function</span> \
                  <span class=\"n\">Own</span> <span class=\"n\">So far</span> \
                  <span class=\"n\">With calls</span></div>\n"
                .into(),
            rows: 0,
            most: if self.saved {
                MOST_ROWS_SAVED
            } else {
                MOST_ROWS
            },
            opened: BTreeSet::new(),
            deepest: self.collector.callee_path(id).into_iter().collect(),
            uncertain: self.collector.uncertain(),
        };
        self.call(id, 0, 0, &mut tree);
        tree.out + "</div>\n"
    }

    fn call(&self, id: usize, depth: usize, above: u64, tree: &mut Tree) {
        let symbol = &self.collector.symbols[id];
        tree.rows += 1;
        let so_far = above.saturating_add(symbol.stack_size.unwrap_or(0));
        let has_calls = !symbol.callees.is_empty();
        let full = tree.rows >= tree.most || depth >= MOST_DEPTH;
        let opens = has_calls && !full && tree.opened.insert(id);
        let mut notes = Vec::new();
        if symbol.calls_itself || !symbol.cycle.is_empty() {
            notes.push("recursion, counted once");
        }
        if symbol.performs_indirect_call {
            notes.push("also calls through a pointer");
        }
        if symbol.stack_qualifiers == "dynamic" {
            notes.push("no fixed size");
        }
        if has_calls && !opens {
            notes.push(match tree.opened.contains(&id) {
                true => "its calls are shown above",
                false => "open it to see its calls",
            });
        }
        let notes: String = notes
            .iter()
            .map(|note| format!(" <span class=\"tag\">{note}</span>"))
            .collect();
        let row = format!(
            "<span class=\"what\" style=\"--in:{depth}\"><a href=\"{}\">{}</a>{notes}</span> \
             <span class=\"n\">{}</span> <span class=\"n\">{}</span> <span class=\"n\">{}{}</span>",
            self.symbol_url(id),
            text(&symbol.display_name),
            symbol.stack_size.map_or("?".into(), bytes),
            bytes(so_far),
            if tree.uncertain.contains(&id) {
                "&ge; "
            } else {
                ""
            },
            bytes(symbol.deepest_callee.0),
        );
        if !opens {
            let _ = writeln!(tree.out, "<div class=\"leaf\">{row}</div>");
            return;
        }
        let open = if tree.deepest.contains(&id) {
            " open"
        } else {
            ""
        };
        let _ = writeln!(tree.out, "<details{open}><summary>{row}</summary>");
        let mut callees = symbol.callees.clone();
        callees.sort_by_key(|to| {
            std::cmp::Reverse((self.collector.symbols[*to].deepest_callee.0, *to))
        });
        for (done, to) in callees.iter().enumerate() {
            if tree.rows >= tree.most {
                let _ = writeln!(
                    tree.out,
                    "<div class=\"leaf\"><span class=\"what\" style=\"--in:{}\">{} more, not shown \
                     here</span></div>",
                    depth + 1,
                    callees.len() - done
                );
                break;
            }
            self.call(*to, depth + 1, so_far, tree);
        }
        tree.out += "</details>\n";
    }
}
