//! Links and commands in the documentation work.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn pages() -> Vec<PathBuf> {
    let mut found = Vec::new();
    for folder in [".", "docs", "examples/agent", "examples/crash"] {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "md") {
                found.push(path);
            }
        }
    }
    found
}

/// The lines outside and inside of code blocks.
fn split(text: &str) -> (Vec<&str>, Vec<&str>) {
    let (mut prose, mut code, mut inside) = (Vec::new(), Vec::new(), false);
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            inside = !inside;
        } else if inside {
            code.push(line);
        } else {
            prose.push(line);
        }
    }
    (prose, code)
}

/// The names that GitHub gives to headings.
fn anchors(path: &Path) -> BTreeSet<String> {
    let text = std::fs::read_to_string(path).unwrap();
    let mut found = BTreeSet::new();
    for line in split(&text).0.iter().filter(|l| l.starts_with('#')) {
        let title = line.trim_start_matches('#').trim().to_lowercase();
        let keep = |c: &char| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_');
        let name: String = title.chars().filter(keep).collect();
        assert!(
            found.insert(name.replace(' ', "-")),
            "{path:?}: {line} twice"
        );
    }
    found
}

#[test]
fn every_link_leads_somewhere() {
    let mut count = 0;
    for page in pages() {
        let text = std::fs::read_to_string(&page).unwrap();
        for link in split(&text).0.join("\n").split("](").skip(1) {
            let link = link.split(')').next().unwrap();
            if link.starts_with("https://") {
                continue;
            }
            let (file, anchor) = link.split_once('#').unwrap_or((link, ""));
            let target = match file {
                "" => page.clone(),
                file => page.parent().unwrap().join(file),
            };
            assert!(target.exists(), "{page:?}: {link}");
            assert!(
                anchor.is_empty() || anchors(&target).contains(anchor),
                "{page:?}: {link}"
            );
            count += 1;
        }
    }
    assert!(count > 60, "{count}");
}

#[test]
fn every_command_exists() {
    // `docs/INTERFACE.md` is compared with the program in `interface.rs`.
    let list = std::fs::read_to_string("docs/INTERFACE.md").unwrap();
    let mut known: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for line in list.lines().filter(|l| l.starts_with("| `")) {
        let mut names = line.split('`').skip(1).step_by(2);
        let command = names.next().unwrap();
        // The tools for AI agents have the same names, without options.
        let options = names.filter(|n| n.starts_with("--"));
        known.entry(command).or_default().extend(options);
    }
    let mut count = 0;
    for page in pages() {
        let text = std::fs::read_to_string(&page).unwrap();
        for line in split(&text).1 {
            let line = line.trim().trim_start_matches(['$', '-', ' ']);
            let Some(rest) = line.strip_prefix("stackcheck ") else {
                continue;
            };
            let rest = rest.split(['#', '>']).next().unwrap();
            let mut words = rest.split_whitespace();
            let command = words.next().unwrap();
            let options = known.get(command);
            let options = options.unwrap_or_else(|| panic!("{page:?}: {line}"));
            for word in words.filter(|w| w.starts_with("--")) {
                let name = word.split('=').next().unwrap();
                let fits = |o: &&str| o.trim_end_matches('=') == name;
                assert!(options.iter().any(fits), "{page:?}: {line}");
            }
            for file in rest
                .split_whitespace()
                .filter(|w| w.starts_with("examples/"))
            {
                assert!(Path::new(file).exists(), "{page:?}: {line}");
            }
            count += 1;
        }
    }
    assert!(count > 25, "{count}");
}
