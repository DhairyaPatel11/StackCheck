//! Formats of `printf` and `scanf` that newlib-nano leaves out. It reports no
//! error for them: `%f` prints nothing, and `%zu` prints its own letters.
//!
//! What it does was measured with the library of GCC 11.3; see
//! docs/FINDINGS.md.

use crate::calls::CallGraph;
use crate::constants::variadic::variadic;
use crate::constants::{self, Known, Site};
use crate::elf::{Elf, Function};
use crate::startup::Row;
use crate::su::StackUsage;
use crate::verify::{Issue, Status};
use std::collections::{BTreeMap, BTreeSet};

/// Longer texts are cut.
const LONGEST: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Print,
    Scan,
}

/// Which argument of a library function is the format.
fn known(name: &str) -> Option<(Kind, usize)> {
    use Kind::{Print, Scan};
    let (name, more) = match name.strip_suffix("_r") {
        Some(name) => (name.trim_start_matches('_'), 1),
        None => (name, 0),
    };
    // Those with an `i` are the same without %f.
    let (kind, place) = match name {
        "printf" | "iprintf" | "vprintf" | "viprintf" => (Print, 0),
        "sprintf" | "siprintf" | "vsprintf" | "vsiprintf" | "fprintf" | "fiprintf" | "vfprintf"
        | "vfiprintf" | "svfprintf" | "svfiprintf" | "dprintf" | "diprintf" | "vdprintf"
        | "vdiprintf" | "asprintf" | "asiprintf" | "vasprintf" | "vasiprintf" => (Print, 1),
        "snprintf" | "sniprintf" | "vsnprintf" | "vsniprintf" => (Print, 2),
        "scanf" | "iscanf" | "vscanf" | "viscanf" => (Scan, 0),
        "sscanf" | "siscanf" | "vsscanf" | "vsiscanf" | "fscanf" | "fiscanf" | "vfscanf"
        | "vfiscanf" | "_ssvfscanf" | "ssvfscanf" | "ssvfiscanf" => (Scan, 1),
        _ => return None,
    };
    Some((kind, place + more))
}

/// What the library in the firmware leaves out.
#[derive(Debug, Clone, Copy)]
struct Missing {
    print_float: bool,
    scan_float: bool,
    /// `ll`, `hh`, `z`, `j` and `t`
    lengths: bool,
}

/// One conversion, such as `%-5.2f`: the length and the letter.
struct Conversion {
    text: String,
    length: String,
    letter: char,
}

fn conversions(format: &str) -> Vec<Conversion> {
    let mut found = Vec::new();
    let mut rest = format.chars().peekable();
    while let Some(c) = rest.next() {
        if c != '%' {
            continue;
        }
        let mut text = String::from("%");
        while let Some(c) = rest.next_if(|c| "-+ #'*.0123456789".contains(*c)) {
            text.push(c);
        }
        let mut length = String::new();
        while let Some(c) = rest.next_if(|c| "hlLjzt".contains(*c)) {
            length.push(c);
        }
        let Some(letter) = rest.next() else { break };
        text += &length;
        text.push(letter);
        if letter == '[' {
            // %[^,] of scanf ends with the bracket.
            let mut first = true;
            for c in rest.by_ref() {
                if c == ']' && !first {
                    break;
                }
                first &= c == '^';
            }
        }
        found.push(Conversion {
            text,
            length,
            letter,
        });
    }
    found
}

/// What is wrong with a conversion, and what to do.
fn problem(kind: Kind, one: &Conversion, missing: Missing) -> Option<(String, &'static str)> {
    let text = &one.text;
    let float = "eEfFgG".contains(one.letter);
    let whole = "diouxXn".contains(one.letter);
    let extra = matches!(one.length.as_str(), "ll" | "hh" | "z" | "j" | "t") && missing.lengths;
    match kind {
        Kind::Print if float && missing.print_float => Some((
            format!("{text} prints nothing"),
            "Link with -u _printf_float, or print the number in parts with %d.",
        )),
        Kind::Print if "aA".contains(one.letter) && missing.lengths => Some((
            format!(
                "{text} prints the letter {}, and the values after it are wrong",
                one.letter
            ),
            "Use %e, or link without --specs=nano.specs.",
        )),
        Kind::Scan if float && missing.scan_float => Some((
            format!("{text} reads nothing"),
            "Link with -u _scanf_float, or use strtof.",
        )),
        Kind::Print if whole && extra => {
            // Only the first letter of the length is understood.
            let shown = match one.length.as_str() {
                "ll" | "hh" => &one.length[1..],
                all => all,
            };
            Some((
                format!(
                    "{text} prints the letters {shown}{}, and the values after it are wrong",
                    one.letter
                ),
                "Cast the value and use %lu or %ld, or link without --specs=nano.specs.",
            ))
        }
        Kind::Scan if whole && extra && one.length == "hh" => Some((
            format!("{text} writes 2 bytes, although the variable has only one"),
            "Read into an int and copy it, or link without --specs=nano.specs.",
        )),
        Kind::Scan if whole && extra && one.length == "ll" => Some((
            format!("{text} writes only 4 of the 8 bytes"),
            "Use strtoll, or link without --specs=nano.specs.",
        )),
        _ => None,
    }
}

/// The text at `address`, if the program cannot change it.
fn text(elf: &Elf, address: u32) -> Option<String> {
    let mut bytes = Vec::new();
    for at in address..address.checked_add(LONGEST)? {
        let byte = (elf.constant(at & !3)? >> (8 * (at & 3))) as u8;
        if byte == 0 {
            break;
        }
        bytes.push(byte);
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn check(elf: &Elf, functions: &BTreeMap<u32, Function>) -> Vec<Row> {
    let named = |name: &str| functions.iter().find(|(_, f)| f.name == name);
    // Only newlib-nano has these.
    let workers = [(Kind::Print, "_printf_i"), (Kind::Scan, "_scanf_i")];
    let workers: BTreeMap<Kind, u32> = workers
        .into_iter()
        .filter_map(|(kind, name)| Some((kind, *named(name)?.0)))
        .collect();
    if workers.is_empty() {
        return Vec::new();
    }
    let missing = Missing {
        print_float: named("_printf_float").is_none(),
        scan_float: named("_scanf_float").is_none(),
        // The lengths that it knows. Built with more of them, the text is longer.
        lengths: elf.has_bytes(b"hlL\0"),
    };
    let graph = CallGraph::with_estimates(elf, &StackUsage::default());
    // A project can have its own printf, which does more.
    let mut formats: BTreeMap<u32, (Kind, usize)> = BTreeMap::new();
    for function in &elf.functions {
        let Some((kind, place)) = known(&function.name) else {
            continue;
        };
        let uses = |worker: &u32| graph.reachable(function.address).0.contains(worker);
        if workers.get(&kind).is_some_and(uses) {
            formats.insert(function.address, (kind, place));
        }
    }
    let stored = elf.stored_code_addresses();
    let sites: Vec<(&Function, Vec<Site>)> = functions
        .values()
        .map(|f| (f, constants::sites(elf, f, &stored, &|_| false)))
        .collect();
    // Log functions with `...` keep their format on the stack.
    let own: Vec<(&Function, Vec<Site>)> = functions
        .values()
        .map(|f| (f, variadic(elf, f, &stored)))
        .collect();
    // Functions that pass a format on, such as a log function
    loop {
        let before = formats.len();
        for (function, sites) in sites.iter().chain(&own) {
            for site in sites {
                let Some((kind, place)) = formats.get(&site.to).copied() else {
                    continue;
                };
                if let Some(Known::Argument(n)) = site.arguments.get(place) {
                    formats
                        .entry(function.address)
                        .or_insert((kind, usize::from(*n)));
                }
            }
        }
        if formats.len() == before {
            break;
        }
    }
    let mut rows = Vec::new();
    for (function, sites) in &sites {
        let mut issues = Vec::new();
        let mut seen = BTreeSet::new();
        for site in sites {
            let Some((kind, place)) = formats.get(&site.to) else {
                continue;
            };
            let Some(Known::Const(address)) = site.arguments.get(*place) else {
                continue;
            };
            let Some(format) = text(elf, *address) else {
                continue;
            };
            let called = functions.get(&site.to).map_or("?", |f| f.name.as_str());
            for one in conversions(&format) {
                let Some((what, action)) = problem(*kind, &one, missing) else {
                    continue;
                };
                if !seen.insert((site.address, what.clone())) {
                    continue;
                }
                let message = format!(
                    "In \"{}\" for {called}, {what}, because newlib-nano leaves this out. {action}",
                    shorten(&format)
                );
                let issue = Issue::new(Status::FormatNotSupported, message);
                issues.push(issue.after(vec![site.address]));
            }
        }
        if !issues.is_empty() {
            rows.push(Row {
                function: function.name.clone(),
                issues,
            });
        }
    }
    rows
}

/// On one line, and not too long
fn shorten(format: &str) -> String {
    let line = format.replace(['\r', '\n', '\t'], " ");
    let line = line.trim();
    match line.char_indices().nth(40) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(kind: Kind, format: &str) -> Vec<String> {
        let missing = Missing {
            print_float: true,
            scan_float: true,
            lengths: true,
        };
        let all = conversions(format);
        let all = all.iter().filter_map(|one| problem(kind, one, missing));
        all.map(|(what, _)| what.split(' ').next().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn formats_are_split() {
        assert_eq!(
            found(Kind::Print, "%d %-5.2f%% %*.*e%s %zu %5lld"),
            ["%-5.2f", "%*.*e", "%zu", "%5lld"]
        );
        assert_eq!(found(Kind::Print, "100%% %%f %ld %hd %c %p %08lx"), [""; 0]);
        assert_eq!(
            found(Kind::Scan, "%[^]f%f],%f %zu %hhx %lld"),
            ["%f", "%hhx", "%lld"]
        );
        assert_eq!(found(Kind::Print, "%"), [""; 0]);
        assert_eq!(found(Kind::Print, "%5."), [""; 0]);
    }
}
