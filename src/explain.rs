//! What each result means and what to do about it. One table for the command,
//! the web pages and AI agents.

use crate::json::{object, Value};
use crate::{err, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub code: &'static str,
    pub meaning: &'static str,
    pub action: &'static str,
    /// What the result does not prove.
    pub limit: &'static str,
}

const fn entry(
    code: &'static str,
    meaning: &'static str,
    action: &'static str,
    limit: &'static str,
) -> Entry {
    Entry {
        code,
        meaning,
        action,
        limit,
    }
}

const STACK_LIMIT: &str = "The number is what the machine code can reach. Function pointers count only as far as their targets were found.";
const LEAD: &str = "A lead, not a fault. The size is the most that can be saved; build and measure again after the change.";

pub const ENTRIES: [Entry; 64] = [
    entry("OK", "The selected checks passed.", "Nothing, but read the notes: they name what was not counted.", "A pass is not a proof that the firmware is safe. Nothing ran on a board."),
    entry("STACK_TOO_SMALL", "A task, or the main stack, can need more stack than it has.", "Give it more stack where it is created, or make the deepest calls use less: `stackcheck deepest` lists them. Large local arrays are the usual cause.", STACK_LIMIT),
    entry("UNKNOWN_STACK", "The size of the main stack could not be found in the firmware.", "Look for the stack size in the linker script or startup file and give it with --stack.", "Without the size, nothing says whether the main stack is large enough."),
    entry("UNRESOLVED_TASK", "A task is created, but its function or stack size could not be read from the machine code.", "Find the call in the source. If the task is checked in another way, leave its creator out with --skip.", "The task was not checked at all."),
    entry("HEAP_TOO_SMALL", "FreeRTOS's heap cannot hold the tasks, queues and other objects that are created for certain.", "Raise configTOTAL_HEAP_SIZE, or make the stacks and queues smaller. Check what xTaskCreate returns.", "The need is the least possible: what depends on the device is not counted, so a pass does not prove that the heap is large enough."),
    entry("TASK_RETURNS", "The function of a FreeRTOS task can return, and FreeRTOS then stops the firmware.", "Call vTaskDelete(NULL) at the end of the function, and before each return in it.", "There is a way through the code to a return. Whether the program ever takes it was not checked."),
    entry("HEAP_NOT_LOCKED", "Several tasks use malloc or free of the C library, and nothing keeps one from interrupting the other there.", "Write __malloc_lock and __malloc_unlock that call vTaskSuspendAll and xTaskResumeAll, or give all tasks memory from pvPortMalloc.", "The calls exist in the code. It fails only if a task switch comes at the wrong moment, so it can look fine for a long time. A lock that your own code takes further out is not seen."),
    entry("HEAP_STUCK", "A FreeRTOS task uses malloc of the C library, which cannot get new memory there and returns NULL.", "Write _sbrk so that it compares with the end of the heap, such as &_estack - &_Min_Stack_Size, not with the stack pointer. Or use pvPortMalloc in tasks.", "Memory that main asked for before the scheduler started and gave back can still be used, so a small malloc may work. Files that STM32CubeMX generated earlier have this _sbrk."),
    entry("CACHE_NOT_HANDLED", "The data cache of the Cortex-M7 is on, a DMA buffer goes through it, and no code writes the cache back or discards it. The DMA does not see the cache, so it sends old data, and the program reads old data.", "Call SCB_CleanDCache_by_Addr before sending and SCB_InvalidateDCache_by_Addr before reading received data. Or keep the buffers out of the cache with the memory protection unit, or in the DTCM RAM of an STM32F7.", "If the memory protection unit is used, this is only a note."),
    entry("CACHE_LINE_SHARED", "A buffer that the DMA writes to shares 32 bytes of the data cache with another variable. Discarding the cache then loses changes to that variable, and writing it back destroys received data.", "Put __attribute__((aligned(32))) before the buffer and make its size a multiple of 32.", "Only happens if the other variable is written during a transfer, which was not checked. Buffers inside a structure are not judged."),
    entry("FORMAT_NOT_SUPPORTED", "A format of printf or scanf is not in newlib-nano, the small C library: %f prints nothing, and %zu or %lld print their own letters and shift the values after them.", "For %f, link with -u _printf_float or -u _scanf_float (in STM32CubeIDE: MCU Settings, Use float with printf). For %zu, %lld and %hhd, cast the value and use %lu or %ld, or link without --specs=nano.specs.", "Only formats that are fixed texts are checked, also through functions that pass one on. Whether the line ever runs was not checked."),
    entry("NOT_IN_FLASH", "The start values of a section are to be stored in RAM, not in flash.", "Add `AT> FLASH` to the section in the linker script and copy it in the startup code. If it needs no start values, mark it (NOLOAD).", "A debugger writes them into the RAM, so it works until the power is switched off. Firmware that something else loads into RAM is meant to be like this."),
    entry("BAD_VECTOR_TABLE", "The table with the addresses of the interrupt handlers is wrong, or the processor looks for it in another place.", "Follow the message: align the table, mark assembly handlers as functions, or set SCB->VTOR to where the table is.", "Only values that are fixed in the machine code are compared. A table that is copied or worked out while running is not checked."),
    entry("BAD_STACK_START", "The main stack starts at an address that is not a multiple of 8, or behind the RAM of the chip.", "Set the end of the RAM in the linker script, usually _estack = ORIGIN(RAM) + LENGTH(RAM).", "Where the RAM ends is only known for a chip that you name with --mcu."),
    entry("FPU_OFF", "The code uses the floating-point unit, but nothing switches it on.", "Set CP10 and CP11 in SCB->CPACR before the first floating-point instruction.", "A bootloader may have done it. Whether it happens early enough is not checked."),
    entry("CONSTRUCTORS_NOT_RUN", "Global C++ objects and functions marked as constructors are never set up.", "Call __libc_init_array in the reset handler before main.", "Found only if the linker script keeps the list in a section of its own."),
    entry("NOT_FROM_ISR", "An interrupt handler can reach a FreeRTOS function that only tasks may call.", "Use the function that ends in FromISR, or only wake a task and do the work there.", "The path exists in the code. Whether it is taken can depend on data."),
    entry("RISKY_IN_ISR", "An interrupt handler can reach the heap, printf or a delay.", "Move that work to a task or the main loop.", "It can work for a long time and fail rarely, when the interrupt comes at the wrong moment."),
    entry("MISSING_VOLATILE", "A loop waits for a variable that an interrupt changes, but reads it only once or never.", "Declare the variable volatile, or use an atomic one. If the loop is meant to stop the program, such as an assertion, put it into a function of its own.", "Only variables with a fixed address are followed, and only changes by interrupts. A loop that GCC happened to compile right is not reported, although volatile is missing there as well. If GCC removed the variable, it is not certain which one the loop waits for."),
    entry("OVERRUN_NOT_CLEARED", "A serial interrupt of an STM32 reads the data but never clears an overrun. If a byte comes before the last one was read, the interrupt starts again and again, and the device seems frozen.", "On the F1, F2, F4 and L1, read SR before DR each time. On newer families, write USART_ICR_ORECF to ICR, or set OVRDIS in CR3 if lost bytes do not matter.", "It fails only when an overrun happens, which can be rare. Only registers at fixed addresses are seen, not a port that is given as a pointer, as ST's library does."),
    entry("MISSING_HANDLER", "The firmware switches an interrupt on, but only the default handler is there.", "Write the handler with exactly the name in the startup file. In C++ it needs extern \"C\".", "The code that switches it on exists; whether it runs was not checked."),
    entry("PRIORITY_TOO_HIGH", "A handler calls FreeRTOS, but its priority is too urgent for FreeRTOS to hold it back.", "Give the interrupt a priority number equal to or larger than configLIBRARY_MAX_SYSCALL_INTERRUPT_PRIORITY.", "Priorities that change while the firmware runs are not followed."),
    entry("UNKNOWN_PRIORITY", "A handler calls FreeRTOS, and its priority could not be read from the machine code.", "Find NVIC_SetPriority in the source and give the value with --priority HANDLER=LEVEL. Without any call the priority is 0, which is too urgent.", "The priority was not checked."),
    entry("SEMIHOSTING", "The firmware reaches a semihosting instruction, which stops it when no debugger is connected.", "Link without --specs=rdimon.specs and without initialise_monitor_handles, and send printf to a UART or RTT.", "Firmware that asks for a debugger first is not reported."),
    entry("DMA_UNREACHABLE", "A buffer is in memory that the DMA controller cannot reach, so the transfer fails or never ends.", "Put the buffer into another RAM with a section attribute, or use another DMA controller.", "Only buffers that are named in the machine code were found."),
    entry("UNKNOWN_BUFFER", "A DMA buffer's address is not known, and some memory in use would be wrong for it.", "Find out where the buffer is. If it is right, leave the function out with --skip.", "The buffer was not checked."),
    entry("MISSING_SYMBOL", "The function is not in the firmware.", "Check the spelling. The compiler may have put the function into its callers.", "Nothing was checked for this name."),
    entry("MISSING_REPORT", "The function is in the firmware, but not in the report.", "Make the report again with this function in it.", "Nothing was checked for this function."),
    entry("WRONG_FUNCTION", "The number in the report belongs to another function.", "Name the file too, as in sensor.c:process, and make the report with stackcheck-pages.", "Do not use the number."),
    entry("AMBIGUOUS", "Several pieces of code share this name, so nobody can tell which one the report means.", "Name the file, as in sensor.c:process, or rename one function.", "Do not use the number."),
    entry("UNVERIFIED_NAME", "The name in the report is not the raw name in the firmware, as with C++.", "Make the report with stackcheck-pages, which records the address.", "The number may be right, but it was not verified."),
    entry("STALE_REPORT", "The report and the firmware come from different builds.", "Make the report again from this firmware.", "Do not use any number in the report."),
    entry("UNKNOWN_FRAME", "The total leaves out a function whose stack use is not known.", "Compile with -fstack-usage and give the folder with --su-dir.", "The real use is higher than the number."),
    entry("UNBOUNDED_FRAME", "A function allocates an amount of stack that is not fixed, with alloca or an array of variable length.", "Use a fixed size, or check the largest one by hand.", "No tool can give a limit from the machine code."),
    entry("AMBIGUOUS_FRAME", "Source files with the same name have different stack sizes for this function.", "Give one of the files another name.", "The larger one may be the right one."),
    entry("UNDERREPORTED", "The machine code reaches deeper than the report says.", "Use the number from StackCheck, and make the report again with .su files.", STACK_LIMIT),
    entry("UNBOUNDED", "Function pointers, recursion or ARM code below this function cannot be counted fully.", "Find the targets with `stackcheck pointers` and add them with --call. Give the limit of recursion with --recursion.", "The number is only a minimum."),
    entry("OVER_BUDGET", "The reported use is larger than the budget that was given.", "Use less stack, or raise the budget if there is room.", STACK_LIMIT),
    entry("TOO_BIG", "The firmware needs more flash or RAM than there is.", "See `stackcheck map` for what takes the space, and `stackcheck-pages --advise` for places to save.", "Memory that is only used while running, such as malloc, is not part of the number."),
    entry("RAM_SPLIT", "There is enough RAM in total, but not in one piece.", "Move some variables to the other RAM in the linker script. Check that DMA can reach it.", "Whether a variable may move depends on who uses it."),
    entry("WRONG_CORE", "The firmware was compiled for a processor that this chip does not have.", "Compile it for this chip.", "Sizes will change when it is compiled again."),
    entry("GREW", "A size grew by more than was allowed.", "See the list of changes for what caused it, or raise the limit on purpose.", "Growth is not a fault by itself."),
    entry("REMOVED", "The function is in the old report, but not in the new one.", "Check whether it was renamed, is gone, or was only left out of the report.", "Nothing was compared for this function."),
    entry("FITS", "The firmware needs no more flash and RAM than the chip has.", "Nothing. See `stackcheck memory` for how much is left.", "Memory that is only used while running, such as malloc, is not part of the number."),
    entry("KNOWN", "All functions that this call through a pointer can reach were found.", "Nothing. The checks of tasks and interrupts count them.", "Counts for the machine code that was read. A pointer that a debugger or a fault changes is not covered."),
    entry("PARTLY", "Some functions that this call through a pointer can reach were found, but other code may store more.", "Look in the source for what else is stored there, and give it with --call.", "The checks count what was found, so a stack need can be too low."),
    entry("OPEN", "Nothing says where this call through a pointer leads.", "Look in the source for what is stored there, and give it with --call.", "The checks count nothing for this call, so a stack need can be too low."),
    entry("SAVED", "The new build needs less memory, nothing is gone, and no check became worse.", "Run the project's own tests before you keep the change.", "Whether the firmware still does the same is not checked."),
    entry("NO_SAVING", "No memory became smaller.", "Undo the change if saving memory was its only purpose.", "Memory that is only used while running is not measured."),
    entry("TRADED", "One memory became smaller and another one larger.", "Decide whether that is worth it.", "Only the project knows which memory is short."),
    entry("REVIEW", "Functions, variables or tasks are gone or empty, or a check became worse.", "Look at each name. Say with --expect-removed which ones were meant to go. A function may also have become part of its caller.", "A smaller number is worth nothing if something needed is missing."),
    entry("NOT_COMPARABLE", "The two builds have little in common.", "Compare two builds of the same firmware.", "No saving can be read from the numbers."),
    entry("NOT_CHECKED", "A check could not run.", "Read the reason in the output. It is not a pass.", "Nothing is known about this part."),
    entry("task-stack-too-small", "A task needs more stack than it has.", "Make the stack larger where the task is created.", STACK_LIMIT),
    entry("task-stack-too-large", "A task has much more stack than it needs.", "Check library calls and hooks that were not counted, then make the stack smaller. Never go below what `stackcheck tasks` says.", LEAD),
    entry("maybe-const", "A variable with start values takes flash and RAM.", "If nothing writes to it, also not through a pointer, DMA or assembly, add const.", LEAD),
    entry("large-buffer", "One of the largest variables.", "Find out who fills it and the longest content that can occur.", LEAD),
    entry("not-optimised", "Some files were compiled without optimisation.", "Compile them with -Os and run the project's tests.", "Code with hidden mistakes, such as a missing volatile, can stop working."),
    entry("no-function-sections", "Unused functions cannot be left out by the linker.", "Add -ffunction-sections, -fdata-sections and -Wl,--gc-sections. Mark what only the hardware uses with KEEP in the linker script.", LEAD),
    entry("double-arithmetic", "The firmware calculates in double with library code.", "Where float is precise enough, write 1.0f and sinf. -Wdouble-promotion finds the places.", LEAD),
    entry("printf", "The printf family takes a lot of flash and stack.", "Try --specs=nano.specs, or a smaller function for the few formats that are used.", LEAD),
    entry("maybe-unused", "Nothing seems to call this function.", "Look for handlers, linker scripts and assembly that use it, then remove it.", LEAD),
    entry("large-frame", "A function keeps a lot on the stack, so every task that calls it needs a larger one.", "Use a smaller buffer or work in pieces. A static buffer is only right if one task alone uses the function, and no interrupt.", LEAD),
    entry("identical-code", "Several functions have the same machine code.", "Use one function for all of them.", LEAD),
];

pub fn find(code: &str) -> Result<&'static Entry> {
    match ENTRIES.iter().find(|e| e.code.eq_ignore_ascii_case(code)) {
        Some(entry) => Ok(entry),
        None => err(format!(
            "no result or advice is called {code:?}; `stackcheck explain` lists all"
        )),
    }
}

impl Entry {
    pub fn text(&self) -> String {
        format!(
            "{}\n  Meaning  {}\n  Do       {}\n  Limit    {}\n",
            self.code, self.meaning, self.action, self.limit
        )
    }

    pub fn value(&self) -> Value {
        object([
            ("code", self.code.into()),
            ("meaning", self.meaning.into()),
            ("action", self.action.into()),
            ("limit", self.limit.into()),
        ])
    }
}
