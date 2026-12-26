//! Reader for GCC `-fstack-usage` files (`.su`).

use crate::elf::{plain_name, Function};
use crate::{err, Error, Result};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    /// The `.su` file this line came from.
    pub origin: String,
    /// Source file name without directories; all the original matches on.
    pub file: String,
    pub line: u32,
    pub function: String,
    pub size: u64,
    /// `dynamic` without `bounded`: the frame has no compile-time limit.
    pub unbounded: bool,
}

#[derive(Debug, Clone, Default)]
pub struct StackUsage {
    pub entries: Vec<Usage>,
}

/// Drops the clone number: the ELF says `f.isra.0` where `.su` says `f.isra`.
pub(crate) fn without_number(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => name,
    }
}

impl StackUsage {
    pub fn read_dir(dir: &str) -> Result<Self> {
        let mut usage = Self::default();
        usage.walk(Path::new(dir))?;
        if usage.entries.is_empty() {
            return err(format!(
                "no stack usage found under {dir}; compile with -fstack-usage"
            ));
        }
        Ok(usage)
    }

    /// Reads these files only.
    pub(crate) fn read_files(paths: &[&PathBuf]) -> Result<Self> {
        let mut usage = Self::default();
        for path in paths {
            let bytes = std::fs::read(path)
                .map_err(|e| Error(format!("cannot read {}: {e}", path.display())))?;
            let text = String::from_utf8_lossy(&bytes);
            usage.add(&path.display().to_string(), &text)?;
        }
        Ok(usage)
    }

    /// How many files the entries come from.
    pub(crate) fn files(&self) -> usize {
        let names: BTreeSet<&str> = self.entries.iter().map(|e| e.origin.as_str()).collect();
        names.len()
    }

    fn walk(&mut self, dir: &Path) -> Result<()> {
        let failed =
            |path: &Path, e: std::io::Error| Error(format!("cannot read {}: {e}", path.display()));
        let mut items = std::fs::read_dir(dir)
            .and_then(Iterator::collect::<std::io::Result<Vec<_>>>)
            .map_err(|e| failed(dir, e))?;
        items.sort_by_key(|item| item.path());
        for item in items {
            let path = item.path();
            // file_type() does not follow links, so a link loop cannot trap us.
            let kind = item.file_type().map_err(|e| failed(&path, e))?;
            if kind.is_dir() {
                self.walk(&path)?;
            } else if path.extension().is_some_and(|e| e == "su") {
                let bytes = std::fs::read(&path).map_err(|e| failed(&path, e))?;
                self.add(
                    &path.display().to_string(),
                    &String::from_utf8_lossy(&bytes),
                )?;
            }
        }
        Ok(())
    }

    pub fn add(&mut self, origin: &str, text: &str) -> Result<()> {
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match parse_line(origin, line) {
                Some(usage) => self.entries.push(usage),
                None => return err(format!("{origin}: not a stack usage line: {line:?}")),
            }
        }
        Ok(())
    }

    /// Entries that could describe a frame the original calls `name`.
    pub fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Usage> {
        self.entries
            .iter()
            .filter(move |u| plain_name(&u.function) == name)
    }

    /// Smallest frame the compiler recorded for this ELF symbol. Taking the
    /// smallest candidate keeps the independent estimate a lower bound.
    pub fn frame(&self, function: &Function) -> Option<u64> {
        let name = without_number(&function.name);
        self.entries
            .iter()
            .filter(|u| without_number(&u.function) == name)
            .filter(|u| function.source.as_ref().map_or(true, |s| *s == u.file))
            .map(|u| u.size)
            .min()
    }

    /// Whether a line for this symbol has no compile-time limit.
    pub fn is_unbounded(&self, function: &Function) -> bool {
        let name = without_number(&function.name);
        self.entries.iter().any(|u| {
            u.unbounded
                && without_number(&u.function) == name
                && function.source.as_ref().map_or(true, |s| *s == u.file)
        })
    }

    /// Every frame size recorded for this symbol outside the `excluded` files.
    pub fn sizes(&self, function: &Function, excluded: &[&str]) -> BTreeSet<u64> {
        let name = without_number(&function.name);
        self.entries
            .iter()
            .filter(|u| without_number(&u.function) == name)
            .filter(|u| match &function.source {
                Some(source) => *source == u.file,
                None => !excluded.contains(&u.file.as_str()),
            })
            .map(|u| u.size)
            .collect()
    }

    /// Whether `file` defines a function with this symbol name.
    pub fn defines(&self, file: &str, function: &Function) -> bool {
        let name = without_number(&function.name);
        self.entries
            .iter()
            .any(|u| u.file == file && without_number(&u.function) == name)
    }

    /// Another entry the original cannot tell apart from `usage`: it matches on
    /// file name plus line or function name, and ignores the directory.
    pub fn confusable(&self, usage: &Usage) -> Option<&Usage> {
        self.entries.iter().find(|other| {
            other.origin != usage.origin
                && other.file == usage.file
                && other.size != usage.size
                && (other.line == usage.line || other.function == usage.function)
        })
    }
}

/// `path/file.c:12:5:name<TAB>24<TAB>static`. The path may contain a drive
/// colon and the name may contain `::`, so look for `:digits:digits:`.
fn parse_line(origin: &str, text: &str) -> Option<Usage> {
    let mut fields = text.split('\t').filter(|f| !f.is_empty());
    let location = fields.next()?;
    let size = fields.next()?.trim().parse().ok()?;
    let qualifiers = fields.next()?.trim();

    let (path, line, function) = location.match_indices(':').find_map(|(at, _)| {
        let mut parts = location[at + 1..].splitn(3, ':');
        let line = parts.next()?.parse().ok()?;
        parts.next()?.parse::<u32>().ok()?;
        Some((&location[..at], line, parts.next()?))
    })?;
    let file = path.rsplit(['/', '\\']).next()?;
    Some(Usage {
        origin: origin.to_owned(),
        file: file.to_owned(),
        line,
        function: function.to_owned(),
        size,
        unbounded: qualifiers.contains("dynamic") && !qualifiers.contains("bounded"),
    })
}
