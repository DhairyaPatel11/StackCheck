//! A page that 0.8.0 does not have: the interrupt handlers and the main stack.

use super::html::{escape, Pages};
use crate::interrupts::{self, Options};
use crate::mcu::show;
use crate::render::{clean, priority};
use crate::verify::{Issue, Status};
use std::fmt::Write;

fn label(issues: &[Issue]) -> String {
    let status = issues.first().map_or(Status::Ok, |i| i.status);
    let kind = if status == Status::Ok {
        "success"
    } else {
        "danger"
    };
    format!(
        "<span class=\"label label-{kind}\">{}</span>",
        status.code()
    )
}

/// Issues first, then what limits the analysis.
fn details(issues: &[Issue], notes: &[String]) -> String {
    let text = |text: &str| escape(&clean(text));
    let issues = issues
        .iter()
        .map(|i| format!("<div>{}</div>", text(&i.message)));
    let notes = notes
        .iter()
        .map(|n| format!("<div class=\"secondary\">{}</div>", text(n)));
    issues.chain(notes).collect()
}

impl Pages<'_> {
    /// `bits`: how many priority bits the chip has, if the user chose.
    pub fn interrupts(&self, bits: Option<&str>) -> String {
        let title = "Interrupts";
        let Some(elf) = &self.collector.memory else {
            let text = "<p>This page needs unstripped firmware for a 32-bit ARM processor.</p>";
            return self.page(title, text);
        };
        let bits = bits.and_then(|b| b.parse().ok());
        let options = Options {
            priority_bits: bits.filter(|b| (1..=8).contains(b)),
            ..Options::default()
        };
        let usage = self.collector.usage.as_ref();
        let found = match interrupts::check(elf, usage, &options) {
            Ok(found) => found,
            Err(error) => {
                let text = escape(&clean(&error.to_string()));
                let text = format!("<div class=\"alert alert-warning\">Not checked: {text}</div>");
                return self.page(title, &text);
            }
        };
        let mut out = String::from("<h2>Interrupt handlers</h2>\n");
        if let Some(limit) = found.limit {
            let _ = writeln!(
                out,
                "<p>Handlers that call FreeRTOS need priority <b>{}</b> or a larger number.</p>",
                found.level(limit)
            );
        }
        if found.priority_bits.is_none() || options.priority_bits.is_some() {
            out += "<p>The firmware does not show how many priority bits the chip has. Show levels for \
                    <a href=\"?bits=4\">4 bits (STM32)</a>, <a href=\"?bits=3\">3 bits</a>, \
                    <a href=\"?bits=2\">2 bits</a>, or the \
                    <a href=\"/interrupts/\">register values</a>.</p>\n";
        }
        out += "<table class=\"handlers table table-bordered table-hover table-condensed\">\n\
                <thead><tr><th>Handler</th> <th>Interrupt</th> <th>Priority</th> \
                <th class=\"col_size\">Stack</th> <th width=\"100%\">Result</th></tr></thead>\n<tbody>\n";
        // The most urgent first, as the processor sees them.
        let mut rows: Vec<&interrupts::Row> = found.rows.iter().collect();
        let value = |row: &interrupts::Row| row.priority.value();
        rows.sort_by_key(|row| (value(row).is_none(), value(row)));
        let mut limit = found.limit.filter(|_| found.freertos);
        for row in rows {
            let below = value(row).is_none() || value(row) >= limit;
            if let Some(from) = limit.filter(|_| below) {
                let _ = writeln!(
                    out,
                    "<tr class=\"divider\"><td colspan=\"5\">From priority {} on, FreeRTOS may be \
                     used with functions that end in FromISR</td></tr>",
                    found.level(from)
                );
                limit = None;
            }
            let name = escape(&clean(&row.handler));
            let id = self.collector.at_address(u64::from(row.address));
            let name = id.map_or(name.clone(), |id| {
                format!("<a href=\"{}\">{name}</a>", self.symbol_url(id))
            });
            let _ = writeln!(
                out,
                "<tr><td>{name}</td> <td><nobr>{}</nobr></td> <td><nobr>{}</nobr></td> \
                 <td class=\"col_size\"><nobr>{}</nobr></td> <td style=\"overflow-wrap: anywhere\">{}{}</td></tr>",
                escape(&row.interrupt),
                escape(&priority(&found, row)),
                row.needs.map_or("?".into(), show),
                label(&row.issues),
                details(&row.issues, &row.notes)
            );
        }
        out += "</tbody>\n</table>\n";

        let stack = &found.stack;
        let _ = writeln!(
            out,
            "<h2>Main stack {}</h2>\n<p>Interrupts share this stack with the start code. When each \
             one interrupts the one before, it needs up to <b>{}</b>{}.</p>\n{}\n\
             <table class=\"table table-bordered table-condensed\">\n<tbody>",
            label(&stack.issues),
            show(stack.needs),
            stack.size.map_or(String::new(), |size| format!(
                " of <b>{}</b> ({})",
                show(size),
                escape(&clean(&stack.origin))
            )),
            details(&stack.issues, &stack.notes)
        );
        for (name, bytes) in stack.parts() {
            let _ = writeln!(
                out,
                "<tr><td width=\"100%\">{}</td> <td class=\"col_size\"><nobr>{}</nobr></td></tr>",
                escape(&clean(&name)),
                show(bytes)
            );
        }
        out += "</tbody>\n</table>\n\
                <p class=\"secondary\">The same check on the command line, with options for what cannot \
                be read from the firmware: <code>stackcheck interrupts</code></p>\n";
        self.page(title, &out)
    }
}
