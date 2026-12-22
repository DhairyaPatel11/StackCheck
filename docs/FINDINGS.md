# Findings

Measured on 22 December 2026 with Arm GNU Toolchain 11.3.Rel1 and Puncover 0.8.0
on Windows. Cases 1 to 3 rebuild with `cargo run --example generate`.

## 1. Repeated names: link order changes the answer

`examples/name-collision`. Puncover builds its stack report as a dictionary keyed
by display name ([source](https://github.com/HBehrens/puncover/blob/0.8.0/puncover/collector.py#L731-L769)),
so the last function with a given name wins. Reversing two object files changes
`process` from 80 B to 240 B. Puncover's main branch at commit `971cbfd` gives the
same two numbers. No warning is printed.

## 2. Same file name in two folders: wrong size, unique name

`examples/same-file-name`. Puncover matches `.su` lines to functions by file name
without the folder. With `a/util.c` and `b/util.c`, one function receives the
other's size and the other receives none.

`a_task` is reported as 56 B. Its real path is 8 + 16 + 216 = 240 B. The name
`a_task` is unique, so an ambiguity check alone passes it. `--su-dir` catches it.

## 3. Optimised clones: callees vanish

`examples/dropped-callee`. At `-O2`, GCC may split or specialise a function into
`work.constprop.0` or `work.part.0`. Puncover fails to give these a size, treats
that as zero, and leaves them out of the deepest path. The report does not even
show `???`.

`a_task` is reported as 16 B; the path below it alone needs 208 B. StackCheck
finds this by decoding the calls in the machine code (`UNDERREPORTED`).

Puncover pull request [#159](https://github.com/HBehrens/puncover/pull/159)
proposes a fix for `.isra` and similar names. It was open when this was written
and has not been tested here.

## Real code: FreeRTOS kernel V11.1.0

Cortex-M4F port with a small two-task application. Every function was requested.

| Build | Checked | OK | Underreported | Ambiguous | Unknown |
|---|---:|---:|---:|---:|---:|
| `-O0` | 189 | 150 | 0 | 0 | 39 |
| `-O2` | 160 | 100 | 44 | 2 | 14 |

The unknown ones reach `memcpy` or `memset`, whose stack Puncover leaves out
without saying so.

All 44 involve a compiler clone. One was checked by hand in the disassembly:
`consumer -> xQueueReceive -> xTaskResumeAll -> xTaskIncrementTick.part.0` uses
16 + 48 + 40 + 36 = 140 B, and Puncover reports 112 B.

Puncover reads paths differently on Linux. Repeating the `-O2` build on Windows
with Puncover's Linux path rule gave 43 underreported functions instead of 44,
and the three example cases failed in the same way. No Linux machine was used.

This is one application and one compiler. It does not show how often a real
budget is affected.

## Saved arguments

GCC's `.su` size leaves out the argument registers that a function saves: those
of a variadic function, or of a structure that arrives partly in registers. In
`examples/frames` at `-O2` for Cortex-M4, `variadic` starts with
`push {r0, r1, r2, r3}` and `sub sp, #8`, which is 24 B; its `.su` line says 8.
Every number taken from `.su` files alone is too low by up to 16 B for each such
function.

Seven such functions and three ordinary ones were built at `-O0`, `-Os` and `-O2`
for Cortex-M0, Cortex-M4 and ARM7. puncover-rs corrected all seven in all nine
builds and left the others alone. No function in the two FreeRTOS builds needed it.

StackCheck counts what the first instructions of a Thumb function certainly push,
so it reports `UNDERREPORTED` for most of these in Puncover's reports. It misses
frames set through a register on Cortex-M0, and ARM code.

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
