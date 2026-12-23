//! Where the flash and RAM went.

use stackcheck::elf::Elf;
use stackcheck::json::{parse, Value};
use stackcheck::sizes::{self, Node, UNKNOWN};
use stackcheck::{cli, mcu};

const EXAMPLES: [&str; 8] = [
    "crash",
    "dma",
    "dropped-callee",
    "heap",
    "interrupts",
    "pointers",
    "same-file-name",
    "task-stacks",
];

fn file(example: &str) -> String {
    format!("examples/build/{example}/firmware.elf")
}

fn run(args: &[&str]) -> String {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let outcome = cli::run(&args).unwrap();
    assert_eq!(outcome.code, 0);
    outcome.stdout
}

fn sums_are_right(node: &Node) {
    if node.children.is_empty() {
        return;
    }
    let flash: u64 = node.children.iter().map(|n| n.flash).sum();
    let ram: u64 = node.children.iter().map(|n| n.ram).sum();
    assert_eq!((flash, ram), (node.flash, node.ram), "{}", node.name);
    node.children.iter().for_each(sums_are_right);
}

fn find<'a>(node: &'a Node, name: &str) -> Option<&'a Node> {
    let mut all = node.children.iter();
    all.find_map(|n| {
        if n.name == name {
            Some(n)
        } else {
            find(n, name)
        }
    })
}

#[test]
fn every_byte_is_counted_once() {
    for example in EXAMPLES {
        let elf = Elf::read(&file(example)).unwrap();
        let tree = sizes::tree(&elf);
        let need = mcu::need(&elf);
        assert_eq!((tree.flash, tree.ram), (need.flash, need.ram), "{example}");
        sums_are_right(&tree);
    }
}

#[test]
fn files_come_from_the_debug_information() {
    let tree = sizes::tree(&Elf::read(&file("task-stacks")).unwrap());
    let folder = &tree.children[0];
    assert_eq!(folder.name, "C:/stackcheck");
    let main = find(folder, "main.c").unwrap();
    assert!(find(main, "logger_task").unwrap().flash > 0);
    // A variable without a start value takes only RAM.
    let level = find(main, "level").unwrap();
    assert_eq!((level.flash, level.ram), (0, 4));
    assert!(find(find(folder, "rtos.c").unwrap(), "main").is_none());
    assert!(find(&tree, UNKNOWN).is_none());

    // Without it, that is said and not guessed.
    let tree = sizes::tree(&Elf::read(&file("heap")).unwrap());
    assert!(find(find(&tree, UNKNOWN).unwrap(), "ucHeap").unwrap().ram > 2000);
}

/// Zephyr marks its constants, and even code, as writable.
#[test]
fn writable_flash_is_not_ram() {
    let mut data = std::fs::read(file("heap")).unwrap();
    let before = mcu::need(&Elf::parse(data.clone()).unwrap());
    let word = |data: &[u8], at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
    let half = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]) as usize;
    let (sections, size, count) = (word(&data, 32) as usize, half(46), half(48));
    let mut changed = 0;
    for at in (0..count).map(|n| sections + n * size) {
        let flash = word(&data, at + 12) < 0x1000_0000;
        if word(&data, at + 8) & 2 != 0 && flash {
            data[at + 8] |= 1;
            changed += 1;
        }
    }
    assert!(changed > 0);
    let after = mcu::need(&Elf::parse(data.clone()).unwrap());
    assert_eq!((before.flash, before.ram), (after.flash, after.ram));

    // Without RAM anywhere else, this may be a program that runs in RAM.
    for at in (0..count).map(|n| sections + n * size) {
        if word(&data, at + 12) >= 0x2000_0000 {
            data[at + 8] &= !2;
        }
    }
    assert!(mcu::need(&Elf::parse(data).unwrap()).ram > 0);
}

#[test]
fn small_rows_are_added_up() {
    let path = file("interrupts");
    let short = run(&["sizes", &path]);
    let all = run(&["sizes", &path, "--all"]);
    assert!(short.contains(" smaller\n") && !all.contains(" smaller\n"));
    assert!(all.lines().count() > short.lines().count());
    let last = |text: &str| text.lines().last().unwrap().to_owned();
    assert_eq!(last(&short), last(&all));
    assert!(last(&all).ends_with("  All"));

    let json = parse(run(&["sizes", &path, "--json"]).as_bytes()).unwrap();
    let tree = sizes::tree(&Elf::read(&path).unwrap());
    assert_eq!(json.get("flash"), Some(&Value::Int(tree.flash as i64)));
    let children = json.get("children").and_then(Value::as_array).unwrap();
    assert_eq!(children.len(), tree.children.len());
    assert!(run(&["sizes", &path, "--format", "markdown"]).contains("| **All** |"));
}
