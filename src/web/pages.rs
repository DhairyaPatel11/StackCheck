//! Pages that 0.8.0 does not have: the overview, the problems, the stacks,
//! where everything lies in memory, and the search.

use super::html::{bytes, escape, Pages, Sort};
use super::memory::Choice;
use crate::crash::stack::Chain;
use crate::crash::{self, Crash};
use crate::folder::Checked;
use crate::mcu::{self, percent, show, Mcu, Need, Part, Verdict};
use crate::render::clean;
use crate::verify::{Issue, Status};
use crate::{dma, explain, heap};
use std::collections::BTreeMap;
use std::fmt::Write;

/// Sections further apart than this are in different memories.
const APART: u64 = 1 << 20;
/// Rows of the search.
const MOST: usize = 300;
/// Requests to the heap that are listed.
const REQUESTS: usize = 200;

pub(super) fn text(text: &str) -> String {
    escape(&clean(text))
}

fn exact(value: u64) -> String {
    format!("<span title=\"{}\">{} B</span>", show(value), bytes(value))
}

/// The class and name of what a section holds.
fn kind(part: &Part) -> (&'static str, &'static str) {
    let name = part.name.to_lowercase();
    let code = ["text", "vector", "init", "code", "glue", "fini"];
    match (part.flash, part.ram) {
        (_, true) if name.contains("stack") || name.contains("heap") => {
            ("c-stack", "stack and heap")
        }
        (true, true) => ("c-data", "variables with start values"),
        (false, _) => ("c-bss", "variables that start at zero"),
        (true, false) if code.iter().any(|c| name.contains(c)) => ("c-code", "code"),
        (true, false) => ("c-const", "constants"),
    }
}

/// Whether this result says that something could not be read.
fn is_open(status: Status) -> bool {
    matches!(
        status,
        Status::UnresolvedTask
            | Status::MissingSymbol
            | Status::MissingReport
            | Status::Ambiguous
            | Status::UnverifiedName
            | Status::UnknownFrame
            | Status::UnboundedFrame
            | Status::AmbiguousFrame
            | Status::Unbounded
            | Status::UnknownPriority
            | Status::UnknownBuffer
            | Status::UnknownStack
    )
}

pub(super) fn mark(status: Status) -> String {
    let (class, word) = match status {
        Status::Ok => ("good", "OK"),
        other if is_open(other) => ("open", other.code()),
        other => ("bad", other.code()),
    };
    format!("<span class=\"is is-{class}\">{word}</span>")
}

/// A length in percent of `whole`, for CSS.
pub(super) fn share(part: u64, whole: u64) -> String {
    let thousandths = u128::from(part) * 100_000 / u128::from(whole.max(1));
    let thousandths = thousandths.min(100_000);
    format!("{}.{:03}%", thousandths / 1000, thousandths % 1000)
}

/// One bar from zero. With more than there is, a line shows the limit.
fn bar(pieces: &[(&str, u64, &str)], there: Option<u64>) -> String {
    let sum: u64 = pieces.iter().map(|(_, size, _)| *size).sum();
    let whole = there.unwrap_or(sum).max(sum);
    let mut out = String::from("<span class=\"bar\">");
    for (class, size, what) in pieces.iter().filter(|(_, size, _)| *size > 0) {
        let _ = write!(
            out,
            "<i class=\"{class}\" style=\"width:calc({} - 2px)\" title=\"{}: {}\"></i>",
            share(*size, whole),
            text(what),
            show(*size)
        );
    }
    if let Some(there) = there.filter(|there| *there < whole) {
        let _ = write!(
            out,
            "<b style=\"left:{}\" title=\"There is {}\"></b>",
            share(there, whole),
            show(there)
        );
    }
    out + "</span>"
}

/// What the overview says about one memory.
struct Budget<'a> {
    name: &'a str,
    needs: u64,
    there: Option<u64>,
    pieces: Vec<(&'static str, u64, &'static str)>,
}

fn budgets(need: &Need, mcu: Option<&Mcu>) -> [Budget<'static>; 2] {
    let pieces = |wanted: fn(&Part) -> bool, all: u64| {
        let order = ["c-code", "c-const", "c-data", "c-bss", "c-stack"];
        let mut sums: BTreeMap<usize, (&'static str, u64, &'static str)> = BTreeMap::new();
        for part in need.parts.iter().filter(|p| wanted(p)) {
            let (class, what) = kind(part);
            let at = order.iter().position(|c| *c == class).unwrap_or(9);
            sums.entry(at).or_insert((class, 0, what)).1 += part.size;
        }
        let mut pieces: Vec<_> = sums.into_values().collect();
        let known: u64 = pieces.iter().map(|p| p.1).sum();
        pieces.push(("c-plain", all.saturating_sub(known), "gaps for alignment"));
        pieces
    };
    [
        Budget {
            name: "Flash",
            needs: need.flash,
            there: mcu.map(|m| m.flash),
            pieces: pieces(|p| p.flash, need.flash),
        },
        Budget {
            name: "RAM",
            needs: need.ram,
            there: mcu.map(|m| m.ram + m.extra_ram),
            pieces: pieces(|p| p.ram, need.ram),
        },
    ]
}

const LEGEND: &str = "<div class=\"legend\"><span><i class=\"c-code\"></i>code</span> \
<span><i class=\"c-const\"></i>constants</span> <span><i class=\"c-data\"></i>.data</span> \
<span><i class=\"c-bss\"></i>.bss</span> <span><i class=\"c-stack\"></i>stack and heap</span></div>\n";

/// `Used`, `Free` and a sign for one amount.
fn left(needs: u64, there: Option<u64>) -> String {
    match there {
        None => "<td class=\"n muted\">?</td>".into(),
        Some(there) if needs > there => format!(
            "<td class=\"n\"><span class=\"is is-bad\">over by {}</span></td>",
            bytes(needs - there)
        ),
        Some(there) if needs * 10 > there * 9 => format!(
            "<td class=\"n\"><span class=\"is is-near\">{}</span></td>",
            bytes(there - needs)
        ),
        Some(there) => format!("<td class=\"n\">{}</td>", bytes(there - needs)),
    }
}

/// One stack, whether of a task or the main one.
struct Stack<'a> {
    name: String,
    needs: Option<u64>,
    size: Option<u64>,
    issues: &'a [Issue],
    notes: &'a [String],
}

impl Stack<'_> {
    fn status(&self) -> Status {
        self.issues.first().map_or(Status::Ok, |i| i.status)
    }

    /// Tightest first, then those that could not be read.
    fn order(&self) -> (bool, i128) {
        match (self.needs, self.size) {
            (Some(needs), Some(size)) => (false, i128::from(size) - i128::from(needs)),
            _ => (true, 0),
        }
    }

    fn row(&self) -> String {
        let needs = self.needs.map_or("?".into(), |n| {
            let least = if self.notes.is_empty() {
                ""
            } else {
                "<span title=\"Something could not be counted; see Stacks\">&ge;</span> "
            };
            format!("{least}{}", bytes(n))
        });
        let free = match self.needs {
            Some(needs) => left(needs, self.size),
            None => "<td class=\"n muted\">?</td>".into(),
        };
        format!(
            "<tr><td class=\"name\">{}</td> <td class=\"n\">{needs}</td> <td class=\"n\">{}</td> {free} <td>{}</td></tr>\n",
            self.name,
            self.size.map_or("?".into(), bytes),
            mark(self.status())
        )
    }
}

const STACK_HEAD: &str = "<table>\n<thead><tr><th width=\"100%\">Stack</th> \
<th class=\"n\">Needs</th> <th class=\"n\">Has</th> <th class=\"n\">Free</th> \
<th>Result</th></tr></thead>\n<tbody>\n";

fn verdict_of(fits: Verdict, name: &str) -> String {
    let (class, words) = match fits {
        Verdict::Fits => ("good", "It fits"),
        Verdict::Split => ("near", "It fits only if split:"),
        Verdict::TooBig => ("bad", "It is too big for"),
        Verdict::WrongCore => ("bad", "It must be compiled again for"),
    };
    format!(
        " <span class=\"is is-{class}\">{words} <a href=\"/memory/\">{}</a>.</span>",
        text(name)
    )
}

impl Pages<'_> {
    fn checked(&self) -> Option<&Checked> {
        self.collector.checked.as_ref()
    }

    /// The name, as a link to the function if there is one.
    pub(super) fn link(&self, name: &str) -> String {
        match self.collector.named(name) {
            Some(id) => format!(
                "<a href=\"{}\">{}</a>",
                self.symbol_url(id),
                text(&self.collector.symbols[id].display_name)
            ),
            None => text(name),
        }
    }

    fn stacks(&self) -> Vec<Stack<'_>> {
        let Some(checked) = self.checked() else {
            return Vec::new();
        };
        let mut all: Vec<Stack<'_>> = checked
            .tasks
            .iter()
            .flatten()
            .map(|row| Stack {
                name: match row.entry.as_str() {
                    "" => text(&row.name()),
                    entry => self.link(entry),
                },
                needs: row.needs(),
                size: row.stack,
                issues: &row.issues,
                notes: &row.notes,
            })
            .collect();
        if let Some(found) = &checked.interrupts {
            all.push(Stack {
                name: "<a href=\"/interrupts/\">Main stack</a>, for interrupts".into(),
                needs: Some(found.stack.needs),
                size: found.stack.size,
                issues: &found.stack.issues,
                notes: &found.stack.notes,
            });
        }
        all.sort_by_key(Stack::order);
        all
    }

    /// Problems first, then what could not be read.
    fn findings(&self) -> Vec<(String, &Issue)> {
        let mut all = self.checked().map_or(Vec::new(), Checked::issues);
        all.sort_by_key(|(_, issue)| (is_open(issue.status), issue.status));
        all
    }

    fn finding(&self, what: &str, issue: &Issue, details: bool) -> String {
        let class = if is_open(issue.status) { "" } else { " bad" };
        let mut out = format!(
            "<div class=\"finding{class}\">{} &nbsp;{}<p>{}</p>",
            mark(issue.status),
            self.link(what),
            text(&issue.message)
        );
        if let Some(place) = &issue.place {
            let _ = write!(out, "<p>At <code>{}</code></p>", text(&place.to_string()));
        }
        let entry = explain::find(issue.status.code()).ok().filter(|_| details);
        if let Some(entry) = entry {
            let _ = write!(
                out,
                "<details><summary>What this means</summary><dl><dt>Meaning</dt><dd>{}</dd> \
                 <dt>What to do</dt><dd>{}</dd> <dt>Not covered</dt><dd>{}</dd></dl></details>",
                text(entry.meaning),
                text(entry.action),
                text(entry.limit)
            );
        }
        out + "</div>\n"
    }

    /// Explains the registers that a fault handler printed.
    pub fn crash(&self, pasted: &str) -> String {
        let mut out = "<h1>Explain a crash</h1>\n".to_owned();
        if !pasted.trim().is_empty() {
            let elf = self.collector.memory.as_ref();
            let found = elf.map(|elf| {
                let registers = crash::parse(pasted)?;
                crash::explain(elf, &registers)
            });
            match found {
                Some(Ok(found)) => out += &self.crashed(&found),
                Some(Err(error)) => {
                    let _ = writeln!(
                        out,
                        "<p><span class=\"is is-near\">{}</span></p>",
                        text(&error.to_string())
                    );
                }
                None => out += "<p>The firmware could not be read.</p>\n",
            }
        }
        let _ = writeln!(
            out,
            "<form action=\"/crash/\" method=\"POST\">\n\
             <p><label for=\"registers\">Paste what the fault handler printed. PC, LR and CFSR \
             matter most.</label></p>\n\
             <textarea class=\"form-control\" id=\"registers\" name=\"registers\" rows=\"12\" \
             placeholder=\"R0 = 00000000  R1 = 00000010 ...&#10;LR = 0800010b  PC = 080000bc&#10;\
             CFSR = 00008200  BFAR = 00000008\">{}</textarea>\n\
             <p><button class=\"btn btn-default\" type=\"submit\">Explain</button></p>\n</form>\n\
             <p class=\"secondary\">With a dump of the stack, this page also shows the calls that \
             led there. A line of it looks like <code>20001fd0: 08000123 20000010 ...</code></p>\n\
             <p class=\"secondary\">The text stays on this computer. The firmware must be the one \
             that crashed. On the command line: <code>stackcheck crash firmware.elf log.txt</code></p>",
            escape(pasted)
        );
        self.page("Crash", &out)
    }

    fn crashed(&self, found: &Crash) -> String {
        let place = |place: &crash::Place| {
            let start = place.address - place.offset;
            let name = match self.collector.at_address(start.into()) {
                Some(id) => {
                    format!(
                        "<a href=\"{}\">{}</a>",
                        self.symbol_url(id),
                        text(&place.function)
                    )
                }
                None => text(&place.function),
            };
            let line = place.line.as_ref();
            let line = line.map(|l| format!(" <code>{}</code>", text(&l.to_string())));
            let line = line.unwrap_or(format!(" <code>+ 0x{:x}</code>", place.offset));
            format!("{name}{line}")
        };
        let mut out = match &found.place {
            Some(at) if found.place_is_late => format!("<h2>A little before {}</h2>\n", place(at)),
            Some(at) => format!("<h2>In {}</h2>\n", place(at)),
            None => "<h2>At an unknown place</h2>\n".into(),
        };
        if let Some(caller) = &found.caller {
            let _ = writeln!(out, "<p>Called from {}</p>", place(caller));
        }
        if let Some(context) = &found.context {
            let _ = writeln!(out, "<p>It ran {}.</p>", text(context));
        }
        for cause in &found.causes {
            let _ = writeln!(
                out,
                "<div class=\"finding bad\"><span class=\"is is-bad\">{}</span>\
                 <p>{}</p><p class=\"secondary\">{}</p></div>",
                if cause.bit.is_empty() {
                    "Cause"
                } else {
                    cause.bit
                },
                text(&cause.text),
                text(cause.action)
            );
        }
        if found.causes.is_empty() {
            let _ = writeln!(
                out,
                "<p><span class=\"is is-open\">The cause is not known.</span></p>"
            );
        }
        for detail in &found.details {
            let _ = writeln!(out, "<p>{}</p>", text(detail));
        }
        if let Some(chain) = &found.chain {
            out += &calls_on_stack(chain, &place);
        }
        if !found.notes.is_empty() {
            let notes = found
                .notes
                .iter()
                .map(|n| format!("<li>{}</li>\n", text(n)));
            let _ = writeln!(
                out,
                "<h3>Notes</h3>\n<ul>\n{}</ul>",
                notes.collect::<String>()
            );
        }
        out
    }

    fn verdict(&self, mcu: Option<(&str, Verdict)>) -> String {
        let Some(checked) = self.checked() else {
            return String::new();
        };
        let findings = self.findings();
        let open = findings.iter().filter(|(_, i)| is_open(i.status)).count();
        let problems = findings.len() - open;
        let unread = open + checked.failed.len();
        let count = |n: usize, one: &str, many: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        let unknown = count(unread, "thing", "things");
        let mut out = String::from("<p class=\"verdict\">");
        out += &match (problems, unread) {
            (0, 0) => "<span class=\"is is-good\">No problem found.</span>".to_owned(),
            (0, _) => format!(
                "<span class=\"is is-open\">No problem found, but <a href=\"/problems/\">{unknown}</a> \
                 could not be checked.</span>"
            ),
            (n, _) => {
                let more = match unread {
                    0 => String::new(),
                    _ => format!(" {unknown} could not be checked."),
                };
                format!(
                    "<span class=\"is is-bad\"><a href=\"/problems/\">{}</a> found.</span>{more}",
                    count(n, "problem", "problems")
                )
            }
        };
        if !checked.accepted.is_empty() {
            let _ = write!(
                out,
                " <span class=\"more\"><a href=\"/problems/\">{} accepted</a>.</span>",
                checked.accepted.len()
            );
        }
        if let Some((name, fits)) = mcu {
            out += &verdict_of(fits, name);
        }
        let [_, partly, open] = checked.pointers;
        if partly + open > 0 {
            let _ = write!(
                out,
                " <span class=\"more\">{} through pointers may need more stack than is counted.</span>",
                count(partly + open, "call", "calls")
            );
        }
        out + "</p>\n"
    }

    /// The chip that was named at the start or in the address.
    fn chip(&self, name: Option<&str>) -> Option<Mcu> {
        let given = name.filter(|n| !n.trim().is_empty());
        given
            .and_then(|name| mcu::find(name).ok())
            .or_else(|| self.collector.mcu.clone())
    }

    pub(super) fn summary(&self) -> String {
        let mut out = self.identity();
        let Some(elf) = &self.collector.memory else {
            out +=
                "<p>Only code sizes and calls are shown. The checks need unstripped firmware for \
                    a 32-bit ARM processor.</p>\n";
            return self.page("Overview", &(out + &self.code()));
        };
        let need = mcu::need(elf);
        let chip = self.chip(None);
        let fits = chip.as_ref().map(|m| (m, mcu::check(elf, &need, m).0));
        out += &self.verdict(fits.as_ref().map(|(m, v)| (m.name.as_str(), *v)));

        out += "<div class=\"two\">\n<section>\n<h2>Memory</h2>\n<table>\n<thead><tr><th></th> \
                <th class=\"n\">Used</th> <th class=\"n\">Has</th> <th class=\"n\">Free</th> \
                <th width=\"100%\"></th></tr></thead>\n<tbody>\n";
        for one in budgets(&need, chip.as_ref()) {
            let _ = writeln!(
                out,
                "<tr><td>{}</td> <td class=\"n\">{}</td> <td class=\"n\">{}</td> {} <td>{}</td></tr>",
                one.name,
                exact(one.needs),
                one.there.map_or("?".into(), show),
                left(one.needs, one.there),
                bar(&one.pieces, one.there)
            );
        }
        out += "</tbody>\n</table>\n";
        out += LEGEND;
        if chip.is_none() {
            out +=
                "<p>To see how much is free, <a href=\"/memory/\">choose a microcontroller</a>, \
                    or start with <code>--mcu</code>.</p>\n";
        }
        out += &self.top_findings();
        out += "</section>\n<section>\n<h2>Stacks, tightest first</h2>\n";
        let stacks = self.stacks();
        if stacks.is_empty() {
            out += "<p>No stack could be checked.</p>\n";
        } else {
            out += STACK_HEAD;
            for stack in stacks.iter().take(8) {
                out += &stack.row();
            }
            out += "</tbody>\n</table>\n";
            let _ = writeln!(
                out,
                "<p><a href=\"/stacks/\">{}</a></p>",
                match stacks.len() {
                    n @ 9.. => format!("All {n} stacks, and what they consist of"),
                    _ => "What they consist of".into(),
                }
            );
        }
        out += "</section>\n</div>\n";
        out += &map(&need, chip.as_ref());

        out += "<div class=\"two even\">\n<section>\n<h2>Largest functions</h2>\n";
        out += &self.largest(&self.collector.functions());
        out += "</section>\n<section>\n<h2>Largest variables</h2>\n";
        out += &self.largest(&self.collector.variables());
        out += "</section>\n</div>\n";
        out += &self.unseen();
        self.page("Overview", &out)
    }

    fn identity(&self) -> String {
        let facts = &self.collector.identity;
        if facts.is_empty() {
            return String::new();
        }
        let items = facts.iter().enumerate().map(|(n, fact)| match n {
            0 => format!("<span><b>{}</b></span>", text(fact)),
            _ => format!("<span>{}</span>", text(fact)),
        });
        format!("<p class=\"identity\">{}</p>\n", items.collect::<String>())
    }

    fn top_findings(&self) -> String {
        let findings = self.findings();
        if findings.is_empty() {
            return String::new();
        }
        let mut out = String::from("<h2>Look at these first</h2>\n");
        for (what, issue) in findings.iter().take(3) {
            out += &self.finding(what, issue, false);
        }
        if findings.len() > 3 {
            let _ = writeln!(
                out,
                "<p><a href=\"/problems/\">All {} results</a></p>",
                findings.len()
            );
        }
        out
    }

    fn largest(&self, ids: &[usize]) -> String {
        let size = |id: &usize| self.collector.symbols[*id].size.unwrap_or(0);
        let most = ids.first().map_or(0, size);
        let mut out = String::from("<table>\n<tbody>\n");
        for id in ids.iter().take(10) {
            let symbol = &self.collector.symbols[*id];
            let elf = self.collector.memory.as_ref();
            let address = u32::try_from(symbol.address).ok();
            let constant = |a: u32| elf.is_some_and(|elf| elf.constant(a & !3).is_some());
            let class = match symbol.is_function() {
                true => "c-code",
                false if address.is_some_and(constant) => "c-const",
                false => "c-bss",
            };
            let _ = writeln!(
                out,
                "<tr><td class=\"name\"><a href=\"{}\">{}</a></td> <td class=\"n\">{}</td> \
                 <td width=\"30%\"><span class=\"bar\"><i class=\"{class}\" style=\"width:{}\"></i></span></td></tr>",
                self.symbol_url(*id),
                text(&symbol.display_name),
                bytes(size(id)),
                share(size(id), most)
            );
        }
        out + "</tbody>\n</table>\n"
    }

    fn unseen(&self) -> String {
        let mut out = String::from("<h2>What these numbers leave out</h2>\n<ul>\n");
        if let Some(checked) = self.checked() {
            let [_, partly, open] = checked.pointers;
            if partly + open > 0 {
                let _ = writeln!(
                    out,
                    "<li>Calls <a href=\"/pointers/\">through function pointers</a> may lead to \
                     functions that are not counted: {}.</li>",
                    partly + open
                );
            }
            if checked.usage == 0 {
                out +=
                    "<li>There are no .su files from the compiler, so all stack sizes are worked \
                        out from the machine code. Compile with <code>-fstack-usage</code> for \
                        exact ones.</li>\n";
            }
            for note in &checked.notes {
                let _ = writeln!(out, "<li>{}</li>", text(note));
            }
        }
        out += "<li>Stacks are calculated for the deepest calls that the firmware contains. Nothing \
                was measured on a board.</li>\n<li>The main stack and a heap that grows while running \
                are only in RAM if your linker script reserves them.</li>\n</ul>\n";
        out
    }

    /// `kind`: only results with this name.
    pub(super) fn problems(&self, kind: Option<&str>) -> String {
        let title = "Problems";
        let Some(checked) = self.checked() else {
            return self.page(title, "<p>This firmware was not checked.</p>");
        };
        let all = self.findings();
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for (_, issue) in &all {
            let code = issue.status.code();
            match counts.iter_mut().find(|(known, _)| *known == code) {
                Some((_, count)) => *count += 1,
                None => counts.push((code, 1)),
            }
        }
        let kind = kind.filter(|k| counts.iter().any(|(code, _)| code == k));
        let mut out = self.verdict(None);
        if counts.len() > 1 {
            let current = |yes: bool| if yes { " aria-current=\"true\"" } else { "" };
            let _ = write!(
                out,
                "<p class=\"filter\"><a href=\"/problems/\"{}>All {}</a>",
                current(kind.is_none()),
                all.len()
            );
            for (code, count) in &counts {
                let _ = write!(
                    out,
                    " <a href=\"/problems/?kind={code}\"{}>{code} {count}</a>",
                    current(kind == Some(code))
                );
            }
            out += "</p>\n";
        }
        for (what, issue) in &all {
            if kind.map_or(true, |k| k == issue.status.code()) {
                out += &self.finding(what, issue, true);
            }
        }
        if kind.is_none() && !checked.failed.is_empty() {
            out += "<h2>Checks that could not run</h2>\n";
            for reason in &checked.failed {
                let _ = writeln!(
                    out,
                    "<div class=\"finding\"><span class=\"is is-open\">NOT_CHECKED</span><p>{}</p></div>",
                    text(reason)
                );
            }
        }
        if kind.is_none() && !checked.accepted.is_empty() {
            out += "<h2>Accepted</h2>\n";
            for a in &checked.accepted {
                let _ = writeln!(
                    out,
                    "<div class=\"finding\"><span class=\"muted\">{}</span> &nbsp;{}<p>{}</p>\
                     <p>Accepted: {}</p></div>",
                    a.issue.status.code(),
                    self.link(&a.name),
                    text(&a.issue.message),
                    text(&a.reason)
                );
            }
        }
        if all.is_empty() {
            out += "<p>Stacks, interrupts, DMA buffers, the start code and FreeRTOS's heap were \
                    looked at as far as this firmware has them. <a href=\"/\">The overview</a> lists \
                    what was left out.</p>\n";
        }
        out += "<p class=\"muted\">The same on the command line: <code>stackcheck check</code>. It ends \
                with 1 if there is a problem, so it can stop a build.</p>\n";
        self.page(title, &out)
    }

    pub(super) fn stack_page(&self) -> String {
        let title = "Stacks";
        let Some(checked) = self.checked() else {
            return self.page(title, "<p>This firmware was not checked.</p>");
        };
        let mut out = String::from("<h2>Tasks</h2>\n");
        match &checked.tasks {
            None => {
                out += "<p>No FreeRTOS or Zephyr was found, so there are no tasks. The \
                        <a href=\"/interrupts/\">main stack</a> is on the page about interrupts.</p>\n";
            }
            Some(rows) if rows.is_empty() => out += "<p>The firmware creates no tasks.</p>\n",
            Some(rows) => {
                out += "<table>\n<thead><tr><th>Task</th> <th class=\"n\">Calls</th> \
                        <th class=\"n\">Task switch</th> <th class=\"n\">Needs</th> \
                        <th class=\"n\">Has</th> <th class=\"n\">Free</th> <th width=\"30%\"></th> \
                        <th>Result</th></tr></thead>\n<tbody>\n";
                for row in rows {
                    let number = |n: Option<u64>| n.map_or("?".into(), bytes);
                    let switch = row.switch.unwrap_or(0);
                    let pieces = [
                        ("c-stack", row.calls.unwrap_or(0), "deepest calls"),
                        ("c-const", switch, "saved when tasks are switched"),
                    ];
                    let name = match row.entry.as_str() {
                        "" => text(&row.name()),
                        entry => self.link(entry),
                    };
                    let mut more = String::new();
                    for line in row.issues.iter().map(|i| &i.message).chain(&row.notes) {
                        let _ = write!(more, "<div class=\"muted\">{}</div>", text(line));
                    }
                    let _ = writeln!(
                        out,
                        "<tr><td class=\"name\">{name}<div class=\"muted\">created by {}</div>{more}</td> \
                         <td class=\"n\">{}</td> <td class=\"n\">{}</td> <td class=\"n\">{}{}</td> \
                         <td class=\"n\">{}</td> {} <td>{}</td> <td>{}</td></tr>",
                        self.link(&row.created_by),
                        number(row.calls),
                        number(row.switch),
                        if row.notes.is_empty() { "" } else { "&ge; " },
                        number(row.needs()),
                        number(row.stack),
                        match row.needs() {
                            Some(needs) => left(needs, row.stack),
                            None => "<td class=\"n muted\">?</td>".into(),
                        },
                        bar(&pieces, row.stack),
                        mark(row.status())
                    );
                }
                out += "</tbody>\n</table>\n<p>All sizes in bytes. Open a task to see its deepest \
                        calls. The main stack, which interrupts use, is on the page about \
                        <a href=\"/interrupts/\">interrupts</a>.</p>\n";
            }
        }
        if let Some(found) = &checked.heap {
            out += &heap_part(found, |name| self.link(name));
        }
        self.page(title, &out)
    }

    pub(super) fn dma_part(&self) -> String {
        let found = self.checked().and_then(|c| c.dma.as_ref());
        let Some(found) = found.filter(|d| !d.rows.is_empty()) else {
            return String::new();
        };
        let mut out = format!(
            "<h2>Buffers for DMA</h2>\n<p>{}</p>\n<table>\n<thead><tr><th>Buffer</th> <th>Result</th> \
             <th class=\"n\">Address</th> <th>Given to</th> <th>In</th></tr></thead>\n<tbody>\n",
            text(&found.chip)
        );
        let row = |row: &dma::Row| {
            let lines = row.issues.iter().map(|i| &i.message).chain(&row.notes);
            let lines: String = lines
                .map(|l| {
                    format!(
                        "<div class=\"muted\" style=\"max-width: min(46rem, 80vw)\">{}</div>",
                        text(l)
                    )
                })
                .collect();
            // Below the row, because the columns leave too little room.
            let lines = match lines.is_empty() {
                true => lines,
                false => format!("<tr><td colspan=\"5\">{lines}</td></tr>\n"),
            };
            format!(
                "<tr><td style=\"overflow-wrap: break-word\">{}</td> <td><nobr>{}</nobr></td> <td class=\"n\">{}</td> <td>{}</td> <td>{}</td></tr>\n{lines}",
                text(&row.buffer),
                mark(row.status()),
                row.address.map_or("?".into(), |a| format!("0x{a:08x}")),
                text(&row.user),
                self.link(&row.function)
            )
        };
        out.extend(found.rows.iter().map(row));
        out + "</tbody>\n</table>\n"
    }

    pub(super) fn search(&self, wanted: &str) -> String {
        let wanted = wanted.trim();
        let small = wanted.to_lowercase();
        let address = small
            .strip_prefix("0x")
            .and_then(|digits| u64::from_str_radix(digits, 16).ok());
        let all = &self.collector.symbols;
        let matches = |id: &usize| {
            let symbol = &all[*id];
            let inside = address.is_some_and(|a| {
                let offset = (a & !u64::from(symbol.is_function())).checked_sub(symbol.address);
                offset.is_some_and(|offset| offset < symbol.size.unwrap_or(0).max(1))
            });
            let named = [&symbol.name, &symbol.display_name, &symbol.path];
            inside || address.is_none() && named.iter().any(|n| n.to_lowercase().contains(&small))
        };
        let pick = |ids: Vec<usize>| -> Vec<usize> { ids.into_iter().filter(matches).collect() };
        let mut functions = pick(self.collector.functions());
        let mut variables = pick(self.collector.variables());
        let count = functions.len() + variables.len();
        functions.truncate(MOST);
        variables.truncate(MOST);
        let mut out = format!(
            "<h2>{count} result{} for {}</h2>\n",
            if count == 1 { "" } else { "s" },
            text(wanted)
        );
        if count == 0 {
            out += "<p>Search for a part of a name or file, or for an address such as \
                    <code>0x08001234</code>.</p>\n";
        } else {
            if functions.len() + variables.len() < count {
                let _ = writeln!(
                    out,
                    "<p>Only the largest {MOST} of each kind are shown.</p>"
                );
            }
            let pages = Pages {
                collector: self.collector,
                sort: Sort::DEFAULT,
                saved: self.saved,
            };
            out += &pages.symbols(&functions, &variables);
        }
        self.page("Search", &out)
    }

    /// The part of the memory page that shows sections at their addresses.
    pub(super) fn map_part(&self, need: &Need, choice: &Choice) -> String {
        map(need, self.chip(choice.mcu.as_deref()).as_ref())
    }
}

fn heap_part(found: &heap::Heap, link: impl Fn(&str) -> String) -> String {
    let status = found.issues.first().map_or(Status::Ok, |i| i.status);
    let mark = match found.usable {
        Some(_) => mark(status),
        None => "<span class=\"is is-open\">SIZE NOT KNOWN</span>".into(),
    };
    let mut out = format!("<h2>FreeRTOS heap {mark}</h2>\n");
    for issue in &found.issues {
        let _ = writeln!(
            out,
            "<div class=\"finding bad\"><p>{}</p></div>",
            text(&issue.message)
        );
    }
    let _ = writeln!(
        out,
        "<p>At least <b>{}</b> are in use at once{}.</p>\n{}",
        exact(u64::from(found.needs)),
        found.usable.map_or(String::new(), |u| format!(
            ", of <b>{}</b> that can be used",
            exact(u64::from(u))
        )),
        bar(
            &[("c-stack", u64::from(found.needs), "needed")],
            found.usable.map(u64::from)
        )
    );
    out += "<table>\n<thead><tr><th width=\"60%\">Asked for by</th> <th>In</th> <th>When</th> \
            <th class=\"n\">Bytes</th></tr></thead>\n<tbody>\n";
    for request in found.requests.iter().take(REQUESTS) {
        let _ = writeln!(
            out,
            "<tr><td class=\"name\">{}</td> <td class=\"name\">{}</td> <td><nobr>{}</nobr></td> <td class=\"n\">{}</td></tr>",
            text(&request.what),
            link(&request.function),
            if request.by_task { "in a task" } else { "at the start" },
            bytes(u64::from(request.bytes))
        );
    }
    out += "</tbody>\n</table>\n";
    if found.requests.len() > REQUESTS {
        let _ = writeln!(out, "<p>And {} more.</p>", found.requests.len() - REQUESTS);
    }
    for note in &found.notes {
        let _ = writeln!(out, "<p class=\"muted\">{}</p>", text(note));
    }
    out
}

/// Sections at their true addresses, one memory after the other.
fn map(need: &Need, mcu: Option<&Mcu>) -> String {
    // Start, size, and section; what is copied at the start is in both.
    let mut places: Vec<(u64, u64, &Part, bool)> = Vec::new();
    for part in &need.parts {
        if part.flash {
            places.push((u64::from(part.stored_at), part.size, part, false));
        }
        if part.ram && (!part.flash || part.stored_at != part.address) {
            places.push((u64::from(part.address), part.size, part, true));
        }
    }
    places.sort_by_key(|p| (p.0, p.1));
    let mut memories: Vec<Vec<_>> = Vec::new();
    let mut end = 0u64;
    for place in places {
        match memories.last_mut() {
            Some(last) if place.0 < end.saturating_add(APART) => last.push(place),
            _ => {
                memories.push(vec![place]);
                end = 0;
            }
        }
        end = end.max(place.0.saturating_add(place.1));
    }
    let mut out = String::from(
        "<h2>Where everything lies</h2>\n<table>\n<thead><tr><th>Address</th> <th>Section</th> \
         <th class=\"n\">Size</th> <th width=\"60%\"></th></tr></thead>\n<tbody>\n",
    );
    let main_ram = |m: &[(u64, u64, &Part, bool)]| m[0].0 >> 24 == 0x20;
    for memory in &memories {
        let begin = memory[0].0;
        let used = memory.iter().map(|p| p.0.saturating_add(p.1)).max();
        let used = used.unwrap_or(begin) - begin;
        let flash = memory.iter().all(|p| !p.3) && memory[0].0 < 0x2000_0000;
        // Only a table of chips knows how much there is, not where each part of it is.
        let there = mcu.and_then(|m| match flash {
            true => Some(m.flash),
            false if main_ram(memory) && m.extra_ram == 0 => Some(m.ram),
            false => None,
        });
        let whole = there.unwrap_or(used).max(used);
        let name = if flash { "Flash" } else { "RAM" };
        let of = there.map_or(String::new(), |t| format!(" of {}", show(t)));
        let _ = writeln!(
            out,
            "<tr class=\"divider\"><td colspan=\"4\">{name} from 0x{begin:08x}: {}{of}</td></tr>",
            show(used)
        );
        let mut last = begin;
        for (start, size, part, in_ram) in memory {
            if *start > last {
                let _ = writeln!(
                    out,
                    "<tr><td class=\"n muted\">0x{last:08x}</td> <td class=\"muted\">gap</td> \
                     <td class=\"n muted\">{}</td> <td></td></tr>",
                    bytes(start - last)
                );
            }
            last = last.max(start.saturating_add(*size));
            let (class, what) = kind(part);
            let copied = part.flash && part.ram && part.stored_at != part.address;
            let what = match (copied, in_ram) {
                (true, false) => "start values, copied to RAM",
                (true, true) if class == "c-data" && !part.name.contains("data") => {
                    "copied from flash at the start"
                }
                _ => what,
            };
            let _ = writeln!(
                out,
                "<tr><td class=\"n\">0x{start:08x}</td> <td><b>{}</b> <span class=\"muted\">{what}</span></td> \
                 <td class=\"n\">{}</td> <td><span class=\"strip\"><i class=\"{class}\" \
                 style=\"left:{};width:{}\" title=\"0x{start:08x} to 0x{:08x}\"></i></span></td></tr>",
                text(&part.name),
                bytes(*size),
                share(start - begin, whole),
                share(*size, whole),
                start.saturating_add(*size)
            );
        }
        if let Some(there) = there {
            let free = match used > there {
                true => format!(
                    "<span class=\"is is-bad\">over by {}</span>",
                    show(used - there)
                ),
                false => format!(
                    "{} <span class=\"muted\">({}%)</span>",
                    bytes(there - used),
                    100 - percent(used, there).min(100)
                ),
            };
            let _ = writeln!(
                out,
                "<tr><td class=\"n muted\">0x{:08x}</td> <td class=\"muted\">free</td> \
                 <td class=\"n\">{free}</td> <td></td></tr>",
                begin + used
            );
        }
    }
    out + "</tbody>\n</table>\n"
}

/// The calls in the dump of a stack, the last one first.
fn calls_on_stack(chain: &Chain, place: &dyn Fn(&crash::Place) -> String) -> String {
    let mut out = String::from("<h3>Calls on the stack</h3>\n");
    if chain.steps.is_empty() {
        let _ = writeln!(
            out,
            "<p><span class=\"is is-open\">They could not be followed: {}.</span></p>",
            text(&chain.end)
        );
    } else {
        out += "<table class=\"table\">\n<thead><tr><th>#</th><th>Function</th>\
                <th class=\"n\">Stack</th></tr></thead>\n<tbody>\n";
        for (start, size, times) in chain.rounds() {
            for (number, step) in chain.steps.iter().enumerate().skip(start).take(size) {
                let how = match step.interrupted {
                    true => " <span class=\"secondary\">interrupted here</span>",
                    false => "",
                };
                let bytes = step.bytes.map_or("?".into(), |b| format!("{b} B"));
                let _ = writeln!(
                    out,
                    "<tr><td>{number}</td><td>{}{how}</td><td class=\"n\">{bytes}</td></tr>",
                    place(&step.place)
                );
            }
            if times > 1 {
                let what = match size {
                    1 => "The last line repeats".to_owned(),
                    _ => format!("The last {size} lines repeat"),
                };
                let _ = writeln!(
                    out,
                    "<tr><td></td><td class=\"secondary\" colspan=\"2\">{what}, {times} times in \
                     all.</td></tr>"
                );
            }
        }
        let _ = writeln!(
            out,
            "</tbody>\n</table>\n<p class=\"secondary\">End: {}.</p>",
            text(&chain.end)
        );
        if chain.unsure {
            let _ = writeln!(
                out,
                "<p><span class=\"is is-near\">{}</span></p>",
                crate::render::UNSURE
            );
        }
    }
    if !chain.possible.is_empty() {
        out += "<p>Return addresses in the dump. Some may be left from earlier calls:</p>\n<ul>\n";
        for one in &chain.possible {
            let _ = writeln!(out, "<li>{}</li>", place(one));
        }
        out += "</ul>\n";
    }
    out
}
