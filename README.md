# StackCheck

**Can you trust this stack report?**

[Puncover](https://github.com/HBehrens/puncover) estimates how much stack your
ARM firmware needs. StackCheck compares that report with the compiled firmware
and fails when a number is ambiguous, incomplete, out of date or over budget.

It also finds every FreeRTOS and Zephyr task inside the firmware and checks that
each one's stack is large enough. You do not have to list tasks or budgets.

It is one offline program with no dependencies. No board is needed.

This project also contains **puncover-rs**, Puncover itself in Rust: the same
pages and reports, with the mistakes below fixed.
See [docs/PUNCOVER-RS.md](docs/PUNCOVER-RS.md).

## Check a whole firmware folder

```text
stackcheck check build --mcu STM32F407VG
```

finds all firmware in the folder and runs every check below on it: tasks, interrupts,
the main stack and memory. It needs no report, no Puncover and no GCC.

```text
[FAIL] build/O2/firmware.elf
  Stack sizes  from 12 .su files and the machine code
  Memory       flash 6004 B of 1024 KB, RAM 20.3 KB of 192 KB on STM32F407VG
  Tasks        6 checked, 2 with problems
  Interrupts   6 checked, 3 with problems
  Main stack   needs 768 B of 107.8 KB
  Pointers     0 calls known, 1 partly known, 0 open

  [STACK_TOO_SMALL] logger_task
    The stack is 80 B too small. Deepest calls: logger_task -> vTaskDelay -> xTaskResumeAll -> xTaskIncrementTick.part.0.
```

Compile with `-fstack-usage` if you can: the `.su` files make the sizes more exact.
Without them, StackCheck works out upper limits from the machine code. Several builds in
one folder are fine; each uses only the `.su` files around it. `--details` shows
everything, and `FOLDER` can also be one `.elf` file.

The exit code is 1 if any firmware has a problem, and 2 if there is no problem but
something could not be checked. Reports are not looked at; use `verify` for those.

### Results that you accept

Some results are all right in your firmware, and you know why. Copy them from the output of
`check` into a file, and write the reason under each:

```text
# accepted.txt
[RISKY_IN_ISR] HardFault_Handler
  printf is slow and can use the heap (HardFault_Handler -> printf), which another malloc or
  free may be changing. Store the values and print them outside the interrupt.
  Reason: the firmware has crashed anyway, and the board resets after it
```

```text
stackcheck check build --accept accepted.txt
```

Accepted results are still listed, with their reason, but do not fail the check. This works
with `stackcheck ui` too. An entry covers only exactly that result:

- If its message changes, it is a problem again. A stack that is 30 B too small is not
  covered by an entry for 20 B. Only addresses, files and lines may change.
- If two results look the same, both need an entry.
- Without a reason, the file is refused. An entry that nothing is like any more is named, so
  that you can delete it.
- Firmware that does not fit, or could not be checked, cannot be accepted.

## See it in the browser

```text
stackcheck ui build --mcu STM32F411CE
```

opens the same results as web pages on your own computer: the problems first, how much flash
and RAM is left, the tightest stacks, every section at its true address, interrupts in the
order of their priority, and the size and calls of every function. The search finds names,
files and addresses. The pages follow the light or dark setting of your system, need no
internet connection and run no scripts. They are read again when you build again.

With `--gcc-tools-base C:/arm/bin/arm-none-eabi-` they also show the instructions of each
function.

To send the pages to someone, or to keep them with a build in CI:

```text
stackcheck ui build --save-pages report
```

writes them to a new folder. `report/index.html` opens in any browser, without StackCheck. The
search is not in there, so use the browser's own on the page **All names**. The pages show
names, sizes and, with GCC tools, instructions of your firmware. Home folders such as
`C:/Users/name` become `~`, and StackCheck tells you if the list of folders still names one.

## Explain a crash

Paste what your HardFault handler printed into a file, or on the page **Crash** of
`stackcheck ui`:

```text
stackcheck crash firmware.elf log.txt
```

```text
Crash in read_offset at firmware.c:32
  called from work at firmware.c:68

[PRECISERR] A read or write at an address where nothing answers.
  ...

The address was 0x00000008 (BFAR): close to 0, so this was probably a null pointer.
The instruction reads 4 B at r0 + 8, and r0 is 0x00000000.
```

It needs at least the PC, and is much better with LR and CFSR. It understands what Zephyr,
NuttX, CmBacktrace and common handlers for FreeRTOS print, and values such as
`"pc=0x8001234 lr=0x8000f01 cfsr=0x8200 bfar=0x4"`. Compile with `-g` for files and lines.

If the text also has a dump of the stack, you see the calls that led there and how much stack
each one used:

```text
Calls on the stack, the last first:
    0     8 B  add at a.c:6
    1    48 B  mul at a.c:7
    2     8 B  pick at a.c:10
    3    16 B  deep at a.c:11
       The last line repeats, 4 times in all.
    7    16 B  sw at a.c:14
```

Old return addresses stay on every stack, so StackCheck does not simply list what looks like
one: it works out from the machine code where each function keeps its own, and stops with a
reason where it cannot. Copy [handler.c](examples/crash/handler.c) into your project to print
the registers and the stack, or use `x/256xw $sp` in GDB.

Use exactly the firmware file that crashed. StackCheck says so when the registers do not fit
it. [How sure is it?](docs/FINDINGS.md#crashes)

## Check the DMA buffers

Some RAM is connected to the processor only. A DMA buffer there compiles and links, but the
transfer fails or never ends: the CCM RAM of the STM32F3, F4 and G4, and the DTCM RAM of
the STM32H7, where many projects keep all their variables.

```text
stackcheck dma firmware.elf --mcu STM32F407VG
```

```text
[DMA_UNREACHABLE] start_receiving
  rx_buffer at 0x10000000, for HAL_UART_Receive_DMA
  rx_buffer is in the CCM RAM (0x10000000), which the DMA cannot reach. Move it to the RAM at 0x20000000.
```

It finds buffers given to ST's HAL and LL, also through your own functions, and addresses
written straight to the registers of DMA1, DMA2 and the BDMA. An STM32F4, F7 or H7 is
recognised by itself; name others with `--mcu`. If a buffer's place cannot be read and it
matters, you get `UNKNOWN_BUFFER`; check it by hand and add `--skip FUNCTION`.
`stackcheck check` includes all of this. [What is not covered](docs/FINDINGS.md#dma-buffers).

The STM32F7 and H7 have a data cache, which the DMA does not see. If the firmware switches it
on, you also get `CACHE_NOT_HANDLED` when nothing writes it back or discards it, and
`CACHE_LINE_SHARED` when a received buffer shares 32 bytes with another variable:

```text
[CACHE_LINE_SHARED] start_receiving
  rx_buffer shares a cache line of 32 bytes with counter. If the program writes there during a transfer, that value or the received data is lost. Put __attribute__((aligned(32))) before the buffer, and make its size a multiple of 32.
```

If the memory protection unit is used, these are only notes: it can keep buffers out of the cache.

## Is FreeRTOS's heap large enough?

If FreeRTOS's heap is too small, `xTaskCreate` fails, and often nobody notices: the task
just never runs, or the scheduler does not start. StackCheck adds up what is created for certain:

```bash
stackcheck heap firmware.elf
```

```text
    624 B  xTaskCreate(worker) in main
   1112 B  xTaskCreate(reader) in main
    368 B  the idle task in vTaskStartScheduler
    ...
Needs at least 2632 of 2592 B that can be used
[HEAP_TOO_SMALL] FreeRTOS's heap is at least 40 B too small: 2592 B can be used, and 2632 B
are needed. It is not enough for xQueueGenericCreate in reader. Raise configTOTAL_HEAP_SIZE.
```

Nothing has to be typed in: sizes come from your build of the kernel. What depends on
something that is only known on the device is named, but not counted. `--skip FUNCTION`
leaves out what a function asks for. `stackcheck check` includes this.
[How it works, and what is not covered](docs/FINDINGS.md#freertoss-heap).

## Find semihosting that was left in

Semihosting sends `printf` output through the debugger. Without a debugger, the firmware
stops at the first use, so it works on your desk and nowhere else.

```bash
stackcheck startup firmware.elf
```

```text
[SEMIHOSTING] initialise_monitor_handles
  It uses semihosting (Reset_Handler -> main -> initialise_monitor_handles), which needs a
  debugger. Without one, the firmware stops here. ...
```

Semihosting that is only linked, or only used after a failure such as `abort`, is a note and
not a mistake. If the code looks for a debugger first, add `--skip FUNCTION`.
`stackcheck check` includes this. [What is not covered](docs/FINDINGS.md#semihosting).

The same command finds firmware that cannot start at all: a misaligned vector table, an
assembly handler without `.thumb_func`, `SCB->VTOR` set to the bootloader's table, a stack that
starts in the wrong place (add `--mcu NAME` to compare it with the chip's RAM), an FPU that
nothing switches on, and C++ constructors that never run.
[What is compared](docs/FINDINGS.md#startup-code).

It also finds start values that the linker script leaves in RAM (`NOT_IN_FLASH`).
With a debugger they are there; after power-off they are not, and the `.bin` file is hundreds
of megabytes large.

## Tasks that share malloc

GCC's C library calls `__malloc_lock` before it changes its heap, but that function is empty
unless your project writes one. Two FreeRTOS tasks that use `malloc` can then destroy the heap,
once in a long while. `stackcheck check` reports it:

```text
[HEAP_NOT_LOCKED] one
  one and two use the C library's heap (one -> get -> malloc), but __malloc_lock does nothing. ...
```

[What is not covered](docs/FINDINGS.md#the-c-librarys-heap).

## When the firmware is too big to link

`region FLASH overflowed by 1868 bytes` leaves you without a firmware file, but the linker
still writes its map file if you link with `-Wl,-Map=build/firmware.map`:

```text
stackcheck map build
```

```text
[TOO_BIG] build/firmware.map
  FLASH          91.3 KB of     16 KB  75.3 KB too much
  RAM             2892 B of    1024 B  1868 B too much

  FLASH by file
    49.2 KB  libc.a
    34.7 KB  libstdc++.a
  ...
  Largest parts of FLASH
     8428 B  d_print_comp_inner (libstdc++.a)
     7288 B  _vfprintf_r (libc.a)
  ...
  Ideas
  - The large C library takes 50.2 KB. The small one is chosen with --specs=nano.specs.
  - Code that prints C++ names after an unhandled exception takes 28.4 KB. ...
```

It works for every processor that the GNU linker supports, and also when everything fits.
`--details` lists every part. An idea is a lead to try, not a promise.

## See what a change cost

Keep a copy of an earlier build folder, then compare:

```text
stackcheck compare old-build build --max-flash-growth 1K
```

```text
  Needs               Old        New     Change
  Flash            5676 B     6004 B     +328 B
  RAM             20.3 KB    20.3 KB       +0 B
  logger_task       440 B      464 B      +24 B
  ...

  Changes in flash                       Old        New     Change
  xTaskResumeAll                       256 B      328 B      +72 B
  xQueueReceive                        238 B      302 B      +64 B
  ...
  +12 B without a name, such as strings and padding

  New problems
  [STACK_TOO_SMALL] logger_task
    Worse than before. The stack is 80 B too small. ...
```

It runs the same checks on both builds and fails only if the new one has a problem that
the old one did not have, or if it grew by more than you allow (`--max-flash-growth`,
`--max-ram-growth`, and `--max-growth` for the stack need of each task). So you can use it
in a project that still has old problems. It needs no report. `--details` lists every
change. Two Puncover reports can be compared too.

## Check every task

```text
puncover-rs firmware.elf --build-dir build --generate-report --report-tasks --non-interactive
stackcheck tasks firmware.elf report.json --su-dir build
```

The included example has a task with 200 B of data on a 256 B stack:

```text
[STACK_TOO_SMALL] logger_task
  Stack 256 B, created by Reset_Handler
  Needs 288 B: 200 B for calls, 88 B for being interrupted
  The stack is 32 B too small.
```

The report alone says 200 B, which seems to fit. But when a task is interrupted, its
registers are saved on the same stack, and a report of function calls does not
include that. Tasks that use floating point need far more: 224 B instead of 88 B.

The stack sizes come from the machine code that creates the tasks:
`xTaskCreate`, `xTaskCreateStatic`, `osThreadNew`, `k_thread_create` and
`K_THREAD_DEFINE`, also when your own function calls them. If a value is only known
while the program runs, you get `UNRESOLVED_TASK`, never a guess. Check that task by
hand, then leave it out with `--skip FUNCTION`.

Without a report, `stackcheck tasks firmware.elf` calculates what each task needs from the
machine code, as `stackcheck check` does.
[How it works and what was tested](docs/FINDINGS.md#tasks).

## Check the interrupts

```text
stackcheck interrupts firmware.elf --su-dir build
```

finds every interrupt handler and looks for five mistakes that the compiler accepts:

```text
[PRIORITY_TOO_HIGH] ADC_IRQHandler
  IRQ 18, priority 2, needs 68 B
  Its priority is 2, but it calls xQueueGenericSendFromISR, which needs 5 or a larger number. FreeRTOS cannot hold it back, so it can destroy the kernel's data.
[NOT_FROM_ISR] USART2_IRQHandler
  IRQ 38, priority 5, needs 136 B
  xQueueGenericSend may only be called from a task (USART2_IRQHandler -> publish -> xQueueGenericSend). Use xQueueSendFromISR or xSemaphoreGiveFromISR.
[RISKY_IN_ISR] UART_IRQHandler
  malloc uses the heap (UART_IRQHandler -> store -> malloc). If it interrupts another malloc or free, the heap can be destroyed. Use a fixed buffer or a memory pool.
```

`MISSING_HANDLER` means that an interrupt is switched on, but only the endless loop for
unexpected interrupts would run. Often the handler is in a C++ file without `extern "C"`,
or its name has a typing mistake; the message names such functions. FreeRTOS's own handlers
are checked as well.

`RISKY_IN_ISR` also covers `printf`, C++ `new` and `delete`, `HAL_Delay` and waiting in
Zephyr, with or without FreeRTOS. `snprintf` is only a note. If you know that a call is
safe, for example because your `malloc` switches interrupts off, use `--skip HANDLER`.

`MISSING_VOLATILE` is a loop such as `while (!ready);` that never ends, although the
interrupt sets `ready`. Without `volatile`, GCC reads the variable once and then jumps in
place. It often works in the debug build and hangs in the release. The result names the
line. It is found for variables with a fixed address; what cannot be told from a stop on
purpose (`if (failed) for (;;);`) is a note.

After `ready = 0; while (!ready);` GCC can even leave the test out, and the variable with it.
That is found if the interrupt still sets the variable, or if the function has to return a value
and never does (`stackcheck startup`, needs `-g`). In other functions it is a note.

The fifth is a main stack that is too small when interrupts interrupt each other. Only
the ELF is needed; `--su-dir` makes the stack sizes more exact. The web pages of
puncover-rs show the same under **Interrupts**.

Handlers come from the vector table, and priorities from the code that sets them. If a
handler calls FreeRTOS and its priority cannot be read, you get `UNKNOWN_PRIORITY`. Look
it up and add `--priority HANDLER=LEVEL`. Add `--priority-bits 4` (STM32) if priorities
appear as `0x50`. `--stack SIZE` sets the size of the main stack; without it, the size
comes from the linker script, or is all RAM above the variables.
The two FreeRTOS checks do not cover Zephyr's own rules.
[How it works and what was tested](docs/FINDINGS.md#interrupts).

## Find the functions that need the most stack

A stack size of 40 bytes says little if the function calls something that needs 900. This
lists functions together with everything they call:

```text
stackcheck deepest firmware.elf --top 10
```

"At least" means that something below could not be counted, and the next line says what.
On the web pages, the column **With calls** shows the same, and the page of a function has
the tree of all its calls, with the stack at each step.

## Follow function pointers

```text
stackcheck pointers firmware.elf --su-dir build
```

shows where each call through a function pointer can lead:

```text
[KNOWN] all_table_search  0x800034E
  Pointer from the constant commands
  Leads to yes_table_b (240 B), yes_table_c (80 B), yes_table_a (40 B)
[PARTLY] some_registered  0x80003E8
  Pointer from the variable on_receive
  Leads to yes_registered (120 B)
```

`KNOWN` lists every possible target: the pointer comes from a `const` table, or from
arguments that all callers pass. `PARTLY` lists the functions that the code stores in
that variable, but there may be others. `OPEN` calls could not be followed.

`tasks` and `interrupts` count all these targets by themselves, so a stack that is too
small only because of a callback is found. For the rest, look in the source and add what
you find, which also works for `tasks` and `interrupts`:

```text
stackcheck tasks firmware.elf report.json --su-dir build --call "uart_task->on_packet"
```

The caller then counts as fully known, so give all of its targets.
`verify` does not count pointer calls.
[How it works and what was tested](docs/FINDINGS.md#function-pointers).

### Functions that call themselves

The firmware does not say how deep recursion goes, so it is counted once, with a note. If
you know the limit from the source, give it:

```text
stackcheck check build --recursion parse_value=8
```

At most 8 calls of `parse_value` are then open at once, counting the first. Everything that
it calls on the way back to itself is counted 8 times as well. If several functions call
each other, one limit is enough if every circle goes through that function; otherwise you
are told which others need one. The result is only as right as your number.
[What was tested](docs/FINDINGS.md#recursion).

## Does it fit on this microcontroller?

```text
stackcheck memory firmware.elf
stackcheck memory firmware.elf --mcu "Blue Pill"
stackcheck memory firmware.elf --flash 512K --ram 96K
```

The first lists 25 microcontrollers and which of them have enough flash and RAM. The
others check one, and exit with 1 if the firmware does not fit. This needs only the
ELF. The web pages show the same under **Memory**, with a menu to choose the board.

It also says when the code was compiled for a different processor. It cannot say
whether your pins and drivers exist on that chip. The main stack, and a heap that
grows while running, are counted only if the linker script reserves them.

## Where did the memory go?

```text
stackcheck sizes firmware.elf
stackcheck sizes firmware.elf --all
```

A tree of folders, files, functions and variables. Every byte is counted once, so each
level adds up to what the firmware needs. Rows below 1 percent are added together;
`--all` shows them, and `--json` always has them. What has no name, such as texts, is
listed by section.

The files come from the debug information. Code that was built without `-g`, such as most
libraries, is under "Source file not known". The web page **Size** shows the same as a
picture and a tree to open.

## Why is this in my firmware?

```text
$ stackcheck why firmware.elf _dtoa_r
Why _dtoa_r is in the firmware

      Flash         RAM
    31459 B      2139 B  _mainCRTStartup                   start of the program
    30861 B      2126 B  main                              used at .../arm/crt0.S:545
    16300 B         0 B  snprintf                          used at a.c:6
    16164 B         0 B  _svfprintf_r
     7043 B         0 B  _dtoa_r
```

The numbers say what would go with each step if nothing used it any more. Here the call in
`a.c:6` costs 16 KB. Without a name, the command lists what keeps the most.

This needs only the ELF. An address in a table counts like a call. The numbers are a forecast:
they are right only if the project is linked with `-Wl,--gc-sections` and built with
`-ffunction-sections -fdata-sections`. What the linker script keeps with `KEEP`, or the option
`-u`, stays in any case; only `_printf_float` and `_scanf_float` are recognised as such.

On the web pages, each function has this under **Why it is in the firmware**.

## Use less memory

```text
stackcheck advise firmware.elf --su-dir build
```

lists where the firmware could use less, largest first: task stacks that are larger
than needed, tables that could be `const`, large buffers and stack frames, unused and
identical functions, `double` arithmetic, printf, and missing compiler options. It
runs offline and needs no GCC tools. It also says what it could not check and what it left
out. The web pages show the same under **Advice**.

These are leads. Whether a change is right depends on the source, and that is a job
for you or an AI agent. In [Claude Code](https://claude.com/claude-code), the skill
`/optimize-memory` reads the code behind each lead, proposes changes, and measures
again after each one that you accept. Copy `.claude/skills/optimize-memory` into your
project to use it there. For other agents, the Advice page has a text to paste. The
agent sends the code it reads to its provider; StackCheck itself sends nothing.

A smaller number is easy to get by leaving something out. So the skill keeps a copy of the
old build, and only counts what this command calls `SAVED`:

```text
stackcheck compare old-build build --for-savings
```

It says `REVIEW` if a function, variable or task is gone, or a check became worse, and
`NOT_COMPARABLE` for a different program. Name what you removed on purpose with
`--expect-removed`. Whether the firmware still does the same is for your own tests.

[examples/agent](examples/agent/README.md) has small projects with known faults, to try an agent
before you trust it with your own.

### Direct access for AI agents

`stackcheck mcp --root .` offers `check`, `advise`, `compare`, `function`, `crash` and `explain` over
the Model Context Protocol. It reads only below that folder and changes nothing. For Claude
Code, put this into `.mcp.json` in your project:

```json
{ "mcpServers": { "stackcheck": { "command": "stackcheck", "args": ["mcp", "--root", "."] } } }
```

It was tested with both current versions of the protocol by sending it messages, not yet
with an AI client. `stackcheck explain STACK_TOO_SMALL` says what a result means, what to do,
and what it does not prove, for people and agents.

## Reports you cannot trust

Two C files may each have their own `static process()`. Puncover's stack report
is keyed by function name, so one silently replaces the other. The same source,
linked in two different orders, checked against a 128-byte budget:

| Link order | Puncover 0.8.0 reports | Against 128 B |
|---|---:|---|
| sensor, telemetry | 80 B | within budget |
| telemetry, sensor | 240 B | over budget |

StackCheck fails both builds and says why:

```text
[AMBIGUOUS] process  0x800002C (sensor.c)  0x80000CC (telemetry.c)
  Reported 80 B | budget 128 B
  Multiple code addresses. Use a unique entry point and regenerate the report.
FAIL
```

[docs/FINDINGS.md](docs/FINDINGS.md) covers this and two further cases where the
reported number is too low.

## Install

You need [Rust](https://rustup.rs). From this folder:

```text
cargo install --path .
```

## Try it

The example builds are included, so no compiler is needed.

```text
stackcheck inspect examples/build/name-collision/normal.elf
stackcheck verify examples/build/name-collision/normal.elf examples/build/name-collision/normal.json --target sensor_task
stackcheck verify examples/build/name-collision/normal.elf examples/build/name-collision/normal.json --target process
stackcheck tasks examples/build/task-stacks/firmware.elf examples/build/task-stacks/firmware.json --su-dir examples/build/task-stacks
stackcheck interrupts examples/build/interrupts/firmware.elf
stackcheck pointers examples/build/pointers/firmware.elf
stackcheck compare examples/build/name-collision/normal.json examples/build/name-collision/reversed.json --elf examples/build/name-collision/reversed.elf
```

## Use it on your firmware

1. Compile with `-g -fstack-usage`, and keep the unstripped `.elf`.
2. Export a report. `:::` sets a budget in bytes:

   ```text
   puncover-rs firmware.elf --build-dir build --generate-report --non-interactive --report-filename report --report-max-static-stack-usage sensor_task:::1024
   ```

   The original `puncover` takes the same options.

3. Check it:

   ```text
   stackcheck verify firmware.elf report.json --su-dir build --target sensor_task
   ```

Name every function you care about with `--target`. Without it, only entries
already in the report are checked, so a missing one goes unnoticed.

**Always pass `--su-dir` if you can.** Without it StackCheck cannot tell that a
number under a unique name is wrong.

### Several functions with the same name

Put the source file in front to say which one you mean:

```text
stackcheck verify firmware.elf report.json --su-dir build --target sensor.c:process
```

This passes only if frame sizes prove that the report describes that function.
If the report describes the other one, you get `WRONG_FUNCTION`.

### What the report cannot see

Function-pointer calls and recursion below a target are printed as notes. `tasks` and
`interrupts` count the [pointer targets](#follow-function-pointers) that they find. Add
`--strict` to fail on them instead. ARM-mode code, which StackCheck does not
decode, is treated the same way.

A reachable function without a known size, or with a variable amount of stack,
always fails the check, even when the reported path does not go through it.

## Results

| Result | Meaning | Needs |
|---|---|---|
| `OK` | The selected checks passed | |
| `MISSING_SYMBOL` | The function is not in the firmware | |
| `MISSING_REPORT` | The function is not in the report | |
| `WRONG_FUNCTION` | The number belongs to another function | `FILE:NAME` target, `--su-dir` |
| `AMBIGUOUS` | Several pieces of code share the name | |
| `UNVERIFIED_NAME` | Display name and raw symbol differ (C++); not with puncover-rs | |
| `STALE_REPORT` | Report and firmware come from different builds | `--stamp`, `--su-dir` or a newer Puncover |
| `UNKNOWN_FRAME` | The total leaves out a function without a known size | `--su-dir` or puncover-rs, unless it is on the reported path |
| `UNBOUNDED_FRAME` | A reachable function allocates a variable amount of stack | `--su-dir` or puncover-rs |
| `AMBIGUOUS_FRAME` | Same-named source files have conflicting sizes | `--su-dir` |
| `UNDERREPORTED` | The machine code reaches deeper than the report | `--su-dir` |
| `UNBOUNDED` | Function-pointer calls, recursion or ARM-mode code below the target | `--strict` |
| `STACK_TOO_SMALL` | A task, or the main stack, needs more than there is | `tasks`, `interrupts` |
| `UNRESOLVED_TASK` | A task's entry or stack size could not be read | `tasks` |
| `NOT_FROM_ISR` | An interrupt handler can reach a FreeRTOS function that only tasks may call | `interrupts` |
| `MISSING_HANDLER` | An interrupt is used, but has no handler | `interrupts` |
| `RISKY_IN_ISR` | An interrupt handler can reach the heap, `printf` or a delay | `interrupts` |
| `MISSING_VOLATILE` | A loop waits for an interrupt, but reads the variable only once or never | `interrupts`, `startup` |
| `PRIORITY_TOO_HIGH` | A handler calls FreeRTOS but is too urgent for it | `interrupts` |
| `UNKNOWN_PRIORITY` | A handler calls FreeRTOS and its priority could not be read | `interrupts` |
| `DMA_UNREACHABLE` | A DMA buffer is in memory that the DMA cannot reach | `dma` |
| `UNKNOWN_BUFFER` | A DMA buffer's place is not known, and some memory in use would be wrong | `dma` |
| `CACHE_NOT_HANDLED` | A DMA buffer goes through the Cortex-M7's data cache, and nothing writes the cache back or discards it | `dma` |
| `CACHE_LINE_SHARED` | A received buffer shares 32 bytes of the data cache with another variable | `dma` |
| `HEAP_TOO_SMALL` | FreeRTOS's heap cannot hold what is created | `heap` |
| `HEAP_NOT_LOCKED` | Several tasks use `malloc`, and nothing locks its heap | `tasks`, `check` |
| `HEAP_STUCK` | In a FreeRTOS task, `malloc` cannot get new memory and returns NULL | `tasks`, `check` |
| `FORMAT_NOT_SUPPORTED` | A format of `printf` or `scanf` that newlib-nano leaves out, such as `%f` | `startup`, `check` |
| `TASK_RETURNS` | The function of a FreeRTOS task can return, which stops the firmware | `tasks`, `check` |
| `BAD_VECTOR_TABLE` | The vector table is misaligned, has a handler without the Thumb bit, or `VTOR` points elsewhere | `startup` |
| `BAD_STACK_START` | The main stack starts at no multiple of 8, or behind the chip's RAM (`--mcu`) | `startup` |
| `FPU_OFF` | Code uses the FPU, and nothing switches it on | `startup` |
| `CONSTRUCTORS_NOT_RUN` | Global C++ objects are never set up | `startup` |
| `NOT_IN_FLASH` | Start values are stored in RAM, so they are gone after power-off | `startup` |
| `SEMIHOSTING` | The firmware stops without a debugger | `startup` |
| `UNKNOWN_STACK` | The size of the main stack could not be found | `interrupts` |
| `TOO_BIG` | Not enough flash or RAM | `memory`, `map` |
| `RAM_SPLIT` | Fits only if some variables move to another block of RAM | `memory` |
| `WRONG_CORE` | Compiled for a processor that this chip does not have | `memory` |
| `OVER_BUDGET` | Reported use exceeds the budget (equal is fine) | |

`compare` adds `GREW` (more than you allow) and, for reports, `REMOVED`.

Exit codes: **0** passed, **1** validation failed, **2** invalid input.
Use `--json` in scripts, `--format markdown` for summaries. The JSON starts with
`"schema_version": 1`. The number goes up when a field is removed, renamed or gets another
meaning. New fields can come at any time, so ignore those that you do not know.
[What scripts can rely on](docs/INTERFACE.md) lists all commands, options, results and exit codes.

## Go straight to the line

If the firmware was built with `-g`, each result names the file and line to look at, if they
are known: the call that is the problem, or the place where a task with a small stack is created.

```text
[NOT_FROM_ISR] TIM2_IRQHandler
  vTaskDelay may only be called from a task (TIM2_IRQHandler -> vTaskDelay). ...
  At src/app.c:50
```

```bash
stackcheck check build --format gcc      # src/app.c:50:1: error: ... as from GCC
stackcheck check build --format sarif    # for GitHub code scanning and SARIF viewers
```

In VS Code, a task with `"problemMatcher": "$gcc"` puts the first form into the list of
problems. Run it from the top folder of the project, so that the files are found.
[Details](docs/FINDINGS.md#files-and-lines).

## GitHub Actions

To run every check on a build folder:

```yaml
- uses: DhairyaPatel11/StackCheck@main
  with:
    folder: build
    mcu: STM32F407VG
```

`mcu`, `su-dir` and `calls` are optional. With `baseline: old-build`, a folder with an
earlier build, only new problems fail, and `max-flash-growth` and `max-ram-growth` set
limits. To verify a Puncover report:

```yaml
- uses: DhairyaPatel11/StackCheck@main
  with:
    elf: build/firmware.elf
    report: report.json
    su-dir: build
    targets: |
      sensor_task
      telemetry_task:::512
    tasks: true
    interrupts: true
```

`tasks: true` also checks every task; make the report with `--report-tasks`.
`interrupts: true` also checks interrupt handlers and the main stack.
`calls` lists targets of function pointers for both, one `caller->callee` per line.
`mcu: STM32F407VG` also checks that the firmware fits.

Failures appear as annotations, next to the code if the firmware has lines, and in the job
summary.

If the ELF and report travel between jobs, run
`stackcheck stamp firmware.elf report.json --output report.stamp` right after
Puncover, then verify with `--stamp report.stamp`.

## What a pass does not mean

A pass is not a safe stack size. Function pointers, interrupts, recursion and
assembly can all use more stack than any of these files show. `tasks` counts what
an interrupt saves on the task's stack; `interrupts` counts the separate stack that
Cortex-M interrupt handlers run on. That check does not see a
vector table that is filled in while the firmware runs. Both count only the targets of
function pointers that they find. If the compiler copied `xTaskCreate` into its caller, as
happens at `-O3`, you get `UNRESOLVED_TASK`. Tasks created by renamed kernel functions
are not found, so compare the list with your source once.

Supported: linked, unstripped, 32-bit little-endian ARM ELF files and C code.
Call decoding covers Thumb code, which is all Cortex-M runs. C++ functions
are reported as `UNVERIFIED_NAME` unless the report comes from puncover-rs.
`tasks` and `interrupts` need Cortex-M firmware.

## Development

On Windows, one script runs every check, and installs Puncover into `.tools`
the first time:

```text
powershell -ExecutionPolicy Bypass -File tools\check.ps1
```

The separate commands are:

```text
cargo test
cargo test --test external -- --ignored
cargo run --example generate
```

The second command compiles the examples with real tools and checks public
firmware. It needs ARM GCC, Puncover 0.8.0 and internet access; see
[examples/generate.rs](examples/generate.rs) for the two settings. The third
rebuilds the included examples.

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md).

MIT licensed. puncover-rs is based on Puncover by Heiko Behrens; see
[THIRD-PARTY.md](THIRD-PARTY.md).
