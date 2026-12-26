# Contributing

Bug reports are most useful with the ELF, the report and the `.su` files, or a small
C program that shows the problem. A wrong `OK` is the most serious kind.

Before a pull request:

```text
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
```

On Windows, `tools\check.ps1` also runs a real ARM GCC and compares puncover-rs with
Puncover 0.8.0.

- Standard library only, and no `unsafe`.
- A new result needs a test that triggers it and one that does not.
- When a value is not certain, fail the check or say that it is unknown.
- [What scripts rely on](docs/INTERFACE.md) stays the same; a test compares it with the program.
- `--compat` must keep matching Puncover 0.8.0.
- Numbers in the documentation must be measured; say how.
