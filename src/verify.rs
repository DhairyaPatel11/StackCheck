//! The validation engine: compares a report with the firmware.

use crate::calls::CallGraph;
use crate::elf::Elf;
use crate::report::{Entry, Report};
use crate::su::StackUsage;
use crate::{err, Result};
use std::collections::BTreeSet;

/// Ordered by how much doubt each one casts on the reported number. The first
/// one found becomes the headline status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    MissingSymbol,
    MissingReport,
    Ambiguous,
    UnverifiedName,
    StaleReport,
    UnknownFrame,
    UnboundedFrame,
    AmbiguousFrame,
    Underreported,
    OverBudget,
    Ok,
}

impl Status {
    pub fn code(self) -> &'static str {
        match self {
            Status::MissingSymbol => "MISSING_SYMBOL",
            Status::MissingReport => "MISSING_REPORT",
            Status::Ambiguous => "AMBIGUOUS",
            Status::UnverifiedName => "UNVERIFIED_NAME",
            Status::StaleReport => "STALE_REPORT",
            Status::UnknownFrame => "UNKNOWN_FRAME",
            Status::UnboundedFrame => "UNBOUNDED_FRAME",
            Status::AmbiguousFrame => "AMBIGUOUS_FRAME",
            Status::Underreported => "UNDERREPORTED",
            Status::OverBudget => "OVER_BUDGET",
            Status::Ok => "OK",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub status: Status,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub address: u32,
    pub symbol: String,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub target: String,
    pub reported: Option<u64>,
    pub budget: Option<u64>,
    pub candidates: Vec<Candidate>,
    /// Sorted, most serious first. Empty means the checks passed.
    pub issues: Vec<Issue>,
}

impl Finding {
    pub fn status(&self) -> Status {
        self.issues.first().map_or(Status::Ok, |i| i.status)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    /// Overrides the limit stored in the report.
    pub budget: Option<u64>,
}

impl Target {
    /// `name` or `name:::bytes`, the syntax Puncover uses.
    pub fn parse(text: &str) -> Result<Self> {
        let (name, budget) = match text.split_once(":::") {
            Some((name, limit)) => match limit.parse::<u64>() {
                Ok(limit) => (name, Some(limit)),
                Err(_) => return err(format!("budget in {text:?} must be a whole number")),
            },
            None => (text, None),
        };
        if name.is_empty() {
            return err("a target needs a function name");
        }
        Ok(Self {
            name: name.to_owned(),
            budget,
        })
    }
}

/// Checks the given targets, or every report entry when there are none.
pub fn verify(
    elf: &Elf,
    report: &Report,
    targets: &[Target],
    usage: Option<&StackUsage>,
) -> Result<Vec<Finding>> {
    let every: Vec<Target>;
    let targets = if targets.is_empty() {
        every = report
            .entries
            .iter()
            .map(|e| Target {
                name: e.name.clone(),
                budget: None,
            })
            .collect();
        &every
    } else {
        targets
    };
    if targets.is_empty() {
        return err("nothing to check: the stack_report is empty");
    }
    let mut seen = BTreeSet::new();
    if let Some(twice) = targets.iter().find(|t| !seen.insert(&t.name)) {
        return err(format!("target {:?} was given twice", twice.name));
    }
    let graph = usage.map(|usage| (usage, CallGraph::new(elf, usage)));
    Ok(targets
        .iter()
        .map(|target| check(elf, report, target, graph.as_ref()))
        .collect())
}

fn check(
    elf: &Elf,
    report: &Report,
    target: &Target,
    sources: Option<&(&StackUsage, CallGraph<'_>)>,
) -> Finding {
    let candidates = elf.candidates(&target.name);
    let entry = report.entry(&target.name);
    let budget = target.budget.or(entry.and_then(|e| e.limit));
    let mut issues = Vec::new();
    let mut add = |status, message: String| issues.push(Issue { status, message });

    match candidates.len() {
        0 => add(
            Status::MissingSymbol,
            "No such function in the firmware. Check the spelling, and whether it was inlined or removed."
                .into(),
        ),
        1 => {}
        _ => {
            let hint = entry
                .zip(sources)
                .and_then(|(entry, (usage, _))| described_file(entry, usage))
                .map(|file| format!(" The reported frame size matches the one in {file}."))
                .unwrap_or_default();
            add(
                Status::Ambiguous,
                format!(
                    "Multiple code addresses. Use a unique entry point and regenerate the report.{hint}"
                ),
            );
        }
    }

    if let Some(addresses) = &report.addresses {
        let moved = addresses.iter().any(|(name, address)| {
            *name == target.name && !candidates.iter().any(|c| c.address == *address)
        });
        if moved && !candidates.is_empty() {
            add(
                Status::StaleReport,
                "The report lists this function at an address the firmware does not. They come from different builds."
                    .into(),
            );
        }
    }

    match entry {
        None => add(
            Status::MissingReport,
            "The report has no entry for this function, so nothing was checked.".into(),
        ),
        Some(entry) => {
            check_entry(entry, &mut add);
            if let Some((usage, graph)) = sources {
                check_sources(entry, usage, &mut add);
                if let [only] = candidates[..] {
                    let reported = entry.frames[entry.position..]
                        .iter()
                        .filter_map(|f| f.size)
                        .sum::<u64>();
                    if let Some(depth) = graph.depth(only.address) {
                        if depth.bytes > reported {
                            add(
                                Status::Underreported,
                                format!(
                                    "The report counts {reported} B from this function down, but the machine code and .su files give at least {} B: {}.",
                                    depth.bytes,
                                    depth.path.join(" -> ")
                                ),
                            );
                        }
                    }
                }
            }
            if let Some(budget) = budget.filter(|b| entry.total > *b) {
                add(
                    Status::OverBudget,
                    format!("Over budget by {} B.", entry.total - budget),
                );
            }
        }
    }

    issues.sort_by_key(|issue| issue.status);
    Finding {
        target: target.name.clone(),
        reported: entry.map(|e| e.total),
        budget,
        candidates: candidates
            .into_iter()
            .map(|f| Candidate {
                address: f.address,
                symbol: f.name.clone(),
                source: f.source.clone(),
            })
            .collect(),
        issues,
    }
}

fn check_entry(entry: &Entry, add: &mut impl FnMut(Status, String)) {
    let target = &entry.frames[entry.position];
    if target.name != target.function {
        add(
            Status::UnverifiedName,
            format!(
                "The report calls it {:?} but the raw symbol is {:?}. C++ names are not supported yet.",
                target.function, target.name
            ),
        );
    }
    let unknown: Vec<&str> = entry
        .frames
        .iter()
        .filter(|f| f.size.is_none())
        .map(|f| f.function.as_str())
        .collect();
    if !unknown.is_empty() {
        add(
            Status::UnknownFrame,
            format!(
                "No stack size for {}. Puncover counted it as 0 B, so the real total is higher.",
                unknown.join(", ")
            ),
        );
    }
}

fn check_sources(entry: &Entry, usage: &StackUsage, add: &mut impl FnMut(Status, String)) {
    let mut seen = BTreeSet::new();
    for frame in entry.frames.iter().filter(|f| seen.insert(&f.name)) {
        let known: Vec<_> = usage.named(&frame.name).collect();
        let Some(size) = frame.size else { continue };
        if known.is_empty() {
            continue;
        }
        if !known.iter().any(|u| u.size == size) {
            add(
                Status::StaleReport,
                format!(
                    "The report gives {} a {size} B frame, which no .su file does. The files come from different builds, or Puncover used another function's size.",
                    frame.name
                ),
            );
        }
        if let Some(open) = known.iter().find(|u| u.unbounded && u.size == size) {
            add(
                Status::UnboundedFrame,
                format!(
                    "{} ({}:{}) allocates a variable amount of stack, so {size} B is only its minimum.",
                    frame.name, open.file, open.line
                ),
            );
        }
        if let Some((one, other)) = known.iter().find_map(|u| Some((u, usage.confusable(u)?))) {
            add(
                Status::AmbiguousFrame,
                format!(
                    "Puncover cannot tell which {} belongs to {}: it ignores directories, and {} says {} B while {} says {} B.",
                    one.file, frame.name, one.origin, one.size, other.origin, other.size
                ),
            );
        }
    }
}

/// The one source file whose frame size matches the reported function.
fn described_file<'a>(entry: &'a Entry, usage: &'a StackUsage) -> Option<&'a str> {
    let frame = &entry.frames[entry.position];
    let mut matching = usage
        .named(&frame.name)
        .filter(|u| Some(u.size) == frame.size);
    let first = matching.next()?;
    matching.next().is_none().then_some(first.file.as_str())
}
