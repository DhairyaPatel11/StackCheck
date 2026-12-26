# Roadmap

| Version | Scope | State |
|---|---|---|
| v0.1 | Inspect, verify, budgets, JSON | done |
| v0.2 | GitHub Action, CI, regression tests, packaging | done, except one CI job (below); not published |
| v0.3 | Build comparison, stale report detection | done |
| v0.4 | Source file and address in results | done for `static` functions |
| v0.4 | Choose one function by file, such as `sensor.c:process` | done |
| v0.5 | stackcheck-pages: reports and web pages, known mistakes of older reports fixed | done |
| v0.5 | Stack size of library functions, from machine code | done for ARM |
| v0.5 | C++ names | done for reports from stackcheck-pages |
| v0.6 | Tasks and their stacks, found in the firmware | done for FreeRTOS and Zephyr on Cortex-M |
| v0.7 | Microcontroller check, memory advice and an AI skill | done |
| v0.8 | Interrupt handlers, their priorities, and the main stack | done for Cortex-M; not run on a board |
| v0.9 | Targets of function pointers, counted for tasks and interrupts | done; many stay open in large firmware |
| v0.10 | One command for a whole build folder, without a report | done |
| v0.11 | Compare two builds: flash, RAM, stacks, causes and new problems | done |
| v0.12 | Heap, `printf` and delays in interrupt handlers | done |
| v0.13 | What takes the space when linking fails | done |
| v0.14 | DMA buffers in memory that the DMA cannot reach (STM32) | done |
| v0.15 | Functions that need the most stack, with their calls | done |
| v0.16 | Interrupts without a handler | done for Cortex-M |
| v0.17 | Semihosting that was left in | done |
| v0.18 | Size of FreeRTOS's heap | done for heap_1, 2 and 4 |
| v0.19 | Web pages for all results; honest savings, advice and an MCP server for AI agents | done; not tried with an AI client |
| v0.20 | Explain a crash from its registers, with file and line | done; not tried with a crash on a chip |
| v0.21 | Two tasks that use an unlocked `malloc`; contents stored outside the flash | done |
| v0.22 | Startup code: vector table, stack start, FPU, constructors | done |
| v0.23 | File and line of each result; SARIF; output like GCC | done |
| v0.24 | Where all the flash and RAM went, as a tree | done |
| v0.25 | Why a function is in the firmware, and what goes with it | done |
| v0.26 | Loops that wait for an interrupt but read the variable once | done for interrupts, not for other tasks |
| v0.27 | Recursion with a limit that you give | done |
| v0.28 | FreeRTOS tasks that return | done |
| v0.29 | The calls in a dump of the stack | done |
| v0.30 | `malloc` without a right limit | done |
| v0.31 | Formats of `printf` and `scanf` that newlib-nano leaves out | done |
| v0.32 | DMA buffers and the data cache (STM32F7 and H7) | done |
| v0.33 | The web pages as a folder of files | done |
| v0.34 | A file with accepted results and their reasons | done |
| v0.35 | A version number for the JSON output, and its format in the tests | done |
| v0.36 | Cases with known answers for AI agents, and a judge | done |
| v0.37 | Waits that GCC made into an empty endless loop | done |
| v0.38 | A tree of the calls on the page of each function | done |
| v0.39 | A list of what scripts can rely on, compared with the program | done |
| v0.40 | Results in GitLab's merge requests, and a short README | done |
| v0.41 | A larger case for AI agents, tried twelve times | done, no advantage shown |
| v0.42 | Serial interrupts that never clear an overrun (STM32) | done |
| later | Other architectures in StackCheck | only if users ask |
| v1.0 | Stable output, real users | |

## Next

The list of problems that people report and that firmware shows is done; ideas are welcome.

Needs a board, a simulator or a download, so it is not on the list: comparing calculated with
measured stacks, and trying the MCP server with real AI clients.

## The web pages

Meant for someone who opens them for the first time: the answer first, then what to do, then
the numbers. Each page says in one sentence what it is for. Taken from advice on clear pages:

- [Error messages](https://www.nngroup.com/articles/error-message-guidelines/): say what is wrong
  in plain words, with the way to fix it. The code in capitals is a detail.
- [Showing less at first](https://www.nngroup.com/articles/progressive-disclosure/): the most
  important things are open, the rest is one click away.
- [Carbon's status indicators](https://carbondesignsystem.com/patterns/status-indicator-pattern/):
  a sign, a word and a colour, and a group shows its worst member

And from tools that embedded developers know:

- [Ozone](https://www.segger.com/downloads/jlink/UM08025): totals marked as a lower bound, and
  a call graph that shows recursion and function pointers
- [idf.py size](https://docs.espressif.com/projects/esp-idf/en/latest/esp32/api-guides/tools/idf-size.html):
  used, free and total for each memory
- [elfvis](https://merck.substack.com/p/elfvis-binary-size-treemap-viewer): sections at their true address
- [SystemView](https://doc.segger.com/UM08027_SystemView.html): interrupts above tasks, by priority

Rules: a result has a sign and a word, not only a colour. What could not be checked is said
next to the result. No scripts and nothing from the internet. The five colours for memory
were checked for people who cannot tell some colours apart, light and dark.

## Known problem

The `real-toolchain` job failed on GitHub's Linux machine. The test expected
the report to miss the optimised copy in `dropped-callee`, but there it had
more than the budget, so it probably found it. That depends on the compiler, and
the test now accepts both correct answers. Not confirmed: it has not run there
since. `tests/cli.rs` checks the missed copy with a stored build.

## Added beyond the first plan

- `.su` cross-checks: `AMBIGUOUS_FRAME`, `UNBOUNDED_FRAME`, `STALE_REPORT`.
- Independent call decoding: `UNDERREPORTED`.
- Collisions caused by compiler suffixes.
- Notes for function-pointer calls and recursion; `--strict` fails on them.
- `tools/check.ps1`, which runs every check locally.
- `stamp`, Markdown and GitHub output.

## Ideas

1. Run the task example in a simulator (QEMU or Renode) and compare the measured
   stack with the calculated one.
2. Read global functions' source files from debug information.
3. A Zephyr sample that runs stackcheck-pages and StackCheck from `west build`.
4. RISC-V: test stackcheck-pages on real firmware, then add it to StackCheck.
