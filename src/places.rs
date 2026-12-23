//! The source file and line to look at for each result. Needs `gcc -g`.

use crate::calls::{decode, Branch};
use crate::constants;
use crate::dma::Dma;
use crate::elf::{Elf, Function};
use crate::interrupts::Interrupts;
use crate::lines;
use crate::startup::Startup;
use crate::tasks;
use crate::verify::{Finding, Issue, Status};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// With `/`. From the current folder if the file was found there,
    /// otherwise as the compiler wrote it.
    pub file: String,
    pub line: u32,
    pub found: bool,
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

/// Addresses of the calls along a path of functions. Calls through a register
/// are left out.
pub fn along(elf: &Elf, path: &[u32]) -> Vec<u32> {
    let sizes = elf.code_sizes();
    let step = |two: &[u32]| {
        let mut function: Function = elf.functions.iter().find(|f| f.address == two[0])?.clone();
        function.size = sizes.get(&two[0]).copied().unwrap_or(function.size);
        constants::call_to(elf, &function, two[1])
    };
    path.windows(2).filter_map(step).collect()
}

/// Whether the instruction calls or jumps to `to`.
pub(crate) fn is_call(at: u32, first: u16, second: u16, to: u32) -> bool {
    let (Some(Branch::Call(goal)) | Some(Branch::Jump(goal))) = decode(at, first, Some(second)).1
    else {
        return false;
    };
    goal == to
}

pub struct Places<'a> {
    elf: &'a Elf,
    /// Folders in which the compiler may have run.
    folders: Vec<PathBuf>,
}

type Open<'a> = Vec<(&'a mut Issue, Option<u32>)>;

impl<'a> Places<'a> {
    /// `firmware` is the path of the ELF file.
    pub fn new(elf: &'a Elf, firmware: &str) -> Self {
        // Only folders below the current one. Paths in the firmware come from
        // someone else, and must not make this program open other places.
        let folders = match below(Path::new(firmware)) {
            Some(path) => path.ancestors().skip(1).map(Path::to_owned).collect(),
            None => vec![PathBuf::new()],
        };
        Self { elf, folders }
    }

    fn named(&self, name: &str) -> Option<u32> {
        let mut same = self.elf.functions.iter().filter(|f| f.name == name);
        let first = same.next()?.address;
        same.all(|f| f.address == first).then_some(first)
    }

    pub fn tasks(&self, rows: &mut [tasks::Row]) {
        let mut open = Vec::new();
        for row in rows {
            let name = if row.entry.is_empty() {
                &row.created_by
            } else {
                &row.entry
            };
            let entry = row.address.or_else(|| self.named(name));
            for issue in &mut row.issues {
                // The size of the stack is written where the task is created.
                let created = row
                    .created_at
                    .filter(|_| issue.status == Status::StackTooSmall);
                open.push((issue, created.or(entry)));
            }
        }
        self.fill(open);
    }

    pub fn interrupts(&self, found: &mut Interrupts) {
        let mut open = Vec::new();
        for row in &mut found.rows {
            let handler = Some(row.address).filter(|a| *a != 0);
            open.extend(row.issues.iter_mut().map(|i| (i, handler)));
        }
        self.fill(open);
    }

    pub fn startup(&self, found: &mut Startup) {
        let mut open = Vec::new();
        for row in &mut found.rows {
            let function = self.named(&row.function);
            open.extend(row.issues.iter_mut().map(|i| (i, function)));
        }
        self.fill(open);
    }

    pub fn dma(&self, found: &mut Dma) {
        let mut open = Vec::new();
        for row in &mut found.rows {
            let function = self.named(&row.function);
            open.extend(row.issues.iter_mut().map(|i| (i, function)));
        }
        self.fill(open);
    }

    pub fn findings(&self, found: &mut [Finding]) {
        let mut open = Vec::new();
        for finding in found {
            let only = match &finding.candidates[..] {
                [only] => Some(only.address),
                _ => None,
            };
            open.extend(finding.issues.iter_mut().map(|i| (i, only)));
        }
        self.fill(open);
    }

    fn fill(&self, open: Open<'_>) {
        let mut wanted = Vec::new();
        for (issue, otherwise) in &open {
            // The last known line on the way is in the code of the project:
            // libraries come without lines.
            wanted.extend(otherwise.iter().chain(&issue.calls).copied());
        }
        if wanted.is_empty() {
            return;
        }
        let mut lines = lines::find(self.elf, &wanted).into_iter();
        for (issue, otherwise) in open {
            let count = usize::from(otherwise.is_some()) + issue.calls.len();
            let known = lines.by_ref().take(count).flatten();
            let last = known.filter(|line| line.line > 0).last();
            issue.place = last.map(|line| self.place(&line.file, line.line));
        }
    }

    fn place(&self, file: &str, line: u32) -> Place {
        let written = file.replace('\\', "/");
        let here = below(Path::new(&written)).filter(|p| p.is_file());
        let here = here.or_else(|| {
            // Relative to the folder in which the compiler ran
            let relative = !written.starts_with('/') && !written.contains(':');
            let mut tried = self.folders.iter().filter(|_| relative);
            tried.find_map(|folder| below(&folder.join(&written)).filter(|p| p.is_file()))
        });
        Place {
            found: here.is_some(),
            file: here.map_or(written, |p| p.to_string_lossy().replace('\\', "/")),
            line,
        }
    }
}

/// The path from the current folder, without `.` and `..`, if it is below it.
/// Looks at no file.
fn below(path: &Path) -> Option<PathBuf> {
    let current = std::env::current_dir().ok()?;
    let rest = if path.is_absolute() {
        let same = |a: Component<'_>, b: Component<'_>| {
            let (a, b) = (a.as_os_str(), b.as_os_str());
            a == b || cfg!(windows) && a.eq_ignore_ascii_case(b)
        };
        let mut parts = path.components();
        for wanted in current.components() {
            if !same(parts.next()?, wanted) {
                return None;
            }
        }
        parts.as_path().to_owned()
    } else {
        path.to_owned()
    };
    let mut out = PathBuf::new();
    for part in rest.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir if out.pop() => {}
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_below_the_current_folder() {
        let ok =
            |path: &str| below(Path::new(path)).map(|p| p.to_string_lossy().replace('\\', "/"));
        assert_eq!(ok("a/./b/../c.c").as_deref(), Some("a/c.c"));
        let here = std::env::current_dir().unwrap().join("src/lib.rs");
        assert_eq!(ok(&here.to_string_lossy()).as_deref(), Some("src/lib.rs"));
        for other in ["../a.c", "a/../../b.c", "/etc/passwd", "//server/share/a.c"] {
            assert_eq!(ok(other), None, "{other}");
        }
        #[cfg(windows)]
        for other in ["C:a.c", "Z:/a.c", r"\\server\share\a.c"] {
            assert_eq!(ok(other), None, "{other}");
        }
    }
}
