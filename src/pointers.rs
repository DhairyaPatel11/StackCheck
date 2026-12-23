//! Which functions a call through a function pointer can reach.
//!
//! `constants` says where each called address comes from. A table that the
//! program cannot change settles it. A variable in RAM does not: the functions
//! seen stored there are possible, but others may be too. Nothing is guessed;
//! a call that leaves no trace has no targets here.

use crate::calls::{pointer_sites, CallGraph};
use crate::constants::{self, Facts, Known, Site};
use crate::elf::{Elf, Function};
use crate::su::StackUsage;
use crate::{err, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// How far arguments are followed from caller to caller.
const LEVELS: usize = 6;
/// The file may be hostile, so the work has a limit.
const WORK: usize = 300_000;

/// One call, or jump, through a pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub function: u32,
    /// Address of the instruction.
    pub address: u32,
    /// Leaves the function, so its frame is gone.
    pub tail: bool,
    pub targets: BTreeSet<u32>,
    /// No other target is possible.
    pub complete: bool,
    /// Where the address comes from.
    pub origin: String,
}

#[derive(Debug, Default)]
pub struct Pointers {
    pub calls: Vec<Call>,
    /// Functions whose address is stored or built somewhere, except those
    /// that only the vector table holds.
    pub candidates: BTreeSet<u32>,
    names: BTreeMap<u32, String>,
    /// How many calls of a function can be open at once, as given.
    limits: BTreeMap<u32, u64>,
}

/// One or more equal calls in one function, ready to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub caller: String,
    /// Address of the function, and of each call in it.
    pub function: u32,
    pub addresses: Vec<u32>,
    pub complete: bool,
    pub origin: String,
    pub targets: Vec<Target>,
}

/// A function that a pointer can lead to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub address: u32,
    /// Stack that it needs with everything it calls, as far as known.
    pub bytes: u64,
}

impl Row {
    pub fn code(&self) -> &'static str {
        match (self.complete, self.targets.is_empty()) {
            (true, _) => "KNOWN",
            (false, false) => "PARTLY",
            (false, true) => "OPEN",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    pub calls: Vec<Row>,
    /// Where the open calls could lead, largest first.
    pub candidates: Vec<Target>,
}

/// Everything about pointers in the firmware, with stack sizes.
pub fn list(elf: &Elf, usage: Option<&StackUsage>, given: &[Given]) -> Result<List> {
    let found = find(elf, given)?;
    let nothing = StackUsage::default();
    let mut graph = CallGraph::with_estimates(elf, usage.unwrap_or(&nothing));
    found.connect(&mut graph, &BTreeSet::new());
    let mut depths: HashMap<u32, u64> = HashMap::new();
    let mut targets = |addresses: &BTreeSet<u32>| {
        let target = |address: &u32| Target {
            name: found.name(*address).to_owned(),
            address: *address,
            bytes: *depths
                .entry(*address)
                .or_insert_with(|| graph.depth(*address).map_or(0, |d| d.bytes)),
        };
        let mut all: Vec<Target> = addresses.iter().map(target).collect();
        all.sort_by_key(|t| (std::cmp::Reverse(t.bytes), t.name.clone()));
        all
    };
    let mut calls: Vec<Row> = Vec::new();
    for call in &found.calls {
        let row = Row {
            caller: found.name(call.function).to_owned(),
            function: call.function,
            addresses: vec![call.address],
            complete: call.complete,
            origin: call.origin.clone(),
            targets: targets(&call.targets),
        };
        let same = |old: &&mut Row| {
            old.function == row.function
                && (old.complete, &old.origin, &old.targets)
                    == (row.complete, &row.origin, &row.targets)
        };
        match calls.iter_mut().rev().take(100).find(same) {
            Some(old) => old.addresses.push(call.address),
            None => calls.push(row),
        }
    }
    let open = calls.iter().any(|row| !row.complete);
    // Tasks are started by the kernel, not called.
    let tasks = crate::tasks::find(elf, &[]).unwrap_or_default().found;
    let mut candidates = found.candidates.clone();
    candidates.retain(|address| !tasks.iter().any(|t| t.address == *address));
    Ok(List {
        candidates: if open {
            targets(&candidates)
        } else {
            Vec::new()
        },
        calls,
    })
}

/// What the user knows from the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    /// A function, and another that it calls through a pointer.
    Call(String, String),
    /// A function that calls itself, and how many of its calls can be open at
    /// once, counting the first.
    Recursion(String, u64),
}

/// Reads `CALLER->CALLEE`.
pub fn parse(text: &str) -> Result<Given> {
    match text.split_once("->") {
        Some((from, to)) if !from.trim().is_empty() && !to.trim().is_empty() => {
            Ok(Given::Call(from.trim().to_owned(), to.trim().to_owned()))
        }
        _ => err(format!("--call needs \"CALLER->CALLEE\", not {text:?}")),
    }
}

/// Reads `FUNCTION=N`.
pub fn parse_recursion(text: &str) -> Result<Given> {
    let parts = text.rsplit_once('=');
    let number = parts.and_then(|(_, n)| n.trim().parse::<u32>().ok());
    match (parts, number) {
        (Some((name, _)), Some(number)) if number > 0 && !name.trim().is_empty() => {
            Ok(Given::Recursion(name.trim().to_owned(), number.into()))
        }
        _ => err(format!(
            "--recursion needs FUNCTION=N, where N is how many calls can be open at once, not {text:?}"
        )),
    }
}

struct Firmware<'a> {
    elf: &'a Elf,
    functions: BTreeMap<u32, Function>,
    facts: BTreeMap<u32, Facts>,
    callers: HashMap<u32, Vec<(u32, Site)>>,
    /// Functions whose address may be used as data. Direct calls are then not
    /// all of the calls.
    taken: BTreeSet<u32>,
    /// Functions seen stored to memory: place, whether the whole variable is
    /// meant, and the function.
    stored: Vec<(u32, bool, u32)>,
    /// Steps left before the search gives up.
    work: usize,
    /// Every function could be decoded, so no call is overlooked.
    all_read: bool,
}

/// Finds every call through a pointer.
pub fn find(elf: &Elf, given: &[Given]) -> Result<Pointers> {
    let mut firmware = Firmware::read(elf);
    firmware.read_stores();
    let mut out = Pointers {
        candidates: firmware.candidates(),
        ..Pointers::default()
    };
    let functions: Vec<Function> = firmware.functions.values().cloned().collect();
    for function in &functions {
        for (address, tail) in pointer_sites(elf, function) {
            let value = firmware.facts.get(&function.address);
            let value = value.and_then(|f| f.pointers.get(&address)).copied();
            let mut call = Call {
                function: function.address,
                address,
                tail,
                targets: BTreeSet::new(),
                complete: true,
                origin: String::new(),
            };
            let mut seen = HashSet::new();
            let value = value.unwrap_or(Known::Unknown);
            firmware.follow(function.address, value, 0, &mut seen, &mut call);
            if call.targets.is_empty() {
                call.complete = false;
            }
            if call.origin.is_empty() {
                call.origin = "a place that could not be read".into();
            }
            out.calls.push(call);
        }
    }
    out.names = names(&functions);
    out.apply(given)?;
    if !out.limits.is_empty() {
        out.check_limits(elf)?;
    }
    Ok(out)
}

/// `name`, or `file.c:name` if several functions have that name.
fn names(functions: &[Function]) -> BTreeMap<u32, String> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for function in functions {
        *count.entry(&function.name).or_default() += 1;
    }
    let label = |f: &Function| match &f.source {
        Some(file) if count[f.name.as_str()] > 1 => format!("{file}:{}", f.name),
        _ => f.name.clone(),
    };
    functions.iter().map(|f| (f.address, label(f))).collect()
}

impl Pointers {
    pub fn name(&self, address: u32) -> &str {
        self.names.get(&address).map_or("?", String::as_str)
    }

    /// Names of the functions in which every such call is settled.
    pub fn settled(&self) -> BTreeSet<String> {
        let open: BTreeSet<u32> = self
            .calls
            .iter()
            .filter(|c| !c.complete)
            .map(|c| c.function)
            .collect();
        let closed = self
            .calls
            .iter()
            .map(|c| c.function)
            .filter(|f| !open.contains(f));
        closed.map(|f| self.name(f).to_owned()).collect()
    }

    /// Adds the known targets to the direct calls, except in the functions in
    /// `skipped`.
    pub fn connect(&self, graph: &mut CallGraph<'_>, skipped: &BTreeSet<u32>) {
        self.add_to(graph, skipped);
        graph.bound(&self.limits);
    }

    fn add_to(&self, graph: &mut CallGraph<'_>, skipped: &BTreeSet<u32>) {
        let calls = || self.calls.iter().filter(|c| !skipped.contains(&c.function));
        for call in calls() {
            for to in &call.targets {
                graph.add(call.function, *to, call.tail);
            }
        }
        let open: BTreeSet<u32> = calls()
            .filter(|c| !c.complete)
            .map(|c| c.function)
            .collect();
        for call in calls().filter(|c| !open.contains(&c.function)) {
            graph.settle(call.function);
        }
        graph.find_recursion();
    }

    /// A limit that would not count is a mistake, not something to overlook.
    fn check_limits(&self, elf: &Elf) -> Result<()> {
        let mut graph = CallGraph::with_estimates(elf, &StackUsage::default());
        self.add_to(&mut graph, &BTreeSet::new());
        for address in self.limits.keys() {
            if !graph.calls_itself(*address) {
                return err(format!(
                    "--recursion: {} does not call itself, as far as this can be seen",
                    self.name(*address)
                ));
            }
        }
        if let Some((function, others)) = graph.bound(&self.limits).first() {
            let mut names: Vec<&str> = others.iter().take(5).map(|a| self.name(*a)).collect();
            if others.len() > names.len() {
                names.push("...");
            }
            return err(format!(
                "--recursion: a limit for {} is not enough, because these can call themselves without it: {}",
                self.name(*function),
                names.join(", ")
            ));
        }
        Ok(())
    }

    fn apply(&mut self, given: &[Given]) -> Result<()> {
        let mut confirmed: BTreeSet<u32> = BTreeSet::new();
        for given in given {
            let (from, to) = match given {
                Given::Call(from, to) => (from, to),
                Given::Recursion(name, limit) => {
                    let address = self.address(name, "--recursion")?;
                    if self.limits.insert(address, *limit).is_some() {
                        return err(format!("--recursion: {name} was given twice"));
                    }
                    continue;
                }
            };
            let caller = self.address(from, "--call")?;
            let callee = self.address(to, "--call")?;
            let mut any = false;
            for call in self.calls.iter_mut().filter(|c| c.function == caller) {
                any = true;
                if !call.complete || confirmed.contains(&call.address) {
                    call.targets.insert(callee);
                    call.complete = true;
                    call.origin = "given with --call".into();
                    confirmed.insert(call.address);
                }
            }
            if !any {
                return err(format!("--call: {from} makes no call through a pointer"));
            }
        }
        Ok(())
    }

    fn address(&self, wanted: &str, option: &str) -> Result<u32> {
        let plain = |label: &str| {
            let name = label.rsplit_once(':').map_or(label, |(_, name)| name);
            name == wanted || crate::elf::puncover_name(name) == wanted
        };
        let exact: Vec<u32> = self.matching(|label| label == wanted);
        let found = if exact.is_empty() {
            self.matching(plain)
        } else {
            exact
        };
        match found[..] {
            [only] => Ok(only),
            [] => err(format!("{option}: no function {wanted:?}")),
            _ => err(format!(
                "{option}: several functions are called {wanted:?}; use file.c:{wanted}"
            )),
        }
    }

    fn matching(&self, wanted: impl Fn(&str) -> bool) -> Vec<u32> {
        let found = self.names.iter().filter(|(_, label)| wanted(label));
        found.map(|(address, _)| *address).collect()
    }
}

impl<'a> Firmware<'a> {
    fn read(elf: &'a Elf) -> Self {
        let sizes = elf.code_sizes();
        let mut functions: BTreeMap<u32, Function> = BTreeMap::new();
        for function in &elf.functions {
            functions
                .entry(function.address)
                .or_insert_with(|| Function {
                    size: sizes.get(&function.address).copied().unwrap_or(0),
                    ..function.clone()
                });
        }
        let named = |address: u32| functions.get(&address).map_or("?", |f| f.name.as_str());
        let is_switch = |to: u32| named(to).starts_with("__gnu_thumb1_case");
        let places = elf.stored_code_addresses();
        let facts: BTreeMap<u32, Facts> = functions
            .iter()
            .map(|(at, f)| (*at, constants::facts(elf, f, &places, &is_switch)))
            .collect();
        let mut callers: HashMap<u32, Vec<(u32, Site)>> = HashMap::new();
        for (from, facts) in &facts {
            for site in &facts.sites {
                let calls = callers.entry(site.to).or_default();
                calls.push((*from, site.clone()));
            }
        }
        let (low, high) = elf.immediate_halves();
        let built = |a: u32| low.contains(&(a as u16 | 1)) && high.contains(&((a >> 16) as u16));
        let taken = functions.keys().copied();
        let taken = taken.filter(|a| places.contains(a) || built(*a)).collect();
        let readable = |f: &Function| f.thumb && f.size > 0 && elf.code(f).is_some();
        Self {
            elf,
            all_read: functions.values().all(readable),
            functions,
            facts,
            callers,
            taken,
            stored: Vec::new(),
            work: WORK,
        }
    }

    fn function(&self, word: u32) -> Option<u32> {
        let known = word & 1 == 1 && self.functions.contains_key(&(word & !1));
        known.then_some(word & !1)
    }

    /// Records which functions the code stores in variables.
    fn read_stores(&mut self) {
        let from_caller = |known| matches!(known, Known::Argument(_) | Known::Field { .. });
        let mut seen = HashSet::new();
        let mut queue: Vec<(u32, Known, u32, Known, usize)> = Vec::new();
        for (function, facts) in &self.facts {
            for store in &facts.stores {
                queue.push((*function, store.base, store.offset, store.value, 0));
            }
        }
        let mut work = WORK;
        while let Some((function, base, offset, value, level)) = queue.pop() {
            if work == 0 {
                return;
            }
            work -= 1;
            if !from_caller(base) && !from_caller(value) {
                let Known::Const(word) = value else { continue };
                let Some(target) = self.function(word) else {
                    continue;
                };
                match base.plus(Known::Const(offset)) {
                    Known::Const(at) => self.stored.push((at, false, target)),
                    Known::Near(at) => self.stored.push((at, true, target)),
                    _ => {}
                }
                continue;
            }
            // Not a function address, so where it goes does not matter.
            let useless = match value {
                Known::Const(word) => self.function(word).is_none(),
                Known::Argument(_) | Known::Field { .. } => false,
                _ => true,
            };
            if useless || level == LEVELS {
                continue;
            }
            for (caller, site) in self.callers.get(&function).into_iter().flatten() {
                let base = base.in_caller(self.elf, &site.arguments);
                let value = value.in_caller(self.elf, &site.arguments);
                if seen.insert((*caller, base, offset, value)) {
                    queue.push((*caller, base, offset, value, level + 1));
                }
            }
        }
    }

    /// Adds everything that `value`, as seen in `function`, can be.
    fn follow(
        &mut self,
        function: u32,
        value: Known,
        level: usize,
        seen: &mut HashSet<(u32, Known)>,
        call: &mut Call,
    ) {
        if !seen.insert((function, value)) {
            return;
        }
        if self.work == 0 || level > LEVELS {
            call.complete = false;
            return;
        }
        self.work -= 1;
        match value {
            // Code checks for this before it calls.
            Known::Const(0) => {}
            Known::Const(word) => match self.function(word) {
                Some(target) => {
                    call.targets.insert(target);
                    if call.origin.is_empty() {
                        call.origin = "a constant".into();
                    }
                }
                None => call.complete = false,
            },
            Known::Memory { at, whole } => self.memory(at, whole, call),
            Known::Argument(_) | Known::Field { .. } => {
                if call.origin.is_empty() {
                    call.origin = format!("an argument of {}", self.functions[&function].name);
                }
                let callers = self.callers.get(&function).cloned().unwrap_or_default();
                if callers.is_empty() || self.taken.contains(&function) || !self.all_read {
                    call.complete = false;
                }
                for (caller, site) in callers {
                    let value = value.in_caller(self.elf, &site.arguments);
                    self.follow(caller, value, level + 1, seen, call);
                }
            }
            Known::Near(_) | Known::Frame(_) | Known::Stack | Known::System | Known::Unknown => {
                call.complete = false
            }
        }
    }

    /// The functions whose addresses a place in memory can hold.
    fn memory(&mut self, at: u32, whole: bool, call: &mut Call) {
        let variable = self.elf.variable_at(at);
        let constant = self.elf.constant(at).is_some();
        let known = variable.and_then(|(start, _)| self.elf.variables.get(&start));
        let name = match (known, variable) {
            (Some((_, name)), _) => name.clone(),
            (None, Some(_)) => "functions to run at the start".into(),
            _ => format!("memory at 0x{at:X}"),
        };
        if call.origin.is_empty() {
            let kind = if constant { "constant" } else { "variable" };
            call.origin = format!("the {kind} {name}");
        }
        call.complete &= constant;
        let places = match variable {
            Some((start, size)) if whole => start..start.saturating_add(size),
            None if whole => {
                call.complete = false;
                return;
            }
            _ => at..at.saturating_add(1),
        };
        for place in places.clone().step_by(4) {
            if self.work == 0 {
                call.complete = false;
                return;
            }
            self.work -= 1;
            let word = self.elf.word(place).unwrap_or(0);
            match self.function(word) {
                Some(target) => {
                    call.targets.insert(target);
                }
                // Something that runs, but has no name
                None if word & 1 == 1 && self.elf.is_code(word & !1) => call.complete = false,
                None => {}
            }
        }
        if !constant {
            let same = |place| variable.is_some() && self.elf.variable_at(place) == variable;
            for (place, anywhere, target) in &self.stored {
                if *place == at || (whole || *anywhere) && same(*place) {
                    call.targets.insert(*target);
                }
            }
        }
    }

    fn candidates(&self) -> BTreeSet<u32> {
        let tables = self.vector_tables();
        let in_table = |place: u32| {
            let mut tables = tables.iter();
            tables.any(|(start, size)| place >= *start && place - start < *size)
        };
        let stored = self.elf.stored_functions().into_iter();
        let mut found: BTreeSet<u32> = stored
            .filter(|(place, _)| !in_table(*place))
            .map(|(_, function)| function)
            .collect();
        let built = self.facts.values().flat_map(|f| &f.built);
        found.extend(built.filter_map(|word| self.function(*word)));
        found
    }

    /// Start and size of everything that looks like a vector table: the end of
    /// the stack, then the addresses of three functions.
    fn vector_tables(&self) -> Vec<(u32, u32)> {
        let word = |at: u32| self.elf.word(at).unwrap_or(0);
        let places = self.elf.table_places().into_iter();
        let table = |at: &u32| {
            let top = word(*at);
            (0x1000_0000..0x4000_0000).contains(&top)
                && top % 4 == 0
                && (1..4).all(|n| self.function(word(at.saturating_add(4 * n))).is_some())
        };
        let size = |at: u32| match self.elf.variable_at(at) {
            Some((start, size)) if start == at => (at, size),
            _ => (at, 0x400),
        };
        places.filter(table).map(size).collect()
    }
}
