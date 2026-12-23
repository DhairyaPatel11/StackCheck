//! Compares two builds: what grew, which functions and variables caused it,
//! and which problems are new.

use crate::elf::{puncover_name, Elf};
use crate::err;
use crate::folder::{Checked, Checks};
use crate::mcu::show;
use crate::verify::Issue;
use crate::Result;
use std::collections::{BTreeMap, BTreeSet};

/// Flash and RAM of functions and variables with the same name.
pub type Sizes = BTreeMap<String, [u64; 2]>;

const FLASH: usize = 0;
const RAM: usize = 1;

/// How much may be added. `None` allows everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct Limits {
    pub flash: Option<u64>,
    pub ram: Option<u64>,
    /// For the stack need of each task, and of the main stack.
    pub stack: Option<u64>,
}

/// A number before and after; `None` where the thing does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub name: String,
    pub old: Option<u64>,
    pub new: Option<u64>,
}

impl Change {
    pub fn by(&self) -> i128 {
        i128::from(self.new.unwrap_or(0)) - i128::from(self.old.unwrap_or(0))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub name: String,
    pub code: &'static str,
    pub message: String,
}

/// One firmware file in both builds.
#[derive(Debug, Default)]
pub struct Pair {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    /// All flash and all RAM.
    pub totals: Vec<Change>,
    /// What each function and variable adds to flash, and to RAM, largest
    /// change first. Only changes are listed.
    pub causes: [Vec<Change>; 2],
    /// Changes of flash and RAM that no name explains.
    pub unnamed: [i128; 2],
    /// Every task, and the main stack.
    pub stacks: Vec<Change>,
    /// What FreeRTOS's heap has to hold, if both builds have one.
    pub heap: Option<Change>,
    /// Functions and variables of the old build, and how many of them the new
    /// one still has.
    pub shared: [usize; 2],
    /// Kinds of things that only the old build has, so nothing checks them.
    pub lost: Vec<&'static str>,
    pub new_problems: Vec<Problem>,
    pub solved: Vec<Problem>,
    /// Problems that both builds have.
    pub remaining: usize,
    /// Checks that could not run for the new build, but did for the old one.
    pub failed: Vec<String>,
    pub notes: Vec<String>,
}

impl Pair {
    pub fn code(&self) -> &'static str {
        match (self.new_problems.is_empty(), self.failed.is_empty()) {
            (false, _) => "FAIL",
            (true, false) => "NOT_CHECKED",
            (true, true) => "PASS",
        }
    }

    pub fn path(&self) -> &str {
        let path = self.new_path.as_ref().or(self.old_path.as_ref());
        path.map_or("?", String::as_str)
    }
}

/// New problems count more than checks that could not run.
pub fn exit_code(pairs: &[Pair]) -> u8 {
    let codes = || pairs.iter().map(Pair::code);
    if codes().any(|code| code == "FAIL") {
        1
    } else {
        2 * u8::from(codes().any(|code| code != "PASS"))
    }
}

/// Adds up the functions and variables of each name.
pub fn sizes(elf: &Elf) -> Sizes {
    let parts = elf.memory_parts();
    let mut all = Sizes::new();
    let mut add = |name: String, address: u32, size: u32| {
        let part = parts.iter().find(|p| {
            let offset = address.checked_sub(p.address);
            offset.is_some_and(|offset| u64::from(offset) < p.size)
        });
        if let Some(part) = part.filter(|_| size > 0) {
            let sums = all.entry(name).or_default();
            sums[FLASH] += u64::from(size) * u64::from(part.flash);
            sums[RAM] += u64::from(size) * u64::from(part.ram);
        }
    };
    let code = elf.code_sizes();
    let global = elf.functions.iter().filter(|f| f.source.is_none());
    let global: BTreeSet<&str> = global.map(|f| f.name.as_str()).collect();
    let mut seen = BTreeSet::new();
    for function in &elf.functions {
        // Several names for one piece of code count once.
        if !seen.insert(function.address) {
            continue;
        }
        // The compiler numbers its copies differently in every build.
        let plain = puncover_name(&function.name);
        // A copy of a global function is local, but belongs to the original.
        let copy = plain != function.name && global.contains(plain);
        let name = match &function.source {
            Some(file) if !copy => format!("{file}:{plain}"),
            _ => plain.to_owned(),
        };
        let size = code.get(&function.address).copied().unwrap_or(0);
        add(name, function.address, size);
    }
    for (address, (size, name)) in &elf.variables {
        if !code.contains_key(address) {
            add(puncover_name(name).to_owned(), *address, *size);
        }
    }
    all
}

/// Compares everything found in two folders, or two files.
pub fn compare(old: (&str, &Checks), new: (&str, &Checks), limits: &Limits) -> Result<Vec<Pair>> {
    let alone = old.1.firmware.len() == 1 && new.1.firmware.len() == 1;
    // The same place inside both folders. Identical files count as one, and
    // may lie in several places.
    let places = |root: &str, one: &Checked| -> BTreeSet<String> {
        let root = root.replace('\\', "/");
        let all = std::iter::once(&one.path).chain(&one.same);
        all.map(|path| {
            let inner = path.strip_prefix(root.trim_end_matches('/'));
            inner.unwrap_or(path).trim_start_matches('/').to_owned()
        })
        .collect()
    };
    let mut used = BTreeSet::new();
    let mut pairs = Vec::new();
    for current in &new.1.firmware {
        let place = places(new.0, current);
        let found = old
            .1
            .firmware
            .iter()
            .position(|before| alone || !places(old.0, before).is_disjoint(&place));
        used.extend(found);
        let before = found.map(|index| &old.1.firmware[index]);
        pairs.push(pair(before, current, limits));
    }
    if used.is_empty() {
        return err(format!(
            "{} and {} have no firmware in the same place; name the two .elf files",
            old.0, new.0
        ));
    }
    for (index, gone) in old.1.firmware.iter().enumerate() {
        if !used.contains(&index) {
            // Often a build that failed, so it must not look like a pass.
            pairs.push(Pair {
                old_path: Some(gone.path.clone()),
                failed: vec!["It is missing from the new build.".into()],
                ..Pair::default()
            });
        }
    }
    Ok(pairs)
}

fn pair(old: Option<&Checked>, new: &Checked, limits: &Limits) -> Pair {
    let mut pair = Pair {
        old_path: old.map(|o| o.path.clone()),
        new_path: Some(new.path.clone()),
        ..Pair::default()
    };
    let old_need = old.and_then(|o| o.need.as_ref());
    let new_need = new.need.as_ref();
    let nothing = Sizes::new();
    let old_sizes = old.map_or(&nothing, |o| &o.sizes);
    for (kind, what) in [(FLASH, "Flash"), (RAM, "RAM")] {
        let of = |need: &crate::mcu::Need| if kind == FLASH { need.flash } else { need.ram };
        let total = Change {
            name: what.to_owned(),
            old: old_need.map(of),
            new: new_need.map(of),
        };
        if total.old.is_some() && total.new.is_some() {
            let causes = causes(old_sizes, &new.sizes, kind);
            let named: i128 = causes.iter().map(Change::by).sum();
            pair.unnamed[kind] = total.by() - named;
            pair.causes[kind] = causes;
        }
        pair.totals.push(total);
    }
    pair.stacks = stacks(old, new);
    pair.shared = [
        old_sizes.len(),
        old_sizes
            .keys()
            .filter(|n| new.sizes.contains_key(*n))
            .count(),
    ];
    if let Some(old) = old {
        let heap = old.heap.as_ref().zip(new.heap.as_ref());
        pair.heap = heap.map(|(old, new)| Change {
            name: "RTOS heap need".to_owned(),
            old: Some(old.needs.into()),
            new: Some(new.needs.into()),
        });
        let dma = |c: &Checked| c.dma.as_ref().map_or(0, |d| d.rows.len());
        pair.lost = [
            (old.tasks.is_some(), new.tasks.is_some(), "RTOS tasks"),
            (
                old.interrupts.is_some(),
                new.interrupts.is_some(),
                "interrupts",
            ),
            (old.heap.is_some(), new.heap.is_some(), "FreeRTOS's heap"),
            (dma(old) > 0, dma(new) > 0, "DMA buffers"),
            (old.usage > 0, new.usage > 0, ".su files"),
        ]
        .into_iter()
        .filter(|(before, after, _)| *before && !after)
        .map(|(.., what)| what)
        .collect();
    }

    problems(&mut pair, old, new);
    let grown = [(limits.flash, 0), (limits.ram, 1)]
        .into_iter()
        .map(|(limit, kind)| (limit, &pair.totals[kind]))
        .chain(pair.stacks.iter().map(|change| (limits.stack, change)));
    let mut too_much = Vec::new();
    for (limit, change) in grown {
        let (Some(limit), Some(before), Some(after)) = (limit, change.old, change.new) else {
            continue;
        };
        if after.saturating_sub(before) > limit {
            too_much.push(Problem {
                name: change.name.clone(),
                code: "GREW",
                message: format!(
                    "Grew by {} from {} to {}; {} is allowed.",
                    show(after - before),
                    show(before),
                    show(after),
                    show(limit)
                ),
            });
        }
    }
    pair.new_problems.extend(too_much);

    match old {
        None => pair
            .notes
            .push("The old build does not have it, so all its problems are new.".into()),
        Some(old) => {
            for reason in &old.failed {
                if new.failed.contains(reason) {
                    pair.notes
                        .push(format!("Not checked in both builds: {reason}"));
                } else {
                    pair.notes
                        .push(format!("Not checked in the old build: {reason}"));
                }
            }
            if (old.usage == 0) != (new.usage == 0) {
                pair.notes.push(
                    "Only one build has .su files, so stack needs differ for that reason too."
                        .into(),
                );
            }
        }
    }
    let known = |reason: &&String| old.map_or(true, |o| !o.failed.contains(reason));
    pair.failed = new.failed.iter().filter(known).cloned().collect();
    if new.need.is_none() && pair.failed.is_empty() {
        pair.failed.extend(new.failed.iter().cloned());
    }
    // A limit that cannot be checked must not look like a pass.
    if let Some(old) = old {
        let unread =
            |kind: usize| pair.totals[kind].old.is_none() || pair.totals[kind].new.is_none();
        let sizes = limits.flash.is_some() && unread(FLASH) || limits.ram.is_some() && unread(RAM);
        let stacks = limits.stack.is_some() && !(old.failed.is_empty() && new.failed.is_empty());
        if sizes || stacks {
            let text = "The growth limit was not fully checked, because a build could not be read completely.";
            pair.failed.push(text.into());
        }
    }
    pair
}

fn causes(old: &Sizes, new: &Sizes, kind: usize) -> Vec<Change> {
    let names: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let size = |sizes: &Sizes, name: &String| {
        let found = sizes.get(name).map(|s| s[kind]);
        found.filter(|size| *size > 0)
    };
    let mut changes: Vec<Change> = names
        .into_iter()
        .map(|name| Change {
            name: name.clone(),
            old: size(old, name),
            new: size(new, name),
        })
        .filter(|change| change.by() != 0)
        .collect();
    changes.sort_by_key(|change| std::cmp::Reverse(change.by().abs()));
    changes
}

/// The stack that each task needs. Of tasks with the same function, the one
/// that needs most counts.
fn needs(checked: &Checked) -> BTreeMap<String, u64> {
    let mut all = BTreeMap::new();
    for row in checked.tasks.iter().flatten() {
        if let Some(needs) = row.needs().filter(|_| !row.entry.is_empty()) {
            let most = all.entry(row.entry.clone()).or_insert(needs);
            *most = needs.max(*most);
        }
    }
    if let Some(found) = &checked.interrupts {
        all.insert(MAIN.to_owned(), found.stack.needs);
    }
    all
}

const MAIN: &str = "Main stack";

fn stacks(old: Option<&Checked>, new: &Checked) -> Vec<Change> {
    let before = old.map(needs).unwrap_or_default();
    let after = needs(new);
    let mut names: Vec<&String> = before.keys().chain(after.keys()).collect();
    names.sort_by_key(|name| (*name == MAIN, *name));
    names.dedup();
    let change = |name: &String| Change {
        name: name.clone(),
        old: before.get(name).copied(),
        new: after.get(name).copied(),
    };
    names.into_iter().map(change).collect()
}

/// By how much each stack is too small.
fn shortage(checked: &Checked, name: &str) -> u64 {
    let tasks = checked.tasks.iter().flatten();
    let tasks = tasks.filter(|row| row.name() == name);
    let tasks = tasks.filter_map(|row| Some(row.needs()?.saturating_sub(row.stack?)));
    let main = checked.interrupts.iter().filter(|_| name == MAIN);
    let main = main.filter_map(|f| Some(f.stack.needs.saturating_sub(f.stack.size?)));
    tasks.chain(main).max().unwrap_or(0)
}

/// Problems are the same if they concern the same thing in the same way, even
/// if a number in the message differs.
type Key = (String, &'static str, String);

fn problems(pair: &mut Pair, old: Option<&Checked>, new: &Checked) {
    let key = |name: &String, issue: &Issue| -> Key {
        // A message about a forbidden call starts with its name.
        let first = issue.message.split(' ').next().unwrap_or("");
        (name.clone(), issue.status.code(), first.to_owned())
    };
    let list = |checked: &Checked| -> Vec<(Key, Problem)> {
        let issues = checked.issues().into_iter().map(|(name, issue)| {
            let problem = Problem {
                name: name.clone(),
                code: issue.status.code(),
                message: issue.message.clone(),
            };
            (key(&name, issue), problem)
        });
        let fits = checked.fits.iter().filter(|_| !checked.fits());
        let fits = fits.map(|(mcu, verdict, reasons)| {
            let problem = Problem {
                name: mcu.name.clone(),
                code: verdict.code(),
                message: reasons.join(" "),
            };
            ((mcu.name.clone(), verdict.code(), String::new()), problem)
        });
        issues.chain(fits).collect()
    };
    let mut before = old.map(list).unwrap_or_default();
    for (key, mut problem) in list(new) {
        let Some(at) = before.iter().position(|(known, _)| *known == key) else {
            pair.new_problems.push(problem);
            continue;
        };
        before.remove(at);
        let short = old.map_or(0, |old| shortage(old, &problem.name));
        if problem.code == "STACK_TOO_SMALL" && shortage(new, &problem.name) > short {
            problem.message = format!("Worse than before. {}", problem.message);
            pair.new_problems.push(problem);
        } else {
            pair.remaining += 1;
        }
    }
    pair.solved = before.into_iter().map(|(_, problem)| problem).collect();
}
