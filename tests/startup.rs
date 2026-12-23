//! `stackcheck startup`: mistakes that stop the firmware without a debugger.

mod common;
use common::{elf, func, halves, with_processor, Symbol};
use stackcheck::elf::Elf;
use stackcheck::startup::{asking, check, Startup};
use stackcheck::verify::Status;
use stackcheck::{pointers, render, render::Format};

/// `bkpt 0xab; bx lr`
const ASK: [u16; 2] = [0xbeab, 0x4770];

/// `bl` from offset `from` to offset `to`, forwards.
fn call(from: u16, to: u16) -> [u16; 2] {
    [0xf000, 0xf800 | ((to - from - 4) / 2)]
}

/// Starts at `Reset_Handler`, offset 0.
fn firmware(code: &[u16], symbols: &[Symbol]) -> Elf {
    Elf::parse(with_processor(elf(&halves(code), symbols), 13, b'M')).unwrap()
}

fn checked(elf: &Elf, skipped: &[&str]) -> Startup {
    let skipped: Vec<String> = skipped.iter().map(|s| (*s).to_owned()).collect();
    check(elf, &pointers::find(elf, &[]).unwrap(), &skipped).unwrap()
}

/// `Reset_Handler` calls the second function, which has semihosting.
fn asks_at_once(name: &'static str) -> Elf {
    let [a, b] = call(0, 8);
    let code = [a, b, 0xe7fe, 0xbf00, ASK[0], ASK[1]];
    firmware(&code, &[func("Reset_Handler", 0, 8), func(name, 8, 4)])
}

#[test]
fn semihosting_that_is_used_is_found() {
    let elf = asks_at_once("print");
    let found = checked(&elf, &[]);
    assert!(!found.passed());
    let row = &found.rows[0];
    assert_eq!(row.function, "print");
    assert_eq!(row.issues[0].status, Status::Semihosting);
    let message = &row.issues[0].message;
    assert!(message.contains("(Reset_Handler -> print)"), "{message}");
    for format in [Format::Text, Format::Json, Format::Markdown, Format::Github] {
        assert!(render::startup(&found, format).contains("SEMIHOSTING"));
    }
    // The user says that it only runs with a debugger.
    assert_eq!(asking(&elf), ["print"]);
    assert_eq!(checked(&elf, &["print"]), Startup::default());
    let nothing = check(&elf, &pointers::find(&elf, &[]).unwrap(), &["other".into()]);
    assert!(nothing.is_err());
}

#[test]
fn semihosting_that_is_not_used_is_no_mistake() {
    // Only linked
    let code = [0xe7fe, 0xbf00, ASK[0], ASK[1]];
    let elf = firmware(&code, &[func("Reset_Handler", 0, 4), func("print", 4, 4)]);
    let found = checked(&elf, &[]);
    assert!(
        found.passed() && found.notes[0].contains("(print)"),
        "{found:?}"
    );
    // The firmware has failed already.
    assert!(checked(&asks_at_once("abort"), &[]).passed());
    // Another breakpoint, and none at all
    let code = [0xbe00, 0xe7fe];
    let elf = firmware(&code, &[func("Reset_Handler", 0, 4)]);
    assert_eq!(checked(&elf, &[]), Startup::default());
}

/// Skipping one function must not hide the next one.
#[test]
fn only_what_was_named_is_skipped() {
    let ([a, b], [c, d]) = (call(0, 12), call(4, 16));
    let code = [a, b, c, d, 0xe7fe, 0xbf00, ASK[0], ASK[1], ASK[0], ASK[1]];
    let symbols = [
        func("Reset_Handler", 0, 12),
        func("first", 12, 4),
        func("second", 16, 4),
    ];
    let elf = firmware(&code, &symbols);
    let message = &checked(&elf, &[]).rows[0].issues[0].message;
    assert!(message.contains("1 more function does"), "{message}");
    assert_eq!(checked(&elf, &["first"]).rows[0].function, "second");
    assert!(checked(&elf, &["first", "second"]).passed());
}

/// `ldr r3, =0xe000ed00; ldr r3, [r3, #0xf0]` in the function itself.
#[test]
fn a_function_can_look_for_a_debugger_first() {
    let look = |high: u16| {
        // ldr r3, [pc, #12]; ldr.w r3, [r3, #0xf0]; lsls r3, r3, #31; bpl over
        let code = [
            0x4b03, 0xf8d3, 0x30f0, 0x07db, 0xd500, 0xbeab, 0xe7fe, 0xbf00, 0xed00, high,
        ];
        checked(&firmware(&code, &[func("Reset_Handler", 0, 20)]), &[])
    };
    assert!(look(0xe000).passed());
    assert!(!look(0x4000).passed());
}

/// Without constants in the code, as with -mpure-code.
#[test]
fn an_address_built_by_two_instructions_is_used() {
    // movw r3, #low; movt r3, #0x0800; str r3, [r1]; b .
    let with = |low: u16| {
        let code = [
            0xf240,
            0x0300 | low,
            0xf6c0,
            0x0300,
            0x600b,
            0xe7fe,
            ASK[0],
            ASK[1],
        ];
        firmware(&code, &[func("Reset_Handler", 0, 12), func("task", 12, 4)])
    };
    assert!(!checked(&with(13), &[]).passed());
    assert!(checked(&with(12), &[]).passed());
}
