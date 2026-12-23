//! Results of `check` for other programs: SARIF 2.1.0, which GitHub and many
//! editors show, and lines like those of GCC.

use super::clean;
use crate::explain;
use crate::folder::{Checked, Checks};
use crate::json::{object, Value};
use crate::places::Place;
use std::collections::BTreeSet;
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

pub fn sarif(checks: &Checks) -> String {
    let text = |text: &str| object([("text", text.into())]);
    let mut codes = BTreeSet::new();
    let mut results: Vec<Value> = Vec::new();
    for firmware in &checks.firmware {
        for found in all(firmware) {
            codes.insert(found.code);
            // Every result needs a file. Without a line it is the firmware.
            let place = found.place.filter(|p| p.found);
            let name = || {
                Path::new(&firmware.path)
                    .file_name()
                    .map(|n| n.to_string_lossy())
            };
            let file = match place {
                Some(place) => place.file.clone(),
                None if Path::new(&firmware.path).is_absolute() => {
                    name().map_or_else(String::new, |n| n.into_owned())
                }
                None => firmware.path.clone(),
            };
            let mut location = vec![(
                "artifactLocation".to_owned(),
                object([("uri", address(file.trim_start_matches("./")).into())]),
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
