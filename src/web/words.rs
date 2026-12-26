//! The words of the web pages: what a result means in a few plain words, and
//! which question each page answers.

use super::html::escape;
use crate::render::clean;
use crate::verify::Status;

/// A problem as a person would say it. The code stays next to it, for `explain`
/// and for searching.
pub(super) const fn title(status: Status) -> &'static str {
    match status {
        Status::Ok => "OK",
        Status::StackTooSmall => "Stack is too small",
        Status::UnknownStack => "Size of the main stack not found",
        Status::UnresolvedTask => "A task could not be read",
        Status::HeapTooSmall => "FreeRTOS heap is too small",
        Status::TaskReturns => "A task can end, which stops the firmware",
        Status::HeapNotLocked => "Tasks can interrupt each other in malloc",
        Status::HeapStuck => "malloc fails in tasks",
        Status::CacheNotHandled => "DMA and processor see different data",
        Status::CacheLineShared => "DMA buffer shares a cache line",
        Status::FormatNotSupported => "printf does not support this format",
        Status::NotInFlash => "Start values are lost without a debugger",
        Status::BadVectorTable => "Interrupt table is wrong",
        Status::BadStackStart => "Main stack starts at a wrong address",
        Status::FpuOff => "Floating-point unit is never switched on",
        Status::ConstructorsNotRun => "C++ objects are never set up",
        Status::NotFromIsr => "Interrupt calls a function meant for tasks",
        Status::RiskyInIsr => "Interrupt does something slow or unsafe",
        Status::MissingVolatile => "Loop never sees a change by an interrupt",
        Status::OverrunNotCleared => "One lost byte can freeze the device",
        Status::MissingHandler => "Interrupt has no handler",
        Status::PriorityTooHigh => "Interrupt is too urgent for FreeRTOS",
        Status::UnknownPriority => "Priority of an interrupt not found",
        Status::Semihosting => "Stops without a debugger",
        Status::DmaUnreachable => "DMA cannot reach this buffer",
        Status::UnknownBuffer => "Address of a DMA buffer not found",
        Status::MissingSymbol => "Function is not in the firmware",
        Status::MissingReport => "Function is not in the report",
        Status::WrongFunction => "Number belongs to another function",
        Status::Ambiguous => "Several functions have this name",
        Status::UnverifiedName => "Name could not be verified",
        Status::StaleReport => "Report is from another build",
        Status::UnknownFrame => "Stack use of a called function not known",
        Status::UnboundedFrame => "Stack use has no fixed limit",
        Status::AmbiguousFrame => "Files with one name disagree",
        Status::Underreported => "Report shows too little stack",
        Status::Unbounded => "Some calls could not be followed",
        Status::OverBudget => "More stack than the budget",
    }
}

/// Text of this program with `commands` in it.
pub(super) fn rich(text: &str) -> String {
    let mut out = String::new();
    for (at, part) in text.split('`').enumerate() {
        let part = escape(&clean(part));
        out += &match at % 2 {
            0 => part,
            _ => format!("<code>{part}</code>"),
        };
    }
    out
}

pub(super) struct Place {
    pub address: &'static str,
    /// The title that the page gives itself.
    pub title: &'static str,
    /// In the menu, and above the page.
    pub name: &'static str,
    /// What the page is for.
    pub lead: &'static str,
}

const fn place(
    address: &'static str,
    title: &'static str,
    name: &'static str,
    lead: &'static str,
) -> Place {
    Place {
        address,
        title,
        name,
        lead,
    }
}

pub(super) const MENU: [(&str, &[Place]); 3] = [
    (
        "Results",
        &[
            place("/", "Overview", "Overview", ""),
            place("/problems/", "Problems", "Problems", "What is wrong, why it matters, and how to fix it."),
            place("/stacks/", "Stacks", "Stacks and heap", "Does each task have enough stack? A stack that is too small overwrites other data, often without any error message."),
            place("/interrupts/", "Interrupts", "Interrupts", "Is each interrupt handler safe? The list starts with the most urgent one."),
            place("/memory/", "Memory", "Memory and chip", "Does the firmware fit on your microcontroller, and how much is left?"),
        ],
    ),
    (
        "Look closer",
        &[
            place("/sizes/", "Size", "What takes space", "Which files and functions fill the flash and the RAM? The larger the box, the more it takes."),
            place("/code/", "Code", "Files and functions", "All source files. Open one to see its functions, and a function to see its stack and its calls."),
            place("/pointers/", "Pointers", "Function pointers", "Calls whose target is only decided while the firmware runs, and where they can lead."),
            place("/advice/", "Advice", "Save memory", "Ideas for using less flash and RAM, the largest first. Read the code before you change anything."),
        ],
    ),
    (
        "Tools",
        &[place("/crash/", "Crash", "Explain a crash", "Paste what your fault handler printed, and see where the firmware crashed and why.")],
    ),
];

pub(super) fn of_page(title: &str) -> Option<&'static Place> {
    let mut all = MENU.iter().flat_map(|(_, places)| places.iter());
    all.find(|p| p.title == title)
}
