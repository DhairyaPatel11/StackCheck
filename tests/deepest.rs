//! `stackcheck deepest` and the column "With calls" of stackcheck-pages.

mod common;
use common::{elf, func, halves, report, with_processor, BASE};
use stackcheck::calls::CallGraph;
use stackcheck::elf::Elf;
use stackcheck::pointers::{self, Given};
use stackcheck::report::Report;
use stackcheck::su::StackUsage;
use stackcheck::tasks::{self, Rtos, Task, Tasks};
use stackcheck::verify::Status;
use stackcheck::{cli, deepest};

fn run(args: &[&str]) -> (u8, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    match cli::run(&args) {
        Ok(outcome) => (outcome.code, outcome.stdout),
        Err(error) => (2, error.0),
    }
}

/// `top` calls `middle`, which calls `leaf`; `pointer` ends with `blx r3`,
/// and `ring` calls `round`, which calls `ring`.
fn image() -> Elf {
    let call = |from: i32, to: i32| {
        let distance = (to - from - 4) / 2;
        [
            0xf000 | (distance >> 11 & 0x7ff) as u16,
            0xf800 | (distance & 0x7ff) as u16,
        ]
    };
    let mut code: Vec<u16> = Vec::new();
    let mut add = |parts: &[u16]| {
        code.extend(parts);
        code.resize(code.len().next_multiple_of(8), 0xbf00);
    };
    let (push, pop) = (0xb510, 0xbd10);
    // top at 0: 8 bytes, middle at 16: 8 + 16, leaf at 32: 8 + 64
    let [a, b] = call(2, 16);
    add(&[push, a, b, pop]);
    let [a, b] = call(20, 32);
    add(&[push, 0xb084, a, b, 0xb004, pop]);
    add(&[push, 0xb090, 0xb010, pop]);
    // pointer at 48
    add(&[push, 0x4798, pop]);
    // ring at 64, round at 80
    let [a, b] = call(66, 80);
    add(&[push, a, b, pop]);
    let [a, b] = call(82, 64);
    add(&[push, a, b, pop]);
    let names = ["top", "middle", "leaf", "pointer", "ring", "round"];
    let symbols: Vec<_> = (0..)
        .zip(names)
        .map(|(n, name)| func(name, n * 16, 16))
        .collect();
    Elf::parse(with_processor(elf(&halves(&code), &symbols), 13, b'M')).unwrap()
}

#[test]
fn calls_are_added_and_sorted() {
    let found = deepest::find(&image(), None, &[], 20).unwrap();
    let rows: Vec<(&str, u64, u64, bool)> = found
        .rows
        .iter()
        .map(|r| (r.function.as_str(), r.own, r.bytes, r.limits.is_empty()))
        .collect();
    let expected = [
        ("top", 8, 104, true),
        ("middle", 24, 96, true),
        ("leaf", 72, 72, true),
        ("ring", 8, 16, false),
        ("round", 8, 16, false),
        ("pointer", 8, 8, false),
    ];
    assert_eq!(rows, expected);
    assert_eq!((found.all, found.open), (6, 3));
    assert_eq!(found.rows[0].path, ["top", "middle", "leaf"]);
    let two = deepest::find(&image(), None, &[], 2).unwrap();
    assert_eq!((two.rows.len(), two.all, two.open), (2, 6, 3));
}

/// The fast way for all functions gives the same as the way for one.
#[test]
fn both_ways_agree_on_real_firmware() {
    for name in [
        "dma",
        "interrupts",
        "pointers",
        "task-stacks",
        "dropped-callee",
    ] {
        let elf = Elf::read(&format!("examples/build/{name}/firmware.elf")).unwrap();
        let graph = CallGraph::with_estimates(&elf, &StackUsage::default());
        let all = graph.depths().unwrap();
        assert!(!all.is_empty());
        for (address, bytes, closed) in all {
            assert_eq!(
                graph.depth(address).unwrap().bytes,
                bytes,
                "{name} 0x{address:X}"
            );
            assert_eq!(
                graph.limits(address).is_empty(),
                closed,
                "{name} 0x{address:X}"
            );
        }
    }
}

#[test]
fn the_command_shows_what_is_missing() {
    let file = "examples/build/pointers/firmware.elf";
    let (code, text) = run(&["deepest", file, "--top", "3"]);
    assert_eq!(code, 0);
    assert!(text.contains("\n3 of "), "{text}");
    let (_, text) = run(&["deepest", file, "--top=1000"]);
    assert!(text.contains("at least"), "{text}");
    assert!(
        text.contains("Not counted: calls through pointers"),
        "{text}"
    );
    let (_, json) = run(&["deepest", file, "--json"]);
    assert!(json.contains("\"minimum_only\""), "{json}");
    let (_, table) = run(&["deepest", file, "--format", "markdown"]);
    assert!(table.contains("| Function | With calls |"), "{table}");
    for bad in ["0", "-1", "x"] {
        assert_eq!(run(&["deepest", file, &format!("--top={bad}")]).0, 2);
    }
}

fn limit(name: &str, most: u64) -> Given {
    Given::Recursion(name.to_owned(), most)
}

#[test]
fn recursion_with_a_limit_is_counted() {
    let find = |given: &[Given]| deepest::find(&image(), None, given, 20).map_err(|e| e.0);
    let of = |given: &[Given], name: &str| {
        let found = find(given).unwrap();
        let row = found.rows.into_iter().find(|r| r.function == name);
        let row = row.unwrap();
        (row.bytes, row.limits.is_empty(), row.path)
    };
    // 10 rounds of 8 and 8 bytes. From round, one call of round comes first.
    let (bytes, closed, path) = of(&[limit("ring", 10)], "ring");
    assert_eq!((bytes, closed), (160, true));
    assert_eq!(path, ["ring (up to 10 times)", "round (up to 10 times)"]);
    assert_eq!(of(&[limit("ring", 10)], "round").0, 168);
    assert_eq!(of(&[limit("ring", 1)], "ring").0, 16);
    assert_eq!(of(&[limit("ring", 2), limit("round", 5)], "ring").0, 56);
    // The others stay as they were.
    assert_eq!(of(&[limit("ring", 10)], "top").0, 104);
    assert_eq!(find(&[limit("ring", 10)]).unwrap().open, 1);
    let elf = image();
    let mut graph = CallGraph::with_estimates(&elf, &StackUsage::default());
    assert!(graph.bound(&[(BASE + 64, 10)].into()).is_empty());
    for (address, bytes, _) in graph.depths().unwrap() {
        assert_eq!(graph.depth(address).unwrap().bytes, bytes, "0x{address:X}");
    }
    // No number is large enough to wrap around.
    let most = u32::MAX.into();
    assert_eq!(of(&[limit("ring", most)], "ring").0, 16 * most);

    for (given, reason) in [
        (vec![limit("top", 3)], "top does not call itself"),
        (vec![limit("nothing", 3)], "no function \"nothing\""),
        (vec![limit("ring", 3), limit("ring", 4)], "given twice"),
    ] {
        let error = find(&given).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
}

#[test]
fn a_limit_is_a_function_and_a_number() {
    let read = |text| pointers::parse_recursion(text).ok();
    assert_eq!(read("a.c:walk = 12"), Some(limit("a.c:walk", 12)));
    for bad in [
        "walk",
        "walk=",
        "walk=0",
        "walk=-1",
        "=3",
        "walk=99999999999",
    ] {
        assert_eq!(read(bad), None, "{bad}");
    }
}

/// With a report and without, a limit replaces the note.
#[test]
fn a_task_needs_what_its_recursion_needs() {
    let elf = image();
    let results = |stack: u64, given: &[Given], with_report: bool| {
        let task = Task {
            entry: "ring".into(),
            address: BASE + 64,
            file: None,
            stack,
            created_by: "main".into(),
            rtos: Rtos::FreeRtos,
            created_at: None,
        };
        let found = Tasks {
            found: vec![task],
            unresolved: Vec::new(),
        };
        let pointers = pointers::find(&elf, given).unwrap();
        let mut rows = if with_report {
            let frames: &[common::Frame] = &[("ring", Some(8)), ("round", Some(8))];
            let text = report(&[("ring", None, frames)]);
            let report = Report::parse(text.as_bytes(), None).unwrap();
            tasks::check(&elf, &found, Some(&report), None, &pointers, true).unwrap()
        } else {
            tasks::calculate(&elf, &found, None, &pointers, true)
        };
        let row = rows.remove(0);
        let recursion = |text: &str| text.contains("Recursion is counted");
        let noted = row.issues.iter().any(|i| recursion(&i.message));
        (row.status(), row.calls, noted)
    };
    for with_report in [true, false] {
        let without = results(1000, &[], with_report);
        assert_eq!(without, (Status::Unbounded, Some(16), true));
        let with = |stack| results(stack, &[limit("ring", 10)], with_report);
        assert_eq!(with(1000), (Status::Ok, Some(160), false));
        assert_eq!(with(200).0, Status::StackTooSmall);
    }
}
