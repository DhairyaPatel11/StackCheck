//! The file and line of each result, and the outputs for other programs.

use stackcheck::cli;
use stackcheck::elf::Elf;
use stackcheck::json::{parse, Value};
use stackcheck::places::Places;
use stackcheck::startup::{Row, Startup};
use stackcheck::verify::{Issue, Status};

fn run(args: &[&str]) -> (String, u8) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let outcome = cli::run(&args).unwrap();
    (outcome.stdout, outcome.code)
}

const TASKS: &str = "examples/build/task-stacks/firmware.elf";

/// The number of the line with this text in the source of the example.
fn line_of(text: &str) -> usize {
    let source = std::fs::read_to_string("examples/task-stacks/main.c").unwrap();
    1 + source.lines().position(|l| l.contains(text)).unwrap()
}

#[test]
fn a_small_stack_leads_to_the_call_that_creates_the_task() {
    let place = format!("main.c:{}", line_of("xTaskCreate(logger_task"));
    let (text, code) = run(&["check", TASKS]);
    assert!(
        code == 1 && text.contains(&format!("    At {place}\n")),
        "{text}"
    );
    let (text, _) = run(&["check", TASKS, "--details"]);
    assert!(text.contains(&format!("  At {place}\n")), "{text}");
    let (text, code) = run(&["check", TASKS, "--format", "gcc"]);
    assert!(
        code == 1 && text.starts_with(&format!("{place}:1: error: logger_task: ")),
        "{text}"
    );
    // GitHub needs a file of the project, and there is no main.c here.
    let (text, _) = run(&["check", TASKS, "--format", "github"]);
    assert!(
        text.contains("::error title=") && !text.contains("::error file="),
        "{text}"
    );
}

#[test]
fn every_problem_is_in_every_output() {
    for example in [
        "interrupts",
        "heap",
        "pointers",
        "task-stacks",
        "dma",
        "crash",
        "waits",
        "overrun",
    ] {
        let path = format!("examples/build/{example}/firmware.elf");
        let (github, code) = run(&["check", &path, "--format", "github"]);
        let expected = github.lines().filter(|l| l.starts_with("::error")).count();
        assert_eq!(expected == 0, code == 0, "{example}");
        let (gcc, same) = run(&["check", &path, "--format", "gcc"]);
        assert_eq!((gcc.lines().count(), same), (expected, code), "{example}");

        let (gitlab, same) = run(&["check", &path, "--format", "gitlab"]);
        assert_eq!(same, code);
        let list = parse(gitlab.as_bytes()).unwrap();
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), expected, "{example}");
        let mut fingerprints: Vec<&str> = Vec::new();
        for result in list {
            let text = |name: &str| result.get(name).unwrap().as_str().unwrap();
            assert!(text("description").contains(text("check_name")));
            assert_eq!(text("severity"), "major");
            let place = result.get("location").unwrap();
            assert_eq!(place.get("path").unwrap().as_str(), Some(&*path));
            let begin = place.get("lines").unwrap().get("begin").unwrap();
            assert_eq!(begin.as_u64(), Some(1));
            fingerprints.push(text("fingerprint"));
        }
        fingerprints.sort_unstable();
        fingerprints.dedup();
        assert_eq!(fingerprints.len(), expected, "{example}");

        let (sarif, same) = run(&["check", &path, "--format", "sarif"]);
        assert_eq!(same, code);
        let log = parse(sarif.as_bytes()).unwrap();
        let runs = log.get("runs").unwrap().as_array().unwrap();
        let results = runs[0].get("results").unwrap().as_array().unwrap();
        assert_eq!(results.len(), expected, "{example}");
        let driver = runs[0].get("tool").unwrap().get("driver").unwrap();
        let rules = driver.get("rules").unwrap().as_array().unwrap();
        let ids: Vec<&Value> = rules.iter().filter_map(|r| r.get("id")).collect();
        for rule in rules {
            // GitHub needs all three.
            for part in ["shortDescription", "fullDescription", "help"] {
                let text = rule
                    .get(part)
                    .unwrap()
                    .get("text")
                    .unwrap()
                    .as_str()
                    .unwrap();
                assert!(text != "See the message." && text.len() < 1024, "{rule}");
            }
        }
        for result in results {
            assert!(ids.contains(&result.get("ruleId").unwrap()));
            // GitHub needs a file and a line.
            let place = &result.get("locations").unwrap().as_array().unwrap()[0];
            let file = place
                .get("physicalLocation")
                .unwrap()
                .get("artifactLocation")
                .unwrap();
            assert_eq!(file.get("uri").unwrap().as_str(), Some(&*path));
            let region = place
                .get("physicalLocation")
                .unwrap()
                .get("region")
                .unwrap();
            assert_eq!(region.get("startLine").unwrap().as_u64(), Some(1));
        }
    }
    let both = ["check", TASKS, "--json", "--format", "sarif"].map(str::to_owned);
    assert!(cli::run(&both).is_err());
}

#[test]
fn the_last_known_line_on_the_way_counts() {
    let elf = Elf::read("examples/build/crash/firmware.elf").unwrap();
    let first = elf
        .functions
        .iter()
        .find(|f| f.name == "Reset_Handler")
        .unwrap();
    let place = |function: &str, calls: Vec<u32>| {
        let mut found = Startup {
            rows: vec![Row {
                function: function.into(),
                issues: vec![Issue::new(Status::Semihosting, "").after(calls)],
            }],
            notes: Vec::new(),
        };
        Places::new(&elf, "examples/build/crash/firmware.elf").startup(&mut found);
        found.rows.remove(0).issues.remove(0).place
    };
    let start = place("Reset_Handler", Vec::new()).unwrap();
    assert!(start.line > 0 && !start.found, "{start}");
    // Code without lines, such as a library, changes nothing.
    assert_eq!(place("Reset_Handler", vec![0x10]), Some(start.clone()));
    let later = place("Reset_Handler", vec![first.address + first.size - 2]).unwrap();
    // Inlined code can be from anywhere in the file.
    assert_ne!(later.line, start.line);
    assert_eq!(place("no such function", Vec::new()), None);
}

/// The stored firmware must not name folders of the computer it was built on.
#[test]
fn stored_examples_name_no_folder_of_a_user() {
    let mut open = vec![std::path::PathBuf::from("examples/build")];
    let mut files = 0;
    while let Some(folder) = open.pop() {
        for item in std::fs::read_dir(folder).unwrap() {
            let path = item.unwrap().path();
            if path.is_dir() {
                open.push(path);
                continue;
            }
            let text = std::fs::read(&path).unwrap().to_ascii_lowercase();
            for bad in ["\\users\\", "/users/", "/home/", "appdata"] {
                let has = text.windows(bad.len()).any(|w| w == bad.as_bytes());
                assert!(!has, "{} has {bad}", path.display());
            }
            files += 1;
        }
    }
    assert!(files > 10);
}
