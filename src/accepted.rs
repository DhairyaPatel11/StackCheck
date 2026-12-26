//! Results that somebody looked at and accepts, with the reason, from a file.
//!
//! An entry is what `stackcheck check` printed, so it covers exactly that
//! result: if anything in the message changes, it is a problem again.

use crate::explain;
use crate::folder::{Checked, Checks};
use crate::render::clean;
use crate::verify::Issue;
use crate::{err, Error, Result};
use std::collections::HashMap;

const MAX_FILE: u64 = 1024 * 1024;

/// Codes that are explained, but are no problem of a task or function. Firmware
/// that does not fit, or was not checked, cannot be accepted.
const OTHERS: [&str; 16] = [
    "FITS",
    "GREW",
    "KNOWN",
    "NOT_CHECKED",
    "NOT_COMPARABLE",
    "NO_SAVING",
    "OK",
    "OPEN",
    "PARTLY",
    "RAM_SPLIT",
    "REMOVED",
    "REVIEW",
    "SAVED",
    "TOO_BIG",
    "TRADED",
    "WRONG_CORE",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub line: usize,
    pub code: String,
    /// The task, handler or function.
    pub name: String,
    /// See [`comparable`].
    message: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Accepted {
    pub path: String,
    pub entries: Vec<Entry>,
}

/// One result that an entry covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Covered {
    pub name: String,
    pub issue: Issue,
    pub reason: String,
}

/// A message without what every build changes: addresses. Sizes stay, so a
/// stack that gets even smaller is not covered.
pub(crate) fn comparable(message: &str) -> String {
    let words: Vec<&str> = message.split_whitespace().collect();
    let text = words.join(" ");
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find("0x") {
        let (before, after) = rest.split_at(at + 2);
        out += before;
        rest = after.trim_start_matches(|c: char| c.is_ascii_hexdigit());
    }
    out + rest
}

impl Accepted {
    pub fn read(path: &str) -> Result<Self> {
        let failed = |e: std::io::Error| Error(format!("cannot read {path}: {e}"));
        if std::fs::metadata(path).map_err(failed)?.len() > MAX_FILE {
            return err(format!("{path} is too large for a list of results"));
        }
        let text = std::fs::read_to_string(path).map_err(failed)?;
        let entries = parse(&text).map_err(|e| Error(format!("{path}: {e}")))?;
        Ok(Self {
            path: path.to_owned(),
            entries,
        })
    }

    /// Takes the results that are accepted out of `checks`, so that they do
    /// not count as problems.
    pub fn apply(&self, checks: &mut Checks) {
        let mut used = vec![false; self.entries.len()];
        for firmware in &mut checks.firmware {
            self.apply_to(firmware, &mut used);
        }
        let unused = self.entries.iter().zip(used).filter(|(_, used)| !used);
        checks.not_accepted = unused
            .map(|(e, _)| {
                format!(
                    "{}:{}: no result is like [{}] {} any more. If it is solved, delete the entry.",
                    self.path, e.line, e.code, e.name
                )
            })
            .collect();
    }

    fn apply_to(&self, firmware: &mut Checked, used: &mut [bool]) {
        type Key = (String, String, String);
        let key = |name: &str, issue: &Issue| -> Key {
            let message = comparable(&clean(&issue.message));
            (issue.status.code().to_owned(), clean(name), message)
        };
        let mut entries: HashMap<Key, Vec<usize>> = HashMap::new();
        for (at, e) in self.entries.iter().enumerate() {
            let key = (e.code.clone(), e.name.clone(), e.message.clone());
            entries.entry(key).or_default().push(at);
        }
        let mut found: HashMap<Key, usize> = HashMap::new();
        for (name, issue) in firmware.issues() {
            *found.entry(key(&name, issue)).or_default() += 1;
        }
        // Two results that look the same need two entries: one of them may be new.
        let mut notes = Vec::new();
        entries.retain(|key, all| {
            let Some(count) = found.get(key) else {
                return false;
            };
            for at in all.iter() {
                used[*at] = true;
            }
            if *count > all.len() {
                notes.push(format!(
                    "{} results are like [{}] {}, but {} has only {} for it. None was accepted; \
                     look at all of them.",
                    count,
                    key.0,
                    key.1,
                    self.path,
                    all.len()
                ));
            }
            *count <= all.len()
        });
        notes.sort();
        firmware.notes.extend(notes);
        let mut covered = Vec::new();
        for (name, issues, mut notes) in firmware.issue_lists() {
            issues.retain(|issue| {
                let Some(at) = entries.get_mut(&key(&name, issue)).and_then(Vec::pop) else {
                    return true;
                };
                let reason = self.entries[at].reason.clone();
                if let Some(notes) = &mut notes {
                    notes.push(format!("Accepted {}: {reason}", issue.status.code()));
                }
                covered.push(Covered {
                    name: name.clone(),
                    issue: issue.clone(),
                    reason,
                });
                false
            });
        }
        firmware.accepted = covered;
    }
}

fn parse(text: &str) -> Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut in_reason = false;
    for (at, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let (at, line) = (at + 1, line.trim());
        if line.starts_with('#') {
            continue;
        }
        if line.is_empty() {
            in_reason = false;
            continue;
        }
        if let Some((code, name)) = line.strip_prefix('[').and_then(|l| l.split_once(']')) {
            let known = explain::ENTRIES.iter().any(|e| e.code == code);
            if !known || OTHERS.contains(&code) {
                return err(format!(
                    "line {at}: [{}] is not a result that can be accepted",
                    clean(code)
                ));
            }
            complete(entries.last())?;
            in_reason = false;
            entries.push(Entry {
                line: at,
                code: code.to_owned(),
                name: name.trim().to_owned(),
                message: String::new(),
                reason: String::new(),
            });
            continue;
        }
        let Some(entry) = entries.last_mut() else {
            return err(format!(
                "line {at}: expected a result as stackcheck check prints it, such as [SEMIHOSTING] main"
            ));
        };
        if let Some(reason) = line.strip_prefix("Reason:") {
            in_reason = true;
            entry.reason = reason.trim().to_owned();
        } else if in_reason {
            entry.reason += " ";
            entry.reason += line;
        } else if !entry.reason.is_empty() {
            return err(format!("line {at}: text after the reason"));
        } else if line.starts_with("At ") && !entry.message.is_empty() {
            // The place moves with every change of the source.
        } else {
            entry.message = comparable(&format!("{} {line}", entry.message));
        }
    }
    complete(entries.last())?;
    Ok(entries)
}

fn complete(entry: Option<&Entry>) -> Result<()> {
    let Some(entry) = entry else {
        return Ok(());
    };
    let missing = if entry.name.is_empty() {
        "the name after the result"
    } else if entry.message.is_empty() {
        "the message under it"
    } else if entry.reason.trim().is_empty() {
        "a line with Reason: and why it is all right"
    } else {
        return Ok(());
    };
    err(format!(
        "line {}: [{}] needs {missing}",
        entry.line, entry.code
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_refused_that_no_function_has() {
        for code in OTHERS {
            assert!(explain::ENTRIES.iter().any(|e| e.code == code), "{code}");
            let text = format!("[{code}] main\n text\n Reason: ok\n");
            assert!(parse(&text).is_err(), "{code}");
        }
        let text = "[STACK_TOO_SMALL] main\n text at 0x08000100.\n Reason: ok\n";
        assert_eq!(parse(text).unwrap()[0].message, "text at 0x.");
    }
}
