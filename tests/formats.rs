//! Formats that newlib-nano leaves out.

mod common;
use common::{elf, func, halves, with_processor, BASE};
use stackcheck::elf::Elf;
use stackcheck::verify::Status;
use stackcheck::{pointers, startup};

/// `main` gives `format` to `log_text(format, ...)`, which calls `vprintf`.
/// `body` is the code of `log_text` between its `push` and its call.
fn found(format: &str, body: [u16; 2], worker: &'static str, lengths: &str) -> Vec<String> {
    let text = BASE + 44;
    let code = [
        0x4801, // main: ldr r0, =format
        0xf000,
        0xf803, // bl log_text
        0x4770,
        text as u16,
        (text >> 16) as u16,
        0xb40f, // log_text: push {r0-r3}
        0xb500, // push {lr}
        body[0],
        body[1],
        0xf000,
        0xf802, // bl vprintf
        0xe7fe,
        0xbf00,
        0xf000, // vprintf
        0xf802, // bl _printf_i
        0x4770,
        0xbf00,
        0x4770, // _printf_i
        0xbf00,
    ];
    let mut bytes = halves(&code);
    bytes.extend(lengths.as_bytes());
    bytes.push(0);
    bytes.extend(format.as_bytes());
    bytes.extend([0; 4]);
    bytes.resize(bytes.len() / 4 * 4, 0);
    let symbols = [
        func("main", 0, 12),
        func("log_text", 12, 16),
        func("vprintf", 28, 8),
        func(worker, 36, 4),
    ];
    let elf = Elf::parse(with_processor(elf(&bytes, &symbols), 13, b'M')).unwrap();
    let pointers = pointers::find(&elf, &[]).unwrap();
    let rows = startup::check(&elf, &pointers, &[]).unwrap().rows;
    let issues = rows.into_iter().flat_map(|row| {
        let own = |i: &stackcheck::verify::Issue| i.status == Status::FormatNotSupported;
        let issues = row.issues.into_iter().filter(own);
        issues.map(move |i| format!("{}: {}", row.function, i.message))
    });
    issues.collect()
}

/// ldr r0, [sp, #4]; add r1, sp, #8
const PASSES: [u16; 2] = [0x9801, 0xa902];

#[test]
fn a_format_is_found_through_a_log_function() {
    let rows = found("v=%.2f %zu", PASSES, "_printf_i", "hlL");
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[0].starts_with("main: In \"v=%.2f %zu\" for log_text, %.2f prints nothing"));
    assert!(rows[1].contains("%zu prints the letters zu"), "{rows:?}");
}

#[test]
fn other_formats_and_libraries_are_right() {
    assert!(found("%d 100%%f %ld", PASSES, "_printf_i", "hlL").is_empty());
    // Not newlib-nano
    assert!(found("%.2f %zu", PASSES, "_other", "hlL").is_empty());
    // Built with more lengths
    assert!(found("%zu", PASSES, "_printf_i", "hljztL").is_empty());
    // The log function prints a text of its own: movs r0, #0
    assert!(found("%zu", [0x2000, 0xa902], "_printf_i", "hlL").is_empty());
    // It gives the address of the format away, not the format: add r0, sp, #4
    assert!(found("%zu", [0xa801, 0xa902], "_printf_i", "hlL").is_empty());
}

/// Any code in a log function must be judged without a panic or endless loop.
#[test]
fn random_code_is_no_problem() {
    let mut seed = 0x1234_5678_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as u16
    };
    for _ in 0..1500 {
        found("%zu", [next(), next()], "_printf_i", "hlL");
        let long: String = (0..8).map(|_| char::from(next() as u8 & 0x7f)).collect();
        found(&format!("%{long}"), PASSES, "_printf_i", "hlL");
    }
}
