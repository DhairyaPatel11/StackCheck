//! `stackcheck map`: what takes the space when linking fails.

use stackcheck::map::{parse, Map, Piece};
use stackcheck::{cli, json};
use std::path::{Path, PathBuf};

/// Shortened output of GNU ld. Flash is 40 B too full, RAM is not.
const MAP: &str = include_str!("data/too-big.map.txt");

fn map() -> Map {
    parse(MAP).unwrap()
}

fn run(args: &[&str]) -> (u8, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    match cli::run(&args) {
        Ok(outcome) => (outcome.code, outcome.stdout),
        Err(error) => (2, error.0),
    }
}

fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("maps")
        .join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn counts_like_the_linker() {
    let map = map();
    let [flash, ram] = &map.regions[..] else {
        panic!("{map:?}")
    };
    // Code and the start values of variables, but nothing for .bss.
    assert_eq!((flash.used, flash.excess()), (0x128, 0x28));
    assert_eq!((ram.used, ram.excess()), (0x60, 0));
    assert!(!map.fits());
    for region in &map.regions {
        let sum: u64 = region.pieces.iter().map(|p| p.size).sum();
        assert_eq!(sum + region.rest, region.used);
        let files: u64 = region.files.iter().map(|(_, size)| size).sum();
        assert_eq!(files, sum);
    }
    assert_eq!(flash.rest, 8, "*fill*");
}

#[test]
fn every_part_has_its_name() {
    let map = map();
    let part = |region: usize, name: &str| -> Vec<(&str, u64)> {
        let parts = map.regions[region].pieces.iter();
        let found = parts.filter(|p| p.name == name);
        found.map(|p| (p.file.as_str(), p.size)).collect()
    };
    assert_eq!(part(0, "main"), [("main.o", 0x60)]);
    assert_eq!(part(0, "a_function_with_a_long_name"), [("main.o", 0x30)]);
    assert_eq!(part(0, ".text"), [("libc_nano.a", 0x10)]);
    // Merged strings of the second file take no space of their own.
    assert_eq!(part(0, "strings and constants"), [("main.o", 0x20)]);
    assert_eq!(part(0, "table"), [("main.o", 0x20)]);
    assert_eq!(part(1, "table"), [("main.o", 0x20)]);
    assert_eq!(part(1, "COMMON"), [("other.o", 8)]);
    assert_eq!(part(1, "._user_heap_stack"), [("linker script", 0x10)]);
    let largest = &map.regions[0].pieces[0];
    let expected = Piece {
        name: "main".into(),
        file: "main.o".into(),
        size: 0x60,
    };
    assert_eq!(*largest, expected);
}

#[test]
fn an_exact_fit_is_not_too_big() {
    let exact = MAP.replace("0x00000100         xr", "0x00000128         xr");
    assert!(parse(&exact).unwrap().fits());
    let one_less = MAP.replace("0x00000100         xr", "0x00000127         xr");
    assert_eq!(parse(&one_less).unwrap().regions[0].excess(), 1);
}

#[test]
fn a_region_right_behind_is_mentioned() {
    let near = MAP.replace(
        "RAM  ",
        "SPARE            0x08000110         0x00000100         xr\nRAM  ",
    );
    let map = parse(&near).unwrap();
    assert!(!map.fits());
    assert_eq!(map.regions[0].overlaps.as_deref(), Some("SPARE"));
}

#[test]
fn flash_at_address_zero_works() {
    let zero = MAP.replace("0x080", "0x000");
    let map = parse(&zero).unwrap();
    assert_eq!(map.regions[0].used, 0x128, "debug sections are not in it");
}

/// A name like that of a debug section does not take a section out of memory.
#[test]
fn only_sections_without_an_address_are_left_out() {
    let named = MAP.replacen("\n.bss ", "\n.line_buffers ", 1);
    assert!(named.contains(".line_buffers"));
    let used = |text: &str| parse(text).unwrap().regions[1].used;
    assert_eq!(used(&named), used(MAP));
}

#[test]
fn ideas_need_a_reason() {
    assert!(map().ideas.is_empty(), "{:?}", map().ideas);
    let ideas = |from: &str, to: &str| parse(&MAP.replace(from, to)).unwrap().ideas.join("\n");
    assert!(ideas("libc_nano.a", "libc.a").contains("nano.specs"));
    assert!(ideas("libc_nano.a", "libg.a").contains("nano.specs"));
    assert!(ideas("lib_a-memset", "lib_a-dtoa").contains("%f"));
    assert!(ideas("libc_nano.a(lib_a-memset", "libgcc.a(_arm_muldf3").contains("double"));
    assert!(ideas(" .text.main", " .text     ").contains("-ffunction-sections"));
    assert!(ideas(" .text.unused", " .data.unused").contains("--gc-sections"));
    // Everything fits, so nothing has to go.
    let big = MAP.replace("0x00000100", "0x00001000");
    let big = big.replace("libc_nano.a", "libc.a");
    assert!(parse(&big).unwrap().ideas.is_empty());
}

#[test]
fn what_is_not_a_map_is_an_error() {
    let cut = MAP.split("Linker script").next().unwrap();
    let no_memory: String = MAP
        .lines()
        .filter(|l| !l.starts_with("FLASH") && !l.starts_with("RAM"))
        .map(|l| format!("{l}\n"))
        .collect();
    let nothing = MAP.split("\n.text").next().unwrap().to_owned() + "\nOUTPUT(a.elf elf32)\n";
    let last = MAP.split("OUTPUT(").next().unwrap();
    for (text, expected) in [
        ("", "not a map file"),
        ("VMA LMA Size Align Out In Symbol", "not a map file"),
        (cut, "not complete"),
        (&no_memory, "no MEMORY"),
        (&nothing, "no sections"),
        (last, "not complete"),
    ] {
        let error = parse(text).unwrap_err().0;
        assert!(error.contains(expected), "{expected}: {error}");
    }
}

#[test]
fn damaged_maps_do_no_harm() {
    let huge = "0xffffffffffffffff";
    for from in ["0x08000000", "0x108", "0x00000100", "0x20", "0x08000128"] {
        for to in [huge, "0x0", "0x", "-1", "", "0xfffffffffffffffff"] {
            let _ = parse(&MAP.replace(from, to));
        }
    }
    for end in 0..MAP.len() {
        let _ = parse(&MAP[..end]);
        let _ = parse(&MAP[end..]);
        let _ = parse(&format!("{}\u{1b}\u{e9}{}", &MAP[..end], &MAP[end..]));
    }
}

#[test]
fn command_line_and_formats() {
    let place = folder("formats");
    let path = place.join("firmware.map");
    std::fs::write(&path, MAP).unwrap();
    let path = path.to_str().unwrap();
    let place = place.to_str().unwrap();
    let (code, text) = run(&["map", path]);
    assert!(code == 1 && text.contains("40 B too much"), "{text}");
    assert!(!text.contains("RAM by file"), "{text}");
    let (_, text) = run(&["map", place, "--details"]);
    assert!(text.contains("RAM by file"), "{text}");
    let (_, text) = run(&["map", path, "--format=github"]);
    assert_eq!(text.matches("::error title=StackCheck TOO_BIG").count(), 1);
    let (_, text) = run(&["map", path, "--format=markdown"]);
    assert!(
        text.contains("| FLASH | 296 B | 256 B | 40 B too much |"),
        "{text}"
    );
    let (_, text) = run(&["map", path, "--json"]);
    let value = json::parse(text.as_bytes()).unwrap();
    assert_eq!(value.get("passed"), Some(&json::Value::Bool(false)));

    // Without firmware, `check` says where to look, and does not pass.
    let (code, text) = run(&["check", place]);
    assert!(code == 2 && text.contains("stackcheck map"), "{text}");

    std::fs::write(path, MAP.replace("0x00000100", "0x00000200")).unwrap();
    assert_eq!(run(&["map", path]).0, 0);
    // One of two cannot be read, so the answer is not known.
    std::fs::write(Path::new(place).join("x.map"), "{}").unwrap();
    assert_eq!(run(&["map", place]).0, 2);
    assert_eq!(run(&["map", folder("empty").to_str().unwrap()]).0, 2);
    assert_eq!(run(&["map", "missing.map"]).0, 2);
}
