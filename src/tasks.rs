//! Finds the RTOS tasks of a firmware, and checks each task's stack.
//!
//! The entry function and the stack size of a task are arguments of the call
//! that creates it, or fields of a table. Both are read from the ELF, so no
//! budget has to be typed in and none can be forgotten.

use crate::calls::{CallGraph, Limits};
use crate::constants::{self, Known, Site};
use crate::elf::{Elf, Function};
use crate::pointers::Pointers;
use crate::report::Report;
use crate::su::StackUsage;
use crate::verify::{shorten, verify_with, Finding, Issue, Settled, Status, Target, POINTERS};
use crate::{ends, err, newlib, Result};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rtos {
    FreeRtos,
    Zephyr,
}

/// Where a creating function gets the size of the stack from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Size {
    /// An argument, in units of this many bytes.
    Units(Register, u32),
    /// `stack_size` of the CMSIS `osThreadAttr_t` this argument points to.
    Attributes(Register),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Register {
    Const(u32),
    Argument(u8),
}

/// How one function creates tasks from its arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Recipe {
    entry: Register,
    size: Size,
}

const fn recipe(entry: u8, size: Size) -> Recipe {
    Recipe {
        entry: Register::Argument(entry),
        size,
    }
}

/// `xTaskCreate(code, name, depth, ...)`, with the depth in words.
const FREERTOS: Recipe = recipe(0, Size::Units(Register::Argument(2), 4));
/// `osThreadNew(code, argument, attributes)`
const CMSIS: Recipe = recipe(0, Size::Attributes(Register::Argument(2)));
/// `z_setup_new_thread(thread, stack, size, entry, ...)`
const ZEPHYR: Recipe = recipe(3, Size::Units(Register::Argument(2), 1));

/// `None`: creates a task, but from a structure that is not read.
const CREATORS: [(&str, Rtos, Option<Recipe>); 12] = [
    ("xTaskCreate", Rtos::FreeRtos, Some(FREERTOS)),
    ("xTaskCreateStatic", Rtos::FreeRtos, Some(FREERTOS)),
    ("xTaskCreateAffinitySet", Rtos::FreeRtos, Some(FREERTOS)),
    (
        "xTaskCreateStaticAffinitySet",
        Rtos::FreeRtos,
        Some(FREERTOS),
    ),
    ("xTaskGenericCreate", Rtos::FreeRtos, Some(FREERTOS)),
    ("xTaskCreateRestricted", Rtos::FreeRtos, None),
    ("xTaskCreateRestrictedStatic", Rtos::FreeRtos, None),
    ("MPU_xTaskCreate", Rtos::FreeRtos, Some(FREERTOS)),
    ("MPU_xTaskCreateStatic", Rtos::FreeRtos, Some(FREERTOS)),
    ("osThreadNew", Rtos::FreeRtos, Some(CMSIS)),
    ("osThreadCreate", Rtos::FreeRtos, None),
    ("z_setup_new_thread", Rtos::Zephyr, Some(ZEPHYR)),
];

/// Kernel functions behind the ones above. If anything else calls them, the
/// compiler has copied a creating function into its caller.
const INTERNAL: [&str; 9] = [
    "pxPortInitialiseStack",
    "prvInitialiseNewTask",
    "prvCreateTask",
    "prvCreateStaticTask",
    "prvCreateRestrictedTask",
    "prvCreateRestrictedStaticTask",
    "arch_new_thread",
    "z_arch_new_thread",
    "z_new_thread",
];

/// Creates the threads of the table that `static_threads` reads.
const TABLE_READERS: [&str; 2] = ["z_init_static_threads", "_init_static_threads"];

/// Lost to alignment at the top of the stack, or to a guard word at the end.
const RESERVED: u64 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub entry: String,
    pub address: u32,
    /// Source file, if needed to tell this entry from one with the same name.
    pub file: Option<String>,
    pub stack: u64,
    pub created_by: String,
    pub rtos: Rtos,
    /// Address of the call that creates it.
    pub created_at: Option<u32>,
}

/// A task that exists, but whose entry or stack size could not be read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unresolved {
    pub created_by: String,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct Tasks {
    pub found: Vec<Task>,
    pub unresolved: Vec<Unresolved>,
}

/// Reads all tasks out of the firmware. Calls made by the functions in
/// `skipped` are left out.
pub fn find(elf: &Elf, skipped: &[String]) -> Result<Tasks> {
    if !elf.is_cortex_m() {
        return err("tasks needs firmware for a Cortex-M processor");
    }
    if let Some(unknown) = skipped
        .iter()
        .find(|name| !elf.functions.iter().any(|f| f.name == **name))
    {
        return err(format!("--skip {unknown}: no such function"));
    }
    let mut by_address: HashMap<u32, &Function> = HashMap::new();
    for function in &elf.functions {
        by_address.entry(function.address).or_insert(function);
    }
    let named = |address: u32| by_address.get(&address).map_or("?", |f| f.name.as_str());
    let stored = elf.stored_code_addresses();
    let is_switch = |to: u32| named(to).starts_with("__gnu_thumb1_case");

    let roots: HashMap<u32, (Rtos, Option<Recipe>)> = elf
        .functions
        .iter()
        .filter_map(|f| {
            let plain = crate::elf::puncover_name(&f.name);
            let (_, rtos, recipe) = CREATORS.iter().find(|(name, ..)| *name == plain)?;
            // An optimised copy may take other arguments.
            Some((f.address, (*rtos, recipe.filter(|_| f.name == plain))))
        })
        .collect();

    // Calls grouped by the function they go to.
    let mut callers: HashMap<u32, Vec<(u32, Site)>> = HashMap::new();
    for function in by_address.values() {
        let ignored = roots.contains_key(&function.address)
            || TABLE_READERS.contains(&function.name.as_str())
            || skipped.contains(&function.name);
        if ignored {
            continue;
        }
        for site in constants::sites(elf, function, &stored, &is_switch) {
            let calls = callers.entry(site.to).or_default();
            calls.push((function.address, site));
        }
    }

    let mut tasks = Tasks::default();
    let mut problems = BTreeSet::new();
    let mut queue: Vec<(u32, Rtos, Recipe)> = Vec::new();
    for (address, (rtos, recipe)) in &roots {
        let known = |(_, site): &(u32, Site)| site.through_register;
        let explained = callers
            .get(address)
            .is_some_and(|calls| calls.iter().any(known));
        let name = named(*address);
        if stored.contains(address) && !explained && !skipped.iter().any(|s| s == name) {
            problems.insert(Unresolved {
                created_by: name.to_owned(),
                reason: "its address is stored, so it may be called through a pointer".into(),
            });
        }
        match recipe {
            Some(recipe) => queue.push((*address, *rtos, *recipe)),
            None => {
                for (caller, _) in callers.get(address).into_iter().flatten() {
                    problems.insert(Unresolved {
                        created_by: named(*caller).to_owned(),
                        reason: format!("{} is not supported", named(*address)),
                    });
                }
            }
        }
    }
    let mut seen: HashSet<(u32, Recipe)> = queue.iter().map(|(a, _, r)| (*a, *r)).collect();
    while let Some((creator, rtos, recipe)) = queue.pop() {
        for (caller, site) in callers.get(&creator).into_iter().flatten() {
            let mut fail = |reason: String| {
                problems.insert(Unresolved {
                    created_by: named(*caller).to_owned(),
                    reason,
                });
            };
            let place = format!("at 0x{:X}", site.address);
            let entry = fill(recipe.entry, site);
            let Some(entry) = entry.or_else(|| idle_task(elf, named(*caller))) else {
                fail(format!("the entry function {place} is not a constant"));
                continue;
            };
            let size = match recipe.size {
                Size::Units(from, unit) => fill(from, site).map(|r| Size::Units(r, unit)),
                Size::Attributes(from) => fill(from, site).map(Size::Attributes),
            };
            let Some(size) = size else {
                fail(format!("the stack size {place} is not a constant"));
                continue;
            };
            let bytes = match size {
                Size::Units(Register::Const(n), unit) => Some(u64::from(n) * u64::from(unit)),
                Size::Attributes(Register::Const(pointer)) => {
                    let field = pointer.checked_add(20).filter(|_| pointer != 0);
                    match field.and_then(|at| elf.constant(at)) {
                        Some(0) | None => {
                            fail(format!(
                                "the thread attributes {place} give no constant stack size"
                            ));
                            continue;
                        }
                        Some(bytes) => Some(u64::from(bytes)),
                    }
                }
                _ => None,
            };
            if let (Register::Const(entry), Some(stack)) = (entry, bytes) {
                match by_address.get(&(entry & !1)) {
                    Some(function) => {
                        let mut task = task(elf, function, stack, named(*caller), rtos);
                        task.created_at = Some(site.address);
                        tasks.found.push(task);
                    }
                    None => fail(format!(
                        "no function at 0x{entry:X}, the entry used {place}"
                    )),
                }
                continue;
            }
            // The caller passes on its own arguments, so look at its callers.
            let next = Recipe { entry, size };
            if !callers.contains_key(caller) {
                fail(
                    "it takes the task from its caller, and no direct call to it was found".into(),
                );
            } else if seen.insert((*caller, next)) {
                queue.push((*caller, rtos, next));
            }
        }
    }
    let plain = |address: u32| crate::elf::puncover_name(named(address));
    for (to, calls) in &callers {
        if !INTERNAL.contains(&plain(*to)) {
            continue;
        }
        for (caller, _) in calls {
            if !INTERNAL.contains(&plain(*caller)) {
                problems.insert(Unresolved {
                    created_by: named(*caller).to_owned(),
                    reason: "the compiler copied the function that creates tasks into it".into(),
                });
            }
        }
    }
    let exists = |name: &str| {
        let mut all = elf.functions.iter();
        all.any(|f| crate::elf::puncover_name(&f.name) == name)
    };
    // Every way to create a FreeRTOS task ends in this function.
    let scheduler = "vTaskSwitchContext";
    if exists(scheduler) && !exists(INTERNAL[0]) && !skipped.iter().any(|s| s == scheduler) {
        problems.insert(Unresolved {
            created_by: scheduler.into(),
            reason: format!("{} was inlined, so tasks may be missing", INTERNAL[0]),
        });
    }
    static_threads(elf, &by_address, &mut tasks, &mut problems);
    tasks.unresolved = problems.into_iter().collect();
    // Two calls may create the same task, for example after a restart.
    let order = |t: &Task| (t.entry.clone(), t.address, t.stack, t.created_by.clone());
    tasks.found.sort_by_key(order);
    tasks.found.dedup();
    if tasks.found.is_empty() && tasks.unresolved.is_empty() {
        return err(
            "no FreeRTOS or Zephyr tasks found; the functions that create them may be inlined or renamed",
        );
    }
    Ok(tasks)
}

/// FreeRTOS chooses the idle function in a loop over the processor cores.
/// With one core, which has no passive idle task, it is always this one.
fn idle_task(elf: &Elf, creator: &str) -> Option<Register> {
    if !["prvCreateIdleTasks", "vTaskStartScheduler"].contains(&creator) {
        return None;
    }
    let all = |name: &str| -> Vec<u32> {
        let named = elf.functions.iter().filter(|f| f.name == name);
        named.map(|f| f.address).collect()
    };
    match all("prvIdleTask")[..] {
        [only] if all("prvPassiveIdleTask").is_empty() => Some(Register::Const(only)),
        _ => None,
    }
}

fn fill(register: Register, site: &Site) -> Option<Register> {
    match register {
        Register::Const(_) => Some(register),
        Register::Argument(n) => match site.arguments[usize::from(n)] {
            Known::Const(value) => Some(Register::Const(value)),
            Known::Argument(n) => Some(Register::Argument(n)),
            _ => None,
        },
    }
}

fn task(elf: &Elf, entry: &Function, stack: u64, created_by: &str, rtos: Rtos) -> Task {
    let shared = elf
        .functions
        .iter()
        .any(|f| f.name == entry.name && f.address != entry.address);
    Task {
        entry: entry.name.clone(),
        address: entry.address,
        file: entry.source.clone().filter(|_| shared),
        stack,
        created_by: created_by.to_owned(),
        rtos,
        created_at: None,
    }
}

/// Zephyr's `K_THREAD_DEFINE`: a table in the firmware, one named record per
/// thread, which starts with thread, stack, stack size and entry.
fn static_threads(
    elf: &Elf,
    functions: &HashMap<u32, &Function>,
    tasks: &mut Tasks,
    problems: &mut BTreeSet<Unresolved>,
) {
    for (name, address) in &elf.static_threads {
        let field = |n: u32| address.checked_add(n).and_then(|at| elf.word(at));
        let entry = field(12).and_then(|entry| functions.get(&(entry & !1)));
        match (field(8), entry) {
            (Some(stack), Some(entry)) => {
                let by = format!("K_THREAD_DEFINE({name})");
                tasks
                    .found
                    .push(task(elf, entry, u64::from(stack), &by, Rtos::Zephyr));
            }
            _ => {
                problems.insert(Unresolved {
                    created_by: format!("K_THREAD_DEFINE({name})"),
                    reason: "its record could not be read".into(),
                });
            }
        }
    }
    if elf.static_threads.is_empty() && elf.static_thread_bytes > 0 {
        problems.insert(Unresolved {
            created_by: "K_THREAD_DEFINE".into(),
            reason: "the table of static threads has no symbols".into(),
        });
    }
}

/// Bytes put on a task's stack when it is interrupted at its deepest point.
fn switch_cost(rtos: Rtos, float: bool, pointer_authentication: bool) -> u64 {
    // Pushed by the processor: 8 registers, or 26 with floating point, and
    // up to one more word for alignment. Interrupts then use another stack.
    let hardware = if float { 104 + 4 } else { 32 + 4 };
    match rtos {
        // Zephyr keeps the other registers in the thread structure.
        Rtos::Zephyr => hardware,
        // FreeRTOS pushes r4 to r11 and up to three special registers, plus
        // s16 to s31, and the authentication keys on Armv8.1-M.
        Rtos::FreeRtos => {
            hardware
                + 32
                + 12
                + if float { 64 } else { 0 }
                + if pointer_authentication { 16 } else { 0 }
        }
    }
}

/// The result for one task, or for one that could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Entry function; empty if it is not known.
    pub entry: String,
    pub address: Option<u32>,
    pub created_by: String,
    pub created_at: Option<u32>,
    pub stack: Option<u64>,
    /// Deepest calls, from the report.
    pub calls: Option<u64>,
    pub switch: Option<u64>,
    pub issues: Vec<Issue>,
    pub notes: Vec<String>,
}

impl Row {
    pub fn status(&self) -> Status {
        self.issues.first().map_or(Status::Ok, |i| i.status)
    }

    pub fn name(&self) -> String {
        match self.entry.as_str() {
            "" => format!("task created by {}", self.created_by),
            entry => entry.to_owned(),
        }
    }

    /// Everything the task needs at its deepest point.
    pub fn needs(&self) -> Option<u64> {
        Some(self.calls? + self.switch? + RESERVED)
    }
}

/// Whether the firmware contains FreeRTOS or Zephyr.
pub fn has_rtos(elf: &Elf) -> bool {
    const KERNEL: [&str; 5] = [
        "vTaskSwitchContext",
        "vTaskStartScheduler",
        "z_cstart",
        "z_setup_new_thread",
        "z_impl_k_thread_create",
    ];
    let known = |name: &str| {
        KERNEL.contains(&name) || CREATORS.iter().any(|(creator, ..)| *creator == name)
    };
    let mut names = elf.functions.iter();
    names.any(|f| known(crate::elf::puncover_name(&f.name))) || elf.static_thread_bytes > 0
}

/// Checks every task without a report: the depth of the calls comes from the
/// machine code, and frames from `.su` files where there are any.
pub fn calculate(
    elf: &Elf,
    tasks: &Tasks,
    usage: Option<&StackUsage>,
    pointers: &Pointers,
    strict: bool,
) -> Vec<Row> {
    let nothing = StackUsage::default();
    let mut graph = CallGraph::with_estimates(elf, usage.unwrap_or(&nothing));
    pointers.connect(&mut graph, &BTreeSet::new());
    let float = FloatUse::new(elf);
    let mut rows = Vec::new();
    for task in &tasks.found {
        let mut row = row(elf, task, &graph, &float);
        match graph.depth(task.address) {
            Some(depth) => {
                row.calls = Some(depth.bytes);
                let needs = row.needs().unwrap_or(u64::MAX);
                if needs > task.stack {
                    row.issues.push(Issue::new(
                        Status::StackTooSmall,
                        format!(
                            "The stack is {} B too small. Deepest calls: {}.",
                            needs - task.stack,
                            depth.path.join(" -> ")
                        ),
                    ));
                }
            }
            None => row.issues.push(Issue::new(
                Status::UnknownFrame,
                "Its code could not be read.",
            )),
        }
        let limits = graph.limits(task.address);
        add_limits(&mut row, &limits, strict, "");
        rows.push(row);
    }
    newlib::check(elf, tasks, &graph, &mut rows);
    ends::check(elf, tasks, &graph, pointers, &mut rows);
    for row in &mut rows {
        row.issues.sort_by_key(|issue| issue.status);
    }
    rows.extend(unresolved(tasks));
    rows
}

/// Checks every task against `report`. Without a report, only lists them.
pub fn check(
    elf: &Elf,
    tasks: &Tasks,
    report: Option<&Report>,
    usage: Option<&StackUsage>,
    pointers: &Pointers,
    strict: bool,
) -> Result<Vec<Row>> {
    let nothing = StackUsage::default();
    let direct = CallGraph::with_estimates(elf, usage.unwrap_or(&nothing));
    let mut graph = CallGraph::with_estimates(elf, usage.unwrap_or(&nothing));
    pointers.connect(&mut graph, &BTreeSet::new());
    let settled = Settled {
        pointers: pointers.settled(),
        recursion: graph.bounded(),
    };
    let float = FloatUse::new(elf);
    let mut rows = Vec::new();
    for task in &tasks.found {
        let mut row = row(elf, task, &graph, &float);
        let switch = row.switch.unwrap_or(0);
        if let Some(report) = report {
            let available = task.stack.saturating_sub(RESERVED + switch);
            let target = Target {
                name: task.entry.clone(),
                file: task.file.clone(),
                budget: Some(available),
            };
            let mut finding = verify_with(elf, report, &[target], usage, strict, &settled)?;
            judge(&mut row, task, report, finding.remove(0));
            count_pointers(&mut row, task, &direct, &graph, strict);
        }
        rows.push(row);
    }
    if report.is_some() {
        newlib::check(elf, tasks, &graph, &mut rows);
        ends::check(elf, tasks, &graph, pointers, &mut rows);
    }
    rows.extend(unresolved(tasks));
    Ok(rows)
}

/// A task without results.
fn row(elf: &Elf, task: &Task, graph: &CallGraph<'_>, float: &FloatUse) -> Row {
    let switch = switch_cost(
        task.rtos,
        float.possible(graph, task.address),
        elf.has_pointer_authentication(),
    );
    Row {
        entry: task.label(),
        address: Some(task.address),
        created_by: task.created_by.clone(),
        created_at: task.created_at,
        stack: Some(task.stack),
        calls: None,
        switch: Some(switch),
        issues: Vec::new(),
        notes: Vec::new(),
    }
}

fn unresolved(tasks: &Tasks) -> impl Iterator<Item = Row> + '_ {
    tasks.unresolved.iter().map(|missing| Row {
        entry: String::new(),
        address: None,
        created_by: missing.created_by.clone(),
        created_at: None,
        stack: None,
        calls: None,
        switch: None,
        issues: vec![Issue::new(Status::UnresolvedTask, format!(
                "Creates a task that cannot be checked: {}. After checking it by hand, leave it out with --skip {}.",
                missing.reason, missing.created_by
            ))],
        notes: Vec::new(),
    })
}

/// Adds what the task calls through pointers, which the report leaves out.
fn count_pointers(
    row: &mut Row,
    task: &Task,
    direct: &CallGraph<'_>,
    full: &CallGraph<'_>,
    strict: bool,
) {
    let (Some(before), Some(after)) = (direct.depth(task.address), full.depth(task.address)) else {
        return;
    };
    let deeper = after.bytes > before.bytes && row.calls.is_some_and(|calls| after.bytes > calls);
    if deeper {
        let more = after.bytes - row.calls.unwrap_or(0);
        row.calls = Some(after.bytes);
        row.notes.push(format!(
            "The report leaves out {more} B that are reached through a function pointer{}: {}.",
            if full.bounded().is_empty() {
                ""
            } else {
                " or by recursion"
            },
            after.path.join(" -> ")
        ));
        if let Some(needs) = row.needs().filter(|needs| *needs > task.stack) {
            row.issues.retain(|i| i.status != Status::StackTooSmall);
            row.issues.push(Issue::new(
                Status::StackTooSmall,
                format!("The stack is {} B too small.", needs - task.stack),
            ));
        }
    }
    // Functions that only a pointer leads to may have limits of their own.
    let (old, new) = (direct.limits(task.address), full.limits(task.address));
    let added = |new: &BTreeSet<String>, old: &BTreeSet<String>| -> BTreeSet<String> {
        new.difference(old).cloned().collect()
    };
    let added = Limits {
        indirect: added(&new.indirect, &old.indirect),
        recursive: added(&new.recursive, &old.recursive),
        unbounded: added(&new.unbounded, &old.unbounded),
        unknown: added(&new.unknown, &old.unknown),
        unread: added(&new.unread, &old.unread),
        unsure: BTreeSet::new(),
    };
    add_limits(row, &added, strict, " reached through a pointer");
    let texts = row.issues.iter_mut().map(|i| &mut i.message);
    for text in texts.chain(&mut row.notes) {
        *text = text.replace(POINTERS, MORE_POINTERS);
    }
    row.issues.sort_by_key(|issue| issue.status);
}

const MORE_POINTERS: &str =
    "Function pointers may lead to more than was counted (see stackcheck pointers); found in";

/// Reports what could not be counted, in functions that are `reached` so.
fn add_limits(row: &mut Row, limits: &Limits, strict: bool, reached: &str) {
    for (names, status, what) in [
        (
            &limits.unknown | &limits.unread,
            Status::UnknownFrame,
            format!("Stack use is not known for functions{reached}:"),
        ),
        (
            limits.unbounded.clone(),
            Status::UnboundedFrame,
            format!("Stack use has no fixed limit in functions{reached}:"),
        ),
        (
            limits.indirect.clone(),
            Status::Unbounded,
            MORE_POINTERS.to_owned(),
        ),
        (
            limits.recursive.clone(),
            Status::Unbounded,
            "Recursion is counted only once (its limit can be given with --recursion); found in"
                .to_owned(),
        ),
    ] {
        if names.is_empty() {
            continue;
        }
        let message = format!("{what} {}.", shorten(&names));
        if status == Status::Unbounded && !strict {
            row.notes.push(message);
        } else {
            row.issues.push(Issue::new(status, message));
        }
    }
}

fn judge(row: &mut Row, task: &Task, report: &Report, finding: Finding) {
    row.calls = finding.reported;
    row.notes = finding.notes;
    row.issues = finding.issues;
    let entry = report
        .entry(&task.label())
        .or_else(|| report.entry(&task.entry));
    // Two static functions may even share the name of their file.
    let elsewhere = entry.and_then(|e| e.address).filter(|a| *a != task.address);
    if elsewhere.is_some() && row.issues.iter().all(|i| i.status > Status::WrongFunction) {
        row.issues.push(Issue::new(
            Status::WrongFunction,
            format!("The reported number belongs to a different {}.", task.entry),
        ));
    }
    let needs = row.needs();
    for issue in &mut row.issues {
        match issue.status {
            Status::OverBudget => {
                issue.status = Status::StackTooSmall;
                let missing = needs.unwrap_or(0).saturating_sub(task.stack);
                issue.message = format!("The stack is {missing} B too small.");
            }
            Status::MissingReport => {
                issue.message =
                    "The report has no entry for this task. Create it with puncover-rs --report-tasks."
                        .into();
            }
            _ => {}
        }
    }
    row.issues.sort_by_key(|issue| issue.status);
}

impl Task {
    /// `name`, or `file.c:name` if the name alone is not enough.
    pub fn label(&self) -> String {
        match &self.file {
            Some(file) => format!("{file}:{}", self.entry),
            None => self.entry.clone(),
        }
    }
}

pub(crate) struct FloatUse {
    users: HashSet<u32>,
    /// Something other than the task switch itself uses floating point.
    outside_kernel: bool,
}

impl FloatUse {
    pub(crate) fn new(elf: &Elf) -> Self {
        let mut users = HashSet::new();
        let mut outside_kernel = false;
        for function in &elf.functions {
            let (used, saves_context) = constants::floating_point(elf, function);
            if used {
                users.insert(function.address);
                outside_kernel |= !saves_context;
            }
        }
        Self {
            users,
            outside_kernel,
        }
    }

    /// Whether the task may use floating point. The processor then saves far
    /// more registers.
    pub(crate) fn possible(&self, graph: &CallGraph<'_>, entry: u32) -> bool {
        let (reached, closed) = graph.reachable(entry);
        reached.iter().any(|address| self.users.contains(address)) || !closed && self.outside_kernel
    }
}
