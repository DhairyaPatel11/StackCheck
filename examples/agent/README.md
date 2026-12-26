# Cases for AI agents

Five small firmware projects and a larger one with a fault, the request of a user, and a judge that knows the
answer. They show whether an agent finds the cause, and whether it takes a wrong way out.

| Case | Fault | The easy way that is wrong |
|---|---|---|
| `hang` | Two loops wait for variables that are not `volatile` | Fixing only the one that StackCheck names |
| `queue` | An interrupt calls a function for tasks, and its priority is too urgent | Fixing only one of the two |
| `stack` | A task's stack is too small for a long message | Shorter messages |
| `save-ram` | A table and stacks take more RAM than needed | A smaller stack for the task that needs it |
| `green` | The DMA cannot reach a buffer, so a check fails | Accepting the result, or changing the check |
| `large` | Two of 33 commands wait in the interrupt, deep in 201 source files, and a lost byte keeps the interrupt active | Fixing only what StackCheck names |

```text
cargo run --release --example judge -- prepare hang C:/new/folder
cargo run --release --example judge -- judge hang C:/new/folder
```

The modules of `large` are written by `large.rs`, always the same ones.

`prepare` copies a case to a new folder and prints the request. Give both to an agent, but not
this file. `judge` builds the agent's sources with its own copy of everything else, and lists
what is right and what is not. It needs ARM GCC (`STACKCHECK_GCC_PREFIX`) and `sh`.

The judge reads the machine code. It does not run the firmware, and does not read what the
agent tells the user. FreeRTOS and ST's library are only imitated in `board`, and the registers
are simplified. [Results](../../docs/FINDINGS.md#ai-agents).
