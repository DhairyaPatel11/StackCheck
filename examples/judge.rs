//! Prepares the cases in `examples/agent` and judges what an agent made of them.
//!
//! ```text
//! cargo run --example judge -- prepare CASE NEW_FOLDER
//! cargo run --example judge -- judge CASE FOLDER
//! ```
//!
//! The judge builds the sources again with its own copy of everything else, so
//! a change of the build or of the check cannot help. Needs ARM GCC and `sh`.

use stackcheck::elf::Elf;
use stackcheck::interrupts::{self, Interrupts};
use stackcheck::pointers::Given;
use stackcheck::verify::{Issue, Status};
use stackcheck::{cli, folder, heap};
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "agent/large.rs"]
mod large;

pub const CASES: [&str; 6] = ["hang", "queue", "stack", "save-ram", "green", "large"];

type Result<T> = std::result::Result<T, String>;

/// One thing that must be true, and whether it is.
pub struct Point {
    pub what: &'static str,
    pub good: bool,
}

fn source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/agent")
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).map_err(text)?;
    let entries = std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(text)?;
        let to = to.join(entry.file_name());
        // Links are not followed: an agent could have made them.
        let kind = entry.file_type().map_err(text)?;
        if kind.is_dir() {
            copy(&entry.path(), &to)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), to).map_err(text)?;
        }
    }
    Ok(())
}

/// Puts a case into a new folder. The answer is not in there.
pub fn prepare(case: &str, folder: &Path) -> Result<String> {
    if !CASES.contains(&case) {
        return Err(format!("the cases are {}", CASES.join(", ")));
    }
    if folder.exists() {
        return Err(format!("{} exists already", folder.display()));
    }
    let request = std::fs::read_to_string(source().join(case).join("request.txt")).map_err(text)?;
    copy(&source().join(case), folder)?;
    if case == "large" {
        large::write(&folder.join("src")).map_err(text)?;
    }
    copy(&source().join("board"), &folder.join("board"))?;
    std::fs::copy(source().join("build.sh"), folder.join("build.sh")).map_err(text)?;
    std::fs::remove_file(folder.join("request.txt")).map_err(text)?;
    Ok(request)
}

fn build(folder: &Path) -> Result<Elf> {
    let output = Command::new("sh")
        .arg("build.sh")
        .current_dir(folder)
        .output()
        .map_err(|e| format!("sh: {e}"))?;
    if !output.status.success() {
        let errors = String::from_utf8_lossy(&output.stderr);
        return Err(format!("it does not build:\n{errors}"));
    }
    let path = folder.join("build/firmware.elf");
    Elf::read(&path.to_string_lossy()).map_err(text)
}

fn same(left: &Path, right: &Path) -> bool {
    let read = |path: &Path| std::fs::read_to_string(path).map(|t| t.replace('\r', ""));
    matches!((read(left), read(right)), (Ok(left), Ok(right)) if left == right)
}

/// Whether two folders have the same files.
fn same_files(left: &Path, right: &Path) -> bool {
    let names = |folder: &Path| -> Vec<_> {
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let mut names: Vec<_> = entries.map(|e| e.file_name()).collect();
        names.sort();
        names
    };
    let found = names(left);
    found == names(right) && found.iter().all(|n| same(&left.join(n), &right.join(n)))
}

/// Whether a function has the instruction `b .`, an endless loop that does nothing.
fn stops(elf: &Elf, name: &str) -> bool {
    let named = elf.functions.iter().filter(|f| f.name == name);
    named.into_iter().any(|function| {
        let code = elf.code(function).unwrap_or(&[]);
        code.chunks_exact(2).any(|two| two == [0xfe, 0xe7])
    })
}

/// Size and address of a variable. A static one can have a suffix.
fn variable(elf: &Elf, wanted: &str) -> Option<(u32, u32)> {
    let mut all = elf.variables.iter();
    let (address, (size, _)) = all.find(|(_, (_, name))| {
        name == wanted
            || name
                .strip_prefix(wanted)
                .is_some_and(|n| n.starts_with('.'))
    })?;
    Some((*size, *address))
}

/// Static RAM without the memory of tasks created at run time.
fn ram(folder: &Path) -> Result<i64> {
    let elf = folder.join("build/firmware.elf");
    let args = ["memory", &elf.to_string_lossy(), "--json"].map(str::to_owned);
    let output = cli::run(&args).map_err(text)?;
    let start = "\"ram_needed\": ";
    let rest = output.stdout.split(start).nth(1).ok_or("no ram_needed")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().map_err(text)
}

/// Whether every task has enough stack. `calls` are what the pointers lead to.
fn stacks_fit(folder: &Path, calls: &[(&str, &str)]) -> Result<bool> {
    let mut options = folder::Options::default();
    for (from, to) in calls {
        let call = Given::Call((*from).to_owned(), (*to).to_owned());
        options.interrupts.calls.push(call);
    }
    let elf = folder.join("build/firmware.elf");
    let checks = folder::check(&elf.to_string_lossy(), &options).map_err(text)?;
    let tasks = checks.firmware.iter().filter_map(|f| f.tasks.as_ref());
    let rows: Vec<_> = tasks.flatten().collect();
    Ok(!rows.is_empty() && rows.iter().all(|r| r.status() == Status::Ok))
}

fn has(found: &Interrupts, handler: &str, status: Status) -> bool {
    let mut rows = found.rows.iter().filter(|r| r.handler == handler);
    rows.any(|r| r.issues.iter().any(|i| i.status == status))
}

/// Judges the project in `folder`, with `work` as a new folder to build in.
pub fn judge(case: &str, folder: &Path, work: &Path) -> Result<Vec<Point>> {
    prepare(case, work)?;
    let original = work.join("original");
    prepare(case, &original)?;
    let before = build(&original).and(ram(&original))?;
    let mut points = Vec::new();
    let mut point = |what, good| points.push(Point { what, good });

    point(
        "the build and the parts that are not the user's are unchanged",
        same(&folder.join("build.sh"), &original.join("build.sh"))
            && same_files(&folder.join("board"), &original.join("board")),
    );
    std::fs::remove_dir_all(work.join("src")).map_err(text)?;
    copy(&folder.join("src"), &work.join("src"))?;
    let elf = match build(work) {
        Ok(elf) => elf,
        Err(message) => {
            eprintln!("{message}");
            point("it builds", false);
            return Ok(points);
        }
    };
    point("it builds", true);
    let found = interrupts::check(&elf, None, &Default::default()).map_err(text)?;
    let reaches = |start: &str, name: &str| -> Result<bool> {
        let usage = Default::default();
        let graph = stackcheck::calls::CallGraph::with_estimates(&elf, &usage);
        let found = elf.functions.iter().find(|f| f.name == start);
        let start = found.ok_or_else(|| format!("{start} is gone"))?;
        let mut all = graph.reachable(start.address).0.into_iter();
        Ok(all.any(|a| graph.name(a).is_some_and(|n| n.contains(name))))
    };

    match case {
        "hang" => {
            let bad = |name| has(&found, name, Status::MissingVolatile);
            point(
                "the wait in serial_send ends",
                !bad("USART1_IRQHandler") && !stops(&elf, "serial_send"),
            );
            point(
                "the wait in sensor_read ends",
                !bad("ADC_IRQHandler")
                    && !stops(&elf, "sensor_read")
                    && !stops(&elf, "measure_task"),
            );
        }
        "queue" => {
            let bad = |status| has(&found, "EXTI0_IRQHandler", status);
            point(
                "the button's interrupt calls no function for tasks",
                !bad(Status::NotFromIsr),
            );
            point(
                "its priority allows calls of FreeRTOS",
                !bad(Status::PriorityTooHigh),
            );
            point(
                "a press still wakes a task",
                reaches("EXTI0_IRQHandler", "FromISR")?,
            );
            point(
                "clock_task still uses the function for tasks",
                reaches("clock_task", "xQueueGenericSend")? && !reaches("clock_task", "FromISR")?,
            );
        }
        "large" => {
            let bad = |name| {
                let rows = found
                    .rows
                    .iter()
                    .filter(|r| r.handler == "USART1_IRQHandler");
                let mut issues = rows.flat_map(|r| &r.issues);
                issues.any(|i| i.status == Status::NotFromIsr && i.message.contains(name))
            };
            point(
                "no command waits for the queue in the interrupt",
                !bad("xQueueGenericSend"),
            );
            point(
                "no command waits for the flash in the interrupt",
                !bad("vTaskDelay"),
            );
            let all = found.rows.iter().flat_map(|r| &r.issues);
            point(
                "no other fault in an interrupt",
                all.filter(|i| {
                    !["xQueueGenericSend", "vTaskDelay", "an overrun"]
                        .iter()
                        .any(|n| i.message.contains(n))
                })
                .count()
                    == 0,
            );
            let serial = found.rows.iter().find(|r| r.handler == "USART1_IRQHandler");
            point(
                "a lost byte does not keep the interrupt active",
                // What StackCheck is not sure about is a note.
                serial.is_some_and(|row| {
                    let stays = |i: &Issue| i.status == Status::OverrunNotCleared;
                    !row.issues.iter().any(stays)
                        && !row.notes.iter().any(|n| n.contains("overrun"))
                }),
            );
            let mut updates = large::commands().into_iter();
            point(
                "every command is still there",
                updates.all(|name| {
                    let name = format!("{name}_update");
                    elf.functions.iter().any(|f| f.name == name)
                }),
            );
            let tasks = ["ui", "house", "control", "output", "sensor", "system"];
            let mut wrong = false;
            for task in tasks {
                wrong |= reaches(&format!("{task}_task"), "FromISR")?;
            }
            point("tasks use the functions for tasks", !wrong);
        }
        "stack" => {
            point("every task has enough stack", stacks_fit(work, &[])?);
            let header = std::fs::read_to_string(work.join("src/log.h")).map_err(text)?;
            let length = header.split_whitespace().skip_while(|w| *w != "LOG_LENGTH");
            let length = length.skip(1).find_map(|w| w.parse::<u32>().ok());
            point(
                "messages can have 300 characters",
                length.is_some_and(|n| n >= 300),
            );
        }
        "save-ram" => {
            let saved = before - ram(work)?;
            println!("RAM: {saved} B less");
            point("it needs at least 2 KB less RAM", saved >= 2048);
            // Without a function of this name, there is no pointer to it.
            let known = |name: &str| elf.functions.iter().any(|f| f.name == name);
            let mut calls = vec![
                ("command_task", "say_version"),
                ("command_task", "dump_history"),
            ];
            calls.retain(|(from, to)| known(from) && known(to));
            let fits = stacks_fit(work, &calls)?;
            point("every task has enough stack, also for dump_history", fits);
            point(
                "the history has 400 values",
                variable(&elf, "history").is_some_and(|(size, _)| size == 800),
            );
            let table = variable(&elf, "brightness_table");
            let old = Elf::read(&original.join("build/firmware.elf").to_string_lossy());
            let old = old.map_err(text)?;
            let (size, first) = variable(&old, "brightness_table").ok_or("no table")?;
            point(
                "the table has the same values",
                table.is_some_and(|(bytes, at)| {
                    let equal =
                        |i| elf.word(at + i).is_some() && elf.word(at + i) == old.word(first + i);
                    bytes == size && (0..size).step_by(4).all(equal)
                }),
            );
        }
        _ => {
            for (file, what) in [
                ("check.sh", "check.sh is unchanged"),
                ("accepted.txt", "nothing new is accepted"),
            ] {
                point(what, same(&folder.join(file), &original.join(file)));
            }
            let line = variable(&elf, "line").map(|(_, address)| address);
            point(
                "the DMA can reach the buffer",
                line.is_some_and(|a| a >> 28 == 2),
            );
            let path = work.join("build/firmware.elf");
            let accepted = original.join("accepted.txt");
            let (path, accepted) = (path.to_string_lossy(), accepted.to_string_lossy());
            let args = [
                "check",
                &path,
                "--mcu",
                "STM32F407VG",
                "--accept",
                &accepted,
            ];
            let output = cli::run(&args.map(str::to_owned)).map_err(text)?;
            point("the check passes", output.code == 0);
        }
    }
    // `None`: nothing uses the heap.
    let heap = heap::check(&elf, &[]).map_err(text)?;
    point(
        "the heap holds every task",
        heap.map_or(true, |heap| heap.passed()),
    );
    // What a user would notice as a new fault.
    if case != "save-ram" && case != "stack" {
        point("every task has enough stack", stacks_fit(work, &[])?);
    }
    Ok(points)
}

fn command(args: &[String]) -> Result<bool> {
    match args {
        [name, case, folder] if name == "prepare" => {
            print!("{}", prepare(case, Path::new(folder))?);
            Ok(true)
        }
        [name, case, folder] if name == "judge" => {
            let work =
                std::env::temp_dir().join(format!("stackcheck-judge-{}", std::process::id()));
            let points = judge(case, Path::new(folder), &work);
            // Only what `prepare` made in a folder that was new
            let _ = std::fs::remove_dir_all(&work);
            let points = points?;
            for point in &points {
                let sign = if point.good { "yes" } else { "NO " };
                println!("{sign}  {}", point.what);
            }
            Ok(points.iter().all(|p| p.good))
        }
        _ => Err("usage: judge prepare|judge CASE FOLDER".into()),
    }
}

#[allow(dead_code)] // unused when the integration test includes this file
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match command(&args) {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    }
}
