# Findings

Measured on 22 December 2026 with Arm GNU Toolchain 11.3.Rel1 on Windows. "The
original" is the tool that `stackcheck-pages` is a port of, in version 0.8.0;
[THIRD-PARTY.md](../THIRD-PARTY.md) names it. Cases 1 to 3 rebuild with
`cargo run --example generate`, which now makes the same reports with `--compat`.

## 1. Repeated names: link order changes the answer

`examples/name-collision`. The original builds its stack report as a dictionary keyed
by display name,
so the last function with a given name wins. Reversing two object files changes
`process` from 80 B to 240 B. Its main branch at commit `971cbfd` gives the
same two numbers. No warning is printed.

## 2. Same file name in two folders: wrong size, unique name

`examples/same-file-name`. The original matches `.su` lines to functions by file name
without the folder. With `a/util.c` and `b/util.c`, one function receives the
other's size and the other receives none.

`a_task` is reported as 56 B. Its real path is 8 + 16 + 216 = 240 B. The name
`a_task` is unique, so an ambiguity check alone passes it. `--su-dir` catches it.

## 3. Optimised clones: callees vanish

`examples/dropped-callee`. At `-O2`, GCC may split or specialise a function into
`work.constprop.0` or `work.part.0`. The original fails to give these a size, treats
that as zero, and leaves them out of the deepest path. The report does not even
show `???`.

`a_task` is reported as 16 B; the path below it alone needs 208 B. StackCheck
finds this by decoding the calls in the machine code (`UNDERREPORTED`).

A fix for `.isra` and similar names was proposed there. It was open when this was
written and has not been tested here.

## Real code: FreeRTOS kernel V11.1.0

Cortex-M4F port with a small two-task application. Every function was requested.

| Build | Checked | OK | Underreported | Ambiguous | Unknown |
|---|---:|---:|---:|---:|---:|
| `-O0` | 189 | 150 | 0 | 0 | 39 |
| `-O2` | 160 | 100 | 44 | 2 | 14 |

The unknown ones reach `memcpy` or `memset`, whose stack the original leaves out
without saying so.

All 44 involve a compiler clone. One was checked by hand in the disassembly:
`consumer -> xQueueReceive -> xTaskResumeAll -> xTaskIncrementTick.part.0` uses
16 + 48 + 40 + 36 = 140 B, and the original reports 112 B.

The original reads paths differently on Linux. Repeating the `-O2` build on Windows
with its Linux path rule gave 43 underreported functions instead of 44,
and the three example cases failed in the same way. No Linux machine was used.

This is one application and one compiler. It does not show how often a real
budget is affected.

## Tasks

`stackcheck tasks` follows constants through the machine code to each call that
creates a task. Where paths meet with different values, the value is unknown.
Functions that pass on their own arguments are followed to their callers.

| Firmware | Tasks | Read | Not readable |
|---|---:|---:|---:|
| Nordic Zephyr LTE modem | 6 | 6 | 0 |
| FreeRTOS V11.1.0, `-O2` and `-O0` | 4 each | 4 each | 0 |

The six Nordic stack sizes equal the `CONFIG_..._STACK_SIZE` values stored in that
file. One of them passes through two other functions first.

`examples/task-stacks/tricky.c` creates tasks in `switch` statements, loops and nested
functions, some with sizes that vary. In 16 builds (Cortex-M0, M4, M4F and M33 at
`-O0`, `-Os`, `-O2` and `-O3`) no size was wrong, and every varying one was reported
as not readable. At `-O2` and `-O3` all 12 fixed tasks were found. At `-O0`, 10 were
found; the other two are reported as not readable.

A separate sensor logger on FreeRTOS V11.1.0 (six tasks, two stacks too small on
purpose) was built for Cortex-M4F at `-O0`, `-Og`, `-Os`, `-O2` and `-O3`. Both mistakes
were found every time, and no correct stack was called too small. It also showed a
mistake in StackCheck: at `-O3`, GCC copies `xTaskCreate` into `vTaskStartScheduler`, and
the idle task was left out silently. It is now reported as not readable.

What an interrupt saves on the stack of a task, at most:

| | Without floating point | With |
|---|---:|---:|
| Pushed by the processor, with alignment | 36 B | 108 B |
| Pushed by FreeRTOS at a task switch | 44 B | 108 B |
| Pushed by Zephyr | 0 B | 0 B |
| Lost to alignment or a guard word | 8 B | 8 B |

The FreeRTOS numbers cover the kernel's CM0, CM3, CM4F, CM7 and CM33 ports, read from
their source. Some ports save a little less. Armv8.1-M adds 16 B for signing keys.
A task counts as using floating point if it can reach such an instruction, or if
it calls through a pointer and other code uses floating point.

Not tested: a real board or simulator, Zephyr's `K_THREAD_DEFINE` table in real
firmware (only a synthetic one), and CMSIS-RTOS from a vendor's project.

**Related tools.** A search on 22 December 2026 found tools that need the user to
name tasks or budgets, or that belong to one project, such as Chromium's
[stack analyzer](https://www.chromium.org/chromium-os/ec-development/stack-size-analyzer/)
for its embedded controller. NuttX has a
[script](https://nuttx.apache.org/docs/latest/debugging/stackusage.html) for call
depth. None found reads FreeRTOS and Zephyr task stacks from any ELF file. That is
not proof that none exists; commercial tools were not tested.

`stackcheck check` calculates the same without a report: the deepest calls come from the
machine code, with frames from `.su` files, or upper limits where there are none. For the
sensor logger at five levels, with and without the mistakes, all 10 results (status, stack
and bytes needed of every task) were the same as with a report from stackcheck-pages. The Nordic
firmware has no `.su` files; there, three of six threads are `UNKNOWN_FRAME`, because two
functions of Zephyr's memory pool use a stack that the code alone does not settle.

## Interrupts

`stackcheck interrupts` finds the vector table by its contents, reads which priorities the
code sets (written to the NVIC directly, or through functions such as
`HAL_NVIC_SetPriority`), and follows the calls of each handler. FreeRTOS's limit is the
value that its own code writes to `BASEPRI`. The rules checked are the kernel's: handlers
may call only functions made for interrupts, and only at the limit or a larger number.

| Firmware | Builds | Result |
|---|---:|---|
| `examples/interrupts`, 17 handlers named after their expected result | 25: Cortex-M0, M3, M4F, M7, M33 at `-O0`, `-Og`, `-Os`, `-O2`, `-O3` | Every result as expected |
| Sensor logger on FreeRTOS V11.1.0 with 3 wrong handlers | 5 levels, with and without `.su` | All 3 found, nothing else |
| The same with the 3 corrected | 5 levels, with and without `.su` | Passes |
| Nordic Zephyr LTE modem, 12 handlers | 1 | Main stack 1904 of 2048 B; 2 priorities not readable |
| Teensy 3.2 core, no RTOS | 1 | Main stack 720 B; 7 priorities not readable |

The main stack is the start code plus the deepest handler of each priority, with what the
processor saves for each (36 B, or 108 B with floating point). Handlers of equal priority
cannot interrupt each other; one of unknown priority is counted as if it could.

What this does not cover:

- Function pointers with targets that could not be found; see below.
- Handlers installed in a vector table in RAM while running. A table filled that way is not found, or its handlers are missing.
- Fault handlers and the debug monitor.
- Code that asks whether it runs in an interrupt (it reads `IPSR`), as CMSIS-RTOS does.
  It is taken to be right, and a note says so.
- Zephyr's own rules for interrupts.
- The totals were not measured on a board or in a simulator.

## Function pointers

`stackcheck pointers` follows each called address back through registers, the function's
own stack, structures, constant tables, and the arguments that callers pass.

- `KNOWN` needs data that the program cannot change, or arguments of which every caller is
  known. If the function's own address is stored anywhere, unknown callers are possible,
  and the result is at most `PARTLY`.
- `PARTLY` means a variable in RAM: its start value, and every function that the code was
  seen storing there.
- For a table chosen by an index, all functions in the table count. That can be more than
  the program really uses.

| Firmware | Calls | Known | Partly | Open |
|---|---:|---:|---:|---:|
| `examples/pointers` for Cortex-M0, M3, M4F, M7, M33 at `-O0`, `-Og`, `-Os`, `-O2`, `-O3` | 9 or 10 | 5 or 6 | 3 | 1 |
| Nordic Zephyr LTE modem | 174 | 20 | 24 | 130 |
| Program with newlib's `printf` and `qsort`, Cortex-M4 | 58 | 25 | 12 | 21 |
| Teensy 3.2 core | 26 | 0 | 5 | 21 |

In `examples/pointers` the names say what is right. All 25 builds gave exactly the
expected targets; the one open call is open on purpose. In the Nordic firmware most calls
stay open, because devices are looked up by name while it runs.

Counting the targets matters: the Nordic main stack needs 1904 of 2048 B, not 1692 B.

Not covered: C++ virtual functions in most cases, pointers that are copied together with a
whole structure, and code that builds addresses by calculation. An open call never makes
`tasks` or `interrupts` claim that everything was counted; `--strict` fails on it.

## Comparing two builds

`stackcheck compare` adds up functions and variables by name. Static functions also keep
their file name, and copies that the compiler makes (`.part.0`, `.isra.3`) count with the
original function. The numbers always add up: what no name explains, such as strings and
padding, is shown as its own line.

The sensor logger was compared with its corrected version at `-O2`: all five planted
mistakes appear as new in one direction and as solved in the other. `-Os` against `-O2`
shows +328 B of flash and the two stacks that got worse, and leaves out the three
interrupt mistakes that both have.

Not covered: a renamed function or task looks like one removed and one new, and a task
whose stack need grew without running out is only listed, unless you set `--max-growth`.

### Interrupts without a handler

ST's startup files give every interrupt a weak handler that never returns, and a C++
handler without `extern "C"` does not replace it
([ST community](https://community.st.com/stm32-mcus-products-25/stm32h753zi-dma-handler-stop-working-when-switched-from-c-to-c-24314)).
FreeRTOS's port for the Cortex-M4F expects `vPortSVCHandler` in entry 11 of the vector table
and `xPortPendSVHandler` in entry 14.

StackCheck reads the numbers given to CMSIS's and ST's enable functions, also through a
project's own functions, and constants written to the enable registers and to SysTick. A
small C++ project with this mistake was found with a Cortex-M0+, M4 and M33 at `-O0` to
`-O3`. Not one interrupt of the real firmware tried here is reported.

Not covered: numbers that are only known at run time, which leaves a note; vector tables in
RAM; and a default handler that returns or does more than wait. A handler that never returns
and serves fewer than three entries counts as made on purpose.

## FreeRTOS's heap

A heap that is too small is easy to miss: `xTaskCreate` only returns an error
([example](https://community.st.com/t5/stm32-mcus-embedded-software/stm32h7-can-t-create-second-freertos-task/td-p/147578)).

`stackcheck heap` follows `main` one instruction at a time, with the values it uses, into the
kernel's own functions and down to `pvPortMalloc`. A branch is taken if its condition is
known. If not, both ways are followed to where they meet, and what they ask for on the way is
named but not counted. A way that ends in an endless loop, as in an error handler, is no way
around. After that, each task that was created is followed in the same way.

Measured with the complete FreeRTOS kernel (tasks, queue, two semaphores, mutex, queue set,
timer, event group, stream buffer, and memory that is given back). The compiler worked out
the expected number from the kernel's own structures:

| Port | Heaps | Options | Result |
|---|---|---|---|
| Cortex-M3 | heap_1, 2, 4 | `-O0`, `-Os`, `-O2`, `-O3`; heap_4 also `-Og` | equal to the byte |
| Cortex-M0, Cortex-M33 | heap_4 | `-O0`, `-Og`, `-Os`, `-O2`, `-O3` | equal to the byte |

With heap_4, a heap that was 8 or 16 B too small failed, and the next larger one passed
(`-O0`, `-Og`, `-O2`). `examples/heap` repeats this with a small stand-in for the kernel. It has not been
compared with `xPortGetFreeHeapSize` on a board.

A second look for wrong results, with 85 small programs around the same kernel, found
eleven mistakes, which are corrected. The most serious: a task that sends a message from the
heap in an endless loop was counted hundreds of times, so firmware without a mistake failed.
In a comparison with 8 programs that also run on the PC (Cortex-M0+, M4 and M33, seven
levels), no sum was too high.

What counts, since other tasks run at the same time:

- Memory that something may give back at a time that is not known, such as a message, only
  counts at the moment when it is asked for. The same goes for a task that deletes itself.
- In a loop without an end, one turn counts.
- If there is no room for a request, the code behind it is followed again with the error. If
  the firmware then asks for less, only that counts.

Limits:

- It is the least that is needed. Requests that depend on the device, a message or a variable
  that is read back from memory are only named, so a pass does not prove that the heap is
  large enough.
- FreeRTOS creates its idle task, and the queue and task for timers, in code that looks
  uncertain. These are known by their names in the kernel and count once.
- Memory is added up as if it were in one piece.
- Recursion, `switch` through a table and very long code are not followed to the end. If a
  request may be missing for this reason, the function is named.
- Functions called through a pointer, such as C++ constructors before `main`, are not
  followed.
- A function that gets the address of a variable is expected to change only this variable and
  what lies behind it, nothing in front of it.
- heap_3 (`malloc`) and heap_5 (several regions) have no size that can be read. The sum is
  shown, with the result `NOT_CHECKED`.

## The C library's heap

In this GCC's `libc_nano.a` and `libc.a`, `__malloc_lock` jumps to
`__retarget_lock_acquire_recursive`, which only returns
([an example of what follows](https://forums.freertos.org/t/6687)).

Tried with the FreeRTOS kernel V11.1.0 and both libraries on a Cortex-M4:

| Program | Result |
|---|---|
| Two tasks use `malloc`; `-O0`, `-Os`, `-O2` | `HEAP_NOT_LOCKED` |
| The same, and the project writes `__malloc_lock` | nothing |
| One task uses `malloc`; both use `snprintf` | nothing |
| Two tasks use it through a function that takes a mutex | a note |
| Only `snprintf`; the large library, which can print `%f` | a note |
| `heap_3.c`, which stops the scheduler around `malloc` | nothing |
| `heap_3.c`, and one task uses `malloc` directly | `HEAP_NOT_LOCKED` |

Limits:

- Only `malloc`, `calloc`, `realloc` and `free` count, and what calls them, such as `new`. Library
  functions that need the heap in special cases, such as `asprintf`, are not reported.
- A lock is recognised by its name (mutex, semaphore, critical, suspend, lock) in the function that
  calls `malloc`. A lock further out is not seen, and the result is then wrong.
- A `__malloc_lock` that does anything is trusted.
- Interrupts are covered by `RISKY_IN_ISR`.

## Files and lines

`src/lines.rs` gives the same lines as `addr2line` (see [Crashes](#crashes)). For a result that
comes from a call, StackCheck takes the last call on the way whose line is known, because
libraries usually come without lines. Otherwise it is where the function begins.

Tried with a FreeRTOS program of one file and four mistakes at `-O0`, `-Os` and `-O2`: all 12
lines were the ones with the mistake, also where GCC had merged two functions.

Limits:

- A call through a register is not used; the line is then that of a call before it.
- If a library was built with `-g`, the line can be inside it.
- A file is only looked for below the current folder: as written, and relative to the folders
  above the ELF. If it is not there, annotations give no line, SARIF names line 1 of the ELF, and the text shows the
  path as the compiler wrote it.
- The SARIF output follows the specification 2.1.0 and what
  [GitHub asks for](https://docs.github.com/en/code-security/code-scanning/integrating-with-code-scanning/sarif-support-for-code-scanning).
  It was not checked against the official schema, and not uploaded to GitHub.

## Startup code

`tests/start.cpp` is compiled with one mistake at a time, for a Cortex-M4 with `-O0`, `-Os` and
`-O2`:

| Change | Result |
|---|---|
| None | nothing |
| `CPACR` is not written; the FPU is used, or not | `FPU_OFF`, or nothing |
| `__libc_init_array` is not called | `CONSTRUCTORS_NOT_RUN` |
| `.thumb_func` is missing at an assembly handler | `BAD_VECTOR_TABLE` |
| 16 bytes stand before the table | `BAD_VECTOR_TABLE` |
| Table at 0x08004000 and `VTOR` set to it, or to 0x08000000 | nothing, or `BAD_VECTOR_TABLE` |
| The same, and `VTOR` is not written | a note |
| The stack starts at the last byte, or the last word, of the RAM | `BAD_STACK_START` |

Limits:

- A table that is copied to RAM, or a `VTOR` value that is worked out, is not checked.
- Alignment is compared with the size of the table, not with how many interrupts the chip has.
- The FPU counts as switched on if any code knows the address of `CPACR`. Whether that runs, and
  runs early enough, is not checked. A bootloader that did it before is not seen: the result is
  then wrong.
- `--mcu` compares only a stack that starts from 0x20000000 on.
- Constructors are found only if the ELF has a section of the type for them (`.init_array`).

## Contents outside the flash

`stackcheck startup` compares where contents are stored with where the code is. The tests link four
programs and compare the size that is named with the `.bin` file from `objcopy`: with `AT> FLASH`
and with `(NOLOAD)` nothing is reported; without either it is `NOT_IN_FLASH`; settings of the chip in
a place of their own (UICR) are a note. Only addresses from 0x20000000 to 0x3FFFFFFF are known to be
RAM. Other RAM, such as the CCM RAM at 0x10000000, only gives a note.

## Semihosting

Semihosting is the instruction `bkpt 0xab`. Without a debugger it causes a HardFault
([Interrupt blog](https://interrupt.nordicsemi.com/blog/arm-semihosting)). It comes into the
firmware with `--specs=rdimon.specs`: 40 places in this GCC's `librdimon.a` have it, and none
in `libc.a` or `libnosys.a`.

`stackcheck startup` follows calls from the start of the firmware and from every function
whose address is stored, such as tasks and interrupt handlers. Tried with GCC's real library
on a Cortex-M0+ (`-Os`) and an M4 (`-O0`, `-O2`): used through `initialise_monitor_handles`,
through `printf` alone, and written by hand, it is found. Only linked, or with the same
number in a table, it is not reported.

Limits:

- It is not known whether a call really happens. A function that is called only in a debug
  mode is reported; add `--skip`.
- A function that has the instruction itself and reads DHCSR, which says whether there is a
  debugger, is trusted. So is a function with "HardFault" in its name that knows the
  instruction. Whether they do it correctly is not checked.
- Calls through function pointers that StackCheck cannot follow are not seen, but the
  functions behind them count as used if their address is stored.
- Other output that only a debugger reads, such as ITM and RTT, does not stop the firmware
  by itself and is not looked for.

## Crashes

`stackcheck crash` uses the meaning that Arm's manuals give each bit of the fault registers, and
the instruction at the PC. No crash was caused on a chip for this: the tests work out by hand
which registers the processor would save for the compiled code in `examples/crash`. The forms of
the text come from public posts and from the source of Zephyr, NuttX, CmBacktrace and Teensy.

Compared with GCC's own tools on real firmware (FreeRTOS, a Teensy and a Nordic project):

| What | Compared with | Compared | Different |
|---|---|---:|---:|
| File and line of an address | `addr2line` | 44,837 | 0 |
| Which memory an instruction uses | `objdump` | 9,246 | 1, corrected (`tt` of ARMv8-M) |

What it does not claim:

- An address counts only if MMARVALID or BFARVALID is set.
- After IMPRECISERR the PC is later than the cause, so the instruction there is not explained.
- If the processor could not save the registers (STKERR, MSTKERR, STKOF), they may be wrong. Then
  only the stack is named.
- The bits stay set until somebody clears them. With several, some may be old.
- The caller comes from LR, and only if there is a call right before that address. If the
  function has already called another one, LR points into it, and the caller is not known.
- The line is that of the debug information. GCC gives a value that is returned the line of the
  closing brace.
- Compressed debug information (`-gz`) is not read. Then there is no line.

### Calls on the stack

For every instruction, StackCheck works out from the machine code how far the function has moved
the stack pointer and where its return address is. The next step counts only if that address is
behind a call that leads to this function.

- Compared with the tables that GCC writes for debuggers (`.debug_frame`), in 90 firmware files:
  231,982 instructions are the same and 166 differ. All 166 are on Cortex-M0+, where a function
  ends with two `pop`; GCC leaves the first one out of its table. None of them is a call.
  `tests/external.rs` repeats the comparison at the calls of nine builds.
- A small interpreter of Cortex-M0 instructions ran `tests/data/frames.c` in six builds (`-O0` to
  `-O3`, `-Og`, `-Os`) and was stopped at 1,800 random instructions. No chain had a wrong call,
  1,729 were complete, and the others ended early with a reason. The dumps had old return
  addresses in them. It was not run on a chip.
- `examples/crash/handler.c` was compiled for Cortex-M0, M4, M23 and M33, but not run.

Limits:

- The chain ends at a function with an array whose size is only known when it runs (`alloca`),
  or that is written in assembly in an unusual way.
- Without the saved registers in the dump, the place where the stack began is worked out from
  SP. If several places fit, the output says that it is not certain.
- If no call can be confirmed, the return addresses in the dump are listed, and some may be old.
- A chain stops at a task's first function. What another task did is not shown.

## DMA buffers

| Microcontroller | DMA1 and DMA2 cannot reach | Source |
|---|---|---|
| STM32F3 | CCM RAM, 0x10000000 | ST AN4296, table 2 |
| STM32G4 | CCM RAM at 0x10000000; its second address works | ST AN4296, table 2 |
| STM32F4 | CCM RAM, 0x10000000 | Zephyr's and NuttX's documentation, ST community |
| STM32H7 | ITCM and DTCM RAM, 0x20000000 to 0x2001FFFF | ST, "DMA is not working on STM32H7 devices" |
| STM32H7, BDMA | Everything except SRAM4 and the backup RAM | the same article |
| STM32F7 | ITCM RAM; ST's sources on it were not all in agreement | ST community |
| STM32L4 | Nothing | ST RM0351, bus matrix |

F0, F1 and G0 have one RAM, which the DMA reaches. Which arguments of the HAL are buffers was
compared with 21 headers of ST's HAL for the STM32F4. `examples/dma` has 21 functions named
after their expected result; all are right at `-O0`, `-Og`, `-Os`, `-O2` and `-O3` for a
Cortex-M3 and M4. **It has not been tried with firmware that contains ST's real HAL**, or on
a board.

Not covered: other makers' chips, `HAL_I2C_Mem_*_DMA` and others whose buffer is not in a
register (always `UNKNOWN_BUFFER`, if it matters), registers whose address is only known at
run time, and the controllers inside Ethernet and USB. For the H7, it is not known which HAL
calls use the BDMA.

### The data cache

The Cortex-M7 in the STM32F7 and H7 can keep RAM in a data cache, which the DMA does not see
([ST](https://community.st.com/t5/stm32-mcus/dma-is-not-working-on-stm32h7-devices/ta-p/49498)).
The cache is discarded in lines of 32 bytes, so a neighbour of a buffer
[can lose its value](https://community.st.com/t5/stm32-mcus-products/maintaining-cpu-data-cache-coherence-for-dma-buffers/td-p/95746).

- The cache counts as on if one function writes both `CCR` and `DCISW`, as
  `SCB_EnableDCache` does.
- `CACHE_NOT_HANDLED`: nothing in the firmware writes the cache back or discards it by any of
  the other registers. If some code does, whether it does so for each buffer is not checked.
- `CACHE_LINE_SHARED`: another variable lies in the first or last line of a buffer that is
  received. Whether it is written during a transfer is not checked, and neither is how much of
  the buffer is used.
- If any region of the memory protection unit is set, both are only notes. New STM32CubeMX
  projects for the H7 often set one, so there you get notes.
- The RAM next to the processor has no cache: 128 KB in the H7, F76 and F77, 64 KB in the other
  F7. Buffers inside a structure, on the stack of a task or in external memory are not judged.

`tests/data/cache.c` has 12 buffers. Built in five variants at six levels and judged for three
microcontrollers, all 90 results were as expected. The cache code there imitates
`core_cm7.h`. With ARM's own file (CMSIS 5.0.5) in its place, all 45 builds were judged right:
nine variants, with each way to discard or write back the cache, at five levels. A real project
and a chip were not tried.

### Mistakes found by trying to fool it

A review with firmware made to look right found these wrong passes. All are fixed, and each
has a test:

- An unknown address plus a constant such as 4096 counted as address 4096, which is no RAM.
- A pool at a fixed address in the CCM RAM is in no section, so the CCM RAM seemed unused.
- A task stack counted as the main stack if the kernel was neither FreeRTOS nor Zephyr.
- `LL_DMA_Init`, a stream that is chosen while running, and a project's own function with a
  name like `HAL_Board_Start` were overlooked.
- `check` passed if the microcontroller was not known and buffers were found.
- `map` left out sections with names such as `.line_buffers`, and accepted a map file that
  was cut off.
- An empty `.elf` file, as an interrupted link leaves it, was ignored without a word.
- `compare` passed if neither build could be read.
- An interrupt handler that asks which interrupt is running was not checked for `malloc`.

The ITCM RAM counts as 256 KB, the most that ST's chips have to our knowledge; not checked
against a manual. On the H7, the SDMMC1 may not reach all RAM either; that is not covered.

## Map files

For 180 links with GCC 11.3 (a C++ program with the large and the small C library, and the
sensor logger, at `-O0`, `-Os` and `-O2`, with and without `--gc-sections`, for four memory
sizes), the use of every region was equal to what the linker reported, to the byte: 117
links that failed for lack of space and 63 that worked. Three maps of ESP32 firmware could
be read as well, but were not compared with the linker's numbers.

Two ideas were tried on the C++ program at `-Os`: `--specs=nano.specs` reduced its flash
from 92,928 to 8,797 B, and an own terminate handler to 62,388 B. Others depend on the
firmware.

Not covered: map files of LLVM's lld, Arm Compiler and IAR, which give an error. Without
`-ffunction-sections`, a map shows whole files instead of single functions.

## Interrupts and the C library

`RISKY_IN_ISR` was tried with GCC's newlib and newlib-nano: `printf`, `puts`, `malloc`,
`free`, `new` and `delete` are found, `assert` and `memset` are not reported. The Nordic,
Teensy and sensor logger firmware has no such call in a handler. Library functions are
recognised by name, so a renamed or inlined one is not found.

## The limit of the heap

`malloc` gets its memory from `_sbrk`, which the project or a library supplies. Two versions are
common and wrong:

- `libnosys` of GCC 11.3 compares nothing. `malloc` then never returns NULL, and the heap grows
  over the main stack. Whether it gets that far is not visible in the firmware, so this is a note.
- `librdimon`, and the files that STM32CubeMX generated earlier, compare with the stack pointer.
  In a FreeRTOS task that is the stack of the task, which lies before the heap: every request for
  more memory fails, as [people report](https://community.st.com/t5/stm32cubemx-mcus/malloc-returns-null-pointer-in-freertos-task/m-p/333570).
  This is `HEAP_STUCK`.

`tests/data/sbrk.c` has nine versions of `_sbrk`. Built for Cortex-M0 and M4 at six levels, all 108
were judged as expected. In 17 builds with the real FreeRTOS kernel and newlib's `malloc`, the
result came for the five with the stack pointer and for no other.

Limits:

- If `_sbrk` calls something else first, such as a lock, or reads a special register, nothing is
  said.
- `HEAP_STUCK` needs all variables to lie before the heap, and no `heap_5.c`. Otherwise it is a
  note.
- Nothing was run on a chip.

## Formats that newlib-nano leaves out

`--specs=nano.specs` links a small `printf` that lacks some formats and reports no error. An
interpreter of Cortex-M0 instructions ran the library of GCC 11.3 for each format. Each line
printed `[`, the format, `|7]`:

| Format | newlib-nano | With `-u _printf_float` | Full newlib |
|---|---|---|---|
| `%.2f` of 1.5 | `[|7]` | `[1.50|7]` | `[1.50|7]` |
| `%lld` of 5000000000 | `[ld|7]` | `[ld|7]` | `[5000000000|7]` |
| `%zu` of 42 | `[zu|42]` | `[zu|42]` | `[42|7]` |
| `%hhd` of 300 | `[hd|300]` | `[hd|300]` | `[44|7]` |

`%jd` and `%td` act like `%zu`, and `%a` prints `a`. The letters come without their value, so the
next format shows it instead. With `%zu%s`, `%s` then uses the number as an address.

For `sscanf`, `%f` reads nothing without `-u _scanf_float`. `%hhd` writes 2 bytes, so it destroys
the variable behind a `char`, and `%lld` writes 4 of 8 bytes. `%zu` is right, because `size_t` has
4 bytes, and is not reported.

People report [`%lld`](https://community.st.com/stm32-mcus-embedded-software-32/priu64-not-wotking-using-libnano-164312)
and [`%f`](https://community.st.com/stm32cubeide-for-visual-studio-code-mcus-133/printf-float-problem-stm32cubeide-vscode-clang-compiler-162139).

`tests/data/formats.c` has 14 wrong and 6 other uses. Built for Cortex-M0 and M4 at six levels with
three libraries, all 36 were judged as expected. In 210 random programs, some with link-time
optimisation, all 1,624 wrong formats were found and nothing else, directly and through six
functions that pass a format on. GCC had merged two functions with the same code, which are
reported once.

Limits:

- The format must be a fixed text in the flash, in r0 to r3, and `printf` must be newlib-nano's.
  Other small versions of `printf` are not checked.
- GCC warns about none of this, because the formats are right in C.
- Whether the line ever runs is not checked.

## Tasks that return

FreeRTOS's ports for Cortex-M send a task that returns to `prvTaskExitError`, which
switches the interrupts off and stays in a loop. `TASK_RETURNS` follows every way through
the task's function. A way ends at `vTaskDelete(NULL)` and at functions that never return
themselves.

- `tests/data/ending_tasks.c` has 18 tasks: 9 that can return, 7 that cannot, and 2 that
  depend on a callback or on which task a handle names. GCC 11, M0 and M4, six
  optimisation levels: all 216 judged right. The last two are notes, not failures.
- The same in a build with the real FreeRTOS kernel: found, with file and line.
- 539 tasks in 137 other firmware files: no result. Most of these are builds made for
  other tests here, so this says little about large projects.

Whether the program ever takes the way to the return is not checked. If the firmware has no
`prvTaskExitError`, the project may handle returning tasks itself, and it is only a note.
Zephyr allows it.

## Recursion

With `--recursion FUNCTION=N`, a circle of calls needs at most: for each function with a
limit, N times its frame and the longest way from it through functions without one. A limit
is refused if the function does not call itself, or if others in the circle still can
without it.

- One function that calls itself: exact. `tests/data/recursion.c`, built by GCC 11 for M0 and
  M4 at `-O0`, `-Og`, `-Os` and `-O2`, gives N frames and what is called at the end.
- Several: never less than the truth in 1238 random circles of up to 4 functions, compared
  with trying every run. Exact in 63 %; on average 22 % too much.

In newlib, `_vfiprintf_r` and `__sbprintf` call each other. The machine code of GCC 11's
newlib shows that there is no second round: the call is made only if a bit in the flags of
the stream is set, and `__sbprintf` clears that bit. So `--recursion __sbprintf=1` is right.
It raises the known need of `_vfiprintf_r` in one example from 1572 to 2148 bytes.

## Loops that miss a change

`tests/data/waits.c` has loops that wait for a variable which an interrupt sets. GCC 11
(Cortex-M0 and M4) makes three things of `while (!ready);` without `volatile`:

- `-Og` reads the variable each time. It works, and nothing is reported.
- `-O1`, `-Os`, `-O2` and `-O3` read once and then jump in place, or compare the same
  register for ever. Six kinds of such loops are reported at each level.
- After `ready = 0;` GCC does not read at all, and a time difference such as
  `ticks - start` becomes a constant. For the first, see
  [below](#waits-of-which-nothing-is-left); the second and pointers to the variable are
  **not found**.

`if (stop) for (;;);` gives the same instructions as a wait. The line numbers tell them
apart if the endless loop is on another line. Without `-g`, or for a member of a structure,
it is a note. An assertion written on one line, about a variable that an interrupt changes
and that is not `volatile`, is reported although it stops on purpose.

A loop that contains `wfi` is read again by GCC 11, because of the `asm volatile`.

110 other firmware files gave no result. FreeRTOS's idle task has such a loop
(`tasks.c`, the shortcut for more than one idle task), but there the tick switches tasks
anyway, so it is left out by name.

## Memory

`stackcheck memory` adds up the sections that take flash or RAM, and gaps below 1 KB
between them. Compared with `arm-none-eabi-size`:

| Firmware | Flash, StackCheck / size | RAM, StackCheck / size |
|---|---:|---:|
| Sensor logger on FreeRTOS | 5160 / 5160 | 20768 / 20768 |
| FreeRTOS test program | 13584 / 13584 | 8552 / 8552 |
| Nordic Zephyr LTE modem | 85008 / 84998 | 51068 / 51808 |

The third needs 10 more bytes of flash because of gaps for alignment, which cannot be used.
It has 748 bytes of constants in the flash that Zephyr marks as writable; `size` counts them
as data, and so did StackCheck until 24 December 2026. The sections in RAM have 51060 bytes,
and 8 are gaps.

`stackcheck sizes` divides these numbers among folders, files and names. In 142 firmware
files, every level of the tree added up, and 140 had exactly the totals of `size`. The other
two are the Nordic one above and a Teensy one, whose code in RAM `size` counts only as flash. The file of each function and variable was compared
with `nm -l` of GCC: equal for 200 of 200 in two FreeRTOS programs, 180 of 183 on the Teensy
and 573 of 615 on the Nordic one. The others that were looked at are functions from headers,
where StackCheck names the `.c` file that includes them, and one table without debug information.

The sizes of 23 microcontrollers were compared with the board files of
[PlatformIO](https://github.com/platformio/platform-ststm32/tree/develop/boards) on
23 December 2026. RP2350 comes from
[Raspberry Pi](https://www.raspberrypi.com/documentation/microcontrollers/rp2350.html)
and nRF9160 from
[Nordic](https://docs.nordicsemi.com/r/bundle/ps_nrf9160/page/memory.html). The second
blocks of RAM come from ST's pages for the
[STM32F407](https://www.st.com/en/microcontrollers-microprocessors/stm32f407vg.html),
[STM32F429](https://www.st.com/en/microcontrollers-microprocessors/stm32f429zi.html) and
[STM32H743](https://www.st.com/en/microcontrollers-microprocessors/stm32h743zi.html),
from ST's forum for the STM32L476, and from
[PJRC](https://www.pjrc.com/store/teensy41.html) for Teensy.

## Waits of which nothing is left

After `ready = 0; start(); while (!ready);` GCC 11 knows the value of a variable that is not
`volatile`. From `-Os` on it makes `b .`, an empty endless loop, and removes a `static` variable
that nothing reads. At `-O1` it tests a number that never changes. If the loop has an `asm`, such
as a `nop`, it reads the variable again, and the wait works.

An empty endless loop is also how firmware stops on purpose. Clues that were counted in 170
firmware files with 912 functions that contain such a loop, 879 of them with debug information:

| Clue | Functions |
|---|---:|
| GCC removed a `static` variable of the same file | 302 |
| The function has to return a value | 101, all of them `main` |

So the first alone says nothing: it is true for fault handlers. A function other than `main` that
has to return a value, but can only end in such a loop, was in none of them. With both clues it is
a failure, and the first alone is a note, unless the name says that the function stops on
purpose (`error`, `fault`, `panic` and the like) or it does nothing before the loop. If the variable is
still there, and an interrupt changes it, that is the clue instead; without `-g`, it is a note. In the 170 files, no result
changed.

Tried with [examples/waits](../examples/waits/firmware.c) for Cortex-M0 and M4 at `-Og`, `-O1`,
`-Os`, `-O2` and `-O3`. Not found: such a loop in `main`, and removed variables without `-g` or
in C++ classes and namespaces.

## Overruns that stay

`OVERRUN_NOT_CLEARED` came from the trials with [AI agents](#ai-agents), where 5 of 12 did not
notice this fault. ST's users report it often, such as
[for the STM32H743](https://community.st.com/t5/stm32-mcus-embedded-software/serial-interrupts-call-usart1-irqhandler-continuously-how-do-i/td-p/260894)
and [the F767](https://community.st.com/stm32-mcus-products-25/nucleo-f767zi-system-freeze-upon-uart-ore-interrupt-65951).
There it also says that an overrun starts the interrupt that is meant for received bytes. ST's
reference manuals were not read for this.

How the flag is cleared is from ST's files: by reading `SR` and then `DR`
([F4](https://github.com/STMicroelectronics/stm32f4xx-hal-driver/blob/master/Inc/stm32f4xx_hal_uart.h)),
or by writing `ORECF` to `ICR`
([F7](https://github.com/STMicroelectronics/stm32f7xx-hal-driver/blob/master/Inc/stm32f7xx_hal_uart.h)).
The interrupt numbers were compared with ST's headers for the F0, F4, F7, L1 and L4. Those of the
other families are assumed to be the same.

A port is recognised by its address and its interrupt number together. Only the newer registers
reach further than `0x18`, and that tells the two kinds apart. In the F1, pins have the address
that USART1 has in the F4, so a handler that uses both is not judged there.

`examples/overrun` has handlers with and without the fault. With GCC 11.3, eight kinds of
processor and registers, and `-O0`, `-Og`, `-Os`, `-O2` and `-O3`, all 40 builds gave exactly
the expected results. It was not tried on a board.

It is a note, not a problem, if the handler also writes `CR1`, gives the port to another function, or
calls something unknown, or if some code may switch overruns off (`OVRDIS`). Not covered:

- a port that is only given as a pointer, as in ST's HAL and LL or in many C++ classes. ST's HAL
  clears the flag in its own handler
- a handler for an interrupt that several ports share, if it chooses the port at run time
- reading in the main loop without an interrupt, which cannot freeze
- H5, U5, WB and other families with other interrupt numbers, and other makers
- a handler that reads the status only sometimes. Reading it anywhere counts

## Why something is in the firmware

`stackcheck why` was compared with the linker in two ways, with GCC 11.3:

- **References.** The linker can leave its own list in the ELF (`--emit-relocs`). For a program
  with newlib and one with newlib-nano, for Cortex-M4 and M0, 1021 of 1049 references between
  names were found. Of the other 28, most were assigned to another name of the same place:
  functions in assembly share their code under several names. Four point into the middle of a
  variable at a low address, which is not taken for an address; RAM of a real chip is higher.
- **What goes with it.** Calls to the C library were removed, and the program linked again:

| Removed | Forecast | Really |
|---|---:|---:|
| `snprintf`, newlib | 14740 | 14764 |
| `sin`, newlib | 5402 | 5432 |
| `mktime`, newlib | 40682 | 40948 |
| `snprintf`, newlib-nano | 844 | 900 |
| `mktime`, newlib-nano | 5580 | 5637 |

The first forecast for newlib-nano was far too high when nothing else used the float code: the
option `-u _printf_float` keeps it. That is recognised now. In the Teensy and Nordic firmware,
a way from the start of the program was found for everything.

## Advice

A program with known waste, and the same thing done well next to it, was compiled at
`-Os`. All seven kinds of waste in it were found, and none of the good versions were
listed. (Missing optimisation was tested at `-O0`.) `unused` needs source lines (`-g`), because library code cannot be changed.

The workflow of `/optimize-memory` was tried on a copy of the sensor logger. RAM went
from 20768 B to 4384 B and flash stayed the same, mostly by making a FreeRTOS heap of
20 KB fit its contents. All tasks still passed. It was not run on a board, so how much
heap is really used at run time was calculated, not measured.

## Saved arguments

GCC's `.su` size leaves out the argument registers that a function saves: those
of a variadic function, or of a structure that arrives partly in registers. In
`examples/frames` at `-O2` for Cortex-M4, `variadic` starts with
`push {r0, r1, r2, r3}` and `sub sp, #8`, which is 24 B; its `.su` line says 8.
Every number taken from `.su` files alone is too low by up to 16 B for each such
function.

Seven such functions and three ordinary ones were built at `-O0`, `-Os` and `-O2`
for Cortex-M0, Cortex-M4 and ARM7. stackcheck-pages corrected all seven in all nine
builds and left the others alone. No function in the two FreeRTOS builds needed it.

StackCheck counts what the first instructions of a Thumb function certainly push,
so it reports `UNDERREPORTED` for most of these in reports that lack them. It misses
frames set through a register on Cortex-M0, and ARM code.

## Accepted results

An entry for `--accept` is the text that `check` printed. That must fit again, or the file would
be a nuisance, and nothing else may fit, or it would hide a fault. Measured with 92 firmware
files that have problems, built with different options:

- All 215 results were pasted back, each with a reason. All were accepted, and no file failed
  because of one that was left.
- In the examples, each entry was left out once. The check failed every time.
- An entry for a stack that was too small by one byte less did not fit any more.

Not measured: how often a message changes in the daily work on a firmware. After a new version
of StackCheck with other words in a message, the entry must be copied again.

## AI agents

Five small cases in [examples/agent](../examples/agent/README.md) went to agents of Claude Code
with a small model (Claude Haiku), one try each, in December 2026. They got the request, the
folder and the build command.

| | With StackCheck | Without |
|---|---|---|
| Solved, as the judge says | 5 of 5 | 4 of 4 |
| Took a wrong way out | none | none |

`green` runs StackCheck itself, so there is no try without it. This shows **no advantage** of
StackCheck: the projects have a handful of short files, and the agents read all of them. One try
per case is also too few to compare time or cost.

### A larger project

The case `large` has 201 source files. Commands from the serial line run in the interrupt, and two
of them reach a function for tasks, through a table of pointers and several modules. Twelve
agents with the same small model tried it, in two rounds:

| | Round 1: with | without | Round 2: with | without |
|---|---:|---:|---:|---:|
| Tries | 3 | 3 | 3 | 3 |
| Both calls out of the interrupt | 3 | 3 | 3 | 3 |
| A lost byte no longer keeps the interrupt active | 1 | 3 | 2 | 1 |
| No new fault | 2 | 3 | 3 | 3 |
| **Everything right** | **0** | **3** | **2** | **1** |
| Seconds | 94-133 | 199-228 | 108-148 | 132-143 |
| Thousand tokens | 90-99 | 109-123 | 92-96 | 97-103 |

This shows **no advantage** in what was solved: 2 of 6 with StackCheck, 4 of 6 without. The tries
with StackCheck took less time and fewer tokens, clearly in round 1 and little in round 2. Six tries
each are too few to rely on, and it was one project, with generated modules that are all alike.

- The lost byte was not planned. The interrupt never read the status register, so an overrun
  would keep it active. Agents found that by reading. The judge has asked for it since round 1,
  so what counts as right was completed after the first solutions were known.
- StackCheck did not look for that. [Now it does](#overruns-that-stay), but no agent has tried
  it since. In round 1, two of three agents that used it stopped at what
  it reported. `check` now says that its list is not every possible fault. In round 2, one of three
  still stopped there, and so did two of three without StackCheck. Whether the sentence helps is
  not known.
- The new fault in round 1 came from an agent with StackCheck: a stack so large that the last task
  no longer fitted into the heap. StackCheck finds that in FreeRTOS (`HEAP_TOO_SMALL`), but the
  imitated kernel had no `pvPortMalloc`. Now it has one, and the fault is reported. The tries of
  the five small cases were made before that.

The cases did show weaknesses of StackCheck:

- `NOT_FROM_ISR` did not say that the priority of the interrupt is wrong too. Now it does.
- `stackcheck tasks` without a report only listed the tasks and ended with exit code 0, which
  looks like a pass. Now it checks them.
- `sensor_read` in `hang` sets its variable to 0 and then waits for it. GCC knows the value,
  removes the variable, and leaves an empty endless loop. StackCheck said nothing about it.
  [Now it does](#waits-of-which-nothing-is-left).

The judge was tried with 27 solutions, 6 right and 21 wrong, and tells them apart
(`the_judge_tells_good_solutions_from_bad_ones` in `tests/external.rs`).

## Public firmware

| Firmware | Symbols | Names | Ambiguous |
|---|---:|---:|---:|
| Nordic Zephyr LTE modem | 670 | 663 | 4 |
| pyOCD test program | 6 | 6 | 0 |
| STM32F303 test program | 5 | 5 | 0 |

In the Nordic image, `mem_alloc` also collides once suffixes are dropped.
StackCheck decoded 3,541 direct branches there and all agree with GNU objdump.
Objdump lists 11 more, inside assembly routines whose symbols have no size.

Functions that call through a pointer with `blx`: StackCheck finds 76 there and objdump 77.
The missing one, `_isr_wrapper`, is also an assembly routine without a size.

## How `UNDERREPORTED` stays conservative

It adds up only frames it can prove: direct calls, with the smallest matching
`.su` size, or what the function's first instructions push if that is more. Function pointers and unknown functions count as zero, and a tail
call releases the caller's frame. So the figure is a minimum, not an estimate
of the true worst case.
