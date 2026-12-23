//! The memory check, its web page and the advice.

mod common;
use common::{elf, func, with_processor, BASE};
use stackcheck::elf::Elf;
use stackcheck::mcu::{self, Verdict};
use stackcheck::puncover::{advice, collector::Collector, server, Mode};

const RAM: u32 = 0x2000_0000;
const NOBITS: u32 = 8;
const WRITE_ALLOC: u32 = 3;

/// Adds sections: type, flags, address and size. They all share the first
/// bytes of the file as contents.
fn with_sections(mut elf: Vec<u8>, sections: &[[u32; 4]]) -> Vec<u8> {
    let headers = u32::from_le_bytes(elf[32..36].try_into().unwrap()) as usize;
    let count = usize::from(elf[48]);
    let table = elf[headers..headers + count * 40].to_vec();
    let place = elf.len() as u32;
    elf.extend(table);
    for [kind, flags, address, size] in sections {
        for field in [0, *kind, *flags, *address, 0, *size, 0, 0, 4, 0] {
            elf.extend(field.to_le_bytes());
        }
    }
    elf[32..36].copy_from_slice(&place.to_le_bytes());
    elf[48] = (count + sections.len()) as u8;
    elf
}

/// 64 bytes of code, and the given sections.
fn firmware(sections: &[[u32; 4]]) -> Elf {
    let code = elf(&[0; 64], &[func("main", 0, 64)]);
    Elf::parse(with_sections(code, sections)).unwrap()
}

#[test]
fn counts_flash_and_ram() {
    let need = mcu::need(&firmware(&[]));
    assert_eq!((need.flash, need.ram), (64, 0));
    // Start values need both; zeroed variables only RAM.
    let need = mcu::need(&firmware(&[
        [1, WRITE_ALLOC, RAM, 40],
        [NOBITS, WRITE_ALLOC, RAM + 40, 1000],
        [1, 0, 0, 50], // debug information
    ]));
    assert_eq!((need.flash, need.ram), (104, 1040));
    // A gap for alignment is lost, a large one is a different area.
    let gap = |start| {
        let need = mcu::need(&firmware(&[
            [NOBITS, WRITE_ALLOC, RAM, 10],
            [NOBITS, WRITE_ALLOC, RAM + start, 10],
        ]));
        need.ram
    };
    assert_eq!((gap(32), gap(0x8000)), (42, 20));
    // Overlapping sections take the memory once.
    assert_eq!(gap(5), 15);
    let two = mcu::need(&firmware(&[
        [NOBITS, WRITE_ALLOC, RAM, 100],
        [NOBITS, WRITE_ALLOC, 0x1000_0000, 30],
    ]));
    assert_eq!((two.ram, two.largest_ram), (130, 100));
}

#[test]
fn says_whether_it_fits() {
    let verdict = |bytes: u32, name: &str| {
        let elf = firmware(&[[NOBITS, WRITE_ALLOC, RAM, bytes]]);
        mcu::check(&elf, &mcu::need(&elf), &mcu::find(name).unwrap()).0
    };
    // 128 KB, and 64 KB elsewhere.
    assert_eq!(verdict(128 << 10, "STM32F407VG"), Verdict::Fits);
    assert_eq!(verdict((128 << 10) + 1, "STM32F407VG"), Verdict::Split);
    assert_eq!(verdict(192 << 10, "STM32F407VG"), Verdict::Split);
    assert_eq!(verdict((192 << 10) + 1, "STM32F407VG"), Verdict::TooBig);
    assert_eq!(verdict((20 << 10) + 1, "Blue Pill"), Verdict::TooBig);
    let elf = firmware(&[]);
    let need = mcu::need(&elf);
    assert_eq!(
        mcu::check(&elf, &need, &mcu::custom(64, 1)).0,
        Verdict::Fits
    );
    assert_eq!(
        mcu::check(&elf, &need, &mcu::custom(63, 1)).0,
        Verdict::TooBig
    );
}

#[test]
fn knows_which_processor_runs_the_code() {
    let on = |architecture: u8, name: &str| {
        let code = elf(&[0; 64], &[func("main", 0, 64)]);
        let elf = Elf::parse(with_processor(code, architecture, b'M')).unwrap();
        mcu::check(&elf, &mcu::need(&elf), &mcu::find(name).unwrap()).0
    };
    let (fits, wrong) = (Verdict::Fits, Verdict::WrongCore);
    // Armv6-M, Armv7-M, Armv7E-M, Armv8-M, Armv8.1-M
    for (architecture, expected) in [
        (12, [fits, fits, fits, fits]),
        (10, [wrong, fits, fits, fits]),
        (13, [wrong, wrong, fits, fits]),
        (17, [wrong, wrong, wrong, fits]),
        (21, [wrong, wrong, wrong, wrong]),
    ] {
        let boards = ["Pico", "Blue Pill", "Black Pill", "nRF9160"];
        let boards = boards.map(|b| if b == "Pico" { "RP2040" } else { b });
        assert_eq!(
            boards.map(|b| on(architecture, b)),
            expected,
            "{architecture}"
        );
    }
}

#[test]
fn finds_microcontrollers_by_name() {
    for (wanted, name) in [
        ("stm32f407vg", "STM32F407VG"),
        ("STM32F407VGT6", "STM32F407VG"),
        ("f407", "STM32F407VG"),
        ("blue-pill", "STM32F103C8"),
        ("Raspberry Pi Pico", "RP2040"),
        ("pico 2", "RP2350"),
        ("Teensy 4.1", "i.MX RT1062 (4.1)"),
    ] {
        assert_eq!(mcu::find(wanted).unwrap().name, name, "{wanted}");
    }
    for bad in ["", "-", "stm32", "teensy", "ATmega328P", "STM32F405RG"] {
        assert!(mcu::find(bad).is_err(), "{bad}");
    }
    for one in mcu::all() {
        assert_eq!(mcu::find(&one.name).unwrap(), one);
        assert_eq!(mcu::find(&one.board).unwrap(), one);
    }
    assert_eq!(mcu::size("64K").unwrap(), 65536);
    assert_eq!(mcu::size(" 1mb ").unwrap(), 1 << 20);
    assert_eq!(mcu::size("300").unwrap(), 300);
    for bad in ["", "0", "K", "-1", "1.5M", "99999999999M", "5G"] {
        assert!(mcu::size(bad).is_err(), "{bad}");
    }
    assert_eq!(mcu::show(9999), "9999 B");
    assert_eq!(mcu::show(65536), "64 KB");
    assert_eq!(mcu::show(65537), "64.1 KB");
    assert_eq!((mcu::percent(1, 1000), mcu::percent(5, 0)), (1, 100));
}

#[test]
fn command_line_verdicts() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/build/task-stacks/firmware.elf"
    );
    let run = |args: &[&str]| {
        let mut all = vec!["memory".to_owned(), path.to_owned()];
        all.extend(args.iter().map(|a| (*a).to_owned()));
        stackcheck::cli::run(&all)
    };
    let code = |args: &[&str]| run(args).unwrap().code;
    assert_eq!(code(&[]), 0);
    assert_eq!(code(&["--mcu", "STM32F407VG"]), 0);
    assert_eq!(code(&["--mcu", "Blue Pill"]), 1);
    assert_eq!(code(&["--flash", "1K", "--ram", "1K"]), 0);
    assert_eq!(code(&["--flash", "200", "--ram", "1K"]), 1);
    for bad in [
        &["--mcu", "nothing"][..],
        &["--flash", "1K"],
        &["--mcu", "Blue Pill", "--flash", "1K", "--ram", "1K"],
    ] {
        assert!(run(bad).is_err(), "{bad:?}");
    }
    let json = run(&["--mcu", "Blue Pill", "--json"]).unwrap().stdout;
    let json = stackcheck::json::parse(json.as_bytes()).unwrap();
    assert_eq!(json.get("flash_needed").unwrap().as_u64(), Some(324));
    let note = run(&["--mcu", "Blue Pill", "--format", "github"]).unwrap();
    assert!(note
        .stdout
        .contains("::error title=StackCheck WRONG_CORE::"));
}

#[test]
fn pages_show_the_choice_and_escape_it() {
    let mut c = Collector::new(Mode::Fixed, false);
    let get = |c: &Collector, url: &str| {
        let answer = server::respond(c, "GET", url, "");
        (answer.status, String::from_utf8(answer.body).unwrap())
    };
    assert!(get(&c, "/memory/").1.contains("needs unstripped firmware"));
    c.memory = Some(firmware(&[[NOBITS, WRITE_ALLOC, RAM, 21 << 10]]));
    let page = get(&c, "/memory/?mcu=STM32F103C8").1;
    assert!(page.contains("<option value=\"STM32F103C8\" selected>"));
    assert!(page.contains("1024 B of RAM missing."));
    let page = get(&c, "/memory/?flash=1M&ram=32K").1;
    assert!(page.contains("Your microcontroller") && page.contains("value=\"32K\""));
    for bad in [
        "mcu=%3Cscript%3E",
        "flash=%22%3E%3Cscript%3E&ram=1",
        "flash=1K",
    ] {
        let (status, page) = get(&c, &format!("/memory/?{bad}"));
        assert_eq!(status, 200);
        assert!(page.contains("alert-danger"), "{bad}");
        assert!(!page.contains("<script"), "{bad}");
    }
    // `--mcu` is the first choice, until another one is made.
    c.mcu = Some(mcu::find("RP2040").unwrap());
    assert!(get(&c, "/memory/").1.contains("\"RP2040\" selected"));
    assert!(!get(&c, "/memory/?mcu=RP2350")
        .1
        .contains("\"RP2040\" selected"));
    assert_eq!(get(&c, "/advice/").0, 200);
    // Puncover has neither page.
    let old = Collector::new(Mode::Compat { windows: false }, false);
    assert_eq!(get(&old, "/memory/").0, 404);
    assert_eq!(get(&old, "/advice/").0, 404);
    assert!(!get(&old, "/").1.contains("/memory/"));
}

#[test]
fn unused_functions_need_proof() {
    // `used` is called, `stored` is in a table, `lost` is neither.
    let stored = BASE + 0x40 + 1;
    let build = |address: u32| {
        let mut code = vec![0u8; 0x100];
        code[0xc0..0xc4].copy_from_slice(&address.to_le_bytes());
        let names = ["main", "used", "stored", "lost", "library"];
        // Nobody can remove code that has no source.
        let place = |name| if name == "library" { "" } else { "\t/p/a.c:1" };
        let symbols: Vec<_> = (0u32..)
            .zip(names)
            .map(|(i, n)| func(n, i * 32, 32))
            .collect();
        let mut c = Collector::new(Mode::Fixed, false);
        let sizes = (0u32..).zip(names);
        let sizes =
            sizes.map(|(i, n)| format!("{:08x} 00000020 T {n}{}\n", BASE + i * 32, place(n)));
        c.parse_sizes(&sizes.collect::<String>());
        c.memory = Some(Elf::parse(elf(&code, &symbols)).unwrap());
        c.add_call(0, 1);
        let leads = advice::find(&c).leads.into_iter();
        let leads = leads.filter(|l| l.rule == "maybe-unused");
        let names = leads.map(|l| c.symbols[l.symbols[0]].name.clone());
        names.collect::<Vec<_>>()
    };
    assert_eq!(build(stored), ["lost"]);
    assert_eq!(build(0), ["stored", "lost"]);
}
