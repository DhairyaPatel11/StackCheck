# StackCheck

Rust command-line tool that checks Puncover stack reports against ARM firmware.
Read README.md for use, docs/FINDINGS.md for why each check exists, and
docs/ROADMAP.md for what is next.

## Commands

- `powershell -ExecutionPolicy Bypass -File tools\check.ps1` - everything below; `-Quick` skips outside tools
- `cargo test` - fast tests, no outside tools
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` - as in CI
- `cargo test --test external -- --ignored` - real ARM GCC, Puncover and downloads.
  Set `STACKCHECK_GCC_PREFIX` and `STACKCHECK_PUNCOVER` if they are not on PATH.
- `cargo install --path .` - update the installed `stackcheck`

## Layout

`elf.rs`, `json.rs`, `report.rs`, `su.rs` read files. `calls.rs` decodes Thumb calls.
`verify.rs` decides, `compare.rs` compares builds, `render.rs` prints, `cli.rs`
parses arguments. `examples/build` holds real compiler output; never edit it by hand.

## Rules

- Standard library only: no dependencies, no `unsafe`.
- Input files are untrusted. Bad input returns an error (exit 2), never a panic.
- When in doubt, fail the check. A false pass is the worst bug this tool can have.
- `UNDERREPORTED` must stay a lower bound: count anything unknown as zero.
- A new diagnostic needs a test that triggers it and one that does not.
- Do not claim more than docs/FINDINGS.md measured.
