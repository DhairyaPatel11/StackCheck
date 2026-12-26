//! Every diagnostic, on small synthetic firmware.

mod common;
use common::{elf, file, func, local, report, Symbol};
use stackcheck::compare::compare;
use stackcheck::elf::Elf;
use stackcheck::render::{self, Format};
use stackcheck::report::Report;
use stackcheck::su::StackUsage;
use stackcheck::verify::{verify, Finding, Status, Target};

fn firmware(symbols: &[Symbol]) -> Elf {
    Elf::parse(elf(&[0; 64], symbols)).unwrap()
}

fn parse(text: &str) -> Report {
    Report::parse(text.as_bytes(), None).unwrap()
}

fn su(files: &[(&str, &str)]) -> StackUsage {
    let mut usage = StackUsage::default();
    for (origin, text) in files {
        usage.add(origin, text).unwrap();
    }
    usage
}

fn one(elf: &Elf, text: &str, target: &str, usage: Option<&StackUsage>) -> Finding {
    let target = Target::parse(target).unwrap();
    verify(elf, &parse(text), &[target], usage, false)
        .unwrap()
        .remove(0)
}

fn statuses(finding: &Finding) -> Vec<Status> {
    finding.issues.iter().map(|i| i.status).collect()
}

#[test]
fn usage_equal_to_the_budget_passes_and_one_more_byte_fails() {
    let elf = firmware(&[func("f", 0, 2)]);
    let text = report(&[("f", Some(48), &[("f", Some(48))])]);
    assert_eq!(one(&elf, &text, "f", None).status(), Status::Ok);
    let over = one(&elf, &text, "f:::47", None);
    assert_eq!(statuses(&over), [Status::OverBudget]);
    assert_eq!(over.budget, Some(47), "the command line wins");
}

#[test]
fn an_ambiguous_name_fails_even_under_budget() {
    let elf = firmware(&[file("a.c"), local("p", 0, 2), file("b.c"), local("p", 2, 2)]);
    let text = report(&[("p", Some(128), &[("p", Some(32))])]);
    let finding = one(&elf, &text, "p", None);
    assert_eq!(statuses(&finding), [Status::Ambiguous]);
    assert_eq!(finding.candidates.len(), 2);
}

#[test]
fn missing_symbols_and_missing_reports_are_told_apart() {
    let elf = firmware(&[func("f", 0, 2)]);
    let text = report(&[("gone", None, &[("gone", Some(8))])]);
    assert_eq!(
        statuses(&one(&elf, &text, "gone", None)),
        [Status::MissingSymbol]
    );
    assert_eq!(
        statuses(&one(&elf, &text, "f", None)),
        [Status::MissingReport]
    );
    assert_eq!(
        statuses(&one(&elf, &text, "typo", None)),
        [Status::MissingSymbol, Status::MissingReport]
    );
}

#[test]
fn an_unknown_frame_is_not_counted_as_zero() {
    let elf = firmware(&[func("f", 0, 2)]);
    let text = report(&[("f", Some(99), &[("f", Some(8)), ("lib", None)])]);
    let finding = one(&elf, &text, "f", None);
    assert_eq!(statuses(&finding), [Status::UnknownFrame]);
    assert!(finding.issues[0].message.contains("lib"));
}

#[test]
fn a_raw_name_that_differs_is_unverified() {
    let elf = firmware(&[func("f", 0, 2)]);
    let text =
        report(&[("f", None, &[("f", Some(8))])]).replace(r#""name":"f""#, r#""name":"_Z1fv""#);
    assert_eq!(
        statuses(&one(&elf, &text, "f", None)),
        [Status::UnverifiedName]
    );
}

#[test]
fn addresses_in_a_report_expose_a_stale_report() {
    let elf = firmware(&[func("f", 0, 2)]);
    let text = |address: u32| {
        report(&[("f", None, &[("f", Some(8))])]).replace(
            r#""timestamp":"t""#,
            &format!(r#""timestamp":"t","functions":[{{"name":"f","address":{address}}}]"#),
        )
    };
    assert_eq!(
        one(&elf, &text(0x0800_0000), "f", None).status(),
        Status::Ok
    );
    assert_eq!(
        one(&elf, &text(0x0800_0010), "f", None).status(),
        Status::StaleReport
    );
}

#[test]
fn a_frame_size_no_su_file_contains_is_stale() {
    let elf = firmware(&[func("f", 0, 2)]);
    let text = report(&[("f", None, &[("f", Some(8))])]);
    let fresh = su(&[("a.su", "a.c:1:1:f\t8\tstatic")]);
    let changed = su(&[("a.su", "a.c:1:1:f\t4\tstatic")]);
    assert_eq!(one(&elf, &text, "f", Some(&fresh)).status(), Status::Ok);
    assert_eq!(
        statuses(&one(&elf, &text, "f", Some(&changed))),
        [Status::StaleReport]
    );
}

#[test]
fn a_variable_length_frame_is_unbounded() {
    let elf = firmware(&[func("f", 0, 2)]);
    let text = report(&[("f", None, &[("f", Some(8))])]);
    let open = su(&[("a.su", "a.c:1:1:f\t8\tdynamic")]);
    let capped = su(&[("a.su", "a.c:1:1:f\t8\tdynamic,bounded")]);
    assert_eq!(
        statuses(&one(&elf, &text, "f", Some(&open))),
        [Status::UnboundedFrame]
    );
    assert_eq!(one(&elf, &text, "f", Some(&capped)).status(), Status::Ok);
}

#[test]
fn same_file_names_matter_only_when_the_sizes_differ() {
    let elf = firmware(&[func("f", 0, 2)]);
    let text = report(&[("f", None, &[("f", Some(8))])]);
    let differ = su(&[
        ("a/u.su", "u.c:1:1:f\t8\tstatic"),
        ("b/u.su", "u.c:1:1:g\t200\tstatic"),
    ]);
    let equal = su(&[
        ("a/u.su", "u.c:1:1:f\t8\tstatic"),
        ("b/u.su", "u.c:1:1:g\t8\tstatic"),
    ]);
    assert_eq!(
        statuses(&one(&elf, &text, "f", Some(&differ))),
        [Status::AmbiguousFrame]
    );
    assert_eq!(one(&elf, &text, "f", Some(&equal)).status(), Status::Ok);
}

/// `f` at 0 calls or jumps to `g` at 16.
fn caller(jump: bool) -> Elf {
    let mut code = [0u8; 64];
    let second: u16 = if jump { 0xb806 } else { 0xf806 };
    code[..2].copy_from_slice(&0xf000u16.to_le_bytes());
    code[2..4].copy_from_slice(&second.to_le_bytes());
    Elf::parse(elf(&code, &[func("f", 0, 4), func("g", 16, 2)])).unwrap()
}

#[test]
fn a_callee_missing_from_the_report_is_found_in_the_machine_code() {
    let usage = su(&[("a.su", "a.c:1:1:f\t8\tstatic\na.c:2:1:g\t200\tstatic")]);
    let short = report(&[("f", None, &[("main", Some(4)), ("f", Some(8))])]);
    let full = report(&[("f", None, &[("f", Some(8)), ("g", Some(200))])]);
    let finding = one(&caller(false), &short, "f", Some(&usage));
    assert_eq!(statuses(&finding), [Status::Underreported]);
    assert!(finding.issues[0].message.contains("208 B: f -> g"));
    assert_eq!(
        one(&caller(false), &full, "f", Some(&usage)).status(),
        Status::Ok
    );
}

#[test]
fn a_tail_call_does_not_add_the_released_frame() {
    let usage = su(&[("a.su", "a.c:1:1:f\t8\tstatic\na.c:2:1:g\t200\tstatic")]);
    let text = report(&[("f", None, &[("f", Some(8))])]);
    let finding = one(&caller(true), &text, "f", Some(&usage));
    assert!(finding.issues[0].message.contains("at least 200 B"));
}

#[test]
fn recursion_terminates() {
    // f and g call each other.
    let mut code = [0u8; 64];
    code[..4].copy_from_slice(&[0x00, 0xf0, 0x06, 0xf8]); // 0: bl 16
    code[16..20].copy_from_slice(&[0xff, 0xf7, 0xf6, 0xff]); // 16: bl 0
    let elf = Elf::parse(elf(&code, &[func("f", 0, 4), func("g", 16, 4)])).unwrap();
    let usage = su(&[("a.su", "a.c:1:1:f\t8\tstatic\na.c:2:1:g\t16\tstatic")]);
    let graph = stackcheck::calls::CallGraph::new(&elf, &usage);
    assert_eq!(graph.depth(0x0800_0000).unwrap().bytes, 24);
}

#[test]
fn checking_nothing_is_an_error_not_a_pass() {
    let elf = firmware(&[func("f", 0, 2)]);
    assert!(verify(&elf, &parse(&report(&[])), &[], None, false).is_err());
    let twice = [Target::parse("f").unwrap(), Target::parse("f:::9").unwrap()];
    assert!(verify(&elf, &parse(&report(&[])), &twice, None, false).is_err());
    assert!(Target::parse("f:::lots").is_err());
    assert!(Target::parse(":::9").is_err());
}

#[test]
fn compare_reports_growth_removal_and_budgets() {
    let old = parse(&report(&[
        ("grew", None, &[("grew", Some(10))]),
        ("same", None, &[("same", Some(10))]),
        ("gone", Some(64), &[("gone", Some(10))]),
    ]));
    let new = parse(&report(&[
        ("grew", None, &[("grew", Some(30))]),
        ("same", None, &[("same", Some(10))]),
        ("fresh", Some(5), &[("fresh", Some(10))]),
    ]));
    let results = |max| -> Vec<_> {
        let rows = compare(&old, &new, None, None, max, false).unwrap();
        rows.iter().map(|r| (r.result, r.change())).collect()
    };
    assert_eq!(
        results(Some(19)),
        [
            ("GREW", Some(20)),
            ("OK", Some(0)),
            ("OVER_BUDGET", None),
            ("REMOVED", None)
        ]
    );
    assert_eq!(results(Some(20))[0].0, "OK");
    assert_eq!(results(None)[0].0, "OK");
}

#[test]
fn hostile_names_cannot_inject_markup_or_commands() {
    let elf = firmware(&[func("f", 0, 2)]);
    let name = "x\n::error::pwned|<b>";
    let target = Target::parse(name).unwrap();
    let found = verify(&elf, &parse(&report(&[])), &[target], None, false).unwrap();
    let github = render::findings(&found, &[], Format::Github);
    assert!(!github.contains("\n::error::pwned"), "{github}");
    let markdown = render::findings(&found, &[], Format::Markdown);
    assert!(!markdown.contains("|<b>"), "{markdown}");
    assert!(!markdown.contains("\n::error"), "{markdown}");
}

/// Two static `p`, 8 B in a.c and 200 B in b.c, and a report for `size`.
fn pick(target: &str, size: u64, usage: bool) -> Finding {
    let elf = firmware(&[file("a.c"), local("p", 0, 2), file("b.c"), local("p", 2, 2)]);
    let text = report(&[("p", Some(128), &[("p", Some(size))])]);
    let files = su(&[
        ("a.su", "a.c:1:1:p\t8\tstatic"),
        ("b.su", "b.c:1:1:p\t200\tstatic"),
    ]);
    one(&elf, &text, target, usage.then_some(&files))
}

#[test]
fn a_file_picks_one_function_when_frame_sizes_prove_it() {
    let small = pick("a.c:p", 8, true);
    assert_eq!((small.status(), small.candidates.len()), (Status::Ok, 1));
    assert_eq!(small.target, "a.c:p");
    assert_eq!(statuses(&pick("b.c:p", 200, true)), [Status::OverBudget]);
    assert_eq!(pick("b.c:p:::200", 200, true).status(), Status::Ok);
}

#[test]
fn a_number_for_the_other_function_never_passes() {
    let finding = pick("b.c:p", 8, true);
    assert_eq!(statuses(&finding), [Status::WrongFunction]);
    assert!(finding.issues[0].message.contains("at least 200 B"));
    // Not "over budget": 200 B is not this function's number.
    assert_eq!(statuses(&pick("a.c:p", 200, true)), [Status::WrongFunction]);
}

#[test]
fn a_file_without_proof_stays_ambiguous() {
    assert_eq!(statuses(&pick("a.c:p", 8, false)), [Status::Ambiguous]);
    let elf = firmware(&[file("a.c"), local("p", 0, 2), file("b.c"), local("p", 2, 2)]);
    let text = report(&[("p", None, &[("p", Some(8))])]);
    let equal = su(&[
        ("a.su", "a.c:1:1:p\t8\tstatic"),
        ("b.su", "b.c:1:1:p\t8\tstatic"),
    ]);
    let partial = su(&[("a.su", "a.c:1:1:p\t8\tstatic")]);
    for usage in [&equal, &partial] {
        let finding = one(&elf, &text, "a.c:p", Some(usage));
        assert_eq!(statuses(&finding), [Status::Ambiguous]);
    }
    assert_eq!(statuses(&pick("c.c:p", 8, true)), [Status::MissingSymbol]);
}

#[test]
fn a_global_function_finds_its_file_in_the_su_files() {
    let elf = firmware(&[func("f", 0, 2)]);
    let text = report(&[("f", None, &[("f", Some(8))])]);
    let usage = su(&[("a.su", "a.c:1:1:f\t8\tstatic")]);
    assert_eq!(one(&elf, &text, "a.c:f", Some(&usage)).status(), Status::Ok);
    let unknown = one(&elf, &text, "a.c:f", None);
    assert_eq!(statuses(&unknown), [Status::MissingSymbol]);
    assert!(unknown.issues[0].message.contains("--su-dir"));
}

#[test]
fn cpp_scopes_are_not_mistaken_for_files() {
    let target = Target::parse("Sensor::poll:::64").unwrap();
    assert_eq!((target.file, target.name.as_str()), (None, "Sensor::poll"));
    let target = Target::parse("sensor.c:process:::64").unwrap();
    assert_eq!(
        (target.label().as_str(), target.budget),
        ("sensor.c:process", Some(64))
    );
    assert!(Target::parse("sensor.c:").is_err());
}

/// `f` holds the given instructions; `g` at 16 calls back to `f` or not.
fn limited(first: [u16; 2], g_calls_f: bool) -> (Finding, Finding) {
    let mut code = [0u8; 64];
    code[..2].copy_from_slice(&first[0].to_le_bytes());
    code[2..4].copy_from_slice(&first[1].to_le_bytes());
    if g_calls_f {
        code[16..20].copy_from_slice(&[0xff, 0xf7, 0xf6, 0xff]);
    }
    let elf = Elf::parse(elf(&code, &[func("f", 0, 4), func("g", 16, 4)])).unwrap();
    let text = parse(&report(&[("f", None, &[("f", Some(8))])]));
    let target = [Target::parse("f").unwrap()];
    let run = |strict| {
        verify(&elf, &text, &target, None, strict)
            .unwrap()
            .remove(0)
    };
    (run(false), run(true))
}

#[test]
fn function_pointers_and_recursion_are_noted_and_fail_when_strict() {
    let calls_g = [0xf000, 0xf806];
    for (code, back, word) in [
        ([0x4798, 0xbf00], false, "function pointers"), // blx r3
        (calls_g, true, "Recursion"),
        ([0xf7ff, 0xfffe], false, "Recursion"), // bl to itself
    ] {
        let (normal, strict) = limited(code, back);
        assert_eq!(normal.status(), Status::Ok);
        assert!(normal.notes[0].contains(word), "{:?}", normal.notes);
        assert_eq!(statuses(&strict), [Status::Unbounded]);
    }
    for code in [calls_g, [0x4770, 0xbf00], [0xe7fe, 0xbf00]] {
        // A plain call, `bx lr`, and an endless loop.
        let (normal, strict) = limited(code, false);
        assert!(normal.notes.is_empty(), "{:?}", normal.notes);
        assert_eq!(strict.status(), Status::Ok);
    }
}

/// A report as stackcheck-pages writes it: `(name, address, file, size)` frames,
/// the first of which is the requested function.
fn exact(key: &str, frames: &[(&str, u32, &str, u64)]) -> String {
    let list: Vec<String> = frames
        .iter()
        .map(|(name, address, file, size)| {
            format!(
                r#"{{"function":"{name}","name":"{name}","stack_size":{size},"address":{address},"file":"{file}"}}"#
            )
        })
        .collect();
    let total: u64 = frames.iter().map(|f| f.3).sum();
    format!(
        r#"{{"t":{{"stack_report":{{"{key}":{{"max_static_stack_size":{total},"address":{},"call_stack":[{}]}}}}}}}}"#,
        frames[0].1,
        list.join(",")
    )
}

fn two_files() -> (Elf, StackUsage) {
    let elf = firmware(&[file("a.c"), local("p", 0, 2), file("b.c"), local("p", 2, 2)]);
    let usage = su(&[
        ("out/a.su", "a.c:1:1:p\t16\tstatic\n"),
        ("out/b.su", "b.c:1:1:p\t200\tstatic\n"),
    ]);
    (elf, usage)
}

#[test]
fn an_address_settles_which_function_was_reported() {
    let (elf, usage) = two_files();
    let largest = exact("p", &[("p", 0x0800_0002, "src/b.c", 200)]);
    let finding = one(&elf, &largest, "p", Some(&usage));
    assert_eq!(finding.status(), Status::Ok);
    assert_eq!(finding.candidates[0].address, 0x0800_0002);
    assert!(finding.notes[0].contains("2 functions are called p"));

    let named = exact("a.c:p", &[("p", 0x0800_0000, "src/a.c", 16)]);
    assert_eq!(
        one(&elf, &named, "a.c:p", Some(&usage)).status(),
        Status::Ok
    );
}

#[test]
fn an_address_does_not_excuse_the_smaller_function() {
    let (elf, usage) = two_files();
    let smaller = exact("p", &[("p", 0x0800_0000, "src/a.c", 16)]);
    let finding = one(&elf, &smaller, "p", Some(&usage));
    assert_eq!(statuses(&finding), [Status::Ambiguous]);
    // Without .su files nobody knows which is larger.
    let largest = exact("p", &[("p", 0x0800_0002, "src/b.c", 200)]);
    assert_eq!(
        statuses(&one(&elf, &largest, "p", None)),
        [Status::Ambiguous]
    );
    let finding = one(&elf, &smaller, "b.c:p", Some(&usage));
    assert_eq!(statuses(&finding), [Status::WrongFunction]);
}

#[test]
fn an_address_must_exist_in_the_firmware() {
    let (elf, usage) = two_files();
    for (address, name) in [(0x0800_0010, "p"), (0x0800_0000, "q")] {
        let text = exact("p", &[(name, address, "src/a.c", 200)]);
        let finding = one(&elf, &text, "p", Some(&usage));
        assert_eq!(statuses(&finding), [Status::StaleReport]);
    }
    let too_large = exact("p", &[("p", 0, "a.c", 1)]).replace("\"address\":0", "\"address\":-1");
    assert!(Report::parse(too_large.as_bytes(), None).is_err());
}

#[test]
fn cpp_names_can_be_checked_by_address() {
    let elf = firmware(&[func("_Z1fi", 0, 2)]);
    let frame = r#""function":"f(int)","name":"_Z1fi","stack_size":8"#;
    let with = |extra: &str, top: &str| {
        format!(
            r#"{{"t":{{"stack_report":{{"f(int)":{{"max_static_stack_size":8{top},"call_stack":[{{{frame}{extra}}}]}}}}}}}}"#
        )
    };
    let address = r#","address":134217728"#;
    let finding = one(&elf, &with(address, address), "f(int)", None);
    assert_eq!(finding.status(), Status::Ok);
    let finding = one(&elf, &with("", ""), "f(int)", None);
    assert_ne!(finding.status(), Status::Ok);
}

#[test]
fn folders_in_the_report_settle_files_with_the_same_name() {
    let elf = firmware(&[func("a_task", 0, 2), func("b_task", 2, 2)]);
    let usage = su(&[
        ("out/a/util.su", "util.c:1:1:a_task\t16\tstatic\n"),
        ("out/b/util.su", "util.c:1:1:b_task\t200\tstatic\n"),
    ]);
    let check = |folder: &str| {
        let text = exact(
            "a_task",
            &[("a_task", 0x0800_0000, &format!("{folder}/util.c"), 16)],
        );
        statuses(&one(&elf, &text, "a_task", Some(&usage)))
    };
    assert_eq!(check("src/a"), []);
    assert_eq!(check("src/elsewhere"), [Status::AmbiguousFrame]);
}

#[test]
fn an_estimated_frame_is_mentioned_but_does_not_fail() {
    let elf = firmware(&[func("f", 0, 2)]);
    let compiler = exact("f", &[("f", 0x0800_0000, "a.c", 16)]);
    assert!(one(&elf, &compiler, "f", None).notes.is_empty());
    let estimated = compiler.replace(r#""file":"a.c""#, r#""file":"a.c","estimated":true"#);
    let finding = one(&elf, &estimated, "f", None);
    assert_eq!(finding.status(), Status::Ok);
    assert!(finding.notes[0].contains("no stack size for f"));
}

fn thumb(code: &[u16], size: u32) -> Elf {
    let mut bytes: Vec<u8> = code.iter().flat_map(|h| h.to_le_bytes()).collect();
    bytes.resize(64, 0);
    Elf::parse(elf(&bytes, &[func("f", 0, size)])).unwrap()
}

#[test]
fn saved_arguments_missing_from_su_files_are_found() {
    let usage = su(&[("a.su", "a.c:1:1:f\t16\tstatic\n")]);
    let text = report(&[("f", Some(16), &[("f", Some(16))])]);
    let check = |code: &[u16]| {
        let elf = thumb(code, 2 * code.len() as u32);
        let finding = one(&elf, &text, "f", Some(&usage));
        let message = finding.issues.first().map(|i| i.message.clone());
        (finding.status(), message.unwrap_or_default())
    };
    let low = |code: &[u16], bytes: u64| {
        let (status, message) = check(code);
        assert_eq!(status, Status::Underreported);
        assert!(
            message.contains(&format!("at least {bytes} B")),
            "{message}"
        );
    };
    // push {r0-r3}; push {r7, lr}; sub sp, #8
    low(&[0xb40f, 0xb580, 0xb082, 0x4770], 32);
    // push {lr}; sub.w sp, sp, #4992
    low(&[0xb500, 0xf5ad, 0x5d9c, 0x4770], 4996);
    // stmdb sp!, {r4-r8, lr}; subw sp, sp, #1028
    low(&[0xe92d, 0x41f0, 0xf2ad, 0x4d04, 0x4770], 1052);
    // push {r7, lr}; sub sp, #8 is what the .su file says.
    assert_eq!(check(&[0xb580, 0xb082, 0x4770]).0, Status::Ok);
    // Only certain growth counts: after a pop, a branch or `it eq`, stop.
    assert_eq!(check(&[0xb580, 0xbd80, 0xb084, 0xb084]).0, Status::Ok);
    assert_eq!(check(&[0xb580, 0xd000, 0xb084, 0x4770]).0, Status::Ok);
    assert_eq!(check(&[0xb580, 0xbf08, 0xb084, 0x4770]).0, Status::Ok);
}

#[test]
fn a_corrected_frame_is_matched_by_its_su_size() {
    let elf = thumb(&[0xb40f, 0xb580, 0xb082, 0x4770], 8);
    let usage = su(&[("out/a.su", "a.c:1:1:f\t16\tstatic\n")]);
    let plain = exact("f", &[("f", 0x0800_0000, "src/a.c", 32)]);
    let with = |field: &str| plain.replace(r#""file""#, &format!(r#"{field}"file""#));
    let status = |text: &str| one(&elf, text, "f", Some(&usage)).status();
    assert_eq!(status(&with(r#""su_size":16,"#)), Status::Ok);
    assert_eq!(status(&with(r#""su_size":12,"#)), Status::StaleReport);
    assert_eq!(status(&plain), Status::StaleReport);
    // It can only be lower than the size.
    for bad in [r#""su_size":32,"#, r#""su_size":"x","#] {
        assert!(Report::parse(with(bad).as_bytes(), None).is_err());
    }
}

/// `f` with the given code, 16 B in its `.su` line and in the report.
fn strict(code: &[u16]) -> Status {
    let elf = thumb(code, 2 * code.len() as u32);
    let usage = su(&[("a.su", "a.c:1:1:f\t16\tstatic\n")]);
    let text = report(&[("f", Some(16), &[("f", Some(16))])]);
    let target = Target::parse("f").unwrap();
    verify(&elf, &parse(&text), &[target], Some(&usage), true).unwrap()[0].status()
}

#[test]
fn a_reported_name_must_belong_to_the_reported_code() {
    let elf = firmware(&[func("work.constprop.0", 0, 2), func("other", 2, 2)]);
    let entry = |key: &str| exact(key, &[("work.constprop.0", 0x0800_0000, "a.c", 16)]);
    for good in ["work", "work.constprop.0"] {
        assert_eq!(one(&elf, &entry(good), good, None).status(), Status::Ok);
    }
    for bad in ["nonexistent", "other"] {
        let finding = one(&elf, &entry(bad), bad, None);
        assert_eq!(finding.status(), Status::WrongFunction, "{bad}");
    }
    let elf = firmware(&[func("_ZN6Sensor4pollEi", 0, 2)]);
    let entry = |key: &str| {
        exact(key, &[("_ZN6Sensor4pollEi", 0x0800_0000, "a.cpp", 16)]).replacen(
            r#""function":"_ZN6Sensor4pollEi""#,
            &format!(r#""function":"{key}""#),
            1,
        )
    };
    let good = "Sensor::poll(int)";
    assert_eq!(one(&elf, &entry(good), good, None).status(), Status::Ok);
    let bad = "Motor::poll(int)";
    assert_eq!(
        one(&elf, &entry(bad), bad, None).status(),
        Status::WrongFunction
    );
    let unclear = "Sensor::operator int()";
    assert_eq!(
        one(&elf, &entry(unclear), unclear, None).status(),
        Status::UnverifiedName
    );
}

#[test]
fn strict_finds_jumps_through_pointers() {
    let (push, nop) = (0xb510, 0xbf00);
    // bx r0, bx ip, blx r3, bxns r3
    for jump in [0x4700, 0x4760, 0x4798, 0x471c] {
        assert_eq!(strict(&[push, jump]), Status::Unbounded, "{jump:x}");
    }
    // pop {r4}; bx r3 and a value replaced after pop {r3}
    assert_eq!(strict(&[push, 0xbc10, 0x4718]), Status::Unbounded);
    assert_eq!(strict(&[push, 0xbc08, 0x4613, 0x4718]), Status::Unbounded);
    // ldr.w pc, [r3, #4]
    assert_eq!(strict(&[push, 0xf8d3, 0xf004]), Status::Unbounded);

    // Returns: bx lr, pop {r3} then bx r3, with add sp between, ldr pc, [sp], #4
    assert_eq!(strict(&[nop, 0x4770]), Status::Ok);
    assert_eq!(strict(&[push, 0xbc08, 0x4718]), Status::Ok);
    assert_eq!(strict(&[push, 0xbc08, 0xb004, 0x4718]), Status::Ok);
    assert_eq!(strict(&[nop, 0xf85d, 0xfb04]), Status::Ok);
    // A switch: ldr.w pc, [r2, r3, lsl #2]
    assert_eq!(strict(&[nop, 0xf852, 0xf023]), Status::Ok);
    // A long jump to the function itself: ldr.w pc, [pc, #0]
    assert_eq!(strict(&[nop, nop, 0xf8df, 0xf000, 1, 0x0800]), Status::Ok);
    assert_eq!(strict(&[nop, nop, 0xf8df, 0xffff]), Status::Unbounded);
}

/// `f` calls `g`, which the report leaves out.
fn calls_g(g: &str, gaps: &str) -> Status {
    let mut bytes = Vec::new();
    // bl g; bx lr; nop; g: bx lr
    for half in [0xf000u16, 0xf802, 0x4770, 0xbf00, 0x4770] {
        bytes.extend(half.to_le_bytes());
    }
    let elf = Elf::parse(elf(&bytes, &[func("f", 0, 6), func("g", 8, 2)])).unwrap();
    let usage = su(&[("a.su", &format!("a.c:1:1:f\t16\tstatic\n{g}"))]);
    let text = if gaps.is_empty() {
        report(&[("f", Some(99), &[("f", Some(16))])])
    } else {
        let text = exact("f", &[("f", 0x0800_0000, "a.c", 16)]);
        text.replacen(
            r#""call_stack""#,
            &format!(r#""gaps":{gaps},"call_stack""#),
            1,
        )
    };
    one(&elf, &text, "f", Some(&usage)).status()
}

fn gaps(unknown: &str, dynamic: &str) -> String {
    format!(
        r#"{{"unknown_stack":[{unknown}],"dynamic_stack":[{dynamic}],"indirect_calls":[],"recursion":[]}}"#
    )
}

#[test]
fn open_frames_beside_the_reported_path_are_found() {
    let fixed = "a.c:9:1:g\t0\tstatic\n";
    assert_eq!(calls_g(fixed, ""), Status::Ok);
    assert_eq!(calls_g(fixed, &gaps("", "")), Status::Ok);
    // From the .su files and the machine code
    assert_eq!(
        calls_g("a.c:9:1:g\t0\tdynamic\n", ""),
        Status::UnboundedFrame
    );
    assert_eq!(calls_g("a.c:9:1:g\t0\tdynamic,bounded\n", ""), Status::Ok);
    assert_eq!(calls_g("", ""), Status::UnknownFrame);
    // From the report
    assert_eq!(calls_g(fixed, &gaps("", r#""g""#)), Status::UnboundedFrame);
    assert_eq!(calls_g(fixed, &gaps(r#""g""#, "")), Status::UnknownFrame);
    // stackcheck-pages may know a size that .su files lack.
    assert_eq!(calls_g("", &gaps("", "")), Status::Ok);
    let bad = r#"{"gaps":{"unknown_stack":7},"max_static_stack_size":0,"call_stack":[]}"#;
    let bad = format!(r#"{{"t":{{"stack_report":{{"f":{bad}}}}}}}"#);
    assert!(Report::parse(bad.as_bytes(), None).is_err());
}

#[test]
fn a_minimum_does_not_prove_which_function_is_largest() {
    // Two functions called p: 200 B, and 16 B with the given last instruction.
    let status = |end: u16, qualifier: &str| {
        let bytes: Vec<u8> = [0x4770, end]
            .iter()
            .flat_map(|h: &u16| h.to_le_bytes())
            .collect();
        let symbols = [file("a.c"), local("p", 0, 2), file("b.c"), local("p", 2, 2)];
        let elf = Elf::parse(elf(&bytes, &symbols)).unwrap();
        let small = format!("b.c:1:1:p\t16\t{qualifier}\n");
        let usage = su(&[("a.su", "a.c:1:1:p\t200\tstatic\n"), ("b.su", &small)]);
        let text = exact("p", &[("p", 0x0800_0000, "a.c", 200)]);
        one(&elf, &text, "p", Some(&usage)).status()
    };
    assert_eq!(status(0x4770, "static"), Status::Ok);
    assert_eq!(status(0x4700, "static"), Status::Ambiguous);
    assert_eq!(status(0x4770, "dynamic"), Status::Ambiguous);
}

#[test]
fn candidates_listed_in_the_report_are_checked_too() {
    let elf = firmware(&[func("_Z4polli", 0, 2), func("_Z4pollc", 2, 2)]);
    let text = exact("poll", &[("_Z4polli", 0x0800_0000, "a.cpp", 16)]).replacen(
        r#""function":"_Z4polli""#,
        r#""function":"poll(int)""#,
        1,
    );
    assert_eq!(one(&elf, &text, "poll", None).status(), Status::Ok);
    let listed = r#""candidates":[{"address":134217728},{"address":134217730}],"call_stack""#;
    let text = text.replacen(r#""call_stack""#, listed, 1);
    assert_eq!(one(&elf, &text, "poll", None).status(), Status::Ambiguous);
}

#[test]
fn code_that_cannot_be_decoded_fails_only_when_strict() {
    let mut arm = func("f", 0, 4);
    arm.value -= 1; // no Thumb bit
    let elf = firmware(&[arm]);
    let usage = su(&[("a.su", "a.c:1:1:f\t16\tstatic\n")]);
    let text = report(&[("f", Some(16), &[("f", Some(16))])]);
    let finding = one(&elf, &text, "f", Some(&usage));
    assert_eq!(finding.status(), Status::Ok);
    assert!(finding.notes[0].contains("ARM-mode"));
    let target = Target::parse("f").unwrap();
    let all = verify(&elf, &parse(&text), &[target], Some(&usage), true).unwrap();
    assert_eq!(all[0].status(), Status::Unbounded);
}
