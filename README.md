# StackCheck

[![CI](https://github.com/DhairyaPatel11/StackCheck/actions/workflows/ci.yml/badge.svg)](https://github.com/DhairyaPatel11/StackCheck/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**Finds the faults in ARM firmware that the compiler accepts: stacks that are too small, unsafe
interrupts, buffers that the DMA cannot reach.**

It reads only the compiled firmware. You need no board, no changes in your project, and no
list of tasks. It is one offline program without dependencies.

![The overview page: ten problems found, how much flash and RAM is used, and the tightest stacks](docs/images/overview.png)

**Contents:** [Install](#install) · [Try it](#try-it) · [Check your firmware](#check-your-firmware) ·
[What it finds](#what-it-finds) · [In the browser](#see-it-in-the-browser) · [More](#more) ·
[Limits](#what-a-pass-does-not-mean) · [Development](#development)

## Install

You need [Rust](https://rustup.rs) 1.80 or newer, and git:

```text
git clone https://github.com/DhairyaPatel11/StackCheck
cd StackCheck
cargo install --locked --path .
```

This installs two programs, `stackcheck` and `puncover-rs`. `cargo uninstall stackcheck` removes
both. It is developed and tested on Windows; the tests also run on Linux in CI.

## Try it

The example firmware is included, so no compiler is needed:

```text
stackcheck check examples/build/interrupts/firmware.elf
stackcheck ui examples/build/interrupts/firmware.elf
```

The first prints the results. The second opens them as web pages. `examples/build` has more.

## Check your firmware

```text
stackcheck check build --mcu STM32F407VG
```

finds all firmware in the folder and runs every check on it: tasks, interrupts, the main
stack, DMA buffers, the heap, the start and memory. It needs no report, no Puncover and no GCC.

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
something could not be checked. `stackcheck explain STACK_TOO_SMALL` says what a
result means and what to do. If a result is all right in your firmware,
[accept it](docs/CHECKS.md#results-that-you-accept) with a reason.

## What it finds

| Question | Command |
|---|---|
| Is the stack of each FreeRTOS or Zephyr task large enough? | [`tasks`](docs/CHECKS.md#check-every-task) |
| Do interrupts call what they must not, hang a loop, or freeze after a lost byte? Is the main stack large enough? | [`interrupts`](docs/CHECKS.md#check-the-interrupts) |
| Can the DMA reach its buffers, and does the data cache get in the way? | [`dma`](docs/CHECKS.md#check-the-dma-buffers) |
| Is FreeRTOS's heap large enough? | [`heap`](docs/CHECKS.md#is-freertoss-heap-large-enough) |
| Does it start without a debugger? | [`startup`](docs/CHECKS.md#find-what-keeps-the-firmware-from-starting) |
| Does it fit on this microcontroller (`--mcu`)? | [`memory`](docs/CHECKS.md#does-it-fit-on-this-microcontroller) |

`check` answers all of these at once. These help with the rest:

| Question | Command |
|---|---|
| Where did it crash, and why? | [`crash`](docs/CHECKS.md#explain-a-crash) |
| What did this change cost, and is there a new problem? | [`compare`](docs/CHECKS.md#see-what-a-change-cost) |
| Which functions need the most stack? | [`deepest`](docs/CHECKS.md#find-the-functions-that-need-the-most-stack) |
| Where does this function pointer lead? | [`pointers`](docs/CHECKS.md#follow-function-pointers) |
| Where did the flash and RAM go? | [`sizes`](docs/CHECKS.md#where-did-the-memory-go) |
| Why is this function in my firmware? | [`why`](docs/CHECKS.md#why-is-this-in-my-firmware) |
| It is too big to link: what takes the space? | [`map`](docs/CHECKS.md#when-the-firmware-is-too-big-to-link) |
| Where can I save memory? | [`advise`](docs/AGENTS.md) |
| Can I trust this Puncover report? | [`verify`](docs/REPORTS.md) |

## See it in the browser

```text
stackcheck ui build --mcu STM32F411CE
```

opens the same results as web pages on your own computer: the problems first, how much flash
and RAM is left, the tightest stacks, every section at its true address, interrupts in the
order of their priority, and the size and calls of every function. The search finds names,
files and addresses. The pages follow the light or dark setting of your system, need no
internet connection and run no scripts. They are read again when you build again.

![The interrupts page: each handler with its priority, its stack and what is wrong with it](docs/images/interrupts.png)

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

## More

- [The checks in detail](docs/CHECKS.md), with a table of all results
- [In CI and editors](docs/CI.md): GitHub, GitLab, VS Code, scripts
- [With an AI agent](docs/AGENTS.md)
- [puncover-rs](docs/PUNCOVER-RS.md): this project also contains
  [Puncover](https://github.com/HBehrens/puncover) in Rust, with the same pages and reports
- [What was tested, and how sure each check is](docs/FINDINGS.md)
- [What scripts can rely on](docs/INTERFACE.md), and [what is next](docs/ROADMAP.md)

## What a pass does not mean

A pass is not a safe stack size, and nothing ran on a board. Function pointers, recursion and
assembly can use more stack than the machine code shows; the notes say where.
[The limits in full](docs/CHECKS.md#what-a-pass-does-not-mean).

Supported: linked, unstripped, 32-bit little-endian ARM ELF files, with Cortex-M firmware for
the checks of tasks and interrupts.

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

See [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md) and the
[changes](CHANGELOG.md).

## License

[MIT](LICENSE). puncover-rs is based on Puncover by Heiko Behrens; see
[THIRD-PARTY.md](THIRD-PARTY.md).
