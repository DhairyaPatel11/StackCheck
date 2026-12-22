# Changelog

## 0.1.0 (unreleased)

- `puncover-rs`: a Rust port of Puncover 0.8.0 with web pages and reports.
  `--compat` matches the original; the default fixes its known mistakes.
- puncover-rs works out stack sizes of library functions such as `memcpy` from
  their machine code.
- Argument registers that `.su` sizes leave out, as in `printf`-like functions, are
  added by puncover-rs, and `verify` finds them missing in other reports.
- `verify` uses the addresses in puncover-rs reports, also for C++.
- `verify` no longer passes a report entry whose name does not belong to its code,
  a duplicate that may need more stack, or a function that can reach a frame of
  variable or unknown size.
- `--strict` also finds jumps through a pointer (`bx r3`) and ARM-mode code.
- `inspect`, `verify`, `compare` and `stamp` commands.
- Text, JSON, Markdown and GitHub output.
- GitHub Action.
- `--target FILE:NAME` picks one of several functions with the same name.
- Notes for function-pointer calls and recursion, and `--strict` to fail on them.
