//! Recognises the lines that objdump, nm and GCC print. These functions stand
//! in for the original's regular expressions.

use super::Mode;

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_hex(c: char) -> bool {
    matches!(c, '0'..='9' | 'a'..='f')
}

/// Splits off the longest prefix made of accepted characters.
fn take(text: &str, accept: impl Fn(char) -> bool) -> (&str, &str) {
    text.split_at(text.find(|c| !accept(c)).unwrap_or(text.len()))
}

fn spaces(text: &str) -> Option<&str> {
    let rest = text.trim_start();
    (rest.len() < text.len()).then_some(rest)
}

/// An address or size column: 8 to 16 hexadecimal digits.
fn column(text: &str) -> Option<(&str, u64, &str)> {
    let (digits, rest) = take(text, is_hex);
    if !(8..=16).contains(&digits.len()) {
        return None;
    }
    Some((digits, u64::from_str_radix(digits, 16).ok()?, rest))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Size<'a> {
    pub digits: &'a str,
    pub address: u64,
    pub size: u64,
    pub kind: char,
    pub name: &'a str,
    pub place: Option<(&'a str, u32)>,
}

/// `08000000 0000002c T main<TAB>/src/main.c:9`
pub fn size(line: &str, mode: Mode) -> Option<Size<'_>> {
    let (digits, address, rest) = column(line)?;
    let (_, size, rest) = column(spaces(rest)?)?;
    let rest = spaces(rest)?;
    let kind = rest.chars().next()?;
    let rest = spaces(&rest[kind.len_utf8()..])?;
    let (name, rest) = match mode {
        Mode::Fixed => take(rest, |c| !c.is_whitespace()),
        Mode::Compat { .. } => take(rest, is_word),
    };
    if name.is_empty() {
        return None;
    }
    let place = spaces(rest).and_then(|place| {
        let (path, line) = place.trim_end().rsplit_once(':')?;
        Some((path, line.parse().ok()?))
    });
    // 0.8.0 drops lines without a drive-letter path on Windows, and ignores
    // such a path elsewhere.
    let place = match mode {
        Mode::Compat { windows: true } if !place.is_some_and(|(p, _)| has_drive(p)) => return None,
        Mode::Compat { windows: false } => place.filter(|(path, _)| !path.contains(':')),
        _ => place,
    };
    Some(Size {
        digits,
        address,
        size,
        kind,
        name,
        place,
    })
}

pub fn has_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// `0800001c <work.constprop.0>:` gives the digits, address and name. 0.8.0
/// cuts the name at the first dot.
pub fn function_start(line: &str, mode: Mode) -> Option<(&str, u64, &str)> {
    let (digits, address, rest) = column(line)?;
    let (name, _) = spaces(rest)?.strip_prefix('<')?.rsplit_once(">:")?;
    if name.is_empty() {
        return None;
    }
    if mode == Mode::Fixed {
        return Some((digits, address, name));
    }
    let dot = usize::from(name.starts_with('.'));
    let (word, rest) = take(&name[dot..], is_word);
    let valid = !word.is_empty() && (rest.is_empty() || rest.starts_with('.'));
    valid.then(|| (digits, address, &name[..dot + word.len()]))
}

/// A source position that objdump prints between instructions.
pub fn source(line: &str, mode: Mode) -> Option<(&str, Option<u32>)> {
    if let Mode::Compat { .. } = mode {
        if !line.starts_with('/') {
            return None;
        }
        let (path, rest) = take(line, |c| c != ':');
        if path.len() < 2 {
            return None;
        }
        let digits = take(rest.strip_prefix(':').unwrap_or(""), |c| c.is_ascii_digit()).0;
        return Some((path, digits.parse().ok()));
    }
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    // Skips a trailing "(discriminator 3)".
    let line = line.split(" (").next()?.trim_end();
    let (path, number) = line.rsplit_once(':')?;
    let number = number.parse().ok()?;
    (!path.is_empty()).then_some((path, Some(number)))
}

/// Splits `  8e4:<TAB>f000 f824 <TAB>bl<TAB>930 <f>` into the nine-character
/// code column and what follows it.
fn instruction(line: &str) -> Option<(&str, &str)> {
    let (address, rest) = take(line.trim_start(), is_hex);
    let rest = rest.strip_prefix(':').filter(|_| !address.is_empty())?;
    let body = spaces(rest)?;
    let end = body.char_indices().nth(9).map_or(body.len(), |(at, _)| at);
    let code = &body[..end];
    let valid = code.chars().count() == 9 && code.chars().all(|c| is_hex(c) || c.is_whitespace());
    valid.then_some((code, &body[end..]))
}

pub fn code_bytes(line: &str) -> u64 {
    instruction(line).map_or(0, |(code, _)| {
        code.chars().filter(|c| *c != ' ').count() as u64 / 2
    })
}

/// Address, mnemonic and operands without comments. Data gives a name that
/// starts with a dot.
pub fn decoded(line: &str) -> Option<(u64, &str, &str)> {
    let (_, rest) = instruction(line)?;
    let address = line.trim_start().split(':').next()?;
    let (name, operands) = take(spaces(rest)?, |c| !c.is_whitespace());
    let operands = operands.split([';', '@']).next()?.trim();
    let address = u64::from_str_radix(address, 16).ok()?;
    (!name.is_empty()).then_some((address, name, operands))
}

/// Whether a line belongs to an address, readable or not.
pub fn has_address(line: &str) -> bool {
    let (address, rest) = take(line.trim_start(), is_hex);
    !address.is_empty() && rest.starts_with(":\t")
}

/// Any ARM jump or call that can name its destination.
pub fn is_direct_branch(name: &str) -> bool {
    is_arm_branch(name) || name.starts_with("cbz") || name.starts_with("cbnz") || name == "blx"
}

/// Mnemonic and operands of an instruction line.
fn operation(line: &str) -> Option<(String, &str)> {
    let (_, rest) = instruction(line)?;
    let (name, operands) = take(spaces(rest)?, |c| !c.is_whitespace());
    Some((name.to_ascii_lowercase(), spaces(operands)?))
}

fn is_arm_branch(name: &str) -> bool {
    const CONDITIONS: [&str; 18] = [
        "", "eq", "ne", "cs", "hs", "cc", "lo", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt",
        "gt", "le", "al",
    ];
    let name = name
        .strip_suffix(".w")
        .or_else(|| name.strip_suffix(".n"))
        .unwrap_or(name);
    ["b", "bl"]
        .iter()
        .filter_map(|start| name.strip_prefix(start))
        .any(|condition| CONDITIONS.contains(&condition))
}

fn is_riscv_branch(name: &str) -> bool {
    [
        "j", "jal", "jr", "jalr", "beqz", "bnez", "beq", "bne", "nlt", "bge", "bltu", "bgeu",
    ]
    .contains(&name)
}

/// Address a direct branch goes to. Lines without a `<name>` are data.
pub fn branch_target(line: &str, riscv: bool, mode: Mode) -> Option<u64> {
    if !line.contains('<') {
        return None;
    }
    let (name, operands) = operation(line)?;
    if riscv && mode == Mode::Fixed {
        // Operands may name registers first: `jal ra,800012c <f>`.
        let extra = [
            "blt", "blez", "bgez", "bgtz", "bltz", "ble", "bgt", "tail", "call",
        ];
        if !is_riscv_branch(&name) && !extra.contains(&name.as_str()) {
            return None;
        }
        let target = operands.split('<').next()?.trim().rsplit(',').next()?;
        return u64::from_str_radix(target.trim(), 16).ok();
    }
    let known = if riscv {
        is_riscv_branch(&name)
    } else {
        // `blx 930 <f>` calls a function in the other instruction set.
        is_arm_branch(&name) || (name == "blx" && mode == Mode::Fixed)
    };
    let (target, _) = take(operands, |c| is_hex(c.to_ascii_lowercase()));
    known.then(|| u64::from_str_radix(target, 16).ok())?
}

/// `blx r3`: a call through a function pointer.
pub fn is_indirect_call(line: &str, riscv: bool, mode: Mode) -> bool {
    match mode {
        // On Windows 0.8.0 leaves a carriage return that stops the match.
        Mode::Compat { windows } if windows || riscv => return false,
        _ => {}
    }
    operation(line).is_some_and(|(name, operands)| {
        let register = !operands.is_empty() && operands.trim_end().chars().all(is_word);
        if riscv {
            // `ret` is printed on its own, so any register jump-and-link counts.
            name == "jalr" && !operands.contains('<')
        } else {
            name == "blx" && register
        }
    })
}

/// A call that keeps the caller's frame, as opposed to a plain jump.
pub fn is_linking(line: &str) -> bool {
    operation(line).is_some_and(|(name, _)| {
        name == "jal"
            || name == "bl"
            || name == "blx"
            || (name.len() == 4 && name.starts_with("bl"))
    })
}

/// Address in a `bl 98` that objdump printed without a name.
pub fn unnamed_call(line: &str) -> Option<u64> {
    let (name, operands) = operation(line)?;
    let target = operands.trim_end();
    (name == "bl" && target.chars().all(is_hex)).then(|| u64::from_str_radix(target, 16).ok())?
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage<'a> {
    pub path: &'a str,
    pub line: u32,
    pub function: &'a str,
    pub size: u64,
    pub qualifiers: &'a str,
}

/// `src/a.c:14:40:name<TAB>16<TAB>dynamic,bounded`
pub fn stack_usage(text: &str, mode: Mode) -> Option<Usage<'_>> {
    let (place, rest) = text.split_once('\t')?;
    let (size, rest) = take(rest.trim_start_matches('\t'), |c| c.is_ascii_digit());
    let (qualifiers, _) = take(spaces(rest)?, |c| c.is_ascii_lowercase() || c == ',');
    if qualifiers.is_empty() {
        return None;
    }
    let (path, line, function) = place.match_indices(':').find_map(|(at, _)| {
        let path = &place[..at];
        // 0.8.0 ignores .cc, .cxx and every other extension.
        let known = [".c", ".h", ".cpp", ".hpp"];
        if mode != Mode::Fixed && !known.iter().any(|e| path.ends_with(e)) {
            return None;
        }
        let mut parts = place[at + 1..].splitn(3, ':');
        let line = parts.next()?.parse().ok()?;
        parts.next()?.parse::<u32>().ok()?;
        let function = parts.next().filter(|f| !f.is_empty())?;
        Some((path, line, function))
    })?;
    Some(Usage {
        path,
        line,
        function,
        size: size.parse().ok()?,
        qualifiers,
    })
}

/// Reduces a C++ signature to what `.su` files and c++filt agree on.
pub fn simplified(name: &str) -> String {
    let mut name = signature(name).unwrap_or_else(|| name.to_owned());
    for (from, to) in [
        ("   ", " "),
        ("  ", " "),
        ("( ", "("),
        (" )", ")"),
        ("< ", "<"),
        (" >", ">"),
        (" *", "*"),
        (" &", "&"),
    ] {
        name = name.replace(from, to);
    }
    name
}

fn signature(text: &str) -> Option<String> {
    let (head, tail) = text.split_at(text.find('(').unwrap_or(text.len()));
    let mut words: Vec<&str> = head.split(char::is_whitespace).collect();
    let last = words.pop()?;
    if !words.iter().all(|w| w.starts_with(is_word)) {
        return None;
    }
    // `name`, `Class::name` or `Class::~name`
    let (class, method) = match last.split_once("::") {
        Some((class, method)) => (class, method.strip_prefix('~').unwrap_or(method)),
        None => ("x", last),
    };
    if [class, method]
        .iter()
        .any(|w| w.is_empty() || !w.chars().all(is_word))
    {
        return None;
    }
    if tail.is_empty() {
        return Some(last.to_owned());
    }
    let (parameters, rest) = tail.split_at(tail.find(')')? + 1);
    let constant = rest.strip_prefix(char::is_whitespace) == Some("const");
    if !rest.is_empty() && !constant {
        return None;
    }
    let mut out = last.to_owned();
    let mut left = parameters;
    while !left.is_empty() {
        let (word, after) = take(left, is_word);
        out.push_str(common_type(word));
        let (other, after) = take(after, |c| !is_word(c));
        out.push_str(other);
        left = after;
    }
    out.push_str(rest);
    Some(out)
}

/// Types as c++filt prints them for 32-bit ARM.
fn common_type(word: &str) -> &str {
    match word {
        "const" => "",
        "size_t" | "uint32_t" => "unsigned long",
        "uint8_t" | "byte" => "unsigned char",
        "int8_t" => "signed char",
        "uint16_t" => "unsigned short",
        "int16_t" => "short",
        "int32_t" | "int" => "long",
        "uint64_t" => "unsigned long long",
        "int64_t" => "long long",
        other => other,
    }
}

/// Removes the white space that all lines have in common.
pub fn strip_common_indent(lines: Vec<String>) -> Vec<String> {
    let Some(first) = lines.first() else {
        return lines;
    };
    let mut indent = first[..first.len() - first.trim_start().len()].to_owned();
    for line in &lines {
        while !line.starts_with(&indent) {
            indent.pop();
        }
    }
    lines
        .into_iter()
        .map(|line| line[indent.len()..].to_owned())
        .collect()
}
