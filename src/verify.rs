//! The validation engine: compares a report with the firmware.

use crate::calls::{CallGraph, Limits};
use crate::elf::{plain_name, Elf, Function};
use crate::names::{self, Match};
use crate::report::{Entry, Frame, Report};
use crate::su::{StackUsage, Usage};
use crate::{err, Result};
use std::collections::{BTreeMap, BTreeSet};

/// Ordered by how much doubt each one casts on the reported number. The first
/// one found becomes the headline status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    UnresolvedTask,
    MissingSymbol,
    MissingReport,
    WrongFunction,
    Ambiguous,
    UnverifiedName,
    StaleReport,
    NotFromIsr,
    MissingHandler,
    RiskyInIsr,
    MissingVolatile,
    OverrunNotCleared,
    PriorityTooHigh,
    UnknownPriority,
    UnboundedFrame,
    AmbiguousFrame,
    Underreported,
    UnknownFrame,
    Unbounded,
    OverBudget,
    StackTooSmall,
    HeapTooSmall,
    HeapNotLocked,
    HeapStuck,
    FormatNotSupported,
    CacheNotHandled,
    CacheLineShared,
    TaskReturns,
    NotInFlash,
    Semihosting,
    BadVectorTable,
    BadStackStart,
    FpuOff,
    ConstructorsNotRun,
    DmaUnreachable,
    UnknownBuffer,
    UnknownStack,
    Ok,
}

impl Status {
    pub fn code(self) -> &'static str {
        match self {
            Status::UnresolvedTask => "UNRESOLVED_TASK",
            Status::MissingSymbol => "MISSING_SYMBOL",
            Status::MissingReport => "MISSING_REPORT",
            Status::WrongFunction => "WRONG_FUNCTION",
            Status::Ambiguous => "AMBIGUOUS",
            Status::UnverifiedName => "UNVERIFIED_NAME",
            Status::StaleReport => "STALE_REPORT",
            Status::UnknownFrame => "UNKNOWN_FRAME",
            Status::UnboundedFrame => "UNBOUNDED_FRAME",
            Status::AmbiguousFrame => "AMBIGUOUS_FRAME",
            Status::Underreported => "UNDERREPORTED",
            Status::Unbounded => "UNBOUNDED",
            Status::OverBudget => "OVER_BUDGET",
            Status::StackTooSmall => "STACK_TOO_SMALL",
            Status::NotFromIsr => "NOT_FROM_ISR",
            Status::MissingHandler => "MISSING_HANDLER",
            Status::RiskyInIsr => "RISKY_IN_ISR",
            Status::MissingVolatile => "MISSING_VOLATILE",
            Status::OverrunNotCleared => "OVERRUN_NOT_CLEARED",
            Status::PriorityTooHigh => "PRIORITY_TOO_HIGH",
            Status::UnknownPriority => "UNKNOWN_PRIORITY",
            Status::HeapTooSmall => "HEAP_TOO_SMALL",
            Status::HeapNotLocked => "HEAP_NOT_LOCKED",
            Status::HeapStuck => "HEAP_STUCK",
            Status::FormatNotSupported => "FORMAT_NOT_SUPPORTED",
            Status::CacheNotHandled => "CACHE_NOT_HANDLED",
            Status::CacheLineShared => "CACHE_LINE_SHARED",
            Status::TaskReturns => "TASK_RETURNS",
            Status::NotInFlash => "NOT_IN_FLASH",
            Status::Semihosting => "SEMIHOSTING",
            Status::BadVectorTable => "BAD_VECTOR_TABLE",
            Status::BadStackStart => "BAD_STACK_START",
            Status::FpuOff => "FPU_OFF",
            Status::ConstructorsNotRun => "CONSTRUCTORS_NOT_RUN",
            Status::DmaUnreachable => "DMA_UNREACHABLE",
            Status::UnknownBuffer => "UNKNOWN_BUFFER",
            Status::UnknownStack => "UNKNOWN_STACK",
            Status::Ok => "OK",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub status: Status,
    pub message: String,
    /// Addresses of the calls that lead to the problem.
    pub calls: Vec<u32>,
    /// Filled in at the end, by [`crate::places::Places`].
    pub place: Option<crate::places::Place>,
}

impl Issue {
    pub fn new(status: Status, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            calls: Vec::new(),
            place: None,
        }
    }

    pub fn after(mut self, calls: Vec<u32>) -> Self {
        self.calls = calls;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub address: u32,
    pub symbol: String,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub target: String,
    pub reported: Option<u64>,
    pub budget: Option<u64>,
    pub candidates: Vec<Candidate>,
    /// Sorted, most serious first. Empty means the checks passed.
    pub issues: Vec<Issue>,
    /// Limits of the analysis. They do not fail the check unless asked to.
    pub notes: Vec<String>,
}

impl Finding {
    pub fn status(&self) -> Status {
        self.issues.first().map_or(Status::Ok, |i| i.status)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    /// Source file, for `sensor.c:process`.
    pub file: Option<String>,
    /// Overrides the limit stored in the report.
    pub budget: Option<u64>,
}

impl Target {
    /// `[file.c:]name[:::bytes]`; `:::` is the syntax the original uses.
    pub fn parse(text: &str) -> Result<Self> {
        let (name, budget) = match text.split_once(":::") {
            Some((name, limit)) => match limit.parse::<u64>() {
                Ok(limit) => (name, Some(limit)),
                Err(_) => return err(format!("budget in {text:?} must be a whole number")),
            },
            None => (text, None),
        };
        // A dot tells `sensor.c:process` from the C++ name `Sensor::poll`.
        let (file, name) = match name.split_once(':') {
            Some((file, rest)) if file.contains('.') && !rest.starts_with(':') => {
                (Some(file.to_owned()), rest)
            }
            _ => (None, name),
        };
        if name.is_empty() {
            return err("a target needs a function name");
        }
        Ok(Self {
            name: name.to_owned(),
            file,
            budget,
        })
    }

    /// How the target was written, without its budget.
    pub fn label(&self) -> String {
        match &self.file {
            Some(file) => format!("{file}:{}", self.name),
            None => self.name.clone(),
        }
    }
}

/// Checks the given targets, or every report entry when there are none.
/// `strict` also fails targets whose stack use cannot be bounded statically.
pub fn verify(
    elf: &Elf,
    report: &Report,
    targets: &[Target],
    usage: Option<&StackUsage>,
    strict: bool,
) -> Result<Vec<Finding>> {
    verify_with(elf, report, targets, usage, strict, &Settled::default())
}

/// Names of functions for which the caller counts something itself.
#[derive(Debug, Default)]
pub(crate) struct Settled {
    /// Calls through pointers
    pub pointers: BTreeSet<String>,
    /// Recursion
    pub recursion: BTreeSet<String>,
}

pub(crate) fn verify_with(
    elf: &Elf,
    report: &Report,
    targets: &[Target],
    usage: Option<&StackUsage>,
    strict: bool,
    settled: &Settled,
) -> Result<Vec<Finding>> {
    let every: Vec<Target>;
    let targets = if targets.is_empty() {
        every = report
            .entries
            .iter()
            .map(|e| Target {
                name: e.name.clone(),
                file: None,
                budget: None,
            })
            .collect();
        &every
    } else {
        targets
    };
    if targets.is_empty() {
        return err("nothing to check: the stack_report is empty");
    }
    let mut seen = BTreeSet::new();
    if let Some(twice) = targets.iter().find(|t| !seen.insert(t.label())) {
        return err(format!("target {:?} was given twice", twice.label()));
    }
    let nothing = StackUsage::default();
    let graph = CallGraph::new(elf, usage.unwrap_or(&nothing));
    Ok(targets
        .iter()
        .map(|target| check(elf, report, target, usage, &graph, strict, settled))
        .collect())
}

fn check(
    elf: &Elf,
    report: &Report,
    target: &Target,
    usage: Option<&StackUsage>,
    graph: &CallGraph<'_>,
    strict: bool,
    settled: &Settled,
) -> Finding {
    let named = elf.candidates(&target.name);
    let candidates = match &target.file {
        Some(file) => in_file(&named, file, usage),
        None => named.clone(),
    };
    let entry = report
        .entry(&target.label())
        .or_else(|| report.entry(&target.name));
    // A report from stackcheck-pages says which code it describes.
    let exact = entry.and_then(|entry| {
        let address = entry.address?;
        let name = &entry.frames[entry.position].name;
        let matches = |f: &&Function| f.address == address && f.name == *name;
        Some(elf.functions.iter().find(matches))
    });
    let budget = target.budget.or(entry.and_then(|e| e.limit));
    let mut issues = Vec::new();
    let mut notes = Vec::new();
    let mut add = |status, message: String| issues.push(Issue::new(status, message));
    // Whether the reported number can belong to the requested function.
    let mut relevant = true;

    let candidates = match (exact, entry) {
        (Some(Some(function)), Some(entry)) => {
            let frame = &entry.frames[entry.position];
            let same = names::matches(&target.name, &function.name, &frame.function);
            if same == Match::No {
                relevant = false;
                add(
                    Status::WrongFunction,
                    format!(
                        "The reported number belongs to {}, not to {}.",
                        function.name, target.name
                    ),
                );
            } else if same == Match::Unclear {
                add(
                    Status::UnverifiedName,
                    format!(
                        "Cannot confirm that {} is {}. Use the raw symbol as the target.",
                        target.name, function.name
                    ),
                );
            }
            if same == Match::No {
                // Nothing else in the entry matters.
            } else if let Some(file) = &target.file {
                if !is_from(function, frame, file) {
                    relevant = false;
                    add(
                        Status::WrongFunction,
                        format!(
                            "The reported number belongs to a different {}.",
                            target.name
                        ),
                    );
                }
            } else {
                let reported = below(entry);
                // `named` misses readable C++ names, so look for other symbols
                // with this name and for what stackcheck-pages listed.
                let others: BTreeMap<u32, &Function> = elf
                    .functions
                    .iter()
                    .filter(|f| f.name == function.name || entry.others.contains(&f.address))
                    .chain(named.iter().copied())
                    .filter(|f| f.address != function.address)
                    .map(|f| (f.address, f))
                    .collect();
                let known = |f: &Function| graph.depth(f.address).map(|d| d.bytes);
                let covered = |f: &&Function| {
                    usage.is_some_and(|u| !u.sizes(f, &[]).is_empty())
                        && known(f).is_some_and(|bytes| bytes <= reported)
                        && graph.limits(f.address).is_empty()
                };
                let (safe, open): (Vec<_>, Vec<_>) = others.into_values().partition(covered);
                if !open.is_empty() {
                    add(
                        Status::Ambiguous,
                        format!(
                            "The report describes the {} in {}, but another one may need more. Choose one with FILE:{}.",
                            target.name,
                            frame.file.as_deref().unwrap_or("an unknown file"),
                            target.name
                        ),
                    );
                } else if !safe.is_empty() {
                    notes.push(format!(
                        "{} functions are called {}; the report describes the largest.",
                        safe.len() + 1,
                        target.name
                    ));
                }
            }
            vec![function]
        }
        _ => candidates,
    };

    match (candidates.len(), &target.file) {
        _ if matches!(exact, Some(Some(_))) => {}
        _ if exact.is_some() => {
            relevant = false;
            add(
                Status::StaleReport,
                "The report describes code at an address where the firmware has something else. They come from different builds."
                    .into(),
            );
        }
        (0, Some(file)) if !named.is_empty() => {
            let hint = if usage.is_none() && named.iter().any(|f| f.source.is_none()) {
                " Functions that are not static need --su-dir to find their file."
            } else {
                ""
            };
            relevant = false;
            add(
                Status::MissingSymbol,
                format!("The firmware has a {}, but none from {file}.{hint}", target.name),
            );
        }
        (0, _) => add(
            Status::MissingSymbol,
            "No such function in the firmware. Check the spelling, and whether it was inlined or removed."
                .into(),
        ),
        (1, Some(file)) if named.len() > 1 => {
            match entry.map(|entry| owner(entry, candidates[0], &named, usage)) {
                None | Some(Owner::Requested) => {}
                Some(Owner::Other) => {
                    relevant = false;
                    let needs = graph
                        .depth(candidates[0].address)
                        .map(|d| format!(" The one in {file} needs at least {} B.", d.bytes))
                        .unwrap_or_default();
                    add(
                        Status::WrongFunction,
                        format!(
                            "The reported number belongs to a different {}.{needs}",
                            target.name
                        ),
                    );
                }
                Some(Owner::Unclear) => {
                    let hint = if usage.is_none() {
                        " Pass --su-dir so frame sizes can tell them apart."
                    } else {
                        ""
                    };
                    add(
                        Status::Ambiguous,
                        format!(
                            "Cannot tell whether the report describes the {} in {file}.{hint}",
                            target.name
                        ),
                    );
                }
            }
        }
        (1, _) => {}
        _ => {
            let hint = entry
                .zip(usage)
                .and_then(|(entry, usage)| described_file(entry, usage))
                .map(|file| format!(" The reported frame size matches the one in {file}."))
                .unwrap_or_default();
            add(
                Status::Ambiguous,
                format!(
                    "Multiple code addresses. Use a unique entry point and regenerate the report.{hint}"
                ),
            );
        }
    }

    if let Some(addresses) = &report.addresses {
        let moved = addresses.iter().any(|(name, address)| {
            *name == target.name && !named.iter().any(|c| c.address == *address)
        });
        if moved && !named.is_empty() {
            add(
                Status::StaleReport,
                "The report lists this function at an address the firmware does not. They come from different builds."
                    .into(),
            );
        }
    }

    match entry {
        None => add(
            Status::MissingReport,
            "The report has no entry for this function, so nothing was checked.".into(),
        ),
        Some(entry) if relevant => {
            check_entry(entry, exact.is_some(), &mut add);
            let limits = match candidates[..] {
                [only] if usage.is_some() => graph.limits(only.address),
                _ => Limits::default(),
            };
            check_reachable(entry, &limits, usage, &mut add);
            let estimated: BTreeSet<String> = entry
                .frames
                .iter()
                .filter(|f| f.estimated)
                .map(|f| f.function.clone())
                .collect();
            if !estimated.is_empty() {
                notes.push(format!(
                    "The compiler gave no stack size for {}; stackcheck-pages worked out an upper limit from the machine code.",
                    shorten(&estimated)
                ));
            }
            if let Some(usage) = usage {
                check_sources(entry, usage, &mut add);
                if let [only] = candidates[..] {
                    check_depth(entry, only, graph, &mut add);
                }
            }
            if let Some(budget) = budget.filter(|b| entry.total > *b) {
                add(
                    Status::OverBudget,
                    format!("Over budget by {} B.", entry.total - budget),
                );
            }
        }
        Some(_) => {}
    }

    if let [only] = candidates[..] {
        let mut limits = graph.limits(only.address);
        if let Some(gaps) = entry.filter(|_| relevant).and_then(|e| e.gaps.as_ref()) {
            // The names there are readable ones, so the lists are not mixed.
            for (names, listed) in [
                (&mut limits.indirect, &gaps.indirect_calls),
                (&mut limits.recursive, &gaps.recursion),
            ] {
                if names.is_empty() {
                    names.extend(listed.iter().cloned());
                }
            }
        }
        limits.indirect.retain(|n| !settled.pointers.contains(n));
        limits.recursive.retain(|n| !settled.recursion.contains(n));
        for (names, what) in [
            (limits.indirect, POINTERS),
            (limits.recursive, "Recursion is counted only once; found in"),
            (
                limits.unread,
                "Calls in ARM-mode code or code without a size are not checked; found in",
            ),
        ] {
            if names.is_empty() {
                continue;
            }
            let message = format!("{what} {}.", shorten(&names));
            if strict {
                add(Status::Unbounded, message);
            } else {
                notes.push(message);
            }
        }
    }

    issues.sort_by_key(|issue| issue.status);
    Finding {
        target: target.label(),
        reported: entry.map(|e| e.total),
        budget,
        candidates: candidates
            .into_iter()
            .map(|f| Candidate {
                address: f.address,
                symbol: f.name.clone(),
                source: f.source.clone(),
            })
            .collect(),
        issues,
        notes,
    }
}

/// Start of the message about calls that nobody counted.
pub(crate) const POINTERS: &str = "Calls through function pointers are not counted; found in";

pub(crate) fn shorten(names: &BTreeSet<String>) -> String {
    const SHOWN: usize = 5;
    let mut text: Vec<&str> = names.iter().take(SHOWN).map(String::as_str).collect();
    let more = format!("{} more", names.len().saturating_sub(SHOWN));
    if names.len() > SHOWN {
        text.push(&more);
    }
    text.join(", ")
}

/// Candidates defined in `file`. ELF names the file only for `static`
/// functions, so global ones are looked up in the `.su` files.
fn in_file<'a>(
    named: &[&'a Function],
    file: &str,
    usage: Option<&StackUsage>,
) -> Vec<&'a Function> {
    let of = |wanted: bool| {
        named
            .iter()
            .copied()
            .filter(|f| match &f.source {
                Some(source) => wanted && source == file,
                None => !wanted && usage.is_some_and(|u| u.defines(file, f)),
            })
            .collect::<Vec<_>>()
    };
    let local = of(true);
    if local.is_empty() {
        of(false)
    } else {
        local
    }
}

enum Owner {
    Requested,
    Other,
    Unclear,
}

/// Decides which same-named function a report entry describes, by frame size.
/// Anything short of proof is `Unclear`.
fn owner(
    entry: &Entry,
    wanted: &Function,
    named: &[&Function],
    usage: Option<&StackUsage>,
) -> Owner {
    let (Some(usage), Some(size)) = (usage, entry.frames[entry.position].compiler_size()) else {
        return Owner::Unclear;
    };
    let files: Vec<&str> = named.iter().filter_map(|f| f.source.as_deref()).collect();
    let mine = usage.sizes(wanted, &files);
    let others: Vec<BTreeSet<u64>> = named
        .iter()
        .filter(|f| f.address != wanted.address)
        .map(|f| usage.sizes(f, &files))
        .collect();
    if mine.is_empty() || others.iter().any(BTreeSet::is_empty) {
        return Owner::Unclear;
    }
    let elsewhere = others.iter().any(|sizes| sizes.contains(&size));
    match (mine.contains(&size), elsewhere) {
        (true, false) if mine.len() == 1 => Owner::Requested,
        (false, true) => Owner::Other,
        _ => Owner::Unclear,
    }
}

/// Bytes the report counts from the function itself downwards.
fn below(entry: &Entry) -> u64 {
    entry.frames[entry.position..]
        .iter()
        .filter_map(|f| f.size)
        .sum()
}

/// Path components counted from the end, without the extension.
fn stem(path: &str) -> Vec<&str> {
    let stem = path
        .rsplit_once('.')
        .filter(|(_, extension)| !extension.contains(['/', '\\']))
        .map_or(path, |(stem, _)| stem);
    stem.rsplit(['/', '\\']).collect()
}

fn shared(a: &str, b: &str) -> usize {
    let (a, b) = (stem(a), stem(b));
    a.iter().zip(&b).take_while(|(a, b)| a == b).count()
}

/// Whether a function of an exact report comes from the file the user named.
fn is_from(function: &Function, frame: &Frame, file: &str) -> bool {
    let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
    let path = frame.file.as_deref().unwrap_or("").replace('\\', "/");
    let file = file.replace('\\', "/");
    function.source.as_ref().map_or(true, |s| s == name)
        && (path == file || path.ends_with(&format!("/{file}")))
}

/// Whether the folder in the report settles which `.su` line belongs to it.
fn settled(frame: &Frame, known: &[&Usage]) -> bool {
    let Some(file) = &frame.file else {
        return false;
    };
    let score = |u: &Usage| shared(&u.origin, file);
    let best = known.iter().map(|u| score(u)).max().unwrap_or(0);
    let mut nearest = known.iter().filter(|u| score(u) == best);
    best > 1 && nearest.all(|u| Some(u.size) == frame.compiler_size())
}

fn check_depth(
    entry: &Entry,
    function: &Function,
    graph: &CallGraph<'_>,
    add: &mut impl FnMut(Status, String),
) {
    let reported = below(entry);
    let Some(depth) = graph.depth(function.address) else {
        return;
    };
    if depth.bytes > reported {
        add(
            Status::Underreported,
            format!(
                "The report counts {reported} B from this function down, but the machine code and .su files give at least {} B: {}.",
                depth.bytes,
                depth.path.join(" -> ")
            ),
        );
    }
}

fn check_entry(entry: &Entry, exact: bool, add: &mut impl FnMut(Status, String)) {
    let target = &entry.frames[entry.position];
    if !exact && target.name != target.function {
        add(
            Status::UnverifiedName,
            format!(
                "The report calls it {:?} but the raw symbol is {:?}. C++ names are not supported yet.",
                target.function, target.name
            ),
        );
    }
    let unknown: Vec<&str> = entry
        .frames
        .iter()
        .filter(|f| f.size.is_none())
        .map(|f| f.function.as_str())
        .collect();
    if !unknown.is_empty() {
        add(
            Status::UnknownFrame,
            format!(
                "No stack size for {}. The report counts it as 0 B, so the real total is higher.",
                unknown.join(", ")
            ),
        );
    }
}

/// Finds functions that the reported path does not pass through, but that may
/// need more than it.
fn check_reachable(
    entry: &Entry,
    limits: &Limits,
    usage: Option<&StackUsage>,
    add: &mut impl FnMut(Status, String),
) {
    let gaps = entry.gaps.as_ref();
    // Frames on the path have their own checks.
    let on_path = |name: &String| {
        let same = |f: &&Frame| f.function == *name || plain_name(name) == f.name;
        entry.frames.iter().filter(same).any(|f| {
            f.size.is_none()
                || usage.is_some_and(|u| {
                    u.named(&f.name)
                        .any(|u| u.unbounded && Some(u.size) == f.compiler_size())
                })
        })
    };
    let pick = |listed: Option<&Vec<String>>, found: &BTreeSet<String>| -> BTreeSet<String> {
        match listed {
            Some(listed) if !listed.is_empty() => listed.iter().cloned().collect(),
            _ => found.clone(),
        }
    };
    let mut open = pick(gaps.map(|g| &g.dynamic_stack), &limits.unbounded);
    open.retain(|name| !on_path(name));
    if !open.is_empty() {
        add(
            Status::UnboundedFrame,
            format!(
                "A frame of variable size can be reached, so the real total may be higher: {}.",
                shorten(&open)
            ),
        );
    }
    // stackcheck-pages also reads machine code, so its list replaces ours.
    let mut unknown = match gaps {
        Some(gaps) => gaps.unknown_stack.iter().cloned().collect(),
        None => limits.unknown.clone(),
    };
    unknown.retain(|name| !entry.frames.iter().any(|f| f.function == *name));
    if !unknown.is_empty() {
        add(
            Status::UnknownFrame,
            format!(
                "The total leaves out functions without a known stack size: {}.",
                shorten(&unknown)
            ),
        );
    }
}

fn check_sources(entry: &Entry, usage: &StackUsage, add: &mut impl FnMut(Status, String)) {
    let mut seen = BTreeSet::new();
    for frame in entry.frames.iter().filter(|f| seen.insert(&f.name)) {
        let known: Vec<_> = usage.named(&frame.name).collect();
        let Some(size) = frame.compiler_size() else {
            continue;
        };
        if known.is_empty() {
            continue;
        }
        if !known.iter().any(|u| u.size == size) {
            add(
                Status::StaleReport,
                format!(
                    "The report gives {} a {size} B frame, which no .su file does. The files come from different builds, or the report has another function's size.",
                    frame.name
                ),
            );
        }
        if let Some(open) = known.iter().find(|u| u.unbounded && u.size == size) {
            add(
                Status::UnboundedFrame,
                format!(
                    "{} ({}:{}) allocates a variable amount of stack, so {size} B is only its minimum.",
                    frame.name, open.file, open.line
                ),
            );
        }
        if settled(frame, &known) {
            continue;
        }
        if let Some((one, other)) = known.iter().find_map(|u| Some((u, usage.confusable(u)?))) {
            add(
                Status::AmbiguousFrame,
                format!(
                    "The report cannot tell which {} belongs to {}: it ignores directories, and {} says {} B while {} says {} B.",
                    one.file, frame.name, one.origin, one.size, other.origin, other.size
                ),
            );
        }
    }
}

/// The one source file whose frame size matches the reported function.
fn described_file<'a>(entry: &'a Entry, usage: &'a StackUsage) -> Option<&'a str> {
    let frame = &entry.frames[entry.position];
    let mut matching = usage
        .named(&frame.name)
        .filter(|u| Some(u.size) == frame.compiler_size());
    let first = matching.next()?;
    matching.next().is_none().then_some(first.file.as_str())
}
