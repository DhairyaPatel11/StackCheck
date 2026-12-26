//! `stackcheck check`: a whole build folder at once.

mod common;

use stackcheck::elf::Elf;
use stackcheck::{cli, interrupts, json, pointers, tasks};
use std::path::{Path, PathBuf};

const POINTERS: &str = "examples/build/pointers/firmware.elf";
const INTERRUPTS: &str = "examples/build/interrupts/firmware.elf";

/// An empty folder for one test.
fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("folder")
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

fn check(path: &Path, more: &[&str]) -> (u8, String) {
    let mut args = vec!["check".to_owned(), path.to_str().unwrap().to_owned()];
    args.extend(more.iter().map(|a| (*a).to_owned()));
    match cli::run(&args) {
        Ok(outcome) => (outcome.code, outcome.stdout),
        Err(error) => (2, error.0),
    }
}

/// `path: status, .su files, bytes that the task needs` for each firmware.
fn list(path: &Path, more: &[&str]) -> Vec<String> {
    let mut args = more.to_vec();
    args.push("--json");
    let (_, text) = check(path, &args);
    let value = json::parse(text.as_bytes()).unwrap_or_else(|_| panic!("{text}"));
    let all = value.get("firmware").unwrap().as_array().unwrap();
    let line = |f: &json::Value| {
        let file = f.get("file").and_then(json::Value::as_str).unwrap();
        let start = path.to_str().unwrap().len() + 1;
        let tasks = f.get("tasks").and_then(|t| t.get("tasks"));
        let task = tasks.and_then(|t| t.as_array()?.first()?.get("needed_bytes")?.as_u64());
        format!(
            "{}: {}, {}, {}",
            &file[start..],
            f.get("status").and_then(json::Value::as_str).unwrap(),
            f.get("su_files").and_then(json::Value::as_u64).unwrap(),
            task.unwrap_or(0)
        )
    };
    all.iter().map(line).collect()
}

fn su(bytes: u64) -> String {
    format!("firmware.c:1:1:table_task\t{bytes}\tstatic\n")
}

#[test]
fn each_build_gets_its_own_su_files() {
    let place = folder("own");
    let firmware = std::fs::read(POINTERS).unwrap();
    // The same size, but not the same file.
    let mut other = firmware.clone();
    other.push(0);
    let without = {
        put(&place, "a/fw.elf", &firmware);
        list(&place, &[])[0].clone()
    };
    let base: u64 = without.rsplit(' ').next().unwrap().parse().unwrap();
    // The code of `table_task` certainly takes 8 B, so 1000 B are 992 more.
    put(&place, "a/obj/x.su", su(1000));
    put(&place, "b/out/fw.elf", &other);
    put(&place, "b/obj/x.su", su(2000));
    put(&place, "b/obj/y.su", "");
    assert_eq!(
        list(&place, &[]),
        [
            format!("a/fw.elf: FAIL, 1, {}", base + 992),
            format!("b/out/fw.elf: FAIL, 2, {}", base + 1992),
        ]
    );
    // One file alone, or one folder, gives the same.
    let (_, text) = check(&place.join("a/fw.elf"), &[]);
    assert!(text.contains("from 1 .su files"), "{text}");
    // Firmware in an inner folder keeps its files to itself.
    put(&place, "a/inner/fw.elf", [&other[..], &[0]].concat());
    put(&place, "a/inner/x.su", su(5000));
    let found = list(&place, &[]);
    assert_eq!(found[0], format!("a/fw.elf: FAIL, 1, {}", base + 992));
    assert_eq!(
        found[1],
        format!("a/inner/fw.elf: FAIL, 1, {}", base + 4992)
    );
    // A copy somewhere else still finds them.
    put(&place, "0/copy.elf", &firmware);
    let found = list(&place, &[]);
    assert_eq!(
        (found.len(), &found[0]),
        (3, &format!("0/copy.elf: FAIL, 1, {}", base + 992))
    );
    // Or the user names the folder.
    let chosen = place.join("b/obj");
    let found = list(&place, &["--su-dir", chosen.to_str().unwrap()]);
    assert!(found
        .iter()
        .all(|f| f.ends_with(&format!("{}", base + 1992))));
}

#[test]
fn shared_su_files_are_pointed_out() {
    let place = folder("shared");
    let firmware = std::fs::read(POINTERS).unwrap();
    put(&place, "one.elf", &firmware);
    put(&place, "x.su", su(100));
    let (_, text) = check(&place, &[]);
    assert!(!text.contains("may also belong"), "{text}");
    put(&place, "copy.elf", &firmware);
    let (_, text) = check(&place, &[]);
    assert!(!text.contains("may also belong"), "{text}");
    assert!(text.contains("Same file: ") && text.contains("of 1 firmware"));
    put(&place, "two.elf", [&firmware[..], &[0]].concat());
    let (_, text) = check(&place, &[]);
    assert!(text.contains("may also belong to"), "{text}");
}

#[test]
fn only_finished_firmware_is_checked() {
    let place = folder("kinds");
    let (code, text) = check(&place, &[]);
    assert!(
        code == 2 && text.contains("no firmware for a Cortex-M"),
        "{text}"
    );

    let firmware = std::fs::read(INTERRUPTS).unwrap();
    let mut object = firmware.clone();
    object[16] = 1;
    let mut intel = firmware.clone();
    intel[18] = 3;
    let mut changed = firmware.clone();
    changed.push(0);
    put(&place, "main.o", &object);
    put(&place, "main", &object);
    put(&place, "host-tool", &intel);
    put(&place, "firmware-v1.2", &firmware);
    put(&place, "firmware.bin", &firmware);
    put(&place, "CMakeFiles/3.28/CompilerIdC/a.out", &changed);
    let (code, text) = check(&place, &[]);
    assert!(code == 2 && text.contains("1 programs for other"), "{text}");

    assert!(
        text.contains("firmware-v1.2: firmware with an unusual name"),
        "{text}"
    );

    put(&place, "zephyr/zephyr.elf", &firmware);
    put(&place, "zephyr/zephyr_pre0.elf", &changed);
    let (code, text) = check(&place, &[]);
    assert!(
        code == 1 && text.contains("0 of 1 firmware files"),
        "{text}"
    );
    assert!(text.contains("not every possible fault"), "{text}");
    assert!(
        text.contains("zephyr_pre0.elf: Zephyr's first link"),
        "{text}"
    );
}

#[test]
fn firmware_that_cannot_be_read_never_passes() {
    let place = folder("broken");
    let firmware = std::fs::read(INTERRUPTS).unwrap();
    // The linker was stopped.
    put(&place, "empty.elf", "");
    let (code, text) = check(&place, &[]);
    assert!(code == 2 && text.contains("empty.elf"), "{text}");
    std::fs::remove_file(place.join("empty.elf")).unwrap();
    put(&place, "broken.elf", &firmware[..200]);
    let (code, text) = check(&place, &[]);
    assert!(code == 2 && text.contains("[NOT_CHECKED]"), "{text}");
    assert!(text.ends_with("0 of 1 firmware files passed.\nNOT_CHECKED\n"));
    assert!(!text.contains("not every possible fault"), "{text}");
    // A real problem in another file counts more.
    put(&place, "good.elf", &firmware);
    assert_eq!(check(&place, &[]).0, 1);
    // No vector table: the tasks alone are not enough.
    put(
        &place,
        "good.elf",
        std::fs::read("examples/build/name-collision/normal.elf").unwrap(),
    );
    let (code, text) = check(&place.join("good.elf"), &[]);
    assert!(code == 2 && text.contains("no vector table"), "{text}");
    put(&place, "x.su", "not a stack usage line");
    let (code, text) = check(&place.join("good.elf"), &[]);
    assert!(
        code == 2 && text.contains("not a stack usage line"),
        "{text}"
    );
}

#[test]
fn options_reach_the_right_check() {
    let path = Path::new(POINTERS);
    let (code, text) = check(path, &[]);
    assert!(
        code == 1 && text.contains("[STACK_TOO_SMALL] table_task"),
        "{text}"
    );
    let (_, text) = check(path, &["--skip=all_events_handler", "--skip=main"]);
    assert!(
        !text.contains("NOT_FROM_ISR") && !text.contains("STACK_TOO_SMALL"),
        "{text}"
    );
    let (_, text) = check(path, &["--skip=nothing"]);
    assert!(text.contains("no such function"), "{text}");
    let (_, text) = check(path, &["--call=open_hidden->no_far"]);
    assert!(
        text.contains("7 calls known, 3 partly known, 0 open"),
        "{text}"
    );
    let (_, text) = check(path, &["--mcu=STM32F407VG"]);
    assert!(
        text.contains("on STM32F407VG") && !text.contains("not fit"),
        "{text}"
    );
    assert_eq!(check(path, &["--mcu=none-such"]).0, 2);
    let (_, text) = check(path, &["--details"]);
    assert!(text.contains("Stack 256 B, created by main"), "{text}");
}

#[test]
fn every_format_shows_the_problems() {
    let path = Path::new(POINTERS);
    let (_, text) = check(path, &["--format=markdown"]);
    assert!(text.starts_with("## StackCheck: FAIL"), "{text}");
    assert!(text.contains("#### StackCheck tasks: FAIL"), "{text}");
    let (_, text) = check(path, &["--format=github"]);
    let errors = text.lines().filter(|l| l.starts_with("::error")).count();
    assert_eq!(errors, 3, "{text}");
    let (_, text) = check(path, &["--json"]);
    let value = json::parse(text.as_bytes()).unwrap();
    assert_eq!(value.get("passed"), Some(&json::Value::Bool(false)));
    let one = &value.get("firmware").unwrap().as_array().unwrap()[0];
    assert!(one.get("interrupts").unwrap().get("main_stack").is_some());
}

/// Without a report, a task needs the same as with a right one.
#[test]
fn calculated_tasks_agree_with_a_report() {
    let elf = Elf::read(POINTERS).unwrap();
    let found = tasks::find(&elf, &[]).unwrap();
    let with = pointers::find(&elf, &[]).unwrap();
    let rows = tasks::calculate(&elf, &found, None, &with, true);
    let frames: &[common::Frame] = &[("table_task", Some(8)), ("all_table_index", Some(8))];
    let text = common::report(&[("table_task", None, frames)]);
    let report = stackcheck::report::Report::parse(text.as_bytes(), None).unwrap();
    let old = tasks::check(&elf, &found, Some(&report), None, &with, true).unwrap();
    assert_eq!(
        (rows[0].calls, rows[0].switch),
        (old[0].calls, old[0].switch)
    );
    assert_eq!(rows[0].status(), old[0].status());
    assert!(interrupts::check(&elf, None, &Default::default()).is_ok());
}
