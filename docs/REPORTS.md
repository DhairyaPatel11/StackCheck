# Check a Puncover report

[Puncover](https://github.com/HBehrens/puncover) estimates how much stack your ARM firmware
needs. `stackcheck verify` compares that report with the compiled firmware, and fails when a
number is ambiguous, incomplete, out of date or over budget. If you do not use reports,
`stackcheck check` is all you need.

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

[docs/FINDINGS.md](FINDINGS.md) covers this and two further cases where the
reported number is too low.

## Try it

The example builds are included, so no compiler is needed. The first command passes, the
second fails, and the third compares the two link orders:

```text
stackcheck verify examples/build/name-collision/normal.elf examples/build/name-collision/normal.json --target sensor_task
stackcheck verify examples/build/name-collision/normal.elf examples/build/name-collision/normal.json --target process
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
`interrupts` count the [pointer targets](CHECKS.md#follow-function-pointers) that they find. Add
`--strict` to fail on them instead. ARM-mode code, which StackCheck does not
decode, is treated the same way.

A reachable function without a known size, or with a variable amount of stack,
always fails the check, even when the reported path does not go through it.
