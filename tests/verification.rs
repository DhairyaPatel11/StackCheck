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
fn newer_puncover_addresses_expose_a_stale_report() {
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
