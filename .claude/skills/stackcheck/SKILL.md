---
name: stackcheck
description: Check whether a Puncover stack report can be trusted for a firmware ELF, and explain the result. Use when asked to check stack usage, stack budgets or a Puncover report.
argument-hint: "[folder or firmware.elf] [report.json] [function...]"
---

Check the firmware named in: $ARGUMENTS

1. If no files were given, look for a `.elf`, a Puncover `.json` report and `.su`
   files, and say which you chose. For a HardFault or registers from a crash, run
   `stackcheck crash FIRMWARE.elf LOG.txt`, read the source at the place it names, and
   pass on its notes. If the log has no dump of the stack, `examples/crash/handler.c` prints
   one, which shows the calls. For a demo use `examples/build/name-collision`.
   If there is no report, or a whole folder was given, run `stackcheck check FOLDER`
   and go on with step 3. For a DMA transfer that never ends, run
   `stackcheck dma FIRMWARE.elf --mcu NAME`. For firmware that only runs with a debugger, run
   `stackcheck startup FIRMWARE.elf` (also for firmware that does not start at all). If a FreeRTOS task never starts, run
   `stackcheck heap FIRMWARE.elf`. If linking fails with "region ... overflowed", run
   `stackcheck map FOLDER`. For "what takes the space", run `stackcheck sizes FIRMWARE.elf`.
   For "why is this function in there", run `stackcheck why FIRMWARE.elf NAME`, and read the
   line where the user's own code starts the chain.
   For "what changed" or "why did it grow", run
   `stackcheck compare OLD_FOLDER NEW_FOLDER`. Add `--details` to see all notes.
2. Run `stackcheck verify ELF REPORT --su-dir DIR --target NAME ...`. Leave out
   `--su-dir` only if there are no `.su` files, and say the check was weaker.
   If `stackcheck` is not found, use `cargo run --release --` in this project.
   For a name shared by several files, use `--target file.c:name`.
   A result with `At FILE:LINE` (`file` and `line` in JSON) names where to look. Read that
   place before you suggest a change.
   If there is no report yet, make one with `puncover-rs ELF --build-dir DIR
   --generate-report --non-interactive --report-max-static-stack-usage NAME`.
   For RTOS firmware, also make the report with `--report-tasks` and run
   `stackcheck tasks ELF REPORT --su-dir DIR`. It finds the tasks itself. Never
   suggest `--skip` before the user has checked that task.
   For Cortex-M firmware, also run `stackcheck interrupts ELF --su-dir DIR`. For
   `UNKNOWN_PRIORITY`, find the priority in the source, tell the user where, and
   run again with `--priority HANDLER=LEVEL`.
   For recursion that is counted once, look in the source for what limits it. Tell the
   user why N is certain, then add `--recursion FUNCTION=N`. Never guess N.
   For `MISSING_VOLATILE`, open the line it names. If the loop waits, declare the
   variable `volatile`; if it stops on purpose, such as an assertion, say so instead. Then
   look at every other variable that interrupts share with a waiting loop: a wait in `main`, or
   one that GCC happened to compile right, is not reported.
   For `OVERRUN_NOT_CLEARED`, open the handler and look up the registers of that family in
   its reference manual before you change it.
3. Exit code 1 means a check failed; 2 means the input could not be read.
4. Explain each failure in plain words: which function, why the number cannot be
   trusted, and what to change. `stackcheck explain RESULT` has the meaning and the
   limits. For somebody who wants to look around, name `stackcheck ui FOLDER`.
   If function pointers may lead to more than was counted, run `stackcheck pointers
   ELF --su-dir DIR`. Find the targets of `PARTLY` and `OPEN` calls in the source, show
   the user where, and run the check again with `--call "CALLER->CALLEE"`.
   If the project has a list of accepted results, use it with `--accept FILE` and tell the
   user what it accepts. Never add an entry on your own to make the check pass: show the
   result, and let the user decide and give the reason.
5. Pass on any `Note:` lines: they name calls the report could not count.
6. Never call a pass a safe stack size. Function pointers are
   covered only as far as their targets were found, and nothing here ran on a board.
