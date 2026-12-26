//! The web pages as a folder of files.

mod common;

use stackcheck::elf::Elf;
use stackcheck::puncover::{cli, collector::Collector, save};
use std::collections::BTreeMap;

fn saved(model: &Collector) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let count = save::pages(model, &mut |name, data| {
        let text = String::from_utf8(data.to_vec()).unwrap();
        assert!(
            files.insert(name.to_owned(), text).is_none(),
            "{name} twice"
        );
        Ok(())
    });
    let pages = files.keys().filter(|n| n.ends_with(".html")).count();
    assert_eq!(count.unwrap(), pages);
    files
}

/// Every link leads to another file, and nothing needs a server.
fn complete(files: &BTreeMap<String, String>) {
    let mut lower: Vec<String> = files.keys().map(|n| n.to_lowercase()).collect();
    lower.sort();
    lower.dedup();
    assert_eq!(
        lower.len(),
        files.len(),
        "names that Windows cannot tell apart"
    );
    for (name, text) in files.iter().filter(|(n, _)| n.ends_with(".html")) {
        for bad in ["<form", "<script", "href=\"/", "href=\"?"] {
            assert!(!text.contains(bad), "{name}: {bad}");
        }
        assert!(text.contains("script-src 'none'"), "{name}");
        for link in text.split(" href=\"").skip(1) {
            let link = link.split('"').next().unwrap();
            if link.starts_with("https://github.com/") {
                continue;
            }
            let target = match (name.starts_with("pages/"), link.strip_prefix("../")) {
                (true, Some(up)) => up.to_owned(),
                (true, None) => format!("pages/{link}"),
                (false, _) => link.to_owned(),
            };
            assert!(files.contains_key(&target), "{name}: {link}");
        }
    }
}

fn example(name: &str) -> Collector {
    let path = format!("examples/build/{name}/firmware.elf");
    Collector::from_elf(Elf::read(&path).unwrap(), None).unwrap()
}

#[test]
fn every_link_works_without_a_server() {
    for name in ["interrupts", "heap"] {
        let files = saved(&example(name));
        complete(&files);
        for page in [
            "index",
            "pages/problems",
            "pages/stacks",
            "pages/all",
            "pages/memory",
        ] {
            assert!(files.contains_key(&format!("{page}.html")), "{page}");
        }
        let main = files.iter().find(|(n, _)| n.starts_with("pages/main-"));
        assert!(main.unwrap().1.contains("main"));
        // These need something typed.
        assert!(!files
            .keys()
            .any(|n| n.contains("crash") || n.contains("search")));
        // The same file names every time.
        assert_eq!(files, saved(&example(name)));
    }
}

#[test]
fn hostile_and_similar_names_get_their_own_files() {
    let symbols = [
        common::func("Task", 0, 16),
        common::func("task", 16, 16),
        common::func("../../evil", 32, 16),
        common::func("a\" href=\"/x", 48, 16),
        common::func("<script>", 64, 16),
        common::func("con", 80, 16),
    ];
    let elf = Elf::parse(common::elf(&[0; 96], &symbols)).unwrap();
    let files = saved(&Collector::from_elf(elf, None).unwrap());
    complete(&files);
    let safe = |c: char| c.is_ascii_alphanumeric() || "_-./".contains(c);
    for name in files.keys() {
        assert!(name.chars().all(safe) && !name.contains(".."), "{name}");
    }
    let count = |start: &str| files.keys().filter(|n| n.starts_with(start)).count();
    assert_eq!((count("pages/Task-"), count("pages/task-")), (1, 1));
}

#[test]
fn a_folder_with_files_is_left_alone() {
    let folder = std::env::temp_dir().join(format!("stackcheck-save-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let model = example("heap");
    let place = folder.to_str().unwrap();
    let count = save::to_folder(&model, place).unwrap();
    assert!(count > 10 && folder.join("index.html").is_file());
    std::fs::write(folder.join("index.html"), "mine").unwrap();
    let error = save::to_folder(&model, place).unwrap_err().to_string();
    assert!(error.contains("not empty"), "{error}");
    assert_eq!(std::fs::read(folder.join("index.html")).unwrap(), b"mine");
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn it_is_refused_where_it_cannot_work() {
    // Both are refused before any tool runs.
    for (more, wanted) in [("--compat", "--compat"), ("--advise", "either")] {
        let args = [
            "x.elf",
            "--gcc-tools-base",
            "none-",
            "--save-pages",
            "out",
            more,
        ];
        let args: Vec<String> = args.map(str::to_owned).to_vec();
        let error = cli::run(&args).unwrap_err().to_string();
        assert!(error.contains(wanted), "{error}");
    }
}

#[test]
fn stackcheck_ui_saves_the_pages_too() {
    let folder = std::env::temp_dir().join(format!("stackcheck-ui-{}", std::process::id()));
    let place = folder.to_str().unwrap().to_owned();
    let run = || {
        let firmware = "examples/build/heap/firmware.elf";
        std::process::Command::new(env!("CARGO_BIN_EXE_stackcheck"))
            .args(["ui", firmware, "--save-pages", &place])
            .output()
            .unwrap()
    };
    let first = run();
    let text = String::from_utf8(first.stdout).unwrap();
    assert!(
        first.status.success() && text.starts_with("Saved "),
        "{text}"
    );
    let page = std::fs::read_to_string(folder.join("pages/problems.html")).unwrap();
    assert!(page.contains("HEAP"), "{page}");
    // The folder is not empty any more.
    assert_eq!(run().status.code(), Some(2));
    std::fs::remove_dir_all(&folder).unwrap();
}
