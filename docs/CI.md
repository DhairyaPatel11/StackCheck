# StackCheck in CI and editors

## GitHub Actions

To run every check on a build folder:

```yaml
- uses: DhairyaPatel11/StackCheck@main
  with:
    folder: build
    mcu: STM32F407VG
```

`mcu`, `su-dir` and `calls` are optional. With `baseline: old-build`, a folder with an
earlier build, only new problems fail, and `max-flash-growth` and `max-ram-growth` set
limits. To verify a stack report:

```yaml
- uses: DhairyaPatel11/StackCheck@main
  with:
    elf: build/firmware.elf
    report: report.json
    su-dir: build
    targets: |
      sensor_task
      telemetry_task:::512
    tasks: true
    interrupts: true
```

`tasks: true` also checks every task; make the report with `--report-tasks`.
`interrupts: true` also checks interrupt handlers and the main stack.
`calls` lists targets of function pointers for both, one `caller->callee` per line.
`mcu: STM32F407VG` also checks that the firmware fits.

Failures appear as annotations, next to the code if the firmware has lines, and in the job
summary.

If the ELF and report travel between jobs, run
`stackcheck stamp firmware.elf report.json --output report.stamp` right after
making the report, then verify with `--stamp report.stamp`.

## GitLab CI

`check` writes a [code quality report](https://docs.gitlab.com/ci/testing/code_quality/), so
the results that a merge request adds appear in it:

```yaml
stack-check:
  image: rust:1
  needs: [build]          # the job that keeps build/ as an artifact
  script:
    - cargo install --quiet --locked --git https://github.com/DhairyaPatel11/StackCheck
    - code=0
    - stackcheck check build --format gitlab > stackcheck.json || code=$?
    - stackcheck check build || true
    - exit $code
  artifacts:
    reports:
      codequality: stackcheck.json
```

The second `check` prints the same results into the log, for people. Written from GitLab's
documentation; it has not run on GitLab yet.

## Any other CI

StackCheck is one program, and its exit code stops the build:

```text
stackcheck check build --mcu STM32F407VG
```

In a project that still has old problems, keep an earlier build and let only new ones fail:

```text
stackcheck compare old-build build --max-flash-growth 1K
```

`stackcheck ui build --save-pages report` writes web pages to keep with the build.

## Go straight to the line

If the firmware was built with `-g`, each result names the file and line to look at, if they
are known: the call that is the problem, or the place where a task with a small stack is created.

```text
[NOT_FROM_ISR] TIM2_IRQHandler
  vTaskDelay may only be called from a task (TIM2_IRQHandler -> vTaskDelay). ...
  At src/app.c:50
```

```bash
stackcheck check build --format gcc      # src/app.c:50:1: error: ... as from GCC
stackcheck check build --format sarif    # for GitHub code scanning and SARIF viewers
stackcheck check build --format gitlab   # for merge requests on GitLab
```

In VS Code, a task with `"problemMatcher": "$gcc"` puts the first form into the list of
problems. Run it from the top folder of the project, so that the files are found.
[Details](FINDINGS.md#files-and-lines).

## In scripts

Exit codes: **0** passed, **1** validation failed, **2** invalid input.
Use `--json` in scripts, `--format markdown` for summaries. The JSON starts with
`"schema_version": 1`. The number goes up when a field is removed, renamed or gets another
meaning. New fields can come at any time, so ignore those that you do not know.
[What scripts can rely on](INTERFACE.md) lists all commands, options, results and exit codes.
