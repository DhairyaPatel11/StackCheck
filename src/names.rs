//! Whether a readable name can belong to a symbol, without a full demangler.

use crate::elf::puncover_name;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    Yes,
    No,
    /// A C++ name that this check cannot settle.
    Unclear,
}

/// Symbol codes of operators that have no other name in the symbol.
const OPERATORS: [(&str, &str); 24] = [
    (" new[]", "na"),
    (" delete[]", "da"),
    (" new", "nw"),
    (" delete", "dl"),
    ("()", "cl"),
    ("[]", "ix"),
    ("==", "eq"),
    ("!=", "ne"),
    ("<=", "le"),
    (">=", "ge"),
    ("<<", "ls"),
    (">>", "rs"),
    ("+=", "pL"),
    ("-=", "mI"),
    ("*=", "mL"),
    ("/=", "dV"),
    ("++", "pp"),
    ("--", "mm"),
    ("=", "aS"),
    ("<", "lt"),
    (">", "gt"),
    ("+", "pl"),
    ("-", "mi"),
    ("/", "dv"),
];

/// `wanted` is what the user or a report calls the function, `symbol` its name
/// in the firmware and `shown` the readable name the report gives it.
pub fn matches(wanted: &str, symbol: &str, shown: &str) -> Match {
    if wanted == symbol || wanted == puncover_name(symbol) {
        return Match::Yes;
    }
    if !symbol.starts_with("_Z") {
        return Match::No;
    }
    let whole = shown.split(" [clone ").next().unwrap_or(shown);
    let short = shown.split_once('(').map(|(before, _)| before);
    if wanted != shown && wanted != whole && Some(wanted) != short {
        return Match::No;
    }
    contains(symbol, wanted)
}

/// Looks for each part of `Sensor::poll(int)` in `_ZN6Sensor4pollEi`.
fn contains(symbol: &str, name: &str) -> Match {
    let name = name.replace("(anonymous namespace)", "_GLOBAL__N_1");
    let (mut rest, operator) = match name.split_once("operator") {
        Some((before, after)) if !after.starts_with(|c: char| c.is_alphanumeric() || c == '_') => {
            let code = OPERATORS.iter().find(|(text, _)| after.starts_with(text));
            let Some((_, code)) = code else {
                return Match::Unclear;
            };
            if !symbol.contains(code) {
                return Match::No;
            }
            (before.to_owned(), true)
        }
        _ => (name, false),
    };
    rest = without_templates(&rest);
    let path = rest.split('(').next().unwrap_or("");
    // A template function shows its return type first: `int pick<int>(int)`
    let path = if operator {
        path.trim_end_matches("::")
    } else {
        path
    };
    let path = path.trim().rsplit(' ').next().unwrap_or("");
    let mut parts = path
        .split("::")
        .map(|part| part.trim_start_matches(['~', '*', '&']))
        .filter(|part| !part.is_empty() && *part != "std")
        .peekable();
    if parts.peek().is_none() && !operator {
        return Match::Unclear;
    }
    for part in parts {
        if !part.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Match::Unclear;
        }
        if !symbol.contains(&format!("{}{part}", part.len())) {
            // Library names such as `std::string` have short codes.
            return if name_is_abbreviated(part) {
                Match::Unclear
            } else {
                Match::No
            };
        }
    }
    Match::Yes
}

fn name_is_abbreviated(part: &str) -> bool {
    [
        "allocator",
        "basic_string",
        "string",
        "istream",
        "ostream",
        "iostream",
    ]
    .contains(&part)
}

/// `Ring<int, 4>::push` to `Ring::push`
fn without_templates(name: &str) -> String {
    let mut depth = 0usize;
    let mut out = String::new();
    for c in name.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_readable_names_with_symbols() {
        for (wanted, symbol, shown, expected) in [
            ("work", "work", "work", Match::Yes),
            ("work", "work.constprop.0", "work.constprop.0", Match::Yes),
            ("gone", "work", "work", Match::No),
            ("gone", "work", "gone", Match::No),
            (
                "Sensor::poll",
                "_ZN6Sensor4pollEi",
                "Sensor::poll(int)",
                Match::Yes,
            ),
            (
                "Sensor::poll(int)",
                "_ZN6Sensor4pollEi",
                "Sensor::poll(int)",
                Match::Yes,
            ),
            (
                "_ZN6Sensor4pollEi",
                "_ZN6Sensor4pollEi",
                "Sensor::poll(int)",
                Match::Yes,
            ),
            (
                "Sensor::poll(char)",
                "_ZN6Sensor4pollEi",
                "Sensor::poll(int)",
                Match::No,
            ),
            (
                "Motor::poll",
                "_ZN6Sensor4pollEi",
                "Motor::poll(int)",
                Match::No,
            ),
            ("gone", "_ZN6Sensor4pollEi", "gone", Match::No),
            (
                "Sensor::~Sensor()",
                "_ZN6SensorD2Ev",
                "Sensor::~Sensor()",
                Match::Yes,
            ),
            (
                "operator new(unsigned int)",
                "_Znwj",
                "operator new(unsigned int)",
                Match::Yes,
            ),
            (
                "operator delete(void*)",
                "_Znwj",
                "operator delete(void*)",
                Match::No,
            ),
            (
                "A::operator()(int)",
                "_ZN1AclEi",
                "A::operator()(int)",
                Match::Yes,
            ),
            (
                "B::operator()(int)",
                "_ZN1AclEi",
                "B::operator()(int)",
                Match::No,
            ),
            (
                "A::operator int()",
                "_ZN1AcviEv",
                "A::operator int()",
                Match::Unclear,
            ),
            (
                "float ns::mean<4u>(float (&) [4u])",
                "_ZN2ns4meanILj4EEEfRAT__f",
                "float ns::mean<4u>(float (&) [4u])",
                Match::Yes,
            ),
            (
                "(anonymous namespace)::go()",
                "_ZN12_GLOBAL__N_12goEv",
                "(anonymous namespace)::go()",
                Match::Yes,
            ),
        ] {
            assert_eq!(
                matches(wanted, symbol, shown),
                expected,
                "{wanted} {symbol}"
            );
        }
    }
}
