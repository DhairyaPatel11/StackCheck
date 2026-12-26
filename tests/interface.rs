//! `docs/INTERFACE.md` lists what scripts rely on. Its lists come from the
//! program, and a change must be on purpose.

use stackcheck::cli;
use stackcheck::explain::ENTRIES;
use stackcheck::json::{self, Value};
use stackcheck::mcp;
use std::collections::BTreeSet;

const PAGE: &str = "docs/INTERFACE.md";

/// Commands that fail if they find a problem.
const CHECKS: [&str; 11] = [
    "check",
    "verify",
    "tasks",
    "interrupts",
    "dma",
    "heap",
    "startup",
    "memory",
    "map",
    "compare",
    "pointers",
];
/// Commands that only show something.
const VIEWS: [&str; 10] = [
    "ui", "inspect", "deepest", "sizes", "why", "crash", "advise", "explain", "stamp", "mcp",
];

fn run(args: &[&str]) -> Result<cli::Outcome, String> {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    cli::run(&args).map_err(|e| e.to_string())
}

/// Everything in the source that looks like an option.
fn candidates() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for part in include_str!("../src/cli.rs").split("--").skip(1) {
        let is_name = |c: char| c.is_ascii_lowercase() || c == '-';
        let end = part.find(|c| !is_name(c)).unwrap_or(part.len());
        let name = &part[..end];
        if end > 1 && name != "help" {
            found.insert(format!("--{}", &part[..end]));
        }
    }
    found
}

/// Asks the program itself, without starting the command: the last option
/// does not exist.
fn options(command: &str) -> Vec<String> {
    let mut found = Vec::new();
    for option in candidates() {
        let value = format!("{option}=1");
        let unknown = |given: &str| {
            let error = run(&[command, given, "--no-such"]).err().unwrap();
            match error.split_once("unknown option ").unwrap().1 {
                rest if rest.starts_with("--no-such;") => false,
                rest => {
                    assert!(rest.starts_with(&format!("{option};")), "{error}");
                    true
                }
            }
        };
        if !unknown(&value) {
            found.push(format!("{option}="));
        } else if !unknown(&option) {
            found.push(option);
        }
    }
    found
}

fn help() -> String {
    run(&["--help"]).unwrap().stdout
}

#[test]
fn the_page_lists_what_the_program_has() {
    let words = |names: &[&str]| -> String {
        let names: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
        names.join(", ")
    };
    let codes = format!(
        "- Can end with 1: {}\n- Never end with 1: {}\n",
        words(&CHECKS),
        words(&VIEWS)
    );

    let help = help();
    let mut commands = String::from("| Command | Options |\n| --- | --- |\n");
    for command in CHECKS.iter().chain(&VIEWS) {
        assert!(
            help.contains(&format!("\n  stackcheck {command} ")),
            "{command}"
        );
        let options = options(command);
        for option in &options {
            assert!(help.contains(option.trim_end_matches('=')), "{option}");
        }
        let options: Vec<&str> = options.iter().map(String::as_str).collect();
        commands += &format!("| `{command}` | {} |\n", words(&options));
    }

    let results: Vec<&str> = ENTRIES.iter().map(|e| e.code).collect();
    let (results, rules): (Vec<&str>, Vec<&str>) =
        results.iter().partition(|c| c.contains(char::is_uppercase));
    let results = format!(
        "Of checks:\n{}\n\nOf `advise`:\n{}\n",
        words(&results).replace(", ", ",\n"),
        words(&rules).replace(", ", ",\n")
    );

    let page = std::fs::read_to_string(PAGE).unwrap().replace('\r', "");
    let mut new = page.clone();
    for (name, text) in [
        ("exit codes", codes),
        ("commands", commands),
        ("results", results),
        ("tools", tools()),
    ] {
        let start = format!("<!-- {name} -->\n");
        let from = new.find(&start).expect(name) + start.len();
        let to = from + new[from..].find("<!-- end -->").expect(name);
        new.replace_range(from..to, &text);
    }
    if std::env::var_os("STACKCHECK_NEW_FORMAT").is_some() {
        std::fs::write(PAGE, &new).unwrap();
        return;
    }
    let (old, new): (BTreeSet<&str>, BTreeSet<&str>) =
        (page.lines().collect(), new.lines().collect());
    let gone: Vec<_> = old.difference(&new).collect();
    let added: Vec<_> = new.difference(&old).collect();
    assert!(
        gone.is_empty() && added.is_empty(),
        "{PAGE} and the program differ.\nOnly on the page: {gone:#?}\nOnly in the program: {added:#?}\n\
         Scripts rely on this. If the change is on purpose, write it into CHANGELOG.md, set \
         STACKCHECK_NEW_FORMAT=1 and run this test again."
    );
}

fn tools() -> String {
    let mut server = mcp::Server::new(".").unwrap();
    let start = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
    server.answer(start.as_bytes()).unwrap();
    let question = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
    let answer = server.answer(question.as_bytes()).unwrap();
    let answer = json::parse(answer.as_bytes()).unwrap();
    let list = answer.get("result").and_then(|r| r.get("tools")).unwrap();
    let mut text = String::from("| Tool | Needs | Can have |\n| --- | --- | --- |\n");
    for tool in list.as_array().unwrap() {
        let name = tool.get("name").and_then(Value::as_str).unwrap();
        let schema = tool.get("inputSchema").unwrap();
        let needed = schema.get("required").and_then(Value::as_array).unwrap();
        let mut lists = [Vec::new(), Vec::new()];
        for (argument, _) in schema.get("properties").and_then(Value::as_object).unwrap() {
            let needed = needed.iter().any(|n| n.as_str() == Some(argument));
            lists[usize::from(!needed)].push(format!("`{argument}`"));
        }
        let [needs, more] = lists.map(|l| l.join(", "));
        text += &format!("| `{name}` | {needs} | {more} |\n");
    }
    text
}

#[test]
fn exit_codes_are_as_on_the_page() {
    let elf = |example: &str| format!("examples/build/{example}/firmware.elf");
    let all = [
        "crash",
        "dma",
        "heap",
        "interrupts",
        "pointers",
        "task-stacks",
        "waits",
        "overrun",
    ];
    // Each check can fail.
    let report = |name: &str| format!("examples/build/name-collision/{name}");
    let interrupts = elf("interrupts");
    let (normal, reversed) = (report("normal.elf"), report("reversed.json"));
    for args in [
        &["check", &interrupts][..],
        &["verify", &normal, &reversed, "--target", "process"],
        &["tasks", &elf("task-stacks")],
        &["interrupts", &interrupts],
        &["dma", &elf("dma"), "--mcu", "STM32F407VG"],
        &["heap", &elf("heap")],
        &["startup", &elf("waits")],
        &["check", &elf("overrun")],
        &["memory", &interrupts, "--flash", "16", "--ram", "16"],
        &["map", "tests/data/too-big.map.txt"],
        &["compare", &elf("heap"), &elf("task-stacks")],
        &["pointers", &elf("pointers"), "--strict"],
    ] {
        assert!(CHECKS.contains(&args[0]));
        assert_eq!(run(args).unwrap().code, 1, "{args:?}");
    }
    // The others never do, whatever the firmware is like.
    for example in all {
        for command in ["inspect", "deepest", "sizes", "why", "advise"] {
            assert!(VIEWS.contains(&command));
            if let Ok(outcome) = run(&[command, &elf(example)]) {
                assert_eq!(outcome.code, 0, "{command} {example}");
            }
        }
    }
    let log = "tests/data/crash-log.txt";
    assert_eq!(run(&["crash", &elf("crash"), log]).unwrap().code, 0);
    assert_eq!(run(&["explain"]).unwrap().code, 0);
    // An error is exit code 2 in main.rs.
    for args in [
        &["check", "no-such-folder"][..],
        &["check", "--no-such"],
        &["no-such"],
        &[],
    ] {
        assert!(run(args).is_err(), "{args:?}");
        let program = env!("CARGO_BIN_EXE_stackcheck");
        let status = std::process::Command::new(program)
            .args(args)
            .stderr(std::process::Stdio::null())
            .status();
        assert_eq!(status.unwrap().code(), Some(2), "{args:?}");
    }
}
