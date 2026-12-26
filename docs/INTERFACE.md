# What scripts can rely on

From version 1.0 on, StackCheck follows [semantic versioning](https://semver.org/) for what is
on this page. Something listed here is only removed, renamed or given another meaning in a new
major version (2.0). New commands, options, results and JSON fields can come with every minor
version (1.1), so ignore what you do not know. Before 1.0, such changes are in the
[changelog](../CHANGELOG.md).

| Stable | |
| --- | --- |
| Commands and options | the lists below |
| Exit codes | the table below |
| Names of results | the list below, such as `STACK_TOO_SMALL` |
| JSON output | names, types and meaning of the fields; `schema_version` is the number of the format |
| Tools for AI agents | names and arguments of the tools of `stackcheck mcp` |
| GitHub action | the inputs in [action.yml](../action.yml) |

| Not stable | |
| --- | --- |
| Text, Markdown and web pages | for people; use `--json` in scripts |
| Texts inside the JSON, such as `message` | they get better; look at the name of the result |
| Order of results | |
| Numbers | a stack need can change when StackCheck reads more of the code |
| Which problems are found | a new version can find more, so a build that passed can fail |
| The Rust library | it is there for the programs and the tests |

So use a fixed version in a build that must not change by itself. After an update, entries of a
`--accept` file can stop matching, because they contain the text of a result. The result then
fails again until you look at it; nothing is accepted by mistake.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | no problem found, or the command only shows something |
| 1 | a problem was found, or more growth than allowed |
| 2 | wrong options, a file that cannot be read, or something that could not be checked |

<!-- exit codes -->
- Can end with 1: `check`, `verify`, `tasks`, `interrupts`, `dma`, `heap`, `startup`, `memory`, `map`, `compare`, `pointers`
- Never end with 1: `ui`, `inspect`, `deepest`, `sizes`, `why`, `crash`, `advise`, `explain`, `stamp`, `mcp`
<!-- end -->

If there are both problems and parts that could not be checked, the code is 1.

## Commands and options

Options with `=` take a value, as `--mcu NAME` or `--mcu=NAME`. `stackcheck --help` says what
they do.

<!-- commands -->
| Command | Options |
| --- | --- |
| `check` | `--accept=`, `--call=`, `--details`, `--format=`, `--json`, `--mcu=`, `--priority=`, `--priority-bits=`, `--recursion=`, `--skip=`, `--stack=`, `--strict`, `--su-dir=` |
| `verify` | `--format=`, `--json`, `--stamp=`, `--strict`, `--su-dir=`, `--tag=`, `--target=` |
| `tasks` | `--call=`, `--format=`, `--json`, `--recursion=`, `--skip=`, `--stamp=`, `--strict`, `--su-dir=`, `--tag=` |
| `interrupts` | `--call=`, `--format=`, `--json`, `--priority=`, `--priority-bits=`, `--recursion=`, `--skip=`, `--stack=`, `--strict`, `--su-dir=`, `--vectors=` |
| `dma` | `--format=`, `--json`, `--mcu=`, `--skip=` |
| `heap` | `--format=`, `--json`, `--skip=` |
| `startup` | `--call=`, `--format=`, `--json`, `--mcu=`, `--skip=` |
| `memory` | `--flash=`, `--format=`, `--json`, `--mcu=`, `--ram=` |
| `map` | `--details`, `--format=`, `--json` |
| `compare` | `--call=`, `--details`, `--elf=`, `--expect-removed=`, `--for-savings`, `--format=`, `--json`, `--max-flash-growth=`, `--max-growth=`, `--max-ram-growth=`, `--mcu=`, `--new-tag=`, `--old-tag=`, `--priority=`, `--priority-bits=`, `--recursion=`, `--skip=`, `--stack=`, `--strict`, `--su-dir=` |
| `pointers` | `--call=`, `--format=`, `--json`, `--recursion=`, `--strict`, `--su-dir=` |
| `ui` | `--accept=`, `--call=`, `--gcc-tools-base=`, `--mcu=`, `--no-open-browser`, `--port=`, `--priority=`, `--priority-bits=`, `--recursion=`, `--save-pages=`, `--skip=`, `--stack=`, `--strict`, `--su-dir=` |
| `inspect` | `--json` |
| `deepest` | `--call=`, `--format=`, `--json`, `--recursion=`, `--su-dir=`, `--top=` |
| `sizes` | `--all`, `--format=`, `--json` |
| `why` | `--format=`, `--json`, `--top=` |
| `crash` | `--json` |
| `advise` | `--json`, `--su-dir=` |
| `explain` | `--json` |
| `stamp` | `--output=` |
| `mcp` | `--root=` |
<!-- end -->

## Results

`stackcheck explain NAME` says what each one means, what to do and what it does not cover. For
each firmware, `check` also says `PASS`, `FAIL` or `NOT_CHECKED`.

<!-- results -->
Of checks:
`OK`,
`STACK_TOO_SMALL`,
`UNKNOWN_STACK`,
`UNRESOLVED_TASK`,
`HEAP_TOO_SMALL`,
`TASK_RETURNS`,
`HEAP_NOT_LOCKED`,
`HEAP_STUCK`,
`CACHE_NOT_HANDLED`,
`CACHE_LINE_SHARED`,
`FORMAT_NOT_SUPPORTED`,
`NOT_IN_FLASH`,
`BAD_VECTOR_TABLE`,
`BAD_STACK_START`,
`FPU_OFF`,
`CONSTRUCTORS_NOT_RUN`,
`NOT_FROM_ISR`,
`RISKY_IN_ISR`,
`MISSING_VOLATILE`,
`OVERRUN_NOT_CLEARED`,
`MISSING_HANDLER`,
`PRIORITY_TOO_HIGH`,
`UNKNOWN_PRIORITY`,
`SEMIHOSTING`,
`DMA_UNREACHABLE`,
`UNKNOWN_BUFFER`,
`MISSING_SYMBOL`,
`MISSING_REPORT`,
`WRONG_FUNCTION`,
`AMBIGUOUS`,
`UNVERIFIED_NAME`,
`STALE_REPORT`,
`UNKNOWN_FRAME`,
`UNBOUNDED_FRAME`,
`AMBIGUOUS_FRAME`,
`UNDERREPORTED`,
`UNBOUNDED`,
`OVER_BUDGET`,
`TOO_BIG`,
`RAM_SPLIT`,
`WRONG_CORE`,
`GREW`,
`REMOVED`,
`FITS`,
`KNOWN`,
`PARTLY`,
`OPEN`,
`SAVED`,
`NO_SAVING`,
`TRADED`,
`REVIEW`,
`NOT_COMPARABLE`,
`NOT_CHECKED`

Of `advise`:
`task-stack-too-small`,
`task-stack-too-large`,
`maybe-const`,
`large-buffer`,
`not-optimised`,
`no-function-sections`,
`double-arithmetic`,
`printf`,
`maybe-unused`,
`large-frame`,
`identical-code`
<!-- end -->

## Tools for AI agents

<!-- tools -->
| Tool | Needs | Can have |
| --- | --- | --- |
| `check` |  | `path`, `mcu`, `accept`, `details` |
| `advise` | `firmware` | `su_dir` |
| `compare` | `old`, `new` | `mcu`, `expect_removed` |
| `sizes` | `firmware` |  |
| `why` | `firmware` | `name` |
| `function` | `firmware`, `name` | `su_dir` |
| `crash` | `firmware`, `registers` |  |
| `explain` |  | `code` |
<!-- end -->
