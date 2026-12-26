//! The JSON report.

use super::collector::{Collector, Kind};
use super::estimate::ESTIMATED;
use super::stack::Gaps;
use super::Mode;
use crate::json::{object, Value};
use crate::tasks::Task;
use crate::verify::Target;
use crate::Result;
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

/// Report for the requested functions, and warnings to show the user.
/// The entry functions of `tasks` are added.
pub fn stack_report(
    collector: &Collector,
    requests: &[String],
    tasks: &[Task],
) -> Result<(Value, Vec<String>)> {
    let targets = requests
        .iter()
        .map(|text| Target::parse(text))
        .collect::<Result<Vec<_>>>()?;
    if let Mode::Compat { .. } = collector.mode {
        return Ok(compat_report(collector, &targets));
    }
    let mut entries: Vec<(String, Value)> = Vec::new();
    let mut warnings = Vec::new();
    let wanted = targets
        .iter()
        .map(|t| (t, collector.find_functions(&t.label())));
    let known: Vec<(Target, Vec<usize>)> = tasks
        .iter()
        .map(|task| {
            let target = Target {
                name: task.entry.clone(),
                file: task.file.clone(),
                budget: None,
            };
            let id = collector.at_address(u64::from(task.address));
            (target, id.into_iter().collect())
        })
        .collect();
    for (target, found) in wanted.chain(known.iter().map(|(t, ids)| (t, ids.clone()))) {
        let label = target.label();
        let task = known.iter().any(|(t, _)| std::ptr::eq(t, target));
        if entries.iter().any(|(name, _)| *name == label) {
            // Several tasks may run the same function.
            if !task {
                warnings.push(format!("{label} was requested twice; using the first"));
            }
            continue;
        }
        // With several candidates, the largest is the only safe number.
        let Some(worst) = found
            .iter()
            .copied()
            .max_by_key(|id| collector.worst_case(*id))
        else {
            warnings.push(format!("{label} is not in the firmware"));
            continue;
        };
        if found.len() > 1 {
            let places: Vec<String> = found
                .iter()
                .map(|id| {
                    let path = &collector.symbols[*id].path;
                    format!("{path} ({} B)", collector.worst_case(*id))
                })
                .collect();
            warnings.push(format!(
                "{label} names {} functions; reporting the largest. Choose one with file.c:{}. Found in {}",
                found.len(),
                target.name,
                places.join(", ")
            ));
        }
        let mut value = entry(collector, worst, target.budget);
        if let Value::Object(members) = &mut value {
            let symbol = &collector.symbols[worst];
            let gaps = collector.gaps(worst);
            members.push(("address".into(), symbol.address.into()));
            members.push(("file".into(), symbol.path.clone().into()));
            if found.len() > 1 {
                let all: Vec<Value> = found
                    .iter()
                    .map(|id| {
                        let symbol = &collector.symbols[*id];
                        object([
                            ("address", symbol.address.into()),
                            ("file", symbol.path.clone().into()),
                            ("max_static_stack_size", collector.worst_case(*id).into()),
                        ])
                    })
                    .collect();
                members.push(("candidates".into(), all.into()));
            }
            members.push(("gaps".into(), gaps_value(collector, &gaps)));
        }
        entries.push((label, value));
    }
    Ok((Value::Object(entries), warnings))
}

/// Version 0.8.0: keyed by display name, so the last function wins.
fn compat_report(collector: &Collector, targets: &[Target]) -> (Value, Vec<String>) {
    let mut entries: Vec<(String, Value)> = Vec::new();
    for (id, symbol) in collector.symbols.iter().enumerate() {
        let name = &symbol.display_name;
        // A repeated request keeps the last limit.
        let Some(target) = targets.iter().rev().find(|t| t.label() == *name) else {
            continue;
        };
        if !symbol.is_function() {
            continue;
        }
        let value = entry(collector, id, target.budget);
        match entries.iter_mut().find(|(key, _)| key == name) {
            Some((_, old)) => *old = value,
            None => entries.push((name.clone(), value)),
        }
    }
    let warnings = targets
        .iter()
        .map(Target::label)
        .filter(|label| !entries.iter().any(|(name, _)| name == label))
        .map(|label| format!("Couldn't find symbol '{label}' to report"))
        .collect();
    (Value::Object(entries), warnings)
}

fn entry(collector: &Collector, id: usize, limit: Option<u64>) -> Value {
    let mut path = collector.caller_path(id);
    path.reverse();
    path.extend(collector.callee_path(id).into_iter().skip(1));
    let frames: Vec<Value> = path
        .into_iter()
        .map(|id| {
            let symbol = &collector.symbols[id];
            let mut members = vec![
                ("function".into(), symbol.display_name.clone().into()),
                ("name".into(), symbol.name.clone().into()),
                (
                    "stack_size".into(),
                    symbol.stack_size.map_or("???".into(), Value::from),
                ),
            ];
            if collector.mode == Mode::Fixed {
                members.push(("address".into(), symbol.address.into()));
                members.push(("file".into(), symbol.path.clone().into()));
                if symbol.stack_qualifiers == ESTIMATED {
                    members.push(("estimated".into(), true.into()));
                }
                if let Some(size) = symbol.su_size {
                    members.push(("su_size".into(), size.into()));
                }
            }
            Value::Object(members)
        })
        .collect();
    let mut members = vec![
        (
            "max_static_stack_size".into(),
            collector.worst_case(id).into(),
        ),
        ("call_stack".into(), frames.into()),
    ];
    if let Some(limit) = limit {
        members.push(("max_stack_size".into(), limit.into()));
    }
    Value::Object(members)
}

fn gaps_value(collector: &Collector, gaps: &Gaps) -> Value {
    let names = |ids: &[usize]| -> Value {
        let names: Vec<String> = ids
            .iter()
            .map(|id| collector.symbols[*id].display_name.clone())
            .collect();
        names.into()
    };
    object([
        ("unknown_stack", names(&gaps.unknown_stack)),
        ("indirect_calls", names(&gaps.indirect_calls)),
        ("dynamic_stack", names(&gaps.dynamic_stack)),
        ("recursion", names(&gaps.recursion)),
        ("estimated_stack", names(&gaps.estimated)),
        ("corrected_stack", names(&gaps.corrected)),
    ])
}

/// All functions and variables, as the original writes them after 0.8.0.
pub fn symbols(collector: &Collector) -> (Value, Value) {
    let list = |kind: Kind| -> Value {
        let symbols = collector.symbols.iter().filter(|s| s.kind == Some(kind));
        let values: Vec<Value> = symbols
            .map(|s| {
                let mut members: Vec<(String, Value)> = vec![
                    ("name".into(), s.display_name.clone().into()),
                    ("file".into(), format!("/{}", s.path).into()),
                    ("address".into(), s.address.into()),
                    ("size".into(), s.size.unwrap_or(0).into()),
                ];
                if let Some(line) = s.line {
                    members.push(("line".into(), u64::from(line).into()));
                }
                if kind == Kind::Variable {
                    return Value::Object(members);
                }
                let calls: Vec<Value> = s
                    .callees
                    .iter()
                    .map(|to| {
                        object([
                            ("from", s.address.into()),
                            ("to", collector.symbols[*to].address.into()),
                            ("dynamic", false.into()),
                        ])
                    })
                    .collect();
                members.push(("callees".into(), calls.into()));
                for (name, flag) in [
                    ("called_from_other_file", s.called_from_other_file),
                    ("calls_float_function", s.calls_float_function),
                    ("performs_indirect_call", s.performs_indirect_call),
                ] {
                    members.push((name.into(), flag.into()));
                }
                if let Some(size) = s.stack_size {
                    members.push(("stack_size".into(), size.into()));
                    members.push(("stack_qualifiers".into(), s.stack_qualifiers.clone().into()));
                }
                members.push(("disasm".into(), s.asm.clone().into()));
                Value::Object(members)
            })
            .collect();
        values.into()
    };
    (list(Kind::Function), list(Kind::Variable))
}

/// Current UTC time as `2026-12-22T12:25:02+00:00`.
pub fn timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format_time(seconds)
}

pub fn format_time(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Counts from 1 March 0000, so leap days fall at the end of a year.
    let z = days + 719_468;
    let (era, day) = (z / 146_097, z % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + u64::from(month <= 2);
    let (hour, minute, second) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00")
}

/// Functions with no usable stack size anywhere, for the summary line.
pub fn without_stack(collector: &Collector) -> usize {
    let unknown: HashSet<usize> = collector
        .functions()
        .into_iter()
        .filter(|id| collector.symbols[*id].stack_size.is_none())
        .collect();
    unknown.len()
}
