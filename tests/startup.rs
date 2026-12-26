//! `stackcheck startup`: mistakes that stop the firmware without a debugger.

mod common;
use common::{elf, func, halves, with_processor, Symbol, BASE};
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

/// A vector table of 20 words at offset 0, `Reset_Handler` at 80 and `other`
/// at 84. The start address of `elf` is not used then.
fn with_table(change: impl Fn(&mut [u32; 20]), reset: [u16; 2], more: &[u16]) -> Elf {
    let other = BASE + 84 + 1;
    let mut table = [other; 20];
    (table[0], table[1]) = (0x2000_1000, BASE + 80 + 1);
    change(&mut table);
    let mut code: Vec<u16> = table
        .iter()
        .flat_map(|w| [*w as u16, (*w >> 16) as u16])
        .collect();
    code.extend(reset);
    code.extend([0x4770, 0xbf00]);
    code.extend(more);
    let object = Symbol {
        info: 1,
        value: BASE,
        ..func("vectors", 0, 80)
    };
    let symbols = [object, func("Reset_Handler", 80, 4), func("other", 84, 4)];
    let mut bytes = with_processor(elf(&halves(&code), &symbols), 13, b'M');
    bytes[24..28].copy_from_slice(&(BASE + 81).to_le_bytes());
    Elf::parse(bytes).unwrap()
}

/// The result, or `Ok`.
fn status(elf: &Elf) -> Status {
    let found = checked(elf, &[]);
    found
        .rows
        .first()
        .map_or(Status::Ok, |r| r.issues[0].status)
}

const STOP: [u16; 2] = [0xe7fe, 0xbf00];

#[test]
fn the_stack_must_start_at_a_multiple_of_eight() {
    for (top, expected) in [
        (0x2000_1000, Status::Ok),
        (0x2000_1008, Status::Ok),
        (0x2000_1004, Status::BadStackStart),
        (0x2000_0fff, Status::BadStackStart),
    ] {
        assert_eq!(
            status(&with_table(|t| t[0] = top, STOP, &[])),
            expected,
            "{top:x}"
        );
    }
}

#[test]
fn the_stack_must_start_inside_the_chosen_chip() {
    let chip = stackcheck::mcu::find("STM32F103C8").unwrap(); // 20 KB
    for (top, inside) in [
        (0x2000_5000, true),
        (0x2000_5008, false),
        (0x1000_9000, true),
    ] {
        let elf = with_table(|t| t[0] = top, STOP, &[]);
        assert_eq!(
            stackcheck::startup::outside(&elf, &chip).is_none(),
            inside,
            "{top:x}"
        );
    }
}

#[test]
fn a_handler_without_the_thumb_bit_is_found() {
    assert_eq!(status(&with_table(|t| t[17] = 0, STOP, &[])), Status::Ok);
    let elf = with_table(|t| t[17] = BASE + 84, STOP, &[]);
    let found = checked(&elf, &[]);
    assert_eq!(found.rows[0].function, "other");
    assert_eq!(found.rows[0].issues[0].status, Status::BadVectorTable);
    assert!(found.rows[0].issues[0].message.contains("IRQ 1"));
    // Reserved places can hold any number.
    assert_eq!(
        status(&with_table(|t| t[8] = 0x1234_5678, STOP, &[])),
        Status::Ok
    );
}

#[test]
fn the_fpu_must_be_switched_on() {
    // vadd.f32 s0, s0, s0
    let float = [0xee30, 0x0a00];
    assert_eq!(status(&with_table(|_| (), float, &[])), Status::FpuOff);
    // The address of the register is known somewhere.
    let on = with_table(|_| (), float, &[0xed88, 0xe000]);
    assert_eq!(status(&on), Status::Ok);
}

/// Real compiler output of `examples/waits/firmware.c`. Functions say in their
/// name what must be found; tests/external.rs tries other compiler options.
#[test]
fn waits_that_gcc_emptied_are_found_once() {
    const EXAMPLE: &str = "examples/build/waits/firmware.elf";
    let run = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let outcome = stackcheck::cli::run(&args).unwrap();
        (outcome.code, outcome.stdout)
    };
    let (code, text) = run(&["startup", EXAMPLE]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("[MISSING_VOLATILE] bad_removed\n"), "{text}");
    assert!(text.contains("the compiler removed gone."), "{text}");
    assert!(text.contains("firmware.c:15"), "{text}");
    assert!(text.contains("Note: note_removed stays"), "{text}");

    let (code, text) = run(&["check", EXAMPLE, "--details"]);
    assert_eq!(code, 1, "{text}");
    let count = |what: &str| text.matches(what).count();
    assert_eq!(count("[MISSING_VOLATILE] bad_removed"), 1, "{text}");
    assert_eq!(count("bad_kept sets kept and then stays"), 1, "{text}");
    assert_eq!(count("[MISSING_VOLATILE] bad_kept"), 0, "{text}");
    assert!(text.contains("Note: note_kept sets kept"), "{text}");
    assert!(!text.contains("ok_"), "{text}");
}
