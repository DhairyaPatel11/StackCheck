//! `stackcheck check --accept`: results that somebody looked at.

use stackcheck::accepted::Accepted;
use stackcheck::folder::{self, Checks, Options};
use stackcheck::render::{self, Format};
use std::path::PathBuf;

const EXAMPLES: [&str; 5] = ["interrupts", "heap", "task-stacks", "dma", "pointers"];

fn list(name: &str, text: &str) -> PathBuf {
    let name = format!("stackcheck-accept-{}-{name}.txt", std::process::id());
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn read(name: &str, text: &str) -> Result<Accepted, String> {
    let path = list(name, text);
    let read = Accepted::read(path.to_str().unwrap());
    std::fs::remove_file(path).unwrap();
    read.map_err(|e| e.to_string())
}

fn check(example: &str, accepted: Option<Accepted>) -> Checks {
    let mcu = Some(stackcheck::mcu::find("STM32F407VG").unwrap());
    let options = Options {
        mcu,
        accepted,
        ..Options::default()
    };
    folder::check(&format!("examples/build/{example}/firmware.elf"), &options).unwrap()
}

/// The problems as `check` prints them, one text for each.
fn printed(checks: &Checks) -> Vec<String> {
    let text = render::checks(checks, false, Format::Text);
    let blocks = text.split("\n\n").filter(|b| b.starts_with("  ["));
    blocks.map(str::to_owned).collect()
}

fn with_reasons(blocks: &[String]) -> String {
    let blocks = blocks
        .iter()
        .map(|b| format!("{}\n    Reason: checked by hand\n\n", b.trim_end()));
    blocks.collect()
}

#[test]
fn what_check_prints_can_be_accepted() {
    let mut all = 0;
    for example in EXAMPLES {
        let before = check(example, None);
        let blocks = printed(&before);
        let count = before.firmware[0].issues().len();
        assert_eq!(blocks.len(), count, "{example}");
        let accepted = read(example, &with_reasons(&blocks)).unwrap();
        let after = check(example, Some(accepted));
        // What could not be checked is no result, and still counts.
        let unread = !after.firmware[0].failed.is_empty();
        assert_eq!(after.exit_code(), if unread { 2 } else { 0 }, "{example}");
        assert_eq!(after.firmware[0].accepted.len(), count);
        assert_eq!(after.not_accepted, [""; 0]);
        all += count;

        // They stay visible in every format.
        for (format, words) in [
            (Format::Text, "Accepted ["),
            (Format::Markdown, "Accepted "),
            (Format::Github, "Accepted ["),
            (Format::Json, "\"reason\""),
        ] {
            let text = render::checks(&after, false, format);
            assert_eq!(count > 0, text.contains(words), "{example}: {text}");
            assert_eq!(count > 0, text.contains("checked by hand"));
        }
        let github = render::checks(&after, false, Format::Github);
        assert_eq!(github.contains("::error"), unread, "{github}");
        let brief = render::brief(&after).to_string();
        assert_eq!(count > 0, brief.contains("checked by hand"), "{brief}");
    }
    assert!(all > 10, "{all}");
}

#[test]
fn one_missing_entry_still_fails() {
    for example in EXAMPLES {
        let blocks = printed(&check(example, None));
        for missing in 0..blocks.len() {
            let mut rest = blocks.clone();
            rest.remove(missing);
            let name = format!("{example}-{missing}");
            let after = check(example, Some(read(&name, &with_reasons(&rest)).unwrap()));
            assert_eq!(after.exit_code(), 1, "{example}: {}", blocks[missing]);
            assert!(!after.firmware[0].issues().is_empty());
        }
    }
}

#[test]
fn a_result_that_changed_is_a_problem_again() {
    let before = check("task-stacks", None);
    let blocks = printed(&before);
    let small = blocks.iter().find(|b| b.contains("B too small"));
    let small = small.expect("a stack that is too small");
    let number: String = {
        let end = small.find(" B too small").unwrap();
        let start = small[..end].rfind(' ').unwrap() + 1;
        small[start..end].to_owned()
    };
    // Accepted when it was one byte less.
    let less = number.replace(',', "").parse::<u32>().unwrap() - 1;
    let old = small.replace(&format!("{number} B"), &format!("{less} B"));
    assert_ne!(&old, small);
    let after = check(
        "task-stacks",
        Some(read("less", &with_reasons(&[old])).unwrap()),
    );
    assert_eq!(after.firmware[0].issues().len(), blocks.len());
    assert_eq!(after.not_accepted.len(), 1);
    assert!(after.not_accepted[0].contains(".txt:1: no result is like"));
    let text = render::checks(&after, false, Format::Text);
    assert!(text.contains("no result is like"), "{text}");
}

#[test]
fn addresses_places_and_line_breaks_may_differ() {
    let blocks = printed(&check("dma", None));
    let one = blocks.iter().find(|b| b.contains("0x1000")).unwrap();
    let moved = one.replace("0x1000", "0x2000").replace(". ", ".\n      ");
    let moved = format!("# known\n\n{moved}\n    At other.c:999\n    Reason: a\n    b\n");
    let after = check("dma", Some(read("moved", &moved).unwrap()));
    assert_eq!(after.firmware[0].accepted.len(), 1);
    assert_eq!(after.firmware[0].accepted[0].reason, "a b");
    assert_eq!(after.not_accepted, [""; 0]);
}

/// A second result that looks the same may be a new one.
#[test]
fn two_equal_results_need_two_entries() {
    let mut checks = check("dma", None);
    let row = checks.firmware[0].dma.as_mut().unwrap();
    let double = row.rows.iter().find(|r| !r.issues.is_empty()).unwrap();
    let double = double.clone();
    row.rows.push(double);
    let blocks = printed(&checks);
    let twice = blocks
        .iter()
        .find(|b| blocks.iter().filter(|o| o == b).count() == 2);
    let twice = twice.unwrap().clone();
    let once = read("once", &with_reasons(std::slice::from_ref(&twice))).unwrap();
    let count = checks.firmware[0].issues().len();
    once.apply(&mut checks);
    assert_eq!(checks.firmware[0].issues().len(), count);
    assert!(checks.firmware[0].accepted.is_empty());
    let note = checks.firmware[0].notes.concat();
    assert!(note.contains("None was accepted"), "{note}");
    let both = read("both", &with_reasons(&[twice.clone(), twice])).unwrap();
    both.apply(&mut checks);
    assert_eq!(checks.firmware[0].issues().len(), count - 2);
}

#[test]
fn a_list_that_is_not_clear_is_refused() {
    let whole = "[SEMIHOSTING] main\n  text\n  Reason: ok\n";
    assert_eq!(read("whole", whole).unwrap().entries.len(), 1);
    assert_eq!(read("empty", "# nothing yet\n").unwrap().entries.len(), 0);
    for (at, (text, wanted)) in [
        ("[SEMIHOSTING] main\n  text\n", "needs a line with Reason:"),
        (
            "[SEMIHOSTING] main\n  text\n  Reason:  \n",
            "needs a line with Reason:",
        ),
        ("[SEMIHOSTING] main\n  Reason: ok\n", "needs the message"),
        ("[SEMIHOSTING]\n  text\n  Reason: ok\n", "needs the name"),
        ("[SEMIHOSTNG] main\n  text\n  Reason: ok\n", "not a result"),
        ("[FAIL] firmware.elf\n", "not a result"),
        ("[OK] main\n  text\n  Reason: ok\n", "not a result"),
        ("text\n", "expected a result"),
        (
            "[SEMIHOSTING] main\n  text\n  Reason: ok\n\n  more\n",
            "text after",
        ),
        (
            "[SEMIHOSTING] main\n  text\n[FPU_OFF] main\n  text\n  Reason: ok\n",
            "line 1",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let error = read(&format!("bad{at}"), text).unwrap_err();
        assert!(error.contains(wanted), "{text}: {error}");
    }
    assert!(Accepted::read("no-such-list.txt").is_err());
}

/// What was not checked, and firmware that does not fit, still fail.
#[test]
fn only_results_can_be_accepted() {
    let accepted = read("none", "").unwrap();
    let options = Options {
        mcu: Some(stackcheck::mcu::find("STM32F030R8").unwrap()),
        accepted: Some(accepted),
        ..Options::default()
    };
    let checks = folder::check("examples/build/pointers/firmware.elf", &options).unwrap();
    assert!(checks.firmware[0].fits.is_some() && !checks.firmware[0].fits());
    assert_eq!(checks.exit_code(), 1);
    let error = read("fit", "[WRONG_CORE] STM32F030R8\n x\n Reason: y\n").unwrap_err();
    assert!(error.contains("not a result"), "{error}");
}

#[test]
fn the_web_pages_and_agents_show_them() {
    use stackcheck::puncover::{collector::Collector, server};
    let mut blocks = printed(&check("heap", None));
    blocks.truncate(1);
    let entry = with_reasons(&blocks).replace("Reason: checked by", "Reason: checked by <b>");
    let mut checks = check("heap", Some(read("web", &entry).unwrap()));
    let elf = stackcheck::elf::Elf::read("examples/build/heap/firmware.elf").unwrap();
    let mut model = Collector::from_elf(elf, None).unwrap();
    model.checked = checks.firmware.pop();
    let page = |address: &str| {
        let answer = server::respond(&model, "GET", address, "");
        String::from_utf8(answer.body).unwrap()
    };
    let first = page("/");
    assert!(first.contains("1 accepted</a>"), "{first}");
    let problems = page("/problems/");
    assert!(
        problems.contains("<p>Accepted: checked by &lt;b&gt; hand</p>"),
        "{problems}"
    );

    // The list must lie below the root folder, as everything else.
    let mut server = stackcheck::mcp::Server::new("examples/build").unwrap();
    let start = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
    server.answer(start.as_bytes()).unwrap();
    let ask = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"check","arguments":{"path":"heap","accept":"../../README.md"}}}"#;
    let answer = server.answer(ask.as_bytes()).unwrap();
    assert!(answer.contains("below the root"), "{answer}");
}
