//! Hostile input. Firmware, reports, `.su` files and settings may come from
//! somebody else: nothing in them may crash the tools, exhaust the computer,
//! run programs, or forge output.

mod common;
use common::{elf, func};
use stackcheck::crash;
use stackcheck::elf::Elf;
use stackcheck::interrupts;
use stackcheck::mcu;
use stackcheck::pointers;
use stackcheck::render::{self, Format};
use stackcheck::report::Report;
use stackcheck::su::StackUsage;
use stackcheck::tasks;
use stackcheck::verify::{verify, Target};
use stackcheck::web::{advice, collector::Collector, save, server, Mode};
use stackcheck::{builds, dma, heap, map, startup};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Small repeatable random numbers (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit.max(1) as u64) as usize
    }

    /// Changes, removes, repeats or cuts off a few pieces.
    fn damage(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        for _ in 0..=self.below(6) {
            if out.is_empty() {
                break;
            }
            let at = self.below(out.len());
            match self.below(8) {
                0 => out[at] ^= 1 << self.below(8),
                1 => out[at] = [0, 1, 0x7f, 0x80, 0xff][self.below(5)],
                2 => {
                    let word = [0u32, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX, u32::MAX - 3];
                    let word = word[self.below(6)].to_le_bytes();
                    let at = at & !3;
                    let end = (at + 4).min(out.len());
                    out[at..end].copy_from_slice(&word[..end - at]);
                }
                3 => out.truncate(at),
                4 => {
                    let end = (at + self.below(64)).min(out.len());
                    out.drain(at..end);
                }
                5 => {
                    let end = (at + self.below(64)).min(out.len());
                    let piece = out[at..end].to_vec();
                    out.splice(at..at, piece);
                }
                _ => out[at] = self.below(256) as u8,
            }
        }
        out
    }
}

/// `STACKCHECK_FUZZ=100000 cargo test --release --test security` runs longer.
fn rounds() -> u64 {
    let given = std::env::var("STACKCHECK_FUZZ").ok();
    given.and_then(|n| n.parse().ok()).unwrap_or(300)
}

/// Runs `one` with many seeds on a few threads.
fn many(one: impl Fn(&mut Random) + Sync) {
    let threads = 4;
    std::thread::scope(|scope| {
        for thread in 0..threads {
            let one = &one;
            scope.spawn(move || {
                for round in 0..rounds() {
                    let seed = (round * threads + thread + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                    one(&mut Random(seed));
                }
            });
        }
    });
}

fn load(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/build");
    std::fs::read(path.join(name)).unwrap()
}

#[test]
fn damaged_files_never_crash_the_checks() {
    let examples = ["task-stacks/firmware", "name-collision/normal"].map(|name| {
        let folder = name.split('/').next().unwrap();
        (
            load(&format!("{name}.elf")),
            load(&format!("{name}.json")),
            load(&format!("{folder}/main.su")),
        )
    });
    many(|random| {
        let (elf, report, su) = &examples[random.below(2)];
        let what = random.below(4);
        let pick = |random: &mut Random, data: &[u8], n: usize| {
            if what == n || what == 3 {
                random.damage(data)
            } else {
                data.to_vec()
            }
        };
        let elf = Elf::parse(pick(random, elf, 0));
        let report = Report::parse(&pick(random, report, 1), None);
        let mut usage = StackUsage::default();
        let read = usage.add("a.su", &String::from_utf8_lossy(&pick(random, su, 2)));
        let Ok(elf) = elf else { return };
        let _ = render::inspection(&elf, false);
        let tree = stackcheck::sizes::tree(&elf);
        let sums = tree.children.iter();
        let sums = sums.fold((0, 0), |s, n| (s.0 + n.flash, s.1 + n.ram));
        assert!(tree.children.is_empty() || sums == (tree.flash, tree.ram));
        let _ = render::sizes(&tree, false, Format::Markdown);
        if let Ok(why) = stackcheck::why::Why::new(&elf) {
            let most = why.largest(3);
            let _ = render::keepers(&why, &most, Format::Markdown);
            let reasons: Vec<_> = most.iter().map(|i| why.reason(&elf, *i)).collect();
            let _ = render::why(&why, &reasons, Format::Text);
            for item in &why.items {
                assert!(item.with_all[0] <= tree.flash && item.with_all[1] <= tree.ram);
            }
        }
        let need = mcu::need(&elf);
        for one in mcu::all() {
            let _ = mcu::check(&elf, &need, &one);
        }
        let pointers = pointers::find(&elf, &[]).unwrap();
        let _ = pointers::list(&elf, None, &[]).map(|l| render::pointers(&l, Format::Text));
        let found = tasks::find(&elf, &[]);
        if let Ok(found) = &found {
            let _ = tasks::check(&elf, found, None, None, &pointers, false);
            let rows = tasks::calculate(&elf, found, Some(&usage), &pointers, true);
            let _ = render::tasks(&rows, &[], Format::Markdown);
        }
        let (Ok(report), Ok(())) = (report, read) else {
            return;
        };
        for strict in [false, true] {
            if let Ok(findings) = verify(&elf, &report, &[], Some(&usage), strict) {
                for format in [Format::Text, Format::Json, Format::Markdown, Format::Github] {
                    let _ = render::findings(&findings, &[], format);
                }
            }
            if let Ok(found) = &found {
                let _ = tasks::check(&elf, found, Some(&report), Some(&usage), &pointers, strict);
            }
        }
    });
}

#[test]
fn damaged_firmware_never_crashes_the_interrupt_check() {
    let examples = ["interrupts", "pointers", "dma", "heap", "waits", "overrun"]
        .map(|name| load(&format!("{name}/firmware.elf")));
    let options = |strict| interrupts::Options {
        strict,
        ..Default::default()
    };
    many(|random| {
        let example = &examples[random.below(examples.len())];
        // Damage everywhere mostly breaks the headers, so aim at the code too.
        let data = if random.below(2) == 0 {
            random.damage(example)
        } else {
            let mut data = example.clone();
            for _ in 0..=random.below(20) {
                let at = 0x1000 + random.below(1100);
                if let Some(byte) = data.get_mut(at) {
                    *byte = random.below(256) as u8;
                }
            }
            // Semihosting somewhere
            let at = 0x1000 + 2 * random.below(500);
            if let Some(two) = data.get_mut(at..at + 2) {
                two.copy_from_slice(&[0xab, 0xbe]);
            }
            data
        };
        let Ok(elf) = Elf::parse(data) else { return };
        if let Ok(calls) = pointers::find(&elf, &[]) {
            if let Ok(found) = startup::check(&elf, &calls, &[]) {
                render::startup(&found, Format::Github);
            }
        }
        if let Ok(Some(found)) = heap::check(&elf, &[]) {
            render::heap(&found, Format::Github);
        }
        builds::sizes(&elf);
        let chip = [None, Some("STM32F407VG"), Some("STM32H743ZI")][random.below(3)];
        if let Ok(found) = dma::check(&elf, chip, &[]) {
            render::dma(&found, Format::Markdown);
        }
        for strict in [false, true] {
            if let (Ok(found), Ok(with)) = (tasks::find(&elf, &[]), pointers::find(&elf, &[])) {
                tasks::calculate(&elf, &found, None, &with, false);
            }
            if let Ok(list) = pointers::list(&elf, None, &[]) {
                for format in [Format::Json, Format::Markdown, Format::Github] {
                    let _ = render::pointers(&list, format);
                }
            }
            if let Ok(found) = interrupts::check(&elf, None, &options(strict)) {
                for format in [Format::Text, Format::Json, Format::Markdown, Format::Github] {
                    let _ = render::interrupts(&found, format);
                }
            }
        }
    });
}

#[test]
fn damaged_tool_output_never_crashes_stackcheck_pages() {
    let assembly = "08000000 <main>:\nmain():\n/p/main.c:4\n 8000000:\tb500      \tpush\t{lr}\n \
        8000002:\tb084      \tsub\tsp, #16\n 8000004:\tf000 f802 \tbl\t800000c <work>\n \
        8000008:\te8df f003 \ttbb\t[pc, r3]\n\n0800000c <work>:\n 800000c:\t4718      \tbx\tr3\n";
    let sizes = "08000000 0000000c T main\t/p/main.c:4\n0800000c 00000002 t work\t/p/a b.c:9\n";
    let firmware = load("task-stacks/firmware.elf");
    many(|random| {
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        let (a, s) = (
            random.damage(assembly.as_bytes()),
            random.damage(sizes.as_bytes()),
        );
        for mode in [Mode::Fixed, Mode::Compat { windows: true }] {
            let mut collector = Collector::new(mode, false);
            collector.parse_assembly(&text(a.clone()));
            collector.parse_sizes(&text(s.clone()));
            let _ = collector.enhance(Path::new("/p"));
            if mode == Mode::Fixed {
                collector.memory = Elf::parse(random.damage(&firmware)).ok();
                let leads = advice::find(&collector);
                let _ = advice::text(&collector, &leads);
                let _ = server::respond(&collector, "GET", "/advice/", "");
                let _ = server::respond(&collector, "GET", "/memory/", "");
                let _ = server::respond(&collector, "GET", "/interrupts/", "");
                let _ = server::respond(&collector, "GET", "/pointers/", "");
                for page in [
                    "/",
                    "/problems/",
                    "/stacks/",
                    "/code/",
                    "/search/?q=0x8000100",
                ] {
                    let _ = server::respond(&collector, "GET", page, "");
                }
            }
        }
    });
}

#[test]
fn damaged_map_files_never_crash() {
    let text = include_str!("data/too-big.map.txt");
    many(|random| {
        let damaged = random.damage(text.as_bytes());
        if let Ok(map) = map::parse(&String::from_utf8_lossy(&damaged)) {
            for format in [Format::Text, Format::Json, Format::Markdown] {
                render::maps(&[("firmware.map".into(), map.clone())], true, format);
            }
        }
    });
}

/// 40,000 symbols that share one name of 100,000 characters: 5 MB of memory
/// for the file, 4 GB for the names.
#[test]
fn a_small_file_cannot_use_up_the_memory() {
    let long: &'static str = Box::leak("a".repeat(100_000).into_boxed_str());
    let mut data = elf(&[0; 64], &[func(long, 0, 2)]);
    let word = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
    let headers = word(32);
    let table = word(headers + 80 + 16);
    let symbol = data[table + 16..table + 32].to_vec();
    let place = data.len() as u32;
    let copies = 40_000u32;
    data.extend(symbol.repeat(copies as usize));
    data[headers + 80 + 16..][..4].copy_from_slice(&place.to_le_bytes());
    data[headers + 80 + 20..][..4].copy_from_slice(&(copies * 16).to_le_bytes());
    assert!(Elf::parse(data).unwrap_err().0.contains("too long"));
}

#[test]
fn names_cannot_forge_output() {
    let name = "::error::forged ##[add-mask]x\u{1b}[2J\u{202e}";
    let elf = Elf::parse(elf(
        &[0; 64],
        &[func(Box::leak(name.to_owned().into_boxed_str()), 0, 2)],
    ))
    .unwrap();
    let text = r#"{"t":{"stack_report":{}}}"#;
    let report = Report::parse(text.as_bytes(), None).unwrap();
    let target = Target {
        name: name.into(),
        file: None,
        budget: None,
    };
    let mut findings = verify(&elf, &report, &[target], None, false).unwrap();
    // Some messages begin with a name.
    findings[0].issues[0].message = format!("{name} may be large");
    let log = render::findings(&findings, &[], Format::Github);
    assert!(!log.contains("##["), "{log}");
    assert!(!log.contains(['\u{1b}', '\u{202e}']), "{log}");
    let commands: Vec<&str> = log
        .lines()
        .filter(|l| l.trim_start().starts_with("::"))
        .collect();
    assert_eq!(commands.len(), 1, "only our own annotation: {log}");
    assert!(commands[0].starts_with("::error title=StackCheck MISSING_REPORT::"));
    let text = render::findings(&findings, &[], Format::Text);
    assert!(!text.contains(['\u{1b}', '\u{202e}']));
}

fn folder(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Settings that come with a project must not choose which programs run.
#[test]
fn found_settings_cannot_run_programs_or_open_the_network() {
    let run = |test: &str, config: &str, args: &[&str]| {
        let dir = folder(test);
        std::fs::write(dir.join("stackcheck_pages.yaml"), config).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_stackcheck-pages"))
            .current_dir(&dir)
            .args(["missing.elf", "--non-interactive"])
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };
    let refused = "If you trust this file";
    let tools = "gcc-tools-base: ./evil-";
    assert!(run("config1", tools, &[]).contains(refused));
    assert!(run("config2", "host: 0.0.0.0", &[]).contains(refused));
    assert!(!run("config3", tools, &["-c", "stackcheck_pages.yaml"]).contains(refused));
    assert!(!run("config4", "port: 5001", &["--gcc-tools-base", "x"]).contains(refused));
}

/// Starts the real web server; needs no GCC because the page is refused first.
#[test]
fn other_websites_cannot_read_the_pages() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let model = std::sync::Arc::new(Collector::new(Mode::Fixed, false));
        stackcheck::web::server::serve(&listener, move || Ok(model.clone()))
    });
    let get = |request: &str| {
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        answer
    };
    let ours = get(&format!(
        "GET /static/css/style.css HTTP/1.1\r\nHost: {address}\r\n\r\n"
    ));
    assert!(ours.starts_with("HTTP/1.1 200"), "{ours}");
    assert!(ours.contains("script-src 'none'") && ours.contains("X-Frame-Options: DENY"));
    // A domain that its owner pointed at this computer
    let other = get("GET / HTTP/1.1\r\nHost: evil.example:5000\r\n\r\n");
    assert!(other.starts_with("HTTP/1.1 403"), "{other}");
    assert!(get("GET / HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 403"));
    for path in [
        "/static/../../Cargo.toml",
        "/static/%2e%2e/Cargo.toml",
        "/path/C:/Windows/win.ini",
    ] {
        let answer = get(&format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n"));
        assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
    }
    // Many connections that never send anything do not block the pages for long.
    let idle: Vec<_> = (0..40)
        .map(|_| TcpStream::connect(address).unwrap())
        .collect();
    assert!(
        get("GET /static/css/style.css HTTP/1.1\r\nHost: localhost\r\n\r\n").contains("200 OK")
    );
    drop(idle);
}

#[test]
fn error_messages_cannot_control_the_terminal() {
    let output = Command::new(env!("CARGO_BIN_EXE_stackcheck"))
        .args(["inspect", "no\u{1b}[2Jfile"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(!output.stderr.contains(&0x1b));
}

/// The pages about what `check` finds, for firmware that was damaged.
#[test]
fn damaged_firmware_never_crashes_the_result_pages() {
    use stackcheck::folder;
    let folder = std::env::temp_dir().join(format!("stackcheck-pages-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("firmware.elf");
    let examples = ["heap", "interrupts", "dma"].map(|n| load(&format!("{n}/firmware.elf")));
    let mut shown = 0;
    // One file on the disk, so one thread.
    for round in 0..rounds() {
        let random = &mut Random((round + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let damaged = random.damage(&examples[(round % 3) as usize]);
        std::fs::write(&path, &damaged).unwrap();
        let options = folder::Options::default();
        let Ok(mut found) = folder::check(path.to_str().unwrap(), &options) else {
            continue;
        };
        let Some(mut checked) = found.firmware.pop() else {
            continue;
        };
        let usage = checked.stack_usage.take();
        let Ok(mut model) = Elf::parse(damaged).and_then(|elf| Collector::from_elf(elf, usage))
        else {
            continue;
        };
        model.checked = Some(checked);
        for page in [
            "/",
            "/problems/",
            "/stacks/",
            "/memory/",
            "/interrupts/",
            "/sizes/",
        ] {
            assert_eq!(server::respond(&model, "GET", page, "").status, 200);
        }
        shown += 1;
    }
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(shown > 0);
}

/// Names from damaged firmware must not lead out of the folder, or to nowhere.
#[test]
fn damaged_firmware_saves_complete_pages() {
    let examples = ["heap", "interrupts", "dma"].map(|n| load(&format!("{n}/firmware.elf")));
    many(|random| {
        // All pages of a firmware take longer than the other tests.
        if random.below(8) != 0 {
            return;
        }
        let example = &examples[random.below(3)];
        let damaged = random.damage(example);
        let Ok(model) = Elf::parse(damaged).and_then(|elf| Collector::from_elf(elf, None)) else {
            return;
        };
        let mut files = std::collections::HashMap::new();
        let saved = save::pages(&model, &mut |name, data| {
            files.insert(name.to_owned(), String::from_utf8_lossy(data).into_owned());
            Ok(())
        });
        assert!(saved.unwrap() > 5);
        for (name, text) in files.iter().filter(|(n, _)| n.starts_with("pages/")) {
            assert_eq!(name.matches('/').count(), 1, "{name}");
            for link in text.split(" href=\"").skip(1) {
                let link = link.split('"').next().unwrap();
                let target = link.strip_prefix("../");
                let target = target.map_or(format!("pages/{link}"), str::to_owned);
                let known = link.starts_with("https://github.com/") || files.contains_key(&target);
                assert!(known, "{name}: {link}");
            }
        }
    });
}

#[test]
fn damaged_crash_reports_and_line_tables_never_crash() {
    let firmware = load("crash/firmware.elf");
    let log = "r0/a1: 0x00000000 R4: 00000001 00000002 00000003 LR [R14] = 8000123\n\
        Precise data bus error\nCFSR: 8200 BFAR = 0x8 PC: 080000bc xPSR: 61000000\n\
        MMFSR=1 BFSR=2 UFSR=3 HFSR=c0000002 SFSR=ff EXC_RETURN=fffffffd\n\
        20000f00: 0800015b 08000129 fffffff9 00000000\n20000f10  23 01 00 08 10 00 00 20";
    many(|random| {
        let log = random.damage(log.as_bytes());
        let elf = match random.below(3) {
            0 => firmware.clone(),
            _ => random.damage(&firmware),
        };
        let (Ok(elf), Ok(mut registers)) = (
            Elf::parse(elf),
            crash::parse(&String::from_utf8_lossy(&log)),
        ) else {
            return;
        };
        // Any place in the code, with any instruction
        let any = 0x0800_0000 + random.below(0x180) as u32;
        registers.values.insert(crash::Register::Pc, any);
        registers
            .values
            .insert(crash::Register::Lr, any ^ random.below(64) as u32);
        if random.below(2) == 0 {
            let bits = 1 << random.below(32);
            registers.values.insert(crash::Register::Cfsr, bits);
        }
        // A stack with return addresses, old ones too, and other things
        let start = 0x2000_0f00;
        registers.values.insert(crash::Register::Sp, start);
        for n in 0..random.below(200) as u32 {
            let word = match random.below(8) {
                0 => 0xffff_fff1 + random.below(15) as u32,
                1 => random.below(1 << 31) as u32 * 2,
                2 => any,
                _ => 0x0800_0001 + 2 * random.below(0xc0) as u32,
            };
            registers.stack.insert(start + 4 * n, word);
        }
        if let Ok(found) = crash::explain(&elf, &registers) {
            let _ = (render::crash(&found, true), render::crash(&found, false));
        }
    });
}
