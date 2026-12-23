//! `stackcheck heap`: what FreeRTOS's heap has to hold.

mod common;
use common::{elf, func, halves, with_processor};
use stackcheck::elf::Elf;
use stackcheck::heap::{check, Heap};
use stackcheck::verify::Status;
use stackcheck::{cli, render, render::Format};

const EXAMPLE: &str = "examples/build/heap/firmware.elf";

fn example(skipped: &[&str]) -> Heap {
    let skipped: Vec<String> = skipped.iter().map(|s| (*s).to_owned()).collect();
    let elf = Elf::read(EXAMPLE).unwrap();
    check(&elf, &skipped).unwrap().unwrap()
}

/// `bl` from offset `from` to offset `to`, forwards.
fn call(from: u16, to: u16) -> [u16; 2] {
    [0xf000, 0xf800 | ((to - from - 4) / 2)]
}

/// What `main`, at offset 0, asks for. `pvPortMalloc` is at 32, `vPortFree` at
/// 36, `stop` at 40 and `vTaskStartScheduler` at 44.
fn asked(code: &[u16]) -> Heap {
    let mut all = code.to_vec();
    all.resize(16, 0xbf00);
    all.extend([
        0x4770, 0xbf00, 0x4770, 0xbf00, 0xe7fe, 0xbf00, 0x4770, 0xbf00,
    ]);
    let symbols = [
        func("main", 0, 32),
        func("pvPortMalloc", 32, 4),
        func("vPortFree", 36, 4),
        func("stop", 40, 4),
        func("vTaskStartScheduler", 44, 4),
    ];
    let elf = Elf::parse(with_processor(elf(&halves(&all), &symbols), 13, b'M')).unwrap();
    check(&elf, &[]).unwrap().unwrap()
}

#[test]
fn a_heap_that_is_too_small_is_found() {
    let found = example(&[]);
    assert_eq!((found.size, found.usable), (Some(2600), Some(2592)));
    assert_eq!(found.needs, 2632);
    assert_eq!(found.issues[0].status, Status::HeapTooSmall);
    let message = &found.issues[0].message;
    assert!(message.contains("40 B too small"), "{message}");
    assert!(
        message.contains("xQueueGenericCreate in reader"),
        "{message}"
    );
    for format in [Format::Text, Format::Json, Format::Markdown, Format::Github] {
        assert!(render::heap(&found, format).contains("HEAP_TOO_SMALL"));
    }
    // Without the queue of this task
    let found = example(&["reader"]);
    assert!(found.passed() && found.needs == 2632 - 144, "{found:?}");
    assert!(check(&Elf::read(EXAMPLE).unwrap(), &["nothing".into()]).is_err());

    let args = ["check", EXAMPLE].map(str::to_owned);
    let outcome = cli::run(&args).unwrap();
    assert_eq!(outcome.code, 1);
    assert!(outcome.stdout.contains("[HEAP_TOO_SMALL] FreeRTOS heap"));
}

#[test]
fn firmware_without_a_heap_is_left_alone() {
    let elf = Elf::read("examples/build/interrupts/firmware.elf").unwrap();
    assert_eq!(check(&elf, &[]).unwrap(), None);
    // As with heap_3, no size is known, so this is no pass.
    let found = asked(&[0xe7fe]);
    assert_eq!(found.usable, None);
    assert!(render::heap(&found, Format::Text).ends_with("NOT_CHECKED\n"));
}

/// Only what happens for certain counts.
#[test]
fn branches_are_followed_if_they_are_known() {
    let ([a, b], [c, d]) = (call(6, 32), call(10, 44));
    // movs r3, #value; cmp r3, #1; bne +4; movs r0, #100; bl; bl start
    let known = |value: u16| {
        let [a, b] = call(8, 32);
        let [c, d] = call(12, 44);
        asked(&[0x2300 | value, 0x2b01, 0xd102, 0x2064, a, b, c, d, 0xe7fe])
    };
    assert_eq!((known(1).needs, known(2).needs), (112, 0));
    // ldr r3, [r1]; cbz r3, +4; movs r0, #100; bl; bl start
    let found = asked(&[0x680b, 0xb113, 0x2064, a, b, c, d, 0xe7fe]);
    assert_eq!(found.needs, 0);
    assert!(found
        .notes
        .iter()
        .any(|n| n.contains("pvPortMalloc in main")));
}

#[test]
fn a_failure_is_not_a_way_around() {
    // ldr r3, [r1]; cbz r3, over; bl stop; over: movs r0, #100; bl; bl start
    let ([a, b], [c, d], [e, f]) = (call(4, 40), call(10, 32), call(14, 44));
    let found = asked(&[0x680b, 0xb10b, a, b, 0x2064, c, d, e, f, 0xe7fe]);
    assert_eq!(found.needs, 112, "{found:?}");
}

#[test]
fn loops_and_freed_memory_count_as_often_as_they_run() {
    // movs r4, #3; again: movs r0, #100; bl; subs r4, #1; bne again; bl start
    let ([a, b], [c, d]) = (call(4, 32), call(12, 44));
    let found = asked(&[0x2403, 0x2064, a, b, 0x3c01, 0xd1fa, c, d, 0xe7fe]);
    assert_eq!(found.needs, 3 * 112, "{found:?}");
    // The same, with bl vPortFree
    let ([a, b], [e, f], [c, d]) = (call(4, 32), call(8, 36), call(16, 44));
    let found = asked(&[0x2403, 0x2064, a, b, e, f, 0x3c01, 0xd1f8, c, d, 0xe7fe]);
    assert_eq!((found.needs, found.requests.len()), (112, 3), "{found:?}");
}
