//! `stackcheck interrupts`: finding interrupt handlers and checking them.

mod common;
use common::{elf, func, halves, with_processor, Symbol, BASE};
use stackcheck::cli;
use stackcheck::elf::Elf;
use stackcheck::interrupts::{check, Interrupts, Options, Priority, Row};
use stackcheck::puncover::{collector::Collector, server, Mode};
use stackcheck::verify::Status;

const EXAMPLE: &str = "examples/build/interrupts/firmware.elf";

fn run(args: &[&str]) -> (u8, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    match cli::run(&args) {
        Ok(outcome) => (outcome.code, outcome.stdout),
        Err(error) => (2, error.0),
    }
}

/// The vector table takes the first 80 bytes, for 4 interrupts. Then come
/// `Reset_Handler` at 80, `unused` at 88, and `code` from 96.
fn firmware(handlers: [u32; 4], code: &[u16], mut symbols: Vec<Symbol>) -> Elf {
    let at = |offset: u32| BASE + offset + 1;
    let mut words = vec![0x2000_1000, at(80)];
    words.extend([at(88); 5]);
    words.extend([0; 4]);
    words.extend([at(88), at(88), 0, at(88), at(88)]);
    words.extend(handlers.map(at));
    let mut all: Vec<u16> = words
        .iter()
        .flat_map(|w| [*w as u16, (*w >> 16) as u16])
        .collect();
    all.extend([0xe7fe, 0xbf00, 0xbf00, 0xbf00]);
    all.extend([0xe7fe, 0xbf00, 0xbf00, 0xbf00]);
    all.extend(code);
    symbols.push(func("Reset_Handler", 80, 8));
    symbols.push(func("unused", 88, 8));
    Elf::parse(with_processor(elf(&halves(&all), &symbols), 13, b'M')).unwrap()
}

fn checked(elf: &Elf) -> Interrupts {
    let options = Options {
        stack: Some(1024),
        ..Options::default()
    };
    check(elf, None, &options).unwrap()
}

/// `bl` from offset `from` to offset `to`, forwards.
fn call(from: u16, to: u16) -> [u16; 2] {
    [0xf000, 0xf800 | ((to - from - 4) / 2)]
}

#[test]
fn only_real_handlers_are_listed() {
    let code = [0x4770, 0xbf00];
    let elf = firmware([88, 96, 88, 88], &code, vec![func("work", 96, 4)]);
    let found = checked(&elf);
    assert_eq!(found.rows.len(), 1, "{found:?}");
    let row = &found.rows[0];
    assert_eq!(
        (row.handler.as_str(), row.interrupt.as_str()),
        ("work", "IRQ 1")
    );
    assert_eq!(
        (&row.priority, row.status()),
        (&Priority::Unset, Status::Ok)
    );
    assert!(found.passed());
}

/// `a` pushes 8 bytes, `b` 16 and `c` 32. `main` sets priorities with `strb`.
fn nested(levels: [u16; 3]) -> Interrupts {
    let mut code = vec![
        0xb510, 0xbd10, 0xb570, 0xbd70, 0xb5f0, 0xb083, 0xb003, 0xbdf0,
    ];
    // At 112: ldr r3, =0xE000E400, then each priority; bx lr
    code.push(0x4b04);
    for (index, level) in levels.into_iter().enumerate() {
        code.extend([0x2200 | level, 0x701a | (index as u16) << 6]);
    }
    code.push(0x4770);
    code.resize(18, 0xbf00);
    code.extend([0xe400, 0xe000]);
    let symbols = vec![
        func("a", 96, 4),
        func("b", 100, 4),
        func("c", 104, 8),
        func("main", 112, 24),
    ];
    checked(&firmware([96, 100, 104, 88], &code, symbols))
}

#[test]
fn only_different_priorities_nest() {
    let frames = |found: &Interrupts| {
        let names = found.stack.nested.iter().map(|(name, bytes)| {
            let name = name.split(' ').next().unwrap_or_default();
            format!("{name}{bytes}")
        });
        names.collect::<Vec<_>>().join(" ")
    };
    let all = nested([0x10, 0x20, 0x30]);
    assert_eq!(frames(&all), "c32 b16 a8", "{all:?}");
    // Two frames of 36 bytes for being interrupted, one more before, and 8.
    assert_eq!(all.stack.needs, 56 + 3 * 36 + 8);
    let shared = nested([0x20, 0x20, 0x20]);
    assert_eq!(frames(&shared), "c32");
    assert_eq!(shared.stack.needs, 32 + 36 + 8);
    let two = nested([0x20, 0x20, 0x40]);
    assert_eq!(frames(&two), "c32 b16");
}

/// The kernel holds back 0x50, and `handler` calls `name` at 128.
fn kernel(name: &'static str, prefix: &[u16]) -> Interrupts {
    checked(&kernel_firmware(name, prefix))
}

fn kernel_firmware(name: &'static str, prefix: &[u16]) -> Elf {
    let mut code = prefix.to_vec();
    code.push(0xb510);
    let here = 96 + 2 * code.len() as u16;
    code.extend(call(here, 128));
    code.push(0xbd10);
    code.resize(16, 0xbf00);
    // mov.w r3, #0x50; msr basepri, r3; bx lr
    code.extend([0x4770, 0xbf00, 0xf04f, 0x0350, 0xf383, 0x8811, 0x4770]);
    let symbols = vec![
        func("handler", 96, 32),
        func(name, 128, 4),
        func("vTaskSwitchContext", 132, 10),
    ];
    firmware([96, 88, 88, 88], &code, symbols)
}

/// Both mistakes at once, so that nobody solves only the first.
#[test]
fn the_priority_is_named_with_the_wrong_call() {
    let message = |name, level| {
        let mut options = Options::default();
        options.priorities.push(("handler".into(), level));
        options.priority_bits = Some(4);
        let elf = kernel_firmware(name, &[]);
        let found = check(&elf, None, &options).unwrap();
        let mut issues = found.rows[0].issues.iter();
        let issue = issues.find(|i| i.status == Status::NotFromIsr).unwrap();
        issue.message.clone()
    };
    let both = message("xQueueReceive", 2);
    let priority = "needs priority 5 or a larger number, and this interrupt has 2.";
    assert!(both.contains("Use xQueueReceiveFromISR."), "{both}");
    assert!(both.ends_with(priority), "{both}");
    for (name, level) in [("xQueueReceive", 5), ("vTaskDelay", 2)] {
        let text = message(name, level);
        assert!(!text.contains("needs priority"), "{text}");
    }
}

#[test]
fn calls_that_only_tasks_may_make_are_found() {
    let status = |found: &Interrupts| found.rows[0].status();
    assert_eq!(status(&kernel("vTaskDelay", &[])), Status::NotFromIsr);
    assert_eq!(
        status(&kernel("xQueueReceive.part.0", &[])),
        Status::NotFromIsr
    );
    assert_eq!(
        status(&kernel("MPU_xQueueReceive", &[])),
        Status::NotFromIsr
    );
    assert_eq!(status(&kernel("xTaskGetTickCount", &[])), Status::Ok);
    // mrs r3, ipsr: the handler finds out for itself what it may call.
    let asks = kernel("vTaskDelay", &[0xf3ef, 0x8305]);
    assert_eq!(status(&asks), Status::Ok);
    assert!(asks.rows[0].notes[0].contains("checks for itself"));
    // For interrupts, but the priority was never set.
    let urgent = kernel("xQueueReceiveFromISR", &[]);
    assert_eq!(urgent.limit, Some(0x50));
    assert_eq!(status(&urgent), Status::PriorityTooHigh);
}

#[test]
fn a_handler_written_in_assembly_is_measured() {
    // push {r4-r7, lr}; sub sp, #12, but no size in the symbol
    let code = [0xb5f0, 0xb083, 0xb003, 0xbdf0];
    let found = checked(&firmware(
        [96, 88, 88, 88],
        &code,
        vec![func("work", 96, 0)],
    ));
    assert_eq!(found.rows[0].needs, Some(32), "{found:?}");
    // sub sp, r3 can be any amount: the check must not pass.
    let code = [0xb5f0, 0xebad, 0x0d03, 0x46bd, 0xbdf0];
    let found = checked(&firmware(
        [96, 88, 88, 88],
        &code,
        vec![func("work", 96, 10)],
    ));
    assert_eq!(found.rows[0].status(), Status::UnknownFrame);
    assert_eq!(found.stack.issues[0].status, Status::UnknownFrame);
}

#[test]
fn the_web_page_shows_the_same() {
    let mut collector = Collector::new(Mode::Fixed, false);
    collector.memory = Some(Elf::read(EXAMPLE).unwrap());
    let page = |collector: &Collector| {
        let response = server::respond(collector, "GET", "/interrupts/", "");
        String::from_utf8(response.body.to_vec()).unwrap()
    };
    let text = page(&collector);
    for expected in [
        "PRIORITY_TOO_HIGH",
        "other_helper -&gt; helper",
        "Main stack",
        "3836",
        "RISKY_IN_ISR",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    // Nothing in this firmware shows how many priority bits the chip has.
    let plain = kernel_firmware("xQueueReceiveFromISR", &[]);
    collector.memory = Some(plain);
    assert!(page(&collector).contains("<b>0x50</b>"));
    let shown = server::respond(&collector, "GET", "/interrupts/?bits=4", "");
    assert!(String::from_utf8(shown.body.to_vec())
        .unwrap()
        .contains("<b>5</b>"));
    for bad in ["0", "99", "-1", "x", "<b>"] {
        let shown = server::respond(&collector, "GET", &format!("/interrupts/?bits={bad}"), "");
        assert!(String::from_utf8(shown.body.to_vec())
            .unwrap()
            .contains("<b>0x50</b>"));
    }
    collector.memory = Some(Elf::read("examples/build/name-collision/normal.elf").unwrap());
    assert!(page(&collector).contains("Not checked: no vector table found"));
    collector.mode = Mode::Compat { windows: true };
    assert!(!page(&collector).contains("Main stack"));
}

/// Real compiler output, stored in the repository. Handlers say in their name
/// what is wrong with them; tests/external.rs tries other compiler options.
#[test]
fn mistakes_in_real_code_are_found() {
    let (code, text) = run(&["interrupts", EXAMPLE]);
    assert_eq!(code, 1);
    let results: Vec<&str> = text.lines().filter(|l| l.starts_with('[')).collect();
    assert_eq!(results.len(), 20, "{text}");
    for line in results {
        let (status, name) = line.split_once(' ').unwrap();
        let expected = match name.split('_').next().unwrap() {
            "task" => "[NOT_FROM_ISR]",
            "risky" => "[RISKY_IN_ISR]",
            "unused" => "[MISSING_HANDLER]",
            "urgent" => "[PRIORITY_TOO_HIGH]",
            "unknown" => "[UNKNOWN_PRIORITY]",
            _ => "[OK]",
        };
        assert_eq!(status, expected, "{line}");
    }
    assert!(
        text.contains("IRQ 20 is used (configure") || text.contains("IRQ 20 is used (main"),
        "{text}"
    );
    assert!(
        text.contains("extern \"C\" is missing: TIM3_IRQHandler."),
        "{text}"
    );
    let path = "task_hidden -> other_helper -> helper -> xQueueGenericSend";
    assert!(text.contains(path), "{text}");
    assert!(
        text.contains("need priority 5 or a larger number"),
        "{text}"
    );
    for (format, expected) in [
        ("json", "\"freertos_priority_limit\""),
        ("markdown", "| IRQ 10 | 5 |"),
        ("github", "::error title=StackCheck NOT_FROM_ISR::"),
    ] {
        let (code, text) = run(&["interrupts", EXAMPLE, "--format", format]);
        assert!(code == 1 && text.contains(expected), "{text}");
    }
}

#[test]
fn what_was_checked_by_hand_can_be_given() {
    let given = [
        "interrupts",
        EXAMPLE,
        "--priority=unknown_priority=6",
        "--priority=urgent_priority=5",
        "--priority=urgent_not_set=5",
        "--skip=task_hidden",
        "--skip=task_last",
        "--skip=task_critical",
        "--skip=risky_malloc",
        "--skip=risky_printf",
        "--skip=risky_delay",
        "--skip=unused_interrupt",
        "--skip=TIM3_IRQHandler",
    ];
    let (code, text) = run(&given);
    assert_eq!(code, 0, "{text}");
    let with = |more: &[&str]| run(&[&given[..], more].concat());
    let (code, text) = with(&["--stack", "300"]);
    assert!(code == 1 && text.contains("STACK_TOO_SMALL"), "{text}");
    assert_eq!(with(&["--stack", "1K"]).0, 0);
    // A priority that is still too urgent stays a mistake.
    let (_, text) = run(&["interrupts", EXAMPLE, "--priority=unknown_priority=4"]);
    assert!(
        text.contains("[PRIORITY_TOO_HIGH] unknown_priority"),
        "{text}"
    );
}

#[test]
fn bad_use_of_interrupts_is_an_error() {
    for bad in [
        "--priority=ok_send",
        "--priority=ok_send=16",
        "--priority=nothing=1",
        "--skip=nothing",
        "--priority-bits=9",
        "--priority-bits=x",
        "--vectors=table",
        "--vectors=0x8000004",
        "--stack=much",
    ] {
        assert_eq!(run(&["interrupts", EXAMPLE, bad]).0, 2, "{bad}");
    }
    assert_eq!(run(&["interrupts", EXAMPLE, "--vectors=0x8000000"]).0, 1);
    // No vector table: nothing was checked, so it cannot pass.
    let other = "examples/build/name-collision/normal.elf";
    let (code, text) = run(&["interrupts", other]);
    assert!(code == 2 && text.contains("--vectors"), "{text}");
}

#[test]
fn risky_calls_are_found_with_and_without_a_kernel() {
    // The kernel's own allocator has its own result.
    let status = |name| kernel(name, &[]).rows[0].status();
    assert_eq!(status("malloc"), Status::RiskyInIsr);
    assert_eq!(status("HAL_Delay"), Status::RiskyInIsr);
    assert_eq!(status("z_impl_k_sleep"), Status::RiskyInIsr);
    assert_eq!(status("pvPortMalloc"), Status::NotFromIsr);
    assert_eq!(status("my_malloc_count"), Status::Ok);
    // A small printf that somebody wrote does not use the heap.
    let own = kernel("printf", &[]);
    assert_eq!(own.rows[0].status(), Status::Ok);
    assert!(own.rows[0].notes[0].contains("printf"), "{own:?}");
    // The handler asks whether an interrupt is running.
    let asks = kernel("malloc", &[0xf3ef, 0x8305]);
    // So it knows, and asks which one.
    assert_eq!(asks.rows[0].status(), Status::RiskyInIsr);
    let new = kernel("_Znwj", &[]);
    assert!(new.rows[0].issues[0].message.starts_with("new uses"));

    // No kernel at all: push {r4, lr}; bl free; pop {r4, pc}
    let mut code = vec![0xb510];
    code.extend(call(98, 104));
    code.extend([0xbd10, 0x4770, 0xbf00]);
    let symbols = vec![func("handler", 96, 8), func("free", 104, 4)];
    let elf = firmware([96, 88, 88, 88], &code, symbols);
    assert_eq!(checked(&elf).rows[0].status(), Status::RiskyInIsr);
    let options = Options {
        stack: Some(1024),
        skipped: vec!["handler".into()],
        ..Options::default()
    };
    assert!(check(&elf, None, &options).unwrap().passed());
}

#[test]
fn the_example_shows_the_way_to_risky_calls() {
    let (_, text) = run(&["interrupts", EXAMPLE]);
    for expected in [
        "risky_malloc -> other_store -> store -> malloc",
        "risky_printf -> printf",
        "risky_delay -> HAL_Delay",
        "It calls snprintf",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    // Code that ends the firmware does not count.
    assert!(text.contains("[OK] ok_assert"), "{text}");
}

/// `start` at 96 calls or writes; `end` at 160 is where calls go.
fn starting(code: &[u16], name: &'static str) -> Interrupts {
    let mut all = code.to_vec();
    all.resize(32, 0xbf00);
    all.extend([0x4770, 0xbf00]);
    let symbols = vec![func("start", 96, 64), func(name, 160, 4)];
    checked(&firmware([88, 88, 160, 88], &all, symbols))
}

#[test]
fn an_interrupt_without_a_handler_is_found() {
    let missing = |found: &Interrupts| -> Vec<String> {
        let rows = found.rows.iter();
        let bad = rows.filter(|r| r.status() == Status::MissingHandler);
        bad.map(|r| r.interrupt.clone()).collect()
    };
    let enable = |number: u16| {
        // push {r4, lr}; movs r0, #number; bl HAL_NVIC_EnableIRQ; pop {r4, pc}
        let [a, b] = call(100, 160);
        starting(
            &[0xb510, 0x2000 | number, a, b, 0xbd10],
            "HAL_NVIC_EnableIRQ",
        )
    };
    assert_eq!(missing(&enable(1)), ["IRQ 1"]);
    assert!(missing(&enable(2)).is_empty());
    // Behind the end of the table
    assert_eq!(missing(&enable(90)), ["IRQ 90"]);

    // ldr r3, =register; movs r2, #value; str r2, [r3]; bx lr; the register
    let write = |register: u32, value: u16| {
        let (low, high) = (register as u16, (register >> 16) as u16);
        let code = [0x4b01, 0x2200 | value, 0x601a, 0x4770, low, high];
        missing(&starting(&code, "other"))
    };
    assert_eq!(write(0xe000_e100, 0b1011), ["IRQ 0", "IRQ 1", "IRQ 3"]);
    assert!(write(0xe000_e100, 0b0100).is_empty());
    // Switched off, not on
    assert!(write(0xe000_e180, 0b1011).is_empty());
    // SysTick with and without its interrupt
    assert_eq!(write(0xe000_e010, 7), ["SysTick"]);
    assert!(write(0xe000_e010, 5).is_empty());
    // Only a bit is changed, so it may be this one:
    // ldr r3, =register; ldr r2, [r3]; str r2, [r3]; bx lr; the register
    let found = starting(&[0x4b01, 0x681a, 0x601a, 0x4770, 0xe010, 0xe000], "other");
    let said = |note: &String| note.starts_with("start switches interrupts whose");
    assert!(found.stack.notes.iter().any(said), "{found:?}");

    // GCC's copy of the function has no argument any more, so the 1 in r0 has
    // another meaning.
    let [a, b] = call(100, 160);
    let code = [0xb510, 0x2001, a, b, 0xbd10];
    let copy = starting(&code, "HAL_NVIC_EnableIRQ.constprop.0");
    assert!(missing(&copy).is_empty());
}

/// It is a mistake even if no code seems to switch the interrupt on.
#[test]
fn a_handler_in_c_plus_plus_needs_extern_c() {
    let issues = |name: &'static str| {
        let elf = firmware([88; 4], &[0x4770, 0xbf00], vec![func(name, 96, 4)]);
        checked(&elf).rows.len()
    };
    assert_eq!(issues("_Z15TIM2_IRQHandlerv"), 1);
    assert_eq!(issues("_Z15SysTick_Handlerv"), 1);
    assert_eq!(issues("_Z12make_handlerv"), 0);
    assert_eq!(issues("TIM2_IRQHandler"), 0);
}

#[test]
fn an_unknown_interrupt_is_mentioned() {
    // push {r4, lr}; ldr r0, [r1]; bl HAL_NVIC_EnableIRQ; pop {r4, pc}
    let [a, b] = call(100, 160);
    let found = starting(&[0xb510, 0x6808, a, b, 0xbd10], "HAL_NVIC_EnableIRQ");
    let said = |note: &String| note.starts_with("start switches interrupts whose");
    assert!(found.stack.notes.iter().any(said), "{found:?}");
}

/// FreeRTOS's own handlers have other names than the vector table expects.
#[test]
fn the_kernel_needs_its_handlers() {
    let kernel = |pend: &'static str| {
        let code = [
            0x4770, 0xbf00, 0x4770, 0xbf00, 0xdf00, 0x4770, 0x4770, 0xbf00,
        ];
        let symbols = vec![
            func("vTaskSwitchContext", 96, 4),
            func("vTaskStartScheduler", 100, 4),
            func("prvPortStartFirstTask", 104, 4),
            func(pend, 108, 4),
        ];
        firmware([88; 4], &code, symbols)
    };
    let found = checked(&kernel("xPortPendSVHandler"));
    let said: Vec<&str> = found.rows.iter().map(|r| r.interrupt.as_str()).collect();
    assert_eq!(said, ["SVCall", "PendSV"], "{found:?}");
    assert!(found.rows[1].issues[0]
        .message
        .contains("Name xPortPendSVHandler PendSV_Handler"));
}

/// `bump` is a handler, `wait` waits for what it writes.
#[test]
fn a_wait_that_reads_once_never_ends() {
    let found = |store: u16, wait: [u16; 2], skipped: bool| {
        let code = [
            // ldr r3, =variable; movs r2, #1; the store; bx lr
            [0x4b01, 0x2201, store, 0x4770, 0, 0x2000],
            // ldr r3, =variable; ldr r3, [r3]; the loop; bx lr
            [0x4b02, 0x681b, wait[0], wait[1], 0x4770, 0xbf00],
        ];
        let mut code = code.concat();
        code.extend([0, 0x2000]);
        let symbols = vec![func("bump", 96, 12), func("wait", 108, 16)];
        let options = Options {
            skipped: skipped.then(|| "bump".to_owned()).into_iter().collect(),
            ..Default::default()
        };
        let found = check(&firmware([88, 96, 88, 88], &code, symbols), None, &options).unwrap();
        let row = found.rows.iter().find(|r| r.handler == "bump").unwrap();
        let told = |text: &String| text.starts_with("wait stays in an endless loop");
        (row.status(), row.notes.iter().any(told))
    };
    let (word, byte, nothing) = (0x601a, 0x701a, 0xbf00);
    let once = [0x2b00, 0xd0fd]; // cmp r3, #0; beq to the cmp
    let again = [0x2b00, 0xd0fc]; // beq to the ldr
    let stop = [0xb903, 0xe7fe]; // cbnz r3, past the loop; b to itself
    assert_eq!(found(word, once, false), (Status::MissingVolatile, false));
    assert_eq!(found(byte, once, false), (Status::MissingVolatile, false));
    assert_eq!(found(word, again, false), (Status::Ok, false));
    assert_eq!(found(nothing, once, false), (Status::Ok, false));
    assert_eq!(found(word, once, true), (Status::Ok, false));
    // Without line numbers, this could also be a stop on purpose.
    assert_eq!(found(word, stop, false), (Status::Ok, true));
    assert_eq!(found(nothing, stop, false), (Status::Ok, false));
}

/// Real compiler output of `examples/overrun/firmware.c`.
#[test]
fn overruns_that_stay_are_found() {
    let elf = Elf::read("examples/build/overrun/firmware.elf").unwrap();
    let options = |skipped: &[&str]| Options {
        skipped: skipped.iter().map(|s| (*s).to_owned()).collect(),
        ..Default::default()
    };
    let bad = |skipped: &[&str]| -> Vec<String> {
        let found = check(&elf, None, &options(skipped)).unwrap();
        let is = |r: &&Row| {
            r.issues
                .iter()
                .any(|i| i.status == Status::OverrunNotCleared)
        };
        found
            .rows
            .iter()
            .filter(is)
            .map(|r| r.handler.clone())
            .collect()
    };
    assert_eq!(bad(&[]), ["bad_data_only", "bad_in_a_function"]);
    assert_eq!(bad(&["bad_data_only"]), ["bad_in_a_function"]);
    let found = check(&elf, None, &options(&[])).unwrap();
    for row in &found.rows {
        let noted = row.notes.iter().any(|n| n.contains("was not counted"));
        assert_eq!(noted, row.handler.starts_with("note_"), "{row:?}");
    }
}
