//! Command line of `stackcheck-pages`. Accepts the options of version 0.8.0 of the original.

use super::collector::Collector;
use super::tools::GccTools;
use super::{advice, export, save, server, Mode};
use crate::elf::Elf;
use crate::folder::{self, Checked};
use crate::json::{self, Value};
use crate::render::clean;
use crate::{digest, err, mcu, tasks, Error, Result};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

const HELP: &str = "\
stackcheck-pages - code size, static variables and stack use of ELF firmware
Contains third-party work under the MIT license; see THIRD-PARTY.md.

USAGE
  stackcheck-pages FIRMWARE.elf [options]

ANALYSIS
  --gcc-tools-base PREFIX   path of your tools up to the tool name, such as
                            C:/arm/bin/arm-none-eabi-  (default: from PATH)
  --build-dir DIR           folder with .su files from gcc -fstack-usage
  --src-root DIR            folder that paths are shown relative to
  --add-dynamic-calls CALLER->CALLEE
                            count a call made through a function pointer;
                            repeatable, names may be written file.c:name
  --compat[=windows|posix]  repeat an older version, 0.8.0, mistakes included
                            (it reads paths differently on Windows)

WEB PAGES
  --port N                  default 5000, or 8000 if that is taken
  --host ADDRESS            default 127.0.0.1
  --no-open-browser
  --non-interactive         do not start the web pages
  --save-pages DIR          write all pages to a new folder and stop; open
                            index.html there, without this program

MEMORY
  --mcu NAME                chip or board to compare with, such as STM32F407VG
  --advise[=json]           list where the firmware could use less memory, and
                            stop; the web pages show the same

REPORT
  --generate-report         write a JSON report
  --report-max-static-stack-usage [FILE:]NAME[:::BYTES]
                            function to include; repeatable
  --report-tasks            also include the entry function of every FreeRTOS
                            and Zephyr task, for `stackcheck tasks`
  --report-tag TAG          default no_tag
  --report-filename NAME    without .json; default report
  --report-type json

  -c, --config FILE         YAML file with the same option names
                            (default: stackcheck_pages.yaml if it exists)
  --version, --help
";

const VALUES: [&str; 13] = [
    "gcc-tools-base",
    "elf",
    "src-root",
    "build-dir",
    "port",
    "save-pages",
    "host",
    "report-type",
    "report-tag",
    "report-filename",
    "report-max-static-stack-usage",
    "add-dynamic-calls",
    "mcu",
];
const FLAGS: [&str; 7] = [
    "debug",
    "no-open-browser",
    "non-interactive",
    "generate-report",
    "report-tasks",
    "compat",
    "advise",
];

/// Parsed options. Command-line values replace those from the config file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Options {
    values: Vec<(String, String)>,
}

fn canonical(name: &str) -> String {
    match name.replace('_', "-").as_str() {
        "elf-file" => "elf".to_owned(),
        other => other.to_owned(),
    }
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut values = Vec::new();
        let mut config = None;
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) if arg.starts_with("--") => (name, Some(value.to_owned())),
                _ => (arg.as_str(), None),
            };
            let long = name.strip_prefix("--").map(canonical);
            match long.as_deref() {
                Some(flag @ ("compat" | "advise")) if inline.is_some() => {
                    values.push((flag.to_owned(), inline.unwrap_or_default()));
                }
                Some(flag) if FLAGS.contains(&flag) && inline.is_none() => {
                    values.push((flag.to_owned(), "true".to_owned()));
                }
                _ if name == "-c" || long.as_deref() == Some("config") => {
                    config = inline.or_else(|| rest.next().cloned());
                    if config.is_none() {
                        return err("--config needs a file");
                    }
                }
                Some(option) if VALUES.contains(&option) => {
                    let Some(value) = inline.or_else(|| rest.next().cloned()) else {
                        return err(format!("--{option} needs a value"));
                    };
                    values.push((option.to_owned(), value));
                }
                None if !name.starts_with('-') => values.push(("elf".to_owned(), arg.clone())),
                _ => {
                    return err(format!(
                        "unknown option {name}; see stackcheck-pages --help"
                    ))
                }
            }
        }
        let standard = "stackcheck_pages.yaml";
        let found = config.is_none() && Path::new(standard).is_file();
        if found {
            config = Some(standard.to_owned());
        }
        let compat = values.iter().any(|(name, _)| name == "compat");
        if let Some(path) = config {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| Error(format!("cannot read {path}: {e}")))?;
            let given: Vec<String> = values.iter().map(|(name, _)| name.clone()).collect();
            let extra = parse_config(&text).map_err(|e| Error(format!("{path}: {e}")))?;
            // This file may have come with somebody else's project. It must not
            // choose programs to run, open the pages to the network, or write
            // to any folder.
            let risky = |name: &str| ["gcc-tools-base", "host", "save-pages"].contains(&name);
            let risk = extra.iter().find(|(name, _)| risky(name));
            if let Some((name, _)) = risk.filter(|_| found && !compat) {
                return err(format!(
                    "{path} sets {name}. If you trust this file, pass it with -c {path}"
                ));
            }
            values.extend(extra.into_iter().filter(|(name, _)| !given.contains(name)));
        }
        Ok(Self { values })
    }

    fn all(&self, name: &str) -> Vec<String> {
        let found = self.values.iter().filter(|(n, _)| n == name);
        found.map(|(_, value)| value.clone()).collect()
    }

    /// The last one wins, as with argparse.
    fn get(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.as_str())
    }

    fn flag(&self, name: &str) -> bool {
        self.get(name) == Some("true")
    }
}

/// The part of YAML that option files use: `key: value`, `key: [a, b]`, and
/// `- item` lists.
pub fn parse_config(text: &str) -> Result<Vec<(String, String)>> {
    let mut values = Vec::new();
    let mut list: Option<String> = None;
    let mut inline = false;
    for (number, line) in text.lines().enumerate() {
        let bad = |what: &str| err(format!("line {}: {what}", number + 1));
        let line = match line.find(" #") {
            Some(at) => &line[..at],
            None if line.trim_start().starts_with('#') => "",
            None => line,
        }
        .trim();
        if line.is_empty() || line == "---" {
            continue;
        }
        let unquote = |item: &str| item.trim().trim_matches(['"', '\'']).to_owned();
        let mut push_items = |name: &str, items: &str| {
            for item in items.split(',').map(unquote).filter(|i| !i.is_empty()) {
                values.push((name.to_owned(), item));
            }
        };
        if let (Some(name), true) = (&list, inline) {
            push_items(name, line.trim_end_matches(']'));
            if line.ends_with(']') {
                (list, inline) = (None, false);
            }
            continue;
        }
        if let Some(item) = line.strip_prefix("- ") {
            match &list {
                Some(name) => values.push((name.clone(), unquote(item))),
                None => return bad("list item without a name"),
            }
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return bad("expected `name: value`");
        };
        let name = canonical(name.trim());
        let known = VALUES.contains(&name.as_str()) || FLAGS.contains(&name.as_str());
        if !known {
            return bad(&format!("unknown option {name}"));
        }
        let value = value.trim();
        if let Some(items) = value.strip_prefix('[') {
            push_items(&name, items.trim_end_matches(']'));
            inline = !items.ends_with(']');
            list = inline.then_some(name);
        } else if value.is_empty() {
            list = Some(name);
        } else {
            list = None;
            values.push((name, unquote(value)));
        }
    }
    if inline {
        return err("a [ list is not closed");
    }
    Ok(values)
}

fn modified(path: &Path) -> Result<SystemTime> {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map_err(|e| Error(format!("cannot read {}: {e}", path.display())))
}

/// Runs the program; returns text for standard output.
pub fn run(args: &[String]) -> Result<String> {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(HELP.to_owned());
    }
    if args.iter().any(|a| a == "--version") {
        return Ok(format!("stackcheck-pages {}\n", env!("CARGO_PKG_VERSION")));
    }
    let options = Options::parse(args)?;
    let Some(elf) = options.get("elf").map(PathBuf::from) else {
        return err("give the firmware ELF file; see stackcheck-pages --help");
    };
    if options.get("report-type").is_some_and(|t| t != "json") {
        return err("--report-type supports only json");
    }
    let port = match options.get("port").map(str::parse::<u16>) {
        Some(Ok(port)) => Some(port),
        Some(Err(_)) => return err("--port must be a number up to 65535"),
        None => None,
    };
    let tools = match options.get("gcc-tools-base") {
        Some(prefix) => GccTools::new(prefix),
        None => match GccTools::find() {
            Some(tools) => tools,
            None => return err("no arm-none-eabi-objdump on PATH; use --gcc-tools-base"),
        },
    };
    let mode = match options.get("compat") {
        None => Mode::Fixed,
        Some("true") => Mode::Compat {
            windows: cfg!(windows),
        },
        Some("windows") => Mode::Compat { windows: true },
        Some("posix") => Mode::Compat { windows: false },
        Some(_) => return err("--compat takes windows or posix"),
    };
    if options.flag("report-tasks") {
        if mode != Mode::Fixed {
            return err("--report-tasks does not work with --compat");
        }
        if !options.flag("generate-report") {
            return err("--report-tasks needs --generate-report");
        }
    }
    let chosen = options.get("mcu").map(mcu::find).transpose()?;
    let advise = match options.get("advise") {
        None => None,
        Some("true") => Some(false),
        Some("json") => Some(true),
        Some(_) => return err("--advise takes no value, or json"),
    };
    if mode != Mode::Fixed && (chosen.is_some() || advise.is_some()) {
        return err("--mcu and --advise do not work with --compat");
    }
    if mode != Mode::Fixed && options.get("save-pages").is_some() {
        return err("--save-pages does not work with --compat");
    }
    if advise.is_some() && options.get("save-pages").is_some() {
        return err("give either --save-pages or --advise");
    }
    let mut calls = Vec::new();
    for call in options.all("add-dynamic-calls") {
        match call.split_once("->") {
            Some((from, to)) if !from.trim().is_empty() && !to.trim().is_empty() => {
                calls.push((from.trim().to_owned(), to.trim().to_owned()));
            }
            _ => {
                return err(format!(
                    "--add-dynamic-calls needs CALLER->CALLEE, not {call:?}"
                ))
            }
        }
    }
    // The original's default: two folders above the ELF, or the current folder.
    let root = match options.get("src-root") {
        Some(root) => PathBuf::from(root),
        None => match elf.parent().and_then(Path::parent) {
            Some(root) if !root.as_os_str().is_empty() => root.to_path_buf(),
            _ => PathBuf::from("."),
        },
    };
    let su_dir = options.get("build-dir").map(str::to_owned);
    let build = || {
        let mut model = Collector::build(&tools, &elf, &root, su_dir.as_deref(), &calls, mode)?;
        model.mcu = chosen.clone();
        if let (Mode::Fixed, true, Some(path)) = (mode, model.memory.is_some(), elf.to_str()) {
            let options = folder::Options {
                mcu: chosen.clone(),
                su_dir: su_dir.clone(),
                ..folder::Options::default()
            };
            // Without this, the other pages still work.
            let checks = folder::check(path, &options);
            model.checked = checks.ok().and_then(|mut c| c.firmware.pop());
            if let Some(checked) = &model.checked {
                model.identity = identity(&elf, checked);
            }
        }
        Ok(model)
    };

    let built = modified(&elf)?;
    let model = Arc::new(build()?);
    let mut output = String::new();
    if options.flag("generate-report") {
        let path = format!(
            "{}.json",
            options.get("report-filename").unwrap_or("report")
        );
        write_report(&model, &options, &elf, &path)?;
        if mode == Mode::Fixed {
            output = format!("Wrote {path}\n");
        }
    }
    if let Some(json) = advise {
        if model.memory.is_none() {
            return err("--advise needs unstripped firmware for a 32-bit ARM processor");
        }
        let leads = advice::find(&model);
        output += &if json {
            json::document(advice::value(&model, &leads))
        } else {
            advice::text(&model, &leads)
        };
        return Ok(output);
    }
    if let Some(folder) = options.get("save-pages") {
        output += &save_pages(&model, folder)?;
        return Ok(output);
    }
    if options.flag("non-interactive") {
        return Ok(output);
    }

    let host = options.get("host").unwrap_or("127.0.0.1");
    print!("{output}");
    let open = !options.flag("no-open-browser");
    serve(host, port, open, &elf, (built, model), build)?;
    Ok(String::new())
}

/// Returns what to tell the user.
fn save_pages(model: &Collector, folder: &str) -> Result<String> {
    let count = save::to_folder(model, folder)?;
    let first = Path::new(folder).join("index.html");
    let mut text = format!("Saved {count} pages; open {}\n", first.display());
    if let Some(own) = save::own_folder(model) {
        text += &format!(
            "Note: the pages name folders of a computer, such as {}. To leave them out, use \
             stackcheck-pages --save-pages, with the folder of your sources as --src-root.\n",
            clean(&own)
        );
    }
    Ok(text)
}

/// Shows the pages until the program is stopped. `build` reads the firmware
/// again when it has changed.
fn serve(
    host: &str,
    port: Option<u16>,
    open: bool,
    elf: &Path,
    mut shown: (SystemTime, Arc<Collector>),
    build: impl Fn() -> Result<Collector> + Send + Sync,
) -> Result<()> {
    let listener = match port {
        Some(port) => TcpListener::bind((host, port)),
        None => TcpListener::bind((host, 5000)).or_else(|_| TcpListener::bind((host, 8000))),
    }
    .map_err(|e| Error(format!("cannot listen on {host}: {e}; try --port")))?;
    let address = listener
        .local_addr()
        .map_err(|e| Error(format!("cannot listen: {e}")))?;
    let url = format!("http://{address}/");
    println!("Showing the firmware at {url}  (Ctrl+C stops)");
    if open {
        open_browser(&url);
    }
    server::serve(&listener, || {
        let now = modified(elf)?;
        if now != shown.0 {
            println!("The firmware changed; reading it again.");
            shown = (now, Arc::new(build()?));
        }
        Ok(shown.1.clone())
    })
    .map_err(|e| Error(format!("web server stopped: {e}")))
}

/// The first line of the overview.
fn identity(elf: &Path, checked: &Checked) -> Vec<String> {
    let name = elf.file_name().map(|n| n.to_string_lossy().into_owned());
    let mut facts = vec![name.unwrap_or_default()];
    if let Ok(data) = std::fs::read(elf) {
        facts.push(format!("SHA-256 {}", &digest::sha256(&data)[..12]));
    }
    let time = modified(elf).ok();
    let seconds = time.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
    if let Some(seconds) = seconds {
        let time = export::format_time(seconds.as_secs());
        facts.push(format!("built {} {} UTC", &time[..10], &time[11..16]));
    }
    facts.push(match checked.usage {
        0 => "no .su files".into(),
        1 => "1 .su file".into(),
        n => format!("{n} .su files"),
    });
    facts
}

/// `stackcheck ui`: everything that `stackcheck check` finds, as web pages.
/// Tools from GCC are only used if they are there, to show instructions.
/// `prefix` says where, as for `--gcc-tools-base`. With `save`, the pages are
/// written to that folder instead. Returns text for standard output.
pub fn show(
    path: &str,
    options: &folder::Options,
    prefix: Option<&str>,
    port: Option<u16>,
    open: bool,
    save: Option<&str>,
) -> Result<String> {
    let model = |path: &str| -> Result<(PathBuf, Collector)> {
        let checks = folder::check(path, options)?;
        for entry in &checks.not_accepted {
            eprintln!("WARNING: {}", clean(entry));
        }
        let mut found = checks.firmware;
        if found.len() > 1 {
            let names: Vec<String> = found.iter().map(|f| format!("\n  {}", f.path)).collect();
            return err(format!(
                "there are several firmware files; name one of them:{}",
                names.concat()
            ));
        }
        let Some(mut checked) = found.pop() else {
            return err(format!("no firmware in {path}"));
        };
        let elf = PathBuf::from(&checked.path);
        let usage = checked.stack_usage.take();
        let tools = prefix.map(GccTools::new).or_else(GccTools::find);
        let tools = tools.as_ref().map(|tools| (tools, elf.as_path()));
        let read = || Elf::read(&checked.path);
        let mut model = match Collector::with_tools(read()?, usage.clone(), tools) {
            // Without instructions, everything else can still be shown.
            Err(error) if tools.is_some() => {
                eprintln!("WARNING: {}", clean(&error.to_string()));
                Collector::from_elf(read()?, usage)?
            }
            model => model?,
        };
        model.identity = identity(&elf, &checked);
        model.mcu = options.mcu.clone();
        model.checked = Some(checked);
        Ok((elf, model))
    };
    let (elf, first) = model(path)?;
    if let Some(folder) = save {
        return save_pages(&first, folder);
    }
    let built = modified(&elf)?;
    let again = || {
        let path = elf.to_str().unwrap_or(path);
        model(path).map(|(_, model)| model)
    };
    serve(
        "127.0.0.1",
        port,
        open,
        &elf,
        (built, Arc::new(first)),
        again,
    )?;
    Ok(String::new())
}

fn write_report(collector: &Collector, options: &Options, elf: &Path, path: &str) -> Result<()> {
    // Reports with different tags share one file.
    let mut root = match std::fs::read(path) {
        Ok(bytes) => match json::parse(&bytes).map_err(|e| Error(format!("{path}: {e}")))? {
            Value::Object(members) => members,
            _ => return err(format!("{path} exists and is not a stack report")),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return err(format!("cannot read {path}: {e}")),
    };
    let mut body = vec![("timestamp".to_owned(), export::timestamp().into())];
    let fixed = collector.mode == Mode::Fixed;
    if fixed {
        let tool = concat!("stackcheck-pages ", env!("CARGO_PKG_VERSION"));
        body.push(("tool".to_owned(), tool.into()));
    }
    let requests = options.all("report-max-static-stack-usage");
    let tasks = if options.flag("report-tasks") {
        let Some(elf) = elf.to_str() else {
            return err("--report-tasks needs a path that is valid Unicode");
        };
        tasks::find(&Elf::read(elf)?, &[])?.found
    } else {
        Vec::new()
    };
    if !requests.is_empty() || !tasks.is_empty() {
        let (report, warnings) = export::stack_report(collector, &requests, &tasks)?;
        for warning in warnings {
            eprintln!("WARNING: {}", clean(&warning));
        }
        body.push(("stack_report".to_owned(), report));
    }
    if fixed {
        let (functions, variables) = export::symbols(collector);
        body.push(("functions".to_owned(), functions));
        body.push(("variables".to_owned(), variables));
    }
    let tag = options.get("report-tag").unwrap_or("no_tag").to_owned();
    root.retain(|(name, _)| *name != tag);
    root.push((tag, Value::Object(body)));
    std::fs::write(path, format!("{}\n", Value::Object(root)))
        .map_err(|e| Error(format!("cannot write {path}: {e}")))
}

fn open_browser(url: &str) {
    use std::process::Command;
    let started = if cfg!(windows) {
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg(url).spawn()
    } else {
        Command::new("xdg-open").arg(url).spawn()
    };
    if started.is_err() {
        println!("Open {url} in your browser.");
    }
}
