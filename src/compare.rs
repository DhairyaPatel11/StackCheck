//! Compares the stack reports of two builds.

use crate::elf::Elf;
use crate::report::Report;
use crate::su::StackUsage;
use crate::verify::{verify, Finding, Issue, Status};
use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub function: String,
    pub previous: Option<u64>,
    pub current: Option<u64>,
    pub budget: Option<u64>,
    /// `OK`, `GREW`, `REMOVED`, or a failing [`Status`] code.
    pub result: &'static str,
    pub issues: Vec<Issue>,
}

impl Row {
    pub fn passed(&self) -> bool {
        self.result == "OK"
    }

    pub fn change(&self) -> Option<i128> {
        Some(i128::from(self.current?) - i128::from(self.previous?))
    }
}

/// One row per function in either report. With `elf`, the current report is
/// fully verified; without it, only budgets and growth are checked.
pub fn compare(
    old: &Report,
    new: &Report,
    elf: Option<&Elf>,
    usage: Option<&StackUsage>,
    max_growth: Option<u64>,
    strict: bool,
) -> Result<Vec<Row>> {
    let findings: Vec<Finding> = match elf {
        Some(elf) if !new.entries.is_empty() => verify(elf, new, &[], usage, strict)?,
        _ => Vec::new(),
    };
    let mut rows: Vec<Row> = new
        .entries
        .iter()
        .map(|entry| {
            let previous = old.entry(&entry.name).map(|e| e.total);
            let issues = findings
                .iter()
                .find(|f| f.target == entry.name)
                .map(|f| f.issues.clone())
                .unwrap_or_default();
            let grew = previous
                .zip(max_growth)
                .is_some_and(|(before, max)| entry.total.saturating_sub(before) > max);
            let result = if let Some(issue) = issues.first() {
                issue.status.code()
            } else if entry.limit.is_some_and(|limit| entry.total > limit) {
                Status::OverBudget.code()
            } else if grew {
                "GREW"
            } else {
                "OK"
            };
            Row {
                function: entry.name.clone(),
                previous,
                current: Some(entry.total),
                budget: entry.limit,
                result,
                issues,
            }
        })
        .collect();
    // A check that disappears must not look like a pass.
    rows.extend(
        old.entries
            .iter()
            .filter(|e| new.entry(&e.name).is_none())
            .map(|entry| Row {
                function: entry.name.clone(),
                previous: Some(entry.total),
                current: None,
                budget: entry.limit,
                result: "REMOVED",
                issues: Vec::new(),
            }),
    );
    Ok(rows)
}
