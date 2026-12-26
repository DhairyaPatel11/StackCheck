# Save memory, also with an AI agent

## Use less memory

```text
stackcheck advise firmware.elf --su-dir build
```

lists where the firmware could use less, largest first: task stacks that are larger
than needed, tables that could be `const`, large buffers and stack frames, unused and
identical functions, `double` arithmetic, printf, and missing compiler options. It
runs offline and needs no GCC tools. It also says what it could not check and what it left
out. The web pages show the same under **Save memory**.

These are leads. Whether a change is right depends on the source, and that is a job
for you or an AI agent. In [Claude Code](https://claude.com/claude-code), the skill
`/optimize-memory` reads the code behind each lead, proposes changes, and measures
again after each one that you accept. Copy `.claude/skills/optimize-memory` into your
project to use it there. For other agents, the page **Save memory** has a text to paste. The
agent sends the code it reads to its provider; StackCheck itself sends nothing.

A smaller number is easy to get by leaving something out. So the skill keeps a copy of the
old build, and only counts what this command calls `SAVED`:

```text
stackcheck compare old-build build --for-savings
```

It says `REVIEW` if a function, variable or task is gone, or a check became worse, and
`NOT_COMPARABLE` for a different program. Name what you removed on purpose with
`--expect-removed`. Whether the firmware still does the same is for your own tests.

[examples/agent](../examples/agent/README.md) has small projects with known faults, to try an agent
before you trust it with your own.

### Direct access for AI agents

`stackcheck mcp --root .` offers `check`, `advise`, `compare`, `function`, `crash` and `explain` over
the Model Context Protocol. It reads only below that folder and changes nothing. For Claude
Code, put this into `.mcp.json` in your project:

```json
{ "mcpServers": { "stackcheck": { "command": "stackcheck", "args": ["mcp", "--root", "."] } } }
```

It was tested with both current versions of the protocol by sending it messages, not yet
with an AI client. `stackcheck explain STACK_TOO_SMALL` says what a result means, what to do,
and what it does not prove, for people and agents.
