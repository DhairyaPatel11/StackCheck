# StackCheck

Two Rust programs: `stackcheck` finds faults in compiled ARM firmware
(and checks stack reports against it), and `stackcheck-pages` makes reports and web pages
(docs/PAGES.md).
Read README.md and docs/CHECKS.md for use, docs/FINDINGS.md for why each check exists, and
docs/ROADMAP.md for what is next.

## Commands

- `powershell -ExecutionPolicy Bypass -File tools\check.ps1` - everything below; `-Quick` skips outside tools
- `cargo test` - fast tests, no outside tools
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` - as in CI
- `cargo test --test external -- --ignored` - real ARM GCC and downloads.
  Set `STACKCHECK_GCC_PREFIX` if it is not on PATH.
- `cargo install --path .` - update the installed programs

## Layout

`elf.rs`, `json.rs`, `report.rs`, `su.rs` read files. `calls.rs` decodes Thumb calls.
`constants.rs` follows constants through machine code, `tasks.rs` uses it to find RTOS tasks, `interrupts.rs` to read priorities, and `pointers.rs` to find the targets of function pointers.
`mcu.rs` holds the microcontrollers and the memory check; `web/advice.rs` finds waste, `web/memory.rs` draws both pages.
`folder.rs` finds the firmware in a folder and runs all checks.
`names.rs` compares C++ names with symbols. `verify.rs` decides, `deepest.rs` ranks functions by stack, `dma.rs` checks DMA buffers, `map.rs` reads the linker's map file, `compare.rs` compares reports, `builds.rs` compares builds, `render.rs` prints, `cli.rs`
parses arguments. `examples/build` holds real compiler output; never edit it by hand.

`src/web` is the port: `tools.rs` runs GCC tools, `lines.rs` reads their
output, `collector.rs` and `stack.rs` build the model, `estimate.rs` sizes functions without `.su`, `html.rs`, `server.rs` and
`export.rs` show it, `save.rs` writes the pages as files. `graph.rs` finds cycles for both programs.

## Rules

- `--compat` must keep its results, mistakes included. Every fix is a branch on `Mode`.
- `src/web` is a port of third-party work. Keep THIRD-PARTY.md and `src/web/LICENSE-third-party.txt`:
  the license requires them. The name of that work belongs only there.
- Standard library only: no dependencies, no `unsafe`.
- Input files are untrusted. Bad input returns an error (exit 2), never a panic.
- `tasks` must never guess: a wrong stack size is worse than `UNRESOLVED_TASK`.
- `interrupts` must never guess a priority: say `UNKNOWN_PRIORITY`. The names in `examples/interrupts/firmware.c` say what each handler must get.
- `pointers` may say `KNOWN` only if no other target is possible. The names in `examples/pointers/firmware.c` say what each call must get.
- `check` must never pass if a file or a check could not be read, and never mix `.su` files of two builds.
- `accepted.rs`: an entry may only cover the result that was printed. When in doubt it is a problem.
- JSON fields are a promise: `tests/format.rs` fails if one changes. Raise `SCHEMA_VERSION` only if one is gone or means something else.
- Advice is a lead with a measured size. Never word it as certain, and check that good code is not listed.
- A microcontroller needs a source for its sizes in docs/FINDINGS.md.
- When in doubt, fail the check. A false pass is the worst bug this tool can have.
- `UNDERREPORTED` must stay a lower bound: count anything unknown as zero.
- An estimate must never be too low. If the code does not settle a size, return `None`.
- A new diagnostic needs a test that triggers it and one that does not.
- Do not claim more than docs/FINDINGS.md measured.
