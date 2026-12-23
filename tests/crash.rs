//! `stackcheck crash`. The firmware is compiled from `examples/crash`; the
//! registers are what the processor would save, worked out by hand.

use stackcheck::crash::{explain, parse, Crash, Register};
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
