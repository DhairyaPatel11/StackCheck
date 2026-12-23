//! `stackcheck crash`. The firmware is compiled from `examples/crash`; the
//! registers are what the processor would save, worked out by hand.

use stackcheck::crash::stack::{frame, Back, Chain, Step};
use stackcheck::crash::{explain, parse, Crash, Place, Register};
use stackcheck::elf::Elf;

fn firmware() -> Elf {
    Elf::read("examples/build/crash/firmware.elf").unwrap()
}

fn start(elf: &Elf, name: &str) -> u32 {
    let found = elf.functions.iter().find(|f| f.name == name);
    found.unwrap().address
}

/// Where the call of `to` in `from` returns to, with the Thumb bit.
fn after_call(elf: &Elf, from: &str, to: &str) -> u32 {
    let function = elf.functions.iter().find(|f| f.name == from).unwrap();
    let code = elf.code(function).unwrap();
    let half = |at: usize| u16::from_le_bytes([code[at], code[at + 1]]);
    let mut at = 0;
    loop {
        let address = function.address + at as u32;
        let (size, branch) = stackcheck::calls::decode(address, half(at), Some(half(at + 2)));
        if branch == Some(stackcheck::calls::Branch::Call(start(elf, to))) {
            return address + 5;
        }
        at += size as usize;
    }
}

fn crash(text: &str) -> Crash {
    explain(&firmware(), &parse(text).unwrap()).unwrap()
}

fn bits(crash: &Crash) -> Vec<&str> {
    crash.causes.iter().map(|c| c.bit).collect()
}

#[test]
fn a_null_pointer_is_explained() {
    let elf = firmware();
    let (pc, lr) = (
        start(&elf, "read_offset"),
        after_call(&elf, "work", "read_offset"),
    );
    let found = crash(&format!(
        "R0 = 0x00000000\nLR = 0x{lr:08x}\nPC = 0x{pc:08x}\nxPSR = 0x61000000\n\
         CFSR = 0x00008200\nBFAR = 0x00000008\n"
    ));
    assert_eq!(bits(&found), ["PRECISERR"]);
    let place = found.place.unwrap();
    assert_eq!(place.function, "read_offset");
    let source = std::fs::read_to_string("examples/crash/firmware.c").unwrap();
    let line = place.line.unwrap();
    assert!(line.file.ends_with("firmware.c"), "{line}");
    // GCC gives a value that is returned the line of the closing brace.
    let text: Vec<&str> = source
        .lines()
        .skip(line.line as usize - 2)
        .take(2)
        .collect();
    assert_eq!(text, ["    return sensor->offset;", "}"]);
    assert_eq!(found.caller.unwrap().function, "work");
    let all = found.details.join("\n");
    assert!(all.contains("(BFAR): close to 0"), "{all}");
    assert!(
        all.contains("reads 4 B at r0 + 8, and r0 is 0x00000000"),
        "{all}"
    );
    assert!(found.notes.is_empty(), "{:?}", found.notes);
}

/// The PC is where the processor noticed, which is later.
#[test]
fn a_late_fault_does_not_blame_the_instruction() {
    let elf = firmware();
    let pc = start(&elf, "start_transfer") + 6;
    let found = crash(&format!("pc=0x{pc:x} cfsr=0x400 bfar=0x12345678"));
    assert_eq!(bits(&found), ["IMPRECISERR"]);
    assert!(found.place_is_late);
    // BFAR is not valid without its bit.
    assert!(found.details.is_empty(), "{:?}", found.details);
}

#[test]
fn a_call_through_null_is_explained_by_the_caller() {
    let elf = firmware();
    let finish = elf.functions.iter().find(|f| f.name == "finish").unwrap();
    let code = elf.code(finish).unwrap();
    let blx = code.chunks(2).position(|c| c == [0x98, 0x47]).unwrap() as u32;
    let lr = finish.address + blx * 2 + 3;
    let found = crash(&format!(
        "PC: 00000000 LR: {lr:08x} PSR: 60000000 CFSR: 00020000 EXC_RETURN: fffffffd"
    ));
    assert_eq!(bits(&found), ["INVSTATE"]);
    assert_eq!(found.caller.unwrap().function, "finish");
    assert!(found.place.is_none());
    assert_eq!(found.context.unwrap(), "in a task (it used the PSP)");
    assert!(found.details[0].contains("function pointer that is 0"));
}

#[test]
fn a_division_names_the_register_and_the_interrupt() {
    let elf = firmware();
    let (pc, lr) = (
        start(&elf, "average"),
        after_call(&elf, "TIM2_IRQHandler", "average"),
    );
    let text = format!("r1=0 pc=0x{pc:x} lr=0x{lr:x} cfsr=0x02000000 xpsr=0x2100002c");
    let found = crash(&text);
    assert_eq!(bits(&found), ["DIVBYZERO"]);
    assert_eq!(found.details, ["The divisor is in r1, which is 0."]);
    assert_eq!(
        found.context.as_deref(),
        Some("in an interrupt: IRQ 28, TIM2_IRQHandler")
    );
    // Values that cannot belong to this firmware are said, not explained away.
    let other = crash(&text.replace("r1=0", "r1=5"));
    assert!(
        other.notes[0].contains("Is this the firmware file"),
        "{other:?}"
    );
}

#[test]
fn a_trap_of_the_compiler_is_no_unknown_instruction() {
    let pc = start(&firmware(), "give_up");
    let found = crash(&format!("pc=0x{pc:x} cfsr=0x10000"));
    assert_eq!(bits(&found), ["UNDEFINSTR"]);
    assert!(found.causes[0].text.contains("on purpose"));
}

/// Without fault registers, only what the instruction proves.
#[test]
fn without_fault_registers_less_is_known() {
    let elf = firmware();
    let pc = start(&elf, "timestamp");
    let odd = crash(&format!("pc=0x{pc:x} r0=0x20000002"));
    assert!(odd.causes[0].text.contains("not a multiple of 4"));
    let even = crash(&format!("pc=0x{pc:x} r0=0x20000004"));
    assert!(even.causes.is_empty(), "{even:?}");
}

#[test]
fn a_broken_stack_comes_first() {
    let pc = start(&firmware(), "average");
    // The rest was not saved, so nothing is read out of it.
    let found = crash(&format!("pc=0x{pc:x} r1=0 cfsr=0x02001000"));
    assert_eq!(bits(&found), ["STKERR", "DIVBYZERO"]);
    assert!(found.details.is_empty());
    assert!(found.notes.iter().any(|n| n.contains("could not be saved")));
}

#[test]
fn an_empty_cause_is_not_called_a_fault() {
    let pc = start(&firmware(), "Default_Handler");
    let found = crash(&format!("pc=0x{pc:x} cfsr=0"));
    assert!(found.causes.is_empty());
    assert!(found.notes.iter().any(|n| n.contains("no fault")));
}

/// Texts in the forms that common fault handlers and debuggers print.
#[test]
fn many_forms_are_read() {
    let get = |text: &str, wanted: &[(Register, u32)]| {
        let found = parse(text).unwrap();
        for (register, value) in wanted {
            assert_eq!(found.get(*register), Some(*value), "{register:?} in {text}");
        }
    };
    use Register::*;
    // Zephyr
    get(
        "[00:00:00.250,000] <err> os: ***** BUS FAULT *****\n\
         <err> os:   Precise data bus error\n<err> os:   BFAR Address: 0x50008158\n\
         <err> os: r0/a1:  0x00000001  r1/a2:  0x20000002  r2/a3:  0x00000003\n\
         <err> os: r3/a4:  0x00000004 r12/ip:  0x00000005 r14/lr:  0x08000f01\n\
         <err> os:  xpsr:  0x61000000\n<err> os: s[ 0]:  0x00000000  s[ 1]:  0x00000000\n\
         <err> os: Faulting instruction address (r15/pc): 0x080000bc",
        &[
            (R(0), 1),
            (R(1), 0x2000_0002),
            (R(3), 4),
            (R(12), 5),
            (Lr, 0x0800_0f01),
            (Xpsr, 0x6100_0000),
            (Pc, 0x0800_00bc),
            (Bfar, 0x5000_8158),
            (Cfsr, 0x8200),
        ],
    );
    get(
        "Imprecise data bus error\nr15/pc: 0x8000000",
        &[(Cfsr, 0x400)],
    );
    // FreeRTOS's forum
    get(
        "R0 = a0146068\nR12 = a5a5a5a5\nLR [R14] = 8001b05  subroutine call return address\n\
         PC [R15] = 80019f8  program counter\nPSR = 21000000\nBFAR = a014606c\nCFSR = 8200",
        &[
            (R(0), 0xa014_6068),
            (R(12), 0xa5a5_a5a5),
            (Lr, 0x0800_1b05),
            (Pc, 0x0800_19f8),
            (Xpsr, 0x2100_0000),
            (Bfar, 0xa014_606c),
            (Cfsr, 0x8200),
        ],
    );
    // CmBacktrace
    get(
        "  R0 : 20000b1c  R1 : 00000001  R2 : 00000002  R3 : 00000003\n\
         \x20 R12: 00000000  LR : 08001b05  PC : 080019f8  PSR: 61000000",
        &[
            (R(0), 0x2000_0b1c),
            (R(3), 3),
            (Pc, 0x0800_19f8),
            (Xpsr, 0x6100_0000),
        ],
    );
    // NuttX, old and new
    get(
        "up_registerdump: R0: 20000b1c 00000001 00000002 00000003 00000004 00000005 00000006 00000007\n\
         up_registerdump: R8: 00000008 00000009 0000000a 0000000b 0000000c 20001000 08001b05 080019f8",
        &[(R(1), 1), (R(7), 7), (R(12), 12), (Sp, 0x2000_1000), (Lr, 0x0800_1b05), (Pc, 0x0800_19f8)],
    );
    // Three separate registers
    get("MMFSR: 0x00\nBFSR: 0x82\nUFSR: 0x0000", &[(Cfsr, 0x8200)]);
    // Teensy 4
    get(
        " CFSR: 82\n  HTSR: 40000000",
        &[(Cfsr, 0x82), (Hfsr, 0x4000_0000)],
    );
    // A debugger's table
    get(
        "r0\tvolatile uint32_t\t0x1 (Hex)\npc volatile uint32_t 0x80019f8 (Hex)",
        &[(R(0), 1), (Pc, 0x0800_19f8)],
    );
}

#[test]
fn other_text_gives_no_values() {
    for text in [
        "",
        "hello",
        "The PC is slow",
        "sp: ?",
        "lr = 123456789",
        "error r1x = 5",
    ] {
        assert!(parse(text).is_err(), "{text}");
    }
    let twice = parse("pc=0x1\npc=0x2").unwrap();
    assert_eq!(twice.get(Register::Pc), Some(1));
    assert!(twice.notes[0].contains("several values"));
    assert!(parse(&"x".repeat(2 << 20)).is_err());
}

/// A stack as the calls leave it. `calls` has an instruction in each function,
/// the last call first, and `end` is the return address of the first function.
/// All other words hold an old return address.
fn stack(elf: &Elf, start: u32, calls: &[u32], end: u32) -> Vec<(u32, u32)> {
    let old = after_call(elf, "work", "average");
    let mut words = Vec::new();
    for (n, at) in calls.iter().enumerate() {
        let inside = |f: &&stackcheck::elf::Function| (f.address..f.address + f.size).contains(at);
        let function = elf.functions.iter().find(inside).unwrap();
        let position = frame(elf, function)[at];
        let first = words.len();
        words.resize(first + position.used as usize / 4, old);
        if let Back::Saved(below) = position.back {
            // A `bl` has 4 bytes, and bit 0 stands for Thumb.
            let back = calls.get(n + 1).map_or(end, |call| call + 5);
            let place = words.len() - below as usize / 4;
            words[place] = back;
        }
    }
    let addresses = (start..).step_by(4);
    addresses.zip(words).collect()
}

fn dump(words: &[(u32, u32)]) -> String {
    let line = |four: &[(u32, u32)]| {
        let values: Vec<String> = four.iter().map(|w| format!("{:08x}", w.1)).collect();
        format!("{:08x}: {}\n", four[0].0, values.join(" "))
    };
    words.chunks(4).map(line).collect()
}

fn names(crash: &Crash) -> Vec<&str> {
    let steps = &crash.chain.as_ref().unwrap().steps;
    steps.iter().map(|s| s.place.function.as_str()).collect()
}

const SP: u32 = 0x2000_0f00;

/// PC at the start of `read_offset`, and the stack above it
fn in_read_offset(elf: &Elf) -> (String, Vec<(u32, u32)>) {
    let lr = after_call(elf, "work", "read_offset");
    let calls = [
        start(elf, "read_offset"),
        lr - 5,
        after_call(elf, "Reset_Handler", "work") - 5,
    ];
    let words = stack(elf, SP, &calls, 0xffff_ffff);
    let registers = format!("pc=0x{:x} lr=0x{lr:x} sp=0x{SP:x}\n", calls[0]);
    (registers, words)
}

#[test]
fn a_dump_of_the_stack_shows_the_calls() {
    let elf = firmware();
    let (registers, words) = in_read_offset(&elf);
    let found = crash(&(registers.clone() + &dump(&words)));
    let all = names(&found);
    assert_eq!(
        all[..3],
        ["read_offset", "work", "Reset_Handler"],
        "{found:?}"
    );
    assert_eq!(found.caller.as_ref().unwrap().function, "work");
    let chain = found.chain.as_ref().unwrap();
    assert!(chain.possible.is_empty() && !chain.unsure, "{chain:?}");
    assert!(chain.steps.iter().all(|s| s.place.line.is_some()));

    // The same without the end of the stack
    let short = crash(&(registers.clone() + &dump(&words[..1])));
    let chain = short.chain.unwrap();
    assert!(chain.end.contains("print more"), "{}", chain.end);
    assert!(chain
        .steps
        .iter()
        .all(|s| s.place.function != "Reset_Handler"));

    // Without a dump, nothing is said about calls.
    assert!(crash(&registers).chain.is_none());
}

/// SP as most handlers print it: where the processor put the registers
#[test]
fn saved_registers_in_the_dump_are_skipped() {
    let elf = firmware();
    let (registers, words) = in_read_offset(&elf);
    let (pc, lr) = (
        start(&elf, "read_offset"),
        after_call(&elf, "work", "read_offset"),
    );
    for (xpsr, filler) in [(0x0100_0000, 0), (0x0100_0200, 1)] {
        let mut all = vec![1, 2, 3, 4, 12, lr, pc, xpsr];
        all.extend(vec![lr; filler]);
        all.extend(words.iter().map(|w| w.1));
        let from = SP - 32 - 4 * filler as u32;
        let all: Vec<(u32, u32)> = (from..).step_by(4).zip(all).collect();
        let text = registers.replace(&format!("{SP:x}"), &format!("{from:x}")) + &dump(&all);
        let found = crash(&text);
        assert_eq!(names(&found)[..3], ["read_offset", "work", "Reset_Handler"]);
        assert!(!found.chain.unwrap().unsure);
    }
}

/// Old return addresses must not be taken for the calls.
#[test]
fn an_overwritten_return_address_ends_the_chain() {
    let elf = firmware();
    let (registers, mut words) = in_read_offset(&elf);
    let back = after_call(&elf, "Reset_Handler", "work");
    let place = words.iter().position(|w| w.1 == back).unwrap();
    for (wrong, says) in [
        (0x4141_4141, "not behind a call"),
        (
            after_call(&elf, "work", "average"),
            "leads behind a call of average",
        ),
    ] {
        words[place].1 = wrong;
        let found = crash(&(registers.clone() + &dump(&words)));
        let chain = found.chain.unwrap();
        assert!(!chain
            .steps
            .iter()
            .any(|s| s.place.function == "Reset_Handler"));
        assert!(chain.steps.is_empty(), "{chain:?}");
        assert!(chain.end.contains(says), "{}", chain.end);
        assert!(!chain.possible.is_empty());
    }
}

#[test]
fn the_chain_goes_on_behind_an_interrupt() {
    let elf = firmware();
    let (_, words) = in_read_offset(&elf);
    let (at, lr) = (
        start(&elf, "read_offset"),
        after_call(&elf, "work", "read_offset"),
    );
    let average = start(&elf, "average");
    let call = after_call(&elf, "TIM2_IRQHandler", "average");
    let mut all: Vec<u32> = stack(&elf, 0, &[average, call - 5], 0xffff_fff9)
        .iter()
        .map(|w| w.1)
        .collect();
    all.extend([0, 0, 0, 0, 0, lr, at, 0x0100_0000]);
    all.extend(words.iter().map(|w| w.1));
    let all: Vec<(u32, u32)> = (SP..).step_by(4).zip(all).collect();
    let registers = format!("pc={average:#x} lr={call:#x} sp={SP:#x}\n");
    let found = crash(&(registers + &dump(&all)));
    let expected = [
        "average",
        "TIM2_IRQHandler",
        "read_offset",
        "work",
        "Reset_Handler",
    ];
    assert_eq!(names(&found)[..5], expected);
    let steps = found.chain.unwrap().steps;
    let interrupted: Vec<bool> = steps.iter().take(5).map(|s| s.interrupted).collect();
    assert_eq!(interrupted, [false, false, true, false, false]);
}

#[test]
fn dumps_of_other_tools_are_read() {
    for text in [
        "20001fd0: 08000123 20000010",
        "0x20001fd0:\t0x08000123\t0x20000010",
        "0x20001fd0 <buffer+16>:\t0x08000123\t0x20000010",
        "[ 12.5] stack_dump: 0x20001fd0: 08000123 20000010",
        "  addr: 20001fd0    data: 08000123\n  addr: 20001fd4    data: 20000010",
        "20001fd0  23 01 00 08 10 00 00 20  |#...... |",
        "20001FD0: 23 01 00 08-10 00 00 20",
    ] {
        let found = parse(&format!("pc=0x8000100\n{text}\n")).unwrap();
        let words: Vec<(u32, u32)> = found.stack.into_iter().collect();
        let expected = [(0x2000_1fd0, 0x0800_0123), (0x2000_1fd4, 0x2000_0010)];
        assert_eq!(words, expected, "{text}");
    }
    // Registers are not a dump.
    for text in [
        "R0: 20001fd0 08000123 00000000 00000001",
        "SP: 20001fd0 LR: 08000123 PC: 08000456",
        "r0 = 0x20001fd0, r1 = 0x08000123",
        "sp 0x20001fd0 0x08000123",
    ] {
        assert!(parse(text).unwrap().stack.is_empty(), "{text}");
    }
}

#[test]
fn calls_that_repeat_are_shown_once() {
    let step = |address| Step {
        place: Place {
            address,
            function: "f".into(),
            offset: 0,
            line: None,
        },
        bytes: Some(8),
        interrupted: false,
    };
    let rounds = |addresses: &[u32]| {
        let steps = addresses.iter().map(|a| step(*a)).collect();
        let chain = Chain {
            steps,
            ..Chain::default()
        };
        chain.rounds()
    };
    assert_eq!(rounds(&[]), []);
    assert_eq!(rounds(&[1, 1]), [(0, 1, 1), (1, 1, 1)]);
    assert_eq!(rounds(&[9, 1, 1, 1, 2]), [(0, 1, 1), (1, 1, 3), (4, 1, 1)]);
    assert_eq!(rounds(&[1, 2, 1, 2, 1, 2, 3]), [(0, 2, 3), (6, 1, 1)]);
}
