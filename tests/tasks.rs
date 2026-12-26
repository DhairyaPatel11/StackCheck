//! `stackcheck tasks`: finding RTOS tasks and checking their stacks.

mod common;
use common::{elf, func, halves, with_processor, Symbol, BASE};
use stackcheck::cli;
use stackcheck::elf::Elf;
use stackcheck::tasks::{find, Tasks};

const EXAMPLE: &str = "examples/build/task-stacks/firmware";

/// Functions `make` (the given code), `f` and the creators, in this order.
fn tasks(code: &[u16], creator: &'static str) -> Tasks {
    let elf = image(code, creator, 13, b'M');
    find(&Elf::parse(elf).unwrap(), &[]).unwrap()
}

/// `make` starts at 0 and has 64 bytes; `f` is at 64; the creator at 68.
fn image(code: &[u16], creator: &'static str, architecture: u8, profile: u8) -> Vec<u8> {
    let mut all = code.to_vec();
    all.resize(32, 0xbf00);
    all.extend([0x4770, 0xbf00, 0x4770, 0xbf00]);
    let symbols = [func("make", 0, 64), func("f", 64, 2), func(creator, 68, 2)];
    with_processor(elf(&halves(&all), &symbols), architecture, profile)
}

/// `bl` from offset `at` to the creator at 68.
fn call(at: u16) -> [u16; 2] {
    [0xf000, 0xf800 | ((68 - at - 4) / 2)]
}

/// Code that ends in a call of the creator and holds the address of `f`.
fn with_call(before: &[u16]) -> Vec<u16> {
    // ldr r0, =f, where the constant is at offset 60
    let mut code = vec![0x4800 | ((60 - 4) / 4)];
    code.extend(before);
    code.extend(call(2 * code.len() as u16));
    code.push(0xe7fe); // b .
    code.resize(30, 0xbf00);
    let f = BASE + 64 + 1;
    code.extend([f as u16, (f >> 16) as u16]);
    code
}

fn one(before: &[u16]) -> Option<u64> {
    let tasks = tasks(&with_call(before), "xTaskCreate");
    assert_eq!(tasks.found.len() + tasks.unresolved.len(), 1, "{tasks:?}");
    let task = tasks.found.first()?;
    assert_eq!(
        (task.entry.as_str(), task.created_by.as_str()),
        ("f", "make")
    );
    Some(task.stack)
}

#[test]
fn constant_stack_sizes_are_read() {
    assert_eq!(one(&[0x2280]), Some(512)); // movs r2, #128
    assert_eq!(one(&[0xf44f, 0x7280]), Some(1024)); // mov.w r2, #256
    assert_eq!(one(&[0xf240, 0x122c]), Some(1200)); // movw r2, #300
    assert_eq!(one(&[0x2540, 0x462a]), Some(256)); // movs r5, #64; mov r2, r5
    assert_eq!(one(&[0x2280, 0x3208]), Some(544)); // adds r2, #8
                                                   // Registers that the code between leaves alone
    assert_eq!(one(&[0x2280, 0x9300, 0xe9cd, 0x3401]), Some(512)); // str, strd
                                                                   // it eq; moveq r2, r2 keeps the value on both paths
    assert_eq!(one(&[0x2280, 0xbf08, 0x4612]), Some(512));
}

#[test]
fn sizes_that_vary_are_never_guessed() {
    // it eq; moveq r2, #64
    assert_eq!(one(&[0x2280, 0xbf08, 0x2240]), None);
    // beq over movs r2, #64
    assert_eq!(one(&[0x2280, 0xd000, 0x2240]), None);
    // ldrh r2, [r3]
    assert_eq!(one(&[0x2280, 0x881a]), None);
    // ldrd r2, r3, [r4], ubfx r2, r3, #0, #8 and vmov r2, s0
    assert_eq!(one(&[0x2280, 0xe9d4, 0x2300]), None);
    assert_eq!(one(&[0x2280, 0xf3c3, 0x0207]), None);
    assert_eq!(one(&[0x2280, 0xee10, 0x2a10]), None);
    // A call in between may change r2: blx r4
    assert_eq!(one(&[0x2280, 0x47a0]), None);
    // A low-overhead loop of Armv8.1-M
    assert_eq!(one(&[0x2280, 0xf00f, 0xc001]), None);
}

#[test]
fn copies_and_pointers_of_the_creator_are_reported() {
    let code = with_call(&[0x2280]);
    let copy = tasks(&code, "xTaskCreate.constprop.0");
    assert_eq!((copy.found.len(), copy.unresolved.len()), (0, 1));
    let restricted = tasks(&code, "xTaskCreateRestricted");
    assert_eq!(
        (restricted.found.len(), restricted.unresolved.len()),
        (0, 1)
    );
    // The creator's address is stored, but no call uses it.
    let mut stored = code.clone();
    let creator = BASE + 68 + 1;
    stored[28] = creator as u16;
    stored[29] = (creator >> 16) as u16;
    let pointer = tasks(&stored, "xTaskCreate");
    assert_eq!((pointer.found.len(), pointer.unresolved.len()), (1, 1));
    // ldr r3, =xTaskCreate; blx r3 uses it.
    stored[1..6].copy_from_slice(&[0x2280, 0x4b0c, 0x4798, 0xe7fe, 0xbf00]);
    let through = tasks(&stored, "xTaskCreate");
    assert_eq!(
        (through.found.len(), through.unresolved.len()),
        (1, 0),
        "{through:?}"
    );
}

/// At `-O3`, GCC copies `xTaskCreate` into `vTaskStartScheduler`. Then no call of
/// it is left, and the idle task must not disappear without a word.
#[test]
fn copied_creators_are_reported() {
    let code = with_call(&[0x2280]);
    for name in [
        "pxPortInitialiseStack",
        "prvInitialiseNewTask.constprop.0",
        "arch_new_thread",
    ] {
        let copied = tasks(&code, name);
        assert_eq!(
            (copied.found.len(), copied.unresolved.len()),
            (0, 1),
            "{name}"
        );
        assert_eq!(copied.unresolved[0].created_by, "make");
    }
    // The kernel's own calls are not a problem.
    let kernel = |maker, extra| {
        let mut all = with_call(&[0x2280]);
        all.resize(32, 0xbf00);
        all.extend([0x4770, 0xbf00, 0x4770, 0xbf00]);
        let symbols = [
            func(maker, 0, 64),
            func("f", 64, 2),
            func("pxPortInitialiseStack", 68, 2),
            func(extra, 70, 2),
        ];
        let image = with_processor(elf(&halves(&all), &symbols), 13, b'M');
        find(&Elf::parse(image).unwrap(), &[])
    };
    assert!(
        kernel("prvInitialiseNewTask", "vTaskSwitchContext").is_err(),
        "no tasks"
    );
    assert_eq!(
        kernel("vTaskStartScheduler", "g").unwrap().unresolved.len(),
        1
    );
    // The last function that every task needs was copied as well.
    let gone = tasks(&code, "vTaskSwitchContext");
    assert_eq!((gone.found.len(), gone.unresolved.len()), (0, 1));
}

#[test]
fn static_zephyr_threads_come_from_their_table() {
    let record = |stack: u32, entry: u32| -> Vec<u8> {
        let words = [0x2000_0000, 0x2000_0100, stack, entry, 0, 0];
        words.iter().flat_map(|w: &u32| w.to_le_bytes()).collect()
    };
    let object = |name, offset| Symbol {
        info: 1 << 4 | 1,
        value: BASE + offset,
        ..func(name, 0, 24)
    };
    let mut bytes = halves(&[0x4770, 0xbf00]);
    bytes.extend(record(1024, BASE + 1));
    bytes.extend(record(512, 0));
    let symbols = [
        func("worker", 0, 2),
        object("_k_thread_data_good", 4),
        object("_k_thread_data_bad", 28),
    ];
    let found = find(
        &Elf::parse(with_processor(elf(&bytes, &symbols), 17, b'M')).unwrap(),
        &[],
    )
    .unwrap();
    assert_eq!(found.found.len(), 1);
    assert_eq!(
        (found.found[0].entry.as_str(), found.found[0].stack),
        ("worker", 1024)
    );
    assert_eq!(found.unresolved.len(), 1, "a record without a function");
    // A table without names must not go unnoticed.
    let symbols = [
        func("worker", 0, 2),
        object("__static_thread_data_list_start", 4),
        object("__static_thread_data_list_end", 52),
    ];
    let found = find(
        &Elf::parse(with_processor(elf(&bytes, &symbols), 17, b'M')).unwrap(),
        &[],
    )
    .unwrap();
    assert_eq!((found.found.len(), found.unresolved.len()), (0, 1));
}

#[test]
fn only_cortex_m_firmware_with_tasks_is_accepted() {
    let code = with_call(&[0x2280]);
    let result = |architecture, profile, creator| {
        find(
            &Elf::parse(image(&code, creator, architecture, profile)).unwrap(),
            &[],
        )
    };
    assert!(result(13, 0, "xTaskCreate").is_ok());
    assert!(result(10, b'M', "xTaskCreate").is_ok());
    // Cortex-A saves other registers.
    assert!(result(10, b'A', "xTaskCreate").is_err());
    assert!(result(0, 0, "xTaskCreate").is_err());
    assert!(result(13, b'M', "somethingElse").is_err());
}

fn run(args: &[&str]) -> (u8, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    match cli::run(&args) {
        Ok(outcome) => (outcome.code, outcome.stdout),
        Err(error) => (2, error.0),
    }
}

/// Real compiler output, stored in the repository.
#[test]
fn a_stack_that_only_overflows_when_interrupted_is_found() {
    let (elf, report) = (format!("{EXAMPLE}.elf"), format!("{EXAMPLE}.json"));
    let su = ["--su-dir", "examples/build/task-stacks"];
    let (code, text) = run(&["tasks", &elf, &report, su[0], su[1]]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("[STACK_TOO_SMALL] logger_task"), "{text}");
    assert!(text.contains("The stack is 32 B too small."), "{text}");
    assert!(text.contains("[OK] control_task"), "{text}");
    // Floating point: 104 + 4 + 32 + 12 + 64 bytes, and 8 for alignment
    assert!(
        text.contains("[OK] filter_task") && text.contains("224 B for being"),
        "{text}"
    );
    // The same task passes a check of the reported number alone.
    let (code, _) = run(&["verify", &elf, &report, "--target", "logger_task:::256"]);
    assert_eq!(code, 0);

    let (code, text) = run(&["tasks", &elf, &report, "--skip", "Reset_Handler"]);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("logger_task"));
    // Without a report, the need comes from the machine code alone.
    for more in [&[][..], &su[..]] {
        let (code, text) = run(&[&["tasks", &elf][..], more].concat());
        assert_eq!(code, 1, "{text}");
        assert!(text.contains("[STACK_TOO_SMALL] logger_task"), "{text}");
        assert!(text.contains("[OK] control_task"), "{text}");
    }
    for format in ["json", "markdown", "github"] {
        assert_eq!(run(&["tasks", &elf, &report, "--format", format]).0, 1);
    }
}

#[test]
fn bad_use_of_tasks_is_an_error() {
    let elf = format!("{EXAMPLE}.elf");
    assert_eq!(run(&["tasks"]).0, 2);
    assert_eq!(run(&["tasks", &elf, "--tag", "x"]).0, 2, "needs a report");
    assert_eq!(run(&["tasks", &elf, "--skip", "nothing"]).0, 2);
    // A report without the tasks proves nothing.
    let other = "examples/build/name-collision/normal.json";
    let (code, text) = run(&["tasks", &elf, other]);
    assert_eq!(code, 1);
    assert!(text.contains("MISSING_REPORT") && text.contains("--report-tasks"));
}
