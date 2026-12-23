//! Whether FreeRTOS's heap is large enough for what the firmware creates.
//!
//! The start code is followed with the values it uses, through the kernel's
//! own functions down to `pvPortMalloc`. So tasks, queues, timers and the
//! project's own requests all count, with the sizes of this kernel version.

use crate::calls::CallGraph;
use crate::constants::run::{Call, Machine, Sure, Watcher};
use crate::constants::Known;
use crate::elf::{puncover_name, Elf, Function};
use crate::interrupts::FAILURE;
use crate::su::StackUsage;
use crate::verify::{Issue, Status};
use crate::{err, Result};
use std::collections::{BTreeMap, BTreeSet};

/// Functions worth naming when they ask for memory.
const CREATORS: [&str; 22] = [
    "osThreadNew",
    "osMessageQueueNew",
    "osMutexNew",
    "osSemaphoreNew",
    "osTimerNew",
    "osEventFlagsNew",
    "osThreadCreate",
    "xTaskCreate",
    "xTaskCreateAffinitySet",
    "xTaskGenericCreate",
    "xQueueGenericCreate",
    "xQueueCreateMutex",
    "xQueueCreateCountingSemaphore",
    "xQueueCreateSet",
    "xTimerCreate",
    "xTimerCreateTimerTask",
    "prvCreateIdleTasks",
    "xEventGroupCreate",
    "xStreamBufferGenericCreate",
    "xCoRoutineCreate",
    "xTaskCreateRestricted",
    "pvPortCalloc",
];

/// Functions that make a task out of their first argument.
const TASKS: [&str; 6] = [
    "osThreadNew",
    "xTaskCreate",
    "xTaskCreateStatic",
    "xTaskCreateAffinitySet",
    "xTaskCreateStaticAffinitySet",
    "xTaskGenericCreate",
];

/// Give memory back, some of them later and in another task.
const DELETERS: [&str; 2] = ["vTaskDelete", "vPortHeapResetState"];
/// Functions of the kernel that give back what they created, not messages of
/// the project.
const KERNEL: [&str; 17] = [
    "vTaskDelete",
    "prvDeleteTCB",
    "prvIdleTask",
    "prvCheckTasksWaitingTermination",
    "xTaskCreate",
    "xTaskCreateAffinitySet",
    "xTaskCreateRestricted",
    "prvCreateTask",
    "prvTimerTask",
    "prvProcessReceivedCommands",
    "prvProcessTimerOrBlockTask",
    "vQueueDelete",
    "vEventGroupDelete",
    "vStreamBufferDelete",
    "xStreamBufferGenericCreate",
    "xTimerCreate",
    "xTaskCreateRestrictedStatic",
];
/// Of those, the ones that the project calls for queues and the like.
const OBJECTS: [&str; 3] = ["vQueueDelete", "vEventGroupDelete", "vStreamBufferDelete"];
const TIMERS: [&str; 3] = [
    "xTimerGenericCommand",
    "xTimerGenericCommandFromTask",
    "xTimerGenericCommandFromISR",
];
/// `tmrCOMMAND_DELETE`
const DELETE_TIMER: u32 = 5;

/// Addresses that `pvPortMalloc` seems to return. No memory is there.
const RESULTS: u32 = 0xc800_0000;
/// Tasks that are followed.
const MOST_TASKS: usize = 200;
/// Requests that are listed.
const MOST: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Such as `xTaskCreate(blink)`, or `pvPortMalloc`.
    pub what: String,
    /// The function that asked for it.
    pub function: String,
    /// What it takes from the heap, with the heap's own data.
    pub bytes: u32,
    /// Asked for by a task, after the scheduler has started.
    pub by_task: bool,
    /// For something that the kernel creates for itself, once.
    pub kernel: bool,
    /// The task that it is for.
    task: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Heap {
    /// Bytes that can be given out.
    pub usable: Option<u32>,
    /// `configTOTAL_HEAP_SIZE`
    pub size: Option<u32>,
    pub requests: Vec<Request>,
    /// The most that is in use at once, at least.
    pub needs: u32,
    pub issues: Vec<Issue>,
    pub notes: Vec<String>,
}

impl Heap {
    pub fn passed(&self) -> bool {
        self.issues.is_empty()
    }
}

#[derive(Debug, Clone)]
enum Event {
    /// Number of the request
    Asked(usize),
    GivenBack(usize),
}

/// What something may give back while other tasks run. As the order is not
/// known, this never counts together with what comes later.
#[derive(Debug, Clone, Default)]
struct Freed {
    /// Memory that the project asked for
    memory: bool,
    /// Queues, semaphores and the like
    objects: bool,
    timers: bool,
    all_tasks: bool,
    tasks: BTreeSet<u32>,
}

impl Freed {
    fn may_be(&self, request: &Request) -> bool {
        let what = request.what.split('(').next().unwrap_or("");
        match what {
            _ if request.kernel => false,
            "pvPortMalloc" | "pvPortCalloc" => self.memory,
            _ if TASKS.contains(&what) || what == "osThreadCreate" => {
                self.all_tasks
                    || match request.task {
                        Some(task) => self.tasks.contains(&task),
                        None => !self.tasks.is_empty(),
                    }
            }
            "xTimerCreate" | "osTimerNew" => self.timers,
            _ => self.objects,
        }
    }
}

/// A request for which there was no room.
#[derive(Debug, Clone)]
struct Failed {
    what: String,
    function: String,
    bytes: u32,
    /// In use at that time, with this request.
    needs: u32,
}

#[derive(Default)]
struct Notes<'a> {
    names: BTreeMap<u32, &'a str>,
    skipped: &'a [String],
    /// Bytes the heap adds to each request.
    header: u32,
    by_task: bool,
    /// The outermost creating function, and who called it.
    creators: Vec<Option<(String, String, Option<u32>)>>,
    requests: Vec<Request>,
    events: Vec<Event>,
    tasks: Vec<u32>,
    /// Memory was given back, but not known which.
    given_back: bool,
    freed: Freed,
    /// The task that runs.
    task: Option<u32>,
    /// If this is known, requests fail when there is no room.
    room: Option<u32>,
    /// What other tasks hold.
    base: u32,
    /// Where the events of this task begin.
    started: usize,
    failed: Vec<Failed>,
    /// Requests that got less in a second attempt.
    second: BTreeSet<String>,
    /// What the kernel is creating for itself, and how many calls are open
    /// inside of that. The idle task is created in a loop over the processor
    /// cores, of which there is one, and the queue for timers if it is not
    /// there yet. So neither looks certain, but both are.
    own: Option<(&'static str, usize)>,
    /// It is counted already.
    again: bool,
    /// Requests that may not happen, or whose size is not known.
    open: BTreeSet<String>,
}

impl Notes<'_> {
    fn name(&self, address: u32) -> &str {
        self.names.get(&address).copied().unwrap_or("?")
    }

    fn ask(&mut self, from: u32, bytes: Option<u32>, sure: Sure) -> Call {
        if sure == Sure::Ahead {
            return Call::Returns(Known::Unknown);
        }
        let certain = sure == Sure::Yes || self.own.is_some();
        let mut named = self.creators.iter().flatten().next().cloned();
        if let (Some((what, ..)), Some((own, _))) = (&mut named, self.own) {
            *what = own.into();
        }
        let (what, function, task) =
            named.unwrap_or_else(|| ("pvPortMalloc".into(), self.name(from).to_owned(), None));
        if self.skipped.contains(&function) {
            return Call::Returns(Known::Unknown);
        }
        if bytes == Some(0) {
            return Call::Returns(Known::Const(0));
        }
        let whole = bytes.and_then(|b| b.checked_add(self.header)?.checked_next_multiple_of(8));
        let usable = certain && !self.given_back && self.requests.len() < MOST;
        let Some(bytes) = whole.filter(|_| usable) else {
            self.open.insert(format!("{what} in {function}"));
            return Call::Returns(match certain {
                // It is there, only its place is not known.
                true => Known::Const(RESULTS - 8),
                false => Known::Unknown,
            });
        };
        let number = self.requests.len();
        if self.own.is_some() && self.again {
            return Call::Returns(Known::Const(RESULTS - 8));
        }
        if let Some(room) = self.room {
            let failed = |f: &Failed| f.what == what && f.function == function && f.bytes > bytes;
            if self.failed.iter().any(failed) {
                self.failed.retain(|f| !failed(f));
                self.second.insert(format!("{what} in {function}"));
            }
            let own = &self.events[self.started..];
            let held = in_use(&self.requests, own, &|r| !self.freed.may_be(r));
            let needs = self.base.saturating_add(held).saturating_add(bytes);
            if needs > room {
                self.failed.push(Failed {
                    what,
                    function,
                    bytes,
                    needs,
                });
                return Call::Returns(Known::Const(0));
            }
        }
        self.events.push(Event::Asked(number));
        self.requests.push(Request {
            what,
            function,
            bytes,
            by_task: self.by_task,
            kernel: self.own.is_some(),
            task,
        });
        Call::Returns(Known::Const(RESULTS + 0x100 * number as u32))
    }
}

impl Watcher for Notes<'_> {
    fn call(&mut self, from: u32, to: u32, arguments: &[Known; 4], sure: Sure) -> Call {
        let certain = sure == Sure::Yes;
        let number = |n: usize| match arguments[n] {
            Known::Const(value) => Some(value),
            _ => None,
        };
        let name = puncover_name(self.name(to)).to_owned();
        let name = name.strip_prefix("MPU_").unwrap_or(&name);
        match name {
            "pvPortMalloc" => return self.ask(from, number(0), sure),
            "pvPortCalloc" => {
                let bytes = number(0).zip(number(1));
                let bytes = bytes.and_then(|(a, b)| a.checked_mul(b));
                return self.ask(from, bytes, sure);
            }
            "vPortFree" => {
                let place = number(0);
                let request = place
                    .and_then(|p| p.checked_sub(RESULTS))
                    .map(|p| p / 0x100);
                match request.map(|r| r as usize) {
                    _ if place == Some(0) => {}
                    // Only if there is not enough
                    _ if self.own.is_some() => {}
                    Some(n) if certain && n < self.requests.len() => {
                        self.events.push(Event::GivenBack(n));
                    }
                    _ if sure != Sure::Ahead => {
                        self.given_back = true;
                        let by = puncover_name(self.name(from)).to_owned();
                        self.freed.objects |= OBJECTS.contains(&by.as_str());
                        self.freed.memory |= !KERNEL.contains(&by.as_str());
                    }
                    _ => {}
                }
                return Call::Returns(Known::Unknown);
            }
            _ if DELETERS.contains(&name) => {
                if sure != Sure::Ahead {
                    self.given_back = true;
                    match (number(0), self.task) {
                        (Some(0), Some(task)) => {
                            self.freed.tasks.insert(task);
                        }
                        // Before there are tasks, this does nothing.
                        (Some(0), None) => {}
                        _ => self.freed.all_tasks = true,
                    }
                }
                // A task that deletes itself is at its end.
                if certain && number(0) == Some(0) && self.task.is_some() {
                    return Call::Stops;
                }
                return Call::Returns(Known::Unknown);
            }
            _ if FAILURE.contains(&name) => return Call::Stops,
            "longjmp" | "_longjmp" | "siglongjmp" => return Call::Stops,
            // It returns a second time, with another value.
            "setjmp" | "_setjmp" | "sigsetjmp" => return Call::Returns(Known::Unknown),
            _ if TIMERS.contains(&name) && sure != Sure::Ahead => {
                let command = number(1);
                self.freed.timers |= command.map_or(true, |c| c == DELETE_TIMER);
            }
            _ => {}
        }
        let entry = number(0).map(|a| a & !1);
        let entry = entry.filter(|a| self.names.contains_key(a));
        if TASKS.contains(&name) && certain {
            self.tasks.extend(entry.filter(|a| !self.tasks.contains(a)));
        }
        let known = CREATORS.contains(&name) && self.creators.iter().all(Option::is_none);
        let creator = known.then(|| {
            let what = match entry.filter(|_| TASKS.contains(&name)) {
                Some(entry) => format!("{name}({})", self.name(entry)),
                None => name.to_owned(),
            };
            let task = entry.filter(|_| TASKS.contains(&name));
            (what, self.name(from).to_owned(), task)
        });
        self.creators.push(creator);
        // These follow each other, and only a full heap would stop them.
        let caller = puncover_name(self.name(from));
        let own = match (name, caller) {
            ("xTaskCreate", "prvCreateIdleTasks" | "vTaskStartScheduler")
                if entry.map_or(true, |a| self.name(a) == "prvIdleTask") =>
            {
                Some("the idle task")
            }
            ("xTaskCreate", "xTimerCreateTimerTask") => Some("the task for timers"),
            (
                "xQueueGenericCreate",
                "prvCheckForValidListAndQueue" | "xTimerCreate" | "xTimerCreateTimerTask",
            ) => Some("the queue for timers"),
            _ => None,
        };
        if let Some(own) = own.filter(|_| self.own.is_none() && sure != Sure::Ahead) {
            self.own = Some((own, self.creators.len()));
            self.again = self.requests.iter().any(|r| r.what == own);
        }
        match name {
            "vTaskStartScheduler" => Call::Last,
            _ => Call::Enter,
        }
    }

    fn left(&mut self) {
        self.creators.pop();
        if self
            .own
            .is_some_and(|(_, calls)| self.creators.len() < calls)
        {
            self.own = None;
        }
    }

    fn mark(&self) -> usize {
        self.events.len()
    }

    fn forget(&mut self, mark: usize) {
        for event in self.events.drain(mark..) {
            if let Event::Asked(_) = event {
                self.requests.pop();
            }
        }
    }
}

/// The heap's own data for each request, and what is lost at the start or end.
fn kind(elf: &Elf) -> (u32, u32) {
    let exists = |name: &str| {
        elf.variables
            .values()
            .any(|(_, n)| puncover_name(n) == name)
    };
    // heap_1 gives nothing back, so it needs no data. heap_2 and heap_4 do.
    match exists("xNextFreeByte") {
        true => (0, 16),
        false => (8, 8),
    }
}

/// One run through everything: first what comes before the scheduler, then
/// each task.
struct Run<'a> {
    machine: Machine<'a, Notes<'a>>,
    /// Where the events of each task begin, and the end. The first are those
    /// from before the scheduler.
    parts: Vec<usize>,
    tired: bool,
    /// The scheduler starts for certain.
    scheduled: bool,
}

fn follow<'a>(
    elf: &'a Elf,
    functions: &'a BTreeMap<u32, Function>,
    first: u32,
    notes: Notes<'a>,
) -> Run<'a> {
    let mut machine = Machine::new(elf, functions, notes);
    let unknown = [Known::Unknown; 4];
    let ending = machine.run(first, &unknown);
    let mut tired = machine.tired();
    let mut parts = vec![0, machine.watcher.events.len()];
    machine.watcher.base = {
        let notes = &machine.watcher;
        in_use(&notes.requests, &notes.events, &|r| !notes.freed.may_be(r))
    };
    machine.watcher.by_task = true;
    let mut next = 0;
    // What tasks ask for before they wait for something that is not known.
    while let Some(task) = machine.watcher.tasks.get(next).copied() {
        next += 1;
        if next > MOST_TASKS {
            tired = true;
            break;
        }
        if ["prvIdleTask", "prvTimerTask"].contains(&puncover_name(machine.watcher.name(task))) {
            continue;
        }
        machine.watcher.given_back = false;
        machine.watcher.task = Some(task);
        machine.watcher.started = machine.watcher.events.len();
        machine.rest();
        machine.run(task, &unknown);
        tired |= machine.tired();
        parts.push(machine.watcher.events.len());
    }
    Run {
        machine,
        parts,
        tired,
        scheduled: !ending.returns || ending.finished,
    }
}

/// Functions that something leads to, but that were not followed, and from
/// which there is a way to one of `targets`.
fn may_still_call(
    graph: &CallGraph<'_>,
    used: &BTreeSet<u32>,
    run: &Run<'_>,
    targets: &[&str],
) -> bool {
    let name = |a: &u32| puncover_name(run.machine.watcher.name(*a)).to_owned();
    let kernel = |a: &u32| {
        let name = name(a);
        KERNEL.contains(&name.as_str()) || TIMERS.contains(&name.as_str())
    };
    let mut before: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for at in used {
        for to in graph.callees(*at) {
            before.entry(to).or_default().push(*at);
        }
    }
    let ends = used.iter().filter(|a| targets.contains(&name(a).as_str()));
    let mut queue: Vec<u32> = ends.copied().collect();
    let mut seen: BTreeSet<u32> = queue.iter().copied().collect();
    while let Some(at) = queue.pop() {
        for caller in before.get(&at).into_iter().flatten() {
            if kernel(caller) || !seen.insert(*caller) {
                continue;
            }
            if !run.machine.visited.contains(caller) {
                return true;
            }
            queue.push(*caller);
        }
    }
    false
}

/// The most that is needed at once, at least.
fn needed(run: &Run<'_>, freed: &Freed) -> u32 {
    let notes = &run.machine.watcher;
    let stays = |r: &Request| !freed.may_be(r);
    let mut parts = run.parts.windows(2).map(|p| &notes.events[p[0]..p[1]]);
    let start = parts.next().unwrap_or(&[]);
    // Until the scheduler starts, nothing else can give anything back.
    let mut most = most_at_once(&notes.requests, start, 0, &|_| true);
    let base = in_use(&notes.requests, start, &stays);
    let mut together = base;
    for own in parts {
        most = most.max(most_at_once(&notes.requests, own, base, &stays));
        together = together.saturating_add(in_use(&notes.requests, own, &stays));
    }
    most.max(together)
}

/// `None`: there is no heap of FreeRTOS. `skipped` are functions whose
/// requests do not count.
pub fn check(elf: &Elf, skipped: &[String]) -> Result<Option<Heap>> {
    if !elf.is_cortex_m() {
        return err("heap needs firmware for a Cortex-M processor");
    }
    let mut functions: BTreeMap<u32, Function> = BTreeMap::new();
    let sizes = elf.code_sizes();
    for function in &elf.functions {
        functions.entry(function.address).or_insert_with(|| {
            let mut whole = function.clone();
            whole.size = sizes.get(&function.address).copied().unwrap_or(whole.size);
            whole
        });
    }
    let find = |name: &str| functions.values().find(|f| puncover_name(&f.name) == name);
    if find("pvPortMalloc").is_none() {
        return Ok(None);
    }
    if let Some(name) = skipped
        .iter()
        .find(|s| !elf.functions.iter().any(|f| f.name == **s))
    {
        return err(format!("--skip {name}: no such function"));
    }
    let mut found = Heap::default();
    let place = elf.variables.iter();
    let place = place.filter(|(_, (_, name))| puncover_name(name) == "ucHeap");
    let (header, lost) = kind(elf);
    // With heap_5, `ucHeap` may be one of several regions.
    let regions = find("vPortDefineHeapRegions").is_some();
    match place.map(|(at, (size, _))| (*at, *size)).next() {
        Some((at, size)) if !regions => {
            let end = at.saturating_add(size) & !7;
            let begin = at.checked_next_multiple_of(8).unwrap_or(at);
            found.size = Some(size);
            found.usable = Some(end.saturating_sub(begin).saturating_sub(lost));
        }
        _ => found.notes.push(
            "The heap's size is not known, as with heap_3 and heap_5. So this is only what is needed.".into(),
        ),
    }
    let entry = elf.entry & !1;
    let Some(first) = find("main").map(|f| f.address).or(Some(entry)) else {
        return Ok(None);
    };
    let names: BTreeMap<u32, &str> = functions
        .iter()
        .map(|(a, f)| (*a, f.name.as_str()))
        .collect();
    let fresh = || Notes {
        names: names.clone(),
        skipped,
        header,
        ..Notes::default()
    };
    let mut run = follow(elf, &functions, first, fresh());

    // What may be given back by something that was not followed.
    let graph = CallGraph::with_estimates(elf, &StackUsage::default());
    let reach = |mut queue: Vec<u32>| {
        let mut seen: BTreeSet<u32> = queue.iter().copied().collect();
        while let Some(at) = queue.pop() {
            queue.extend(graph.callees(at).into_iter().filter(|to| seen.insert(*to)));
        }
        seen
    };
    let mut roots = elf.stored_code_addresses();
    roots.extend([entry, first]);
    roots.extend(&run.machine.watcher.tasks);
    let used = reach(roots.into_iter().collect());
    let mut freed = run.machine.watcher.freed.clone();
    freed.memory |= may_still_call(&graph, &used, &run, &["vPortFree"]);
    freed.objects |= may_still_call(&graph, &used, &run, &OBJECTS);
    freed.timers |= may_still_call(&graph, &used, &run, &TIMERS);
    freed.all_tasks |= may_still_call(&graph, &used, &run, &["vTaskDelete"]);
    found.needs = needed(&run, &freed);

    let mut over = None;
    if let Some(usable) = found.usable.filter(|usable| found.needs > *usable) {
        // Once more, with requests that fail. Firmware may ask for less then.
        let notes = Notes {
            room: Some(usable),
            freed: freed.clone(),
            ..fresh()
        };
        let real = follow(elf, &functions, first, notes);
        let failed = real.machine.watcher.failed.iter().max_by_key(|f| f.needs);
        over = failed.map(|f| (f.what.clone(), f.function.clone()));
        if !real.machine.watcher.second.is_empty() {
            let most = failed.map_or(0, |f| f.needs);
            found.needs = needed(&real, &freed).max(most);
            let names: Vec<&str> = real
                .machine
                .watcher
                .second
                .iter()
                .map(String::as_str)
                .collect();
            found.notes.push(format!(
                "There is no room for the first attempt, but a later one asks for less: {}.",
                names.join(", ")
            ));
            run = real;
        }
    }
    let most = found.needs;
    if let Some(usable) = found.usable.filter(|usable| most > *usable) {
        let place = over.map_or(String::new(), |(what, function)| {
            format!(" It is not enough for {what} in {function}.")
        });
        found.issues.push(Issue {
            status: Status::HeapTooSmall,
            message: format!(
                "FreeRTOS's heap is at least {} B too small: {usable} B can be used, and {most} B are needed.{place} Raise configTOTAL_HEAP_SIZE.",
                most - usable
            ),
        });
    }

    let asking = |a: &u32| {
        reach(vec![*a])
            .iter()
            .any(|a| puncover_name(names[a]) == "pvPortMalloc")
    };
    let gaps: Vec<&str> = run
        .machine
        .gaps
        .iter()
        .filter(|a| names.contains_key(a) && asking(a))
        .map(|a| names[a])
        .collect();
    let (repeats, tired, scheduled) = (run.machine.repeats, run.tired, run.scheduled);
    let notes = run.machine.watcher;
    found.requests = notes.requests;
    let list = |all: &[&str]| {
        let more = match all.len() {
            n @ 5.. => format!(" and {} more", n - 4),
            _ => String::new(),
        };
        format!("{}{more}", all[..all.len().min(4)].join(", "))
    };
    if !notes.open.is_empty() {
        let names: Vec<&str> = notes.open.iter().map(String::as_str).collect();
        found.notes.push(format!(
            "Not counted, because the size is not known or it does not always happen: {}.",
            list(&names)
        ));
    }
    if !gaps.is_empty() {
        found.notes.push(format!(
            "Not followed to the end, so requests may be missing: {}.",
            list(&gaps)
        ));
    }
    if repeats {
        found
            .notes
            .push("What is asked for in a loop without an end counts for one turn only.".into());
    }
    if found.requests.iter().any(|r| freed.may_be(r)) || notes.given_back {
        found.notes.push(
            "Some memory is given back at a time that is not known. It only counts as long as it is certainly in use.".into(),
        );
    }
    if tired {
        found
            .notes
            .push("The code is too long to follow to its end, so requests may be missing.".into());
    } else if !scheduled && find("vTaskStartScheduler").is_some() {
        found
            .notes
            .push("The start of the scheduler was not reached for certain, so the idle task may be missing.".into());
    }
    if header > 0 && found.usable.is_some() {
        found.notes.push(
            "Each request includes 8 B that the heap adds. Free memory in several pieces can still be too small.".into(),
        );
    }
    Ok(Some(found))
}

/// Whether a request counts.
type Which<'a> = &'a dyn Fn(&Request) -> bool;

fn change(requests: &[Request], event: &Event) -> i64 {
    let bytes = |n: &usize| requests.get(*n).map_or(0, |r| i64::from(r.bytes));
    match event {
        Event::Asked(n) => bytes(n),
        Event::GivenBack(n) => -bytes(n),
    }
}

fn clamp(bytes: i64) -> u32 {
    u32::try_from(bytes.max(0)).unwrap_or(u32::MAX)
}

fn in_use(requests: &[Request], events: &[Event], stays: Which<'_>) -> u32 {
    let counts = |e: &&Event| {
        let (Event::Asked(n) | Event::GivenBack(n)) = e;
        requests.get(*n).is_some_and(stays)
    };
    clamp(
        events
            .iter()
            .filter(counts)
            .map(|e| change(requests, e))
            .sum(),
    )
}

/// What does not stay counts only at the moment when it is asked for.
fn most_at_once(requests: &[Request], events: &[Event], before: u32, stays: Which<'_>) -> u32 {
    let (mut now, mut most) = (i64::from(before), i64::from(before));
    for event in events {
        let (Event::Asked(n) | Event::GivenBack(n)) = event;
        let change = change(requests, event);
        most = most.max(now + change);
        if requests.get(*n).is_some_and(stays) {
            now += change;
        }
    }
    clamp(most)
}
