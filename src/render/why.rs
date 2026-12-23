//! `stackcheck why`: what keeps a function or variable in the firmware.

use super::{cell, clean, Format};
use crate::json::{object, Value};
use crate::lines::Line;
use crate::why::{Reason, Step, Why};
use std::fmt::Write as _;

/// More users than this are only counted.
const MOST_USERS: usize = 10;

pub const NOTHING: &str = "Nothing was found that refers to it. The linker script may keep it \
    (KEEP), the option -u may ask for it, or -Wl,--gc-sections is missing. Something next to it \
    in the same section also keeps it.";
pub const MEANING: &str = "Flash and RAM are what the linker could leave out if nothing used \
    it any more. This is a forecast; build it to know.";

fn bytes_of(size: u64) -> String {
    format!("{size} B")
}

/// Long paths would hide the rest. JSON has them complete.
pub fn short_path(line: &Line) -> String {
    let line = clean(&line.to_string());
    if line.chars().count() <= 50 {
        return line;
    }
    let mut last: Vec<&str> = line.rsplit(['/', '\\']).take(2).collect();
    last.reverse();
    format!(".../{}", last.join("/"))
}

fn at(step: &Step) -> String {
    match (&step.line, step.range) {
        (Some(line), false) => format!("used at {}", short_path(line)),
        (_, true) => "in a list that the one above goes through".into(),
        _ => String::new(),
    }
}

fn step_json(why: &Why, step: &Step) -> Value {
    let item = &why.items[step.item];
    let line = step.line.as_ref();
    object([
        ("name", item.name.clone().into()),
        ("goes_with_it_flash", item.with_all[0].into()),
        ("goes_with_it_ram", item.with_all[1].into()),
        ("file", line.map(|l| l.file.clone()).into()),
        ("line", line.map(|l| u64::from(l.line)).into()),
        ("only_in_a_list", step.range.into()),
    ])
}

/// `most` is for AI agents, whose answers should be short.
pub fn why_json(why: &Why, reasons: &[Reason], most: usize) -> Value {
    let one = |reason: &Reason| {
        let item = &why.items[reason.item];
        let steps = |all: &[Step], most: usize| -> Value {
            let all = all.iter().take(most).map(|s| step_json(why, s));
            all.collect::<Vec<_>>().into()
        };
        object([
            ("name", item.name.clone().into()),
            ("address", format!("0x{:x}", item.address).into()),
            ("own_flash", item.flash.into()),
            ("own_ram", item.ram.into()),
            ("goes_with_it_flash", item.with_all[0].into()),
            ("goes_with_it_ram", item.with_all[1].into()),
            ("path", steps(&reason.path, usize::MAX)),
            ("used_by_count", (reason.users.len() as u64).into()),
            ("used_by", steps(&reason.users, most)),
        ])
    };
    let note = match reasons.iter().any(|r| r.path.is_empty()) {
        true => NOTHING,
        false => MEANING,
    };
    object([
        ("found", reasons.iter().map(one).collect::<Vec<_>>().into()),
        ("note", note.into()),
    ])
}

pub fn why(why: &Why, reasons: &[Reason], format: Format) -> String {
    if format == Format::Json {
        return format!("{}\n", why_json(why, reasons, usize::MAX));
    }
    let markdown = format == Format::Markdown;
    let mut out = String::new();
    for (n, reason) in reasons.iter().enumerate() {
        let name = clean(&why.items[reason.item].name);
        if n > 0 {
            out.push('\n');
        }
        let _ = match markdown {
            true => writeln!(out, "### Why `{}` is in the firmware\n", cell(&name)),
            false => writeln!(out, "Why {name} is in the firmware\n"),
        };
        if reason.path.is_empty() {
            let _ = writeln!(out, "{NOTHING}");
        } else {
            out += match markdown {
                true => "| Flash | RAM | | |\n|--:|--:|---|---|\n",
                false => "      Flash         RAM\n",
            };
            for (n, step) in reason.path.iter().enumerate() {
                let item = &why.items[step.item];
                let place = if n == 0 {
                    why.start(step.item).into()
                } else {
                    at(step)
                };
                let (flash, ram) = (bytes_of(item.with_all[0]), bytes_of(item.with_all[1]));
                let _ = match markdown {
                    true => writeln!(
                        out,
                        "| {flash} | {ram} | {} | {} |",
                        cell(&item.name),
                        cell(&place)
                    ),
                    false => {
                        let line =
                            format!("{flash:>11} {ram:>11}  {:<32}  {place}", clean(&item.name));
                        writeln!(out, "{}", line.trim_end())
                    }
                };
            }
            let _ = writeln!(out, "\n{MEANING}");
        }
        if reason.users.len() > 1 || reason.path.is_empty() && !reason.users.is_empty() {
            let _ = writeln!(
                out,
                "\nEverything that refers to it: {}",
                reason.users.len()
            );
            for user in reason.users.iter().take(MOST_USERS) {
                let name = clean(&why.items[user.item].name);
                let place = user.line.as_ref();
                let place = place.map(|l| format!(" at {}", short_path(l)));
                let _ = match markdown {
                    true => writeln!(out, "- {}{}", cell(&name), cell(&place.unwrap_or_default())),
                    false => writeln!(out, "  {name}{}", place.unwrap_or_default()),
                };
            }
            if reason.users.len() > MOST_USERS {
                let _ = writeln!(out, "  and {} more", reason.users.len() - MOST_USERS);
            }
        }
    }
    out
}

/// Without a name: what keeps the most.
pub fn keepers(why: &Why, shown: &[usize], format: Format) -> String {
    let rows = shown.iter().map(|index| &why.items[*index]);
    match format {
        Format::Json => {
            let row = |item: &crate::why::Item| {
                object([
                    ("name", item.name.clone().into()),
                    ("own_flash", item.flash.into()),
                    ("own_ram", item.ram.into()),
                    ("goes_with_it_flash", item.with_all[0].into()),
                    ("goes_with_it_ram", item.with_all[1].into()),
                ])
            };
            let rows: Vec<Value> = rows.map(row).collect();
            format!("{}\n", object([("keeps_the_most", rows.into())]))
        }
        Format::Markdown => {
            let mut out = String::from(
                "### StackCheck: what keeps the most\n\n| Flash | RAM | Own flash | Own RAM | Name |\n\
                 |--:|--:|--:|--:|---|\n",
            );
            for item in rows {
                let [flash, ram] = item.with_all;
                let (own, name) = (item.flash, cell(&item.name));
                let _ = writeln!(out, "| {flash} | {ram} | {own} | {} | {name} |", item.ram);
            }
            out
        }
        Format::Text | Format::Github => {
            let mut out = format!(
                "{:>11} {:>11} {:>11} {:>11}\n",
                "Flash", "RAM", "Own flash", "Own RAM"
            );
            for item in rows {
                let _ = writeln!(
                    out,
                    "{:>11} {:>11} {:>11} {:>11}  {}",
                    bytes_of(item.with_all[0]),
                    bytes_of(item.with_all[1]),
                    bytes_of(item.flash),
                    bytes_of(item.ram),
                    clean(&item.name)
                );
            }
            let _ = writeln!(
                out,
                "\nFlash and RAM are what goes if nothing uses this function or variable any more.\n\
                 stackcheck why FIRMWARE.elf NAME shows what uses it."
            );
            out
        }
    }
}
