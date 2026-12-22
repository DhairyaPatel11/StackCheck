# puncover-rs

A Rust version of [Puncover](https://github.com/HBehrens/puncover) 0.8.0 by Heiko
Behrens: the same pages, the same options and the same report format, in one
program without Python. It still needs the `objdump`, `nm` and `c++filt` of your
GCC toolchain.

```text
puncover-rs firmware.elf --gcc-tools-base C:/arm/bin/arm-none-eabi- --build-dir build
```

This opens the pages in your browser and reloads the firmware when it changes.
Compile with `-g -fstack-usage`. `puncover-rs --help` lists every option.

## Same as the original

`--compat` repeats 0.8.0, mistakes included. `tools/parity.py` runs both programs
and compares every report entry and the visible content of the pages.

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
| Function-pointer calls are not counted | Still not, but listed; `--add-dynamic-calls "caller->callee"` counts them |
| `.cc` and `.cxx` sources have no stack sizes | They do |
| Files outside any folder are missing from the start page | Listed |
| On Windows, functions without line information are dropped | Kept |

The FreeRTOS `-O2` build, every function, checked with `stackcheck verify`:

| Report from | OK | Too low | Ambiguous | Unknown size |
|---|---:|---:|---:|---:|
| Puncover 0.8.0 | 113 | 44 | 2 | 1 |
| puncover-rs | 152 | 0 | 0 | 8 |

The 8 call `memcpy` or `memset` from the C library, which comes without `.su`
files. The original hid that.

## Limits

- `gaps` in the report and the yellow boxes on a page say what a number leaves
  out. A total with gaps can be too low. Interrupts are never included.
- `--add-dynamic-calls` removes the function-pointer warning of the caller, so
  give every function it can call.
- Copies of a C++ template share one source line. All get the largest size.
- Reports have extra fields (`address`, `file`, `gaps`, `candidates`).

Median time for a report on this computer: Nordic 0.42 s against 3.14 s,
FreeRTOS 0.11 s against 2.78 s.
