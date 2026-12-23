//! Whether a change really saved memory. Made for people and AI agents that
//! change code to make it smaller: the numbers alone also get better when
//! something that was needed is gone.

use crate::builds::{Change, Pair};
use crate::mcu::show;

/// A function that shrank to this from much more does nothing any more.
const EMPTY: u64 = 4;
const NOT_EMPTY: u64 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Saved,
    NoSaving,
    /// Less of one memory, but more of another.
    Traded,
    /// Something is gone, or a check fails that did not fail before.
    Review,
    NotChecked,
    NotComparable,
}

impl Verdict {
    pub fn code(self) -> &'static str {
        match self {
            Verdict::Saved => "SAVED",
            Verdict::NoSaving => "NO_SAVING",
            Verdict::Traded => "TRADED",
            Verdict::Review => "REVIEW",
            Verdict::NotChecked => "NOT_CHECKED",
            Verdict::NotComparable => "NOT_COMPARABLE",
        }
    }

    pub fn exit_code(self) -> u8 {
        match self {
            Verdict::Saved => 0,
            Verdict::NoSaving | Verdict::Traded | Verdict::Review => 1,
            Verdict::NotChecked | Verdict::NotComparable => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saving {
    pub verdict: Verdict,
    /// Every memory that changed: flash, RAM, heap, and the stack of tasks.
    pub changes: Vec<Change>,
    /// Functions, variables and tasks that are gone or empty.
    pub gone: Vec<Change>,
    pub reasons: Vec<String>,
}

/// `expected`: names that may disappear; `*` at the end stands for any rest.
pub fn judge(pair: &Pair, expected: &[String]) -> Saving {
    let allowed = |name: &str| {
        // Functions of one file are called `file.c:name`.
        let short = name.rsplit_once(".c:").map_or(name, |(_, short)| short);
        expected
            .iter()
            .any(|wanted| match wanted.strip_suffix('*') {
                Some(start) => name.starts_with(start) || short.starts_with(start),
                None => name == wanted || short == wanted,
            })
    };
    let all = pair.totals.iter().chain(&pair.heap).chain(&pair.stacks);
    let changes: Vec<Change> = all
        .filter(|c| c.old.is_some() && c.new.is_some() && c.by() != 0)
        .cloned()
        .collect();
    let mut gone: Vec<Change> = Vec::new();
    for change in pair.causes.iter().flatten().chain(&pair.stacks) {
        let (Some(old), new) = (change.old, change.new.unwrap_or(0)) else {
            continue;
        };
        let missing = change.new.is_none() || old >= NOT_EMPTY && new <= EMPTY;
        let known = gone.iter().any(|g| g.name == change.name);
        if missing && !known && !allowed(&change.name) {
            gone.push(change.clone());
        }
    }

    let mut reasons = Vec::new();
    let unread = pair
        .totals
        .iter()
        .any(|t| t.old.is_none() || t.new.is_none());
    let verdict = if pair.old_path.is_none() || pair.new_path.is_none() || unread {
        reasons.push("One of the two builds is missing or could not be read.".into());
        Verdict::NotChecked
    } else if pair.shared[0] > 0 && pair.shared[1] * 2 < pair.shared[0] {
        reasons.push(format!(
            "Only {} of {} functions and variables are in both. These look like two different programs.",
            pair.shared[1], pair.shared[0]
        ));
        Verdict::NotComparable
    } else if !pair.new_problems.is_empty() || !pair.lost.is_empty() || !gone.is_empty() {
        for problem in &pair.new_problems {
            reasons.push(format!(
                "New problem: {} in {}.",
                problem.code, problem.name
            ));
        }
        for what in &pair.lost {
            reasons.push(format!("Not found any more, so not checked: {what}."));
        }
        if !gone.is_empty() {
            reasons.push(
                "Some things are gone or empty. Make sure that each one was not needed, or only became part of its caller."
                    .into(),
            );
        }
        Verdict::Review
    } else if !pair.failed.is_empty() {
        reasons.extend(pair.failed.iter().map(|why| format!("Not checked: {why}")));
        Verdict::NotChecked
    } else {
        let less = changes.iter().any(|c| c.by() < 0);
        let more = changes.iter().any(|c| c.by() > 0);
        match (less, more) {
            (true, false) => Verdict::Saved,
            (true, true) => {
                reasons.push("One memory became smaller and another larger. Decide whether that is worth it.".into());
                Verdict::Traded
            }
            _ => Verdict::NoSaving,
        }
    };
    reasons.extend(pair.notes.iter().cloned());
    if pair.remaining > 0 {
        reasons.push(format!(
            "{} problems were there before and remain.",
            pair.remaining
        ));
    }
    Saving {
        verdict,
        changes,
        gone,
        reasons,
    }
}

impl Saving {
    /// Such as `flash -360 B`.
    pub fn sums(&self) -> Vec<String> {
        let text = |c: &Change| {
            let sign = if c.by() < 0 { '-' } else { '+' };
            let size = u64::try_from(c.by().unsigned_abs()).unwrap_or(u64::MAX);
            format!("{} {sign}{}", c.name, show(size))
        };
        self.changes.iter().map(text).collect()
    }
}
