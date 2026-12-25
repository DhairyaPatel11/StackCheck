//! Two tasks that share the heap of the C library.

mod common;
use common::{elf, func, halves};
use stackcheck::elf::Elf;
use stackcheck::newlib::{growth, Limit};
use stackcheck::pointers;
use stackcheck::tasks::{calculate, Row, Rtos, Task, Tasks};
use stackcheck::verify::Status;

const BL: u16 = 0xf000;
/// `bl` from offset `from` to offset `to`, forwards.
fn call(from: u16, to: u16) -> u16 {
    0xf800 | ((to - from - 4) / 2)
}

/// `one` and `two` call `get`, which calls `helper` and then `malloc`.
/// `lock` is the code of `__malloc_lock`.
fn rows(lock: [u16; 2], helper: &'static str, heap: &'static str, names: [&str; 2]) -> Vec<Row> {
    let code = [
        BL,
        call(0, 16),
        0xe7fe,
        0xbf00, // one
        BL,
        call(8, 16),
        0xe7fe,
        0xbf00, // two
        BL,
        call(16, 28),
        BL,
        call(20, 32),
        0x4770,
        0xbf00, // get
        0x4770,
        0xbf00, // helper
        0x4770,
        0xbf00, // malloc
        lock[0],
        lock[1], // __malloc_lock
        0x4770,
        0xbf00, // __retarget_lock_acquire_recursive
    ];
    let symbols = [
        func("one", 0, 8),
        func("two", 8, 8),
        func("get", 16, 12),
        func(helper, 28, 4),
        func(heap, 32, 4),
        func("__malloc_lock", 36, 4),
        func("__retarget_lock_acquire_recursive", 40, 4),
    ];
    let elf = Elf::parse(elf(&halves(&code), &symbols)).unwrap();
    let task = |name: &str| Task {
        entry: name.to_owned(),
        address: elf
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap()
            .address,
        file: None,
        stack: 4096,
        created_by: "main".into(),
        created_at: None,
        rtos: Rtos::FreeRtos,
    };
    let tasks = Tasks {
        found: names.iter().map(|n| task(n)).collect(),
        unresolved: Vec::new(),
    };
    calculate(
        &elf,
        &tasks,
        None,
        &pointers::find(&elf, &[]).unwrap(),
        false,
    )
}

fn locked(rows: &[Row]) -> bool {
    rows.iter().all(|r| r.status() != Status::HeapNotLocked)
}

fn note(rows: &[Row]) -> String {
    rows.iter()
        .flat_map(|r| r.notes.clone())
        .filter(|n| n.contains("C library"))
        .collect()
}

/// `b.n` to the next function, which only returns: what newlib comes with.
const JUMP: [u16; 2] = [0xe000, 0xbf00];
const BOTH: [&str; 2] = ["one", "two"];

#[test]
fn an_empty_lock_is_reported_once() {
    for lock in [JUMP, [0x4770, 0xbf00]] {
        let found = rows(lock, "helper", "malloc", BOTH);
        assert_eq!(found[0].status(), Status::HeapNotLocked);
        let message = &found[0].issues[0].message;
        assert!(message.starts_with("one and two use") && message.contains("one -> get -> malloc"));
        assert_eq!(found[1].status(), Status::Ok);
    }
    // One function can be two tasks.
    assert!(!locked(&rows(JUMP, "helper", "free", ["one", "one"])));
}

#[test]
fn what_is_locked_or_not_shared_passes() {
    // A lock of the project: `nop; bx lr` stands for any code.
    let found = rows([0xbf00, 0x4770], "helper", "malloc", BOTH);
    assert!(locked(&found) && note(&found).is_empty());
    // Something else than the heap
    let found = rows(JUMP, "helper", "memcpy", BOTH);
    assert!(locked(&found) && note(&found).is_empty());
    let found = rows(JUMP, "helper", "malloc", ["one", "malloc"]);
    assert!(locked(&found) && note(&found).is_empty());
}

#[test]
fn a_lock_further_out_and_printf_are_only_noted() {
    let found = rows(JUMP, "xSemaphoreTake", "malloc", BOTH);
    assert!(locked(&found));
    assert!(note(&found).contains("get seems to lock it"), "{found:?}");
    let found = rows(JUMP, "helper", "_Balloc", BOTH);
    assert!(locked(&found) && note(&found).contains("%f"), "{found:?}");
}

/// Where the heap begins, and a variable before it
const HEAP: u32 = 0x2000_2000;

/// A task that calls `malloc`, and `_sbrk` with the instruction `compare`.
/// `creator` is a function that the firmware has as well.
fn growing(compare: u16, creator: &'static str, variable: u32) -> (Elf, Row) {
    let code = [
        BL,
        call(0, 8),
        0xe7fe,
        0xbf00, // task: bl malloc; b .
        0xe000,
        0xbf00, // malloc: b _sbrk
        0x4b05, // _sbrk: ldr r3, =heap_end
        0x681a, // ldr r2, [r3]
        0xb902, // cbnz r2, +0
        0x4a05, // ldr r2, =end
        0x1880, // adds r0, r0, r2
        compare,
        0xd802, // bhi 1f
        0x6018, // str r0, [r3]
        0x4610, // mov r0, r2
        0x4770, // bx lr
        0x2000, // 1: movs r0, #0
        0x4770, // bx lr
        (variable & 0xffff) as u16,
        (variable >> 16) as u16,
        (HEAP & 0xffff) as u16,
        (HEAP >> 16) as u16,
    ];
    let place = |name, value, size, info| common::Symbol {
        name,
        value,
        size,
        info,
        section: 0xfff1,
    };
    let symbols = [
        func("task", 0, 8),
        func("malloc", 8, 4),
        func("_sbrk", 12, 24),
        func(creator, 0, 8),
        place("end", HEAP, 0, 16),
        place("heap_end", variable, 4, 17),
    ];
    let elf = Elf::parse(elf(&halves(&code), &symbols)).unwrap();
    let task = Task {
        entry: "task".into(),
        address: elf
            .functions
            .iter()
            .find(|f| f.name == "task")
            .unwrap()
            .address,
        file: None,
        stack: 4096,
        created_by: "main".into(),
        created_at: None,
        rtos: Rtos::FreeRtos,
    };
    let tasks = Tasks {
        found: vec![task],
        unresolved: Vec::new(),
    };
    let pointers = pointers::find(&elf, &[]).unwrap();
    let row = calculate(&elf, &tasks, None, &pointers, false).remove(0);
    (elf, row)
}

const WITH_SP: u16 = 0x4568; // cmp r0, sp
const WITH_R1: u16 = 0x4288; // cmp r0, r1
const WITH_0: u16 = 0x2800; // cmp r0, #0
const VARIABLE: u32 = 0x2000_0100;

#[test]
fn a_limit_at_the_stack_of_the_task_is_reported() {
    let (elf, row) = growing(WITH_SP, "xTaskCreate", VARIABLE);
    let found = growth(&elf).unwrap();
    assert_eq!(
        (found.limit, found.start),
        (Limit::StackPointer, Some(HEAP))
    );
    let issue = row.issues.iter().find(|i| i.status == Status::HeapStuck);
    assert!(
        issue.unwrap().message.contains("task uses malloc"),
        "{row:?}"
    );
}

#[test]
fn other_limits_are_not_reported() {
    for (compare, limit) in [(WITH_R1, Limit::Other), (WITH_0, Limit::Missing)] {
        let (elf, row) = growing(compare, "xTaskCreate", VARIABLE);
        assert_eq!(growth(&elf).unwrap().limit, limit);
        assert!(row.issues.iter().all(|i| i.status != Status::HeapStuck));
        assert!(row.notes.iter().all(|n| !n.contains("_sbrk")), "{row:?}");
    }
}

/// The stack of the task may be behind the heap, so it is only noted.
#[test]
fn a_stack_in_an_unknown_place_is_only_noted() {
    for (creator, variable) in [
        ("xTaskCreate", HEAP + 0x1000),
        ("vPortDefineHeapRegions", VARIABLE),
    ] {
        let (_, row) = growing(WITH_SP, creator, variable);
        assert!(row.issues.iter().all(|i| i.status != Status::HeapStuck));
        assert!(row.notes.iter().any(|n| n.contains("_sbrk")), "{row:?}");
    }
}

/// Any code in `_sbrk` must be judged without a panic or an endless loop.
#[test]
fn random_code_is_no_problem() {
    let mut seed = 0x2545_f491_u32;
    for _ in 0..3000 {
        let code: Vec<u16> = (0..40)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                // Half of them are the first part of a long instruction or a jump.
                match seed >> 30 {
                    0 => 0xe000 | seed as u16,
                    1 => 0xd000 | (seed & 0xf0f) as u16,
                    _ => seed as u16,
                }
            })
            .collect();
        let elf = Elf::parse(elf(&halves(&code), &[func("_sbrk", 0, 80)])).unwrap();
        let _ = growth(&elf);
    }
}
