# Roadmap

| Version | Scope | State |
|---|---|---|
| v0.1 | Inspect, verify, budgets, JSON | done |
| v0.2 | GitHub Action, CI, regression tests, packaging | done, except one CI job (below); not published |
| v0.3 | Build comparison, stale report detection | done |
| v0.4 | Source file and address in results | done for `static` functions |
| v0.4 | Choose one function by file, such as `sensor.c:process` | done |
| v0.5 | puncover-rs: Puncover in Rust, same results, known mistakes fixed | done |
| v0.5 | Stack size of library functions, from machine code | done for ARM |
| v0.5 | C++ names | done for reports from puncover-rs |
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
| later | Other architectures in StackCheck | only if users ask |
| v1.0 | Stable output, real users | |

## Build list

Ranked by how often people report the problem and how surely the firmware shows it. Each
needs only ARM GCC to test.

| | Problem | Seen in the firmware as |
|---|---|---|
| 1 | Two tasks use newlib's heap, which has no lock | `__malloc_lock` does nothing ([example](https://forums.freertos.org/t/6687)) |
| 2 | The `.bin` file is enormous | A section with contents, stored far from the flash |
| 3 | Unclear why a library function is linked | "Archive member included" in the map file; only the first reason is there |
| 4 | Wrong start: vector table, first stack address, FPU, constructors | Vector table and reset code |
| 5 | A loop waits for a flag that it reads once, because `volatile` is missing | Load, branch to itself; only if an interrupt or another task writes it |
| 6 | Results name a function, but not the line | `src/lines.rs` finds the line; still to be added to every result, SARIF and editors |
| 7 | Unclear where flash and RAM went | Tree of folders whose sum is that of the linker, with a row for the rest |
| 8 | Recursion cannot be counted | `--recursion FUNCTION=N`, given by the user |
| 9 | A FreeRTOS task returns | End of the task function |
| 10 | A dump of the stack is hard to read | Return addresses, looked up in the firmware |
| 11 | `malloc` grows into the main stack | `_sbrk` without a limit |
| 12 | `printf` prints nothing for `%f` | The format, and newlib-nano without `_printf_float` |
| 13 | Two DMA buffers share a cache line (Cortex-M7) | Their addresses |
| 14 | The web pages cannot be shared | A folder of HTML files |

Before 1.0: a declared public interface, a version number in the JSON output, stored examples
of it in the tests, a file with accepted results and reasons.

For the agent: findings that point to the line that must change, and a set of firmware
projects with a known answer to measure how well an agent does.

Needs a board, a simulator or a download, so it is not on the list: comparing calculated with
measured stacks, and trying the MCP server with real AI clients.

## The web pages

Meant to look like a datasheet, not a dashboard: exact numbers aligned to the right, thin
rules, no score and no gauge. Taken from tools that embedded developers know:

- [Ozone](https://www.segger.com/downloads/jlink/UM08025): totals marked as a lower bound
- [idf.py size](https://docs.espressif.com/projects/esp-idf/en/latest/esp32/api-guides/tools/idf-size.html):
  used, free and total for each memory
- [elfvis](https://merck.substack.com/p/elfvis-binary-size-treemap-viewer): sections at their true address
- [SystemView](https://doc.segger.com/UM08027_SystemView.html): interrupts above tasks, by priority

Rules: a result has a sign and a word, not only a colour. What could not be checked is said
next to the result. No scripts and nothing from the internet. The five colours for memory
were checked for people who cannot tell some colours apart, light and dark.

## Known problem

The `real-toolchain` job failed on GitHub's Linux machine. The test expected
Puncover to miss the optimised copy in `dropped-callee`, but there it reported
more than the budget, so it probably found it. That depends on the compiler, and
the test now accepts both correct answers. Not confirmed: it has not run there
since. `tests/cli.rs` checks the missed copy with a stored build.

## Added beyond the original guide

- `.su` cross-checks: `AMBIGUOUS_FRAME`, `UNBOUNDED_FRAME`, `STALE_REPORT`.
- Independent call decoding: `UNDERREPORTED`.
- Collisions caused by compiler suffixes.
- Notes for function-pointer calls and recursion; `--strict` fails on them.
- `tools/check.ps1`, which runs every check locally.
- `stamp`, Markdown and GitHub output.

## Ideas

1. Run the task example in a simulator (QEMU or Renode) and compare the measured
   stack with the calculated one.
2. Report the three findings to Puncover with the example projects. A fix there
   helps more people than a separate tool.
3. Read global functions' source files from debug information.
4. A Zephyr sample that runs puncover-rs and StackCheck from `west build`.
5. RISC-V: test puncover-rs on real firmware, then add it to StackCheck.
