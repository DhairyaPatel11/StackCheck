//! Slower checks that need outside tools. Run them with
//! `cargo test --test external -- --ignored`.

use stackcheck::puncover::{
    collector::{Collector, Symbol},
    estimate::ESTIMATED,
    tools::GccTools,
    Mode,
};
use stackcheck::verify::{verify, Status};
use stackcheck::{digest::sha256, elf::Elf, report::Report, su::StackUsage};
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../examples/generate.rs"]
mod generate;

/// Compiles the examples now, with whatever GCC and Puncover are installed.
#[test]
#[ignore = "needs ARM GCC and Puncover; see examples/generate.rs"]
fn real_toolchain() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("toolchain");
    generate::generate(&dir).unwrap();
    let load = |scenario: &str, build: &str| {
        let path = |extension| {
            let file = dir.join(scenario).join(format!("{build}.{extension}"));
            file.to_str().unwrap().to_owned()
        };
        (
            Elf::read(&path("elf")).unwrap(),
            Report::read(&path("json"), None).unwrap(),
            StackUsage::read_dir(dir.join(scenario).to_str().unwrap()).unwrap(),
        )
    };
    let status = |scenario: &str, build: &str, target: &str| {
        let (elf, report, usage) = load(scenario, build);
        let findings = verify(&elf, &report, &[], Some(&usage), false).unwrap();
        let finding = findings.iter().find(|f| f.target == target).unwrap();
        (finding.status(), finding.reported.unwrap())
    };
    let (normal, low) = status("name-collision", "normal", "process");
    let (reversed, high) = status("name-collision", "reversed", "process");
    assert_eq!((normal, reversed), (Status::Ambiguous, Status::Ambiguous));
    assert!(
        low <= 128 && high > 128,
        "order flips the budget: {low}, {high}"
    );
    for build in ["normal", "reversed"] {
        assert_eq!(status("name-collision", build, "sensor_task").0, Status::Ok);
    }
    // Which copy of util.c Puncover picks depends on directory order.
    assert_ne!(status("same-file-name", "firmware", "a_task").0, Status::Ok);
    // Whether Puncover finds the size of the optimised copy (200 B and more)
    // depends on the compiler. StackCheck must be right in both cases.
    let (dropped, bytes) = status("dropped-callee", "firmware", "a_task");
    let expected = if bytes < 200 {
        Status::Underreported
    } else {
        Status::OverBudget
    };
    assert_eq!(dropped, expected, "Puncover reported {bytes} B");
}

/// Pinned public firmware: (URL, SHA-256, symbols, names, ambiguous names).
const CORPUS: [(&str, &str, usize, usize, usize); 3] = [
    (
        "https://raw.githubusercontent.com/MOSAIC-LoPoW/nordic-nb-iot/0c877c1277ae14af1c18c14635621cec0a53e15f/serial_lte_modem/build/zephyr/zephyr.elf",
        "25eab836d8409ac71f6744a5dfbf38a4c21e34b69b73ea4311d101eac594e890",
        670, 663, 4,
    ),
    (
        "https://raw.githubusercontent.com/pyocd/pyOCD/3d2ccfc7d005b37b4b3bfce7ebbfc7425d57449d/src/gdb_test_program/gdb_test.elf",
        "00c22ff85cc9cb408b734de63e9ebbfe0b0cad00aea8eef6a62006e22eb2bb48",
        6, 6, 0,
    ),
    (
        "https://raw.githubusercontent.com/probe-rs/probe-rs/4dd8f6251a5f6e794c7059f56612797573469a3f/probe-rs-debug/tests/debug-unwind-tests/stm32f303_gcc-13.3.1/firmware.elf",
        "1600c9de9c836a491cad6c719e373eabf3b567ad989e6e0544dc8f96ad54505f",
        5, 5, 0,
    ),
];

fn fetch(url: &str, digest: &str) -> Vec<u8> {
    let cached = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{digest}.elf"));
    if let Ok(data) = std::fs::read(&cached) {
        if sha256(&data) == digest {
            return data;
        }
    }
    let output = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location", url])
        .output()
        .expect("curl is needed to download the corpus");
    assert!(output.status.success(), "{url}: {output:?}");
    assert_eq!(sha256(&output.stdout), digest, "{url} changed");
    std::fs::write(cached, &output.stdout).unwrap();
    output.stdout
}

#[test]
#[ignore = "downloads three public firmware files"]
fn public_firmware() {
    std::thread::scope(|scope| {
        for (url, digest, symbols, names, ambiguous) in CORPUS {
            scope.spawn(move || {
                let elf = Elf::parse(fetch(url, digest)).unwrap();
                let found = (
                    elf.functions.len(),
                    elf.distinct_names(),
                    elf.ambiguous_names().len(),
                );
                assert_eq!(found, (symbols, names, ambiguous), "{url}");
            });
        }
    });
}

/// The port, in its normal mode, gets right what Puncover gets wrong here.
#[test]
#[ignore = "needs ARM GCC and Puncover; see examples/generate.rs"]
fn puncover_rs_on_the_examples() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("port");
    generate::generate(&dir).unwrap();
    let analyse = |scenario: &str, build: &str, requests: &[&str]| -> Vec<(Status, u64)> {
        let folder = dir.join(scenario);
        let elf = folder.join(format!("{build}.elf"));
        let output = folder.join(format!("{build}-port"));
        let _ = std::fs::remove_file(output.with_extension("json"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_puncover-rs"));
        command
            .arg(&elf)
            .args(["--generate-report", "--non-interactive"]);
        command.arg("--build-dir").arg(&folder);
        command.arg("--report-filename").arg(&output);
        if let Ok(prefix) = std::env::var("STACKCHECK_GCC_PREFIX") {
            command.args(["--gcc-tools-base", &prefix]);
        }
        for request in requests {
            command.args(["--report-max-static-stack-usage", request]);
        }
        let result = command.output().unwrap();
        assert!(result.status.success(), "{result:?}");
        let report = output.with_extension("json");
        let elf = Elf::read(elf.to_str().unwrap()).unwrap();
        let report = Report::read(report.to_str().unwrap(), None).unwrap();
        let usage = StackUsage::read_dir(folder.to_str().unwrap()).unwrap();
        verify(&elf, &report, &[], Some(&usage), false)
            .unwrap()
            .iter()
            .map(|f| (f.status(), f.reported.unwrap()))
            .collect()
    };
    for build in ["normal", "reversed"] {
        let found = analyse("name-collision", build, &["process", "telemetry.c:process"]);
        assert_eq!(found[0].0, Status::Ok);
        assert!(found[0].1 > 128 && found[1].1 <= 128, "{build}: {found:?}");
    }
    let found = analyse("same-file-name", "firmware", &["a_task", "b_task"]);
    assert_eq!((found[0].0, found[1].0), (Status::Ok, Status::Ok));
    assert!(found[0].1 > 200 && found[1].1 < 100, "{found:?}");
    let found = analyse("dropped-callee", "firmware", &["a_task", "work"]);
    assert_eq!((found[0].0, found[1].0), (Status::Ok, Status::Ok));
    assert!(found[0].1 > 200 && found[1].1 > 200, "{found:?}");
}

/// `work` for `work.constprop.0`
fn original(symbol: &Symbol) -> &str {
    symbol.name.split('.').next().unwrap()
}

/// Estimates of functions whose size GCC knows must never be lower.
#[test]
#[ignore = "needs ARM GCC"]
fn estimates_are_never_below_the_compiler() {
    const M4F: &str = "-mthumb -mcpu=cortex-m4 -mfloat-abi=hard -mfpu=fpv4-sp-d16";
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/frames/frames.c");
    let check = |index: usize, processor: &str, level: &str| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("frames{index}{level}"));
        std::fs::create_dir_all(&dir).unwrap();
        let elf = dir.join("frames.elf");
        let mut gcc = Command::new(format!("{prefix}gcc"));
        gcc.args(processor.split(' ')).arg(level);
        gcc.args(["-g", "-fstack-usage", "-fno-builtin", "-Wl,-emain"]);
        // Many installations have no libraries for ARM instructions.
        let library = !processor.contains("-marm");
        gcc.args(if library {
            &["-nostartfiles"][..]
        } else {
            &["-nostdlib", "-Wl,--unresolved-symbols=ignore-all"]
        });
        gcc.args([source, "-o", "frames.elf"]).current_dir(&dir);
        let output = gcc.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let c = Collector::build(
            &GccTools::new(&prefix),
            &elf,
            &dir,
            dir.to_str(),
            &[],
            Mode::Fixed,
        )
        .unwrap();
        let mut equal = 0;
        for id in c.functions() {
            let symbol = &c.symbols[id];
            if symbol.stack_qualifiers == ESTIMATED {
                continue;
            }
            let Some(known) = symbol.stack_size else {
                continue;
            };
            let Some(found) = c.estimate(id).map(|e| e.size) else {
                continue;
            };
            let known = symbol.su_size.unwrap_or(known);
            let place = format!("{} {processor} {level}: {found} {known}", symbol.name);
            assert!(found >= known, "{place}");
            // Only these save arguments, which GCC does not count.
            assert!(
                found == known || ["variadic", "split"].contains(&original(symbol)),
                "{place}"
            );
            equal += usize::from(found == known);
        }
        for (function, saved) in [("variadic", 16), ("split", 8), ("small", 0), ("leaf", 0)] {
            let copies = c.functions().into_iter().map(|id| &c.symbols[id]);
            for symbol in copies.filter(|s| original(s) == function) {
                let added = symbol
                    .su_size
                    .map_or(0, |su| symbol.stack_size.unwrap() - su);
                // An optimised copy may have fewer arguments left to save.
                let copy = symbol.name != function && added < saved;
                let place = format!("{} {processor} {level}", symbol.name);
                assert!(added == saved || copy, "{place}: {added}");
            }
        }
        assert!(
            level == "-O0" || equal >= 14,
            "{processor} {level}: {equal}"
        );
        for name in ["memcpy", "memset"].iter().filter(|_| library) {
            let symbol = &c.symbols[c.named(name).unwrap()];
            assert_eq!(symbol.stack_qualifiers, ESTIMATED, "{name} {processor}");
        }
    };
    let processors = [
        "-mthumb -mcpu=cortex-m0",
        "-mthumb -mcpu=cortex-m4",
        M4F,
        "-marm -mcpu=arm7tdmi",
    ];
    std::thread::scope(|scope| {
        for (index, processor) in processors.into_iter().enumerate() {
            let check = &check;
            scope.spawn(move || ["-O0", "-Os", "-O2", "-O3"].map(|l| check(index, processor, l)));
        }
    });
}
