//! `stackcheck compare` with two builds instead of two reports.

mod common;
use common::{elf, file, func, local, with_processor, Symbol, BASE};
use stackcheck::elf::Elf;
use stackcheck::{builds, cli, json};
use std::path::{Path, PathBuf};

const POINTERS: &str = "examples/build/pointers/firmware.elf";
const INTERRUPTS: &str = "examples/build/interrupts/firmware.elf";

fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("builds")
        .join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn put(folder: &Path, name: &str, contents: impl AsRef<[u8]>) {
    let path = folder.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn compare(old: impl AsRef<Path>, new: impl AsRef<Path>, more: &[&str]) -> (u8, String) {
    let path = |p: &Path| p.to_str().unwrap().to_owned();
    let mut args = vec!["compare".into(), path(old.as_ref()), path(new.as_ref())];
    args.extend(more.iter().map(|a| (*a).to_owned()));
    match cli::run(&args) {
        Ok(outcome) => (outcome.code, outcome.stdout),
        Err(error) => (2, error.0),
    }
}

/// Firmware of `length` bytes with these functions.
fn image(length: usize, symbols: &[Symbol]) -> Vec<u8> {
    let code = [0x70, 0x47].repeat(length / 2);
    with_processor(elf(&code, symbols), 13, b'M')
}

/// A constant table.
fn table(name: &'static str, offset: u32, size: u32) -> Symbol {
    Symbol {
        value: BASE + offset,
        info: 1 << 4 | 1,
        ..func(name, 0, size)
    }
}

fn su(bytes: u64) -> String {
    format!("firmware.c:1:1:table_task\t{bytes}\tstatic\n")
}

#[test]
fn sizes_belong_to_the_right_name() {
    let symbols = [
        file("a.c"),
        local("helper", 0, 10),
        local("shared.part.0", 10, 6),
        file("b.c"),
        local("helper", 16, 20),
        local("lonely.isra.3", 36, 4),
        func("shared", 40, 8),
        func("alias", 40, 8),
        table("numbers", 48, 12),
        // Outside everything that is stored.
        table("elsewhere", 0x100_0000, 50),
    ];
    let elf = Elf::parse(image(64, &symbols)).unwrap();
    let sizes = builds::sizes(&elf);
    let list: Vec<(&str, u64)> = sizes.iter().map(|(n, s)| (n.as_str(), s[0])).collect();
    assert_eq!(
        list,
        [
            ("a.c:helper", 10),
            ("b.c:helper", 20),
            ("b.c:lonely", 4),
            ("numbers", 12),
            ("shared", 14),
        ]
    );
}

#[test]
fn causes_and_the_rest_add_up() {
    let place = folder("causes");
    let old = [func("main", 0, 20), func("gone", 20, 10)];
    let new = [func("main", 0, 50), func("fresh", 50, 30)];
    put(&place, "old.elf", image(30, &old));
    // 80 B with names and 20 B without.
    put(&place, "new.elf", image(100, &new));
    let (old, new) = (place.join("old.elf"), place.join("new.elf"));
    let (_, text) = compare(&old, &new, &["--details"]);
    let words = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
    let lines: Vec<String> = text.lines().map(words).collect();
    for expected in [
        "Flash 30 B 100 B +70 B",
        "main 20 B 50 B +30 B",
        "fresh new 30 B +30 B",
        "gone 10 B removed -10 B",
        "+20 B without a name, such as strings and padding",
    ] {
        assert!(lines.iter().any(|l| l == expected), "{expected}: {text}");
    }
    // Neither has a vector table, which is no change.
    assert!(
        text.contains("Not checked in both builds: Interrupts"),
        "{text}"
    );
    assert_eq!(compare(&old, &new, &[]).0, 0);
    // The other way round.
    let (_, text) = compare(&new, &old, &[]);
    assert!(
        text.contains("-70 B") && text.contains("-20 B without"),
        "{text}"
    );
}

#[test]
fn growth_limits_are_exact() {
    let place = folder("limits");
    put(&place, "old.elf", image(30, &[func("main", 0, 20)]));
    put(&place, "new.elf", image(100, &[func("main", 0, 20)]));
    let (old, new) = (place.join("old.elf"), place.join("new.elf"));
    assert_eq!(compare(&old, &new, &["--max-flash-growth=70"]).0, 0);
    let (code, text) = compare(&old, &new, &["--max-flash-growth=69"]);
    assert!(code == 1 && text.contains("[GREW] Flash"), "{text}");
    assert_eq!(compare(&old, &new, &["--max-flash-growth=0"]).0, 1);
    assert_eq!(compare(&old, &new, &["--max-ram-growth=0"]).0, 0);
    assert_eq!(compare(&new, &old, &["--max-flash-growth=0"]).0, 0);
    // Without the interrupts, the main stack is not known.
    let (code, text) = compare(&old, &new, &["--max-growth=0"]);
    assert!(
        code == 2 && text.contains("growth limit was not fully"),
        "{text}"
    );

    let firmware = std::fs::read(POINTERS).unwrap();
    for (name, bytes) in [("a", 1000), ("b", 1100)] {
        put(&place, &format!("{name}/fw.elf"), &firmware);
        put(&place, &format!("{name}/x.su"), su(bytes));
    }
    let (a, b) = (place.join("a"), place.join("b"));
    let (_, text) = compare(&a, &b, &["--max-growth=99"]);
    assert!(text.contains("[GREW] table_task"), "{text}");
    let (_, text) = compare(&a, &b, &["--max-growth=100"]);
    assert!(!text.contains("GREW"), "{text}");
}

#[test]
fn only_new_and_worse_problems_fail() {
    let place = folder("problems");
    let firmware = std::fs::read(POINTERS).unwrap();
    for (name, bytes) in [("a", 1000), ("b", 1100)] {
        put(&place, &format!("{name}/fw.elf"), &firmware);
        put(&place, &format!("{name}/x.su"), su(bytes));
    }
    let (a, b) = (place.join("a"), place.join("b"));
    let (code, text) = compare(&a, &a, &[]);
    assert!(
        code == 0 && text.contains("Problems in both builds: 3"),
        "{text}"
    );
    assert!(text.contains("No task needs more or less"), "{text}");
    let (code, text) = compare(&a, &b, &[]);
    assert!(code == 1 && text.contains("Worse than before"), "{text}");
    assert!(text.contains("Problems in both builds: 2"), "{text}");
    assert_eq!(compare(&b, &a, &[]).0, 0);
    // Different firmware: the problems of one are solved, the others are new.
    let (code, text) = compare(POINTERS, INTERRUPTS, &[]);
    assert!(code == 1 && text.contains("Solved"), "{text}");
    assert!(text.contains("[NOT_FROM_ISR] task_hidden"), "{text}");
    let (code, _) = compare(POINTERS, POINTERS, &["--mcu=STM32F407VG"]);
    assert_eq!(code, 0);
}

#[test]
fn firmware_is_matched_by_its_place() {
    let place = folder("match");
    let one = std::fs::read(POINTERS).unwrap();
    let two = std::fs::read(INTERRUPTS).unwrap();
    for side in ["old", "new"] {
        put(&place, &format!("{side}/app/fw.elf"), &one);
        put(&place, &format!("{side}/boot/fw.elf"), &two);
    }
    let (old, new) = (place.join("old"), place.join("new"));
    let (code, text) = compare(&old, &new, &[]);
    assert!(code == 0 && text.matches("[PASS]").count() == 2, "{text}");
    // Identical files in the old build that differ now.
    put(&place, "old/boot/fw.elf", &one);
    let (code, text) = compare(&old, &new, &[]);
    assert!(
        code == 1 && !text.contains("missing from the new"),
        "{text}"
    );
    put(&place, "old/boot/fw.elf", &two);
    // A build that failed must not pass.
    std::fs::remove_file(new.join("boot/fw.elf")).unwrap();
    let (code, text) = compare(&old, &new, &[]);
    assert!(
        code == 2 && text.contains("missing from the new build"),
        "{text}"
    );
    // Something new has only new problems.
    let (code, text) = compare(&new, &old, &[]);
    assert!(code == 1 && text.contains("does not have it"), "{text}");
    put(&place, "other/a/x.elf", &one);
    put(&place, "other/b/x.elf", &two);
    let (code, text) = compare(&old, place.join("other"), &[]);
    assert!(code == 2 && text.contains("no firmware in the same place"));
}

#[test]
fn builds_and_reports_do_not_mix() {
    let report = "examples/build/name-collision/normal.json";
    let (code, text) = compare(POINTERS, report, &[]);
    assert!(code == 2 && text.contains("not one of each"), "{text}");
    let (code, text) = compare(POINTERS, POINTERS, &["--elf", POINTERS]);
    assert!(code == 2 && text.contains("only for comparing two reports"));
    let (code, text) = compare(report, report, &["--max-flash-growth=1"]);
    assert!(code == 2 && text.contains("only for comparing two builds"));
    assert_eq!(compare(report, report, &[]).0, 0);
}

#[test]
fn every_format_shows_the_changes() {
    let (_, text) = compare(POINTERS, INTERRUPTS, &["--json"]);
    let value = json::parse(text.as_bytes()).unwrap();
    assert_eq!(value.get("passed"), Some(&json::Value::Bool(false)));
    let one = &value.get("firmware").unwrap().as_array().unwrap()[0];
    let new = one.get("new_problems").unwrap().as_array().unwrap().len();
    let (_, text) = compare(POINTERS, INTERRUPTS, &["--format=github"]);
    let errors = text.lines().filter(|l| l.starts_with("::error")).count();
    assert_eq!(errors, new, "{text}");
    let (_, text) = compare(POINTERS, INTERRUPTS, &["--format=markdown"]);
    assert!(text.starts_with("## StackCheck changes: FAIL"), "{text}");
    assert!(
        text.contains("| Changes in flash | Old | New | Change |"),
        "{text}"
    );
}

/// Two builds that cannot be read are no comparison.
#[test]
fn nothing_read_is_never_a_pass() {
    let place = folder("unread");
    let whole = image(30, &[func("main", 0, 20)]);
    put(&place, "old.elf", &whole[..100]);
    put(&place, "new.elf", &whole[..100]);
    let (code, text) = compare(place.join("old.elf"), place.join("new.elf"), &[]);
    assert!(code == 2 && text.contains("NOT_CHECKED"), "{text}");
}
