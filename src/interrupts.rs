//! Finds the interrupt handlers of a firmware and checks them.
//!
//! Five mistakes are looked for: interrupts without a handler, handlers that
//! call FreeRTOS functions made for tasks, handlers that use the heap or wait,
//! handlers that call FreeRTOS at a priority the kernel cannot hold back, and a main stack that is too small when interrupts interrupt each
//! other. Everything is read from the ELF; what cannot be read is reported.

use crate::calls::{CallGraph, Limits};
use crate::constants::growth::Limit;
use crate::constants::{self, Facts, Known, Site};
use crate::elf::{puncover_name, Elf, Function};
use crate::places::along;
use crate::pointers::{self, Given};
use crate::su::StackUsage;
use crate::tasks::FloatUse;
use crate::verify::{Issue, Status};
use crate::{err, lines, newlib, overrun, removed, units, waits, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The kernel functions that only tasks may call. Those that end in `FromISR`
/// are for interrupts, and the rest only read a value.
const TASK_ONLY: [&str; 49] = [
    "pvPortMalloc",
    "ulTaskGenericNotifyTake",
    "ulTaskNotifyTake",
    "vEventGroupDelete",
    "vPortEnterCritical",
    "vPortFree",
    "vQueueDelete",
    "vStreamBufferDelete",
    "vTaskDelay",
    "vTaskDelayUntil",
    "vTaskDelete",
    "vTaskEnterCritical",
    "vTaskPlaceOnEventList",
    "vTaskPrioritySet",
    "vTaskResume",
    "vTaskStartScheduler",
    "vTaskSuspend",
    "vTaskSuspendAll",
    "xEventGroupClearBits",
    "xEventGroupCreate",
    "xEventGroupSetBits",
    "xEventGroupSync",
    "xEventGroupWaitBits",
    "xQueueCreateCountingSemaphore",
    "xQueueCreateMutex",
    "xQueueGenericCreate",
    "xQueueGenericReceive",
    "xQueueGenericReset",
    "xQueueGenericSend",
    "xQueueGiveMutexRecursive",
    "xQueuePeek",
    "xQueueReceive",
    "xQueueSelectFromSet",
    "xQueueSemaphoreTake",
    "xQueueTakeMutexRecursive",
    "xStreamBufferGenericCreate",
    "xStreamBufferReceive",
    "xStreamBufferReset",
    "xStreamBufferSend",
    "xTaskAbortDelay",
    "xTaskCreate",
    "xTaskCreateStatic",
    "xTaskDelayUntil",
    "xTaskGenericNotify",
    "xTaskGenericNotifyWait",
    "xTaskNotifyWait",
    "xTaskResumeAll",
    "xTimerCreate",
    "xTimerGenericCommandFromTask",
];

/// Functions of the C library and of vendors that are dangerous in a handler.
/// C++ names are as the linker knows them.
const HEAP: [&str; 15] = [
    "malloc",
    "calloc",
    "realloc",
    "free",
    "_malloc_r",
    "_calloc_r",
    "_realloc_r",
    "_free_r",
    "_Znwj",
    "_Znaj",
    "_ZdlPv",
    "_ZdaPv",
    "_ZdlPvj",
    "_ZdaPvj",
    "strdup",
];
const PRINT: [&str; 16] = [
    "printf",
    "iprintf",
    "vprintf",
    "viprintf",
    "fprintf",
    "fiprintf",
    "vfprintf",
    "vfiprintf",
    "puts",
    "fputs",
    "putchar",
    "fputc",
    "putc",
    "fwrite",
    "_printf_r",
    "_puts_r",
];
/// These write to a buffer of the caller.
const FORMAT: [&str; 8] = [
    "sprintf",
    "siprintf",
    "snprintf",
    "sniprintf",
    "vsprintf",
    "vsiprintf",
    "vsnprintf",
    "vsniprintf",
];
const ZEPHYR_THREAD_ONLY: [&str; 5] = [
    "z_impl_k_sleep",
    "z_impl_k_usleep",
    "z_impl_k_mutex_lock",
    "z_impl_k_mutex_unlock",
    "z_impl_k_thread_join",
];
/// After these, the firmware has failed already.
pub(crate) const FAILURE: [&str; 11] = [
    "__assert_func",
    "__assert",
    "assert_post_action",
    "abort",
    "exit",
    "_exit",
    "__cxa_throw",
    "__cxa_pure_virtual",
    "_ZSt9terminatev",
    "z_fatal_error",
    "z_arm_fatal_error",
];

/// Exceptions with a fixed number. Faults (3 to 7) mean that the firmware has
/// failed already, and 12 is for debuggers, so they are left out.
const NAMES: [(u32, &str); 4] = [(2, "NMI"), (11, "SVCall"), (14, "PendSV"), (15, "SysTick")];
const FIRST_IRQ: u32 = 16;
/// Armv8-M allows 480 interrupts.
const LAST: u32 = FIRST_IRQ + 480;

/// One byte per interrupt.
const PRIORITIES: u32 = 0xe000_e400;
/// The same for exceptions 4 to 15.
const EXCEPTION_PRIORITIES: u32 = 0xe000_ed18;
const VECTOR_TABLE_REGISTER: u32 = 0xe000_ed08;

/// The unit of the number that a function takes as priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Unit {
    /// 0 is the most urgent, and each step is the next.
    Level,
    /// What the register holds: the level in its upper bits.
    Byte,
    /// Zephyr keeps the most urgent level for itself, and counts from the next.
    Zephyr,
}

/// Functions that set a priority: the interrupt is their first argument, and
/// the priority the second.
const SETTERS: [(&str, Unit); 8] = [
    ("HAL_NVIC_SetPriority", Unit::Level),
    ("__NVIC_SetPriority", Unit::Level),
    ("NVIC_SetPriority", Unit::Level),
    ("nvic_set_priority", Unit::Byte),
    ("irq_set_priority", Unit::Byte),
    ("z_arm_irq_priority_set", Unit::Zephyr),
    ("z_irq_priority_set", Unit::Zephyr),
    ("_irq_priority_set", Unit::Zephyr),
];

/// Functions that switch on the interrupt in their first argument.
const ENABLERS: [&str; 6] = [
    "HAL_NVIC_EnableIRQ",
    "__NVIC_EnableIRQ",
    "NVIC_EnableIRQ",
    "nvic_enable_irq",
    "z_arm_irq_enable",
    "arch_irq_enable",
];
/// One bit per interrupt; writing 1 switches it on.
const ENABLE: std::ops::Range<u32> = 0xe000_e100..0xe000_e140;
/// Bit 1 switches on the interrupt of SysTick.
const TICK_CONTROL: u32 = 0xe000_e010;

/// Set the priorities of the kernel's own interrupts.
const KERNEL_START: [&str; 2] = ["xPortStartScheduler", "vPortStartFirstTask"];

/// Lost to alignment at the top of the stack.
const RESERVED: u64 = 8;

/// Given on the command line.
#[derive(Debug, Default, Clone)]
pub struct Options {
    /// Name or address of the vector table.
    pub vectors: Option<String>,
    pub stack: Option<u64>,
    pub priority_bits: Option<u32>,
    /// Priority levels of handlers.
    pub priorities: Vec<(String, u32)>,
    /// Handlers whose calls were checked by hand.
    pub skipped: Vec<String>,
    /// Targets of calls through pointers.
    pub calls: Vec<Given>,
    pub strict: bool,
}

/// What is known about the priority of an interrupt, as the register holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Priority {
    Known(u8),
    /// No code sets it, so it has the value after a reset.
    Unset,
    /// Set by code that could not be read; the reason.
    Unknown(String),
    /// Fixed by the processor, above all others.
    Fixed,
}

impl Priority {
    pub(crate) fn value(&self) -> Option<u8> {
        match self {
            Priority::Known(value) => Some(*value),
            Priority::Unset => Some(0),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub handler: String,
    pub address: u32,
    /// `SysTick`, or `IRQ 37`.
    pub interrupt: String,
    pub priority: Priority,
    /// Stack for the handler and everything it calls.
    pub needs: Option<u64>,
    /// Saved by the processor when something interrupts this handler.
    saved: u64,
    pub issues: Vec<Issue>,
    pub notes: Vec<String>,
}

impl Row {
    pub fn status(&self) -> Status {
        self.issues.first().map_or(Status::Ok, |i| i.status)
    }
}

/// The stack that `main` and all interrupts share.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MainStack {
    pub size: Option<u64>,
    /// Where the size comes from.
    pub origin: String,
    /// Used before an interrupt comes.
    pub main: u64,
    /// The interrupts that can run on top of each other, and what each adds.
    pub nested: Vec<(String, u64)>,
    pub needs: u64,
    pub issues: Vec<Issue>,
    pub notes: Vec<String>,
}

impl MainStack {
    /// Everything that `needs` consists of.
    pub fn parts(&self) -> Vec<(String, u64)> {
        let mut parts = Vec::new();
        if self.main > 0 {
            parts.push(("start code and main".to_owned(), self.main));
        }
        parts.extend(self.nested.iter().cloned());
        let sum: u64 = parts.iter().map(|(_, bytes)| *bytes).sum();
        let rest = "saved by the processor, and alignment";
        parts.push((rest.into(), self.needs.saturating_sub(sum)));
        parts
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interrupts {
    pub rows: Vec<Row>,
    pub stack: MainStack,
    /// FreeRTOS holds back interrupts from this priority value on.
    pub limit: Option<u8>,
    pub priority_bits: Option<u32>,
    pub freertos: bool,
}

impl Interrupts {
    pub fn passed(&self) -> bool {
        self.stack.issues.is_empty() && self.rows.iter().all(|r| r.issues.is_empty())
    }

    /// A register value as people write it: the level, if its place is known.
    pub fn level(&self, value: u8) -> String {
        match self.priority_bits {
            Some(bits) => (value >> (8 - bits)).to_string(),
            None => format!("0x{value:02X}"),
        }
    }
}

struct Slot {
    number: u32,
    /// Where the processor goes.
    entry: u32,
    /// The function that a shared entry finds in a table and calls.
    then: Option<u32>,
}

impl Slot {
    fn handler(&self) -> u32 {
        self.then.unwrap_or(self.entry)
    }

    fn name(&self) -> String {
        let known = NAMES.iter().find(|(number, _)| *number == self.number);
        known.map_or_else(
            || format!("IRQ {}", self.number.wrapping_sub(FIRST_IRQ)),
            |(_, name)| (*name).to_owned(),
        )
    }
}

struct Firmware<'a> {
    elf: &'a Elf,
    by_address: BTreeMap<u32, Function>,
    facts: BTreeMap<u32, Facts>,
    graph: CallGraph<'a>,
}

impl Firmware<'_> {
    fn name(&self, address: u32) -> &str {
        self.by_address.get(&address).map_or("?", |f| &f.name)
    }

    fn plain(&self, address: u32) -> &str {
        puncover_name(self.name(address))
    }

    fn has(&self, name: &str) -> bool {
        self.by_address.keys().any(|a| self.plain(*a) == name)
    }

    /// The usual handler for interrupts that nobody expects: once it runs, the
    /// firmware has stopped.
    fn only_stops(&self, address: u32, depth: u32) -> bool {
        let function = self.by_address.get(&address);
        let next = |to| depth > 0 && self.only_stops(to, depth - 1);
        function.is_some_and(|f| constants::never_returns(self.elf, f, &next))
    }
}

/// Finds and checks all interrupt handlers.
pub fn check(elf: &Elf, usage: Option<&StackUsage>, options: &Options) -> Result<Interrupts> {
    if !elf.is_cortex_m() {
        return err("interrupts needs firmware for a Cortex-M processor");
    }
    let sizes = elf.code_sizes();
    let mut by_address: BTreeMap<u32, Function> = BTreeMap::new();
    for function in &elf.functions {
        by_address
            .entry(function.address)
            .or_insert_with(|| Function {
                size: sizes.get(&function.address).copied().unwrap_or(0),
                ..function.clone()
            });
    }
    let named = |address: u32| by_address.get(&address).map_or("?", |f| f.name.as_str());
    let is_switch = |to: u32| named(to).starts_with("__gnu_thumb1_case");
    let stored = elf.stored_code_addresses();
    let facts = by_address
        .iter()
        .map(|(at, f)| (*at, constants::facts(elf, f, &stored, &is_switch)))
        .collect();
    let nothing = StackUsage::default();
    let mut firmware = Firmware {
        elf,
        by_address,
        facts,
        graph: CallGraph::with_estimates(elf, usage.unwrap_or(&nothing)),
    };

    let table = vector_table(elf, &firmware.by_address, options.vectors.as_deref())?;
    let slots = slots(&firmware, table);
    // The entry that several interrupts share finds each handler in a table,
    // and each handler is counted on its own.
    let shared = slots.iter().filter(|s| s.then.is_some()).map(|s| s.entry);
    let shared: BTreeSet<u32> = shared.collect();
    let pointers = pointers::find(elf, &options.calls)?;
    pointers.connect(&mut firmware.graph, &shared);
    let mut unlinked = names_that_look_like_one(&firmware).0;
    unlinked.retain(|name| {
        let known = NAMES.iter().any(|(_, n)| *name == format!("{n}_Handler"));
        known || name.ends_with("_IRQHandler") || name == "SVC_Handler"
    });
    let given = options.priorities.iter().map(|(name, _)| name);
    for name in given.chain(&options.skipped) {
        if !slots.iter().any(|s| firmware.name(s.handler()) == name) && !unlinked.contains(name) {
            return err(format!("{name} is not an interrupt handler"));
        }
    }

    // Without the register that holds back single interrupts, the kernel
    // holds back all of them, and every priority is right.
    let baseline = matches!(elf.build.architecture, 11 | 12 | 16);
    let freertos = firmware.has("vTaskSwitchContext");
    let bits = match options.priority_bits {
        Some(bits) if !(1..=8).contains(&bits) => {
            return err("--priority-bits must be between 1 and 8")
        }
        Some(bits) => Some(bits),
        None => priority_bits(&firmware, baseline),
    };
    let mut priorities = Priorities::read(&firmware, bits, freertos);
    for (name, level) in &options.priorities {
        let Some(value) = bits.and_then(|bits| shift(*level, bits)) else {
            return err(match bits {
                Some(_) => format!("--priority {name}={level} is too large"),
                None => "--priority also needs --priority-bits".into(),
            });
        };
        for slot in &slots {
            if firmware.name(slot.handler()) == name {
                priorities
                    .found
                    .insert(slot.number, BTreeSet::from([value]));
                priorities.unclear.remove(&slot.number);
            }
        }
    }
    let limit = if freertos && !baseline {
        limit(&firmware)
    } else {
        Ok(None)
    };

    let enabled = Enabled::read(&firmware);
    let float = FloatUse::new(elf);
    let mut rows = Vec::new();
    for slot in &slots {
        let handler = slot.handler();
        if firmware.only_stops(handler, 3) {
            continue;
        }
        let mut row = Row {
            handler: firmware.name(handler).to_owned(),
            address: handler,
            interrupt: slot.name(),
            priority: priorities.of(slot.number),
            needs: None,
            saved: frame(float.possible(&firmware.graph, handler)),
            issues: Vec::new(),
            notes: Vec::new(),
        };
        let mut limits = firmware.graph.limits(handler);
        let mut needs = firmware.graph.depth(handler).map(|d| d.bytes);
        if slot.then.is_some() {
            // The call through the table is known; only its cost is added.
            let before = firmware.graph.depth(slot.entry).map(|d| d.bytes);
            needs = needs.zip(before).map(|(a, b)| a.saturating_add(b));
        }
        if !firmware.by_address.contains_key(&handler) {
            limits
                .unknown
                .insert(format!("the handler at 0x{handler:X}"));
        }
        judge_stack(&mut row.issues, &mut row.notes, &limits, options.strict);
        row.needs = needs;
        if let Priority::Unknown(reason) = &row.priority {
            row.notes
                .push(format!("The priority is not known: {reason}."));
        }
        let calls = !options.skipped.contains(&row.handler);
        if calls {
            judge_risks(&mut row, &firmware, handler);
            judge_overrun(&mut row, &firmware, handler, slot.number);
        }
        if freertos {
            judge_calls(&mut row, &firmware, handler, &limit, calls, bits);
        }
        row.issues.sort_by_key(|issue| issue.status);
        rows.push(row);
    }

    if !priorities.table_moves {
        rows.extend(missing(
            &firmware,
            table,
            &slots,
            &enabled,
            &priorities,
            options,
        ));
    }

    judge_waits(&mut rows, &firmware, options);

    let known = rows.iter().any(|r| r.status() == Status::MissingHandler);
    for name in unlinked
        .iter()
        .filter(|n| !known && !options.skipped.contains(n))
    {
        rows.push(Row {
            handler: name.clone(),
            address: 0,
            interrupt: "not in the vector table".into(),
            priority: Priority::Unset,
            needs: Some(0),
            saved: 0,
            issues: vec![Issue::new(Status::MissingHandler, "Nothing uses it, because it is a C++ function. Write extern \"C\" before it, so that the vector table finds it.")],
            notes: Vec::new(),
        });
    }

    let mut stack = main_stack(&firmware, table, &rows, bits, freertos, &float, options);
    if let Err(reason) = &limit {
        stack
            .issues
            .push(Issue::new(Status::UnknownPriority, reason.clone()));
    }
    if priorities.table_moves {
        let message = "The firmware can switch to a vector table in RAM. Handlers that it installs there are not checked.";
        note(
            &mut stack.issues,
            &mut stack.notes,
            options.strict,
            message.into(),
        );
    }
    if let Some(function) = enabled.unread.first() {
        let text = format!(
            "{function} switches interrupts whose numbers could not be read. If one is switched on and has no handler, that is not reported."
        );
        note(&mut stack.issues, &mut stack.notes, options.strict, text);
    }
    stack.issues.sort_by_key(|issue| issue.status);
    Ok(Interrupts {
        rows,
        stack,
        limit: limit.unwrap_or(None),
        priority_bits: bits,
        freertos,
    })
}

/// A limit of the analysis: a note, or a failure with `--strict`.
fn note(issues: &mut Vec<Issue>, notes: &mut Vec<String>, strict: bool, message: String) {
    if strict {
        issues.push(Issue::new(Status::Unbounded, message));
    } else {
        notes.push(message);
    }
}

fn shift(level: u32, bits: u32) -> Option<u8> {
    (level < 1 << bits).then(|| (level << (8 - bits)) as u8)
}

/// Registers that the processor saves, with one word for alignment.
fn frame(float: bool) -> u64 {
    if float {
        104 + 4
    } else {
        32 + 4
    }
}

/// Address of the vector table, if there is exactly one.
pub(crate) fn table(elf: &Elf) -> Option<u32> {
    let functions = elf.functions.iter().map(|f| (f.address, f.clone()));
    vector_table(elf, &functions.collect(), None).ok()
}

/// The table is found by its contents: the end of the stack, then the address
/// the firmware starts at, then handlers.
fn vector_table(
    elf: &Elf,
    by_address: &BTreeMap<u32, Function>,
    given: Option<&str>,
) -> Result<u32> {
    let is_code = |address: Option<u32>| {
        let word = elf.word(address?)?;
        let known = word & 1 == 1 && by_address.contains_key(&(word & !1));
        known.then_some(word & !1)
    };
    if let Some(text) = given {
        let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
        let address = digits.and_then(|d| u32::from_str_radix(d, 16).ok());
        let Some(address) = address else {
            return err(format!(
                "--vectors needs an address such as 0x8000000, not {text}"
            ));
        };
        if address % 128 != 0 || is_code(address.checked_add(4)).is_none() {
            return err(format!("no vector table at 0x{address:X}"));
        }
        return Ok(address);
    }
    let all: Vec<(u32, u32)> = elf
        .table_places()
        .into_iter()
        .filter_map(|at| {
            let top = elf.word(at)?;
            let ram = (0x1000_0000..0x4000_0000).contains(&top) && (top % 4 == 0 || top % 8 == 7);
            let reset = is_code(at.checked_add(4)).filter(|_| ram)?;
            // The two that every Cortex-M needs: NMI and HardFault
            is_code(at.checked_add(8))?;
            is_code(at.checked_add(12))?;
            Some((at, reset))
        })
        .collect();
    let starts_here: Vec<&(u32, u32)> = all.iter().filter(|(_, r)| *r == elf.entry).collect();
    match (&starts_here[..], &all[..]) {
        ([only], _) => Ok(only.0),
        ([], [only]) => Ok(only.0),
        ([], []) => err("no vector table found; name its address with --vectors"),
        _ => {
            let places: Vec<String> = all.iter().map(|(at, _)| format!("0x{at:X}")).collect();
            err(format!(
                "several vector tables found: {}; choose one with --vectors",
                places.join(", ")
            ))
        }
    }
}

fn slots(firmware: &Firmware<'_>, table: u32) -> Vec<Slot> {
    let elf = firmware.elf;
    let word = |number: u32| elf.word(table.checked_add(number * 4)?);
    let named = |number: u32| {
        let entry = word(number).filter(|w| w & 1 == 1)? & !1;
        firmware.by_address.contains_key(&entry).then_some(entry)
    };
    // Zephyr sends all interrupts through one function and a second table.
    let places = |names: [&str; 2]| names.iter().find_map(|n| elf.places.get(*n).copied());
    let second = places(["_sw_isr_table", "z_sw_isr_table"]);
    // The table may say itself how long it is.
    let first_irq = table.saturating_add(4 * FIRST_IRQ);
    let object = elf.objects.iter().filter_map(|(at, size)| {
        let end = at.checked_add(*size)?;
        ([table, first_irq].contains(at) && end >= first_irq).then_some(end)
    });
    let marks = ["_vector_end", "__Vectors_End"];
    let marks = marks.iter().filter_map(|n| elf.places.get(*n).copied());
    let end = object.chain(marks.filter(|at| *at >= first_irq)).min();
    let count = end.map_or(LAST, |end| ((end - table) / 4).min(LAST));
    let mut found = Vec::new();
    for number in 2..count {
        let inside = |n: u32| table.checked_add(n * 4);
        if inside(number).map_or(true, |at| firmware.by_address.contains_key(&at)) {
            break; // code follows
        }
        let Some(entry) = named(number) else {
            // A gap, a reserved place, or the end
            let mut next = number + 1..count.min(number + 9);
            let more = number < FIRST_IRQ || end.is_some() || next.any(|n| named(n).is_some());
            if !more && word(number) != Some(0) {
                break;
            }
            let missing = word(number).filter(|w| w & 1 == 1 && number >= FIRST_IRQ && more);
            if let Some(entry) = missing {
                found.push(Slot {
                    number,
                    entry: entry & !1,
                    then: None,
                });
            }
            continue;
        };
        if (3..=10).contains(&number) || matches!(number, 12 | 13) {
            continue;
        }
        let mut then = None;
        if let Some(second) = second.filter(|_| firmware.plain(entry) == "_isr_wrapper") {
            let record = (number.wrapping_sub(FIRST_IRQ))
                .wrapping_mul(8)
                .wrapping_add(4);
            then = elf.word(second.wrapping_add(record)).map(|w| w & !1);
            if then.is_some_and(|to| firmware.plain(to) == "z_irq_spurious") {
                continue; // nothing uses this interrupt
            }
        }
        found.push(Slot {
            number,
            entry,
            then,
        });
    }
    found
}

/// How many of the eight bits the processor has. This differs between chips,
/// and is not written down, but the function that sets a priority shows it.
fn priority_bits(firmware: &Firmware<'_>, baseline: bool) -> Option<u32> {
    if baseline {
        return Some(2);
    }
    let armv7 = matches!(firmware.elf.build.architecture, 10 | 13);
    if armv7 && firmware.has("HAL_NVIC_SetPriority") {
        return Some(4); // every STM32 with a Cortex-M3, M4 or M7
    }
    let mut shifts = BTreeSet::new();
    for (address, function) in &firmware.by_address {
        let known = [
            "__NVIC_SetPriority",
            "NVIC_SetPriority",
            "z_arm_irq_priority_set",
        ];
        if known.contains(&firmware.plain(*address)) {
            shifts.extend(constants::left_shifts(firmware.elf, function));
        }
    }
    shifts.remove(&0);
    match shifts.into_iter().collect::<Vec<_>>()[..] {
        [one] if one < 8 => Some(8 - one),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct Priorities {
    found: BTreeMap<u32, BTreeSet<u8>>,
    /// Interrupts with a priority that could not be read, and the reason.
    unclear: BTreeMap<u32, String>,
    /// Functions that set the priority of an interrupt that is not known.
    anywhere: BTreeSet<String>,
    table_moves: bool,
}

/// How a function sets a priority from its arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Recipe {
    interrupt: Known,
    priority: Known,
    unit: Unit,
}

fn fill(value: Known, site: &Site) -> Known {
    match value {
        Known::Argument(n) => site.arguments[usize::from(n & 3)],
        other => other,
    }
}

impl Priorities {
    fn read(firmware: &Firmware<'_>, bits: Option<u32>, freertos: bool) -> Self {
        let mut out = Self::default();
        let setter = |address: u32| {
            let name = firmware.plain(address);
            let found = SETTERS.iter().find(|(known, _)| *known == name);
            found.filter(|_| !changed(firmware.name(address)))
        };
        let mut callers: HashMap<u32, Vec<(u32, &Site)>> = HashMap::new();
        for (address, facts) in &firmware.facts {
            for write in &facts.writes {
                if write.to == Some(VECTOR_TABLE_REGISTER) {
                    let flash = matches!(write.value, Known::Const(to)
                        if !(0x1000_0000..0x4000_0000).contains(&to));
                    out.table_moves |= !flash;
                }
            }
            if setter(*address).is_some() {
                continue;
            }
            for site in &facts.sites {
                callers.entry(site.to).or_default().push((*address, site));
            }
            if KERNEL_START.contains(&firmware.plain(*address)) {
                continue;
            }
            out.direct(firmware.name(*address), facts);
        }

        let mut queue: Vec<(u32, Recipe)> = Vec::new();
        for address in firmware.by_address.keys() {
            if let Some((_, unit)) = setter(*address) {
                let (interrupt, priority) = (Known::Argument(0), Known::Argument(1));
                queue.push((
                    *address,
                    Recipe {
                        interrupt,
                        priority,
                        unit: *unit,
                    },
                ));
            }
        }
        let mut seen: HashSet<(u32, Recipe)> = queue.iter().copied().collect();
        while let Some((to, recipe)) = queue.pop() {
            for (caller, site) in callers.get(&to).into_iter().flatten() {
                let next = Recipe {
                    interrupt: fill(recipe.interrupt, site),
                    priority: fill(recipe.priority, site),
                    ..recipe
                };
                let passes_on = |value| matches!(value, Known::Argument(_));
                let open = passes_on(next.interrupt) || passes_on(next.priority);
                if open && callers.contains_key(caller) {
                    if seen.insert((*caller, next)) {
                        queue.push((*caller, next));
                    }
                    continue;
                }
                out.add(firmware.name(*caller), next, bits);
            }
        }
        if freertos {
            // The kernel gives these two the lowest priority when it starts.
            for number in [14, 15] {
                out.found.insert(number, BTreeSet::from([0xff]));
                out.unclear.remove(&number);
            }
        }
        out
    }

    /// Stores to the priority registers in this function.
    fn direct(&mut self, function: &str, facts: &Facts) {
        for write in &facts.writes {
            let Some(to) = write.to else {
                // Words with an unknown place switch interrupts on and off.
                if write.bytes == 1 {
                    self.anywhere.insert(function.to_owned());
                }
                continue;
            };
            for n in 0..write.bytes {
                let at = to.wrapping_add(n);
                let number = if (PRIORITIES..PRIORITIES + 480).contains(&at) {
                    at - PRIORITIES + FIRST_IRQ
                } else if (EXCEPTION_PRIORITIES..EXCEPTION_PRIORITIES + 12).contains(&at) {
                    at - EXCEPTION_PRIORITIES + 4
                } else {
                    continue;
                };
                match write.value {
                    Known::Const(value) => {
                        let values = self.found.entry(number).or_default();
                        values.insert((value >> (8 * n)) as u8);
                    }
                    _ => self.unread(number, function),
                }
            }
        }
    }

    fn unread(&mut self, number: u32, function: &str) {
        let reason = format!("{function} sets it to a value that is not a constant");
        self.unclear.entry(number).or_insert(reason);
    }

    fn add(&mut self, caller: &str, recipe: Recipe, bits: Option<u32>) {
        let Known::Const(interrupt) = recipe.interrupt else {
            self.anywhere.insert(caller.to_owned());
            return;
        };
        // Exceptions have negative numbers: SysTick is -1.
        let number = interrupt.wrapping_add(FIRST_IRQ);
        if !(2..LAST).contains(&number) {
            return;
        }
        let Known::Const(priority) = recipe.priority else {
            self.unread(number, caller);
            return;
        };
        let value = match (recipe.unit, bits) {
            (Unit::Byte, _) => priority as u8,
            (Unit::Level, Some(bits)) => (priority << (8 - bits)) as u8,
            (Unit::Zephyr, Some(bits)) => (priority.saturating_add(1) << (8 - bits)) as u8,
            (Unit::Level | Unit::Zephyr, None) => {
                let reason = format!(
                    "it is {priority}, but how many priority bits the chip has is not known; add --priority-bits"
                );
                self.unclear.entry(number).or_insert(reason);
                return;
            }
        };
        self.found.entry(number).or_default().insert(value);
    }

    fn of(&self, number: u32) -> Priority {
        if number < 4 {
            return Priority::Fixed;
        }
        if let Some(reason) = self.unclear.get(&number) {
            return Priority::Unknown(reason.clone());
        }
        let values: Vec<u8> = self
            .found
            .get(&number)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        match values[..] {
            [one] => Priority::Known(one),
            [] => match self.anywhere.first() {
                Some(function) => Priority::Unknown(format!(
                    "{function} sets priorities of interrupts that could not be read"
                )),
                None => Priority::Unset,
            },
            _ => Priority::Unknown("it is set to different values".into()),
        }
    }
}

/// The interrupts that the code switches on.
#[derive(Debug, Default)]
struct Enabled {
    /// With a function that does so.
    numbers: BTreeMap<u32, String>,
    /// Functions that switch on interrupts that are not known.
    unread: BTreeSet<String>,
}

impl Enabled {
    fn read(firmware: &Firmware<'_>) -> Self {
        let mut out = Self::default();
        let mut callers: HashMap<u32, Vec<(u32, &Site)>> = HashMap::new();
        let enabler = |address: u32| {
            let name = firmware.plain(address);
            !changed(firmware.name(address))
                && ENABLERS.contains(&in_c_plus_plus(name).unwrap_or(name))
        };
        // Changes a bit of the control register, which may be this one.
        let mut tick = None;
        for (address, facts) in &firmware.facts {
            if enabler(*address) {
                continue;
            }
            for site in &facts.sites {
                callers.entry(site.to).or_default().push((*address, site));
            }
            let name = firmware.name(*address);
            for write in facts.writes.iter().filter(|w| w.bytes == 4) {
                match (write.to, write.value) {
                    (Some(TICK_CONTROL), Known::Const(value)) if value & 2 != 0 => {
                        out.numbers.entry(15).or_insert_with(|| name.to_owned());
                    }
                    (Some(TICK_CONTROL), Known::Const(_)) => {}
                    (Some(TICK_CONTROL), _) => tick = Some(name.to_owned()),
                    (Some(to), Known::Const(bits)) if ENABLE.contains(&to) => {
                        let first = FIRST_IRQ + (to - ENABLE.start) * 8;
                        for bit in (0..32).filter(|bit| bits >> bit & 1 == 1) {
                            let number = first + bit;
                            out.numbers.entry(number).or_insert_with(|| name.to_owned());
                        }
                    }
                    (Some(to), _) if ENABLE.contains(&to) => {
                        out.unread.insert(name.to_owned());
                    }
                    // The place in the registers is calculated.
                    (None, _) if facts.numbers.contains(&ENABLE.start) => {
                        out.unread.insert(name.to_owned());
                    }
                    _ => {}
                }
            }
        }
        if let Some(name) = tick.filter(|_| !out.numbers.contains_key(&15)) {
            out.unread.insert(name);
        }
        let all = firmware.by_address.keys().copied();
        let mut queue: Vec<(u32, Known)> = all
            .filter(|a| enabler(*a))
            .map(|a| (a, Known::Argument(0)))
            .collect();
        let mut seen: HashSet<(u32, Known)> = queue.iter().copied().collect();
        while let Some((to, interrupt)) = queue.pop() {
            for (caller, site) in callers.get(&to).into_iter().flatten() {
                let value = fill(interrupt, site);
                match value {
                    // Exceptions have negative numbers, and are always on.
                    Known::Const(irq) if irq < LAST - FIRST_IRQ => {
                        let name = || firmware.name(*caller).to_owned();
                        out.numbers.entry(irq + FIRST_IRQ).or_insert_with(name);
                    }
                    Known::Const(_) => {}
                    Known::Argument(_) if callers.contains_key(caller) => {
                        if seen.insert((*caller, value)) {
                            queue.push((*caller, value));
                        }
                    }
                    _ => {
                        out.unread.insert(firmware.name(*caller).to_owned());
                    }
                }
            }
        }
        out
    }
}

/// Interrupts that are used, but lead to the handler for unexpected ones. It
/// never returns, so the firmware stops at the first of them.
fn missing(
    firmware: &Firmware<'_>,
    table: u32,
    slots: &[Slot],
    enabled: &Enabled,
    priorities: &Priorities,
    options: &Options,
) -> Vec<Row> {
    let by_name = |name: &String| {
        let mut all = firmware.by_address.values();
        all.find(|f| f.name == *name).map(|f| f.address)
    };
    let mut wanted: BTreeMap<u32, String> = enabled
        .numbers
        .iter()
        .map(|(number, by)| (*number, format!("{by} switches it on")))
        .collect();
    if firmware.has("vTaskStartScheduler") && firmware.has("vTaskSwitchContext") {
        let how = "FreeRTOS needs it to switch between tasks";
        wanted.insert(14, how.into());
        if starts_with_svc(firmware) {
            wanted.insert(11, "FreeRTOS needs it to start the first task".into());
        }
    }
    let word = |number: u32| firmware.elf.word(table.checked_add(number * 4)?);
    let shared = |entry: u32| {
        let same = |n: &u32| word(*n).is_some_and(|w| w & !1 == entry);
        (2..LAST).filter(same).take(3).count() == 3
    };
    let mut rows = Vec::new();
    for (number, why) in wanted {
        let slot = slots.iter().find(|s| s.number == number);
        let handler = match slot {
            Some(slot) => {
                let handler = slot.handler();
                // One that belongs to this interrupt may stop on purpose.
                let default = shared(handler) || firmware.plain(handler) == "Default_Handler";
                if !default || !firmware.only_stops(handler, 3) {
                    continue;
                }
                Some(handler)
            }
            None => {
                let entry = word(number).map(|w| w & !1);
                let entry = entry.filter(|a| firmware.by_address.contains_key(a));
                if entry.is_some_and(|a| firmware.plain(a) == "_isr_wrapper") {
                    // Zephyr's second table, which it may fill while running
                    let second = ["_sw_isr_table", "z_sw_isr_table"];
                    let second = second.iter().find_map(|n| firmware.elf.places.get(*n));
                    if !second.is_some_and(|at| firmware.elf.constant(*at).is_some()) {
                        continue;
                    }
                    let spurious = |a: &&u32| firmware.plain(**a) == "z_irq_spurious";
                    firmware.by_address.keys().find(spurious).copied()
                } else {
                    entry
                }
            }
        };
        // Startup files give this function a name for every interrupt.
        let default = |a: u32| {
            let mut all = firmware.elf.functions.iter().filter(|f| f.address == a);
            let found = all.find(|f| f.name.to_lowercase().contains("default"));
            found.map_or(firmware.name(a), |f| &f.name)
        };
        let name = handler.map_or("no handler", default).to_owned();
        let interrupt = Slot {
            number,
            entry: 0,
            then: None,
        }
        .name();
        if handler.is_some_and(|a| options.skipped.iter().any(|s| s == firmware.name(a))) {
            continue;
        }
        let what = match handler {
            Some(_) => format!("only {name} is there, which is for unexpected interrupts"),
            None => "the vector table has no function for it".to_owned(),
        };
        let kernel = match number {
            11 => " Name vPortSVCHandler SVC_Handler in FreeRTOSConfig.h.",
            14 => " Name xPortPendSVHandler PendSV_Handler in FreeRTOSConfig.h.",
            _ => "",
        };
        rows.push(Row {
            handler: name,
            address: handler.unwrap_or(0),
            priority: priorities.of(number),
            needs: Some(0),
            saved: 0,
            issues: vec![Issue::new(Status::MissingHandler, format!(
                    "{interrupt} is used ({why}), but {what}. The firmware stops when it comes.{kernel}{}",
                    hint(firmware)
                )).after(enabled.numbers.get(&number).and_then(by_name).into_iter().collect())],
            interrupt,
            notes: Vec::new(),
        });
    }
    rows
}

/// The kernel starts the first task with the instruction `svc`.
fn starts_with_svc(firmware: &Firmware<'_>) -> bool {
    let start = [
        "xPortStartScheduler",
        "vPortStartFirstTask",
        "prvPortStartFirstTask",
        "prvStartFirstTask",
    ];
    firmware.by_address.iter().any(|(address, function)| {
        start.contains(&firmware.plain(*address))
            && constants::calls_supervisor(firmware.elf, function)
    })
}

/// GCC made a copy of a function that takes other arguments.
fn changed(name: &str) -> bool {
    name.contains(".constprop") || name.contains(".isra")
}

/// The name of a C++ function that is in no class or namespace.
fn in_c_plus_plus(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("_ZL").or(name.strip_prefix("_Z"))?;
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    let (length, rest) = rest.split_at(end);
    let plain = rest.get(..length.parse().ok()?)?;
    (!plain.is_empty()).then_some(plain)
}

/// Functions that nobody uses, with names like handlers: a typing mistake, or
/// C++ without `extern "C"`.
fn names_that_look_like_one(firmware: &Firmware<'_>) -> (Vec<String>, Vec<String>) {
    let stored = firmware.elf.stored_code_addresses();
    let called: HashSet<u32> = firmware
        .facts
        .values()
        .flat_map(|f| f.sites.iter().map(|s| s.to))
        .collect();
    let unused = firmware.by_address.iter().filter(|(a, _)| {
        !stored.contains(a) && !called.contains(a) && **a != firmware.elf.entry & !1
    });
    let mut mangled = Vec::new();
    let mut other = Vec::new();
    for (_, function) in unused {
        let name = &function.name;
        let lower = name.to_lowercase();
        if !["irqh", "_handler", "_isr"]
            .iter()
            .any(|part| lower.contains(part))
        {
            continue;
        }
        match in_c_plus_plus(name) {
            Some(plain) => mangled.push(plain.to_owned()),
            None => other.push(name.clone()),
        }
    }
    (mangled, other)
}

/// The same as a hint.
fn hint(firmware: &Firmware<'_>) -> String {
    let (mut mangled, mut other) = names_that_look_like_one(firmware);
    let mut text = String::new();
    if !mangled.is_empty() {
        mangled.truncate(4);
        text += &format!(
            " In C++, these are not used as handlers because extern \"C\" is missing: {}.",
            mangled.join(", ")
        );
    }
    if !other.is_empty() {
        other.truncate(4);
        text += &format!(
            " Nothing uses these functions; check their names: {}.",
            other.join(", ")
        );
    }
    text
}

/// `configMAX_SYSCALL_INTERRUPT_PRIORITY`, from the kernel's own code.
fn limit(firmware: &Firmware<'_>) -> std::result::Result<Option<u8>, String> {
    let mut found = BTreeSet::new();
    for (address, facts) in &firmware.facts {
        let name = firmware.plain(*address);
        let kernel = [
            "xTask", "vTask", "ulTask", "xQueue", "vPort", "xPort", "ulPort", "ulSet",
        ];
        let kernel = kernel.iter().any(|start| name.starts_with(start));
        let handler = ["PendSV_Handler", "SysTick_Handler"].contains(&name);
        for value in facts.masks.iter().filter(|_| kernel || handler) {
            if let Known::Const(value) = value {
                found.insert(*value as u8);
            }
        }
    }
    // Zero lets all interrupts through again.
    let set: Vec<u8> = found.iter().copied().filter(|v| *v != 0).collect();
    match set[..] {
        [one] => Ok(Some(one)),
        [] if found.contains(&0) => Err(
            "configMAX_SYSCALL_INTERRUPT_PRIORITY is 0. The kernel then holds back no interrupt at all, and its data can be destroyed.".into(),
        ),
        _ => Err("The priority limit of FreeRTOS could not be read, so priorities are not checked.".into()),
    }
}

/// Puts what the analysis could not count into words.
fn judge_stack(issues: &mut Vec<Issue>, notes: &mut Vec<String>, limits: &Limits, strict: bool) {
    let list = |set: &BTreeSet<String>| {
        let names: Vec<&str> = set.iter().take(5).map(String::as_str).collect();
        let more = set.len().saturating_sub(5);
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        format!("{}{more}", names.join(", "))
    };
    let missing: BTreeSet<String> = limits.unknown.union(&limits.unread).cloned().collect();
    if !missing.is_empty() {
        issues.push(Issue::new(
            Status::UnknownFrame,
            format!("Stack use is not known for {}.", list(&missing)),
        ));
    }
    if !limits.unbounded.is_empty() {
        issues.push(Issue::new(
            Status::UnboundedFrame,
            format!(
                "Stack use has no fixed limit in {}.",
                list(&limits.unbounded)
            ),
        ));
    }
    if !limits.indirect.is_empty() {
        let text = format!(
            "Function pointers may lead to more than was counted and checked (see stackcheck pointers). Found in {}.",
            list(&limits.indirect)
        );
        note(issues, notes, strict, text);
    }
    if !limits.recursive.is_empty() {
        let text = format!(
            "Recursion is counted once, until its limit is given with --recursion. Found in {}.",
            list(&limits.recursive)
        );
        note(issues, notes, strict, text);
    }
}

/// What a handler reaches in the kernel.
#[derive(Default)]
struct Reached {
    /// One path to each function that only tasks may call.
    forbidden: Vec<Vec<u32>>,
    /// The first kernel function made for interrupts.
    for_interrupts: Option<u32>,
    /// Functions that ask whether an interrupt is running before they choose.
    choosing: BTreeSet<String>,
}

fn reached(firmware: &Firmware<'_>, start: u32) -> Reached {
    let mut out = Reached::default();
    let mut from: HashMap<u32, u32> = HashMap::new();
    let mut seen = HashSet::from([start]);
    let mut queue = std::collections::VecDeque::from([start]);
    while let Some(at) = queue.pop_front() {
        let asks = |a: u32| firmware.facts.get(&a).is_some_and(|f| f.asks_for_interrupt);
        let callees = firmware.graph.callees(at);
        // The question may be a small function of its own.
        let small = |a: &u32| asks(*a) && firmware.graph.callees(*a).is_empty();
        let choosing = asks(at) || callees.iter().any(small);
        for to in callees {
            let name = firmware.plain(to);
            let name = name.strip_prefix("MPU_").unwrap_or(name);
            if name.ends_with("FromISR") {
                out.for_interrupts.get_or_insert(to);
                continue;
            }
            if TASK_ONLY.contains(&name) {
                if choosing {
                    out.choosing.insert(firmware.name(at).to_owned());
                } else if seen.insert(to) {
                    out.forbidden.push(path_to(&from, to, at));
                }
                continue;
            }
            if seen.insert(to) {
                from.insert(to, at);
                queue.push_back(to);
            }
        }
    }
    out
}

/// The way from `start` to `last` that a search in `from` found.
fn path_to(from: &HashMap<u32, u32>, last: u32, at: u32) -> Vec<u32> {
    let mut path = vec![last, at];
    while let Some(before) = path.last().and_then(|a| from.get(a)) {
        path.push(*before);
    }
    path.reverse();
    path
}

/// Words for a path that may not exist.
fn doubt(row: &Row, firmware: &Firmware<'_>, path: &[u32]) -> String {
    let mut steps = path.windows(2);
    if !steps.any(|two| firmware.graph.is_pointed(two[0], two[1])) {
        return String::new();
    }
    format!(
        " This path uses a function pointer. If it never leads there in an interrupt, add --skip {}.",
        row.handler
    )
}

/// Functions that set a variable and then stay in an empty endless loop, while a
/// handler changes that variable: GCC knew the value and left the test out.
fn judge_empty(rows: &mut [Row], firmware: &Firmware<'_>, options: &Options) {
    let loops = removed::loops(firmware.elf, &firmware.by_address);
    let changes = |f: &u32| firmware.facts.get(f).map(|facts| &facts.changes);
    let set: BTreeSet<u32> = loops
        .keys()
        .filter_map(changes)
        .flatten()
        .copied()
        .collect();
    if set.is_empty() {
        return;
    }
    let kinds = units::volatile(firmware.elf, &set);
    let told = units::told(firmware.elf, &loops.keys().copied().collect());
    let mut done = BTreeSet::new();
    let chosen = |r: &&mut Row| !options.skipped.contains(&r.handler);
    for row in rows.iter_mut().filter(chosen) {
        let (below, _) = firmware.graph.reachable(row.address);
        let changed: BTreeSet<u32> = below
            .iter()
            .filter_map(changes)
            .flatten()
            .copied()
            .collect();
        for (function, (at, tests)) in loops.iter().filter(|(f, _)| !below.contains(f)) {
            let set = changes(function).into_iter().flatten();
            let both = |v: &&u32| changed.contains(v) && kinds.get(v) != Some(&true);
            let set: Vec<u32> = set.filter(both).copied().collect();
            let known = set.iter().any(|v| kinds.get(v) == Some(&false));
            let names: Vec<&str> = set
                .iter()
                .filter_map(|v| Some(firmware.elf.variables.get(v)?.1.as_str()))
                .collect();
            if names.is_empty() || !done.insert(*function) {
                continue;
            }
            let who = firmware.name(*function);
            let text = format!(
                "{who} sets {} and then stays in {}. This handler changes that too, but nothing \
                 looks at it any more.",
                names.join(" and "),
                if *tests {
                    "a loop that tests a value which never changes"
                } else {
                    "an empty endless loop"
                }
            );
            if known && (*tests || told.get(function).is_some_and(|t| t.returns)) {
                let message = format!("{text} If the loop waits for it, it must be volatile.");
                row.issues
                    .push(Issue::new(Status::MissingVolatile, message).after(vec![*at]));
            } else if !removed::stops(who) {
                row.notes.push(format!(
                    "{text} If the loop is meant to wait for it, it must be volatile."
                ));
            }
        }
        row.issues.sort_by_key(|issue| issue.status);
    }
}

/// Looks for functions that use the heap, print or wait. Only the first one on
/// each path counts, because it is what the user called.
fn judge_waits(rows: &mut [Row], firmware: &Firmware<'_>, options: &Options) {
    let elf = firmware.elf;
    let mut waits = Vec::new();
    for (address, function) in &firmware.by_address {
        // FreeRTOS only looks there for a shortcut; the tick does the rest.
        if function.name == "prvIdleTask" {
            continue;
        }
        if let Some(facts) = firmware.facts.get(address) {
            let found = waits::find(elf, function, facts);
            waits.extend(found.into_iter().map(|wait| (*address, wait)));
        }
    }
    waits.retain(|(_, wait)| !wait.reads.is_empty());
    judge_empty(rows, firmware, options);
    if waits.is_empty() {
        return;
    }
    let read = waits.iter().flat_map(|(_, w)| &w.reads);
    let kinds = units::volatile(elf, &read.map(|(variable, _)| *variable).collect());
    let mut told = BTreeSet::new();
    for row in rows
        .iter_mut()
        .filter(|r| !options.skipped.contains(&r.handler))
    {
        let (below, _) = firmware.graph.reachable(row.address);
        let changed: BTreeSet<u32> = below
            .iter()
            .filter_map(|f| firmware.facts.get(f))
            .flat_map(|f| f.changes.iter().copied())
            .collect();
        for (function, wait) in waits.iter().filter(|(f, _)| !below.contains(f)) {
            let Some((variable, load)) = wait.reads.iter().find(|(v, _)| changed.contains(v))
            else {
                continue;
            };
            if !told.insert(wait.at) {
                continue;
            }
            let lines = lines::find(elf, &[wait.at, *load]);
            let same = lines[0].is_some() && lines[0] == lines[1];
            let known = elf.variable_at(*variable);
            let known = known.and_then(|(at, _)| Some((at, &elf.variables.get(&at)?.1)));
            // How to name it in a sentence, and at the start of one
            let (name, start) = match known {
                Some((at, name)) if at == *variable => (name.clone(), name.clone()),
                Some((at, name)) => {
                    let place = format!("byte {} of {name}", variable - at);
                    (place, format!("That member of {name}"))
                }
                None => (format!("the variable at 0x{variable:X}"), "It".to_owned()),
            };
            let who = firmware.name(*function);
            match (wait.tests, kinds.get(variable)) {
                // `if (failed) for (;;);` stops on purpose, and looks the same.
                (false, Some(true)) => {}
                (false, _) if !same && lines[0].is_some() => {}
                (true, _) | (false, Some(false)) if wait.tests || same => {
                    let message = format!(
                        "{who} waits in a loop for {name}, which this handler changes. But the \
                         loop reads it only once, so it never ends. {start} must be volatile."
                    );
                    row.issues
                        .push(Issue::new(Status::MissingVolatile, message).after(vec![wait.at]));
                }
                _ => row.notes.push(format!(
                    "{who} stays in an endless loop, depending on {name}, which this handler \
                     changes. If it is meant to wait there, that must be volatile."
                )),
            }
        }
        row.issues.sort_by_key(|issue| issue.status);
    }
}

fn judge_risks(row: &mut Row, firmware: &Firmware<'_>, start: u32) {
    let mut from: HashMap<u32, u32> = HashMap::new();
    let mut seen = HashSet::from([start]);
    let mut queue = std::collections::VecDeque::from([start]);
    let mut formats = BTreeSet::new();
    let mut choosing = BTreeSet::new();
    while let Some(at) = queue.pop_front() {
        // Functions that ask whether an interrupt is running choose themselves.
        // The handler knows that it is one, and asks which.
        let asks = |f: &Facts| f.asks_for_interrupt;
        if at != start && firmware.facts.get(&at).is_some_and(asks) {
            let (below, _) = firmware.graph.reachable(at);
            let risky = |a: &u32| {
                let name = firmware.plain(*a);
                HEAP.contains(&name) || name == "HAL_Delay" || ZEPHYR_THREAD_ONLY.contains(&name)
            };
            if below.iter().any(risky) {
                choosing.insert(firmware.name(at).to_owned());
            }
            continue;
        }
        for to in firmware.graph.callees(at) {
            if !seen.insert(to) {
                continue;
            }
            let name = firmware.plain(to);
            let kernel = name.strip_prefix("MPU_").unwrap_or(name);
            if TASK_ONLY.contains(&kernel) || kernel.ends_with("FromISR") {
                continue;
            }
            let problem = if HEAP.contains(&name) {
                "uses the heap ({path}). If it interrupts another malloc or free, the heap can be destroyed. Use a fixed buffer or a memory pool."
            } else if PRINT.contains(&name) && uses_heap(firmware, to) {
                "is slow and can use the heap ({path}), which another malloc or free may be changing. Store the values and print them outside the interrupt."
            } else if name == "HAL_Delay" {
                "waits for another interrupt, usually SysTick ({path}). It never ends if that one cannot interrupt this handler. Wait outside the interrupt."
            } else if ZEPHYR_THREAD_ONLY.contains(&name) {
                "may only be called from a thread ({path}). Do this in a thread or a work queue."
            } else {
                if FORMAT.contains(&name) || PRINT.contains(&name) {
                    formats.insert(firmware.name(to).to_owned());
                    // It does not use the heap, but may wait for its output.
                    if PRINT.contains(&name) {
                        from.insert(to, at);
                        queue.push_back(to);
                    }
                } else if !FAILURE.contains(&name) && !firmware.only_stops(to, 3) {
                    from.insert(to, at);
                    queue.push_back(to);
                }
                continue;
            };
            let path = path_to(&from, to, at);
            let names: Vec<&str> = path.iter().map(|a| firmware.name(*a)).collect();
            let problem = problem.replace("{path}", &names.join(" -> "));
            let doubt = doubt(row, firmware, &path);
            let what = match name.get(..4) {
                Some("_Znw" | "_Zna") => "new",
                Some("_Zdl" | "_Zda") => "delete",
                _ => firmware.name(to),
            };
            row.issues.push(
                Issue::new(Status::RiskyInIsr, format!("{what} {problem}{doubt}"))
                    .after(along(firmware.elf, &path)),
            );
        }
    }
    if !choosing.is_empty() {
        let names: Vec<String> = choosing.into_iter().collect();
        row.notes.push(format!(
            "{} asks whether an interrupt is running. It can use the heap or wait, and whether it does so here is not checked.",
            names.join(", ")
        ));
    }
    if !formats.is_empty() {
        let names: Vec<String> = formats.into_iter().collect();
        row.notes.push(format!(
            "It calls {}, which is slow in an interrupt, and can use the heap in some cases, such as %f.",
            names.join(", ")
        ));
    }
}

/// Whether a byte that nobody read in time keeps a serial interrupt active.
fn judge_overrun(row: &mut Row, firmware: &Firmware<'_>, start: u32, number: u32) {
    let Some(interrupt) = number.checked_sub(FIRST_IRQ) else {
        return;
    };
    let (below, closed) = firmware.graph.reachable(start);
    // The Cortex-M3 and M4. All others came with the newer registers.
    let old = matches!(firmware.elf.build.architecture, 10 | 13);
    let name = |address| firmware.plain(address).to_owned();
    for found in overrun::check(interrupt, &firmware.facts, &below, closed, old, &name) {
        match found.doubt {
            Some(doubt) => row.notes.push(format!(
                "{} This was not counted as a problem, because {doubt}.",
                found.message
            )),
            None => row
                .issues
                .push(Issue::new(Status::OverrunNotCleared, found.message).after(vec![found.at])),
        }
    }
}

fn uses_heap(firmware: &Firmware<'_>, start: u32) -> bool {
    let (reached, _) = firmware.graph.reachable(start);
    reached.iter().any(|a| HEAP.contains(&firmware.plain(*a)))
}

fn judge_calls(
    row: &mut Row,
    firmware: &Firmware<'_>,
    handler: u32,
    limit: &std::result::Result<Option<u8>, String>,
    calls: bool,
    bits: Option<u32>,
) {
    let reached = reached(firmware, handler);
    let show = |value: u8| match bits {
        Some(bits) => (value >> (8 - bits)).to_string(),
        None => format!("0x{value:02X}"),
    };
    // Said together, or it would only come up after the first is solved.
    let too_urgent = match (row.priority.value(), limit) {
        (Some(value), Ok(Some(limit))) if value < *limit => format!(
            " That needs priority {} or a larger number, and this interrupt has {}.",
            show(*limit),
            show(value)
        ),
        _ => String::new(),
    };
    if calls {
        for path in &reached.forbidden {
            let names: Vec<&str> = path.iter().map(|a| firmware.name(*a)).collect();
            let last = names.last().copied().unwrap_or("?");
            let plain = puncover_name(last);
            let plain = plain.strip_prefix("MPU_").unwrap_or(plain);
            let instead = INSTEAD.iter().find(|(name, _)| *name == plain);
            let advice = instead
                .map_or("Do this in a task instead.".to_owned(), |(_, use_this)| {
                    format!("Use {use_this}.{too_urgent}")
                });
            let doubt = doubt(row, firmware, path);
            row.issues.push(
                Issue::new(
                    Status::NotFromIsr,
                    format!(
                        "{last} may only be called from a task ({}). {advice}{doubt}",
                        names.join(" -> ")
                    ),
                )
                .after(along(firmware.elf, path)),
            );
        }
        if !reached.choosing.is_empty() {
            let names: Vec<&str> = reached.choosing.iter().map(String::as_str).collect();
            row.notes.push(format!(
                "{} checks for itself whether an interrupt is running.",
                names.join(", ")
            ));
        }
    }
    let (Some(function), Ok(Some(limit))) = (reached.for_interrupts, limit) else {
        return;
    };
    let function = firmware.name(function);
    match (&row.priority, row.priority.value()) {
        (Priority::Unknown(reason), _) => {
            row.notes
                .retain(|n| !n.starts_with("The priority is not known"));
            row.issues.push(Issue::new(Status::UnknownPriority, format!(
                "It calls {function}, but its priority is not known: {reason}. After checking it by hand, add --priority {}=LEVEL.",
                row.handler
            )))
        }
        (_, Some(value)) if value < *limit => {
            let now = match row.priority {
                Priority::Unset => "No code sets its priority, so it is 0".to_owned(),
                _ => format!("Its priority is {}", show(value)),
            };
            row.issues.push(Issue::new(Status::PriorityTooHigh, format!(
                    "{now}, but it calls {function}, which needs {} or a larger number. FreeRTOS cannot hold it back, so it can destroy the kernel's data.",
                    show(*limit)
                )));
        }
        (Priority::Fixed, _) => row.issues.push(Issue::new(
            Status::PriorityTooHigh,
            format!("It calls {function}, but FreeRTOS can never hold this interrupt back."),
        )),
        _ => {}
    }
}

/// What to use instead, where an interrupt has its own version.
const INSTEAD: [(&str, &str); 13] = [
    ("vPortEnterCritical", "taskENTER_CRITICAL_FROM_ISR"),
    ("vTaskEnterCritical", "taskENTER_CRITICAL_FROM_ISR"),
    ("vTaskResume", "xTaskResumeFromISR"),
    ("xEventGroupClearBits", "xEventGroupClearBitsFromISR"),
    ("xEventGroupSetBits", "xEventGroupSetBitsFromISR"),
    (
        "xQueueGenericSend",
        "xQueueSendFromISR or xSemaphoreGiveFromISR",
    ),
    ("xQueuePeek", "xQueuePeekFromISR"),
    ("xQueueReceive", "xQueueReceiveFromISR"),
    ("xQueueSemaphoreTake", "xSemaphoreTakeFromISR"),
    ("xStreamBufferReceive", "xStreamBufferReceiveFromISR"),
    ("xStreamBufferSend", "xStreamBufferSendFromISR"),
    ("xTaskGenericNotify", "xTaskNotifyFromISR"),
    (
        "xTimerGenericCommandFromTask",
        "the FromISR version, such as xTimerStartFromISR",
    ),
];

/// Adds up the deepest nesting: one interrupt of every priority.
fn main_stack(
    firmware: &Firmware<'_>,
    table: u32,
    rows: &[Row],
    bits: Option<u32>,
    freertos: bool,
    float: &FloatUse,
    options: &Options,
) -> MainStack {
    let elf = firmware.elf;
    let mut stack = MainStack::default();
    let zephyr = ["_interrupt_stack", "z_interrupt_stacks"];
    let zephyr = zephyr.iter().find_map(|name| elf.places.get(*name));
    let object = |start: &u32| elf.objects.iter().find(|(at, _)| at == start);
    let top = elf.word(table).unwrap_or(0);

    if let Some(size) = options.stack {
        (stack.size, stack.origin) = (Some(size), "--stack".into());
    } else if let Some((_, size)) = zephyr.and_then(object) {
        stack.size = Some(u64::from(*size));
        stack.origin = "Zephyr's interrupt stack".into();
    } else {
        stack_size(elf, top, &mut stack);
    }

    // The deepest one of each priority.
    let mut levels: BTreeMap<u8, (&Row, u64)> = BTreeMap::new();
    let mut free = Vec::new();
    let mut nested = Vec::new();
    for row in rows {
        let cost = row.needs.unwrap_or(0) + row.saved;
        match row.priority.value() {
            Some(value) => {
                let best = levels.entry(value).or_insert((row, cost));
                if cost > best.1 {
                    *best = (row, cost);
                }
            }
            None if row.priority == Priority::Fixed => nested.push((row, cost)),
            None => free.push((row, cost)),
        }
    }
    // An unknown priority may be one that no other interrupt has.
    free.sort_by_key(|(row, cost)| (std::cmp::Reverse(*cost), row.interrupt.clone()));
    let places = bits.map_or(usize::MAX, |bits| {
        (1usize << bits).saturating_sub(levels.len())
    });
    let mut known: Vec<(&Row, u64)> = levels.into_values().rev().collect();
    if places < free.len() {
        // Then some share a priority; which ones is not known.
        known.append(&mut free);
        known.sort_by_key(|(_, cost)| std::cmp::Reverse(*cost));
        known.truncate(bits.map_or(usize::MAX, |bits| 1 << bits));
    } else {
        known.append(&mut free);
    }
    known.append(&mut nested);

    // Nothing interrupts the last one, but which one that is does not matter
    // much: leaving out the smallest saved part is always safe.
    let spare = known.iter().map(|(row, _)| row.saved).min().unwrap_or(0);
    let mut total: u64 = known.iter().map(|(_, cost)| *cost).sum::<u64>() - spare;
    stack.nested = known
        .iter()
        .map(|(row, cost)| {
            (
                format!("{} ({})", row.handler, row.interrupt),
                cost - row.saved,
            )
        })
        .collect();

    // Zephyr's main function has a stack of its own.
    if zephyr.is_none() {
        let reset = elf.word(table.wrapping_add(4)).unwrap_or(0) & !1;
        let limits = firmware.graph.limits(reset);
        judge_stack(&mut stack.issues, &mut stack.notes, &limits, options.strict);
        for text in stack
            .issues
            .iter_mut()
            .map(|i| &mut i.message)
            .chain(&mut stack.notes)
        {
            *text = format!("Before interrupts: {text}");
        }
        stack.main = firmware.graph.depth(reset).map_or(0, |d| d.bytes);
        total += stack.main;
        if !known.is_empty() {
            total += frame(float.possible(&firmware.graph, reset));
        }
    }
    stack.needs = total + RESERVED;
    let part = |r: &&Row| {
        let known = [Status::UnknownFrame, Status::UnboundedFrame];
        r.issues.iter().any(|i| known.contains(&i.status))
    };
    let missing: Vec<&str> = rows
        .iter()
        .filter(part)
        .map(|r| r.handler.as_str())
        .collect();
    if !missing.is_empty() {
        stack.issues.push(Issue::new(
            Status::UnknownFrame,
            format!(
                "It needs more than this, because the stack use of {} is not fully known.",
                missing.join(", ")
            ),
        ));
    }
    match stack.size {
        Some(size) if size < stack.needs => stack.issues.push(Issue::new(
            Status::StackTooSmall,
            format!("The main stack is {} B too small.", stack.needs - size),
        )),
        Some(_) => {}
        None => stack.issues.push(Issue::new(
            Status::UnknownStack,
            "The size of the main stack is not known. Give it with --stack.",
        )),
    }
    let uncertain = rows
        .iter()
        .filter(|r| matches!(r.priority, Priority::Unknown(_)))
        .count();
    if let Some(note) = unlimited(elf, top) {
        stack.notes.retain(|n| !n.ends_with(TAKES));
        stack.notes.push(note);
    }
    if uncertain > 0 {
        stack.notes.push(format!(
            "Interrupts with unknown priority: {uncertain}. They are counted as if they could all interrupt each other."
        ));
    }
    if freertos && zephyr.is_none() {
        stack
            .notes
            .push("Tasks have their own stacks; check those with stackcheck tasks.".into());
    }
    stack
}

const TAKES: &str = "malloc can take memory from this stack.";

/// What to say if `_sbrk` never stops.
fn unlimited(elf: &Elf, top: u32) -> Option<String> {
    let growth = newlib::growth(elf).filter(|g| g.limit == Limit::Missing)?;
    let room = growth.start.and_then(|start| top.checked_sub(start));
    let where_to = match room.filter(|room| *room < 0x0100_0000) {
        Some(room) => format!("into this stack. The two share {room} B"),
        None => "over the memory behind it".into(),
    };
    Some(format!(
        "malloc never says that the memory is full: _sbrk has no limit, so the heap can grow \
         {where_to}. Write an _sbrk that compares with the end of the heap."
    ))
}

/// The room between the end of the stack and whatever is below it.
fn stack_size(elf: &Elf, top: u32, stack: &mut MainStack) {
    let below = |name: &str| elf.places.get(name).copied().filter(|at| *at < top);
    if let Some((_, size)) = elf
        .objects
        .iter()
        .find(|(at, size)| at.checked_add(*size) == Some(top))
    {
        stack.size = Some(u64::from(*size));
        stack.origin = "the variable that holds it".into();
        return;
    }
    // malloc may take everything up to this reserve.
    if let (Some(size), true) = (
        elf.places.get("_Min_Stack_Size"),
        elf.places.contains_key("_sbrk"),
    ) {
        stack.size = Some(u64::from(*size));
        stack.origin = "_Min_Stack_Size, because malloc may take the rest".into();
        return;
    }
    for name in ["__StackLimit", "__stack_limit", "_sstack"] {
        if let Some(limit) = below(name) {
            stack.size = Some(u64::from(top - limit));
            stack.origin = format!("the linker symbol {name}");
            return;
        }
    }
    let parts = elf.memory_parts();
    let reserve = |name: &str| name.contains("stack") || name.contains("heap");
    let used = parts
        .iter()
        .filter(|p| p.ram && p.address < top && !reserve(&p.name.to_lowercase()))
        .map(|p| u64::from(p.address) + p.size)
        .max();
    let Some(end) = used.filter(|end| *end <= u64::from(top)) else {
        return;
    };
    // Something in another memory says nothing about this one.
    if u64::from(top) - end >= 0x0100_0000 {
        return;
    }
    stack.size = Some(u64::from(top) - end);
    stack.origin = "the free RAM above the variables".into();
    if elf.places.contains_key("_sbrk") {
        stack.notes.push(TAKES.into());
    }
}
