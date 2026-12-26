//! The format of the JSON output. Scripts rely on it, so a change must be
//! on purpose.

mod common;

use stackcheck::cli;
use stackcheck::json::{self, Value, SCHEMA_VERSION};
use std::collections::{BTreeMap, BTreeSet};

const STORED: &str = "tests/data/json-format.txt";

/// Every command with JSON output, with enough firmware to fill its fields.
fn commands() -> Vec<(&'static str, Vec<String>)> {
    let build = |example: &str| format!("examples/build/{example}");
    let elf = |example: &str| format!("examples/build/{example}/firmware.elf");
    let all = [
        "crash",
        "dma",
        "heap",
        "interrupts",
        "pointers",
        "task-stacks",
    ];
    let mut list: Vec<(&'static str, Vec<String>)> = Vec::new();
    for example in all {
        for (name, more) in [
            ("check", &["--mcu", "STM32F407VG"][..]),
            ("check", &[]),
            ("inspect", &[]),
            ("tasks", &[]),
            ("interrupts", &[]),
            ("deepest", &[]),
            ("pointers", &[]),
            ("memory", &["--mcu", "STM32F030R8"]),
            ("sizes", &[]),
            ("why", &[]),
            ("dma", &["--mcu", "STM32F407VG"]),
            ("startup", &[]),
            ("heap", &[]),
            ("advise", &[]),
        ] {
            let mut args = vec![name.to_owned(), elf(example)];
            args.extend(more.iter().map(|m| (*m).to_owned()));
            list.push((name, args));
        }
    }
    let report = |name: &str| format!("examples/build/name-collision/{name}");
    let more: [(&'static str, Vec<String>); 9] = [
        (
            "why NAME",
            vec!["why".into(), elf("interrupts"), "malloc".into()],
        ),
        ("explain", vec!["explain".into()]),
        ("explain RESULT", vec!["explain".into(), "OK".into()]),
        (
            "tasks REPORT",
            vec![
                "tasks".into(),
                elf("task-stacks"),
                build("task-stacks/firmware.json"),
            ],
        ),
        (
            "verify",
            vec![
                "verify".into(),
                report("normal.elf"),
                report("normal.json"),
                "--target".into(),
                "process".into(),
            ],
        ),
        (
            "compare REPORTS",
            vec![
                "compare".into(),
                report("normal.json"),
                report("reversed.json"),
            ],
        ),
        (
            "compare BUILDS",
            vec!["compare".into(), build("heap"), build("task-stacks")],
        ),
        (
            "compare --for-savings",
            vec![
                "compare".into(),
                build("heap"),
                build("task-stacks"),
                "--for-savings".into(),
            ],
        ),
        (
            "crash",
            vec![
                "crash".into(),
                elf("crash"),
                "tests/data/crash-log.txt".into(),
            ],
        ),
    ];
    list.extend(more);
    let accepted = ["--accept", "tests/data/accepted.txt"].map(str::to_owned);
    let mut args = vec!["check".to_owned(), elf("heap")];
    args.extend(accepted);
    list.push(("check", args));
    list.push(("inspect", vec!["inspect".into(), report("normal.elf")]));
    list.push((
        "map",
        vec!["map".into(), "tests/data/too-big.map.txt".into()],
    ));
    // A breakpoint for the debugger in the reset handler
    let code = common::halves(&[0xbeab, 0x4770]);
    let symbols = [common::func("Reset_Handler", 0, 4)];
    let stops = common::with_processor(common::elf(&code, &symbols), 13, b'M');
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("format-stops.elf");
    std::fs::write(&path, stops).unwrap();
    let path = path.to_str().unwrap().to_owned();
    list.push(("startup", vec!["startup".into(), path]));
    list
}

/// The names and types of all fields below `value`.
fn shape(value: &Value, path: &str, out: &mut BTreeMap<String, BTreeSet<&'static str>>) {
    let kind = match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Int(_) | Value::Float(_) => "number",
        Value::Str(_) => "text",
        Value::Array(_) => "list",
        Value::Object(_) => "object",
    };
    // A tree has the same fields on every level.
    let mut path = path.to_owned();
    while path.contains(".children[].children") {
        path = path.replace(".children[].children", ".children");
    }
    out.entry(path.clone()).or_default().insert(kind);
    for item in value.as_array().into_iter().flatten() {
        shape(item, &format!("{path}[]"), out);
    }
    for (name, item) in value.as_object().into_iter().flatten() {
        shape(item, &format!("{path}.{name}"), out);
    }
}

#[test]
fn the_json_output_keeps_its_format() {
    let mut now: BTreeMap<&str, BTreeMap<String, BTreeSet<&'static str>>> = BTreeMap::new();
    for (name, mut args) in commands() {
        args.push("--json".into());
        let text = match cli::run(&args) {
            Ok(outcome) => outcome.stdout,
            // Not every example has something for every command.
            Err(_) => continue,
        };
        let Ok(value) = json::parse(text.as_bytes()) else {
            assert!(
                !text.trim_start().starts_with(['{', '[']),
                "{args:?}: {text}"
            );
            continue;
        };
        let first = value.as_object().and_then(|members| members.first());
        let version = ("schema_version".to_owned(), Value::Int(SCHEMA_VERSION));
        assert_eq!(first, Some(&version), "{args:?}");
        assert_eq!(text.matches("\"schema_version\"").count(), 1, "{args:?}");
        shape(&value, "", now.entry(name).or_default());
    }
    let wanted: BTreeSet<&str> = commands().iter().map(|(name, _)| *name).collect();
    assert_eq!(now.keys().copied().collect::<BTreeSet<_>>(), wanted);

    let mut lines = vec![format!("schema_version {SCHEMA_VERSION}")];
    for (name, fields) in &now {
        for (path, kinds) in fields.iter().filter(|(path, _)| !path.is_empty()) {
            let kinds: Vec<&str> = kinds.iter().copied().collect();
            lines.push(format!("{name}: {} = {}", &path[1..], kinds.join(" or ")));
        }
    }
    let text = lines.join("\n") + "\n";
    if std::env::var_os("STACKCHECK_NEW_FORMAT").is_some() {
        std::fs::write(STORED, &text).unwrap();
    }
    let stored = std::fs::read_to_string(STORED).unwrap().replace('\r', "");
    let (old, new): (BTreeSet<&str>, BTreeSet<&str>) =
        (stored.lines().collect(), text.lines().collect());
    let gone: Vec<_> = old.difference(&new).collect();
    let added: Vec<_> = new.difference(&old).collect();
    assert!(
        gone.is_empty() && added.is_empty(),
        "The JSON output changed.\nGone: {gone:#?}\nNew: {added:#?}\n\
         If a field is gone or has another type, raise SCHEMA_VERSION in src/json.rs. Then store \
         the new format: set STACKCHECK_NEW_FORMAT=1 and run this test again."
    );
}
