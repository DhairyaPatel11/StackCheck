//! `stackcheck heap`: what FreeRTOS's heap has to hold.

mod common;
use common::{elf, func, halves, with_processor, Symbol};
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

/// As `asked`, with another function in place of `stop`, and this much heap.
fn asked_of(code: &[u16], name: &'static str, heap: u32) -> Heap {
    let mut all = code.to_vec();
    all.resize(16, 0xbf00);
    all.extend([
        0x4770, 0xbf00, 0x4770, 0xbf00, 0x4770, 0xbf00, 0x4770, 0xbf00,
    ]);
    let symbols = [
        func("main", 0, 32),
        func("pvPortMalloc", 32, 4),
        func("vPortFree", 36, 4),
        func(name, 40, 4),
        func("vTaskStartScheduler", 44, 4),
        Symbol {
            value: 0x2000_0000,
            info: 0x11,
            ..func("ucHeap", 0, heap)
        },
    ];
    let elf = Elf::parse(with_processor(elf(&halves(&all), &symbols), 13, b'M')).unwrap();
    check(&elf, &[]).unwrap().unwrap()
}

fn says(found: &Heap, text: &str) -> bool {
    found.notes.iter().any(|n| n.contains(text))
}

#[test]
fn a_request_for_nothing_takes_nothing() {
    // movs r0, #0; bl; bl start
    let ([a, b], [c, d]) = (call(2, 32), call(6, 44));
    let found = asked(&[0x2000, a, b, c, d, 0xe7fe]);
    assert_eq!((found.needs, found.requests.len()), (0, 0));
}

/// Something else gives the memory back meanwhile, or the firmware would have
/// stopped long ago.
#[test]
fn a_loop_without_an_end_counts_once() {
    // again: movs r0, #100; bl; b again
    let [a, b] = call(2, 32);
    let found = asked(&[0x2064, a, b, 0xe7fb]);
    assert_eq!(found.needs, 112, "{found:?}");
    assert!(says(&found, "one turn only"));
}

#[test]
fn a_comparison_of_other_numbers_is_not_known() {
    // movs r3, #1; cmp r3, #1; [vmrs APSR_nzcv, fpscr;] bne +4;
    // movs r0, #100; bl; bl start
    let with = |vmrs: &[u16]| {
        let at = 8 + 2 * vmrs.len() as u16;
        let ([a, b], [c, d]) = (call(at, 32), call(at + 4, 44));
        let mut code = vec![0x2301, 0x2b01];
        code.extend(vmrs);
        code.extend([0xd102, 0x2064, a, b, c, d, 0xe7fe]);
        asked(&code)
    };
    assert_eq!(with(&[]).needs, 112);
    let found = with(&[0xeef1, 0xfa10]);
    assert_eq!(found.needs, 0);
    assert!(says(&found, "pvPortMalloc in main"));
}

#[test]
fn nothing_happens_after_longjmp() {
    // bl other; movs r0, #100; bl; bl start
    let ([a, b], [c, d], [e, f]) = (call(0, 40), call(6, 32), call(10, 44));
    let code = [a, b, 0x2064, c, d, e, f, 0xe7fe];
    assert_eq!(asked_of(&code, "other", 1000).needs, 112);
    assert_eq!(asked_of(&code, "longjmp", 1000).needs, 0);
}

#[test]
fn a_smaller_second_attempt_is_no_mistake() {
    // movs r0, #250; bl; cbnz r0, +4; movs r0, #size; bl; bl start
    let with = |size: u16| {
        let ([a, b], [c, d], [e, f]) = (call(2, 32), call(10, 32), call(14, 44));
        let code = [0x20fa, a, b, 0xb910, 0x2000 | size, c, d, e, f, 0xe7fe];
        asked_of(&code, "other", 200)
    };
    let found = with(100);
    assert!(found.passed() && found.needs == 112, "{found:?}");
    assert!(says(&found, "a later one asks for less"));
    // As large as the first, so that does not help either.
    let found = with(250);
    assert_eq!(found.issues[0].status, Status::HeapTooSmall);
    // With enough room there is no second one.
    let ([a, b], [c, d]) = (call(2, 32), call(6, 44));
    let found = asked_of(&[0x20fa, a, b, c, d, 0xe7fe], "other", 1000);
    assert_eq!(found.needs, 264);
}

#[test]
fn the_size_of_several_regions_is_not_known() {
    let ([a, b], [c, d]) = (call(2, 32), call(6, 44));
    let code = [0x20fa, a, b, c, d, 0xe7fe];
    assert!(!asked_of(&code, "other", 100).passed());
    let found = asked_of(&code, "vPortDefineHeapRegions", 100);
    assert_eq!((found.usable, found.needs), (None, 264));
}

#[test]
fn what_is_not_followed_is_named() {
    // push {lr}; bl main; movs r0, #100; bl; pop {pc}
    let [a, b] = call(8, 32);
    let found = asked(&[0xb500, 0xf7ff, 0xfffd, 0x2064, a, b, 0xbd00]);
    assert!(says(&found, "Not followed to the end"), "{found:?}");
}
