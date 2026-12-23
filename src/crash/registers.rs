//! Finds register values in the text that a fault handler printed.
//!
//! Every handler prints something else, so this looks for the name of a
//! register, and then for a value on the same line with nothing unknown between.

use crate::{err, Result};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Register {
    /// r0 to r12
    R(u8),
    Sp,
    Lr,
    Pc,
    Xpsr,
    Msp,
    Psp,
    ExcReturn,
    Cfsr,
    Hfsr,
    Mmfar,
    Bfar,
    /// Parts of the CFSR
    Mmfsr,
    Bfsr,
    Ufsr,
    Sfsr,
    Sfar,
}

impl Register {
    fn named(word: &str) -> Option<Self> {
        use Register::*;
        let word = word.to_ascii_lowercase();
        let word = word.strip_prefix("scb").unwrap_or(&word);
        let word = word.strip_prefix("stacked").unwrap_or(word);
        let word = word.trim_matches('_');
        if let Some(number) = word.strip_prefix('r') {
            return match number.parse().ok().filter(|_| number.len() < 3)? {
                n @ 0..=12u8 => Some(R(n)),
                13 => Some(Sp),
                14 => Some(Lr),
                15 => Some(Pc),
                _ => None,
            };
        }
        Some(match word {
            "a1" => R(0),
            "a2" => R(1),
            "a3" => R(2),
            "a4" => R(3),
            "ip" => R(12),
            "sp" => Sp,
            "lr" => Lr,
            "pc" => Pc,
            "xpsr" | "psr" => Xpsr,
            "msp" => Msp,
            "psp" => Psp,
            "exc_return" => ExcReturn,
            "cfsr" => Cfsr,
            // The second is a typing error in the handler of Teensy 4.
            "hfsr" | "htsr" => Hfsr,
            "mmfar" | "mmar" | "mfar" => Mmfar,
            "bfar" => Bfar,
            "mmfsr" | "mfsr" | "mmsr" => Mmfsr,
            "bfsr" => Bfsr,
            "ufsr" => Ufsr,
            "sfsr" => Sfsr,
            "sfar" => Sfar,
            _ => return None,
        })
    }

    pub fn name(self) -> String {
        match self {
            Register::R(number) => format!("r{number}"),
            Register::ExcReturn => "EXC_RETURN".into(),
            other => format!("{other:?}").to_uppercase(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Registers {
    pub values: BTreeMap<Register, u32>,
    pub notes: Vec<String>,
    /// Words of a dump of the stack, by address
    pub stack: BTreeMap<u32, u32>,
}

impl Registers {
    pub fn get(&self, register: Register) -> Option<u32> {
        self.values.get(&register).copied()
    }
}

/// What Zephyr prints instead of the CFSR, and its bit.
const PHRASES: [(&str, u32); 15] = [
    ("instruction access violation", 0),
    ("data access violation", 1),
    ("instruction bus error", 8),
    ("imprecise data bus error", 10),
    ("precise data bus error", 9),
    ("unstacking error", 11),
    ("stacking error", 12),
    ("lazy state preservation", 13),
    ("undefined instruction", 16),
    ("illegal use of the epsr", 17),
    ("illegal load of exc_return", 18),
    ("no coprocessor instructions", 19),
    ("stack overflow (context area not valid)", 20),
    ("unaligned memory access", 24),
    ("division by zero", 25),
];

/// Words that may stand between a name and its value.
const FILLERS: [&str; 14] = [
    "address", "addr", "register", "reg", "value", "is", "at", "volatile", "const", "unsigned",
    "int", "long", "uint32_t", "hex",
];

const LONGEST: usize = 1 << 20;

/// Words, and every other character for itself.
fn pieces(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let size = match is_word(first) {
            true => rest.find(|c| !is_word(c)).unwrap_or(rest.len()),
            false => first.len_utf8(),
        };
        let (piece, after) = rest.split_at(size);
        if !piece.trim().is_empty() {
            found.push(piece);
        }
        rest = after;
    }
    found
}

/// The value, and whether it is certainly hexadecimal.
fn value(word: &str) -> Option<(u32, bool)> {
    let digits = word.strip_prefix("0x").or_else(|| word.strip_prefix("0X"));
    let certain = digits.is_some();
    // Some print the full 64 bits, or `u` and `UL` as in C.
    let digits = digits.unwrap_or(word);
    let digits = digits.trim_end_matches(['u', 'U', 'l', 'L']);
    let digits = match digits.trim_start_matches('0') {
        "" if !digits.is_empty() => "0",
        short => short,
    };
    let plain = digits.len() <= 8 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    let number = u32::from_str_radix(digits, 16).ok().filter(|_| plain)?;
    Some((number, certain || digits.bytes().any(|b| b > b'9')))
}

pub fn parse(text: &str) -> Result<Registers> {
    if text.len() > LONGEST {
        return err("the text with the registers is too long; cut out the part about the crash");
    }
    let mut found = Registers::default();
    let mut unclear = false;
    let mut twice = false;
    let mut phrases = 0u32;
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        // "imprecise ..." contains "precise ...", so only the first counts.
        if let Some((_, bit)) = PHRASES.iter().find(|(text, _)| lower.contains(text)) {
            phrases |= 1 << bit;
        }
        if let Some((start, words)) = super::stack::line(line) {
            for (at, word) in (0u32..).zip(words) {
                let at = start.wrapping_add(4 * at);
                found.stack.entry(at).or_insert(word);
            }
            continue;
        }
        let pieces = pieces(line);
        let mut at = 0;
        while at < pieces.len() {
            let Some(mut register) = Register::named(pieces[at]) else {
                at += 1;
                continue;
            };
            at += 1;
            // NuttX prints `R0: ` or `R0-R7: ` and then several values.
            let mut several = matches!(register, Register::R(_));
            let mut range = false;
            while at < pieces.len() {
                let piece = pieces[at];
                if let Some((number, certain)) = value(piece).filter(|_| {
                    // `a1` to `a4` are both a register and a number.
                    Register::named(piece).is_none()
                }) {
                    unclear |= !certain && number > 9;
                    twice |= *found.values.entry(register).or_insert(number) != number;
                    at += 1;
                    let next = match register {
                        Register::R(12) => Register::Sp,
                        Register::R(n) => Register::R(n + 1),
                        Register::Sp => Register::Lr,
                        Register::Lr => Register::Pc,
                        _ => break,
                    };
                    let more = pieces.get(at).is_some_and(|p| {
                        p.len() == 8 && value(p).is_some() || range && value(p).is_some()
                    });
                    if !several || !more {
                        break;
                    }
                    register = next;
                    continue;
                }
                let other = Register::named(piece);
                if other == Some(register) {
                    several = false;
                } else if let (Some(_), Some("-")) = (other, pieces.get(at - 1).copied()) {
                    range = true;
                } else if piece.len() == 1 && !piece.as_bytes()[0].is_ascii_alphanumeric()
                    || FILLERS.contains(&piece.to_ascii_lowercase().as_str())
                    // Zephyr counts from a1 and also names v1 to v8.
                    || piece.len() == 2 && matches!(piece.as_bytes(), [b'a' | b'v', b'1'..=b'8'])
                {
                    // Nothing that changes the meaning
                } else {
                    break;
                }
                at += 1;
            }
        }
    }
    let parts = [
        (Register::Mmfsr, 0),
        (Register::Bfsr, 8),
        (Register::Ufsr, 16),
    ];
    let parts: Vec<u32> = parts
        .iter()
        .filter_map(|(part, shift)| Some(found.get(*part)?.wrapping_shl(*shift)))
        .collect();
    if !parts.is_empty() {
        let all = parts.iter().fold(0, |all, part| all | part);
        found.values.entry(Register::Cfsr).or_insert(all);
    }
    if phrases != 0 && found.get(Register::Cfsr).is_none() {
        // Zephyr prints an address only if it is valid.
        let known = |r| u32::from(found.get(r).is_some());
        let bits = phrases | known(Register::Mmfar) << 7 | known(Register::Bfar) << 15;
        found.values.insert(Register::Cfsr, bits);
        let note = "The text names the cause in words; the CFSR was worked out from them.";
        found.notes.push(note.into());
    }
    if found.values.is_empty() {
        return err(
            "no register values found; paste what the fault handler printed, such as \
             \"PC = 0x08001234  LR = 0x08000f01  CFSR = 0x00008200\"",
        );
    }
    if unclear {
        let note = "Values without 0x were read as hexadecimal.";
        found.notes.push(note.into());
    }
    if twice {
        let note =
            "A register appears with several values, perhaps from several crashes. The first \
                    one was used.";
        found.notes.push(note.into());
    }
    Ok(found)
}
