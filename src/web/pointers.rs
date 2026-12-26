//! A page that 0.8.0 does not have: where calls through function pointers lead.

use super::html::{escape, Pages};
use crate::mcu::show;
use crate::pointers::{self, Target};
use crate::render::clean;
use std::fmt::Write;

impl Pages<'_> {
    pub fn pointers(&self) -> String {
        let title = "Pointers";
        let Some(elf) = &self.collector.memory else {
            let text = "<p>This page needs unstripped firmware for a 32-bit ARM processor.</p>";
            return self.page(title, text);
        };
        let found = match pointers::list(elf, self.collector.usage.as_ref(), &[]) {
            Ok(found) => found,
            Err(error) => {
                let text = escape(&clean(&error.to_string()));
                let text = format!("<div class=\"alert alert-warning\">Not checked: {text}</div>");
                return self.page(title, &text);
            }
        };
        let link = |address: u32, name: &str| {
            let name = escape(&clean(name));
            let id = self.collector.at_address(u64::from(address));
            id.map_or(name.clone(), |id| {
                format!("<a href=\"{}\">{name}</a>", self.symbol_url(id))
            })
        };
        let targets = |all: &[Target]| -> String {
            let one = |t: &Target| {
                format!(
                    "<div>{} <span class=\"secondary\">{}</span></div>",
                    link(t.address, &t.name),
                    show(t.bytes)
                )
            };
            all.iter().map(one).collect()
        };
        let mut out = String::from(
            "<h2>Calls through function pointers</h2>\n\
             <p><b>KNOWN</b>: these are all targets. <b>PARTLY</b>: these are stored there, but \
             other code may store more. <b>OPEN</b>: the source must tell. The checks of tasks and \
             interrupts count all targets shown here.</p>\n\
             <table class=\"table table-bordered table-hover table-condensed\">\n\
             <thead><tr><th>Caller</th> <th>Calls</th> <th>Result</th> <th>Pointer from</th> \
             <th>Leads to, with stack</th></tr></thead>\n<tbody>\n",
        );
        for row in &found.calls {
            let kind = match row.code() {
                "KNOWN" => "success",
                "PARTLY" => "warning",
                _ => "default",
            };
            let _ = writeln!(
                out,
                "<tr><td style=\"overflow-wrap: anywhere\">{}</td> <td>{}</td> \
                 <td><span class=\"label label-{kind}\">{}</span></td> \
                 <td style=\"overflow-wrap: anywhere\">{}</td> <td>{}</td></tr>",
                link(row.function, &row.caller),
                row.addresses.len(),
                row.code(),
                escape(&clean(&row.origin)),
                targets(&row.targets)
            );
        }
        out += "</tbody>\n</table>\n";
        if found.calls.is_empty() {
            out = "<p>This firmware makes no calls through function pointers.</p>".into();
        }
        if !found.candidates.is_empty() {
            let _ = writeln!(
                out,
                "<h2>Where the others may lead</h2>\n\
                 <p>The firmware uses the address of these functions.</p>\n{}",
                targets(&found.candidates)
            );
        }
        self.page(title, &out)
    }
}
