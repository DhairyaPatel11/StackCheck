//! Whether FreeRTOS's heap is large enough for what the firmware creates.
//!
//! The start code is followed with the values it uses, through the kernel's
//! own functions down to `pvPortMalloc`. So tasks, queues, timers and the
//! project's own requests all count, with the sizes of this kernel version.

use crate::constants::run::{Call, Machine, Sure, Watcher};
use crate::constants::Known;
use crate::elf::{puncover_name, Elf, Function};
use crate::interrupts::FAILURE;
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

#[derive(Default)]
struct Notes<'a> {
    names: BTreeMap<u32, &'a str>,
    skipped: &'a [String],
    /// Bytes the heap adds to each request.
    header: u32,
    by_task: bool,
    /// The outermost creating function, and who called it.
    creators: Vec<Option<(String, String)>>,
    requests: Vec<Request>,
    events: Vec<Event>,
    tasks: Vec<u32>,
    /// Memory was given back, but not known which.
    given_back: bool,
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
        if let (Some((what, _)), Some((own, _))) = (&mut named, self.own) {
            *what = own.into();
        }
        let (what, function) =
            named.unwrap_or_else(|| ("pvPortMalloc".into(), self.name(from).to_owned()));
        if self.skipped.contains(&function) {
            return Call::Returns(Known::Unknown);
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
        self.events.push(Event::Asked(number));
        self.requests.push(Request {
            what,
            function,
            bytes,
            by_task: self.by_task,
            kernel: self.own.is_some(),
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
                    _ => self.given_back |= sure != Sure::Ahead,
                }
                return Call::Returns(Known::Unknown);
            }
            _ if DELETERS.contains(&name) => {
                self.given_back |= sure != Sure::Ahead;
                return Call::Returns(Known::Unknown);
            }
            _ if FAILURE.contains(&name) => return Call::Stops,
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
            (what, self.name(from).to_owned())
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
    match place.map(|(at, (size, _))| (*at, *size)).next() {
        Some((at, size)) => {
            let end = at.saturating_add(size) & !7;
            let begin = at.checked_next_multiple_of(8).unwrap_or(at);
            found.size = Some(size);
            found.usable = Some(end.saturating_sub(begin).saturating_sub(lost));
        }
        None => found.notes.push(
            "The heap's size is not known: there is no ucHeap, as with heap_3 and heap_5. So this is only what is needed.".into(),
        ),
    }
    let entry = elf.entry & !1;
    let Some(first) = find("main").map(|f| f.address).or(Some(entry)) else {
        return Ok(None);
    };
    let notes = Notes {
        names: functions
            .iter()
            .map(|(a, f)| (*a, f.name.as_str()))
            .collect(),
        skipped,
        header,
        ..Notes::default()
    };
    let mut machine = Machine::new(elf, &functions, notes);
    let unknown = [Known::Unknown; 4];
    let ending = machine.run(first, &unknown);
    let tired = machine.tired();
    let mut most = most_at_once(&machine.watcher.requests, &machine.watcher.events, 0);

    // What tasks ask for before they wait for something that is not known.
    let mut started = machine.watcher.events.len();
    let before: u32 = in_use(&machine.watcher.requests, &machine.watcher.events);
    let mut together = before;
    let mut any_back = machine.watcher.given_back;
    machine.watcher.by_task = true;
    let mut next = 0;
    while let Some(task) = machine
        .watcher
        .tasks
        .get(next)
        .copied()
        .filter(|_| next < MOST_TASKS)
    {
        next += 1;
        if ["prvIdleTask", "prvTimerTask"].contains(&puncover_name(machine.watcher.name(task))) {
            continue;
        }
        machine.watcher.given_back = false;
        machine.rest();
        machine.run(task, &unknown);
        let own = &machine.watcher.events[started..];
        let alone = most_at_once(&machine.watcher.requests, own, before);
        most = most.max(alone);
        together = together.saturating_add(in_use(&machine.watcher.requests, own));
        any_back |= machine.watcher.given_back;
        started = machine.watcher.events.len();
    }
    if !any_back {
        most = most.max(together);
    }
    let notes = machine.watcher;
    found.needs = most;
    found.requests = notes.requests;
    if let Some(usable) = found.usable.filter(|usable| most > *usable) {
        let mut used = 0;
        let over = notes.events.iter().find_map(|event| {
            used += change(&found.requests, event);
            match event {
                Event::Asked(n) if used > i64::from(usable) => found.requests.get(*n),
                _ => None,
            }
        });
        let place = over.map_or(String::new(), |r| {
            format!(" It is not enough for {} in {}.", r.what, r.function)
        });
        found.issues.push(Issue {
            status: Status::HeapTooSmall,
            message: format!(
                "FreeRTOS's heap is at least {} B too small: {usable} B can be used, and {most} B are needed.{place} Raise configTOTAL_HEAP_SIZE.",
                most - usable
            ),
        });
    }
    if !notes.open.is_empty() {
        let names: Vec<&str> = notes.open.iter().take(4).map(String::as_str).collect();
        let more = match notes.open.len() {
            n @ 5.. => format!(" and {} more", n - 4),
            _ => String::new(),
        };
        found.notes.push(format!(
            "Not counted, because the size is not known or it does not always happen: {}{more}.",
            names.join(", ")
        ));
    }
    if any_back {
        found.notes.push(
            "Some memory is given back at a time that is not known. What is asked for after that is not counted.".into(),
        );
    }
    if tired {
        found
            .notes
            .push("The start code is too long to follow to its end.".into());
    } else if ending.returns && !ending.finished && find("vTaskStartScheduler").is_some() {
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

fn in_use(requests: &[Request], events: &[Event]) -> u32 {
    clamp(events.iter().map(|e| change(requests, e)).sum())
}

fn most_at_once(requests: &[Request], events: &[Event], before: u32) -> u32 {
    let (mut now, mut most) = (i64::from(before), i64::from(before));
    for event in events {
        now += change(requests, event);
        most = most.max(now);
    }
    clamp(most)
}
