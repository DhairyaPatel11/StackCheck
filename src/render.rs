//! Turns results into text, JSON, Markdown or GitHub annotations.

use crate::compare::Row;
use crate::elf::{Elf, Function};
use crate::json::{object, Value};
use crate::verify::{Finding, Status};
use std::collections::BTreeMap;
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
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Escapes a GitHub workflow command, so a name cannot inject another one.
fn annotation(title: &str, message: &str) -> String {
    let escape = |text: &str| {
        text.replace('%', "%25")
            .replace('\r', "%0D")
            .replace('\n', "%0A")
    };
    let title = escape(title).replace(':', "%3A").replace(',', "%2C");
    format!("::error title={title}::{}\n", escape(message))
}

/// Control characters in a symbol name could rewrite the terminal.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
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
            return format!("{value}\n");
        }
        Format::Markdown => {
            let _ = writeln!(
                out,
                "### StackCheck: {}\n\n| Function | Reported | Budget | Result | Details |\n|---|---:|---:|---|---|",
                verdict(passed)
            );
            for f in findings {
                let messages = f.issues.iter().map(|i| &i.message);
                let details: Vec<&str> = messages.chain(&f.notes).map(String::as_str).collect();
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
        for note in notes {
            out += &annotation("StackCheck STALE_REPORT", note);
        }
        for f in findings {
            for issue in &f.issues {
                let title = format!("StackCheck {}", issue.status.code());
                out += &annotation(&title, &format!("{}: {}", f.target, issue.message));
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
    let issues: Vec<Value> = f
        .issues
        .iter()
        .map(|i| {
            object([
                ("status", i.status.code().into()),
                ("message", i.message.clone().into()),
            ])
        })
        .collect();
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
        return format!("{value}\n");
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
        return format!("{value}\n");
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
