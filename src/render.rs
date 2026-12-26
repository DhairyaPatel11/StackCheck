//! Turns results into text, JSON, Markdown or GitHub annotations.

mod formats;
mod sizes;
mod why;

pub use formats::{gcc, sarif};
pub use sizes::{large, sizes};
pub use why::{keepers, short_path, why, why_json, MEANING, NOTHING};

use crate::accepted::Covered;
use crate::builds::{self, Change, Pair, Problem};
use crate::calls::Limits;
use crate::compare::Row;
use crate::crash::stack::{Chain, Step};
use crate::crash::{Cause, Crash, Place};
use crate::deepest::{self, Deepest};
use crate::dma::Dma;
use crate::elf::{Elf, Function};
use crate::folder::{Checked, Checks};
use crate::heap::Heap;
use crate::interrupts::{self, Interrupts, Priority};
use crate::json::{document, object, Value};
use crate::map::{Map, Region};
use crate::mcu::{percent, show, Mcu, Need, Verdict};
use crate::places as source;
use crate::pointers;
use crate::savings::{self, Saving};
use crate::startup::Startup;
use crate::tasks;
use crate::verify::{Finding, Issue, Status};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
    Markdown,
    Github,
}

fn verdict(passed: bool) -> &'static str {
    if passed {
        "PASS"
    } else {
        "FAIL"
    }
}

fn bytes(value: Option<u64>) -> String {
    value.map_or_else(|| "-".into(), |n| format!("{n} B"))
}

fn hex(address: u32) -> String {
    format!("0x{address:X}")
}

/// Function names come from untrusted files; keep them from breaking a table.
fn cell(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '|' | '<' | '>' | '`' | '*' | '_' | '[' | ']' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if is_unsafe(c) => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Escapes a GitHub workflow command, so a name cannot inject another one.
fn annotation(title: &str, message: &str) -> String {
    annotation_at(title, message, None)
}

/// The place of the problem on a line of its own, if it is known.
fn place(issue: &Issue, indent: &str) -> String {
    let place = issue.place.as_ref();
    place.map_or(String::new(), |at| {
        format!("{indent}At {}\n", clean(&at.to_string()))
    })
}

/// The message for a table, with its place.
fn with_place(issue: &Issue) -> String {
    match &issue.place {
        Some(at) => format!("{} ({at})", issue.message),
        None => issue.message.clone(),
    }
}

/// GitHub shows it next to the code if the file is in the project.
fn annotation_at(title: &str, message: &str, place: Option<&source::Place>) -> String {
    let escape = |text: &str| {
        let shown = text.chars().map(|c| match c {
            '\r' | '\n' => c,
            c if is_unsafe(c) => '?',
            c => c,
        });
        let text: String = shown.collect();
        text.replace("##[", "## [")
            .replace('%', "%25")
            .replace('\r', "%0D")
            .replace('\n', "%0A")
    };
    let value = |text: &str| escape(text).replace(':', "%3A").replace(',', "%2C");
    let title = value(title);
    let at = match place {
        Some(at) if at.found => format!("file={},line={},", value(&at.file), at.line),
        _ => String::new(),
    };
    format!("::error {at}title={title}::{}\n", escape(message))
}

/// Control characters in a symbol name could rewrite the terminal, and
/// direction marks could make it read as something else.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if is_unsafe(c) { '?' } else { c })
        .collect()
}

fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// The same for a message of several lines.
pub fn clean_lines(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(clean).collect();
    lines.join("\n")
}

pub fn findings(findings: &[Finding], notes: &[String], format: Format) -> String {
    let passed = findings.iter().all(|f| f.status() == Status::Ok) && notes.is_empty();
    let mut out = String::new();
    match format {
        Format::Json => {
            let results: Vec<Value> = findings.iter().map(finding_json).collect();
            let value = object([
                ("passed", passed.into()),
                ("stamp_problems", notes.to_vec().into()),
                ("results", results.into()),
            ]);
            return document(value);
        }
        Format::Markdown => {
            let _ = writeln!(
                out,
                "### StackCheck: {}\n\n| Function | Reported | Budget | Result | Details |\n|---|---:|---:|---|---|",
                verdict(passed)
            );
            for f in findings {
                let messages = f.issues.iter().map(with_place);
                let details: Vec<String> = messages.chain(f.notes.iter().cloned()).collect();
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} | {} |",
                    cell(&f.target),
                    bytes(f.reported),
                    bytes(f.budget),
                    f.status().code(),
                    cell(&details.join(" "))
                );
            }
            for note in notes {
                let _ = writeln!(out, "\n**STALE_REPORT** {}", cell(note));
            }
            return out;
        }
        Format::Text | Format::Github => {}
    }

    for f in findings {
        let _ = write!(out, "[{}] {}", f.status().code(), clean(&f.target));
        for c in &f.candidates {
            let _ = write!(out, "  {}", hex(c.address));
            if f.candidates.len() > 1 {
                if let Some(source) = &c.source {
                    let _ = write!(out, " ({})", clean(source));
                }
            }
        }
        let _ = writeln!(
            out,
            "\n  Reported {} | budget {}",
            bytes(f.reported),
            f.budget.map_or("not set".into(), |b| format!("{b} B"))
        );
        for issue in &f.issues {
            let label = if issue.status == f.status() {
                String::new()
            } else {
                format!("{}: ", issue.status.code())
            };
            let _ = writeln!(out, "  {label}{}", clean(&issue.message));
            out.push_str(&place(issue, "  "));
        }
        for note in &f.notes {
            let _ = writeln!(out, "  Note: {}", clean(note));
        }
    }
    for note in notes {
        let _ = writeln!(out, "[STALE_REPORT] {note}");
    }
    let _ = writeln!(out, "{}", verdict(passed));
    if format == Format::Github {
        out = without_commands(&out);
        for note in notes {
            out += &annotation("StackCheck STALE_REPORT", note);
        }
        for f in findings {
            for issue in &f.issues {
                let title = format!("StackCheck {}", issue.status.code());
                out += &annotation_at(
                    &title,
                    &format!("{}: {}", f.target, issue.message),
                    issue.place.as_ref(),
                );
            }
        }
    }
    out
}

fn finding_json(f: &Finding) -> Value {
    let candidates: Vec<Value> = f
        .candidates
        .iter()
        .map(|c| {
            object([
                ("address", hex(c.address).into()),
                ("symbol", c.symbol.clone().into()),
                ("source", c.source.clone().into()),
            ])
        })
        .collect();
    let issues: Vec<Value> = f.issues.iter().map(issue_json).collect();
    object([
        ("target", f.target.clone().into()),
        ("status", f.status().code().into()),
        ("reported_bytes", f.reported.into()),
        ("budget_bytes", f.budget.into()),
        ("candidates", candidates.into()),
        ("issues", issues.into()),
        ("notes", f.notes.clone().into()),
    ])
}

pub fn rows(rows: &[Row], format: Format) -> String {
    let passed = rows.iter().all(Row::passed);
    if format == Format::Json {
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                let issues: Vec<Value> =
                    r.issues.iter().map(|i| i.message.clone().into()).collect();
                object([
                    ("function", r.function.clone().into()),
                    ("previous_bytes", r.previous.into()),
                    ("current_bytes", r.current.into()),
                    ("budget_bytes", r.budget.into()),
                    ("result", r.result.into()),
                    ("messages", issues.into()),
                ])
            })
            .collect();
        let value = object([("passed", passed.into()), ("results", items.into())]);
        return document(value);
    }

    let change = |r: &Row| r.change().map_or("-".into(), |n| format!("{n:+} B"));
    let header = [
        "Function", "Previous", "Current", "Change", "Budget", "Result",
    ];
    let markdown = format == Format::Markdown;
    let mut table: Vec<[String; 6]> = vec![header.map(String::from)];
    table.extend(rows.iter().map(|r| {
        [
            if markdown {
                cell(&r.function)
            } else {
                clean(&r.function)
            },
            bytes(r.previous),
            bytes(r.current),
            change(r),
            bytes(r.budget),
            r.result.to_owned(),
        ]
    }));

    let mut out = String::new();
    if markdown {
        let _ = writeln!(out, "### StackCheck: {}\n", verdict(passed));
        for (index, row) in table.iter().enumerate() {
            let _ = writeln!(out, "| {} |", row.join(" | "));
            if index == 0 {
                out += "|---|---:|---:|---:|---:|---|\n";
            }
        }
        return out;
    }
    let width = |column: usize| {
        table
            .iter()
            .map(|r| r[column].chars().count())
            .max()
            .unwrap_or(0)
    };
    for row in &table {
        let _ = write!(out, "{:<1$}", row[0], width(0));
        for (column, text) in row.iter().enumerate().skip(1).take(4) {
            let _ = write!(out, "  {text:>0$}", width(column));
        }
        let _ = writeln!(out, "  {}", row[5]);
    }
    for r in rows {
        for issue in &r.issues {
            let _ = writeln!(
                out,
                "  {} [{}]: {}",
                clean(&r.function),
                issue.status.code(),
                clean(&issue.message)
            );
        }
    }
    let _ = writeln!(out, "{}", verdict(passed));
    if format == Format::Github {
        out = without_commands(&out);
        for r in rows.iter().filter(|r| !r.passed()) {
            let sizes = format!("{} -> {}", bytes(r.previous), bytes(r.current));
            out += &annotation(
                &format!("StackCheck {}", r.result),
                &format!("{}: {sizes}, budget {}", r.function, bytes(r.budget)),
            );
        }
    }
    out
}

pub fn inspection(elf: &Elf, json: bool) -> String {
    let exact = elf.ambiguous_names();
    let clones = elf.clone_collisions();
    if json {
        let list = |groups: &BTreeMap<&str, Vec<&Function>>| -> Value {
            let items: Vec<Value> = groups
                .iter()
                .map(|(name, found)| {
                    let places: Vec<Value> = found
                        .iter()
                        .map(|f| {
                            object([
                                ("address", hex(f.address).into()),
                                ("symbol", f.name.clone().into()),
                                ("source", f.source.clone().into()),
                            ])
                        })
                        .collect();
                    object([("name", (*name).into()), ("candidates", places.into())])
                })
                .collect();
            items.into()
        };
        let value = object([
            ("function_symbols", (elf.functions.len() as u64).into()),
            ("distinct_names", (elf.distinct_names() as u64).into()),
            ("ambiguous_names", list(&exact)),
            ("clone_collisions", list(&clones)),
        ]);
        return document(value);
    }

    let mut out = format!(
        "Function symbols  {}\nDistinct names    {}\nAmbiguous names   {}\n",
        elf.functions.len(),
        elf.distinct_names(),
        exact.len()
    );
    let mut list = |title: &str, groups: &BTreeMap<&str, Vec<&Function>>, symbols: bool| {
        if groups.is_empty() {
            return;
        }
        let _ = writeln!(out, "\n{title}");
        for (name, found) in groups {
            let _ = writeln!(out, "  {}", clean(name));
            for f in found {
                let source = f.source.as_deref().unwrap_or("source not recorded");
                let symbol = if symbols {
                    format!("  {}", clean(&f.name))
                } else {
                    String::new()
                };
                let _ = writeln!(out, "    {}  {}{symbol}", hex(f.address), clean(source));
            }
        }
    };
    list("Same name, different code:", &exact, false);
    list(
        "Same name once Puncover drops compiler suffixes:",
        &clones,
        true,
    );
    out
}

/// `checked` is false when there was no report, and so no verdict.
pub fn tasks(rows: &[tasks::Row], notes: &[String], checked: bool, format: Format) -> String {
    let passed = rows.iter().all(|r| r.status() == Status::Ok) && notes.is_empty();
    let verdict = if checked {
        verdict(passed)
    } else {
        "not checked"
    };
    let result = |r: &tasks::Row| match r.status() {
        Status::Ok if !checked => "NOT_CHECKED",
        status => status.code(),
    };
    let name = tasks::Row::name;
    let left = |r: &tasks::Row| Some(r.stack? as i64 - r.needs()? as i64);
    let mut out = String::new();
    if format == Format::Json {
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                let issues: Vec<Value> = r.issues.iter().map(issue_json).collect();
                object([
                    (
                        "entry",
                        Some(r.entry.clone()).filter(|e| !e.is_empty()).into(),
                    ),
                    ("created_by", r.created_by.clone().into()),
                    ("status", result(r).into()),
                    ("stack_bytes", r.stack.into()),
                    ("needed_bytes", r.needs().into()),
                    ("call_bytes", r.calls.into()),
                    ("task_switch_bytes", r.switch.into()),
                    ("issues", issues.into()),
                    ("notes", r.notes.clone().into()),
                ])
            })
            .collect();
        let value = object([
            ("passed", checked.then_some(passed).into()),
            ("stamp_problems", notes.to_vec().into()),
            ("tasks", items.into()),
        ]);
        return document(value);
    }
    if format == Format::Markdown {
        let _ = writeln!(
            out,
            "### StackCheck tasks: {verdict}\n\n| Task | Stack | Needs | Left | Result | Details |\n|---|---:|---:|---:|---|---|"
        );
        for r in rows {
            let messages = r.issues.iter().map(with_place);
            let details: Vec<String> = messages.chain(r.notes.iter().cloned()).collect();
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} |",
                cell(&name(r)),
                bytes(r.stack),
                bytes(r.needs()),
                left(r).map_or("-".into(), |n| format!("{n} B")),
                result(r),
                cell(&details.join(" "))
            );
        }
        for note in notes {
            let _ = writeln!(out, "\n**STALE_REPORT** {}", cell(note));
        }
        return out;
    }
    for r in rows {
        let _ = writeln!(out, "[{}] {}", result(r), clean(&name(r)));
        if let (Some(stack), Some(switch)) = (r.stack, r.switch) {
            let _ = writeln!(
                out,
                "  Stack {stack} B, created by {}",
                clean(&r.created_by)
            );
            if let (Some(calls), Some(needs)) = (r.calls, r.needs()) {
                let _ = writeln!(
                    out,
                    "  Needs {needs} B: {calls} B for calls, {} B for being interrupted",
                    switch + (needs - calls - switch)
                );
            }
        }
        for issue in &r.issues {
            let label = if issue.status == r.status() {
                String::new()
            } else {
                format!("{}: ", issue.status.code())
            };
            let _ = writeln!(out, "  {label}{}", clean(&issue.message));
            out.push_str(&place(issue, "  "));
        }
        for note in &r.notes {
            let _ = writeln!(out, "  Note: {}", clean(note));
        }
    }
    for note in notes {
        let _ = writeln!(out, "[STALE_REPORT] {note}");
    }
    let _ = writeln!(
        out,
        "{}",
        if checked {
            verdict
        } else {
            "Only listed. Add a report to check them."
        }
    );
    if format == Format::Github {
        out = without_commands(&out);
        for note in notes {
            out += &annotation("StackCheck STALE_REPORT", note);
        }
        for r in rows.iter().filter(|_| checked) {
            for issue in &r.issues {
                let title = format!("StackCheck {}", issue.status.code());
                out += &annotation_at(
                    &title,
                    &format!("{}: {}", name(r), issue.message),
                    issue.place.as_ref(),
                );
            }
        }
    }
    out
}

/// The priority of an interrupt in a few words.
pub fn priority(found: &Interrupts, row: &interrupts::Row) -> String {
    match &row.priority {
        Priority::Known(0xff) => "lowest".into(),
        Priority::Known(value) => found.level(*value),
        Priority::Unset => "0 (not set)".into(),
        Priority::Unknown(_) => "unknown".into(),
        Priority::Fixed => "above all".into(),
    }
}

pub fn interrupts(found: &Interrupts, format: Format) -> String {
    let passed = found.passed();
    let stack = &found.stack;
    let result = |issues: &[Issue]| issues.first().map_or(Status::Ok, |i| i.status).code();
    let needs = |bytes: Option<u64>| bytes.map_or("-".into(), |n| format!("{n} B"));
    let limit = found.limit.map(|value| found.level(value));
    let mut out = String::new();
    if format == Format::Json {
        let rows = found.rows.iter().map(|r| {
            object([
                ("handler", r.handler.clone().into()),
                ("interrupt", r.interrupt.clone().into()),
                ("status", result(&r.issues).into()),
                ("priority", priority(found, r).into()),
                ("needed_bytes", r.needs.into()),
                (
                    "issues",
                    r.issues.iter().map(issue_json).collect::<Vec<_>>().into(),
                ),
                ("notes", r.notes.clone().into()),
            ])
        });
        let nested = stack.nested.iter().map(|(name, bytes)| {
            object([("handler", name.clone().into()), ("bytes", (*bytes).into())])
        });
        let main = object([
            ("status", result(&stack.issues).into()),
            ("stack_bytes", stack.size.into()),
            ("size_from", stack.origin.clone().into()),
            ("needed_bytes", stack.needs.into()),
            ("main_bytes", stack.main.into()),
            ("nested", nested.collect::<Vec<_>>().into()),
            (
                "issues",
                stack
                    .issues
                    .iter()
                    .map(issue_json)
                    .collect::<Vec<_>>()
                    .into(),
            ),
            ("notes", stack.notes.clone().into()),
        ]);
        let value = object([
            ("passed", passed.into()),
            ("freertos_priority_limit", limit.into()),
            ("interrupts", rows.collect::<Vec<_>>().into()),
            ("main_stack", main),
        ]);
        return document(value);
    }
    if format == Format::Markdown {
        let _ = writeln!(
            out,
            "### StackCheck interrupts: {}\n\n| Handler | Interrupt | Priority | Needs | Result | Details |\n|---|---|---|---:|---|---|",
            verdict(passed)
        );
        for r in &found.rows {
            let messages = r.issues.iter().map(with_place);
            let details: Vec<String> = messages.chain(r.notes.iter().cloned()).collect();
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} |",
                cell(&r.handler),
                r.interrupt,
                priority(found, r),
                needs(r.needs),
                result(&r.issues),
                cell(&details.join(" "))
            );
        }
        let messages = stack.issues.iter().map(with_place);
        let details: Vec<String> = messages.chain(stack.notes.iter().cloned()).collect();
        let _ = writeln!(
            out,
            "\n**Main stack:** {} needed, {} available, {}. {}",
            needs(Some(stack.needs)),
            needs(stack.size),
            result(&stack.issues),
            cell(&details.join(" "))
        );
        return out;
    }
    let messages = |out: &mut String, issues: &[Issue], notes: &[String]| {
        for (index, issue) in issues.iter().enumerate() {
            let label = if index == 0 || issue.status == issues[0].status {
                String::new()
            } else {
                format!("{}: ", issue.status.code())
            };
            let _ = writeln!(out, "  {label}{}", clean(&issue.message));
            out.push_str(&place(issue, "  "));
        }
        for note in notes {
            let _ = writeln!(out, "  Note: {}", clean(note));
        }
    };
    for r in &found.rows {
        let _ = writeln!(
            out,
            "[{}] {}\n  {}, priority {}, needs {}",
            result(&r.issues),
            clean(&r.handler),
            r.interrupt,
            priority(found, r),
            needs(r.needs)
        );
        messages(&mut out, &r.issues, &r.notes);
    }
    if let Some(limit) = &limit {
        let _ = writeln!(
            out,
            "\nHandlers that call FreeRTOS need priority {limit} or a larger number."
        );
    }
    let _ = writeln!(out, "\n[{}] Main stack", result(&stack.issues));
    match stack.size {
        Some(size) => {
            let _ = writeln!(out, "  {size} B, from {}", clean(&stack.origin));
        }
        None => out += "  Size not known\n",
    }
    let _ = writeln!(out, "  Needs up to {} B at once:", stack.needs);
    for (name, bytes) in stack.parts() {
        let _ = writeln!(out, "    {bytes:>6} B  {}", clean(&name));
    }
    messages(&mut out, &stack.issues, &stack.notes);
    let _ = writeln!(out, "{}", verdict(passed));
    if format == Format::Github {
        out = without_commands(&out);
        let main = ("Main stack", &stack.issues);
        let rows = found.rows.iter().map(|r| (r.handler.as_str(), &r.issues));
        for (name, issues) in rows.chain([main]) {
            for issue in issues {
                let title = format!("StackCheck {}", issue.status.code());
                out += &annotation_at(
                    &title,
                    &format!("{name}: {}", issue.message),
                    issue.place.as_ref(),
                );
            }
        }
    }
    out
}

/// All results for a folder. Without `details`, only what needs attention.
pub fn checks(checks: &Checks, details: bool, format: Format) -> String {
    let passed = checks
        .firmware
        .iter()
        .filter(|f| f.code() == "PASS")
        .count();
    let total = checks.firmware.len();
    let verdict = match checks.exit_code() {
        0 => "PASS",
        1 => "FAIL",
        _ => "NOT_CHECKED",
    };
    let mut out = String::new();
    match format {
        Format::Json => {
            let firmware: Vec<Value> = checks.firmware.iter().map(checked_json).collect();
            let value = object([
                ("passed", (checks.exit_code() == 0).into()),
                ("firmware", firmware.into()),
                ("left_out", checks.left_out.clone().into()),
                ("not_accepted", checks.not_accepted.clone().into()),
            ]);
            return document(value);
        }
        Format::Markdown => {
            let _ = writeln!(out, "## StackCheck: {verdict}");
            for f in &checks.firmware {
                let _ = writeln!(
                    out,
                    "\n### {}: {}\n\n| Check | Result |\n|---|---|",
                    cell(&f.path),
                    f.code()
                );
                for (what, result) in summary(f) {
                    let _ = writeln!(out, "| {what} | {} |", cell(&result));
                }
                for note in f.failed.iter().chain(&f.notes) {
                    let _ = writeln!(out, "\n{}", cell(note));
                }
                for a in &f.accepted {
                    let code = a.issue.status.code();
                    let (name, reason) = (cell(&a.name), cell(&a.reason));
                    let _ = writeln!(out, "\nAccepted {code} in {name}: {reason}");
                }
                for part in parts(f, format) {
                    out += "\n";
                    out += &part.replace("### StackCheck", "#### StackCheck");
                }
            }
            for left in &checks.left_out {
                let _ = writeln!(out, "\nLeft out {}", cell(left));
            }
            for entry in &checks.not_accepted {
                let _ = writeln!(out, "\n{}", cell(entry));
            }
            return out;
        }
        Format::Text | Format::Github => {}
    }
    for f in &checks.firmware {
        let _ = writeln!(out, "[{}] {}", f.code(), clean(&f.path));
        for same in &f.same {
            let _ = writeln!(out, "  Same file: {}", clean(same));
        }
        for (what, result) in summary(f) {
            let _ = writeln!(out, "  {what:<12} {}", clean(&result));
        }
        for reason in &f.failed {
            let _ = writeln!(out, "  Not checked: {}", clean(reason));
        }
        for note in &f.notes {
            let _ = writeln!(out, "  Note: {}", clean(note));
        }
        for a in &f.accepted {
            let code = a.issue.status.code();
            let (name, reason) = (clean(&a.name), clean(&a.reason));
            let _ = writeln!(out, "  Accepted [{code}] {name}: {reason}");
        }
        if details {
            for part in parts(f, Format::Text) {
                let _ = write!(out, "\n{part}");
            }
        } else {
            if let Some((mcu, verdict, reasons)) = f.fits.as_ref().filter(|_| !f.fits()) {
                let reasons = reasons.join(" ");
                let _ = writeln!(out, "\n  [{}] {}\n    {reasons}", verdict.code(), mcu.name);
            }
            for (name, issue) in f.issues() {
                let _ = writeln!(
                    out,
                    "\n  [{}] {}\n    {}",
                    issue.status.code(),
                    clean(&name),
                    clean(&issue.message)
                );
                out += &place(issue, "    ");
            }
        }
        out.push('\n');
    }
    for left in &checks.left_out {
        let _ = writeln!(out, "Left out {}", clean(left));
    }
    for entry in &checks.not_accepted {
        let _ = writeln!(out, "{}", clean(entry));
    }
    let hidden: usize = checks.firmware.iter().map(hidden_notes).sum();
    if hidden > 0 && !details {
        let _ = writeln!(
            out,
            "Notes about the checks: {hidden}. Add --details to see them."
        );
    }
    let _ = writeln!(out, "{passed} of {total} firmware files passed.\n{verdict}");
    if format == Format::Github {
        out = without_commands(&out);
        for f in &checks.firmware {
            if let Some((mcu, verdict, reasons)) = f.fits.as_ref().filter(|_| !f.fits()) {
                let title = format!("StackCheck {}", verdict.code());
                let text = format!("{}: {}: {}", f.path, mcu.name, reasons.join(" "));
                out += &annotation(&title, &text);
            }
            for (name, issue) in f.issues() {
                let title = format!("StackCheck {}", issue.status.code());
                let text = format!("{}: {name}: {}", f.path, issue.message);
                out += &annotation_at(&title, &text, issue.place.as_ref());
            }
            for reason in &f.failed {
                out += &annotation("StackCheck NOT_CHECKED", &format!("{}: {reason}", f.path));
            }
        }
    }
    out
}

fn hidden_notes(f: &Checked) -> usize {
    let tasks = f.tasks.iter().flatten().map(|r| r.notes.len());
    let interrupts = f.interrupts.iter().map(|found| {
        let rows = found.rows.iter().map(|r| r.notes.len());
        found.stack.notes.len() + rows.sum::<usize>()
    });
    let dma = f.dma.iter().map(|found| {
        let rows = found.rows.iter().map(|r| r.notes.len());
        found.notes.len() + rows.sum::<usize>()
    });
    let startup = f.startup.iter().map(|found| found.notes.len());
    let heap = f.heap.iter().map(|found| found.notes.len());
    tasks
        .chain(interrupts)
        .chain(dma)
        .chain(startup)
        .chain(heap)
        .sum()
}

/// One line for each check.
fn summary(f: &Checked) -> Vec<(&'static str, String)> {
    let count = |all: usize, bad: usize| match bad {
        0 if !f.accepted.is_empty() => format!("{all} checked, no new problems"),
        0 => format!("{all} checked, all right"),
        _ => format!("{all} checked, {bad} with problems"),
    };
    let mut lines = Vec::new();
    if let Some(need) = &f.need {
        let sizes = match f.usage {
            0 => "no .su files, so upper limits from the machine code".to_owned(),
            n => format!("from {n} .su files and the machine code"),
        };
        lines.push(("Stack sizes", sizes));
        let mut text = match &f.fits {
            Some((mcu, ..)) => format!(
                "flash {} of {}, RAM {} of {} on {}",
                show(need.flash),
                show(mcu.flash),
                show(need.ram),
                show(mcu.ram + mcu.extra_ram),
                mcu.name
            ),
            None => format!("flash {}, RAM {}", show(need.flash), show(need.ram)),
        };
        if !f.fits() {
            text += ", does not fit";
        }
        lines.push(("Memory", text));
    }
    if let Some(rows) = &f.tasks {
        let bad = rows.iter().filter(|r| r.status() != Status::Ok).count();
        lines.push(("Tasks", count(rows.len(), bad)));
    } else if f.failed.is_empty() {
        lines.push(("Tasks", "no FreeRTOS or Zephyr found".into()));
    }
    if let Some(found) = &f.interrupts {
        let bad = found.rows.iter().filter(|r| !r.issues.is_empty()).count();
        lines.push(("Interrupts", count(found.rows.len(), bad)));
        let stack = &found.stack;
        let size = stack.size.map_or("unknown size".into(), show);
        let mut text = format!("needs {} of {size}", show(stack.needs));
        if !stack.issues.is_empty() {
            text += ", with problems";
        }
        lines.push(("Main stack", text));
    }
    if let Some(found) = f.dma.as_ref().filter(|d| !d.rows.is_empty()) {
        let bad = found.rows.iter().filter(|r| !r.issues.is_empty()).count();
        let text = match found.is_open() {
            true => format!("{} found, not checked", found.rows.len()),
            false => count(found.rows.len(), bad),
        };
        lines.push(("DMA buffers", text));
    }
    if let Some(found) = &f.heap {
        let size = found
            .usable
            .map_or("unknown size".into(), |b| show(b.into()));
        let mut text = format!("needs at least {} of {size}", show(found.needs.into()));
        if !found.passed() {
            text += ", too small";
        }
        lines.push(("RTOS heap", text));
    }
    if f.startup.as_ref().is_some_and(|s| !s.passed()) {
        lines.push(("Startup", "stops without a debugger".into()));
    }
    let [known, partly, open] = f.pointers;
    if known + partly + open > 0 {
        let text = format!("{known} calls known, {partly} partly known, {open} open");
        lines.push(("Pointers", text));
    }
    lines
}

/// The output of the single checks.
fn parts(f: &Checked, format: Format) -> Vec<String> {
    let rows = f.tasks.as_ref().filter(|rows| !rows.is_empty());
    let tasks_ = rows.map(|rows| tasks(rows, &[], true, format));
    let interrupts_ = f.interrupts.as_ref().map(|found| interrupts(found, format));
    let memory_ = f.need.as_ref().zip(f.fits.as_ref());
    let memory_ = memory_.map(|(need, row)| memory(need, std::slice::from_ref(row), true, format));
    let dma_ = f.dma.as_ref().filter(|d| !d.rows.is_empty());
    let dma_ = dma_.map(|found| dma(found, format));
    let startup_ = f.startup.as_ref().filter(|s| **s != Startup::default());
    let startup_ = startup_.map(|found| startup(found, format));
    let heap_ = f.heap.as_ref().map(|found| heap(found, format));
    [memory_, tasks_, heap_, interrupts_, startup_, dma_]
        .into_iter()
        .flatten()
        .collect()
}

/// The results for an AI agent: problems in full, the rest in one line each.
pub fn brief(checks: &Checks) -> Value {
    const MOST: usize = 50;
    let one = |f: &Checked| {
        let issues = f.issues();
        let problems = issues.iter().take(MOST).map(|(name, issue)| {
            object([
                ("where", clean(name).into()),
                ("result", issue.status.code().into()),
                ("message", clean(&issue.message).into()),
                (
                    "at",
                    issue.place.as_ref().map(|p| clean(&p.to_string())).into(),
                ),
            ])
        });
        let lines = summary(f).into_iter();
        let lines = lines.map(|(what, text)| (what.to_owned(), clean(&text).into()));
        let fits = f.fits.as_ref().filter(|_| !f.fits());
        object([
            ("file", clean(&f.path).into()),
            ("result", f.code().into()),
            ("checks", Value::Object(lines.collect())),
            ("problems", problems.collect::<Vec<_>>().into()),
            ("problems_in_all", (issues.len() as u64).into()),
            (
                "does_not_fit",
                fits.map(|(_, _, why)| clean(&why.join(" "))).into(),
            ),
            (
                "not_checked",
                f.failed.iter().map(|w| clean(w)).collect::<Vec<_>>().into(),
            ),
            ("accepted", accepted_json(f, ["where", "result"])),
            ("notes", (hidden_notes(f) as u64).into()),
        ])
    };
    object([
        ("passed", (checks.exit_code() == 0).into()),
        (
            "firmware",
            checks.firmware.iter().map(one).collect::<Vec<_>>().into(),
        ),
        (
            "left_out",
            checks
                .left_out
                .iter()
                .map(|w| clean(w))
                .collect::<Vec<_>>()
                .into(),
        ),
        (
            "not_accepted",
            checks
                .not_accepted
                .iter()
                .map(|w| clean(w))
                .collect::<Vec<_>>()
                .into(),
        ),
    ])
}

/// `name` and `status` are what the two fields are called.
fn accepted_json(f: &Checked, [name, status]: [&str; 2]) -> Value {
    let one = |a: &Covered| {
        object([
            (name, clean(&a.name).into()),
            (status, a.issue.status.code().into()),
            ("message", clean(&a.issue.message).into()),
            ("reason", clean(&a.reason).into()),
        ])
    };
    f.accepted.iter().map(one).collect::<Vec<_>>().into()
}

fn checked_json(f: &Checked) -> Value {
    // The same objects that the single checks print.
    // The version is at the top.
    let part = |text: String| match crate::json::parse(text.as_bytes()) {
        Ok(Value::Object(mut members)) => {
            members.retain(|(name, _)| name != "schema_version");
            Value::Object(members)
        }
        _ => Value::Null,
    };
    let tasks_ = f
        .tasks
        .as_ref()
        .map(|rows| part(tasks(rows, &[], true, Format::Json)));
    let interrupts_ = f
        .interrupts
        .as_ref()
        .map(|found| part(interrupts(found, Format::Json)));
    let memory_ = f.need.as_ref().map(|need| {
        let rows: Vec<MemoryRow> = f.fits.iter().cloned().collect();
        part(memory(need, &rows, f.fits.is_some(), Format::Json))
    });
    let dma_ = f.dma.as_ref().map(|d| part(dma(d, Format::Json)));
    let startup_ = f.startup.as_ref().map(|s| part(startup(s, Format::Json)));
    let heap_ = f.heap.as_ref().map(|h| part(heap(h, Format::Json)));
    let [known, partly, open] = f.pointers.map(|n| n as u64);
    object([
        ("file", f.path.clone().into()),
        ("status", f.code().into()),
        ("same_files", f.same.clone().into()),
        ("su_files", (f.usage as u64).into()),
        ("memory", memory_.unwrap_or(Value::Null)),
        ("tasks", tasks_.unwrap_or(Value::Null)),
        ("interrupts", interrupts_.unwrap_or(Value::Null)),
        ("dma", dma_.unwrap_or(Value::Null)),
        ("startup", startup_.unwrap_or(Value::Null)),
        ("heap", heap_.unwrap_or(Value::Null)),
        (
            "pointer_calls",
            object([
                ("known", known.into()),
                ("partly", partly.into()),
                ("open", open.into()),
            ]),
        ),
        ("not_checked", f.failed.clone().into()),
        ("accepted", accepted_json(f, ["name", "status"])),
        ("notes", f.notes.clone().into()),
    ])
}

/// Whether each firmware needs less memory than before.
pub fn savings(found: &[(&Pair, Saving)], details: bool, format: Format) -> String {
    if format == Format::Json {
        let changes = |all: &[Change]| -> Vec<Value> { all.iter().map(change_json).collect() };
        let list = found.iter().map(|(pair, saving)| {
            object([
                ("file", clean(pair.path()).into()),
                ("result", saving.verdict.code().into()),
                ("saved", (saving.verdict == savings::Verdict::Saved).into()),
                ("changes", changes(&saving.changes).into()),
                ("gone", changes(&saving.gone).into()),
                ("reasons", saving.reasons.clone().into()),
            ])
        });
        return document(object([("firmware", list.collect::<Vec<_>>().into())]));
    }
    let markdown = format == Format::Markdown;
    let (new_line, item) = if markdown { ("\n", "- ") } else { ("", "  ") };
    let shown = |text: &str| if markdown { cell(text) } else { clean(text) };
    let mut out = String::new();
    for (pair, saving) in found {
        let code = saving.verdict.code();
        let _ = writeln!(out, "[{code}] {}{new_line}", shown(pair.path()));
        for sum in saving.sums() {
            let _ = writeln!(out, "{item}{}", shown(&sum));
        }
        let most = if details { saving.gone.len() } else { LARGEST };
        for gone in saving.gone.iter().take(most) {
            let what = if gone.new.is_none() {
                "Gone"
            } else {
                "Empty now"
            };
            let size = show(gone.old.unwrap_or(0));
            let _ = writeln!(out, "{item}{what}: {} ({size})", shown(&gone.name));
        }
        if saving.gone.len() > most {
            let more = saving.gone.len() - most;
            let _ = writeln!(out, "{item}and {more} more; add --details to see them");
        }
        for reason in &saving.reasons {
            let _ = writeln!(out, "{item}{}", shown(reason));
        }
        out.push('\n');
    }
    out
}

/// What changed between two builds.
pub fn builds(pairs: &[Pair], details: bool, format: Format) -> String {
    let verdict = match builds::exit_code(pairs) {
        0 => "PASS",
        1 => "FAIL",
        _ => "NOT_CHECKED",
    };
    let mut out = String::new();
    if format == Format::Json {
        let list: Vec<Value> = pairs.iter().map(pair_json).collect();
        let value = object([
            ("passed", (verdict == "PASS").into()),
            ("firmware", list.into()),
        ]);
        return document(value);
    }
    let markdown = format == Format::Markdown;
    if markdown {
        let _ = writeln!(out, "## StackCheck changes: {verdict}");
    }
    let shown = |text: &str| if markdown { cell(text) } else { clean(text) };
    for p in pairs {
        if markdown {
            let _ = writeln!(out, "\n### {}: {}", shown(p.path()), p.code());
        } else {
            let _ = writeln!(out, "[{}] {}", p.code(), shown(p.path()));
        }
        if let (Some(old), Some(new)) = (&p.old_path, &p.new_path) {
            if old != new {
                let _ = writeln!(
                    out,
                    "{}Compared with {}",
                    if markdown { "\n" } else { "  " },
                    shown(old)
                );
            }
        }
        // Without its own value, a total could not be read.
        let mut rows: Vec<&Change> = p
            .totals
            .iter()
            .filter(|t| t.old.or(t.new).is_some())
            .collect();
        rows.extend(p.stacks.iter().filter(|s| details || s.by() != 0));
        out += &change_table(&rows, "Needs", markdown);
        if p.old_path.is_some() && !p.stacks.is_empty() && p.stacks.iter().all(|s| s.by() == 0) {
            let _ = writeln!(
                out,
                "{}No task needs more or less stack.",
                if markdown { "\n" } else { "\n  " }
            );
        }
        for (kind, what) in ["flash", "RAM"].into_iter().enumerate() {
            let all = &p.causes[kind];
            if all.is_empty() && p.unnamed[kind] == 0 || p.old_path.is_none() {
                continue;
            }
            let most = if details {
                all.len()
            } else {
                all.len().min(LARGEST)
            };
            let title = format!("Changes in {what}");
            out += &change_table(&all[..most].iter().collect::<Vec<_>>(), &title, markdown);
            let mut rest = Vec::new();
            if all.len() > most {
                let sum: i128 = all[most..].iter().map(Change::by).sum();
                rest.push(format!("{} smaller changes: {sum:+} B", all.len() - most));
            }
            if p.unnamed[kind] != 0 {
                let text = "without a name, such as strings and padding";
                rest.push(format!("{:+} B {text}", p.unnamed[kind]));
            }
            for line in rest {
                let _ = writeln!(out, "{}{line}", if markdown { "\n" } else { "  " });
            }
        }
        for (title, problems) in [("New problems", &p.new_problems), ("Solved", &p.solved)] {
            if problems.is_empty() {
                continue;
            }
            let _ = writeln!(
                out,
                "{}",
                if markdown {
                    format!("\n**{title}**\n")
                } else {
                    format!("\n  {title}")
                }
            );
            for Problem {
                name,
                code,
                message,
            } in problems
            {
                let (name, message) = (shown(name), shown(message));
                let _ = match (markdown, title) {
                    (true, "Solved") => writeln!(out, "- {} {name}", cell(code)),
                    (true, _) => writeln!(out, "- **{}** {name}: {message}", cell(code)),
                    (false, "Solved") => writeln!(out, "  [{code}] {name}"),
                    (false, _) => writeln!(out, "  [{code}] {name}\n    {message}"),
                };
            }
        }
        let start = if markdown { "\n" } else { "  " };
        if !markdown && !(p.failed.is_empty() && p.notes.is_empty() && p.remaining == 0) {
            out.push('\n');
        }
        for reason in &p.failed {
            let _ = writeln!(out, "{start}Not checked: {}", shown(reason));
        }
        for note in &p.notes {
            let _ = writeln!(out, "{start}Note: {}", shown(note));
        }
        if p.remaining > 0 {
            let _ = writeln!(
                out,
                "{start}Problems in both builds: {}. Show them with stackcheck check.",
                p.remaining
            );
        }
        if !markdown {
            out.push('\n');
        }
    }
    if markdown {
        return out;
    }
    let _ = writeln!(out, "{verdict}");
    if format == Format::Github {
        out = without_commands(&out);
        for p in pairs {
            for Problem {
                name,
                code,
                message,
            } in &p.new_problems
            {
                let text = format!("{}: {name}: {message}", p.path());
                out += &annotation(&format!("StackCheck {code}"), &text);
            }
            for reason in &p.failed {
                out += &annotation("StackCheck NOT_CHECKED", &format!("{}: {reason}", p.path()));
            }
        }
    }
    out
}

/// Without `--details`, at most this many causes are shown.
const LARGEST: usize = 10;

fn change_table(rows: &[&Change], title: &str, markdown: bool) -> String {
    let mut out = String::new();
    if rows.is_empty() {
        return out;
    }
    let old = |c: &Change| c.old.map_or("new".into(), show);
    let new = |c: &Change| c.new.map_or("removed".into(), show);
    let by = |c: &Change| format!("{:+} B", c.by());
    if markdown {
        let _ = writeln!(
            out,
            "\n| {title} | Old | New | Change |\n|---|---:|---:|---:|"
        );
        for c in rows {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} |",
                cell(&c.name),
                old(c),
                new(c),
                by(c)
            );
        }
        return out;
    }
    let names: Vec<String> = rows.iter().map(|c| clean(&c.name)).collect();
    let lengths = names.iter().map(|n| n.chars().count());
    let width = lengths.chain([title.len()]).max().unwrap_or(0).min(60);
    let _ = writeln!(
        out,
        "\n  {title:<width$} {:>10} {:>10} {:>10}",
        "Old", "New", "Change"
    );
    for (c, name) in rows.iter().zip(&names) {
        let _ = writeln!(
            out,
            "  {name:<width$} {:>10} {:>10} {:>10}",
            old(c),
            new(c),
            by(c)
        );
    }
    out
}

fn change_json(change: &Change) -> Value {
    object([
        ("name", change.name.clone().into()),
        ("old_bytes", change.old.into()),
        ("new_bytes", change.new.into()),
    ])
}

fn pair_json(p: &Pair) -> Value {
    let changes =
        |all: &[Change]| -> Value { all.iter().map(change_json).collect::<Vec<_>>().into() };
    let problems = |all: &[Problem]| -> Value {
        let one = |p: &Problem| {
            object([
                ("name", p.name.clone().into()),
                ("status", p.code.into()),
                ("message", p.message.clone().into()),
            ])
        };
        all.iter().map(one).collect::<Vec<_>>().into()
    };
    object([
        ("old_file", p.old_path.clone().into()),
        ("new_file", p.new_path.clone().into()),
        ("status", p.code().into()),
        ("totals", changes(&p.totals)),
        ("stacks", changes(&p.stacks)),
        ("flash_changes", changes(&p.causes[0])),
        ("ram_changes", changes(&p.causes[1])),
        ("new_problems", problems(&p.new_problems)),
        ("solved_problems", problems(&p.solved)),
        ("problems_in_both", (p.remaining as u64).into()),
        ("not_checked", p.failed.clone().into()),
        ("notes", p.notes.clone().into()),
    ])
}

/// The functions that need the most stack.
pub fn deepest(found: &Deepest, format: Format) -> String {
    let reasons = |l: &Limits| -> Vec<(&'static str, Vec<String>)> {
        let names = |set: &BTreeSet<String>| set.iter().cloned().collect::<Vec<_>>();
        [
            ("calls through pointers", names(&l.indirect)),
            ("recursion, counted once", names(&l.recursive)),
            ("no fixed limit", names(&l.unbounded)),
            ("size not known", names(&(&l.unknown | &l.unread))),
        ]
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .collect()
    };
    if format == Format::Json {
        let rows = found.rows.iter().map(|r| {
            let limits = reasons(&r.limits).into_iter();
            object([
                ("function", r.function.clone().into()),
                ("address", hex(r.address).into()),
                ("own_bytes", r.own.into()),
                ("stack_bytes", r.bytes.into()),
                ("minimum_only", (!r.limits.is_empty()).into()),
                ("path", r.path.clone().into()),
                (
                    "not_counted",
                    limits
                        .map(|(reason, names)| {
                            object([("reason", reason.into()), ("functions", names.into())])
                        })
                        .collect::<Vec<_>>()
                        .into(),
                ),
            ])
        });
        let value = object([
            ("functions", rows.collect::<Vec<_>>().into()),
            ("all_functions", (found.all as u64).into()),
            ("minimum_only", (found.open as u64).into()),
        ]);
        return document(value);
    }
    let total = |r: &deepest::Row| match r.limits.is_empty() {
        true => format!("{} B", r.bytes),
        false => format!("at least {} B", r.bytes),
    };
    let mut out = String::new();
    if format == Format::Markdown {
        out += "### StackCheck deepest\n\n| Function | With calls | Own | Deepest calls |\n|---|---:|---:|---|\n";
        for r in &found.rows {
            let _ = writeln!(
                out,
                "| {} | {} | {} B | {} |",
                cell(&r.function),
                total(r),
                r.own,
                cell(&r.path.join(" -> "))
            );
        }
        return out;
    }
    for r in &found.rows {
        let _ = writeln!(
            out,
            "{}  {}, own frame {} B\n  {}",
            clean(&r.function),
            total(r),
            r.own,
            clean(&r.path.join(" -> "))
        );
        for (reason, names) in reasons(&r.limits) {
            let _ = writeln!(
                out,
                "  Not counted: {reason} ({})",
                clean(&shorten(&names, 4))
            );
        }
    }
    let _ = writeln!(
        out,
        "\n{} of {} functions shown. For {} of them all, the size is only a minimum.",
        found.rows.len(),
        found.all,
        found.open
    );
    out
}

/// Calls through function pointers, and where they lead.
pub fn pointers(found: &pointers::List, format: Format) -> String {
    const SHOWN: usize = 8;
    let target = |t: &pointers::Target| {
        object([
            ("function", t.name.clone().into()),
            ("address", format!("0x{:X}", t.address).into()),
            ("stack_bytes", t.bytes.into()),
        ])
    };
    let places = |r: &pointers::Row| -> Vec<String> {
        r.addresses.iter().map(|a| format!("0x{a:X}")).collect()
    };
    let names = |all: &[pointers::Target], most: usize| {
        let shown = all.iter().take(most);
        let mut text: Vec<String> = shown
            .map(|t| format!("{} ({} B)", clean(&t.name), t.bytes))
            .collect();
        if all.len() > most {
            text.push(format!("{} more", all.len() - most));
        }
        text.join(", ")
    };
    let mut out = String::new();
    if format == Format::Json {
        let calls = found.calls.iter().map(|r| {
            object([
                ("caller", r.caller.clone().into()),
                ("result", r.code().into()),
                ("addresses", places(r).into()),
                ("from", r.origin.clone().into()),
                (
                    "targets",
                    r.targets.iter().map(target).collect::<Vec<_>>().into(),
                ),
            ])
        });
        let candidates = found.candidates.iter().map(target);
        let value = object([
            ("calls", calls.collect::<Vec<_>>().into()),
            ("candidates", candidates.collect::<Vec<_>>().into()),
        ]);
        return document(value);
    }
    if format == Format::Markdown {
        out += "### StackCheck pointers\n\n| Caller | Calls | Result | Pointer from | Leads to |\n|---|---:|---|---|---|\n";
        for r in &found.calls {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                cell(&r.caller),
                r.addresses.len(),
                r.code(),
                cell(&r.origin),
                cell(&names(&r.targets, SHOWN))
            );
        }
        return out;
    }
    for r in &found.calls {
        let _ = writeln!(
            out,
            "[{}] {}  {}\n  Pointer from {}",
            r.code(),
            clean(&r.caller),
            shorten(&places(r), 4),
            clean(&r.origin)
        );
        if !r.targets.is_empty() {
            let _ = writeln!(out, "  Leads to {}", names(&r.targets, usize::MAX));
        }
    }
    let count = |code: &str| {
        let rows = found.calls.iter().filter(|r| r.code() == code);
        rows.map(|r| r.addresses.len()).sum::<usize>()
    };
    if !found.calls.is_empty() {
        out.push('\n');
    }
    let _ = writeln!(
        out,
        "{} calls through pointers: {} known, {} partly known, {} open.",
        found.calls.iter().map(|r| r.addresses.len()).sum::<usize>(),
        count("KNOWN"),
        count("PARTLY"),
        count("OPEN")
    );
    if count("PARTLY") > 0 {
        out += "PARTLY: these are stored there, but other code may store more.\n";
    }
    if !found.candidates.is_empty() {
        let _ = writeln!(
            out,
            "The firmware uses the address of these functions, so pointers may lead to them: {}.\nAfter checking the source, add --call \"CALLER->CALLEE\".",
            names(&found.candidates, SHOWN)
        );
    }
    if format == Format::Github {
        out = without_commands(&out);
    }
    out
}

fn shorten(all: &[String], most: usize) -> String {
    let more = all.len().saturating_sub(most);
    let shown = all[..all.len() - more].join(", ");
    match more {
        0 => shown,
        _ => format!("{shown} and {more} more"),
    }
}

fn issue_json(issue: &Issue) -> Value {
    object([
        ("status", issue.status.code().into()),
        ("message", issue.message.clone().into()),
        ("file", issue.place.as_ref().map(|p| p.file.clone()).into()),
        (
            "line",
            issue.place.as_ref().map(|p| u64::from(p.line)).into(),
        ),
    ])
}

/// GitHub runs commands found in the log: lines that start with `::`, and
/// `##[` anywhere. A crafted symbol name could contain either.
fn without_commands(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let line = line.replace("##[", "## [");
        if line.trim_start().starts_with("::") {
            out.push_str("| ");
        }
        out.push_str(&line);
        out.push('\n');
    }
    out
}

pub type MemoryRow = (Mcu, Verdict, Vec<String>);

/// `checked` is false when all known microcontrollers are only listed.
pub fn memory(need: &Need, rows: &[MemoryRow], checked: bool, format: Format) -> String {
    let passed = rows.iter().all(|r| r.1 == Verdict::Fits);
    let mut out = String::new();
    let of = |part: u64, whole: u64| format!("{} ({}%)", show(whole), percent(part, whole));
    match format {
        Format::Json => {
            let list = rows.iter().map(|(mcu, verdict, reasons)| {
                object([
                    ("mcu", mcu.name.clone().into()),
                    ("board", mcu.board.clone().into()),
                    ("flash_bytes", mcu.flash.into()),
                    ("ram_bytes", mcu.ram.into()),
                    ("extra_ram_bytes", mcu.extra_ram.into()),
                    ("status", verdict.code().into()),
                    ("reasons", reasons.clone().into()),
                ])
            });
            let sections = need.parts.iter().map(|p| {
                object([
                    ("name", p.name.clone().into()),
                    ("address", hex(p.address).into()),
                    ("bytes", p.size.into()),
                    ("flash", p.flash.into()),
                    ("ram", p.ram.into()),
                ])
            });
            let value = object([
                ("passed", checked.then_some(passed).into()),
                ("flash_needed", need.flash.into()),
                ("ram_needed", need.ram.into()),
                ("microcontrollers", list.collect::<Vec<_>>().into()),
                ("sections", sections.collect::<Vec<_>>().into()),
            ]);
            return document(value);
        }
        Format::Markdown => {
            let title = if checked { verdict(passed) } else { "listed" };
            let _ = writeln!(
                out,
                "### StackCheck memory: {title}\n\nThe firmware needs {} of flash and {} of RAM.\n\n\
                 | Microcontroller | Flash | RAM | Result | Details |\n|---|---:|---:|---|---|",
                show(need.flash),
                show(need.ram)
            );
            for (mcu, verdict, reasons) in rows {
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} | {} |",
                    cell(&mcu.name),
                    of(need.flash, mcu.flash),
                    of(need.ram, mcu.ram + mcu.extra_ram),
                    verdict.code(),
                    cell(&reasons.join(" "))
                );
            }
            return out;
        }
        Format::Text | Format::Github => {}
    }
    let _ = writeln!(
        out,
        "The firmware needs\n  Flash {:>9}\n  RAM   {:>9}",
        show(need.flash),
        show(need.ram)
    );
    if !checked {
        let _ = writeln!(
            out,
            "\n{:<18} {:<19} {:>15} {:>15}  Result",
            "Microcontroller", "Board", "Flash", "RAM"
        );
        for (mcu, verdict, _) in rows {
            let _ = writeln!(
                out,
                "{:<18} {:<19} {:>15} {:>15}  {}",
                mcu.name,
                mcu.board,
                of(need.flash, mcu.flash),
                of(need.ram, mcu.ram + mcu.extra_ram),
                verdict.code()
            );
        }
        out += "\nCheck one with --mcu NAME.\n";
    }
    for (mcu, status, reasons) in rows.iter().filter(|_| checked) {
        let _ = writeln!(out, "[{}] {}", status.code(), mcu.name);
        let ram = mcu.ram + mcu.extra_ram;
        for (what, needed, there) in [("Flash", need.flash, mcu.flash), ("RAM", need.ram, ram)] {
            let _ = writeln!(
                out,
                "  {what:<5} {} of {} used, {} free",
                show(needed),
                of(needed, there),
                show(there.saturating_sub(needed))
            );
        }
        for reason in reasons {
            let _ = writeln!(out, "  {reason}");
        }
        let _ = writeln!(out, "  {MEMORY_LIMITS}\n{}", verdict(passed));
        if format == Format::Github && !passed {
            let title = format!("StackCheck {}", status.code());
            out += &annotation(&title, &format!("{}: {}", mcu.name, reasons.join(" ")));
        }
    }
    out
}

pub const MEMORY_LIMITS: &str = "Not counted: the main stack and a heap that grows while running, \
unless your linker script reserves them. Pins and drivers are not checked.";

pub fn dma(found: &Dma, format: Format) -> String {
    let title = match (found.is_open(), found.rows.is_empty()) {
        (true, _) => "NOT_CHECKED",
        (_, true) => "NOTHING_FOUND",
        _ => verdict(found.passed()),
    };
    let result = |r: &crate::dma::Row| match found.is_open() {
        true => "NOT_CHECKED",
        false => r.status().code(),
    };
    let place = |r: &crate::dma::Row| r.address.map(hex);
    let mut out = String::new();
    match format {
        Format::Json => {
            let rows = found.rows.iter().map(|r| {
                let issues = r.issues.iter().map(issue_json);
                object([
                    ("function", r.function.clone().into()),
                    ("status", result(r).into()),
                    ("used_by", r.user.clone().into()),
                    ("buffer", r.buffer.clone().into()),
                    ("address", place(r).into()),
                    ("issues", issues.collect::<Vec<_>>().into()),
                    ("notes", r.notes.clone().into()),
                ])
            });
            let value = object([
                (
                    "passed",
                    (!found.is_open() && found.passed() && !found.rows.is_empty()).into(),
                ),
                ("result", title.into()),
                ("microcontroller", found.chip.clone().into()),
                ("buffers", rows.collect::<Vec<_>>().into()),
                ("notes", found.notes.clone().into()),
            ]);
            return document(value);
        }
        Format::Markdown => {
            let _ = writeln!(
                out,
                "### StackCheck DMA buffers: {title}\n\n| Function | Buffer | Address | Used by | Result | Details |\n|---|---|---|---|---|---|"
            );
            for r in &found.rows {
                let messages = r.issues.iter().map(with_place);
                let details: Vec<String> = messages.chain(r.notes.iter().cloned()).collect();
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} | {} | {} |",
                    cell(&r.function),
                    cell(&r.buffer),
                    place(r).unwrap_or("-".into()),
                    cell(&r.user),
                    result(r),
                    cell(&details.join(" "))
                );
            }
            for note in &found.notes {
                let _ = writeln!(out, "\n{}", cell(note));
            }
            return out;
        }
        Format::Text | Format::Github => {}
    }
    for r in &found.rows {
        let _ = writeln!(out, "[{}] {}", result(r), clean(&r.function));
        let place = place(r).map_or(String::new(), |at| format!(" at {at}"));
        let _ = writeln!(out, "  {}{place}, for {}", clean(&r.buffer), clean(&r.user));
        for issue in &r.issues {
            let _ = writeln!(out, "  {}", clean(&issue.message));
            out += &self::place(issue, "  ");
        }
        for note in &r.notes {
            let _ = writeln!(out, "  Note: {}", clean(note));
        }
    }
    if found.rows.is_empty() {
        out += "No buffers for DMA found. Only STM32 firmware is searched.\n";
    } else {
        out.push('\n');
    }
    if !found.chip.is_empty() {
        let _ = writeln!(out, "Microcontroller: {}", clean(&found.chip));
    }
    for note in &found.notes {
        let _ = writeln!(out, "Note: {}", clean(note));
    }
    if found.is_open() {
        out += "It is not known which microcontroller this is, so nothing was checked. Add --mcu NAME.\n";
    }
    let _ = writeln!(out, "{title}");
    if format == Format::Github {
        out = without_commands(&out);
        for r in &found.rows {
            for issue in &r.issues {
                let title = format!("StackCheck {}", issue.status.code());
                out += &annotation_at(
                    &title,
                    &format!("{}: {}", r.function, issue.message),
                    issue.place.as_ref(),
                );
            }
        }
        if found.is_open() {
            out += &annotation("StackCheck NOT_CHECKED", "DMA buffers: add --mcu NAME");
        }
    }
    out
}

/// What FreeRTOS's heap has to hold.
pub fn heap(found: &Heap, format: Format) -> String {
    let title = match (found.usable, found.passed()) {
        (None, _) => "NOT_CHECKED",
        (_, passed) => verdict(passed),
    };
    let size = |bytes: Option<u32>| bytes.map(u64::from);
    let mut out = String::new();
    match format {
        Format::Json => {
            let requests = found.requests.iter().map(|r| {
                object([
                    ("what", r.what.clone().into()),
                    ("function", r.function.clone().into()),
                    ("bytes", u64::from(r.bytes).into()),
                    ("by_task", r.by_task.into()),
                ])
            });
            let issues = found.issues.iter().map(issue_json);
            let value = object([
                ("passed", (found.usable.is_some() && found.passed()).into()),
                ("result", title.into()),
                ("size", size(found.size).into()),
                ("usable", size(found.usable).into()),
                ("needs", u64::from(found.needs).into()),
                ("requests", requests.collect::<Vec<_>>().into()),
                ("issues", issues.collect::<Vec<_>>().into()),
                ("notes", found.notes.clone().into()),
            ]);
            return document(value);
        }
        Format::Markdown => {
            let _ = writeln!(
                out,
                "### StackCheck FreeRTOS heap: {title}\n\n| Bytes | For | Created by |\n|---:|---|---|"
            );
            for (what, function, bytes) in together(found) {
                let _ = writeln!(out, "| {bytes} | {} | {} |", cell(&what), cell(&function));
            }
            let _ = writeln!(out, "\n{}", heap_line(found));
            for issue in &found.issues {
                let _ = writeln!(out, "\n{}: {}", issue.status.code(), cell(&issue.message));
            }
            for note in &found.notes {
                let _ = writeln!(out, "\n{}", cell(note));
            }
            return out;
        }
        Format::Text | Format::Github => {}
    }
    for (what, function, bytes) in together(found) {
        let _ = writeln!(
            out,
            "{bytes:>7} B  {} in {}",
            clean(&what),
            clean(&function)
        );
    }
    let _ = writeln!(out, "\n{}", heap_line(found));
    for issue in &found.issues {
        let _ = writeln!(out, "[{}] {}", issue.status.code(), clean(&issue.message));
    }
    for note in &found.notes {
        let _ = writeln!(out, "Note: {}", clean(note));
    }
    let _ = writeln!(out, "{title}");
    if format == Format::Github {
        out = without_commands(&out);
        for issue in &found.issues {
            let title = format!("StackCheck {}", issue.status.code());
            out += &annotation(&title, &issue.message);
        }
    }
    out
}

fn heap_line(found: &Heap) -> String {
    match found.usable {
        Some(usable) => format!(
            "Needs at least {} of {usable} B that can be used",
            found.needs
        ),
        None => format!("Needs at least {} B", found.needs),
    }
}

/// One line for each creation, which often makes several requests.
fn together(found: &Heap) -> Vec<(String, String, u64)> {
    let mut lines: Vec<(String, String, u64)> = Vec::new();
    for r in &found.requests {
        match lines.last_mut() {
            Some((what, function, bytes))
                if *what == r.what
                    && *function == r.function
                    && (what.contains('(') || r.kernel) =>
            {
                *bytes += u64::from(r.bytes);
            }
            _ => lines.push((r.what.clone(), r.function.clone(), r.bytes.into())),
        }
    }
    lines
}

/// Mistakes that show as soon as the firmware starts.
pub fn startup(found: &Startup, format: Format) -> String {
    let title = verdict(found.passed());
    let issues = || {
        let rows = found.rows.iter();
        rows.flat_map(|r| r.issues.iter().map(move |i| (&r.function, i)))
    };
    let mut out = String::new();
    match format {
        Format::Json => {
            let rows = found.rows.iter().map(|r| {
                let issues = r.issues.iter().map(issue_json);
                object([
                    ("function", r.function.clone().into()),
                    ("issues", issues.collect::<Vec<_>>().into()),
                ])
            });
            let value = object([
                ("passed", found.passed().into()),
                ("functions", rows.collect::<Vec<_>>().into()),
                ("notes", found.notes.clone().into()),
            ]);
            return document(value);
        }
        Format::Markdown => {
            let _ = writeln!(out, "### StackCheck startup: {title}\n");
            if !found.passed() {
                out += "| Function | Result | Details |\n|---|---|---|\n";
            }
            for (function, issue) in issues() {
                let _ = writeln!(
                    out,
                    "| {} | {} | {} |",
                    cell(function),
                    issue.status.code(),
                    cell(&with_place(issue))
                );
            }
            for note in &found.notes {
                let _ = writeln!(out, "\n{}", cell(note));
            }
            return out;
        }
        Format::Text | Format::Github => {}
    }
    for (function, issue) in issues() {
        let _ = writeln!(
            out,
            "[{}] {}\n  {}\n{}",
            issue.status.code(),
            clean(function),
            clean(&issue.message),
            place(issue, "  ")
        );
    }
    for note in &found.notes {
        let _ = writeln!(out, "Note: {}", clean(note));
    }
    let _ = writeln!(out, "{title}");
    if format == Format::Github {
        out = without_commands(&out);
        for (function, issue) in issues() {
            let title = format!("StackCheck {}", issue.status.code());
            out += &annotation_at(
                &title,
                &format!("{function}: {}", issue.message),
                issue.place.as_ref(),
            );
        }
    }
    out
}

pub fn crash(found: &Crash, json: bool) -> String {
    let place = |place: &Place| {
        let near = if place.offset == 0 { "" } else { " + " };
        let offset = match place.offset {
            0 => String::new(),
            offset => format!("0x{offset:x}"),
        };
        let line = place.line.as_ref();
        let line = line.map(|l| format!(" at {}", clean(&l.to_string())));
        let name = clean(&place.function);
        format!("{name}{}", line.unwrap_or(format!("{near}{offset}")))
    };
    if json {
        let place = |place: &Option<Place>| match place {
            None => Value::Null,
            Some(place) => object([
                ("function", clean(&place.function).into()),
                ("address", format!("0x{:08x}", place.address).into()),
                ("offset", u64::from(place.offset).into()),
                ("file", place.line.as_ref().map(|l| clean(&l.file)).into()),
                (
                    "line",
                    place.line.as_ref().map(|l| u64::from(l.line)).into(),
                ),
            ]),
        };
        let cause = |cause: &Cause| {
            object([
                ("bit", cause.bit.into()),
                ("meaning", cause.text.clone().into()),
                ("action", cause.action.into()),
            ])
        };
        let chain = |chain: &Chain| {
            let step = |step: &Step| {
                object([
                    ("place", place(&Some(step.place.clone()))),
                    ("stack_bytes", step.bytes.map(u64::from).into()),
                    ("was_interrupted", step.interrupted.into()),
                ])
            };
            let possible = chain.possible.iter().map(|p| place(&Some(p.clone())));
            object([
                (
                    "steps",
                    chain.steps.iter().map(step).collect::<Vec<_>>().into(),
                ),
                ("end", clean(&chain.end).into()),
                ("start_is_unsure", chain.unsure.into()),
                ("possible", possible.collect::<Vec<_>>().into()),
            ])
        };
        let texts = |all: &[String]| all.iter().map(|s| clean(s)).collect::<Vec<_>>();
        let value = object([
            ("place", place(&found.place)),
            ("place_is_only_near_the_cause", found.place_is_late.into()),
            ("called_from", place(&found.caller)),
            ("calls", found.chain.as_ref().map(chain).into()),
            ("context", found.context.as_deref().map(clean).into()),
            (
                "causes",
                found.causes.iter().map(cause).collect::<Vec<_>>().into(),
            ),
            ("details", texts(&found.details).into()),
            ("notes", texts(&found.notes).into()),
        ]);
        return document(value);
    }
    let mut out = match &found.place {
        Some(at) if found.place_is_late => format!("Crash a little before {}\n", place(at)),
        Some(at) => format!("Crash in {}\n", place(at)),
        None => "Crash at an unknown place\n".into(),
    };
    if let Some(caller) = &found.caller {
        let _ = writeln!(out, "  called from {}", place(caller));
    }
    if let Some(context) = &found.context {
        let _ = writeln!(out, "  {}", clean(context));
    }
    for cause in &found.causes {
        let bit = match cause.bit {
            "" => String::new(),
            bit => format!("[{bit}] "),
        };
        let _ = writeln!(out, "\n{bit}{}\n  {}", clean(&cause.text), cause.action);
    }
    if found.causes.is_empty() {
        out += "\nThe cause is not known.\n";
    }
    if let Some(chain) = &found.chain {
        out += &calls(chain, &place);
    }
    if !found.details.is_empty() {
        out += "\n";
    }
    for detail in &found.details {
        let _ = writeln!(out, "{}", clean(detail));
    }
    if !found.notes.is_empty() {
        out += "\n";
    }
    for note in &found.notes {
        let _ = writeln!(out, "Note: {}", clean(note));
    }
    out
}

pub const UNSURE: &str = "It is not certain where the stack began when it crashed, and another \
                          place would give other calls. Print the 8 words that the processor saved \
                          too, from the stack pointer that the handler got.";

/// The calls in the dump of a stack.
fn calls(chain: &Chain, place: &dyn Fn(&Place) -> String) -> String {
    let mut out = String::new();
    if !chain.steps.is_empty() {
        out += "\nCalls on the stack, the last first:\n";
    }
    for (start, size, times) in chain.rounds() {
        for (number, step) in chain.steps.iter().enumerate().skip(start).take(size) {
            let how = if step.interrupted {
                "  (interrupted here)"
            } else {
                ""
            };
            let bytes = step.bytes.map_or("   ?".into(), |b| format!("{b:4}"));
            let _ = writeln!(out, "  {number:3}  {bytes} B  {}{how}", place(&step.place));
        }
        if times > 1 {
            let what = match size {
                1 => "The last line repeats".to_owned(),
                _ => format!("The last {size} lines repeat"),
            };
            let _ = writeln!(out, "       {what}, {times} times in all.");
        }
    }
    if chain.steps.is_empty() {
        let _ = writeln!(
            out,
            "\nThe calls on the stack could not be followed: {}.",
            clean(&chain.end)
        );
    } else {
        let _ = writeln!(out, "  End: {}.", clean(&chain.end));
        if chain.unsure {
            let _ = writeln!(out, "  {UNSURE}");
        }
    }
    if !chain.possible.is_empty() {
        out += "Return addresses in the dump. Some may be left from earlier calls:\n";
    }
    for one in &chain.possible {
        let _ = writeln!(out, "  {}", place(one));
    }
    out
}

/// `path` and what its map file says.
pub fn maps(maps: &[(String, Map)], details: bool, format: Format) -> String {
    let passed = maps.iter().all(|(_, map)| map.fits());
    if format == Format::Json {
        let list = maps.iter().map(|(path, map)| map_json(path, map));
        let value = object([
            ("passed", passed.into()),
            ("maps", list.collect::<Vec<_>>().into()),
        ]);
        return document(value);
    }
    let markdown = format == Format::Markdown;
    let mut out = String::new();
    if markdown {
        let _ = writeln!(out, "## StackCheck size: {}", verdict(passed));
    }
    for (path, map) in maps {
        let code = if map.fits() { "OK" } else { "TOO_BIG" };
        if markdown {
            let _ = writeln!(out, "\n### {}: {code}\n", cell(path));
            out += "| Memory | Used | Size | Result |\n|---|---:|---:|---|\n";
        } else {
            let _ = writeln!(out, "[{code}] {}", clean(path));
        }
        for region in map.regions.iter().filter(|r| r.used > 0) {
            let (used, size) = (show(region.used), show(region.length));
            let result = result_of(region);
            let name = &region.name;
            if markdown {
                let _ = writeln!(out, "| {} | {used} | {size} | {result} |", cell(name));
            } else {
                let name = clean(name);
                let _ = writeln!(out, "  {name:<12} {used:>9} of {size:>9}  {result}");
            }
        }
        for region in &map.regions {
            let wanted = region.excess() > 0 || details || map.fits();
            if !wanted || region.used == 0 {
                continue;
            }
            if let Some(other) = &region.overlaps {
                let text = format!(
                    "{} begins inside the part that is too much, so what is there can be counted for {0}.",
                    other
                );
                let text = if markdown { cell(&text) } else { clean(&text) };
                let _ = writeln!(out, "\n  Note: {text}");
            }
            let most = if details { usize::MAX } else { LARGEST };
            let files = region
                .files
                .iter()
                .map(|(name, size)| (name.clone(), *size));
            let title = format!("{} by file", region.name);
            out += &size_table(&title, files.collect(), most, markdown);
            let pieces = region.pieces.iter().map(|p| {
                let name = if p.name == p.file {
                    p.name.clone()
                } else {
                    format!("{} ({})", p.name, p.file)
                };
                (name, p.size)
            });
            let title = format!("Largest parts of {}", region.name);
            out += &size_table(&title, pieces.collect(), most, markdown);
        }
        if !map.ideas.is_empty() {
            out += if markdown {
                "\n**Ideas**\n\n"
            } else {
                "\n  Ideas\n"
            };
        }
        for idea in &map.ideas {
            let idea = if markdown { cell(idea) } else { idea.clone() };
            let _ = writeln!(out, "{}- {idea}", if markdown { "" } else { "  " });
        }
        if !markdown {
            out.push('\n');
        }
        let too_big = map.regions.iter().filter(|r| r.excess() > 0);
        for region in too_big.filter(|_| format == Format::Github) {
            let text = format!("{path}: {} is {}", region.name, result_of(region));
            out += &annotation("StackCheck TOO_BIG", &text);
        }
    }
    if !markdown {
        let _ = writeln!(out, "{}", verdict(passed));
    }
    out
}

fn result_of(region: &Region) -> String {
    match region.excess() {
        0 => format!("{} free", show(region.length - region.used)),
        excess => format!("{} too much", show(excess)),
    }
}

fn size_table(title: &str, rows: Vec<(String, u64)>, most: usize, markdown: bool) -> String {
    let mut out = String::new();
    if markdown {
        let _ = writeln!(out, "\n| {} | Size |\n|---|---:|", cell(title));
    } else {
        let _ = writeln!(out, "\n  {}", clean(title));
    }
    let left = rows.iter().skip(most).map(|(_, size)| size).sum::<u64>();
    let more = rows.len().saturating_sub(most);
    let mut rows: Vec<(String, u64)> = rows.into_iter().take(most).collect();
    if more > 0 {
        rows.push((format!("{more} more"), left));
    }
    for (name, size) in rows {
        let _ = if markdown {
            writeln!(out, "| {} | {} |", cell(&name), show(size))
        } else {
            writeln!(out, "  {:>9}  {}", show(size), clean(&name))
        };
    }
    out
}

fn map_json(path: &str, map: &Map) -> Value {
    let regions = map.regions.iter().map(|r| {
        let files = r
            .files
            .iter()
            .map(|(name, size)| object([("name", name.clone().into()), ("bytes", (*size).into())]));
        let pieces = r.pieces.iter().map(|p| {
            object([
                ("name", p.name.clone().into()),
                ("file", p.file.clone().into()),
                ("bytes", p.size.into()),
            ])
        });
        object([
            ("name", r.name.clone().into()),
            ("used", r.used.into()),
            ("size", r.length.into()),
            ("too_much", r.excess().into()),
            ("padding", r.rest.into()),
            ("files", files.collect::<Vec<_>>().into()),
            ("parts", pieces.collect::<Vec<_>>().into()),
        ])
    });
    object([
        ("map", path.into()),
        ("fits", map.fits().into()),
        ("memory", regions.collect::<Vec<_>>().into()),
        ("ideas", map.ideas.clone().into()),
    ])
}
