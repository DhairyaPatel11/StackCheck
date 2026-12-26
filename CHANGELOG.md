# Changelog

## 0.1.0 (unreleased)

- The web pages are easier to understand. The overview starts with the answer, a card for each
  area that was checked, and how to fix the first problems. Results have names in plain words.
  Every page says what it is for, and the menu is in groups.
- The README has pictures, and there are forms for reporting problems.
- `OVERRUN_NOT_CLEARED`: a serial interrupt of an STM32 that reads the data, but never clears an
  overrun. One lost byte then keeps it active for ever.
- On a phone, the page of the interrupts shows the results without scrolling to the side.
- `check` says that its list is not every possible fault when it finds a problem, because AI agents
  stopped at what it reported.
- `examples/agent`: a sixth case with 201 source files, and an imitated FreeRTOS with a heap.
- `check --format gitlab`: a code quality report, for the results in GitLab's merge requests.
- The README is short, and starts with installing. The details are in `docs/CHECKS.md`,
  `docs/REPORTS.md`, `docs/CI.md` and `docs/AGENTS.md`.
- `docs/INTERFACE.md`: what scripts can rely on. `explain` also knows `REMOVED`, `FITS`, `KNOWN`,
  `PARTLY` and `OPEN`.
- On the web pages, each function has the tree of its calls with the stack at each step. The
  deepest calls are open.
- `MISSING_VOLATILE` also finds waits that GCC made into an empty endless loop, because it knew
  the value of the variable.
- `stackcheck tasks` without a report checks the tasks, from the machine code. It only listed
  them before, with exit code 0.
- `NOT_FROM_ISR` also says if the priority is too urgent for the function to use instead.
- `examples/agent`: five small projects with known faults, and a judge, to try AI agents.
- All JSON output starts with `schema_version`, so scripts notice when a field is gone.
  `explain --json` without a name is an object with `results`, not a list.
- `check --accept FILE` and `ui --accept FILE`: results that you accept, each with its reason.
  They are listed, but do not fail. An entry covers exactly one result as it was printed.
- `stackcheck ui --save-pages DIR` writes the web pages to a folder that opens without
  StackCheck, to send to someone or to keep with a build. Also in `stackcheck-pages`.
- `CACHE_NOT_HANDLED` and `CACHE_LINE_SHARED`: DMA buffers and the data cache of the STM32F7 and
  H7. `dma --mcu STM32F7` no longer takes the one F7 in the list.
- `FORMAT_NOT_SUPPORTED`: a format that newlib-nano leaves out. `%f` prints nothing without
  `-u _printf_float`; `%zu`, `%lld` and `%hhd` print letters and shift the values after them.
  Also found through log functions that pass a format on.
- `HEAP_STUCK`: `_sbrk` compares with the stack pointer, so `malloc` returns NULL in FreeRTOS
  tasks. If `_sbrk` has no limit at all, the main stack has a note about it.
- `stackcheck crash` reads a dump of the stack and shows the calls that led to the crash, with
  the stack that each one used. `examples/crash/handler.c` is a fault handler that prints it.
- `TASK_RETURNS`: the function of a FreeRTOS task can return, after which the kernel stops
  the whole firmware.
- `--recursion FUNCTION=N` counts a function that calls itself, also through others, up to N
  open calls. Before, recursion was counted once and only noted.
- `MISSING_VOLATILE`: a loop waits for a variable that an interrupt changes, but the compiler
  reads it only once, so the firmware hangs there.
- `stackcheck why` tells why a function or variable is in the firmware: the chain of uses with
  file and line, and how much would go with each step. Also on the web pages and for AI agents.
- `stackcheck sizes` shows where all the flash and RAM went: folders, files and names whose
  sum is what the firmware needs. Also as the web page **Size** and for AI agents.
- Constants that Zephyr marks as writable are no longer counted as RAM.
- Results name the file and line to look at, if the firmware was built with `-g`. `check` has
  two new formats: `sarif` for code scanning and `gcc` for editors.
- `startup` also checks the vector table, the start of the main stack, the FPU and C++
  constructors: `BAD_VECTOR_TABLE`, `BAD_STACK_START`, `FPU_OFF`, `CONSTRUCTORS_NOT_RUN`.
- `HEAP_NOT_LOCKED`: several tasks use `malloc` of the C library, whose lock is empty.
- `NOT_IN_FLASH`: start values that the linker script stores in RAM, which also makes the
  `.bin` file enormous.
- `stackcheck crash` explains the registers that a fault handler printed: function, line,
  caller, cause and the bad address. Also as a web page and for AI agents.
- `stackcheck ui` shows everything that `check` finds as web pages, without GCC tools. New
  pages: overview, problems, stacks with FreeRTOS's heap, and search. The pages have a new
  design with a dark version. `stackcheck-pages --compat` keeps the old one.
- `stackcheck compare --for-savings` tells whether a change really saves memory: not if
  something is gone or a check became worse.
- `stackcheck advise` gives the advice without GCC tools, and says what is left out.
- `stackcheck explain` tells what a result means. `stackcheck mcp` lets AI agents use the
  checks over the Model Context Protocol.
- `stackcheck heap` and `check` add up the tasks, queues, timers and other memory that
  FreeRTOS's heap has to hold, and report a heap that is too small (`HEAP_TOO_SMALL`).
  Memory that another task gives back, and a smaller second attempt, are no mistake.
- `stackcheck startup` and `check` report semihosting that was left in, which stops the
  firmware when there is no debugger (`SEMIHOSTING`).
- `stackcheck interrupts` and `check` report interrupts that are switched on without a
  handler (`MISSING_HANDLER`), also if `extern "C"` is missing in C++.
- `stackcheck deepest` lists the functions that need the most stack with everything they call.
  stackcheck-pages shows the same in the new column "With calls".
- Fixed passes for firmware with a problem: see "Mistakes found by trying to fool it" in
  docs/FINDINGS.md. `check` now needs `--mcu` if it finds DMA buffers and does not
  recognise the microcontroller.
- `stackcheck dma` and `check` find buffers that are given to the DMA of an STM32, and report
  those in memory that it cannot reach, such as CCM and DTCM RAM.
- `stackcheck map` reads the linker's map file. If the firmware is too big to be linked, it
  shows by how much, what takes the space, and ideas to make it smaller.
- `stackcheck interrupts` and `check` report handlers that can reach `malloc`, `printf`, C++
  `new`, `HAL_Delay` or a waiting Zephyr function (`RISKY_IN_ISR`).
- `stackcheck compare` also takes two build folders or `.elf` files. It shows what flash, RAM
  and every task's stack need changed by, which functions caused it, and which problems are
  new. The GitHub Action has `baseline`, `max-flash-growth` and `max-ram-growth` for it.
- `stackcheck check FOLDER` finds all firmware in a build folder and runs every check on it,
  without a report. The GitHub Action has a `folder` input for it.
- `stackcheck pointers` and a **Pointers** page show where calls through function pointers
  lead. `tasks` and `interrupts` count those targets; `--call` adds others.
- Values that pass through the stack are followed, so tasks and priorities set through
  helper functions are also read in builds without optimisation (`-O0`).
- `stackcheck interrupts` and an **Interrupts** page find FreeRTOS calls that are not
  allowed in interrupts, wrong priorities, and a main stack that is too small.
- `stackcheck memory` and a **Memory** page show whether the firmware fits on one of 25
  microcontrollers, or on your own sizes.
- `stackcheck-pages --advise` and an **Advice** page list where the firmware could use less
  memory. The Claude Code skill `/optimize-memory` works through that list.
- `stackcheck tasks` finds every FreeRTOS and Zephyr task in the firmware and checks
  its stack, including what an interrupt saves there. `stackcheck-pages --report-tasks`
  makes the report for it. Tasks whose creating function was inlined are reported.
- Security: stackcheck-pages answers only requests for this computer, limits connections,
  and refuses a found `stackcheck_pages.yaml` that sets `gcc-tools-base` or `host`.
  Crafted names can no longer add GitHub commands or terminal codes, and a small
  crafted ELF can no longer use up the memory.
- `stackcheck-pages`: web pages and stack reports, a Rust port of third-party work (see
  THIRD-PARTY.md). `--compat` repeats the original; the default fixes its known mistakes.
- stackcheck-pages works out stack sizes of library functions such as `memcpy` from
  their machine code.
- Argument registers that `.su` sizes leave out, as in `printf`-like functions, are
  added by stackcheck-pages, and `verify` finds them missing in other reports.
- `verify` uses the addresses in stackcheck-pages reports, also for C++.
- `verify` no longer passes a report entry whose name does not belong to its code,
  a duplicate that may need more stack, or a function that can reach a frame of
  variable or unknown size.
- `--strict` also finds jumps through a pointer (`bx r3`) and ARM-mode code.
- `inspect`, `verify`, `compare` and `stamp` commands.
- Text, JSON, Markdown and GitHub output.
- GitHub Action.
- `--target FILE:NAME` picks one of several functions with the same name.
- Notes for function-pointer calls and recursion, and `--strict` to fail on them.
