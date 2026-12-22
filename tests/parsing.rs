//! ELF, JSON, report and `.su` readers, including malformed input.

mod common;
use common::{elf, file, func, local, report, Symbol, BASE};
use stackcheck::calls::{decode, Branch};
use stackcheck::elf::{puncover_name, Elf};
use stackcheck::json::{self, Value};
use stackcheck::report::Report;
use stackcheck::su::StackUsage;

fn elf_error(data: Vec<u8>) -> String {
    Elf::parse(data).unwrap_err().to_string()
}

#[test]
fn thumb_bit_is_cleared() {
    let elf = Elf::parse(elf(&[0; 8], &[func("f", 4, 4)])).unwrap();
    assert_eq!(elf.functions[0].address, BASE + 4);
    assert!(elf.functions[0].thumb);
}

#[test]
fn static_functions_know_their_source_file_and_globals_do_not() {
    let symbols = [
        file("a.c"),
        local("f", 0, 2),
        file("b.c"),
        local("f", 2, 2),
        func("g", 4, 2),
    ];
    let elf = Elf::parse(elf(&[0; 8], &symbols)).unwrap();
    let sources: Vec<_> = elf.functions.iter().map(|f| f.source.as_deref()).collect();
    assert_eq!(sources, [Some("a.c"), Some("b.c"), None]);
}

#[test]
fn repeated_symbols_at_one_address_are_not_ambiguous() {
    let elf = Elf::parse(elf(&[0; 8], &[func("f", 0, 2), local("f", 0, 2)])).unwrap();
    assert_eq!(elf.functions.len(), 2);
    assert!(elf.ambiguous_names().is_empty());
    assert_eq!(elf.candidates("f").len(), 1);
}

#[test]
fn undefined_absolute_and_data_symbols_are_not_functions() {
    let symbols = [
        func("real", 0, 2),
        Symbol {
            section: 0,
            ..func("undefined", 2, 2)
        },
        Symbol {
            section: 0xfff1,
            ..func("absolute", 2, 2)
        },
        Symbol {
            info: 1 << 4 | 1,
            ..func("data", 2, 2)
        },
    ];
    let elf = Elf::parse(elf(&[0; 8], &symbols)).unwrap();
    assert_eq!(elf.functions.len(), 1);
}

#[test]
fn compiler_suffixes_collide_the_way_puncover_merges_them() {
    assert_eq!(puncover_name("work.constprop.0"), "work");
    assert_eq!(puncover_name(".hidden.part.1"), ".hidden");
    let symbols = [func("work", 0, 2), local("work.isra.0", 2, 2)];
    let elf = Elf::parse(elf(&[0; 8], &symbols)).unwrap();
    assert!(elf.ambiguous_names().is_empty());
    assert_eq!(elf.clone_collisions()["work"].len(), 2);
    assert_eq!(elf.candidates("work").len(), 2);
    assert_eq!(elf.candidates("work.isra.0").len(), 1);
}

#[test]
fn unsupported_elf_files_are_rejected_with_a_reason() {
    let good = elf(&[0; 8], &[func("f", 0, 2)]);
    let with = |at: usize, byte: u8| {
        let mut data = good.clone();
        data[at] = byte;
        elf_error(data)
    };
    assert!(elf_error(b"hello".to_vec()).contains("not an ELF"));
    assert!(elf_error(Vec::new()).contains("not an ELF"));
    assert!(with(4, 2).contains("32-bit"));
    assert!(with(5, 2).contains("little-endian"));
    assert!(with(18, 243).contains("ARM"));
    assert!(with(16, 1).contains("linked"));
    assert!(with(48, 2).contains("symbol table")); // section count hides it
    assert!(elf_error(elf(&[0; 8], &[])).contains("function symbols"));
}

#[test]
fn damaged_elf_files_never_panic() {
    let good = elf(&[0; 8], &[file("a.c"), local("f", 0, 8), func("g", 4, 4)]);
    let usage = StackUsage::default();
    for length in 0..good.len() {
        let _ = Elf::parse(good[..length].to_vec());
    }
    for at in 0..good.len() {
        for byte in [0, 1, 0x7f, 0x80, 0xff] {
            let mut data = good.clone();
            data[at] = byte;
            if let Ok(elf) = Elf::parse(data) {
                let graph = stackcheck::calls::CallGraph::new(&elf, &usage);
                for f in &elf.functions {
                    graph.depth(f.address);
                }
            }
        }
    }
}

#[test]
fn json_round_trips() {
    let text = r#"{"a":[1,-2,2.5,1e3,true,null],"b":"\u00e9\ud83d\ude00\n\"","c":{},"d":[]}"#;
    let value = json::parse(text.as_bytes()).unwrap();
    assert_eq!(value.get("b"), Some(&Value::Str("é😀\n\"".into())));
    assert_eq!(json::parse(value.to_string().as_bytes()).unwrap(), value);
}

#[test]
fn json_rejects_duplicate_keys_even_when_escaped() {
    let error = json::parse(br#"{"p":1, "\u0070":2}"#).unwrap_err();
    assert!(error.to_string().contains("duplicate key"), "{error}");
}

#[test]
fn json_rejects_malformed_text() {
    let deep = "[".repeat(100_000);
    for bad in [
        "",
        "{",
        "[1,]",
        "{\"a\"}",
        "01",
        "1.",
        "-",
        "\"\\x\"",
        "\"\n\"",
        "nul",
        "1 2",
        "\"\\ud800\"",
        "\"\\u12",
        "NaN",
        &deep,
    ] {
        assert!(json::parse(bad.as_bytes()).is_err(), "accepted {bad:.20}");
    }
    assert!(json::parse(b"\"\xff\"").is_err());
    assert!(json::parse(b"\xef\xbb\xbf{}").is_ok(), "PowerShell BOM");
}

fn report_error(text: &str) -> String {
    Report::parse(text.as_bytes(), None)
        .unwrap_err()
        .to_string()
}

#[test]
fn report_tag_must_be_chosen_when_there_are_several() {
    let body = r#"{"stack_report":{}}"#;
    let two = format!(r#"{{"x":{body},"y":{body}}}"#);
    assert!(report_error(&two).contains("--tag: x, y"));
    assert_eq!(Report::parse(two.as_bytes(), Some("y")).unwrap().tag, "y");
    assert!(Report::parse(two.as_bytes(), Some("z")).is_err());
    assert!(report_error("{}").contains("no tags"));
}

#[test]
fn malformed_report_entries_are_input_errors() {
    let good = report(&[("f", Some(9), &[("f", Some(8))])]);
    assert!(Report::parse(good.as_bytes(), None).is_ok());
    for (from, to, reason) in [
        (
            "\"max_static_stack_size\":8",
            "\"max_static_stack_size\":7",
            "add up",
        ),
        (
            "\"max_static_stack_size\":8",
            "\"max_static_stack_size\":8.0",
            "integer",
        ),
        ("\"max_static_stack_size\":8", "\"other\":8", "missing"),
        ("\"max_stack_size\":9", "\"max_stack_size\":-1", "integer"),
        ("\"max_stack_size\":9", "\"max_stack_size\":true", "integer"),
        ("\"stack_size\":8", "\"stack_size\":\"8\"", "stack_size"),
        ("\"function\":\"f\"", "\"function\":\"g\"", "own call_stack"),
        ("\"function\":\"f\"", "\"function\":3", "function"),
        ("\"stack_report\"", "\"nope\"", "no stack_report"),
    ] {
        let bad = good.replace(from, to);
        assert_ne!(bad, good);
        let error = report_error(&bad);
        assert!(error.contains(reason), "{reason}: {error}");
    }
}

#[test]
fn su_lines_parse_with_windows_paths_and_cpp_names() {
    let mut usage = StackUsage::default();
    usage
        .add(
            "x.su",
            "C:\\p\\a.c:3:43:process\t216\tstatic\n\
             /p/b.cpp:7:6:void N::f(int)\t16\tdynamic\r\n\
             c.c:1:2:g\t8\tdynamic,bounded\n",
        )
        .unwrap();
    let [a, b, c] = &usage.entries[..] else {
        panic!()
    };
    assert_eq!((a.file.as_str(), a.line, a.size), ("a.c", 3, 216));
    assert_eq!(b.function, "void N::f(int)");
    assert_eq!(
        [a.unbounded, b.unbounded, c.unbounded],
        [false, true, false]
    );
    assert!(usage.add("x.su", "garbage").is_err());
}

#[test]
fn thumb_branches_decode_like_objdump() {
    // Encodings and targets taken from GNU objdump output.
    let at = |address, h1, h2| decode(address, h1, Some(h2));
    // bl with J1=J2=1 and offset 0; then the largest backward step.
    assert_eq!(at(0x100, 0xf000, 0xf800), (4, Some(Branch::Call(0x104))));
    assert_eq!(at(0x104, 0xf7ff, 0xfffe), (4, Some(Branch::Call(0x104))));
    // 934: f7ff bba8  b.w 88
    assert_eq!(at(0x934, 0xf7ff, 0xbba8), (4, Some(Branch::Jump(0x88))));
    // 8e4: f000 f824  bl 930
    assert_eq!(at(0x8e4, 0xf000, 0xf824), (4, Some(Branch::Call(0x930))));
    // e7fe  b.n to itself; 4770  bx lr
    assert_eq!(at(0x20, 0xe7fe, 0), (2, Some(Branch::Jump(0x20))));
    assert_eq!(at(0x20, 0x4770, 0), (2, None));
    // f3bf 8f4f  dsb sy shares the conditional-branch space
    assert_eq!(at(0x20, 0xf3bf, 0x8f4f), (4, None));
    assert_eq!(decode(0x20, 0xf000, None), (4, None));
}

#[test]
fn sha256_matches_the_published_vectors() {
    use stackcheck::digest::sha256;
    for (input, expected) in [
        (
            &b""[..],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            b"abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
    ] {
        assert_eq!(sha256(input), expected);
    }
    assert_eq!(
        sha256(&vec![b'a'; 1_000_000]),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}
