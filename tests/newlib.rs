//! Two tasks that share the heap of the C library.

mod common;
use common::{elf, func, halves};
use stackcheck::elf::Elf;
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
