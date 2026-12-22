//! Builds tiny ARM ELF files in memory, so edge cases need no compiler.
#![allow(dead_code)] // each test binary uses a different part

pub const FUNC: u8 = 2;
pub const BASE: u32 = 0x0800_0000;

pub struct Symbol {
    pub name: &'static str,
    pub value: u32,
    pub size: u32,
    /// Binding in the high four bits, type in the low four.
    pub info: u8,
    pub section: u16,
}

/// A global Thumb function at `BASE + offset`.
pub fn func(name: &'static str, offset: u32, size: u32) -> Symbol {
    Symbol {
        name,
        value: BASE + offset + 1,
        size,
        info: 1 << 4 | FUNC,
        section: 1,
    }
}

/// The same, but `static`.
pub fn local(name: &'static str, offset: u32, size: u32) -> Symbol {
    Symbol {
        info: FUNC,
        ..func(name, offset, size)
    }
}

pub fn file(name: &'static str) -> Symbol {
    Symbol {
        name,
        value: 0,
        size: 0,
        info: 4,
        section: 0xfff1,
    }
}

/// Section 1 is `.text` at `BASE`; section 2 the symbols; section 3 the names.
pub fn elf(code: &[u8], symbols: &[Symbol]) -> Vec<u8> {
    let mut strings = vec![0u8];
    let mut table = vec![0u8; 16];
    for s in symbols {
        table.extend((strings.len() as u32).to_le_bytes());
        table.extend(s.value.to_le_bytes());
        table.extend(s.size.to_le_bytes());
        table.extend([s.info, 0]);
        table.extend(s.section.to_le_bytes());
        strings.extend(s.name.as_bytes());
        strings.push(0);
    }
    let text_at = 52u32;
    let table_at = text_at + code.len() as u32;
    let strings_at = table_at + table.len() as u32;
    let sections_at = strings_at + strings.len() as u32;

    let mut out = b"\x7fELF\x01\x01\x01".to_vec();
    out.resize(16, 0);
    out.extend(2u16.to_le_bytes()); // executable
    out.extend(40u16.to_le_bytes()); // ARM
    out.extend(1u32.to_le_bytes());
    out.extend(BASE.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(sections_at.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    for half in [52u16, 0, 0, 40, 4, 0] {
        out.extend(half.to_le_bytes());
    }
    out.extend(code);
    out.extend(&table);
    out.extend(&strings);
    let sections: [[u32; 10]; 4] = [
        [0; 10],
        [0, 1, 6, BASE, text_at, code.len() as u32, 0, 0, 2, 0],
        [0, 2, 0, 0, table_at, table.len() as u32, 3, 0, 4, 16],
        [0, 3, 0, 0, strings_at, strings.len() as u32, 0, 0, 1, 0],
    ];
    for field in sections.iter().flatten() {
        out.extend(field.to_le_bytes());
    }
    out
}

pub type Frame<'a> = (&'a str, Option<u64>);

/// A report with one tag. Each entry: name, limit, frames (`None` = `???`).
pub fn report(entries: &[(&str, Option<u64>, &[Frame])]) -> String {
    let entries: Vec<String> = entries
        .iter()
        .map(|(name, limit, frames)| {
            let total: u64 = frames.iter().filter_map(|f| f.1).sum();
            let frames: Vec<String> = frames
                .iter()
                .map(|(name, size)| {
                    let size = size.map_or("\"???\"".into(), |n| n.to_string());
                    format!(r#"{{"function":"{name}","name":"{name}","stack_size":{size}}}"#)
                })
                .collect();
            let limit = limit.map_or(String::new(), |n| format!(r#","max_stack_size":{n}"#));
            format!(
                r#""{name}":{{"max_static_stack_size":{total},"call_stack":[{}]{limit}}}"#,
                frames.join(",")
            )
        })
        .collect();
    format!(
        r#"{{"no_tag":{{"timestamp":"t","stack_report":{{{}}}}}}}"#,
        entries.join(",")
    )
}

/// Adds build attributes that name a processor: `Tag_CPU_arch` and the profile.
pub fn with_processor(mut elf: Vec<u8>, architecture: u8, profile: u8) -> Vec<u8> {
    let word = |elf: &[u8], at: usize| u32::from_le_bytes(elf[at..at + 4].try_into().unwrap());
    let headers = word(&elf, 32) as usize;
    let table = elf[headers..headers + 160].to_vec();
    // CPU name (a string), architecture, profile
    let tags = [5, b'x', 0, 6, architecture, 7, profile];
    let mut data = b"A".to_vec();
    data.extend((4 + 6 + 5 + tags.len() as u32).to_le_bytes());
    data.extend(b"aeabi\0");
    data.push(1);
    data.extend((5 + tags.len() as u32).to_le_bytes());
    data.extend(tags);
    let at = elf.len() as u32;
    elf.extend(&data);
    let new_headers = elf.len() as u32;
    elf.extend(table);
    for field in [0, 0x7000_0003, 0, 0, at, data.len() as u32, 0, 0, 1, 0u32] {
        elf.extend(field.to_le_bytes());
    }
    elf[32..36].copy_from_slice(&new_headers.to_le_bytes());
    elf[48] = 5;
    elf
}

/// Bytes of 16-bit instructions.
pub fn halves(code: &[u16]) -> Vec<u8> {
    code.iter().flat_map(|h| h.to_le_bytes()).collect()
}
