//! Command-line interface. Arguments in, text and exit code out.

use crate::accepted::Accepted;
use crate::elf::Elf;
use crate::json::document;
use crate::places::Places;
use crate::puncover::{self, advice, collector::Collector};
use crate::render::{self, Format};
use crate::report::Report;
use crate::su::StackUsage;
use crate::verify::{Status, Target};
use crate::{
    builds, compare, crash, deepest, digest, dma, err, explain, folder, heap, interrupts, map, mcp,
    mcu, pointers, savings, sizes, startup, tasks, verify, why::Why, Error, Result,
};

const HELP: &str = "\
StackCheck - can you trust this stack report?

USAGE
  stackcheck check [FOLDER] [options]
      Find all firmware in a build folder and run every check on it: tasks,
      interrupts, the main stack, DMA buffers, semihosting and memory. Needs no report.
      GCC's .su files are used if they are there, which is more exact. FOLDER can also be one
      firmware file; without it, the current folder is checked.
      --mcu NAME               also check that it fits on this chip or board
      --details                show the full results, not only the problems
      --su-dir DIR             use these .su files for all firmware
      --accept FILE            results that you accept, as printed here, each with a
                               line \"Reason: ...\"; they are listed, but do not fail
      --strict, --skip, --call, --recursion, --stack, --priority,
      --priority-bits          as for the single checks below

  stackcheck ui [FOLDER | FIRMWARE.elf] [options of check]
      Show the results of check as web pages on this computer, with a map of the
      memory, all stacks, and the size of every function.
      --port N, --no-open-browser
      --save-pages DIR         write the pages to a new folder instead, to send to
                               someone; they open without StackCheck
      --gcc-tools-base PREFIX  to also show instructions, such as
                               C:/arm/bin/arm-none-eabi- (default: from PATH)
  stackcheck inspect FIRMWARE.elf [--json]
      List functions whose name does not identify one piece of code.

  stackcheck verify FIRMWARE.elf REPORT.json [options]
      Check a Puncover report against the firmware.
      --target [FILE:]NAME[:::BYTES]
                               function that must be present and valid;
                               repeatable. FILE picks one of several with the
                               same name, as in sensor.c:process. Without
                               --target, only entries already in the report
                               are checked.
      --su-dir DIR             also check against GCC .su files (recommended)
      --strict                 also fail on function-pointer calls and
                               recursion, which no report can bound
      --stamp FILE             fail if either file changed since `stamp`
      --tag TAG                report tag, if there are several

  stackcheck tasks FIRMWARE.elf [REPORT.json] [options]
      Find every FreeRTOS and Zephyr task in the firmware, with the stack it
      was given, and check that the stack is large enough. Create the report
      with puncover-rs --report-tasks. Without a report, only lists the tasks.
      --su-dir, --strict, --stamp, --tag   as for verify
      --skip FUNCTION          leave out tasks that FUNCTION creates;
                               repeatable

  stackcheck interrupts FIRMWARE.elf [options]
      Check every interrupt handler: FreeRTOS functions that interrupts must
      not call, use of the heap, printf and delays, priorities that FreeRTOS
      cannot hold back, and whether the main stack is large enough when
      interrupts interrupt each other.
      --su-dir DIR             use GCC .su files (recommended); without them,
                               stack use is estimated from the machine code
      --stack SIZE             size of the main stack, such as 1024 or 2K
      --priority-bits N        how many priority bits the chip has
      --priority HANDLER=LEVEL if the priority cannot be read; repeatable
      --skip HANDLER           do not check which functions HANDLER calls;
                               repeatable
      --vectors 0xADDRESS      vector table, if there are several
      --strict                 also fail on function-pointer calls, recursion
                               and vector tables in RAM

  stackcheck deepest FIRMWARE.elf [options]
      List the functions that need the most stack together with everything
      they call, and their deepest calls.
      --top N                  how many functions to list; 20 without it
      --su-dir, --call, --recursion   as for pointers

  stackcheck pointers FIRMWARE.elf [options]
      Show which functions each call through a function pointer can reach.
      The checks of tasks and interrupts count these calls by themselves.
      --su-dir DIR             use GCC .su files for the stack sizes
      --call \"CALLER->CALLEE\" a target that you found in the source;
                               repeatable. Also for tasks and interrupts,
                               where CALLER then counts as fully known
      --recursion FUNCTION=N   FUNCTION calls itself, also through others, and
                               at most N of its calls are open at once. Also
                               for tasks and interrupts; repeatable
      --strict                 exit with 1 if any target is not certain

  stackcheck memory FIRMWARE.elf [options]
      Show how much flash and RAM the firmware needs, and which
      microcontrollers have that much.
      --mcu NAME               check this chip or board only, such as
                               STM32F407VG or 'Blue Pill'
      --flash SIZE --ram SIZE  check your own sizes, such as 512K and 96K

  stackcheck sizes FIRMWARE.elf [--all]
      Show where all the flash and RAM went: folders, files and names whose
      sum is what the firmware needs. Files need firmware built with -g.
      --all                    also what takes less than 1 percent

  stackcheck why FIRMWARE.elf [NAME]
      Why a function or variable is in the firmware: what uses it, up to the
      start of the program, and how much would go with each step.
      Without NAME: what keeps the most (--top N, default 20).

  stackcheck dma FIRMWARE.elf [options]
      Find the buffers that are given to a DMA controller, and check that it
      can reach them. For STM32 with ST's HAL or LL, or direct register use.
      --mcu NAME               which microcontroller; without it, an STM32F4,
                               F7 or H7 is recognised
      --skip FUNCTION          leave out the buffers that FUNCTION names;
                               repeatable

  stackcheck heap FIRMWARE.elf [options]
      Add up what FreeRTOS's heap has to hold: tasks, queues, timers and
      the project's own requests that are made for certain.
      --skip FUNCTION          do not count what this function asks for;
                               repeatable

  stackcheck startup FIRMWARE.elf [options]
      Find mistakes that keep the firmware from starting, or from starting
      without a debugger: semihosting, a wrong vector table or stack start,
      an FPU that is off, constructors that never run.
      --mcu NAME               also compare the stack with this chip's RAM
      --skip FUNCTION          its semihosting only runs with a debugger;
                               repeatable
      --call                   as for pointers

  stackcheck map [FILE.map | FOLDER] [--details]
      If the firmware is too big to be linked: how much is too much, what
      takes the space, and what could make it smaller. Reads the map file that
      the GNU linker writes with -Wl,-Map=firmware.map, also when it fails.

  stackcheck compare OLD NEW [options]
      Compare two build folders, or two .elf files: flash, RAM, the stack of
      every task, and which functions and variables changed. Fails if the new
      build has a problem that the old one did not have.
      --max-flash-growth SIZE  also fail if flash grows by more, such as 1K
      --max-ram-growth SIZE    the same for RAM
      --max-growth BYTES       the same for the stack need of any task
      --mcu NAME               also check that it still fits
      --for-savings            only say whether the new build really saves memory:
                               SAVED, NO_SAVING, TRADED, or REVIEW if functions
                               are gone or a check fails that did not fail before
      --expect-removed NAME    with --for-savings, this may be gone; repeatable,
                               and NAME* stands for all names that start so
      --details                show every change, not only the largest
      --strict, --skip, --call, --recursion, --stack, --priority,
      --priority-bits          as for check

  stackcheck compare OLD.json NEW.json [options]
      Show stack changes between two Puncover reports.
      --elf FIRMWARE.elf       also verify NEW against its firmware
      --su-dir DIR             with --elf, also check against .su files
      --strict                 with --elf, as for verify
      --max-growth BYTES       fail if any function grows by more
      --old-tag TAG, --new-tag TAG

  stackcheck crash FIRMWARE.elf LOG.txt [--json]
      Explain a crash: where it was, who called it, and what the fault registers
      mean. LOG.txt is what the fault handler printed; - reads it from the input.
      Or give the values as one argument:
      'pc=0x8001234 lr=0x8000f01 cfsr=0x8200 bfar=0x4'
      If LOG.txt also has a dump of the stack, with lines such as
      '20001fd0: 08000123 20000010', the calls that led to the crash are shown.

  stackcheck advise FIRMWARE.elf [--su-dir DIR] [--json]
      List places where the firmware could use less memory. These are leads:
      read the source first, then measure with compare --for-savings.

  stackcheck mcp [--root DIR]
      Let an AI agent use the checks, over the Model Context Protocol. It can
      only read files below DIR (default: the current folder).

  stackcheck explain [RESULT] [--json]
      What a result such as STACK_TOO_SMALL means and what to do about it.
      Without RESULT, lists all.

  stackcheck stamp FIRMWARE.elf REPORT.json --output FILE
      Record which ELF and report belong together. Run it right after Puncover.

OUTPUT (all checks above except inspect, advise, mcp, explain and stamp)
  --format text|json|markdown|github    (--json is short for --format json)
  check also has --format sarif, for code scanning, and --format gcc, for the
  list of problems in an editor. Files and lines need firmware built with -g.

EXIT CODES
  0  checks passed    1  validation failed    2  invalid or unsupported input
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub stdout: String,
    pub code: u8,
}

struct Args {
    positional: Vec<String>,
    options: Vec<(String, String)>,
}

impl Args {
    /// `allowed` lists options that take a value; `flags` those that do not.
    fn parse(args: &[String], names: &[&str], allowed: &[&str], flags: &[&str]) -> Result<Self> {
        let mut parsed = Args {
            positional: Vec::new(),
            options: Vec::new(),
        };
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            if arg == "--" {
                parsed.positional.extend(rest.by_ref().cloned());
            } else if flags.contains(&arg.as_str()) {
                parsed.options.push((arg.clone(), String::new()));
            } else if arg.starts_with('-') && arg.len() > 1 {
                let (name, inline) = match arg.split_once('=') {
                    Some((name, value)) => (name, Some(value.to_owned())),
                    None => (arg.as_str(), None),
                };
                if !allowed.contains(&name) {
                    return err(format!("unknown option {name}; see stackcheck --help"));
                }
                let Some(value) = inline.or_else(|| rest.next().cloned()) else {
                    return err(format!("{name} needs a value"));
                };
                if ![
                    "--target",
                    "--skip",
                    "--priority",
                    "--call",
                    "--recursion",
                    "--expect-removed",
                ]
                .contains(&name)
                    && parsed.option(name).is_some()
                {
                    return err(format!("{name} was given twice"));
                }
                parsed.options.push((name.to_owned(), value));
            } else {
                parsed.positional.push(arg.clone());
            }
        }
        let needed = names.iter().filter(|n| !n.starts_with('[')).count();
        if !(needed..=names.len()).contains(&parsed.positional.len()) {
            return err(format!(
                "expected {}; see stackcheck --help",
                names.join(" ")
            ));
        }
        Ok(parsed)
    }

    fn option(&self, name: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn calls(&self) -> Result<Vec<pointers::Given>> {
        let given = self.options.iter().filter_map(|(name, value)| {
            Some(match name.as_str() {
                "--call" => pointers::parse(value),
                "--recursion" => pointers::parse_recursion(value),
                _ => return None,
            })
        });
        given.collect()
    }

    fn interrupts(&self) -> Result<interrupts::Options> {
        let all = |wanted: &'static str| {
            let given = self.options.iter().filter(move |(name, _)| name == wanted);
            given.map(|(_, value)| value.as_str())
        };
        let level = |text: &str| {
            let (name, level) = text.rsplit_once('=')?;
            Some((name.to_owned(), level.parse().ok()?))
        };
        let mut priorities = Vec::new();
        for text in all("--priority") {
            match level(text) {
                Some(pair) => priorities.push(pair),
                None => return err(format!("--priority needs HANDLER=LEVEL, not {text}")),
            }
        }
        let bits = self.option("--priority-bits").map(str::parse).transpose();
        Ok(interrupts::Options {
            vectors: self.option("--vectors").map(str::to_owned),
            stack: self.option("--stack").map(mcu::size).transpose()?,
            priority_bits: bits.map_err(|_| Error("--priority-bits needs a number".into()))?,
            priorities,
            skipped: all("--skip").map(str::to_owned).collect(),
            calls: self.calls()?,
            strict: self.option("--strict").is_some(),
        })
    }

    fn top(&self) -> Result<usize> {
        match self.option("--top").map(str::parse) {
            None => Ok(20),
            Some(Ok(number)) if number > 0 => Ok(number),
            _ => err("--top must be a number above 0"),
        }
    }

    fn format(&self) -> Result<Format> {
        let json = self.option("--json").is_some();
        match self.option("--format") {
            Some("json") => Ok(Format::Json),
            Some(_) if json => err("--json conflicts with --format"),
            None if json => Ok(Format::Json),
            None | Some("text") => Ok(Format::Text),
            Some("markdown") => Ok(Format::Markdown),
            Some("github") => Ok(Format::Github),
            Some(other) => err(format!("unknown format {other:?}")),
        }
    }

    fn usage(&self) -> Result<Option<StackUsage>> {
        self.option("--su-dir")
            .map(StackUsage::read_dir)
            .transpose()
    }
}

pub fn run(args: &[String]) -> Result<Outcome> {
    let ok = |stdout: String| Ok(Outcome { stdout, code: 0 });
    let Some((command, rest)) = args.split_first() else {
        return err(format!("no command given\n\n{HELP}"));
    };
    if args.iter().any(|a| a == "--help" || a == "-h") || command == "help" {
        return ok(HELP.into());
    }
    match command.as_str() {
        "--version" | "-V" => ok(format!("stackcheck {}\n", env!("CARGO_PKG_VERSION"))),
        "memory" => run_memory(rest),
        "sizes" => run_sizes(rest),
        "why" => run_why(rest),
        "dma" => run_dma(rest),
        "startup" => run_startup(rest),
        "heap" => run_heap(rest),
        "map" => run_map(rest),
        "advise" => run_advise(rest),
        "mcp" => run_mcp(rest),
        "ui" => run_ui(rest),
        "crash" => run_crash(rest),
        "explain" => run_explain(rest),
        "inspect" => {
            let args = Args::parse(rest, &["FIRMWARE.elf"], &[], &["--json"])?;
            let elf = Elf::read(&args.positional[0])?;
            ok(render::inspection(&elf, args.option("--json").is_some()))
        }
        "check" => run_check(rest),
        "verify" => run_verify(rest),
        "tasks" => run_tasks(rest),
        "interrupts" => run_interrupts(rest),
        "deepest" => run_deepest(rest),
        "pointers" => run_pointers(rest),
        "compare" => run_compare(rest),
        "stamp" => {
            let names = ["FIRMWARE.elf", "REPORT.json"];
            let args = Args::parse(rest, &names, &["--output"], &[])?;
            let Some(output) = args.option("--output") else {
                return err("stamp needs --output FILE");
            };
            let (elf, report) = (&args.positional[0], &args.positional[1]);
            Elf::read(elf)?;
            crate::json::parse(
                &std::fs::read(report).map_err(|e| Error(format!("cannot read {report}: {e}")))?,
            )
            .map_err(|e| Error(format!("{report}: {e}")))?;
            let stamp = digest::stamp(elf, report)?;
            // Never overwrite something that is not a stamp, such as the ELF.
            if std::fs::read_to_string(output).map_or_else(
                |e| e.kind() != std::io::ErrorKind::NotFound,
                |old| !old.contains("\"stackcheck_stamp\""),
            ) {
                return err(format!("{output} exists and is not a stamp file"));
            }
            std::fs::write(output, stamp)
                .map_err(|e| Error(format!("cannot write {output}: {e}")))?;
            ok(format!("Wrote {output}\n"))
        }
        other => err(format!("unknown command {other:?}; see stackcheck --help")),
    }
}

fn run_crash(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(rest, &["FIRMWARE.elf", "LOG.txt"], &[], &["--json"])?;
    let elf = Elf::read(&args.positional[0])?;
    let log = &args.positional[1];
    let text = if log == "-" {
        use std::io::Read;
        let mut data = Vec::new();
        let input = std::io::stdin().lock();
        let read = input.take(16 << 20).read_to_end(&mut data);
        read.map_err(|e| Error(format!("cannot read the text: {e}")))?;
        data
    } else if log.contains('=') && !std::path::Path::new(log).exists() {
        // The values themselves, as in "pc=0x8001234 lr=0x8000f01"
        log.clone().into_bytes()
    } else {
        std::fs::read(log).map_err(|e| Error(format!("cannot read {log}: {e}")))?
    };
    let registers = crash::parse(&plain_text(&text))?;
    let found = crash::explain(&elf, &registers)?;
    Ok(Outcome {
        stdout: render::crash(&found, args.option("--json").is_some()),
        code: 0,
    })
}

/// PowerShell writes UTF-16 with `>`.
fn plain_text(data: &[u8]) -> String {
    let wide = |order: fn([u8; 2]) -> u16| {
        let units = data[2..].chunks_exact(2).map(|b| order([b[0], b[1]]));
        String::from_utf16_lossy(&units.collect::<Vec<_>>())
    };
    match data {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        _ => String::from_utf8_lossy(data).into_owned(),
    }
}

fn run_ui(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(
        rest,
        &["[FOLDER]"],
        &[
            "--mcu",
            "--su-dir",
            "--stack",
            "--priority-bits",
            "--priority",
            "--skip",
            "--call",
            "--recursion",
            "--accept",
            "--port",
            "--save-pages",
            "--gcc-tools-base",
        ],
        &["--strict", "--no-open-browser"],
    )?;
    let port = args.option("--port").map(str::parse).transpose();
    let port = port.map_err(|_| Error("--port must be a number up to 65535".into()))?;
    let options = folder::Options {
        interrupts: args.interrupts()?,
        mcu: args.option("--mcu").map(mcu::find).transpose()?,
        su_dir: args.option("--su-dir").map(str::to_owned),
        accepted: args.option("--accept").map(Accepted::read).transpose()?,
    };
    let path = args.positional.first().map_or(".", String::as_str);
    let open = args.option("--no-open-browser").is_none();
    let tools = args.option("--gcc-tools-base");
    let save = args.option("--save-pages");
    let stdout = puncover::cli::show(path, &options, tools, port, open, save)?;
    Ok(Outcome { stdout, code: 0 })
}

fn run_check(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(
        rest,
        &["[FOLDER]"],
        &[
            "--mcu",
            "--su-dir",
            "--stack",
            "--priority-bits",
            "--priority",
            "--skip",
            "--call",
            "--recursion",
            "--accept",
            "--format",
        ],
        &["--json", "--strict", "--details"],
    )?;
    let other: Option<fn(&folder::Checks) -> String> = match args.option("--format") {
        Some("sarif") => Some(render::sarif),
        Some("gcc") => Some(render::gcc),
        _ => None,
    };
    if other.is_some() && args.option("--json").is_some() {
        return err("--json conflicts with --format");
    }
    let format = other.map_or_else(|| args.format(), |_| Ok(Format::Text))?;
    let options = folder::Options {
        interrupts: args.interrupts()?,
        mcu: args.option("--mcu").map(mcu::find).transpose()?,
        su_dir: args.option("--su-dir").map(str::to_owned),
        accepted: args.option("--accept").map(Accepted::read).transpose()?,
    };
    let path = args.positional.first().map_or(".", String::as_str);
    let checks = folder::check(path, &options)?;
    let details = args.option("--details").is_some();
    Ok(Outcome {
        stdout: match other {
            Some(write) => write(&checks),
            None => render::checks(&checks, details, format),
        },
        code: checks.exit_code(),
    })
}

fn run_verify(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(
        rest,
        &["FIRMWARE.elf", "REPORT.json"],
        &["--target", "--tag", "--su-dir", "--stamp", "--format"],
        &["--json", "--strict"],
    )?;
    let format = args.format()?;
    let targets = args
        .options
        .iter()
        .filter(|(name, _)| name == "--target")
        .map(|(_, value)| Target::parse(value))
        .collect::<Result<Vec<_>>>()?;
    let (elf_path, report_path) = (&args.positional[0], &args.positional[1]);
    let elf = Elf::read(elf_path)?;
    let report = Report::read(report_path, args.option("--tag"))?;
    let usage = args.usage()?;
    let notes = match args.option("--stamp") {
        Some(stamp) => digest::check_stamp(stamp, elf_path, report_path)?,
        None => Vec::new(),
    };
    let mut findings = verify::verify(
        &elf,
        &report,
        &targets,
        usage.as_ref(),
        args.option("--strict").is_some(),
    )?;
    let passed = notes.is_empty() && findings.iter().all(|f| f.status() == Status::Ok);
    Places::new(&elf, elf_path).findings(&mut findings);
    Ok(Outcome {
        stdout: render::findings(&findings, &notes, format),
        code: u8::from(!passed),
    })
}

fn run_tasks(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(
        rest,
        &["FIRMWARE.elf", "[REPORT.json]"],
        &[
            "--skip",
            "--call",
            "--recursion",
            "--tag",
            "--su-dir",
            "--stamp",
            "--format",
        ],
        &["--json", "--strict"],
    )?;
    let format = args.format()?;
    let elf_path = &args.positional[0];
    let report_path = args.positional.get(1);
    if report_path.is_none() {
        for name in [
            "--call",
            "--recursion",
            "--tag",
            "--su-dir",
            "--stamp",
            "--strict",
        ] {
            if args.option(name).is_some() {
                return err(format!("{name} needs a report"));
            }
        }
    }
    let skipped = args.options.iter().filter(|(name, _)| name == "--skip");
    let skipped: Vec<String> = skipped.map(|(_, value)| value.clone()).collect();
    let elf = Elf::read(elf_path)?;
    let found = tasks::find(&elf, &skipped)?;
    let report = report_path
        .map(|path| Report::read(path, args.option("--tag")))
        .transpose()?;
    let usage = args.usage()?;
    let notes = match (args.option("--stamp"), report_path) {
        (Some(stamp), Some(report)) => digest::check_stamp(stamp, elf_path, report)?,
        _ => Vec::new(),
    };
    let strict = args.option("--strict").is_some();
    let pointers = pointers::find(&elf, &args.calls()?)?;
    let (report_, usage) = (report.as_ref(), usage.as_ref());
    let mut rows = tasks::check(&elf, &found, report_, usage, &pointers, strict)?;
    let passed = notes.is_empty() && rows.iter().all(|r| r.status() == Status::Ok);
    Places::new(&elf, elf_path).tasks(&mut rows);
    Ok(Outcome {
        stdout: render::tasks(&rows, &notes, report.is_some(), format),
        code: u8::from(!passed && report.is_some()),
    })
}

fn run_interrupts(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(
        rest,
        &["FIRMWARE.elf"],
        &[
            "--su-dir",
            "--stack",
            "--priority-bits",
            "--priority",
            "--skip",
            "--call",
            "--recursion",
            "--vectors",
            "--format",
        ],
        &["--json", "--strict"],
    )?;
    let format = args.format()?;
    let options = args.interrupts()?;
    let elf = Elf::read(&args.positional[0])?;
    let mut found = interrupts::check(&elf, args.usage()?.as_ref(), &options)?;
    Places::new(&elf, &args.positional[0]).interrupts(&mut found);
    Ok(Outcome {
        stdout: render::interrupts(&found, format),
        code: u8::from(!found.passed()),
    })
}

fn run_deepest(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(
        rest,
        &["FIRMWARE.elf"],
        &["--su-dir", "--call", "--recursion", "--top", "--format"],
        &["--json"],
    )?;
    let format = args.format()?;
    let top = args.top()?;
    let elf = Elf::read(&args.positional[0])?;
    let usage = args.usage()?;
    let found = deepest::find(&elf, usage.as_ref(), &args.calls()?, top)?;
    Ok(Outcome {
        stdout: render::deepest(&found, format),
        code: 0,
    })
}

fn run_pointers(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(
        rest,
        &["FIRMWARE.elf"],
        &["--su-dir", "--call", "--recursion", "--format"],
        &["--json", "--strict"],
    )?;
    let format = args.format()?;
    let elf = Elf::read(&args.positional[0])?;
    let usage = args.usage()?;
    let found = pointers::list(&elf, usage.as_ref(), &args.calls()?)?;
    let strict = args.option("--strict").is_some();
    let open = found.calls.iter().any(|call| !call.complete);
    Ok(Outcome {
        stdout: render::pointers(&found, format),
        code: u8::from(strict && open),
    })
}

fn run_memory(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(
        rest,
        &["FIRMWARE.elf"],
        &["--mcu", "--flash", "--ram", "--format"],
        &["--json"],
    )?;
    let format = args.format()?;
    let sizes = (args.option("--flash"), args.option("--ram"));
    let chosen = match (args.option("--mcu"), sizes) {
        (Some(name), (None, None)) => Some(mcu::find(name)?),
        (None, (Some(flash), Some(ram))) => Some(mcu::custom(mcu::size(flash)?, mcu::size(ram)?)),
        (None, (None, None)) => None,
        (Some(_), _) => return err("--mcu cannot be combined with --flash and --ram"),
        _ => return err("--flash and --ram belong together"),
    };
    let elf = Elf::read(&args.positional[0])?;
    let need = mcu::need(&elf);
    let checked = chosen.is_some();
    let rows: Vec<render::MemoryRow> = chosen
        .map_or_else(mcu::all, |one| vec![one])
        .into_iter()
        .map(|mcu| {
            let (verdict, reasons) = mcu::check(&elf, &need, &mcu);
            (mcu, verdict, reasons)
        })
        .collect();
    let passed = rows.iter().all(|r| r.1 == mcu::Verdict::Fits);
    Ok(Outcome {
        stdout: render::memory(&need, &rows, checked, format),
        code: u8::from(checked && !passed),
    })
}

pub(crate) const NO_SUCH_NAME: &str = "no function or variable in the firmware has this name; it \
    may be part of another function (inlined), or not in the firmware at all";

fn run_sizes(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(rest, &["FIRMWARE.elf"], &["--format"], &["--json", "--all"])?;
    let format = args.format()?;
    let tree = sizes::tree(&Elf::read(&args.positional[0])?);
    Ok(Outcome {
        stdout: render::sizes(&tree, args.option("--all").is_some(), format),
        code: 0,
    })
}

fn run_why(rest: &[String]) -> Result<Outcome> {
    let options = ["--top", "--format"];
    let args = Args::parse(rest, &["FIRMWARE.elf", "[NAME]"], &options, &["--json"])?;
    let format = args.format()?;
    let elf = Elf::read(&args.positional[0])?;
    let why = Why::new(&elf)?;
    let stdout = match args.positional.get(1) {
        Some(name) => {
            let found = why.find(&elf, name);
            if found.is_empty() {
                return err(NO_SUCH_NAME);
            }
            let reasons: Vec<_> = found.iter().map(|i| why.reason(&elf, *i)).collect();
            render::why(&why, &reasons, format)
        }
        None => render::keepers(&why, &why.largest(args.top()?), format),
    };
    Ok(Outcome { stdout, code: 0 })
}

fn run_dma(rest: &[String]) -> Result<Outcome> {
    let names = ["--mcu", "--skip", "--format"];
    let args = Args::parse(rest, &["FIRMWARE.elf"], &names, &["--json"])?;
    let format = args.format()?;
    let elf = Elf::read(&args.positional[0])?;
    let skipped = args.options.iter().filter(|(name, _)| name == "--skip");
    let skipped: Vec<String> = skipped.map(|(_, value)| value.clone()).collect();
    let mut found = dma::check(&elf, args.option("--mcu"), &skipped)?;
    let code = match (found.is_open(), found.passed()) {
        (true, _) => 2,
        (_, passed) => u8::from(!passed),
    };
    Places::new(&elf, &args.positional[0]).dma(&mut found);
    Ok(Outcome {
        stdout: render::dma(&found, format),
        code,
    })
}

fn run_heap(rest: &[String]) -> Result<Outcome> {
    let names = ["--skip", "--format"];
    let args = Args::parse(rest, &["FIRMWARE.elf"], &names, &["--json"])?;
    let format = args.format()?;
    let elf = Elf::read(&args.positional[0])?;
    let skipped = args.options.iter().filter(|(name, _)| name == "--skip");
    let skipped: Vec<String> = skipped.map(|(_, value)| value.clone()).collect();
    let Some(found) = heap::check(&elf, &skipped)? else {
        return err("no heap of FreeRTOS found (pvPortMalloc)");
    };
    Ok(Outcome {
        stdout: render::heap(&found, format),
        code: u8::from(!found.passed()),
    })
}

fn run_startup(rest: &[String]) -> Result<Outcome> {
    let names = ["--skip", "--call", "--format", "--mcu"];
    let args = Args::parse(rest, &["FIRMWARE.elf"], &names, &["--json"])?;
    let format = args.format()?;
    let elf = Elf::read(&args.positional[0])?;
    let skipped = args.options.iter().filter(|(name, _)| name == "--skip");
    let skipped: Vec<String> = skipped.map(|(_, value)| value.clone()).collect();
    let pointers = pointers::find(&elf, &args.calls()?)?;
    let mut found = startup::check(&elf, &pointers, &skipped)?;
    if let Some(mcu) = args.option("--mcu").map(mcu::find).transpose()? {
        found.rows.extend(startup::outside(&elf, &mcu));
    }
    Places::new(&elf, &args.positional[0]).startup(&mut found);
    Ok(Outcome {
        stdout: render::startup(&found, format),
        code: u8::from(!found.passed()),
    })
}

fn run_advise(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(rest, &["FIRMWARE.elf"], &["--su-dir"], &["--json"])?;
    let elf = Elf::read(&args.positional[0])?;
    let model = Collector::from_elf(elf, args.usage()?)?;
    let advice = advice::find(&model);
    let stdout = match args.option("--json") {
        Some(_) => document(advice::value(&model, &advice)),
        None => advice::text(&model, &advice),
    };
    Ok(Outcome { stdout, code: 0 })
}

fn run_mcp(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(rest, &[], &["--root"], &[])?;
    let root = args.option("--root").unwrap_or(".");
    mcp::serve(root, std::io::stdin(), std::io::stdout())?;
    Ok(Outcome {
        stdout: String::new(),
        code: 0,
    })
}

fn run_explain(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(rest, &["[RESULT]"], &[], &["--json"])?;
    let json = args.option("--json").is_some();
    let stdout = match args.positional.first() {
        Some(code) if json => document(explain::find(code)?.value()),
        Some(code) => explain::find(code)?.text(),
        None if json => {
            let all: Vec<_> = explain::ENTRIES.iter().map(explain::Entry::value).collect();
            document(crate::json::Value::Array(all))
        }
        None => {
            let line = |e: &explain::Entry| format!("{:<21} {}\n", e.code, e.meaning);
            explain::ENTRIES.iter().map(line).collect()
        }
    };
    Ok(Outcome { stdout, code: 0 })
}

fn run_map(rest: &[String]) -> Result<Outcome> {
    let flags = ["--details", "--json"];
    let args = Args::parse(rest, &["[FOLDER]"], &["--format"], &flags)?;
    let format = args.format()?;
    let path = args.positional.first().map_or(".", String::as_str);
    let mut maps = Vec::new();
    for path in folder::maps(path)? {
        let map = map::read(&path)?;
        maps.push((path, map));
    }
    let details = args.option("--details").is_some();
    Ok(Outcome {
        stdout: render::maps(&maps, details, format),
        code: u8::from(maps.iter().any(|(_, map)| !map.fits())),
    })
}

/// Options of `compare` that only one kind of input has.
const FOR_BUILDS: [&str; 12] = [
    "--max-flash-growth",
    "--max-ram-growth",
    "--mcu",
    "--skip",
    "--call",
    "--recursion",
    "--stack",
    "--priority",
    "--priority-bits",
    "--details",
    "--for-savings",
    "--expect-removed",
];
const FOR_REPORTS: [&str; 4] = ["--elf", "--su-dir", "--old-tag", "--new-tag"];

fn run_compare(rest: &[String]) -> Result<Outcome> {
    let args = Args::parse(
        rest,
        &["OLD", "NEW"],
        &[
            "--max-flash-growth",
            "--max-ram-growth",
            "--mcu",
            "--skip",
            "--call",
            "--recursion",
            "--stack",
            "--priority",
            "--priority-bits",
            "--elf",
            "--su-dir",
            "--max-growth",
            "--old-tag",
            "--new-tag",
            "--expect-removed",
            "--format",
        ],
        &["--json", "--strict", "--details", "--for-savings"],
    )?;
    let format = args.format()?;
    let (old, new) = (&args.positional[0], &args.positional[1]);
    let builds = folder::is_build(old)?;
    if builds != folder::is_build(new)? {
        return err("compare needs two builds or two reports, not one of each");
    }
    let (others, what) = if builds {
        (&FOR_REPORTS[..], "reports")
    } else {
        (&FOR_BUILDS[..], "builds")
    };
    if let Some(wrong) = others.iter().find(|name| args.option(name).is_some()) {
        return err(format!("{wrong} is only for comparing two {what}"));
    }
    let max_growth = match args.option("--max-growth").map(str::parse::<u64>) {
        Some(Err(_)) => return err("--max-growth must be a whole number of bytes"),
        Some(Ok(n)) => Some(n),
        None => None,
    };
    if builds {
        let growth = |name| match args.option(name) {
            Some("0") => Ok(Some(0)),
            given => given.map(mcu::size).transpose(),
        };
        let limits = builds::Limits {
            flash: growth("--max-flash-growth")?,
            ram: growth("--max-ram-growth")?,
            stack: max_growth,
        };
        let options = folder::Options {
            interrupts: args.interrupts()?,
            mcu: args.option("--mcu").map(mcu::find).transpose()?,
            su_dir: None,
            ..folder::Options::default()
        };
        let before = folder::check(old, &options)?;
        let after = folder::check(new, &options)?;
        let pairs = builds::compare((old, &before), (new, &after), &limits)?;
        let details = args.option("--details").is_some();
        if args.option("--for-savings").is_some() {
            let expected = args.options.iter().filter(|(n, _)| n == "--expect-removed");
            let expected: Vec<String> = expected.map(|(_, name)| name.clone()).collect();
            let one = |pair| (pair, savings::judge(pair, &expected));
            let found: Vec<_> = pairs.iter().map(one).collect();
            let codes = || found.iter().map(|(_, saving)| saving.verdict.exit_code());
            // Something to look at counts more than a check that did not run.
            let code = if codes().any(|c| c == 1) {
                1
            } else {
                codes().max().unwrap_or(2)
            };
            return Ok(Outcome {
                stdout: render::savings(&found, details, format),
                code,
            });
        }
        if args.option("--expect-removed").is_some() {
            return err("--expect-removed needs --for-savings");
        }
        return Ok(Outcome {
            stdout: render::builds(&pairs, details, format),
            code: builds::exit_code(&pairs),
        });
    }
    if args.option("--su-dir").is_some() && args.option("--elf").is_none() {
        return err("--su-dir needs --elf");
    }
    let strict = args.option("--strict").is_some();
    if strict && args.option("--elf").is_none() {
        return err("--strict needs --elf");
    }
    let old = Report::read(&args.positional[0], args.option("--old-tag"))?;
    let new = Report::read(&args.positional[1], args.option("--new-tag"))?;
    let elf = args.option("--elf").map(Elf::read).transpose()?;
    let usage = args.usage()?;
    let rows = compare::compare(&old, &new, elf.as_ref(), usage.as_ref(), max_growth, strict)?;
    if rows.is_empty() {
        return err("nothing to compare: both stack reports are empty");
    }
    Ok(Outcome {
        code: u8::from(!rows.iter().all(compare::Row::passed)),
        stdout: render::rows(&rows, format),
    })
}
