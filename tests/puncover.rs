//! Tests of the Puncover port. The first group follows Puncover's own tests.

use stackcheck::json::Value;
use stackcheck::puncover::collector::{Collector, Kind};
use stackcheck::puncover::{cli, export, lines, server, Mode};
use std::path::{Path, PathBuf};

const COMPAT: Mode = Mode::Compat { windows: false };

/// `C:/p/f.c:9` or `/p/f.c:9`; both work in every mode the tests use.
fn nm(address: u32, size: u32, name: &str, place: &str) -> String {
    format!("{address:08x} {size:08x} T {name}\t{place}\n")
}

/// A function that calls the given addresses.
fn code(address: u32, name: &str, calls: &[(u32, &str)]) -> String {
    let mut text = format!("{address:08x} <{name}>:\n{name}():\n");
    let mut at = address;
    for (to, label) in calls {
        text += &format!(" {at:x}:\tf000 f824 \tbl\t{to:x} <{label}>\n");
        at += 4;
    }
    text + &format!(" {at:x}:\t4770      \tbx\tlr\n\n")
}

fn build(mode: Mode, assembly: &str, sizes: &str) -> Collector {
    let mut collector = Collector::new(mode, false);
    collector.parse_assembly(assembly);
    collector.parse_sizes(sizes);
    collector.enhance(Path::new("/project")).unwrap();
    collector
}

fn id(collector: &Collector, address: u64) -> usize {
    collector.at_address(address).unwrap()
}

/// Writes `.su` files into a fresh folder.
fn su_files(test: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = std::fs::remove_dir_all(&dir);
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// Two files called util.c, each with its own `work`, and a third function
/// that calls an optimised copy.
fn same_names(mode: Mode, test: &str) -> Collector {
    let assembly = code(0x100, "a_task", &[(0x300, "work")])
        + &code(0x200, "b_task", &[(0x400, "work.constprop.0")])
        + &code(0x300, "work", &[])
        + &code(0x400, "work.constprop.0", &[]);
    let sizes = nm(0x100, 6, "a_task", "/project/a/util.c:9")
        + &nm(0x200, 6, "b_task", "/project/b/util.c:9")
        + &nm(0x300, 2, "work", "/project/a/util.c:2")
        + &nm(0x400, 2, "work.constprop.0", "/project/b/util.c:2");
    let mut collector = build(mode, &assembly, &sizes);
    let dir = su_files(
        test,
        &[
            (
                "a/util.su",
                "util.c:2:5:work\t16\tstatic\nutil.c:9:5:a_task\t8\tstatic\n",
            ),
            (
                "b/util.su",
                "util.c:2:5:work.constprop\t200\tstatic\nutil.c:9:5:b_task\t8\tstatic\n",
            ),
        ],
    );
    collector.read_stack_usage(&dir).unwrap();
    collector.build_call_trees();
    collector
}

fn report(collector: &Collector, requests: &[&str]) -> (Value, Vec<String>) {
    let requests: Vec<String> = requests.iter().map(|r| (*r).to_owned()).collect();
    export::stack_report(collector, &requests, &[]).unwrap()
}

fn total(report: &Value, name: &str) -> u64 {
    let entry = report.get(name).unwrap();
    entry
        .get("max_static_stack_size")
        .unwrap()
        .as_u64()
        .unwrap()
}

#[test]
fn reads_nm_lines() {
    let line = "00000550 00000034 T main\t/p/build/../src/main.c:25";
    for mode in [COMPAT, Mode::Fixed] {
        let found = lines::size(line, mode).unwrap();
        assert_eq!((found.address, found.size, found.name), (0x550, 52, "main"));
        assert_eq!(found.place, Some(("/p/build/../src/main.c", 25)));
        assert_eq!(lines::size("0000059c D __dso_handle", mode), None);
        assert_eq!(lines::size("U __preinit_array_end", mode), None);
    }
    // 0.8.0 on Windows wants a drive letter, and elsewhere ignores one.
    assert_eq!(lines::size(line, Mode::Compat { windows: true }), None);
    let windows = "00000550 00000034 T main\tC:/src/main.c:25";
    assert_eq!(lines::size(windows, COMPAT).unwrap().place, None);
    let place = lines::size(windows, Mode::Fixed).unwrap().place;
    assert_eq!(place, Some(("C:/src/main.c", 25)));
}

#[test]
fn keeps_the_whole_name_of_a_copy() {
    let line = "00000098 <work.constprop.0>:";
    assert_eq!(lines::function_start(line, COMPAT).unwrap().2, "work");
    let fixed = lines::function_start(line, Mode::Fixed).unwrap().2;
    assert_eq!(fixed, "work.constprop.0");
    assert_eq!(
        lines::function_start(" 98:\t4770 \tbx\tlr", Mode::Fixed),
        None
    );
}

#[test]
fn assembly_ends_at_the_next_symbol() {
    let text = "\n00000098 <f>:\n/path/to.c:8\nf():\n  98:\ta8a8a8a8 \t.word\t0xa8a8a8a8\n\n0000009c <.LC1>:\n.LC1():\n  9c:\tb570      \tpush\t{r4, r5, r6, lr}\n";
    let c = build(Mode::Fixed, text, "");
    let f = &c.symbols[id(&c, 0x98)];
    assert_eq!(f.asm.len(), 2);
    assert_eq!((f.size, f.line), (Some(4), Some(8)));
    assert_eq!(f.path, "path/to.c");
    assert_eq!(c.symbols[id(&c, 0x9c)].name, ".LC1");
}

#[test]
fn counts_code_bytes() {
    assert_eq!(lines::code_bytes("dynamic_stack2():"), 0);
    assert_eq!(lines::code_bytes(" 88e:\t4668      \tmov\tr0, sp"), 2);
    assert_eq!(lines::code_bytes(" 88a:\tebad 0d03 \tsub.w\tsp, sp, r3"), 4);
    assert_eq!(lines::code_bytes("878:\t000001ba \t.word\t0x000001ba"), 4);
}

#[test]
fn recognises_calls() {
    let target = |line| lines::branch_target(line, false, Mode::Fixed);
    assert_eq!(target(" 89e:\te9d3 0100 \tldrd\tr0, r1, [r3]"), None);
    assert_eq!(target("934:\tf7ff bba8 \tb.w\t88 <jump>"), Some(0x88));
    assert_eq!(target("8e4:\tf000 f824 \tbl\t930 <app_log>"), Some(0x930));
    assert_eq!(target("6c6:\td202      \tbcs.n\t88 <f+0x6e>"), Some(0x88));
    let data = " 805bbac:\t2471 0805 b64b 0804 b3c9 0804 b459 0804     q$..K.......Y...";
    assert_eq!(target(data), None);
    // `bic` starts with b but is not a branch.
    assert_eq!(target(" 10:\tf000 0101 \tbic\t930 <x>"), None);

    let riscv = "80000130:\tee9ff0ef          \tjal\tra,80000018 <f>";
    assert_eq!(
        lines::branch_target(riscv, true, Mode::Fixed),
        Some(0x8000_0018)
    );
}

#[test]
fn recognises_indirect_calls() {
    let indirect = |line| lines::is_indirect_call(line, false, Mode::Fixed);
    assert!(indirect("805d83c:\t47b0      \tblx\tr6"));
    assert!(!indirect("8e4:\tf000 f824 \tblx\t930 <app_log>"));
    assert!(!indirect(" 89e:\te9d3 0100 \tldrd\tr0, r1, [r3]"));
}

#[test]
fn reads_stack_usage_lines() {
    let usage = |line| lines::stack_usage(line, Mode::Fixed);
    let found = usage("puncover.c:14:40:0\t16\tdynamic,bounded").unwrap();
    assert_eq!(
        (found.line, found.size, found.qualifiers),
        (14, 16, "dynamic,bounded")
    );
    let line =
        "C:/p/Print.cpp:34:8:virtual size_t Print::write(const uint8_t*, size_t)\t24\tstatic";
    let found = usage(line).unwrap();
    assert_eq!(found.path, "C:/p/Print.cpp");
    assert_eq!(
        found.function,
        "virtual size_t Print::write(const uint8_t*, size_t)"
    );
    assert_eq!(usage("nonsense"), None);
    // 0.8.0 ignores .cc files.
    let line = "a.cc:1:1:f()\t24\tstatic";
    assert!(usage(line).is_some());
    assert_eq!(lines::stack_usage(line, COMPAT), None);
}

#[test]
fn matches_cpp_names() {
    let same = |a, b| lines::simplified(a) == lines::simplified(b);
    for (a, b) in [
        ("size_t Print::println()", "Print::println()"),
        (
            "virtual size_t Print::write(const uint8_t*, size_t)",
            "Print::write(unsigned char const*, unsigned int)",
        ),
        (
            "static uint8_t i2c_t3::setRate_(i2cStruct*, uint32_t, i2c_rate)",
            "i2c_t3::setRate_(i2cStruct*, unsigned long, i2c_rate)",
        ),
        (
            "imu::Vector<3u> Adafruit_BNO055::getVector(Adafruit_BNO055::adafruit_vector_type_t)",
            "Adafruit_BNO055::getVector(Adafruit_BNO055::adafruit_vector_type_t)",
        ),
        (
            "uint8_t Adafruit_BMP280::read8(byte)",
            "Adafruit_BMP280::read8(unsigned char)",
        ),
        ("virtual Page::~Page()", "Page::~Page()"),
        (
            "virtual bool BasePage::processEvent(const Event&)",
            "BasePage::processEvent(Event const&)",
        ),
        (
            "bool SDCardTask::isLogging() const",
            "SDCardTask::isLogging() const",
        ),
    ] {
        assert!(
            same(a, b),
            "{a} | {b}\n{} | {}",
            lines::simplified(a),
            lines::simplified(b)
        );
    }
    assert!(!same("size_t Print::println(int)", "Print::println(char)"));
    assert!(!same(
        "void A::send(Stream*) const",
        "A::print(Stream*, bool) const"
    ));
}

#[test]
fn builds_callers_folders_and_siblings() {
    let assembly = code(0x98, "first", &[(0x9e, "second")]) + &code(0x9e, "second", &[]);
    let sizes =
        nm(0x98, 6, "first", "/project/src/a.c:1") + &nm(0x9e, 2, "second", "/x/../y/b.c:1");
    let c = build(Mode::Fixed, &assembly, &sizes);
    let (first, second) = (id(&c, 0x98), id(&c, 0x9e));
    assert_eq!(c.symbols[first].callees, [second]);
    assert_eq!(c.symbols[second].callers, [first]);
    assert_eq!(c.symbols[first].next, Some(second));
    assert_eq!(c.symbols[second].previous, Some(first));
    assert!(c.symbols[second].called_from_other_file);
    assert_eq!(c.symbols[second].path, "y/b.c");
    let folder = c.element("y").unwrap();
    assert_eq!(c.elements[folder].files.len(), 1);
    assert_eq!(c.symbols[first].kind, Some(Kind::Function));
}

#[test]
fn compat_repeats_the_mistakes_of_0_8_0() {
    let c = same_names(COMPAT, "compat");
    let (values, _) = report(&c, &["a_task", "b_task", "work"]);
    // One `work` gets no size, so its caller loses it from the path.
    let sum = total(&values, "a_task") + total(&values, "b_task");
    assert!(sum < 24 + 208, "{values}");
}

#[test]
fn fixed_separates_files_with_the_same_name() {
    let c = same_names(Mode::Fixed, "fixed");
    let (values, warnings) = report(&c, &["a_task", "b_task:::100"]);
    assert_eq!(total(&values, "a_task"), 24);
    assert_eq!(total(&values, "b_task"), 208);
    assert_eq!(warnings, Vec::<String>::new());
    let limit = values.get("b_task").unwrap().get("max_stack_size");
    assert_eq!(limit.unwrap().as_u64(), Some(100));
}

#[test]
fn fixed_reports_the_largest_of_several_and_says_so() {
    let c = same_names(Mode::Fixed, "largest");
    let (values, warnings) = report(&c, &["work", "a/util.c:work", "missing"]);
    assert_eq!(total(&values, "work"), 208);
    assert_eq!(total(&values, "a/util.c:work"), 24);
    assert!(warnings[0].contains("names 2 functions"), "{warnings:?}");
    assert!(warnings[1].contains("missing is not in the firmware"));
}

#[test]
fn unknown_sizes_stay_visible() {
    let assembly = code(0x100, "top", &[(0x200, "blob")]) + &code(0x200, "blob", &[]);
    let sizes = nm(0x100, 6, "top", "/project/a.c:1");
    for (mode, frames) in [(COMPAT, 1), (Mode::Fixed, 2)] {
        let mut c = build(mode, &assembly, &sizes);
        let dir = su_files("unknown", &[("a.su", "/project/a.c:1:1:top\t8\tstatic\n")]);
        c.read_stack_usage(&dir).unwrap();
        c.build_call_trees();
        let (values, _) = report(&c, &["top"]);
        let top = values.get("top").unwrap();
        assert_eq!(
            top.get("call_stack").unwrap().as_array().unwrap().len(),
            frames
        );
        if mode == Mode::Fixed {
            let unknown = top.get("gaps").unwrap().get("unknown_stack").unwrap();
            assert_eq!(unknown.as_array().unwrap()[0].as_str(), Some("blob"));
        }
    }
}

/// a -> b -> c -> a, and c -> leaf. Every member needs the same total.
#[test]
fn recursion_does_not_depend_on_the_start() {
    let assembly = code(0x100, "a", &[(0x200, "b")])
        + &code(0x200, "b", &[(0x300, "c")])
        + &code(0x300, "c", &[(0x100, "a"), (0x400, "leaf")])
        + &code(0x400, "leaf", &[]);
    let sizes = nm(0x100, 6, "a", "/project/a.c:1")
        + &nm(0x200, 6, "b", "/project/a.c:2")
        + &nm(0x300, 10, "c", "/project/a.c:3")
        + &nm(0x400, 2, "leaf", "/project/a.c:4");
    let mut c = build(Mode::Fixed, &assembly, &sizes);
    let su = "a.c:1:1:a\t10\tstatic\na.c:2:1:b\t20\tstatic\na.c:3:1:c\t30\tstatic\na.c:4:1:leaf\t5\tstatic\n";
    c.read_stack_usage(&su_files("cycle", &[("a.su", su)]))
        .unwrap();
    c.build_call_trees();
    let (values, _) = report(&c, &["a", "b", "c", "leaf"]);
    for name in ["a", "b", "c", "leaf"] {
        assert_eq!(total(&values, name), 65, "{name}");
        // The frames always add up to the total.
        let entry = values.get(name).unwrap();
        let frames = entry.get("call_stack").unwrap().as_array().unwrap();
        let sum: u64 = frames
            .iter()
            .map(|f| f.get("stack_size").unwrap().as_u64().unwrap())
            .sum();
        assert_eq!(sum, 65, "{name}");
        let recursion = entry.get("gaps").unwrap().get("recursion").unwrap();
        assert_eq!(recursion.as_array().unwrap().len(), 3);
    }
}

#[test]
fn template_copies_on_one_line_get_the_largest_size() {
    let assembly = code(0x100, "_Z1fILj4EEvv", &[]) + &code(0x200, "_Z1fILj9EEvv", &[]);
    let sizes = nm(0x100, 2, "_Z1fILj4EEvv", "/project/a.cpp:7")
        + &nm(0x200, 2, "_Z1fILj9EEvv", "/project/a.cpp:7");
    let mut c = build(Mode::Fixed, &assembly, &sizes);
    let su = "a.cpp:7:6:void f() [with unsigned int N = 4]\t32\tstatic\na.cpp:7:6:void f() [with unsigned int N = 9]\t56\tstatic\n";
    c.read_stack_usage(&su_files("template", &[("a.su", su)]))
        .unwrap();
    for address in [0x100, 0x200] {
        assert_eq!(c.symbols[id(&c, address)].stack_size, Some(56));
    }
}

#[test]
fn a_function_without_line_information_needs_a_unique_name() {
    let assembly = code(0x100, "merged", &[]) + &code(0x200, "other", &[]);
    let sizes =
        "00000100 00000002 T merged\n".to_owned() + &nm(0x200, 2, "other", "/project/a.c:1");
    let mut c = build(Mode::Fixed, &assembly, &sizes);
    let dir = su_files("merged", &[("a.su", "a.c:5:1:merged\t16\tstatic\n")]);
    c.read_stack_usage(&dir).unwrap();
    assert_eq!(c.symbols[id(&c, 0x100)].stack_size, Some(16));

    let mut c = build(Mode::Fixed, &assembly, &sizes);
    let su = "a.c:5:1:merged\t16\tstatic\nb.c:5:1:merged\t99\tstatic\n";
    c.read_stack_usage(&su_files("merged2", &[("a.su", su)]))
        .unwrap();
    assert_eq!(c.symbols[id(&c, 0x100)].stack_size, None);
}

#[test]
fn pages_link_to_the_right_function_and_escape_names() {
    let evil = "<script>alert(1)</script>";
    let assembly = code(0x100, "work", &[])
        + &code(0x200, "work", &[])
        + &code(0x300, "main", &[(0x100, "work"), (0x200, "work")])
        + &code(0x400, evil, &[]);
    let sizes = nm(0x100, 2, "work", "/project/a.c:1")
        + &nm(0x200, 2, "work", "/project/b.c:1")
        + &nm(0x300, 10, "main", "/project/main.c:1");
    let mut c = build(Mode::Fixed, &assembly, &sizes);
    c.build_call_trees();
    let get = |url: &str| {
        let answer = server::respond(&c, "GET", url, "");
        (answer.status, String::from_utf8(answer.body).unwrap())
    };
    let (status, page) = get("/path/main.c/main/");
    assert_eq!(status, 200);
    assert!(page.contains("href=\"/path/a.c/work/\"") && page.contains("href=\"/path/b.c/work/\""));
    // `main` calls functions whose stack use is not known.
    assert!(get("/all/").1.contains(">With calls</a>"));
    // Files outside any folder are listed too.
    assert!(get("/").1.contains("href=\"/path/main.c/\""));
    for url in ["/all/", "/all/?sort=code_desc", "/?sort=%22%3E%3Cscript%3E"] {
        let (status, page) = get(url);
        assert_eq!(status, 200);
        assert!(!page.contains("<script"), "{url}");
    }
    let pasted = server::respond(&c, "POST", "/rack/", "snippet=main+%3Cscript%3E%0Awork");
    let page = String::from_utf8(pasted.body).unwrap();
    assert!(!page.contains("<script") && page.contains("&lt;script&gt;"));
    assert!(page.contains("href=\"/path/main.c/main/\""));

    assert_eq!(get("/path/none/").0, 404);
    assert_eq!(get("/static/../Cargo.toml").0, 404);
    assert_eq!(get("/path/%ff%zz%/").0, 404);
    assert_eq!(server::respond(&c, "DELETE", "/", "").status, 405);
    for local in ["localhost:5000", "127.0.0.1", "[::1]:80", "LocalHost"] {
        assert!(server::is_local_host(local), "{local}");
    }
    for other in [
        "evil.example:5000",
        "127.0.0.1.evil.example",
        "localhost.evil",
        "",
    ] {
        assert!(!server::is_local_host(other), "{other}");
    }
    let redirect = server::respond(&c, "GET", "/symbol/main", "");
    assert_eq!(redirect.location.as_deref(), Some("/path/main.c/main/"));
}

#[test]
fn strange_input_never_panics() {
    let pieces = [
        "",
        "\n",
        "<",
        ">:",
        "00000098 <",
        "00000098 <>:",
        " 98:\t",
        " 98:\t4770é    \tbl\té <é>",
        "00000098 <é>:",
        "ffffffffffffffff ffffffffffffffff T x\t:",
        ":::",
        "a.c:1:2:f\t\t",
        "\t",
        "ffffffffffffffff <max>:",
        " ffffffffffffffff:\t4770      \tbl\tffffffffffffffff <max>",
        "/:é",
        "/x.c:99999999999999999999",
        "b.c:1:1:f\t99999999999999999999999\tstatic",
    ];
    for a in pieces {
        for b in pieces {
            let text = format!("{a}\n{b}{a}\n{a}{b}");
            for mode in [COMPAT, Mode::Compat { windows: true }, Mode::Fixed] {
                let mut c = build(mode, &text, &text);
                for line in text.lines() {
                    let _ = lines::stack_usage(line, mode);
                    let _ = lines::simplified(line);
                }
                c.build_call_trees();
                for symbol in c.functions() {
                    let _ = c.gaps(symbol);
                }
                let _ = server::respond(&c, "GET", "/all/", "");
                let _ = server::respond(&c, "POST", "/rack/", a);
            }
            let _ = cli::parse_config(&text);
        }
    }
}

#[test]
fn reads_config_files() {
    let text = "---\n# comment\ngcc_tools_base: 'C:/arm/bin/arm-none-eabi-'\ngenerate-report: true\nreport-max-static-stack-usage:\n  - main:::1024  # limit\n  - sensor.c:process\nadd-dynamic-calls: [a->b, c->d]\nport: 5001\n";
    let values = cli::parse_config(text).unwrap();
    let all = |name: &str| -> Vec<&str> {
        let found = values.iter().filter(|(n, _)| n == name);
        found.map(|(_, v)| v.as_str()).collect()
    };
    assert_eq!(all("gcc-tools-base"), ["C:/arm/bin/arm-none-eabi-"]);
    assert_eq!(
        all("report-max-static-stack-usage"),
        ["main:::1024", "sensor.c:process"]
    );
    assert_eq!(all("add-dynamic-calls"), ["a->b", "c->d"]);
    assert!(cli::parse_config("prot: 5").is_err());
    assert!(cli::parse_config("- x").is_err());
    assert!(cli::parse_config("add-dynamic-calls: [a->b").is_err());
}

#[test]
fn command_line_mistakes_are_errors() {
    let run = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        cli::run(&args)
    };
    assert!(run(&["--help"]).unwrap().contains("Heiko Behrens"));
    for args in [
        &["--nonsense"][..],
        &["--non-interactive"],
        &["x.elf", "--port", "99999"],
        &["x.elf", "--report-type", "xml"],
        &["x.elf", "--compat=mac"],
        &["x.elf", "--gcc-tools-base"],
        &[
            "x.elf",
            "--gcc-tools-base",
            "/none/arm-",
            "--non-interactive",
        ],
    ] {
        assert!(run(args).is_err(), "{args:?}");
    }
}

#[test]
fn formats_time() {
    assert_eq!(export::format_time(0), "1970-01-01T00:00:00+00:00");
    assert_eq!(
        export::format_time(951_782_400),
        "2000-02-29T00:00:00+00:00"
    );
    assert_eq!(
        export::format_time(1_798_761_599),
        "2026-12-31T23:59:59+00:00"
    );
}

/// One function made of `(instruction, operands)`, two bytes each, at 0x100,
/// followed by `after`. Jumps inside it are written `f+0x4`.
fn estimate(lines: &[(&str, &str)]) -> Option<(u64, Vec<String>, bool)> {
    let mut text = "00000100 <f>:\n".to_owned();
    let mut at = 0x100;
    for (name, operands) in lines {
        let operands = match operands.split_once("f+0x") {
            Some((_, to)) if name.starts_with('b') || name.starts_with("cb") => {
                let to = 0x100 + u32::from_str_radix(to.trim_end_matches('>'), 16).unwrap();
                let register = operands.split_once(',').map(|(r, _)| format!("{r}, "));
                format!(
                    "{}{to:x} <f+0x{:x}>",
                    register.unwrap_or_default(),
                    to - 0x100
                )
            }
            _ => (*operands).to_owned(),
        };
        text += &format!(" {at:x}:\tbf00      \t{name}\t{operands}\n");
        at += 2;
    }
    text += &format!("\n{}", code(at, "after", &[]));
    let mut c = build(Mode::Fixed, &text, "");
    c.build_call_trees();
    let found = c.estimate(id(&c, 0x100))?;
    let names = found
        .continues_in
        .iter()
        .map(|to| c.symbols[*to].name.clone());
    Some((found.size, names.collect(), found.indirect))
}

#[test]
fn estimates_follow_the_deepest_path() {
    let size = |lines: &[(&str, &str)]| estimate(lines).map(|(size, _, _)| size);
    // Two ways through, which never both run.
    assert_eq!(
        size(&[
            ("cbz", "r0, f+0x8"),
            ("push", "{r4, lr}"),
            ("sub", "sp, #8"),
            ("pop", "{r4, pc}"),
            ("push", "{r4, r5, r6, lr}"),
            ("pop", "{r4, r5, r6, pc}"),
        ]),
        Some(16)
    );
    // A loop that restores the stack, and one that does not.
    assert_eq!(
        size(&[
            ("push", "{r4}"),
            ("pop", "{r4}"),
            ("bne.n", "f+0x0"),
            ("bx", "lr")
        ]),
        Some(4)
    );
    assert_eq!(
        size(&[("push", "{r4}"), ("bne.n", "f+0x0"), ("bx", "lr")]),
        None
    );
    // A conditional pop may not happen.
    assert_eq!(
        size(&[
            ("push", "{r4}"),
            ("popeq", "{r4}"),
            ("push", "{r5}"),
            ("bx", "lr"),
        ]),
        Some(8)
    );
}

#[test]
fn estimates_refuse_what_they_cannot_follow() {
    for bad in [
        ("mov", "sp, r3"),
        ("sub.w", "sp, sp, r3"),
        ("msr", "MSP, r0"),
        ("mov", "pc, r3"),
        ("bl", "9000 <gone>"),
        (";", "<UNDEFINED> instruction: 0xffff"),
        ("le", "lr, 100 <f>"),
    ] {
        assert_eq!(estimate(&[bad, ("bx", "lr")]), None, "{bad:?}");
    }
    assert!(estimate(&[("mov", "r3, sp"), ("bx", "lr")]).is_some());
    // A line that cannot be read is not skipped.
    let text = code(0x100, "f", &[]) + " 102:\tb5 \tpush\t{lr}\n";
    assert_eq!(build(Mode::Fixed, &text, "").estimate(0), None);
    // The register of a large frame must hold one known value.
    let frame = |set: (&str, &str), between: (&str, &str)| {
        estimate(&[set, between, ("sub.w", "sp, sp, ip"), ("bx", "lr")]).map(|e| e.0)
    };
    let set = ("movw", "ip, #9000");
    assert_eq!(frame(set, ("movs", "r0, #1")), Some(9000));
    assert_eq!(frame(set, ("movt", "ip, #1")), None);
    assert_eq!(frame(set, ("ldr.w", "r0, [ip], #4")), None);
    assert_eq!(frame(set, ("blx", "r3")), None);
    assert_eq!(frame(set, ("bne.n", "f+0x4")), None);
    assert_eq!(frame(("movwne", "ip, #9000"), ("nop", "")), None);
}

#[test]
fn estimates_see_where_a_function_continues() {
    let leaves = |lines: &[(&str, &str)]| estimate(lines).unwrap();
    // Without a return, the next function runs too.
    let next = vec!["after".to_owned()];
    assert_eq!(leaves(&[("push", "{r4}")]), (4, next.clone(), false));
    assert_eq!(leaves(&[("bxeq", "lr")]).1, next);
    assert_eq!(leaves(&[("bx", "lr"), ("nop", "")]).1, Vec::<String>::new());
    // Into the middle of another function: `after+0x0` would be a known call.
    let inside = estimate(&[("b.n", "104 <after+0x2>")]);
    assert_eq!(inside.unwrap().1, next);
    // Return, tail call through a register
    assert!(!leaves(&[("pop", "{r3}"), ("bx", "r3")]).2);
    assert!(leaves(&[("movs", "r0, #0"), ("bx", "r3")]).2);
}

#[test]
fn estimates_fill_gaps_and_say_so() {
    let assembly = "00000100 <top>:\n 100:\tf000 f824 \tbl\t200 <blob>\n 104:\t4770      \tbx\tlr\n\n\
                    00000200 <blob>:\n 200:\tb530      \tpush\t{r4, r5, lr}\n 202:\tbd30      \tpop\t{r4, r5, pc}\n";
    let sizes = nm(0x100, 6, "top", "/project/a.c:1");
    let mut c = build(Mode::Fixed, assembly, &sizes);
    let dir = su_files(
        "estimated",
        &[("a.su", "/project/a.c:1:1:top\t8\tstatic\n")],
    );
    c.read_stack_usage(&dir).unwrap();
    c.estimate_missing();
    c.build_call_trees();
    let (values, _) = report(&c, &["top"]);
    assert_eq!(total(&values, "top"), 20, "the .su size of top is kept");
    let top = values.get("top").unwrap();
    let frames = top.get("call_stack").unwrap().as_array().unwrap();
    assert!(frames[0].get("estimated").is_none());
    assert!(matches!(
        frames[1].get("estimated"),
        Some(Value::Bool(true))
    ));
    let list = |key: &str| {
        top.get("gaps")
            .unwrap()
            .get(key)
            .unwrap()
            .as_array()
            .unwrap()
    };
    assert_eq!(list("unknown_stack").len(), 0);
    assert_eq!(list("estimated_stack")[0].as_str(), Some("blob"));
    let page = |url: &str| String::from_utf8(server::respond(&c, "GET", url, "").body).unwrap();
    let page = page("/path/a.c/top/");
    assert!(page.contains("alert-info") && !page.contains("alert-warning"));
}

#[test]
fn saved_arguments_are_added_to_the_compiler_size() {
    // `mov sp, r7` hides the full path, as in unoptimised code.
    let size = |lines: &[(&str, &str)]| {
        let mut text = "00000100 <f>:\n".to_owned();
        for (index, (name, operands)) in lines.iter().enumerate() {
            text += &format!(
                " {:x}:\tbf00      \t{name}\t{operands}\n",
                0x100 + 2 * index
            );
        }
        let mut c = build(Mode::Fixed, &text, "");
        c.symbols[0].stack_size = Some(16);
        c.count_saved_arguments();
        (c.symbols[0].stack_size.unwrap(), c.symbols[0].su_size)
    };
    let (push, lost, end) = (("push", "{r7, lr}"), ("mov", "sp, r7"), ("bx", "lr"));
    let all = ("push", "{r0, r1, r2, r3}");
    assert_eq!(size(&[all, push, lost, end]), (32, Some(16)));
    assert_eq!(size(&[("push", "{r3}"), push, lost, end]), (20, Some(16)));
    assert_eq!(size(&[("sub", "sp, #8"), push, lost, end]), (24, Some(16)));
    // Ordinary frames
    assert_eq!(size(&[push, all, lost, end]), (16, None));
    assert_eq!(size(&[("sub", "sp, #8"), lost, end]), (16, None));
    assert_eq!(size(&[("push", "{r3, lr}"), lost, end]), (16, None));
    // A path that can be followed needs no guess.
    assert_eq!(size(&[all, ("sub", "sp, #8"), end]), (24, Some(16)));
    assert_eq!(size(&[push, end]), (16, None));
}

#[test]
fn jumps_through_pointers_are_listed() {
    let listed = |mode: Mode, lines: &[(&str, &str)]| {
        let mut text = "00000100 <f>:\n".to_owned();
        for (index, (name, operands)) in lines.iter().enumerate() {
            text += &format!(
                " {:x}:\tbf00      \t{name}\t{operands}\n",
                0x100 + 2 * index
            );
        }
        build(mode, &text, "").symbols[0].performs_indirect_call
    };
    let pop = ("pop", "{r3}");
    let (add, jump) = (("add", "sp, #16"), ("bx", "r3"));
    assert!(listed(Mode::Fixed, &[jump]));
    assert!(!listed(COMPAT, &[jump]), "0.8.0 does not see it");
    assert!(listed(Mode::Fixed, &[pop, ("ldr", "r3, [r0, #4]"), jump]));
    assert!(listed(Mode::Fixed, &[("ldr.w", "pc, [r3, #4]")]));
    assert!(!listed(Mode::Fixed, &[pop, jump]));
    assert!(!listed(Mode::Fixed, &[pop, add, jump]));
    assert!(!listed(Mode::Fixed, &[("bx", "lr")]));
    assert!(!listed(Mode::Fixed, &[("ldr.w", "pc, [r2, r3, lsl #2]")]));
    assert!(!listed(Mode::Fixed, &[("ldr.w", "pc, [pc, #0]")]));
}

#[test]
fn a_function_is_also_shown_with_everything_it_calls() {
    let assembly = code(0x100, "leaf", &[])
        + &code(0x200, "main", &[(0x100, "leaf")])
        + &code(0x300, "other", &[(0x400, "secret")])
        + &code(0x400, "secret", &[]);
    let sizes = nm(0x100, 2, "leaf", "/project/a.c:1")
        + &nm(0x200, 6, "main", "/project/a.c:5")
        + &nm(0x300, 6, "other", "/project/a.c:9")
        + &nm(0x400, 2, "secret", "/project/a.c:13");
    let su = "a.c:1:1:leaf\t40\tstatic\na.c:5:1:main\t7\tstatic\na.c:9:1:other\t9\tstatic\n";
    for mode in [Mode::Fixed, COMPAT] {
        let mut c = build(mode, &assembly, &sizes);
        c.read_stack_usage(&su_files(
            &format!("below{}", mode == COMPAT),
            &[("a.su", su)],
        ))
        .unwrap();
        c.build_call_trees();
        let page = |url: &str| String::from_utf8(server::respond(&c, "GET", url, "").body).unwrap();
        let all = page("/all/?sort=total_desc");
        if mode == COMPAT {
            assert!(!all.contains("With calls"), "{all}");
            continue;
        }
        assert!(all.contains("<td class=\"col_size\">47</td>"), "{all}");
        assert!(all.contains("&ge; 9</td>"), "{all}");
        let at = |name: &str| all.find(&format!("/{name}/")).unwrap();
        assert!(at("main") < at("leaf") && at("leaf") < at("other"));
    }
}
