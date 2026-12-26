//! `stackcheck dma`: buffers in memory that a DMA controller cannot reach.

mod common;
use common::{elf, func, halves, with_processor, Symbol, BASE};
use stackcheck::dma::{check, Dma, Family, Row};
use stackcheck::elf::Elf;
use stackcheck::verify::Status;
use stackcheck::{cli, json};

const EXAMPLE: &str = "examples/build/dma/firmware.elf";

fn run(args: &[&str]) -> (u8, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    match cli::run(&args) {
        Ok(outcome) => (outcome.code, outcome.stdout),
        Err(error) => (2, error.0),
    }
}

fn example(chip: Option<&str>) -> Dma {
    check(&Elf::read(EXAMPLE).unwrap(), chip, &[]).unwrap()
}

fn status(found: &Dma, function: &str) -> Status {
    let row = found.rows.iter().find(|r| r.function == function);
    row.unwrap_or_else(|| panic!("{function}: {found:?}"))
        .status()
}

/// Real compiler output. Functions say in their name what must be found;
/// tests/external.rs tries other compiler options.
#[test]
fn the_example_is_judged_as_named() {
    let found = example(None);
    assert_eq!(found.family, Some(Family::F4));
    assert_eq!(found.rows.len(), 21, "{found:?}");
    for row in &found.rows {
        let expected = match row.function.split('_').next().unwrap() {
            "ok" => Status::Ok,
            "bad" | "HAL" => Status::DmaUnreachable,
            _ => Status::UnknownBuffer,
        };
        assert_eq!(row.status(), expected, "{row:?}");
    }
    let has = |name: &str| found.rows.iter().any(|r| r.function == name);
    assert!(!has("ok_stop") && !has("HAL_UART_Receive_DMA"), "{found:?}");
}

#[test]
fn every_family_has_its_own_rules() {
    // All its RAM can be reached, also at 0x10000000.
    let plain = example(Some("STM32L476RG"));
    assert_eq!(status(&plain, "bad_uart"), Status::Ok);
    assert_eq!(status(&plain, "unknown_pointer"), Status::Ok);
    for chip in [
        "STM32F303RE",
        "STM32G474RE",
        "STM32F405RG",
        "STM32F4 Discovery",
    ] {
        let found = example(Some(chip));
        assert_eq!(status(&found, "bad_uart"), Status::DmaUnreachable, "{chip}");
        assert_eq!(status(&found, "ok_uart"), Status::Ok, "{chip}");
    }
    // The first RAM of the H7 is the DTCM, and there the stack is as well.
    let large = example(Some("STM32H743ZI"));
    assert_eq!(status(&large, "ok_uart"), Status::DmaUnreachable);
    assert_eq!(status(&large, "ok_on_main_stack"), Status::DmaUnreachable);
    assert_eq!(status(&large, "ok_from_flash"), Status::Ok);
    assert_eq!(status(&large, "unknown_pointer"), Status::UnknownBuffer);
    assert!(large.notes.iter().any(|n| n.contains("data cache")));
    let elf = Elf::read(EXAMPLE).unwrap();
    for unknown in ["nRF52840", "STM32H7S3", "STM32U575", ""] {
        assert!(check(&elf, Some(unknown), &[]).is_err(), "{unknown}");
    }
}

/// `start` writes the address `buffer` to `register`.
fn writes(register: u32, buffer: u32) -> Elf {
    let low = |n: u32| n as u16;
    let high = |n: u32| (n >> 16) as u16;
    // ldr r3, =register; ldr r2, =buffer; str r2, [r3]; bx lr
    let mut code = vec![0x4b01, 0x4a02, 0x601a, 0x4770];
    for word in [register, buffer] {
        code.extend([low(word), high(word)]);
    }
    let symbols: Vec<Symbol> = vec![func("start", 0, 16)];
    assert_eq!(BASE % 4, 0);
    Elf::parse(with_processor(elf(&halves(&code), &symbols), 13, b'M')).unwrap()
}

#[test]
fn registers_are_told_apart() {
    let judged = |chip: &str, register: u32, buffer: u32| {
        let found = check(&writes(register, buffer), Some(chip), &[]).unwrap();
        found.rows.first().map(|r| r.status())
    };
    let bad = Some(Status::DmaUnreachable);
    // M0AR and M1AR of stream 7 on DMA2
    for register in [0x4002_64c4, 0x4002_64c8] {
        assert_eq!(judged("STM32F407VG", register, 0x1000_0010), bad);
        assert_eq!(
            judged("STM32F407VG", register, 0x2000_0010),
            Some(Status::Ok)
        );
    }
    // PAR counts only if it is wrong; NDTR and what is behind never.
    assert_eq!(judged("STM32F407VG", 0x4002_6418, 0x1000_0010), bad);
    assert_eq!(judged("STM32F407VG", 0x4002_6418, 0x2000_0010), None);
    assert_eq!(judged("STM32F407VG", 0x4002_6414, 0x1000_0010), None);
    assert_eq!(judged("STM32F407VG", 0x4002_64dc, 0x1000_0010), None);
    // CMAR of channel 1 on DMA1
    assert_eq!(judged("STM32F303RE", 0x4002_0014, 0x1000_0010), bad);
    assert_eq!(
        judged("STM32F303RE", 0x4002_0014, 0x2000_0010),
        Some(Status::Ok)
    );
    // The BDMA of the H7 reaches one small RAM only.
    assert_eq!(judged("STM32H743ZI", 0x5802_5414, 0x2400_0000), bad);
    assert_eq!(
        judged("STM32H743ZI", 0x5802_5414, 0x3800_0000),
        Some(Status::Ok)
    );
    assert_eq!(
        judged("STM32H743ZI", 0x4002_001c, 0x2400_0000),
        Some(Status::Ok)
    );
    assert_eq!(judged("STM32H743ZI", 0x4002_001c, 0x2001_ffff), bad);
    assert_eq!(
        judged("STM32H743ZI", 0x4002_001c, 0x2002_0000),
        Some(Status::Ok)
    );
    // No buffer
    assert_eq!(judged("STM32H743ZI", 0x4002_001c, 0), None);
}

#[test]
fn command_line_and_formats() {
    let (code, text) = run(&["dma", EXAMPLE]);
    assert!(
        code == 1 && text.contains("fast is in the CCM RAM"),
        "{text}"
    );
    let (code, text) = run(&["dma", EXAMPLE, "--mcu", "STM32L476RG"]);
    assert_eq!(code, 0, "{text}");
    let (_, text) = run(&["dma", EXAMPLE, "--json"]);
    let value = json::parse(text.as_bytes()).unwrap();
    assert_eq!(value.get("passed"), Some(&json::Value::Bool(false)));
    let (_, text) = run(&["dma", EXAMPLE, "--format=github"]);
    assert_eq!(
        text.matches("::error title=StackCheck").count(),
        13,
        "{text}"
    );
    let (_, text) = run(&["dma", EXAMPLE, "--format=markdown"]);
    assert!(
        text.contains("| bad\\_uart | fast | 0x10000000 |"),
        "{text}"
    );
    let (_, text) = run(&["dma", EXAMPLE, "--skip=bad_uart"]);
    assert!(!text.contains("bad_uart"), "{text}");
    assert_eq!(run(&["dma", EXAMPLE, "--skip=ok_stop"]).0, 2);
    assert_eq!(run(&["dma", EXAMPLE, "--mcu=nRF52840"]).0, 2);
    // Firmware without DMA has nothing to complain about.
    let (code, text) = run(&["dma", "examples/build/interrupts/firmware.elf"]);
    assert!(
        code == 0 && text.contains("No buffers for DMA found"),
        "{text}"
    );
}

#[test]
fn an_unknown_microcontroller_is_not_a_pass() {
    // The clock registers, as numbers and as `movw` or in a constant pool.
    let mut data = std::fs::read(EXAMPLE).unwrap();
    let mut changed = 0;
    for start in 0..data.len() - 4 {
        let word = u32::from_le_bytes(data[start..start + 4].try_into().unwrap());
        if word == 0x4002_3800 || word == 0x4002_3000 {
            data[start + 2] = 0x03;
            changed += 1;
        }
    }
    assert_eq!(changed, 1);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("unknown-chip.elf");
    std::fs::write(&path, data).unwrap();
    let path = path.to_str().unwrap();
    let (code, text) = run(&["dma", path]);
    assert!(code == 2 && text.contains("--mcu"), "{text}");
    let (code, text) = run(&["check", path, "--skip=nothing"]);
    assert!(code != 0 && text.contains("found, not checked"), "{text}");
    assert_eq!(run(&["dma", path, "--mcu=STM32F407VG"]).0, 1);
}

/// Registers show a DMA even if no name of a microcontroller does.
#[test]
fn a_buffer_in_a_register_is_never_overlooked() {
    let rows = |register, buffer| {
        let found = check(&writes(register, buffer), None, &[]).unwrap();
        assert_eq!(found.family, None);
        (found.rows.len(), found.is_open())
    };
    assert_eq!(rows(0x4002_0014, 0x1000_0010), (1, true));
    // No memory address, and no register for one
    assert_eq!(rows(0x4002_0014, 0x40), (0, false));
    assert_eq!(rows(0x4002_0008, 0x1000_0010), (0, false));
}

/// A pool at a fixed address is in no section.
#[test]
fn memory_without_a_section_counts() {
    let judged = |add: u16| {
        // push {r3, lr}; add.w r1, r0, #...; bl HAL_UART_Receive_DMA; pop {r3, pc}
        let code = [0xb508, 0xf100, add, 0xf000, 0xf801, 0xbd08, 0x4770, 0x4770];
        let symbols = [func("start", 0, 12), func("HAL_UART_Receive_DMA", 12, 2)];
        let elf = Elf::parse(with_processor(elf(&halves(&code), &symbols), 13, b'M')).unwrap();
        let found = check(&elf, Some("STM32F407VG"), &[]).unwrap();
        found.rows[0].issues[0].message.clone()
    };
    let text = judged(0x5180);
    assert!(
        text.contains("the code uses 0x10000000 in the CCM RAM"),
        "{text}"
    );
    let text = judged(0x5100); // #0x20000000
    assert!(!text.contains("the code uses"), "{text}");
}

#[test]
fn the_folder_check_includes_it() {
    let (code, text) = run(&["check", EXAMPLE]);
    assert!(
        code == 1 && text.contains("[DMA_UNREACHABLE] bad_uart"),
        "{text}"
    );
    assert!(text.contains("21 checked, 13 with problems"), "{text}");
    let (_, text) = run(&["check", EXAMPLE, "--skip=bad_uart"]);
    assert!(!text.contains("[DMA_UNREACHABLE] bad_uart"), "{text}");
    assert!(text.contains("--skip bad_uart leaves out"), "{text}");
    let (code, text) = run(&["check", EXAMPLE, "--skip=ok_stop"]);
    assert!(code != 0 && text.contains("--skip ok_stop"), "{text}");
}

const CONTROL: u32 = 0xe000_ed14;
const DISCARD: u32 = 0xe000_ef60;
const BY_ADDRESS: u32 = 0xe000_ef5c;
const REGION: u32 = 0xe000_eda0;
const NOTHING: u32 = 0x4001_1000;

/// `start` gives `buffer` to the HAL, and then writes to three registers.
/// `variables` have an address and a size.
fn cached(
    chip: &str,
    buffer: u32,
    registers: [u32; 3],
    variables: &[(&'static str, u32, u32)],
) -> Row {
    let mut code = vec![
        0x4904, // ldr r1, =buffer
        0xf000, 0xf80f, // bl HAL_UART_Receive_DMA
        0x4a04, 0x4b04, 0x4805, // ldr r2, r3 and r0
        0x6011, 0x6019, 0x6001, // str r1, [r2], [r3] and [r0]
        0x4770,
    ];
    for word in [buffer, registers[0], registers[1], registers[2]] {
        code.extend([word as u16, (word >> 16) as u16]);
    }
    code.extend([0x4770, 0xbf00]);
    let mut symbols = vec![func("start", 0, 36), func("HAL_UART_Receive_DMA", 36, 4)];
    symbols.extend(variables.iter().map(|(name, value, size)| Symbol {
        name,
        value: *value,
        size: *size,
        info: 1 << 4 | 1,
        section: 1,
    }));
    let elf = Elf::parse(with_processor(elf(&halves(&code), &symbols), 13, b'M')).unwrap();
    let mut found = check(&elf, Some(chip), &[]).unwrap();
    assert_eq!(found.rows.len(), 1, "{found:?}");
    found.rows.remove(0)
}

#[test]
fn the_data_cache_counts_if_it_is_on() {
    let at = 0x2400_0040;
    let one = [("rx", at, 64)];
    let judge = |buffer, registers| cached("STM32H743ZI", buffer, registers, &one).status();
    let on = [CONTROL, DISCARD, NOTHING];
    assert_eq!(judge(at, on), Status::CacheNotHandled);
    // The instruction cache, or nothing
    let instructions = [CONTROL, 0xe000_ef50, NOTHING];
    assert_eq!(judge(at, instructions), Status::Ok);
    assert_eq!(judge(at, [NOTHING; 3]), Status::Ok);
    // Something takes care of it, also by discarding everything
    assert_eq!(judge(at, [CONTROL, DISCARD, BY_ADDRESS]), Status::Ok);
    assert_eq!(judge(at, [CONTROL, DISCARD, DISCARD]), Status::Ok);
    // The memory protection unit may keep it out.
    let row = cached("STM32H743ZI", at, [CONTROL, DISCARD, REGION], &one);
    assert_eq!(row.status(), Status::Ok);
    assert!(row.notes[0].contains("unless the memory protection unit"));
    // No RAM, so nothing changes there
    assert_eq!(judge(0x0800_0000, on), Status::Ok);
}

#[test]
fn the_ram_next_to_the_processor_has_no_cache() {
    let on = [CONTROL, DISCARD, NOTHING];
    let judge = |chip, at| cached(chip, at, on, &[("rx", at, 64)]);
    let bad = Status::CacheNotHandled;
    assert_eq!(judge("STM32F746ZG", 0x2000_0100).status(), Status::Ok);
    assert_eq!(judge("STM32F746ZG", 0x2001_0100).status(), bad);
    assert_eq!(judge("STM32F767ZI", 0x2001_0100).status(), Status::Ok);
    assert_eq!(judge("STM32F767ZI", 0x2002_0100).status(), bad);
    // Not known which one
    let row = judge("STM32F7", 0x2001_0100);
    assert_eq!(row.status(), Status::Ok);
    assert!(row.notes[0].contains("--mcu"), "{row:?}");
}

#[test]
fn a_shared_cache_line_is_found() {
    let at = 0x2400_0040;
    let judge = |buffer, variables: &[_]| {
        let registers = [CONTROL, DISCARD, BY_ADDRESS];
        cached("STM32H743ZI", buffer, registers, variables)
    };
    let bad = Status::CacheLineShared;
    let row = judge(at, &[("rx", at, 40), ("next", at + 40, 4)]);
    assert_eq!(row.status(), bad);
    assert!(row.issues[0].message.contains("32 bytes with next."));
    // The one before, which begins earlier than the line
    let row = judge(at + 8, &[("before", at - 64, 68), ("rx", at + 8, 56)]);
    assert_eq!(row.status(), bad, "{row:?}");
    // Both ends are free
    let near = [("before", at - 4, 4), ("rx", at, 40), ("next", at + 64, 4)];
    assert_eq!(judge(at, &near).status(), Status::Ok);
    let exact = [("rx", at, 64), ("next", at + 64, 4)];
    assert_eq!(judge(at, &exact).status(), Status::Ok);
    // A part of a structure, and nothing with a name
    assert_eq!(
        judge(at + 4, &[("rx", at, 40), ("next", at + 40, 4)]).status(),
        Status::Ok
    );
    assert_eq!(judge(at, &[]).status(), Status::Ok);
}
