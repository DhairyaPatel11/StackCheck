//! FreeRTOS tasks whose function can return.

mod common;
use common::{elf, func, halves, with_processor, BASE};
use stackcheck::elf::Elf;
use stackcheck::pointers;
use stackcheck::tasks::{calculate, Rtos, Task, Tasks};
use stackcheck::verify::Status;

const PUSH: u16 = 0xb510; // push {r4, lr}
const POP: u16 = 0xbd10; // pop {r4, pc}
const STAY: u16 = 0xe7fe; // b to itself
const NOP: u16 = 0xbf00;

/// The task takes 16 bytes. It calls the function behind it, at 16.
fn call(from: u16) -> [u16; 2] {
    [0xf000, 0xf800 | ((16 - from - 4) / 2)]
}

/// Whether the task fails and whether there is a note.
fn judged(
    task: [u16; 8],
    callee: (&'static str, u16),
    error: &'static str,
    rtos: Rtos,
) -> (bool, bool) {
    let mut code = task.to_vec();
    code.extend([callee.1, NOP, NOP, NOP, STAY, NOP]);
    let symbols = [
        func("task", 0, 16),
        func(callee.0, 16, 8),
        func(error, 24, 4),
    ];
    let elf = Elf::parse(with_processor(elf(&halves(&code), &symbols), 13, b'M')).unwrap();
    let task = Task {
        entry: "task".into(),
        address: BASE,
        file: None,
        stack: 1000,
        created_by: "main".into(),
        rtos,
        created_at: None,
    };
    let tasks = Tasks {
        found: vec![task],
        unresolved: Vec::new(),
    };
    let pointers = pointers::find(&elf, &[]).unwrap();
    let row = calculate(&elf, &tasks, None, &pointers, false).remove(0);
    let failed = row.status() == Status::TaskReturns;
    (failed, row.notes.iter().any(|n| n.contains("can return")))
}

#[test]
fn a_task_must_not_return() {
    let kernel = |task, callee| judged(task, callee, "prvTaskExitError", Rtos::FreeRtos);
    let [a, b] = call(2);
    let [c, d] = call(4);
    let (works, stops) = (("work", 0x4770), ("work", STAY));
    let ends = [PUSH, a, b, POP, NOP, NOP, NOP, NOP];
    assert_eq!(kernel(ends, works), (true, false));
    assert_eq!(kernel(ends, stops), (false, false));
    // cmp r0, #0; beq to the pop; otherwise it stays
    let maybe = [PUSH, 0x2800, 0xd000, STAY, POP, NOP, NOP, NOP];
    assert_eq!(kernel(maybe, works), (true, false));
    assert_eq!(
        kernel([PUSH, a, b, STAY, POP, NOP, NOP, NOP], works),
        (false, false)
    );

    let delete = ("vTaskDelete", 0x4770);
    let with = |load| kernel([PUSH, load, c, d, POP, NOP, NOP, NOP], delete);
    assert_eq!(with(0x2000), (false, false)); // movs r0, #0
    assert_eq!(with(0x2001), (true, false)); // another task
    assert_eq!(with(0x6820), (false, true)); // ldr r0, [r4]: nobody knows
                                             // blx r3
    let pointer = [PUSH, 0x4798, POP, NOP, NOP, NOP, NOP, NOP];
    assert_eq!(kernel(pointer, works), (false, true));

    // The project has its own place for tasks that return, or it is Zephyr.
    let own = judged(ends, works, "my_task_exit", Rtos::FreeRtos);
    assert_eq!(own, (false, true));
    let zephyr = judged(ends, works, "prvTaskExitError", Rtos::Zephyr);
    assert_eq!(zephyr, (false, false));
}
