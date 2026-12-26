# stackcheck-pages

Shows code size, static variables and stack use of ELF firmware as web pages, and writes
stack reports for `stackcheck verify`. It needs the `objdump`, `nm` and `c++filt` of your GCC
toolchain. It is a Rust port of third-party work, called "the original" here;
[THIRD-PARTY.md](../THIRD-PARTY.md) names it.

```text
stackcheck-pages firmware.elf --gcc-tools-base C:/arm/bin/arm-none-eabi- --build-dir build
```

This opens the pages in your browser and reloads the firmware when it changes.
Compile with `-g -fstack-usage`. `stackcheck-pages --help` lists every option.

## Same as the original

`--compat` repeats version 0.8.0 of the original, mistakes included. A script ran both
programs and compared every report entry and the visible content of the pages. The script
is not in this repository, because it needs the original.

| Firmware | Reports | Pages | Different | Original crashed on |
|---|---:|---:|---:|---:|
| FreeRTOS `-O0` | 193 | 225 | 0 | 5 |
| FreeRTOS `-O2` | 164 | 198 | 0 | 5 |
| FreeRTOS `-O2`, Linux path rules | 164 | 184 | 0 | 0 |
| C++ test | 36 | 61 | 0 | 0 |
| C++ test, Linux path rules | 36 | 56 | 0 | 0 |
| Nordic modem (every 5th function page) | 666 | 331 | 0 | 0 |

Known differences, on purpose:

- Pages that crash the original (files directly in the source folder) work.
- Pasted text on the "Analyze" page is escaped. The original inserts it as HTML,
  so a pasted snippet could run scripts.
- The page header, footer and time stamp differ.
- The pages refuse requests made under another website's name.

All runs were on Windows. "Linux path rules" means the original with its Linux
pattern, not a Linux computer. RISC-V support is untested on real firmware.

## Fixed

Without `--compat`:

| Problem in 0.8.0 | Now |
|---|---|
| Functions with one name overwrite each other in the report; link order decides which stays | Reports the largest, warns, and lists all. `file.c:name` selects one |
| `.su` files are matched by file name only, so `a/util.c` and `b/util.c` mix | Folders are compared |
| Optimised copies such as `work.constprop.0` get no stack size | They do |
| A callee without a known size disappears from the path | It stays, and `gaps` names it |
| Totals inside recursion depend on where the search starts | Each function of a cycle counts once, whatever the start |
| Function-pointer calls are not counted | Still not, but listed, also when a function ends in one (`bx r3`); `--add-dynamic-calls "caller->callee"` counts them |
| `.cc` and `.cxx` sources have no stack sizes | They do |
| Library functions such as `memcpy` have no size, because they come without `.su` files | Worked out from the machine code (below) |
| `.su` sizes leave out the argument registers that functions like `printf` save (up to 16 B) | Added from the machine code (below) |
| Files outside any folder are missing from the start page | Listed |
| On Windows, functions without line information are dropped | Kept |

The FreeRTOS `-O2` build, every function, checked with `stackcheck verify`:

| Report from | OK | Too low | Ambiguous | Unknown size |
|---|---:|---:|---:|---:|
| `--compat` | 100 | 44 | 2 | 14 |
| stackcheck-pages | 160 | 0 | 0 | 0 |

At `-O0`, all 189 functions are OK, against 150 with `--compat`.

## Library functions

A function without a `.su` line gets the deepest point its stack pointer can
reach on any path through its ARM or Thumb code. This is an upper limit, so it
can be too high but should not be too low. Reports mark it with
`"estimated": true`, pages say "(estimated)", and StackCheck adds a note.

The size stays unknown when the code does not settle it: a frame that depends on
a run-time value, a switch to another stack, or a jump table that cannot be read.
Unoptimised (`-O0`) functions usually stay unknown too. RISC-V is not covered.

Checked against GCC's own sizes, where both exist:

| Code | Compared | Equal | Higher | Lower |
|---|---:|---:|---:|---:|
| `examples/frames`, 30 builds: 6 processors, 5 optimisation levels | 444 | 414 | 30 | 0 |
| FreeRTOS `-O2` and `-O0` | 168 | 168 | 0 | 0 |

The 30 higher ones are functions with variable arguments, such as `printf`-style
functions. They save up to 16 B of arguments that GCC leaves out of `.su` files,
so there the estimate is right and the `.su` size is too low. stackcheck-pages uses
the larger number. Where it cannot follow the whole function, as in `-O0` code,
it adds what the first instructions save. The report keeps the compiler's number
as `su_size` and lists the functions under `corrected_stack`; pages show a blue
box. `--compat` leaves the sizes alone.

In three programs with much of the C library, 754 library functions got a size
and 13 did not.

## Tasks

`--report-tasks` adds the entry function of every FreeRTOS and Zephyr task to the
report, for `stackcheck tasks`. See [the checks in detail](CHECKS.md#check-every-task).

## Memory, interrupts, pointers and advice

The pages **Memory and chip**, **Interrupts**, **Function pointers** and **Save memory** do not exist in the original, and `--compat` hides them.
`--mcu NAME` chooses the microcontroller to start with. `--advise` prints the advice
instead of starting the web pages, and `--advise=json` prints it for programs.

## Pages as files

`--save-pages DIR` writes all pages to a new or empty folder. `index.html` opens without a
server. Links are relative, and names such as `pages/main-7a3c9606dd.html` stay the same in
every build. Left out is what needs a server: the search, **Explain a crash**, "Analyze text snippet",
and sorting, except on **Files and functions** and "All names". It does not work with `--compat`.

## Limits

- `gaps` in the report and the yellow boxes on a page say what a number leaves
  out. A total with gaps can be too low. Interrupts are never included.
- `--add-dynamic-calls` removes the function-pointer warning of the caller, so
  give every function it can call.
- Copies of a C++ template share one source line. All get the largest size.
- Reports have extra fields (`address`, `file`, `gaps`, `candidates`).

Median time for a report on this computer: Nordic 0.42 s against 3.14 s,
FreeRTOS 0.11 s against 2.78 s.
