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
| later | Other architectures in StackCheck | only if users ask |
| v1.0 | Stable output, real users | |

## Known problem

The `real-toolchain` job fails on GitHub's Linux machine and passes on Windows.
The cause is not known; the job log has the error.

## Added beyond the original guide

- `.su` cross-checks: `AMBIGUOUS_FRAME`, `UNBOUNDED_FRAME`, `STALE_REPORT`.
- Independent call decoding: `UNDERREPORTED`.
- Collisions caused by compiler suffixes.
- Notes for function-pointer calls and recursion; `--strict` fails on them.
- `tools/check.ps1`, which runs every check locally.
- `stamp`, Markdown and GitHub output.

## Ideas

1. Report the three findings to Puncover with the example projects. A fix there
   helps more people than a separate tool.
2. Count the up to 16 B that `.su` files leave out for functions with variable
   arguments (docs/PUNCOVER-RS.md, "Library functions").
3. Read global functions' source files from debug information.
4. A Zephyr sample that runs puncover-rs and StackCheck from `west build`.
5. RISC-V: test puncover-rs on real firmware, then add it to StackCheck.
