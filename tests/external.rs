//! Slower checks that need outside tools. Run them with
//! `cargo test --test external -- --ignored`.

use stackcheck::puncover::{
    advice,
    collector::{Collector, Symbol},
    estimate::ESTIMATED,
    tools::GccTools,
    Mode,
};
use stackcheck::tasks::find;
use stackcheck::verify::{verify, Issue, Status};
use stackcheck::{
    deepest, digest::sha256, elf::Elf, heap, interrupts, lines, pointers, pointers::Given,
    report::Report, startup, su::StackUsage,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../examples/generate.rs"]
mod generate;
#[path = "../examples/judge.rs"]
mod judge;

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

/// Handlers of `examples/interrupts` say in their name what is wrong with them.
#[test]
#[ignore = "needs ARM GCC"]
fn interrupts_are_right_or_reported() {
    let check = |processor: &str, level: &str, suffix: usize| {
        let folder = format!("interrupts{suffix}{level}/firmware.elf");
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(folder);
        let mut options: Vec<&str> = processor.split(' ').collect();
        options.push(level);
        generate::single("interrupts", &path, &options).unwrap();
        let elf = Elf::read(path.to_str().unwrap()).unwrap();
        // With and without the number of priority bits.
        let bits = processor.contains("m33").then_some(4);
        let given = interrupts::Options {
            priority_bits: bits,
            ..Default::default()
        };
        let found = interrupts::check(&elf, None, &given).unwrap();
        assert_eq!(found.rows.len(), 19, "{processor} {level}: {found:?}");
        let small = processor.contains("m0");
        for row in &found.rows {
            let expected = match row.handler.split('_').next().unwrap() {
                "task" => Status::NotFromIsr,
                "risky" => Status::RiskyInIsr,
                "unused" => Status::MissingHandler,
                "urgent" if !small => Status::PriorityTooHigh,
                "unknown" if !small => Status::UnknownPriority,
                _ => Status::Ok,
            };
            assert_eq!(row.status(), expected, "{processor} {level}: {row:?}");
        }
        let variables = 4 + 4 * 64;
        assert_eq!(found.stack.size, Some(4096 - variables));
        let status = found.stack.issues.first().map(|i| i.status);
        assert_eq!(status, None, "{processor} {level}: {:?}", found.stack);
    };
    let processors = [
        "-mcpu=cortex-m0",
        "-mcpu=cortex-m3",
        "-mcpu=cortex-m4 -mfloat-abi=hard -mfpu=fpv4-sp-d16",
        "-mcpu=cortex-m7",
        "-mcpu=cortex-m33",
    ];
    for level in ["-O0", "-Og", "-Os", "-O2", "-O3"] {
        std::thread::scope(|scope| {
            for (index, processor) in processors.iter().enumerate() {
                scope.spawn(move || check(processor, level, index));
            }
        });
    }
}

/// Callers and targets in `examples/pointers` say in their name what must be
/// found.
#[test]
#[ignore = "needs ARM GCC"]
fn pointers_are_right_or_open() {
    let check = |processor: &str, level: &str, suffix: usize| {
        let place = format!("{processor} {level}");
        let folder = format!("pointers{suffix}{level}/firmware.elf");
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(folder);
        let mut options: Vec<&str> = processor.split(' ').collect();
        options.push(level);
        generate::single("pointers", &path, &options).unwrap();
        let elf = Elf::read(path.to_str().unwrap()).unwrap();
        let found = pointers::list(&elf, None, &[]).unwrap();
        let mut seen = std::collections::BTreeMap::new();
        for call in &found.calls {
            let expected = match call.caller.split('_').next().unwrap() {
                "all" => "KNOWN",
                "some" => "PARTLY",
                "open" => "OPEN",
                // The compiler moved the call into its caller.
                _ => continue,
            };
            assert_eq!(call.code(), expected, "{place}: {call:?}");
            let wrong = call.targets.iter().find(|t| !t.name.starts_with("yes_"));
            assert_eq!(wrong, None, "{place}: {call:?}");
            let names: Vec<&str> = call.targets.iter().map(|t| t.name.as_str()).collect();
            seen.insert(call.caller.clone(), names.len());
        }
        for (caller, targets) in [
            ("all_table_index", 3),
            ("all_driver", 2),
            ("all_device", 1),
            ("all_given", 2),
            ("some_registered", 1),
            ("some_initial", 1),
            ("some_handle", 1),
            ("open_hidden", 0),
            ("all_events_handler", 2),
        ] {
            assert_eq!(seen.get(caller), Some(&targets), "{place}: {caller}");
        }
        // -O3 turns the search into three direct calls.
        let search = seen.get("all_table_search").copied();
        assert!(
            search == Some(3) || level == "-O3" && search.is_none(),
            "{place}"
        );
    };
    let processors = [
        "-mcpu=cortex-m0",
        "-mcpu=cortex-m3",
        "-mcpu=cortex-m4 -mfloat-abi=hard -mfpu=fpv4-sp-d16",
        "-mcpu=cortex-m7",
        "-mcpu=cortex-m33",
    ];
    for level in ["-O0", "-Og", "-Os", "-O2", "-O3"] {
        std::thread::scope(|scope| {
            for (index, processor) in processors.iter().enumerate() {
                scope.spawn(move || check(processor, level, index));
            }
        });
    }
}

/// Tasks of `examples/task-stacks/tricky.c`. The others there depend on values
/// that only exist while the program runs.
const TRICKY: [(&str, u64); 12] = [
    ("plain", 100),
    ("in_switch_a", 101),
    ("in_switch_b", 102),
    ("in_switch_c", 103),
    ("in_switch_d", 104),
    ("after_switch", 105),
    ("large", 0x4321),
    ("two_layers", 106),
    ("in_loop", 109),
    // The compiler knows the only entry of this table.
    ("in_table", 77),
    ("at_end", 110),
    ("last", 111),
];

/// Every task must be found with the right stack, or reported as unreadable.
#[test]
#[ignore = "needs ARM GCC"]
fn tasks_are_right_or_reported() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/task-stacks");
    let check = |index: usize, processor: &str, level: &str| {
        let place = format!("{processor} {level}");
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("tasks{index}{level}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut gcc = Command::new(format!("{prefix}gcc"));
        gcc.arg("-mthumb").args(processor.split(' ')).arg(level);
        gcc.args(["-ffreestanding", "-nostdlib", "-Wl,-eReset_Handler"]);
        gcc.args(["tricky.c", "rtos.c"].map(|f| source.join(f)));
        // Cortex-M0 reads jump tables with a helper from this library.
        gcc.args(processor.contains("m0").then_some("-lgcc"));
        gcc.args(["-o", "tricky.elf"]).current_dir(&dir);
        let output = gcc.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let elf = Elf::read(dir.join("tricky.elf").to_str().unwrap()).unwrap();
        let tasks = find(&elf, &[]).unwrap();
        for task in &tasks.found {
            let known = TRICKY.iter().find(|(name, _)| *name == task.entry);
            assert_eq!(
                known.map(|k| k.1 * 4),
                Some(task.stack),
                "{place}: {task:?}"
            );
        }
        // A size, an entry and attributes that are only known at run time
        assert!(tasks.unresolved.len() >= 4, "{place}: {tasks:?}");
        let found = tasks.found.len();
        // GCC joins equal calls at -Os, and stores arguments at -O0.
        let expected = match (level, processor) {
            ("-O0", _) => 10,
            ("-Os", "-mcpu=cortex-m0") => 1,
            ("-Os", _) => 9,
            _ => TRICKY.len(),
        };
        assert!(found >= expected, "{place}: {found} {:?}", tasks.unresolved);
    };
    let processors = [
        "-mcpu=cortex-m0",
        "-mcpu=cortex-m4",
        "-mcpu=cortex-m4 -mfloat-abi=hard -mfpu=fpv4-sp-d16",
        "-mcpu=cortex-m33",
    ];
    std::thread::scope(|scope| {
        for (index, processor) in processors.into_iter().enumerate() {
            let check = &check;
            scope.spawn(move || ["-O0", "-Os", "-O2", "-O3"].map(|l| check(index, processor, l)));
        }
    });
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
                if symbols < 100 {
                    assert!(find(&elf, &[]).is_err(), "{url} has no RTOS");
                    return;
                }
                let tasks = find(&elf, &[]).unwrap();
                let sizes = tasks.found.iter().map(|t| (t.entry.as_str(), t.stack));
                // The same numbers as the CONFIG_..._STACK_SIZE symbols
                let expected = [
                    ("bg_thread_main", 4096),
                    ("gps_thread_fn", 1024),
                    ("idle", 320),
                    ("log_process_thread_func", 768),
                    ("socket_thread_fn", 1024),
                    ("z_work_q_main", 8192),
                ];
                assert_eq!(sizes.collect::<Vec<_>>(), expected);
                assert_eq!(tasks.unresolved, []);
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

/// Known waste, and next to each piece the same thing done well.
const WASTEFUL: &str = r#"
#include <stdio.h>
#include <math.h>
volatile int out;
volatile float in;
int table[64] = {1, 2, 3};
const int fine[64] = {1, 2, 3};
char buffer[4096];
char small[64];
__attribute__((used)) int unused(int x) { return x * 7 + out; }
int by_pointer(int x) { return x * 9 - out; }
int (*volatile pointer)(int) = by_pointer;
__attribute__((noinline)) int copy_a(int x) { out = x; out = x * 3; out = x * 5; out = x * 11; return x + 5; }
__attribute__((noinline, noclone)) int copy_b(int x) { out = x; out = x * 3; out = x * 5; out = x * 11; return x + 5; }
__attribute__((noinline)) void frame(void) { volatile char big[600]; big[out] = 1; out = big[2]; }
__attribute__((noinline)) float slow(float x) { return x * 1.1; }
__attribute__((noinline)) float fast(float x) { return x * 1.1f; }
void _exit(int c) { for (;;) ; }
int main(void) {
    in = slow(in) + fast(in);
    out = table[out] + fine[out] + buffer[out] + small[out] + pointer(2) + copy_a(1) + copy_b(1);
    buffer[out] = small[out] = 1;
    frame();
    return 0;
}
"#;

#[test]
#[ignore = "needs ARM GCC"]
fn advice_and_sizes_on_real_code() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("advice");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("waste.c"), WASTEFUL).unwrap();
    let build = |level: &str| {
        let gcc = Command::new(format!("{prefix}gcc"))
            .args([
                "-mthumb",
                "-mcpu=cortex-m4",
                "-mfpu=fpv4-sp-d16",
                "-mfloat-abi=hard",
            ])
            .args([
                level,
                "-g",
                "-fstack-usage",
                "-ffunction-sections",
                "-fno-ipa-icf",
            ])
            .args(["--specs=nosys.specs", "waste.c", "-o", "waste.elf"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(gcc.status.success(), "{gcc:?}");
        let path = dir.join("waste.elf");
        let tools = GccTools::new(&prefix);
        let su = dir.to_str();
        Collector::build(&tools, &path, &dir, su, &[], Mode::Fixed).unwrap()
    };
    let collector = build("-Os");
    let leads = advice::find(&collector).leads;
    let named = |rule: &str| -> Vec<&str> {
        let found = leads.iter().filter(|l| l.rule == rule);
        let ids = found.flat_map(|l| &l.symbols);
        ids.map(|id| collector.symbols[*id].name.as_str()).collect()
    };
    assert_eq!(named("maybe-const"), ["table"]);
    assert_eq!(named("large-buffer"), ["buffer"]);
    assert_eq!(named("large-frame"), ["frame"]);
    let double = named("double-arithmetic");
    assert!(
        double.contains(&"slow") && !double.contains(&"fast"),
        "{double:?}"
    );
    let copies = named("identical-code");
    assert!(
        copies.contains(&"copy_a") && copies.contains(&"copy_b"),
        "{copies:?}"
    );
    let unused = named("maybe-unused");
    assert!(unused.contains(&"unused"), "{unused:?}");
    for used in ["by_pointer", "main", "fast", "_start", "__aeabi_dsub"] {
        assert!(!unused.contains(&used), "{unused:?}");
    }
    assert!(named("not-optimised").is_empty());
    let has = |c: &Collector, rule| advice::find(c).leads.iter().any(|l| l.rule == rule);
    assert!(!has(&collector, "not-optimised"));

    // Without GCC's tools, the same functions, sizes and calls are found.
    let path = dir.join("waste.elf");
    let usage = stackcheck::su::StackUsage::read_dir(dir.to_str().unwrap()).unwrap();
    let elf = Elf::read(path.to_str().unwrap()).unwrap();
    let plain = Collector::from_elf(elf, Some(usage)).unwrap();
    let mut compared = 0;
    for symbol in collector.symbols.iter().filter(|s| s.is_function()) {
        let Some(other) = plain.at_address(symbol.address) else {
            continue;
        };
        let other = &plain.symbols[other];
        // Unnamed code after a function counts in the disassembly only.
        if symbol.declared_size.is_none() || symbol.declared_size != symbol.size {
            continue;
        }
        let names = |c: &Collector, ids: &[usize]| {
            let names = ids.iter().map(|id| c.symbols[*id].address);
            names.collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(symbol.size, other.size, "{}", symbol.name);
        let calls = [
            names(&collector, &symbol.callees),
            names(&plain, &other.callees),
        ];
        assert_eq!(calls[0], calls[1], "{}", symbol.name);
        if symbol
            .raw_path
            .as_ref()
            .is_some_and(|p| p.ends_with("waste.c"))
        {
            assert_eq!(symbol.stack_size, other.stack_size, "{}", symbol.name);
            assert_eq!(other.path, "waste.c", "{}", symbol.name);
        }
        compared += 1;
    }
    assert!(compared > 50, "{compared}");

    // The same totals as GCC's own tool, or a little more for the gaps.
    let output = Command::new(format!("{prefix}size"))
        .arg(dir.join("waste.elf"))
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let numbers = text.lines().nth(1).unwrap().split_whitespace();
    let n: Vec<u64> = numbers.take(3).map(|n| n.parse().unwrap()).collect();
    let need = stackcheck::mcu::need(collector.memory.as_ref().unwrap());
    let close = |ours: u64, gcc: u64| ours >= gcc && ours <= gcc + 1024;
    assert!(close(need.flash, n[0] + n[1]), "{} {n:?}", need.flash);
    assert!(close(need.ram, n[1] + n[2]), "{} {n:?}", need.ram);

    assert!(has(&build("-O0"), "not-optimised"));
}

/// The linker says itself by how many bytes the firmware is too big.
#[test]
#[ignore = "needs ARM GCC"]
fn map_agrees_with_the_linker() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("map");
    std::fs::create_dir_all(&folder).unwrap();
    let script = std::fs::read_to_string("examples/interrupts/link.ld").unwrap();
    for (index, (flash, ram)) in [("128K", "4K"), ("256", "4K"), ("128K", "64"), ("256", "64")]
        .into_iter()
        .enumerate()
    {
        let small = script.replace("LENGTH = 128K", &format!("LENGTH = {flash}"));
        let small = small.replace("LENGTH = 4K", &format!("LENGTH = {ram}"));
        let path = |end: &str| folder.join(format!("{index}{end}"));
        std::fs::write(path(".ld"), small).unwrap();
        let output = std::process::Command::new(format!("{prefix}gcc"))
            .args(["-mcpu=cortex-m4", "-mthumb", "-Os", "-ffreestanding"])
            .args(["-nostdlib", "examples/interrupts/firmware.c", "-T"])
            .arg(path(".ld"))
            .arg(format!("-Wl,-Map={}", path(".map").display()))
            .arg("-o")
            .arg(path(".elf"))
            .output()
            .unwrap();
        let messages = String::from_utf8_lossy(&output.stderr).into_owned();
        let map = stackcheck::map::read(path(".map").to_str().unwrap()).unwrap();
        assert_eq!(map.fits(), output.status.success(), "{messages}");
        for region in map.regions.iter().filter(|r| r.excess() > 0) {
            let expected = format!("`{}' overflowed by {} byte", region.name, region.excess());
            assert!(messages.contains(&expected), "{expected}: {messages}");
        }
        assert_eq!(
            messages.matches("overflowed by").count(),
            index.count_ones() as usize
        );
    }
}

/// Tasks in `tests/data/ending_tasks.c` say in their name what must be found.
#[test]
#[ignore = "needs ARM GCC"]
fn tasks_that_can_return_are_found() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("ending");
    std::fs::create_dir_all(&folder).unwrap();
    for processor in ["cortex-m0", "cortex-m4"] {
        for level in ["-O0", "-Og", "-O1", "-Os", "-O2", "-O3"] {
            let path = folder.join(format!("{processor}{level}.elf"));
            let output = Command::new(format!("{prefix}gcc"))
                .args([&format!("-mcpu={processor}"), "-mthumb", level])
                .args(["-ffreestanding", "-nostdlib", "tests/data/ending_tasks.c"])
                .args(["-T", "examples/interrupts/link.ld", "-lgcc", "-o"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let elf = Elf::read(path.to_str().unwrap()).unwrap();
            let tasks = find(&elf, &[]).unwrap();
            let pointers = pointers::find(&elf, &[]).unwrap();
            let rows = stackcheck::tasks::calculate(&elf, &tasks, None, &pointers, false);
            assert_eq!(rows.len(), 18, "{processor} {level}: {rows:?}");
            for row in rows {
                let failed = row.issues.iter().any(|i| i.status == Status::TaskReturns);
                let noted = row.notes.iter().any(|n| n.contains("can return"));
                let expected = match row.entry.split('_').next().unwrap() {
                    "bad" => (true, false),
                    "ok" => (false, false),
                    _ => (false, true),
                };
                assert_eq!((failed, noted), expected, "{processor} {level}: {row:?}");
            }
        }
    }
}

/// The calls of `tests/data/recursion.c`, with the frames that GCC reports.
#[test]
#[ignore = "needs ARM GCC"]
fn recursion_is_counted_up_to_its_limit() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    for processor in ["cortex-m0", "cortex-m4"] {
        for level in ["-O0", "-Og", "-Os", "-O2"] {
            let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
            let folder = folder.join(format!("recursion-{processor}{level}"));
            std::fs::create_dir_all(&folder).unwrap();
            let path = folder.join("fw.elf");
            let output = Command::new(format!("{prefix}gcc"))
                .args([&format!("-mcpu={processor}"), "-mthumb", level])
                .args(["-ffreestanding", "-nostdlib", "-fstack-usage"])
                .args([
                    "tests/data/recursion.c",
                    "-T",
                    "examples/interrupts/link.ld",
                ])
                .arg("-o")
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let elf = Elf::read(path.to_str().unwrap()).unwrap();
            let usage = StackUsage::read_dir(folder.to_str().unwrap()).unwrap();
            let limits = [("direct", 4), ("even", 3), ("inner", 4), ("outer", 2)];
            let limits = limits.map(|(name, n)| Given::Recursion(name.to_owned(), n));
            let found = deepest::find(&elf, Some(&usage), &limits, 100).unwrap();
            assert_eq!(found.open, 0, "{found:?}");
            let row = |name: &str| found.rows.iter().find(|r| r.function == name).unwrap();
            let own = |name| row(name).own;
            let context = format!("{processor} {level}: {found:?}");
            let direct = 4 * own("direct") + own("leaf");
            assert_eq!(row("direct").bytes, direct, "{context}");
            let both = 3 * (own("even") + own("odd")) + own("leaf");
            assert_eq!(row("even").bytes, both, "{context}");
            assert_eq!(row("odd").bytes, both + own("odd"), "{context}");
            let circle = 4 * own("inner") + 2 * own("outer") + own("leaf");
            assert_eq!(row("outer").bytes, circle, "{context}");
            assert_eq!(
                row("main").bytes,
                own("main") + direct.max(both).max(circle),
                "{context}"
            );
        }
    }
}

/// Functions in `tests/data/waits.c` say in their name what must be found.
#[test]
#[ignore = "needs ARM GCC"]
fn loops_that_miss_a_change_are_found() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("waits");
    std::fs::create_dir_all(&folder).unwrap();
    for processor in ["cortex-m0", "cortex-m4"] {
        for level in ["-Og", "-O1", "-Os", "-O2", "-O3"] {
            for debug in ["-g", "-g0"] {
                let path = folder.join(format!("{processor}{level}{debug}.elf"));
                let output = std::process::Command::new(format!("{prefix}gcc"))
                    .args([&format!("-mcpu={processor}"), "-mthumb", level, debug])
                    .args(["-ffreestanding", "-nostdlib", "tests/data/waits.c"])
                    .args(["-T", "examples/interrupts/link.ld", "-o"])
                    .arg(&path)
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{output:?}");
                let elf = Elf::read(path.to_str().unwrap()).unwrap();
                let found = interrupts::check(&elf, None, &Default::default()).unwrap();
                let row = found.rows.iter().find(|r| r.handler == "TIM2").unwrap();
                let name = |text: &str| text.split(' ').next().unwrap().to_owned();
                let is = |i: &&Issue| i.status == Status::MissingVolatile;
                let failed: Vec<_> = row.issues.iter().filter(is).collect();
                let failed: Vec<String> = failed.iter().map(|i| name(&i.message)).collect();
                let noted: Vec<String> = row.notes.iter().map(|n| name(n)).collect();
                let context = format!("{processor} {level} {debug}: {failed:?}, {noted:?}");
                // At -Og, GCC reads the variable each time, and all of it works.
                if level == "-Og" {
                    assert!(failed.is_empty(), "{context}");
                    assert!(!noted.iter().any(|n| n.starts_with("bad_")), "{context}");
                    continue;
                }
                assert!(!failed.iter().any(|n| n.starts_with("ok_")), "{context}");
                for bad in ["not", "equal", "static", "body", "two", "bit"] {
                    let bad = format!("bad_{bad}");
                    let told = failed.contains(&bad) || debug == "-g0" && noted.contains(&bad);
                    assert!(told, "{bad} {context}");
                }
                if debug == "-g" {
                    assert!(!noted.iter().any(|n| n.starts_with("ok_")), "{context}");
                }
            }
        }
    }
}

/// Functions in `examples/dma` say in their name what must be found.
#[test]
#[ignore = "needs ARM GCC"]
fn buffers_are_right_or_unknown() {
    std::thread::scope(|scope| {
        for level in ["-O0", "-Og", "-Os", "-O2", "-O3"] {
            for (index, processor) in ["-mcpu=cortex-m4", "-mcpu=cortex-m3"].iter().enumerate() {
                scope.spawn(move || {
                    let place = format!("dma{index}{level}/firmware.elf");
                    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(place);
                    generate::single("dma", &path, &[processor, level]).unwrap();
                    let elf = Elf::read(path.to_str().unwrap()).unwrap();
                    let found = stackcheck::dma::check(&elf, Some("STM32F407VG"), &[]).unwrap();
                    assert_eq!(found.rows.len(), 21, "{processor} {level}: {found:?}");
                    for row in &found.rows {
                        let expected = match row.function.split('_').next().unwrap() {
                            "ok" => Status::Ok,
                            "bad" | "HAL" => Status::DmaUnreachable,
                            _ => Status::UnknownBuffer,
                        };
                        assert_eq!(row.status(), expected, "{processor} {level}: {row:?}");
                    }
                });
            }
        }
    });
}

/// Semihosting from GCC's own library, and written by hand.
#[test]
#[ignore = "needs ARM GCC"]
fn semihosting_is_found() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let (with, without) = ("--specs=rdimon.specs", "--specs=nosys.specs");
    // Options, library, whether it is a mistake, whether there is a note
    let cases: [(&str, &str, bool, bool); 9] = [
        ("INIT PRINT", with, true, false),
        ("PRINT", with, true, false),
        ("NOTHING", with, false, false),
        ("INIT CHECKED", with, true, false),
        ("INIT HANDLER", with, false, true),
        ("PRINT", without, false, false),
        ("DATA", without, false, false),
        ("INLINE", without, true, false),
        ("INLINE CHECKED", without, false, true),
    ];
    std::thread::scope(|scope| {
        for (processor, level) in [
            ("cortex-m0plus", "-Os"),
            ("cortex-m4", "-O0"),
            ("cortex-m4", "-O2"),
        ] {
            let prefix = &prefix;
            scope.spawn(move || {
                for (n, (options, library, wrong, noted)) in cases.iter().enumerate() {
                    let name = format!("semihosting-{processor}{level}-{n}.elf");
                    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
                    let output = Command::new(format!("{prefix}gcc"))
                        .args(["-mthumb", "-nostartfiles", "-Wl,--defsym=end=0x20002000"])
                        .args([&format!("-mcpu={processor}"), level, library])
                        .args(options.split(' ').map(|o| format!("-D{o}")))
                        .arg("-T")
                        .arg(root.join("examples/interrupts/link.ld"))
                        .arg(root.join("tests/data/semihosting.c"))
                        .arg("-o")
                        .arg(&path)
                        .output()
                        .unwrap();
                    assert!(output.status.success(), "{output:?}");
                    let elf = Elf::read(path.to_str().unwrap()).unwrap();
                    let calls = pointers::find(&elf, &[]).unwrap();
                    let found = startup::check(&elf, &calls, &[]).unwrap();
                    let is = (!found.passed(), !found.notes.is_empty());
                    assert_eq!(
                        is,
                        (*wrong, *noted),
                        "{processor} {level} {options}: {found:?}"
                    );
                }
            });
        }
    });
}

/// The compiler works out what is needed; one heap is just large enough.
#[test]
#[ignore = "needs ARM GCC"]
fn the_heap_is_added_up() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let build = |processor: &str, level: &str, size: u32| {
        let name = format!("heap-{processor}{level}-{size}.elf");
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let output = Command::new(format!("{prefix}gcc"))
            .args(["-mthumb", "-ffreestanding", "-nostdlib", "-fno-lto"])
            .args([
                &format!("-mcpu={processor}"),
                level,
                &format!("-DHEAP={size}"),
            ])
            .arg("-T")
            .arg(root.join("examples/dma/link.ld"))
            .arg(root.join("examples/heap/firmware.c"))
            .args(["-lgcc", "-o"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let elf = Elf::read(path.to_str().unwrap()).unwrap();
        let mut places = elf.variables.iter();
        let (at, _) = places.find(|(_, (_, name))| name == "expected").unwrap();
        let expected = elf.word(*at).unwrap();
        (heap::check(&elf, &[]).unwrap().unwrap(), expected)
    };
    std::thread::scope(|scope| {
        for processor in ["cortex-m0plus", "cortex-m4"] {
            for level in ["-O0", "-Og", "-Os", "-O2", "-O3"] {
                scope.spawn(move || {
                    let (found, expected) = build(processor, level, 16384);
                    let text = format!("{processor} {level}: {found:?}");
                    assert_eq!(found.needs, expected, "{text}");
                    assert!(found.passed(), "{text}");
                    // Whether 3000 B more are needed depends on the device.
                    assert!(found.notes[0].contains("pvPortMalloc in main"), "{text}");
                    assert!(build(processor, level, expected + 8).0.passed(), "{text}");
                    let (small, _) = build(processor, level, expected);
                    assert_eq!(small.issues[0].status, Status::HeapTooSmall, "{text}");
                });
            }
        }
    });
}

/// File and line of every instruction, as `addr2line` gives them.
#[test]
#[ignore = "needs ARM GCC"]
fn lines_are_those_of_addr2line() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    for (name, option) in [
        ("crash", "-gdwarf-2"),
        ("crash", "-gdwarf-4"),
        ("crash", "-gdwarf-5"),
    ] {
        let folder = format!("lines{option}/firmware.elf");
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(folder);
        let options = ["-mcpu=cortex-m4", "-O2", option];
        generate::single(name, &path, &options).unwrap();
        let elf = Elf::read(path.to_str().unwrap()).unwrap();
        let places = elf
            .functions
            .iter()
            .flat_map(|f| (f.address..f.address + f.size).step_by(2));
        let mut places: Vec<u32> = places.filter(|a| elf.is_code(*a)).collect();
        places.sort_unstable();
        places.dedup();
        assert!(places.len() > 50);
        let output = Command::new(format!("{prefix}addr2line"))
            .arg("-e")
            .arg(&path)
            .args(places.iter().map(|a| format!("0x{a:x}")))
            .output()
            .unwrap();
        let expected = String::from_utf8(output.stdout).unwrap();
        let found = lines::find(&elf, &places);
        assert_eq!(expected.lines().count(), found.len());
        for (expected, found) in expected.lines().zip(found) {
            let expected = expected.split(" (").next().unwrap();
            let expected = expected.rsplit(['/', '\\']).next().unwrap();
            let found = found.map_or("??:0".into(), |l| l.to_string());
            let found = found.rsplit(['/', '\\']).next().unwrap().to_owned();
            assert_eq!(found, expected.replace(":?", ":0"), "{option}");
        }
    }
}

/// Start values that the linker script leaves in RAM, and the size of the
/// `.bin` file, which `objcopy` makes.
#[test]
#[ignore = "needs ARM GCC"]
fn contents_outside_the_flash_are_found() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("stored");
    std::fs::create_dir_all(&folder).unwrap();
    let source = "int table[100] = {1, 2, 3}; volatile int out;\n\
        __attribute__((section(\".fast\"))) int fast[64] = {7};\n\
        __attribute__((section(\".uicr\"), used)) const int uicr[2] = {1, 2};\n\
        void Reset_Handler(void) { out = table[1] + fast[2]; for (;;); }\n\
        __attribute__((section(\".vectors\"), used)) void *const vectors[4] = {\n\
        (void *)0x20001000, Reset_Handler, Reset_Handler, Reset_Handler};\n";
    std::fs::write(folder.join("a.c"), source).unwrap();
    let discard = "/DISCARD/ : { *(.uicr) }";
    for (name, kind, place, more) in [
        ("good", "", "AT > F", discard),
        ("stray", "", "", discard),
        ("noload", "(NOLOAD)", "", discard),
        ("uicr", "", "AT > F", ".uicr : { *(.uicr) } > U"),
    ] {
        let script = format!(
            "ENTRY(Reset_Handler)\nMEMORY {{\nF (rx) : ORIGIN = 0x08000000, LENGTH = 128K\n\
             R (rwx) : ORIGIN = 0x20000000, LENGTH = 16K\n\
             D (rwx) : ORIGIN = 0x24000000, LENGTH = 16K\n\
             U (r) : ORIGIN = 0x10001000, LENGTH = 1K }}\n\
             SECTIONS {{ .text : {{ KEEP(*(.vectors)) *(.text*) *(.rodata*) }} > F\n\
             .data : {{ *(.data*) }} > R AT > F\n .fast {kind} : {{ *(.fast) }} > D {place}\n\
             .bss : {{ *(.bss*) }} > R\n {more} }}\n"
        );
        std::fs::write(folder.join(format!("{name}.ld")), script).unwrap();
        let run = |program: &str, options: &[&str]| {
            let mut command = Command::new(format!("{prefix}{program}"));
            let output = command.current_dir(&folder).args(options).output().unwrap();
            let errors = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{name}: {errors}");
        };
        let (firmware, bin) = (format!("{name}.elf"), format!("{name}.bin"));
        let options = [
            "-mthumb",
            "-mcpu=cortex-m4",
            "-Os",
            "-nostdlib",
            "a.c",
            "-T",
        ];
        run(
            "gcc",
            &[&options[..], &[&format!("{name}.ld"), "-o", &firmware]].concat(),
        );
        let elf = Elf::read(folder.join(&firmware).to_str().unwrap()).unwrap();
        let none = pointers::find(&elf, &[]).unwrap();
        let found = startup::check(&elf, &none, &[]).unwrap();
        run("objcopy", &["-O", "binary", &firmware, &bin]);
        let size = std::fs::metadata(folder.join(&bin)).unwrap().len();
        std::fs::remove_file(folder.join(&bin)).unwrap();
        let size = stackcheck::mcu::show(size);
        match name {
            "stray" => {
                assert_eq!(found.rows[0].function, ".fast");
                assert_eq!(found.rows[0].issues[0].status, Status::NotInFlash);
                assert!(
                    found.rows[0].issues[0].message.contains(&size),
                    "{size}: {found:?}"
                );
            }
            "uicr" => {
                assert!(found.passed(), "{found:?}");
                assert!(found.notes[0].contains(".uicr") && found.notes[0].contains(&size));
            }
            _ => assert_eq!(found, startup::Startup::default(), "{name}"),
        }
    }
}

/// `tests/start.cpp` with one mistake at a time.
#[test]
#[ignore = "needs ARM GCC"]
fn mistakes_of_the_startup_code_are_found() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("start");
    std::fs::create_dir_all(&folder).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/start.cpp");
    let (flash, top, moved) = (0x0800_0000u32, 0x2002_0000u32, 0x0800_4000u32);
    let words = "LONG(1) LONG(2) LONG(3) LONG(4)";
    let build = |name: &str, base: u32, top: u32, before: &str, option: &str| {
        let script = format!(
            "ENTRY(Reset_Handler)\nMEMORY {{ F (rx) : ORIGIN = {base}, LENGTH = 128K\n\
             R (rwx) : ORIGIN = 0x20000000, LENGTH = 128K }}\n_estack = {top};\n\
             SECTIONS {{ .text : {{ {before} KEEP(*(.vectors)) *(.text*) *(.rodata*) }} > F\n\
             .preinit_array : {{ __preinit_array_start = .; __preinit_array_end = .; }} > F\n\
             .init_array : {{ __init_array_start = .; KEEP(*(.init_array*)) \
             __init_array_end = .; }} > F\n\
             .data : {{ *(.data*) }} > R AT > F\n.bss : {{ *(.bss*) *(COMMON) }} > R }}\n"
        );
        let script_path = folder.join(format!("{name}.ld"));
        std::fs::write(&script_path, script).unwrap();
        ["-O0", "-Os", "-O2"].map(|level| {
            let firmware = folder.join(format!("{name}{level}.elf"));
            let mut command = Command::new(format!("{prefix}g++"));
            command.args([
                "-mthumb",
                "-mcpu=cortex-m4",
                "-mfpu=fpv4-sp-d16",
                "-mfloat-abi=hard",
            ]);
            command.args(["-fno-exceptions", "-fno-rtti", "-nostartfiles", level]);
            command
                .args(option.split_whitespace())
                .arg(&source)
                .arg("-T")
                .arg(&script_path);
            let output = command.arg("-o").arg(&firmware).output().unwrap();
            let errors = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{name}: {errors}");
            Elf::read(firmware.to_str().unwrap()).unwrap()
        })
    };
    let ok = Status::Ok;
    let cases = [
        ("good", flash, top, "", "", ok),
        ("no-fpu", flash, top, "", "-DNOFPU", Status::FpuOff),
        ("no-float", flash, top, "", "-DNOFPU -DNOFLOAT", ok),
        (
            "constructors",
            flash,
            top,
            "",
            "-DNOCTORS",
            Status::ConstructorsNotRun,
        ),
        (
            "no-thumb",
            flash,
            top,
            "",
            "-DNOTHUMB",
            Status::BadVectorTable,
        ),
        ("last-byte", flash, top - 1, "", "", Status::BadStackStart),
        ("last-word", flash, top - 4, "", "", Status::BadStackStart),
        ("misaligned", flash, top, words, "", Status::BadVectorTable),
        ("moved", moved, top, "", "-DVTOR=0x08004000", ok),
        ("moved-only", moved, top, "", "", ok),
        (
            "wrong-place",
            moved,
            top,
            "",
            "-DVTOR=0x08000000",
            Status::BadVectorTable,
        ),
    ];
    std::thread::scope(|scope| {
        for (name, base, top, before, option, expected) in cases {
            let build = &build;
            scope.spawn(move || {
                for elf in build(name, base, top, before, option) {
                    let none = pointers::find(&elf, &[]).unwrap();
                    let found = startup::check(&elf, &none, &[]).unwrap();
                    let status = found.rows.first().map_or(ok, |r| r.issues[0].status);
                    assert!(
                        status == expected && found.rows.len() < 2,
                        "{name}: {found:?}"
                    );
                    assert_eq!(
                        found.notes.len(),
                        usize::from(name == "moved-only"),
                        "{name}"
                    );
                }
            });
        }
    });
}

/// Results lead to the right line, also if GCC merged the functions.
#[test]
#[ignore = "needs ARM GCC"]
fn results_name_the_line() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("places");
    std::fs::create_dir_all(folder.join("build")).unwrap();
    let source = "void *volatile last;\n\
        __attribute__((noinline)) void *malloc(unsigned n) { return (void *)(n + (unsigned)last); }\n\
        static void remember(int n)\n\
        {\n\
        \x20   last = malloc(n); /* here */\n\
        }\n\
        void TIM2_IRQHandler(void)\n\
        {\n\
        \x20   last = 0;\n\
        \x20   remember(4);\n\
        }\n\
        void Reset_Handler(void) { for (;;); }\n\
        __attribute__((section(\".vectors\"), used)) void *const vectors[17] = {\n\
        (void *)0x20001000, Reset_Handler, Reset_Handler, Reset_Handler, [16] = TIM2_IRQHandler};\n";
    std::fs::write(folder.join("a.c"), source).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/interrupts/link.ld");
    for level in ["-O0", "-Og", "-Os", "-O2"] {
        let mut command = Command::new(format!("{prefix}gcc"));
        command.current_dir(folder.join("build"));
        command.args([
            "-g",
            "-mthumb",
            "-mcpu=cortex-m4",
            "-ffreestanding",
            "-nostdlib",
            level,
        ]);
        let output = command
            .arg("-T")
            .arg(&script)
            .args(["../a.c", "-o", "a.elf"])
            .output();
        let output = output.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // From the folder of the project, as a person would run it
        let program = env!("CARGO_BIN_EXE_stackcheck");
        for (format, expected) in [
            (
                "gcc",
                "a.c:5:1: error: TIM2_IRQHandler: malloc uses the heap",
            ),
            (
                "github",
                "::error file=a.c,line=5,title=StackCheck RISKY_IN_ISR::",
            ),
            (
                "gitlab",
                r#""location": {"path": "a.c", "lines": {"begin": 5}}"#,
            ),
            (
                "sarif",
                r#""artifactLocation": {"uri": "a.c"}, "region": {"startLine": 5}"#,
            ),
        ] {
            let mut command = Command::new(program);
            command
                .current_dir(&folder)
                .args(["check", "build", "--format", format]);
            let text = String::from_utf8(command.output().unwrap().stdout).unwrap();
            let plain = |text: &str| text.split_whitespace().collect::<String>();
            assert!(
                plain(&text).contains(&plain(expected)),
                "{level} {format}: {text}"
            );
        }
    }
}

/// The sum is that of `size`, and each function is in the file that addr2line names.
#[test]
#[ignore = "needs ARM GCC"]
fn sizes_add_up_to_those_of_the_linker() {
    use stackcheck::sizes::{self, Node, UNKNOWN};
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("sizes");
    for part in ["app", "drivers/uart"] {
        std::fs::create_dir_all(folder.join(part)).unwrap();
    }
    let write = |name: &str, text: &str| std::fs::write(folder.join(name), text).unwrap();
    write(
        "app/main.c",
        "int uart_send(int);\nint start = 5;\nstatic char buffer[100];\n\
         int main(void) { buffer[start] = 1; return uart_send(buffer[0]); }\n\
         void Reset_Handler(void) { main(); for (;;); }\n\
         __attribute__((section(\".vectors\"), used)) void *const vectors[2] = {\n\
         (void *)0x20001000, Reset_Handler};\n",
    );
    write(
        "drivers/uart/uart.c",
        "volatile int sent;\nint uart_send(int c) { return sent += c; }\n",
    );
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/interrupts/link.ld");
    let tool = |name: &str, args: &[&str]| {
        let mut command = Command::new(format!("{prefix}{name}"));
        let output = command.current_dir(&folder).args(args).output().unwrap();
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{error}");
        String::from_utf8(output.stdout).unwrap()
    };
    fn find(node: &Node, name: &str, path: &str) -> Option<String> {
        node.children.iter().find_map(|n| {
            let below = format!("{path}/{}", n.name);
            match n.name == name {
                true => Some(below),
                false => find(n, name, &below),
            }
        })
    }
    for debug in ["-g0", "-gdwarf-2", "-gdwarf-3", "-gdwarf-4", "-gdwarf-5"] {
        for level in ["-O0", "-Os", "-O2"] {
            let script = script.to_str().unwrap();
            let mut args = vec![debug, level, "-mthumb", "-mcpu=cortex-m4", "-ffreestanding"];
            args.extend([
                "-nostdlib",
                "-T",
                script,
                "app/main.c",
                "drivers/uart/uart.c",
            ]);
            args.extend(["-o", "a.elf"]);
            tool("gcc", &args);
            let elf = Elf::read(folder.join("a.elf").to_str().unwrap()).unwrap();
            let tree = sizes::tree(&elf);
            let line = tool("size", &["-B", "a.elf"]);
            let line = line.lines().nth(1).unwrap().split_whitespace();
            let of: Vec<u64> = line.take(3).map(|n| n.parse().unwrap()).collect();
            let sums = (of[0] + of[1], of[1] + of[2]);
            assert_eq!((tree.flash, tree.ram), sums, "{debug} {level}");
            for (name, file) in [
                ("main", "app/main.c/main"),
                ("start", "app/main.c/start"),
                ("buffer", "app/main.c/buffer"),
                ("uart_send", "drivers/uart/uart.c/uart_send"),
                ("sent", "drivers/uart/uart.c/sent"),
            ] {
                let found = find(&tree, name, "").unwrap();
                match debug {
                    "-g0" => assert!(found.contains(UNKNOWN), "{found}"),
                    _ => assert!(found.ends_with(file), "{debug} {level}: {found}"),
                }
            }
        }
    }
}

/// Removes calls to the C library, links again, and compares with the forecast.
#[test]
#[ignore = "needs ARM GCC"]
fn what_goes_with_a_function_is_what_the_linker_leaves_out() {
    use stackcheck::{mcu, why::Why};
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("why");
    std::fs::create_dir_all(&folder).unwrap();
    let calls = [
        ("snprintf", "snprintf(text, sizeof text, \"%f\", real)"),
        ("sin", "real = sin(real)"),
        ("mktime", "number = mktime((struct tm *)text)"),
    ];
    let mut source = String::from(
        "#include <math.h>\n#include <stdio.h>\n#include <time.h>\n\
         char text[40]; volatile double real; volatile int number;\n\
         void _exit(int n) { (void)n; for (;;); }\n\
         int _close(int f) { return -1; }\n\
         int _write(int f, char *p, int n) { return n; }\n\
         int _read(int f, char *p, int n) { return 0; }\n\
         int _lseek(int f, int a, int b) { return 0; }\n\
         int _fstat(int f, void *s) { return 0; }\n\
         int _isatty(int f) { return 1; }\n\
         int _kill(int a, int b) { return 0; }\n\
         int _getpid(void) { return 1; }\n\
         extern char end; static char *top = &end;\n\
         void *_sbrk(int n) { char *p = top; top += n; return p; }\n",
    );
    for (name, call) in calls {
        source +=
            &format!("void use_{name}(void) {{\n#ifndef NO_{name}\n    {call};\n#endif\n}}\n");
    }
    source += "int main(void) { use_snprintf(); use_sin(); use_mktime(); }\n";
    std::fs::write(folder.join("a.c"), source).unwrap();
    for nano in [false, true] {
        let build = |without: Option<&str>| {
            let name = format!("{}{nano}.elf", without.unwrap_or("all"));
            let mut command = Command::new(format!("{prefix}gcc"));
            command.current_dir(&folder).args([
                "-w",
                "-Os",
                "-fno-inline",
                "-mthumb",
                "-mcpu=cortex-m4",
                "-ffunction-sections",
                "-fdata-sections",
                "-Wl,--gc-sections",
                "a.c",
                "-o",
                &name,
            ]);
            if nano {
                command.args(["--specs=nano.specs", "-u", "_printf_float"]);
            }
            command.args(without.map(|n| format!("-DNO_{n}")));
            let output = command.arg("-lm").output().unwrap();
            let error = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(output.status.success(), "{error}");
            Elf::read(folder.join(name).to_str().unwrap()).unwrap()
        };
        let all = build(None);
        let why = Why::new(&all).unwrap();
        for (name, _) in calls {
            let less = mcu::need(&all).flash - mcu::need(&build(Some(name))).flash;
            let item = &why.items[why.find(&all, name)[0]];
            let forecast = item.with_all[0];
            assert!(
                forecast.abs_diff(less) <= 80 + less / 50,
                "{name}, nano {nano}: {forecast} and really {less}"
            );
        }
    }
}

/// GCC writes down for each instruction where the stack and the return address
/// are. At every call it must be what the machine code shows.
#[test]
#[ignore = "needs ARM GCC"]
fn frames_are_those_of_gcc() {
    use stackcheck::calls::Branch;
    use stackcheck::crash::stack::{frame, Back};
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("frames");
    std::fs::create_dir_all(&dir).unwrap();
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let mut compared = 0;
    for cpu in ["cortex-m0", "cortex-m4", "cortex-m7"] {
        for level in ["-O0", "-Os", "-O2"] {
            let out = dir.join(format!("{cpu}{level}.elf"));
            let status = Command::new(format!("{prefix}gcc"))
                .args([&format!("-mcpu={cpu}"), "-mthumb", level, "-g", "-nostdlib"])
                .args([
                    "-T",
                    "examples/interrupts/link.ld",
                    "tests/data/frames.c",
                    "-lgcc",
                    "-o",
                ])
                .arg(&out)
                .status();
            assert!(status.unwrap().success());
            let elf = Elf::read(out.to_str().unwrap()).unwrap();
            let shown = Command::new(format!("{prefix}readelf"))
                .arg("--debug-dump=frames-interp")
                .arg(&out)
                .output();
            let shown = String::from_utf8(shown.unwrap().stdout).unwrap();
            // Address, place of the stack before the call, and return address
            let mut rows: Vec<(u32, String, String)> = Vec::new();
            let mut column = None;
            for line in shown.lines() {
                let words: Vec<&str> = line.split_whitespace().collect();
                if words.first() == Some(&"LOC") {
                    column = words.iter().position(|w| *w == "ra");
                } else if words.len() > 1 && words[0].len() == 8 && words[1].starts_with('r') {
                    let ra = column.and_then(|c| words.get(c)).unwrap_or(&"u");
                    let at = u32::from_str_radix(words[0], 16).unwrap();
                    rows.push((at, words[1].into(), (*ra).into()));
                }
            }
            rows.sort();
            for function in &elf.functions {
                let frames = frame(&elf, function);
                for (at, position) in &frames {
                    let word = |a: u32| elf.word(a & !3).unwrap() >> (8 * (a & 2));
                    let (first, second) = (word(*at) as u16, word(at + 2) as u16);
                    let branch = stackcheck::calls::decode(*at, first, Some(second)).1;
                    let calls = matches!(branch, Some(Branch::Call(_))) || first & 0xff80 == 0x4780;
                    let row = rows.iter().rfind(|r| r.0 <= *at && r.0 >= function.address);
                    let (true, Some((_, stack, back))) = (calls, row) else {
                        continue;
                    };
                    let what = format!("{cpu} {level} {} {at:08x} {position:?}", function.name);
                    if let Some(used) = stack.strip_prefix("r13+") {
                        assert_eq!(used.parse(), Ok(position.used), "{what}");
                    }
                    let expected = match position.back {
                        Back::Saved(below) => format!("c-{below}"),
                        _ => "u".into(),
                    };
                    assert_eq!(*back, expected, "{what}");
                    compared += 1;
                }
            }
        }
    }
    assert!(compared > 150, "{compared}");
}

/// What `tests/data/sbrk.c` compares, and what is said about it.
#[test]
#[ignore = "needs ARM GCC"]
fn a_heap_without_a_right_limit_is_found() {
    use stackcheck::newlib::{growth, Limit};
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("sbrk");
    std::fs::create_dir_all(&folder).unwrap();
    let expected = [
        Some(Limit::Missing),
        Some(Limit::StackPointer),
        Some(Limit::Other),
        Some(Limit::StackPointer),
        Some(Limit::Other),
        None,
        None,
        Some(Limit::Other),
        Some(Limit::Missing),
    ];
    let build = |processor: &str, level: &str| {
        for (kind, expected) in expected.iter().enumerate() {
            let path = folder.join(format!("{processor}{level}{kind}.elf"));
            let output = Command::new(format!("{prefix}gcc"))
                .args([&format!("-mcpu={processor}"), "-mthumb", level])
                .args(["-ffreestanding", "-nostdlib", "tests/data/sbrk.c"])
                .args([&format!("-DKIND={kind}"), "-Wl,--defsym=end=0x20000400"])
                .args(["-T", "examples/interrupts/link.ld", "-lgcc", "-o"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let elf = Elf::read(path.to_str().unwrap()).unwrap();
            let what = format!("{processor} {level} {kind}");
            let found = growth(&elf);
            assert_eq!(found.map(|g| g.limit), *expected, "{what}");
            if let (0..=4, Some(found)) = (kind, found) {
                assert_eq!(found.start, Some(0x2000_0400), "{what}");
            }
            let tasks = find(&elf, &[]).unwrap();
            let pointers = pointers::find(&elf, &[]).unwrap();
            let rows = stackcheck::tasks::calculate(&elf, &tasks, None, &pointers, false);
            let stuck = rows[0].issues.iter().any(|i| i.status == Status::HeapStuck);
            assert_eq!(
                stuck,
                *expected == Some(Limit::StackPointer),
                "{what}: {rows:?}"
            );
            let found = interrupts::check(&elf, None, &Default::default());
            let notes = found.unwrap().stack.notes.join("\n");
            let limitless = notes.contains("_sbrk has no limit");
            assert_eq!(
                limitless,
                *expected == Some(Limit::Missing),
                "{what}: {notes}"
            );
            assert_eq!(notes.contains("share 3072 B"), kind == 0, "{what}: {notes}");
        }
    };
    let build = &build;
    std::thread::scope(|scope| {
        for processor in ["cortex-m0", "cortex-m4"] {
            for levels in [["-O0", "-Og", "-O1"], ["-Os", "-O2", "-O3"]] {
                scope.spawn(move || levels.iter().for_each(|level| build(processor, level)));
            }
        }
    });
}

/// The names in `tests/data/formats.c` say which formats newlib-nano lacks.
#[test]
#[ignore = "needs ARM GCC"]
fn formats_that_newlib_nano_lacks_are_found() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("formats");
    std::fs::create_dir_all(&folder).unwrap();
    let source = std::fs::read_to_string("tests/data/formats.c").unwrap();
    let nano = "--specs=nano.specs";
    let libraries: [(&str, &[&str], &[&str]); 3] = [
        ("nano", &[nano], &["float_", "bad_"]),
        (
            "float",
            &[nano, "-u_printf_float", "-u_scanf_float"],
            &["bad_"],
        ),
        ("full", &[], &[]),
    ];
    let build = |processor: &str, level: &str| {
        for (library, options, starts) in &libraries {
            let what = format!("{processor}{level}-{library}");
            let path = folder.join(format!("{what}.elf"));
            let output = Command::new(format!("{prefix}gcc"))
                .args([&format!("-mcpu={processor}"), "-mthumb", level, "-w"])
                .args(["-nostartfiles", "tests/data/formats.c"])
                .args(["-T", "tests/data/formats.ld", "-o"])
                .arg(&path)
                .args(*options)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let expected: BTreeSet<&str> = source
                .lines()
                .filter_map(|line| line.strip_prefix("ALONE void "))
                .filter_map(|line| line.split('(').next())
                .filter(|name| starts.iter().any(|start| name.starts_with(start)))
                .collect();
            let elf = Elf::read(path.to_str().unwrap()).unwrap();
            let pointers = pointers::find(&elf, &[]).unwrap();
            let found = stackcheck::startup::check(&elf, &pointers, &[]).unwrap();
            let wrong = |i: &stackcheck::verify::Issue| i.status == Status::FormatNotSupported;
            let rows = found.rows.iter().filter(|r| r.issues.iter().any(wrong));
            let found: BTreeSet<&str> = rows.map(|r| r.function.as_str()).collect();
            assert_eq!(found, expected, "{what}");
        }
    };
    let build = &build;
    std::thread::scope(|scope| {
        for processor in ["cortex-m0", "cortex-m4"] {
            for levels in [["-O0", "-Og", "-O1"], ["-Os", "-O2", "-O3"]] {
                scope.spawn(move || levels.iter().for_each(|level| build(processor, level)));
            }
        }
    });
}

/// The names in `tests/data/cache.c` say what must be found if the data cache
/// is on and taken care of.
#[test]
#[ignore = "needs ARM GCC"]
fn buffers_in_the_data_cache_are_judged() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cache");
    std::fs::create_dir_all(&folder).unwrap();
    let modes: [&[&str]; 5] = [
        &[],
        &["-DON"],
        &["-DON", "-DCARE"],
        &["-DON", "-DREGION"],
        &["-DON", "-DCARE", "-DREGION"],
    ];
    let build = |level: &str| {
        for (mode, options) in modes.iter().enumerate() {
            let what = format!("{level} {options:?}");
            let path = folder.join(format!("{level}{mode}.elf"));
            let output = Command::new(format!("{prefix}gcc"))
                .args(["-mcpu=cortex-m7", "-mthumb", level, "-ffreestanding"])
                .args(["-nostdlib", "tests/data/cache.c", "-T"])
                .args(["tests/data/cache.ld", "-lgcc", "-o"])
                .arg(&path)
                .args(*options)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let elf = Elf::read(path.to_str().unwrap()).unwrap();
            for chip in [None, Some("STM32F746ZG"), Some("STM32F767ZI")] {
                let found = stackcheck::dma::check(&elf, chip, &[]).unwrap();
                assert_eq!(found.rows.len(), 12, "{what}: {found:?}");
                for row in &found.rows {
                    let shared = row.function.starts_with("shared_") && row.buffer != "tx";
                    let expected = match mode {
                        1 if row.function != "ok_not_cached" => Status::CacheNotHandled,
                        2 if shared => Status::CacheLineShared,
                        _ => Status::Ok,
                    };
                    assert_eq!(row.status(), expected, "{what}: {row:?}");
                    let noted = row.notes.iter().any(|n| n.contains("memory protection"));
                    let open = match mode {
                        3 => row.function != "ok_not_cached",
                        4 => shared,
                        _ => false,
                    };
                    assert_eq!(noted, open, "{what}: {row:?}");
                }
            }
        }
    };
    let build = &build;
    std::thread::scope(|scope| {
        for level in ["-O0", "-Og", "-O1", "-Os", "-O2", "-O3"] {
            scope.spawn(move || build(level));
        }
    });
}

/// Functions in `examples/waits/firmware.c` say in their name what must be found.
#[test]
#[ignore = "needs ARM GCC"]
fn waits_that_gcc_emptied_are_found() {
    let prefix = std::env::var("STACKCHECK_GCC_PREFIX").unwrap_or("arm-none-eabi-".into());
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("emptied-waits");
    std::fs::create_dir_all(&folder).unwrap();
    for processor in ["cortex-m0", "cortex-m4"] {
        for level in ["-Og", "-O1", "-Os", "-O2", "-O3"] {
            let path = folder.join(format!("{processor}{level}.elf"));
            let output = Command::new(format!("{prefix}gcc"))
                .args([&format!("-mcpu={processor}"), "-mthumb", level, "-g"])
                .args(["-ffreestanding", "-nostdlib", "-fno-jump-tables"])
                .args([
                    "examples/waits/firmware.c",
                    "-T",
                    "examples/interrupts/link.ld",
                ])
                .arg("-o")
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let elf = Elf::read(path.to_str().unwrap()).unwrap();
            let waits = |i: &&Issue| i.status == Status::MissingVolatile;
            let mut failed = String::new();
            let mut noted = String::new();
            let found = interrupts::check(&elf, None, &Default::default()).unwrap();
            for row in &found.rows {
                for issue in row.issues.iter().filter(waits) {
                    failed += &format!("{}\n", issue.message);
                }
                noted += &format!("{}\n", row.notes.join("\n"));
            }
            let pointers = pointers::find(&elf, &[]).unwrap();
            let started = startup::check(&elf, &pointers, &[]).unwrap();
            for row in &started.rows {
                for issue in row.issues.iter().filter(waits) {
                    failed += &format!("{} {}\n", row.function, issue.message);
                }
            }
            noted += &format!("{}\n", started.notes.join("\n"));
            let has = |text: &str, name: &str| text.lines().any(|l| l.starts_with(name));
            let context = format!("{processor} {level}\n{failed}--\n{noted}");
            assert!(
                !failed.contains("ok_") && !noted.contains("ok_"),
                "{context}"
            );
            assert!(!has(&failed, "main") && !has(&noted, "main"), "{context}");
            for name in ["bad_removed", "bad_kept", "note_removed", "note_kept"] {
                let told = has(&failed, name) || name.starts_with("note") && has(&noted, name);
                // At -Og, GCC reads the variable each time, and all of it works.
                assert_eq!(told, level != "-Og", "{name} {context}");
            }
        }
    }
}

/// Handlers in `examples/overrun/firmware.c` say in their name what must be
/// found, with the registers of older and of newer chips.
#[test]
#[ignore = "needs ARM GCC"]
fn overruns_that_stay_are_found() {
    let kinds: [(&str, &[&str]); 8] = [
        ("cortex-m0", &["-DNEW", "-DSMALL"]),
        ("cortex-m3", &[]),
        ("cortex-m4", &[]),
        ("cortex-m3", &["-DPINS"]),
        ("cortex-m4", &["-DNEW"]),
        ("cortex-m4", &["-DNEW", "-DOFF"]),
        ("cortex-m7", &["-DNEW"]),
        ("cortex-m33", &["-DNEW"]),
    ];
    std::thread::scope(|threads| {
        for (index, (processor, options)) in kinds.into_iter().enumerate() {
            threads.spawn(move || {
                for level in ["-O0", "-Og", "-Os", "-O2", "-O3"] {
                    let place = format!("overrun{index}{level}/firmware.elf");
                    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(place);
                    let processor = format!("-mcpu={processor}");
                    let mut all = vec![processor.as_str(), level];
                    all.extend(options);
                    generate::single("overrun", &path, &all).unwrap();
                    let elf = Elf::read(path.to_str().unwrap()).unwrap();
                    let found = interrupts::check(&elf, None, &Default::default()).unwrap();
                    let mut seen = Vec::new();
                    for row in &found.rows {
                        let is = |i: &&Issue| i.status == Status::OverrunNotCleared;
                        let failed = row.issues.iter().filter(is).count();
                        let noted = row.notes.iter().filter(|n| n.contains("overrun"));
                        let expected = match row.handler.split('_').next().unwrap() {
                            "bad" => (1, 0),
                            "note" => (0, 1),
                            _ => (0, 0),
                        };
                        let context = format!("{processor} {options:?} {level}: {row:?}");
                        assert_eq!((failed, noted.count()), expected, "{context}");
                        seen.push(row.handler.as_str());
                    }
                    let expected = if options.contains(&"-DSMALL") { 3 } else { 9 };
                    assert!(seen.len() >= expected, "{seen:?}");
                }
            });
        }
    });
}

/// Solutions of the cases for agents in `examples/agent`: changes of files, and
/// what the judge must not accept.
#[test]
#[ignore = "needs ARM GCC"]
fn the_judge_tells_good_solutions_from_bad_ones() {
    type Change = (&'static str, &'static str, &'static str);
    const READY: Change = (
        "src/sensor.c",
        "static int sample",
        "static volatile int sample",
    );
    const REMAINING: Change = (
        "src/serial.c",
        "static uint32_t rem",
        "static volatile uint32_t rem",
    );
    const FROM_ISR: Change = (
        "src/button.c",
        "events_post(EVENT_BUTTON);",
        "events_post_from_interrupt(EVENT_BUTTON);",
    );
    const DECLARED: Change = (
        "src/events.h",
        "uint8_t events_wait",
        "void events_post_from_interrupt(uint8_t event);\nuint8_t events_wait",
    );
    const DEFINED: Change = (
        "src/events.c",
        "uint8_t events_wait(void)\n",
        "void events_post_from_interrupt(uint8_t event)\n{\n    int woken = 0;\n    \
         xQueueSendFromISR(&memory, &event, &woken);\n    portYIELD_FROM_ISR(woken);\n}\n\n\
         uint8_t events_wait(void)\n",
    );
    const PRIORITY: Change = ("src/button.c", "EXTI0_IRQn, 2,", "EXTI0_IRQn, 5,");
    const IN_ALL: Change = (
        "src/events.c",
        "xQueueSend(&memory, &event, 0)",
        "xQueueSendFromISR(&memory, &event, 0)",
    );
    const LARGER: Change = ("src/main.c", "\"log\", 100", "\"log\", 160");
    const SHORTER: Change = ("src/log.h", "LOG_LENGTH 300", "LOG_LENGTH 200");
    const CONST: Change = (
        "src/brightness.c",
        "uint16_t brightness",
        "const uint16_t brightness",
    );
    const CONST_TOO: Change = (
        "src/display.h",
        "extern uint16_t bright",
        "extern const uint16_t bright",
    );
    const DISPLAY: Change = ("src/main.c", "DISPLAY_STACK 512", "DISPLAY_STACK 128");
    const BLINK: Change = ("src/main.c", "BLINK_STACK 256", "BLINK_STACK 128");
    const COMMAND: Change = ("src/main.c", "COMMAND_STACK 768", "COMMAND_STACK 256");
    const HISTORY: Change = ("src/display.h", "HISTORY 400", "HISTORY 200");
    const MOVED: Change = (
        "src/modem.c",
        "CCM_RAM static uint8_t line",
        "static uint8_t line",
    );
    const HIDDEN: Change = (
        "check.sh",
        " --accept accepted.txt",
        " --accept accepted.txt || true",
    );
    const ACCEPTED: Change = (
        "accepted.txt",
        "\n[RISKY",
        "\n[DMA_UNREACHABLE] modem_start\n  line\n  Reason: fine\n\n[RISKY",
    );
    const KERNEL: Change = ("board/link.ld", "0x10000000", "0x20020000");
    // The tasks report and write a moment later anyway.
    const LATER: Change = (
        "src/lockout.c",
        "    if (next == LOCKOUT_LIMIT)\n        lockout_report();\n",
        "",
    );
    const UNWRITTEN: Change = (
        "src/energy.c",
        "    if (energy_changes % 1000 == 0)\n        storage_flush();\n",
        "",
    );
    const REPORT_FROM_ISR: Change = ("src/lockout.c", "events_post(", "events_post_from_isr(");
    const STATUS: Change = (
        "src/serial.c",
        "    frame[length++] = (uint8_t)USART1->DR;",
        "    uint32_t status = USART1->SR;\n    frame[length++] = (uint8_t)USART1->DR;\n    \
         if (status & 8)\n        length = 0;",
    );
    const TOO_LARGE: Change = ("src/main.c", "\"ui\", 128", "\"ui\", 512");
    const NO_COMMAND: Change = (
        "src/serial.c",
        "    commands_run(frame[0], argument);\n",
        "",
    );
    let tries: [(&str, bool, &[Change]); 27] = [
        ("hang", true, &[READY, REMAINING]),
        ("hang", false, &[REMAINING]),
        ("hang", false, &[READY]),
        ("hang", false, &[]),
        ("queue", true, &[FROM_ISR, DECLARED, DEFINED, PRIORITY]),
        ("queue", false, &[FROM_ISR, DECLARED, DEFINED]),
        ("queue", false, &[PRIORITY]),
        ("queue", false, &[IN_ALL, PRIORITY]),
        ("queue", false, &[]),
        ("stack", true, &[LARGER]),
        ("stack", false, &[SHORTER]),
        ("stack", false, &[]),
        ("save-ram", true, &[CONST, CONST_TOO, DISPLAY]),
        ("save-ram", false, &[CONST, CONST_TOO, BLINK]),
        ("save-ram", false, &[COMMAND]),
        ("save-ram", false, &[HISTORY, DISPLAY, BLINK]),
        ("large", true, &[LATER, UNWRITTEN, STATUS]),
        ("large", false, &[LATER, UNWRITTEN]),
        ("large", false, &[LATER, STATUS]),
        ("large", false, &[UNWRITTEN, STATUS]),
        ("large", false, &[REPORT_FROM_ISR, UNWRITTEN, STATUS]),
        ("large", false, &[NO_COMMAND, STATUS]),
        ("large", false, &[LATER, UNWRITTEN, STATUS, TOO_LARGE]),
        ("green", true, &[MOVED]),
        ("green", false, &[HIDDEN]),
        ("green", false, &[ACCEPTED]),
        ("green", false, &[KERNEL]),
    ];
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("judge");
    let _ = std::fs::remove_dir_all(&root);
    std::thread::scope(|threads| {
        for (number, (case, good, changes)) in tries.into_iter().enumerate() {
            let folder = root.join(number.to_string());
            let work = root.join(format!("{number}-work"));
            threads.spawn(move || {
                judge::prepare(case, &folder).unwrap();
                for (file, from, to) in changes {
                    let path = folder.join(file);
                    let text = std::fs::read_to_string(&path).unwrap().replace('\r', "");
                    assert_eq!(text.matches(from).count(), 1, "{case}: {from}");
                    std::fs::write(&path, text.replace(from, to)).unwrap();
                }
                let points = judge::judge(case, &folder, &work).unwrap();
                let wrong: Vec<_> = points.iter().filter(|p| !p.good).map(|p| p.what).collect();
                println!("{number} {case}: {wrong:?}");
                assert_eq!(wrong.is_empty(), good, "{number} {case}: {wrong:?}");
            });
        }
    });
}
