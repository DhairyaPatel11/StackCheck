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
| later | Other architectures in StackCheck | only if users ask |
| v1.0 | Stable output, real users | |

## Build list

Ranked by how often people report the problem and how surely the firmware shows it.
Each needs only ARM GCC to test.

| | Problem | Seen in the firmware as |
|---|---|---|
| 1 | An enabled interrupt has no handler, often because `extern "C"` is missing in C++; FreeRTOS's own handlers are not installed | Vector table, interrupt enable registers |
| 2 | Semihosting is left in, so the firmware stops without a debugger | `bkpt 0xab` that can be reached |
| 3 | FreeRTOS's heap is too small for what is created | Size of `ucHeap`, arguments of the create functions |
| 4 | A crash is hard to explain | Register values from a fault, looked up in the firmware |
| 5 | Unclear where flash and RAM went | Map file or symbols, as a tree whose sum is exact |
| 6 | Tasks share newlib's heap without a lock | `__malloc_lock` does nothing |
| 7 | A FreeRTOS task returns | End of the task function |
| 8 | Unclear why a library function is linked | "Archive member included" in the map file |
| 9 | Recursion cannot be counted | `--recursion FUNCTION=N`, given by the user |
| 10 | The web pages cannot be shared | A folder of HTML files |
| 11 | Vector table address, FPU, constructors or RAM copies are wrong at startup | Reset code |
| 12 | Waiting inside a critical section; mutexes taken in opposite order | Order of calls; only possible, not certain |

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
