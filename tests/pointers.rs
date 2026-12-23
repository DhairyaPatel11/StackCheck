//! `stackcheck pointers`: where calls through function pointers lead.

mod common;
use common::{elf, func, halves, report, with_processor, Symbol, BASE};
use stackcheck::elf::Elf;
use stackcheck::pointers::{self, list, Pointers};
use stackcheck::puncover::{collector::Collector, server, Mode};
use stackcheck::report::Report;
use stackcheck::tasks;
use stackcheck::verify::Status;
use stackcheck::{cli, interrupts};

const EXAMPLE: &str = "examples/build/pointers/firmware.elf";

fn run(args: &[&str]) -> (u8, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    match cli::run(&args) {
        Ok(outcome) => (outcome.code, outcome.stdout),
        Err(error) => (2, error.0),
    }
}

/// `make` at 0 with `code`, its constants from 48, `h` (`blx r0`) at 64, and
/// the functions `f` and `g` at 72 and 74.
fn image(code: &[u16], constants: &[u32]) -> Elf {
    let mut all = code.to_vec();
    all.resize(24, 0xbf00);
    all.extend(
        constants
            .iter()
            .flat_map(|w| [*w as u16, (*w >> 16) as u16]),
    );
    all.resize(32, 0xbf00);
    // push {r3, lr}; blx r0; pop {r3, pc}
    all.extend([0xb508, 0x4780, 0xbd08, 0xbf00, 0x4770, 0x4770]);
    let symbols: Vec<Symbol> = vec![
        func("make", 0, 64),
        func("h", 64, 8),
        func("f", 72, 2),
        func("g", 74, 2),
    ];
    Elf::parse(with_processor(elf(&halves(&all), &symbols), 13, b'M')).unwrap()
}

const F: u32 = BASE + 72 + 1;
const G: u32 = BASE + 74 + 1;
const H: u32 = BASE + 64 + 1;

/// Result and targets of the only pointer call in `caller`.
fn only(elf: &Elf, caller: &str) -> (&'static str, Vec<String>) {
    let found = list(elf, None, &[]).unwrap();
    let mut rows = found.calls.iter().filter(|r| r.caller == caller);
    let row = rows.next().unwrap();
    assert_eq!(rows.next(), None);
    let names = row.targets.iter().map(|t| t.name.clone()).collect();
    (row.code(), names)
}

/// Saves the address of `f` on the stack, runs `between`, and calls it.
fn saved(between: &[u16]) -> (&'static str, Vec<String>) {
    // push {r7, lr}; sub sp, #8; ldr r3, =f; str r3, [sp, #4]
    let mut code = vec![0xb580, 0xb082, 0x4b0a, 0x9301];
    code.extend(between);
    // ldr r3, [sp, #4]; blx r3; add sp, #8; pop {r7, pc}
    code.extend([0x9b01, 0x4798, 0xb002, 0xbd80]);
    only(&image(&code, &[F, G]), "make")
}

#[test]
fn values_on_the_stack_are_followed() {
    let known = ("KNOWN", vec!["f".to_owned()]);
    assert_eq!(saved(&[]), known);
    // str r1, [sp, #0]
    assert_eq!(saved(&[0x9100]), known);
    // push {r1}; pop {r1}
    assert_eq!(saved(&[0xb402, 0xbc02]), known);
    // cmp r4, r5
    assert_eq!(saved(&[0x42ac]), known);
}

#[test]
fn changed_values_on_the_stack_are_never_claimed() {
    let open = ("OPEN", Vec::new());
    // str r1, [sp, #4]
    assert_eq!(saved(&[0x9101]), open);
    // mov r7, sp; strb r1, [r7, #5]
    assert_eq!(saved(&[0x466f, 0x7179]), open);
    // add r0, sp, #4: something else may write there from now on
    assert_eq!(saved(&[0xa801]), open);
    // mov r7, sp; str r7, [r4]
    assert_eq!(saved(&[0x466f, 0x6027]), open);
    // it eq; streq r1, [sp, #4]
    assert_eq!(saved(&[0xbf08, 0x9101]), open);
    // sub.w sp, sp, r1: the stack pointer is unknown
    assert_eq!(saved(&[0xebad, 0x0d01]), open);
}

#[test]
fn arguments_come_from_every_caller() {
    // push {r3, lr}; ldr r0, =f; bl h; pop {r3, pc}
    let code = [0xb508, 0x480b, 0xf000, 0xf81c, 0xbd08];
    let (code_name, names) = only(&image(&code, &[F]), "h");
    assert_eq!((code_name, names.join(" ")), ("KNOWN", "f".into()));
    // The address of `h` is stored too, so others may call it.
    let (code_name, names) = only(&image(&code, &[F, H]), "h");
    assert_eq!((code_name, names.join(" ")), ("PARTLY", "f".into()));
    // A second call passes r4: push {r3, lr}; ldr r0, =f; bl h; mov r0, r4; bl h
    let code = [
        0xb508, 0x480b, 0xf000, 0xf81c, 0x4620, 0xf000, 0xf819, 0xbd08,
    ];
    let (code_name, names) = only(&image(&code, &[F]), "h");
    assert_eq!((code_name, names.join(" ")), ("PARTLY", "f".into()));
}

/// Real compiler output, stored in the repository. The names of the functions
/// say what is right; tests/external.rs tries other compiler options.
#[test]
fn calls_in_real_code_are_right_or_open() {
    let found = list(&Elf::read(EXAMPLE).unwrap(), None, &[]).unwrap();
    assert_eq!(found.calls.len(), 10);
    for call in &found.calls {
        let expected = match call.caller.split('_').next().unwrap() {
            "all" => "KNOWN",
            "some" => "PARTLY",
            _ => "OPEN",
        };
        assert_eq!(call.code(), expected, "{call:?}");
        assert!(call.targets.iter().all(|t| t.name.starts_with("yes_")));
    }
    let has = |name: &str| found.candidates.iter().any(|t| t.name == name);
    assert!(has("no_far"), "open_hidden leads there");
    assert!(!has("table_task") && !has("unused_interrupt") && !has("main"));
}

/// Checks `table_task` with a report that says 8 B, as one without pointers does.
fn table_task(given: &[pointers::Given]) -> tasks::Row {
    let elf = Elf::read(EXAMPLE).unwrap();
    let frames: &[common::Frame] = &[("table_task", Some(8)), ("all_table_index", Some(8))];
    let text = report(&[("table_task", None, frames)]);
    let report = Report::parse(text.as_bytes(), None).unwrap();
    let found = tasks::find(&elf, &[]).unwrap();
    let with: Pointers = pointers::find(&elf, given).unwrap();
    let mut rows = tasks::check(&elf, &found, Some(&report), None, &with, true).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    rows.remove(0)
}

#[test]
fn a_task_that_is_too_small_only_through_a_pointer_is_found() {
    let row = table_task(&[]);
    assert_eq!(row.status(), Status::StackTooSmall, "{row:?}");
    assert!(row.calls.unwrap() >= 240, "{row:?}");
    let path = "table_task -> all_table_index -> yes_table_b";
    assert!(row.notes.iter().any(|n| n.contains(path)), "{row:?}");
    // Every target is known, so even --strict has nothing to say about them.
    let mut texts = row.issues.iter().map(|i| &i.message).chain(&row.notes);
    assert!(!texts.any(|t| t.contains("may lead to more")), "{row:?}");
}

#[test]
fn interrupts_are_checked_through_pointers() {
    let (code, text) = run(&["interrupts", EXAMPLE]);
    let path = "all_events_handler -> yes_blocking -> xQueueGenericSend";
    assert!(code == 1 && text.contains(path), "{text}");
    assert!(text.contains("This path uses a function pointer"), "{text}");
    let (_, text) = run(&["interrupts", EXAMPLE, "--skip", "all_events_handler"]);
    assert!(!text.contains("NOT_FROM_ISR"), "{text}");
    // The main stack counts what `main` reaches through pointers.
    let elf = Elf::read(EXAMPLE).unwrap();
    let needs = |calls: &[&str]| {
        let calls = calls.iter().map(|c| pointers::parse(c).unwrap());
        let options = interrupts::Options {
            calls: calls.collect(),
            ..Default::default()
        };
        interrupts::check(&elf, None, &options).unwrap().stack.main
    };
    let before = needs(&[]);
    assert!(before >= 240, "{before}");
    assert!(needs(&["open_hidden->main"]) >= before);
}

#[test]
fn the_web_page_shows_the_same() {
    let mut collector = Collector::new(Mode::Fixed, false);
    collector.memory = Some(Elf::read(EXAMPLE).unwrap());
    let page = |collector: &Collector| {
        let response = server::respond(collector, "GET", "/pointers/", "");
        String::from_utf8(response.body.to_vec()).unwrap()
    };
    let text = page(&collector);
    for expected in [
        "the constant commands",
        "yes_table_b",
        "240 B",
        "OPEN",
        "no_far",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    collector.mode = Mode::Compat { windows: true };
    assert!(!page(&collector).contains("commands"));
}

#[test]
fn targets_can_be_given() {
    let (code, text) = run(&["pointers", EXAMPLE]);
    assert!(code == 0 && text.contains("[OPEN] open_hidden"), "{text}");
    assert!(text.contains("6 known, 3 partly known, 1 open"), "{text}");
    assert_eq!(run(&["pointers", EXAMPLE, "--strict"]).0, 1);
    let given = [
        "pointers",
        EXAMPLE,
        "--strict",
        "--call=open_hidden->no_far",
        "--call=some_registered->yes_registered",
        "--call=some_initial -> yes_initial",
        "--call=some_handle->yes_handle",
        "--call=some_handle->yes_initial",
    ];
    let (code, text) = run(&given);
    assert!(code == 0 && text.contains("10 known"), "{text}");
    assert!(text.contains("Leads to no_far (160 B)"), "{text}");
    for bad in [
        "--call=open_hidden",
        "--call=->no_far",
        "--call=nothing->no_far",
        "--call=open_hidden->nothing",
        "--call=main->no_far",
    ] {
        assert_eq!(run(&["pointers", EXAMPLE, bad]).0, 2, "{bad}");
    }
    for (format, expected) in [
        ("json", "\"result\":\"OPEN\""),
        ("markdown", "| 1 | KNOWN |"),
        ("github", "[KNOWN] all_driver"),
    ] {
        let (_, text) = run(&["pointers", EXAMPLE, "--format", format]);
        let text = text.replace("\": ", "\":");
        assert!(text.contains(expected), "{text}");
    }
}
