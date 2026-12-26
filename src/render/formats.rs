//! Results of `check` for other programs: SARIF 2.1.0, which GitHub and many
//! editors show, the code quality report of GitLab, and lines like those of GCC.

use super::clean;
use crate::accepted::comparable;
use crate::digest::sha256;
use crate::explain;
use crate::folder::{Checked, Checks};
use crate::json::{object, Value};
use crate::places::Place;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

/// One problem of one firmware file.
struct Found<'a> {
    code: &'static str,
    message: String,
    place: Option<&'a Place>,
}

/// Also what could not be checked, so that nothing looks as if it had passed.
fn all(firmware: &Checked) -> Vec<Found<'_>> {
    let mut found = Vec::new();
    if let Some((mcu, verdict, reasons)) = firmware.fits.as_ref().filter(|_| !firmware.fits()) {
        found.push(Found {
            code: verdict.code(),
            message: clean(&format!("{}: {}", mcu.name, reasons.join(" "))),
            place: None,
        });
    }
    for (name, issue) in firmware.issues() {
        found.push(Found {
            code: issue.status.code(),
            message: clean(&format!("{name}: {}", issue.message)),
            place: issue.place.as_ref(),
        });
    }
    for reason in &firmware.failed {
        found.push(Found {
            code: "NOT_CHECKED",
            message: clean(reason),
            place: None,
        });
    }
    found
}

/// `src/main.c:42:1: error: ...`, which editors and build servers know from GCC.
pub fn gcc(checks: &Checks) -> String {
    let mut out = String::new();
    for firmware in &checks.firmware {
        for found in all(firmware) {
            let place = match found.place {
                Some(place) => format!("{}:{}:1", clean(&place.file), place.line),
                None => clean(&firmware.path),
            };
            let _ = writeln!(out, "{place}: error: {} [{}]", found.message, found.code);
        }
    }
    out
}

/// A path as part of an address: everything but plain characters is encoded.
fn address(path: &str) -> String {
    let mut out = String::new();
    for byte in path.replace('\\', "/").bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'.' | b'-' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// The file that a result belongs to: without a place, it is the firmware.
fn file_of(firmware: &Checked, place: Option<&Place>) -> String {
    let path = Path::new(&firmware.path);
    let file = match place {
        Some(place) => place.file.clone(),
        None if path.is_absolute() => path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        None => firmware.path.clone(),
    };
    file.replace('\\', "/").trim_start_matches("./").to_owned()
}

/// GitLab compares two reports by fingerprint, so it must stay the same while
/// the problem does: addresses and lines are not in it.
pub fn gitlab(checks: &Checks) -> String {
    let mut results: Vec<Value> = Vec::new();
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    for firmware in &checks.firmware {
        for found in all(firmware) {
            let place = found.place.filter(|p| p.found);
            let path = firmware.path.replace('\\', "/");
            let same = format!("{}\n{path}\n{}", found.code, comparable(&found.message));
            let count = seen.entry(same.clone()).or_default();
            *count += 1;
            let line = place.map_or(1, |place| u64::from(place.line));
            results.push(object([
                (
                    "description",
                    format!(
                        "[{}] {} Firmware: {}",
                        found.code,
                        found.message,
                        clean(&firmware.path)
                    )
                    .into(),
                ),
                ("check_name", found.code.into()),
                (
                    "fingerprint",
                    sha256(format!("{same}\n{count}").as_bytes()).into(),
                ),
                ("severity", "major".into()),
                (
                    "location",
                    object([
                        ("path", clean(&file_of(firmware, place)).into()),
                        ("lines", object([("begin", line.into())])),
                    ]),
                ),
            ]));
        }
    }
    format!("{}\n", Value::Array(results))
}

pub fn sarif(checks: &Checks) -> String {
    let text = |text: &str| object([("text", text.into())]);
    let mut codes = BTreeSet::new();
    let mut results: Vec<Value> = Vec::new();
    for firmware in &checks.firmware {
        for found in all(firmware) {
            codes.insert(found.code);
            // Every result needs a file. Without a line it is the firmware.
            let place = found.place.filter(|p| p.found);
            let file = file_of(firmware, place);
            let mut location = vec![(
                "artifactLocation".to_owned(),
                object([("uri", address(&file).into())]),
            )];
            // GitHub wants a line in any case; 1 stands for the whole file.
            let line = place.map_or(1, |place| u64::from(place.line));
            let region = object([("startLine", line.into())]);
            location.push(("region".to_owned(), region));
            // Where it is, if the file is not in this project
            let more = match found.place.filter(|p| !p.found) {
                Some(place) => format!(" ({}:{})", clean(&place.file), place.line),
                None => String::new(),
            };
            let message = format!(
                "{}{more} Firmware: {}",
                found.message,
                clean(&firmware.path)
            );
            results.push(object([
                ("ruleId", found.code.into()),
                ("level", "error".into()),
                ("message", text(&message)),
                (
                    "locations",
                    vec![object([("physicalLocation", Value::Object(location))])].into(),
                ),
            ]));
        }
    }
    let rules: Vec<Value> = codes
        .into_iter()
        .map(|code| {
            let mut rule = vec![("id".to_owned(), Value::from(code))];
            let (meaning, help) = match explain::find(code) {
                Ok(entry) => (
                    entry.meaning,
                    format!("{}\n\nNot covered: {}", entry.action, entry.limit),
                ),
                Err(_) => ("See the message.", "See the message.".to_owned()),
            };
            for name in ["shortDescription", "fullDescription"] {
                rule.push((name.to_owned(), text(meaning)));
            }
            rule.push(("help".to_owned(), text(&help)));
            Value::Object(rule)
        })
        .collect();
    let driver = object([
        ("name", "StackCheck".into()),
        ("semanticVersion", env!("CARGO_PKG_VERSION").into()),
        ("rules", rules.into()),
    ]);
    let run = object([
        ("tool", object([("driver", driver)])),
        ("columnKind", "utf16CodeUnits".into()),
        ("results", results.into()),
    ]);
    let log = object([
        (
            "$schema",
            "https://json.schemastore.org/sarif-2.1.0.json".into(),
        ),
        ("version", "2.1.0".into()),
        ("runs", vec![run].into()),
    ]);
    format!("{log}\n")
}
