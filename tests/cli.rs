//! Runs the real program on real GCC and Puncover output in `examples/build`.

use stackcheck::json::{self, Value};
use std::path::PathBuf;
use std::process::Command;

fn example(path: &str) -> String {
    format!("{}/examples/build/{path}", env!("CARGO_MANIFEST_DIR"))
}

fn run(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_stackcheck"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// Runs `verify --json` and returns the exit code and each target's status.
fn verify(build: &str, extra: &[&str]) -> (i32, Vec<(String, String)>) {
    let (elf, report) = (
        example(&format!("{build}.elf")),
        example(&format!("{build}.json")),
    );
    let mut args = vec!["verify", &elf, &report, "--json"];
    args.extend(extra);
    let (code, stdout, stderr) = run(&args);
    let value = json::parse(stdout.as_bytes()).unwrap_or_else(|e| panic!("{e}: {stderr}"));
    let text = |v: &Value, key| v.get(key).and_then(Value::as_str).unwrap().to_owned();
    let results = value.get("results").and_then(Value::as_array).unwrap();
    let results = results
        .iter()
        .map(|r| (text(r, "target"), text(r, "status")))
        .collect();
    (code, results)
}

fn pair(name: &str, status: &str) -> (String, String) {
    (name.into(), status.into())
}

fn temp(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    dir.join(format!("{}-{name}", std::process::id()))
}

#[test]
fn acceptance_test_from_the_project_guide() {
    // `process` must fail in both link orders; `sensor_task` must pass.
    let su = example("name-collision");
    for build in ["name-collision/normal", "name-collision/reversed"] {
        for extra in [&[][..], &["--su-dir", &su]] {
            let mut args = vec!["--target", "process"];
            args.extend(extra);
            assert_eq!(
                verify(build, &args),
                (1, vec![pair("process", "AMBIGUOUS")])
            );
            args[1] = "sensor_task";
            assert_eq!(verify(build, &args), (0, vec![pair("sensor_task", "OK")]));
        }
    }
}

#[test]
fn a_file_name_picks_the_right_process_or_refuses() {
    let su = example("name-collision");
    // normal reports telemetry.c, reversed reports sensor.c.
    for (build, target, code, status) in [
        ("normal", "telemetry.c:process", 0, "OK"),
        ("normal", "sensor.c:process", 1, "WRONG_FUNCTION"),
        ("reversed", "sensor.c:process", 1, "OVER_BUDGET"),
        ("reversed", "telemetry.c:process", 1, "WRONG_FUNCTION"),
    ] {
        let args = ["--target", target, "--su-dir", &su];
        assert_eq!(
            verify(&format!("name-collision/{build}"), &args),
            (code, vec![pair(target, status)])
        );
    }
}

#[test]
fn link_order_alone_flips_the_reported_number() {
    let read = |name: &str| {
        let path = example(&format!("name-collision/{name}.json"));
        let report = stackcheck::report::Report::read(&path, None).unwrap();
        report.entry("process").unwrap().total
    };
    assert_eq!((read("normal"), read("reversed")), (80, 240));
}

#[test]
fn su_files_expose_a_wrong_number_under_a_unique_name() {
    let build = "same-file-name/firmware";
    let only = ["--target", "a_task"];
    assert_eq!(verify(build, &only), (0, vec![pair("a_task", "OK")]));
    let su = example("same-file-name");
    let args = ["--target", "a_task", "--su-dir", &su];
    assert_eq!(
        verify(build, &args),
        (1, vec![pair("a_task", "AMBIGUOUS_FRAME")])
    );
}

#[test]
fn machine_code_exposes_a_dropped_callee() {
    let build = "dropped-callee/firmware";
    let only = ["--target", "a_task"];
    assert_eq!(verify(build, &only), (0, vec![pair("a_task", "OK")]));
    let su = example("dropped-callee");
    let args = ["--target", "a_task", "--su-dir", &su];
    assert_eq!(
        verify(build, &args),
        (1, vec![pair("a_task", "UNDERREPORTED")])
    );
}

#[test]
fn text_output_explains_the_ambiguity() {
    let elf = example("name-collision/normal.elf");
    let report = example("name-collision/normal.json");
    let (code, stdout, _) = run(&["verify", &elf, &report, "--target", "process"]);
    assert_eq!(code, 1);
    assert_eq!(
        stdout,
        "[AMBIGUOUS] process  0x800002C (sensor.c)  0x80000CC (telemetry.c)\n  \
         Reported 80 B | budget 128 B\n  \
         Multiple code addresses. Use a unique entry point and regenerate the report.\n\
         FAIL\n"
    );
}

#[test]
fn inspect_is_informational_and_succeeds() {
    let (code, stdout, _) = run(&["inspect", &example("name-collision/normal.elf")]);
    assert_eq!(code, 0);
    assert!(stdout.contains("Ambiguous names   1"), "{stdout}");
    assert!(stdout.contains("telemetry.c"), "{stdout}");
}

#[test]
fn compare_verifies_the_new_build_when_given_its_elf() {
    let old = example("name-collision/normal.json");
    let new = example("name-collision/reversed.json");
    let elf = example("name-collision/reversed.elf");
    let (code, stdout, _) = run(&["compare", &old, &new, "--elf", &elf, "--format", "markdown"]);
    assert_eq!(code, 1);
    let row = "| process | 80 B | 240 B | +160 B | 128 B | AMBIGUOUS |";
    assert!(stdout.contains(row), "{stdout}");
}

#[test]
fn a_stamp_detects_a_swapped_elf() {
    let (normal, reversed) = (
        example("name-collision/normal.elf"),
        example("name-collision/reversed.elf"),
    );
    let report = example("name-collision/normal.json");
    let path = temp("stamp.json");
    let stamp = path.to_str().unwrap();
    let args = ["stamp", &normal, &report, "--output", stamp];
    assert_eq!(run(&args).0, 0);
    assert_eq!(run(&args).0, 0, "a stamp may be refreshed");

    let check = |elf| {
        run(&[
            "verify",
            elf,
            &report,
            "--target",
            "sensor_task",
            "--stamp",
            stamp,
        ])
    };
    assert_eq!(check(&normal).0, 0);
    let (code, stdout, _) = check(&reversed);
    assert_eq!(code, 1);
    assert!(stdout.contains("[STALE_REPORT] The ELF"), "{stdout}");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn stamp_refuses_to_overwrite_other_files() {
    let elf = example("name-collision/normal.elf");
    let report = example("name-collision/normal.json");
    let path = temp("precious.txt");
    std::fs::write(&path, "keep me").unwrap();
    let (code, ..) = run(&["stamp", &elf, &report, "--output", path.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn bad_input_exits_with_code_two_and_a_message() {
    let elf = example("name-collision/normal.elf");
    let report = example("name-collision/normal.json");
    let cases: &[&[&str]] = &[
        &[],
        &["frobnicate"],
        &["inspect"],
        &["inspect", "no-such-file.elf"],
        &["inspect", &report],
        &["verify", &elf],
        &["verify", &elf, &elf],
        &["verify", &elf, &report, "--tag", "nope"],
        &["verify", &elf, &report, "--target"],
        &["verify", &elf, &report, "--tarqet", "x"],
        &["verify", &elf, &report, "--tag", "a", "--tag", "b"],
        &["verify", &elf, &report, "--json", "--format", "text"],
        &["verify", &elf, &report, "--su-dir", "no-such-dir"],
        &["compare", &report, &report, "--max-growth", "-1"],
        &["compare", &report, &report, "--su-dir", "x"],
        &["compare", &report, &report, "--strict"],
        &["inspect", &elf, "--strict"],
        &["stamp", &elf, &report],
    ];
    for args in cases {
        let (code, stdout, stderr) = run(args);
        assert_eq!(code, 2, "{args:?}");
        assert!(stdout.is_empty() && !stderr.is_empty(), "{args:?}");
    }
    assert_eq!(run(&["--help"]).0, 0);
    assert_eq!(run(&["--version"]).0, 0);
}
