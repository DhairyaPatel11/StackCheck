//! What keeps a function in the firmware, and what keeps the most.

use super::html::{bytes, Pages};
use super::pages::text;
use crate::render::{short_path, MEANING, NOTHING};
use crate::why::Step;
use std::fmt::Write;

/// More users than this are only counted.
const MOST_USERS: usize = 12;

const HEAD: &str = "<table>\n<thead><tr><th>Name</th><th>Used at</th><th class=\"n\">Flash that \
    goes with it</th><th class=\"n\">RAM</th></tr></thead>\n<tbody>\n";

impl Pages<'_> {
    fn why_row(&self, step: &Step, place: &str) -> String {
        let Some(item) = self.collector.why.as_ref().map(|w| &w.items[step.item]) else {
            return String::new();
        };
        let place = match (&step.line, step.range) {
            (_, true) => "in a list that the one above goes through".into(),
            (Some(line), _) => {
                let whole = text(&line.to_string());
                format!("<span title=\"{whole}\">{}</span>", text(&short_path(line)))
            }
            _ => place.to_owned(),
        };
        let name = match self.collector.at_address(item.address.into()) {
            Some(id) => format!(
                "<a href=\"{}\">{}</a>",
                self.symbol_url(id),
                text(&self.collector.symbols[id].display_name)
            ),
            None => text(&item.name),
        };
        format!(
            "<tr><td>{name}</td><td>{place}</td><td class=\"n\">{}</td><td class=\"n\">{}</td></tr>\n",
            bytes(item.with_all[0]),
            bytes(item.with_all[1])
        )
    }

    /// On the page of a function.
    pub(super) fn why_part(&self, id: usize) -> String {
        let (Some(why), Some(elf)) = (&self.collector.why, &self.collector.memory) else {
            return String::new();
        };
        let address = u32::try_from(self.collector.symbols[id].address).ok();
        let Some(item) = address.and_then(|a| why.at(a & !1)) else {
            return String::new();
        };
        let reason = why.reason(elf, item);
        let mut out = "<h2>Why it is in the firmware</h2>\n".to_owned();
        if reason.path.is_empty() {
            let _ = writeln!(out, "<p>{}</p>", text(NOTHING));
        } else {
            out += HEAD;
            for (n, step) in reason.path.iter().enumerate() {
                let place = if n == 0 { why.start(step.item) } else { "" };
                out += &self.why_row(step, place);
            }
            let _ = writeln!(out, "</tbody>\n</table>\n<p>{}</p>", text(MEANING));
        }
        let more = reason.users.len();
        if more > 1 || more == 1 && reason.path.is_empty() {
            let _ = writeln!(
                out,
                "<details><summary>Everything that refers to it: {more}</summary>\n{HEAD}"
            );
            for step in reason.users.iter().take(MOST_USERS) {
                out += &self.why_row(step, "");
            }
            out += "</tbody>\n</table>\n";
            if more > MOST_USERS {
                let _ = writeln!(out, "<p>And {} more.</p>", more - MOST_USERS);
            }
            out += "</details>\n";
        }
        out
    }

    /// On the page about sizes.
    pub(super) fn keepers(&self) -> String {
        let Some(why) = &self.collector.why else {
            return String::new();
        };
        let mut out = String::from(
            "<details><summary>What keeps the most in the firmware</summary>\n\
             <p>What would go if nothing used this function any more, with everything that only it \
             needs. The page of each function shows what uses it.</p>\n<table>\n<thead><tr>\
             <th>Name</th><th class=\"n\">Flash that goes with it</th><th class=\"n\">RAM</th>\
             <th class=\"n\">Own flash</th></tr></thead>\n<tbody>\n",
        );
        for index in why.largest(25) {
            let item = &why.items[index];
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td>\
                 <td class=\"n\">{}</td></tr>",
                self.link(&item.name),
                bytes(item.with_all[0]),
                bytes(item.with_all[1]),
                bytes(item.flash)
            );
        }
        out + "</tbody>\n</table>\n</details>\n"
    }
}
