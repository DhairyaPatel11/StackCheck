//! `stackcheck check`: finds the firmware in a build folder and runs every
//! check on it.

use crate::accepted::{Accepted, Covered};
use crate::elf::Elf;
use crate::interrupts::{self, Interrupts};
use crate::mcu::{self, Mcu, Need, Verdict};
use crate::places::Places;
use crate::pointers::{self, Given};
use crate::su::StackUsage;
use crate::verify::{Issue, Status};
use crate::{builds, digest, dma, err, heap, startup, tasks, Error, Result};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Far more than a build has; stops a search through a whole disk.
const MAX_FILES: usize = 300_000;
const MAX_DEPTH: usize = 64;
const MAX_FIRMWARE: usize = 100;

/// Folders in which CMake tries out the compiler, and Git's own data.
const IGNORED: [&str; 5] = [
    ".git",
    "CompilerIdC",
    "CompilerIdCXX",
    "CMakeScratch",
    "CMakeTmp",
];

#[derive(Debug, Default)]
pub struct Options {
    pub interrupts: interrupts::Options,
    pub mcu: Option<Mcu>,
    /// Used for all firmware instead of the `.su` files that are found.
    pub su_dir: Option<String>,
    /// Results that do not count as problems.
    pub accepted: Option<Accepted>,
}

/// Files in build folders that are never linked firmware.
const USUAL: [&str; 16] = [
    "o", "obj", "a", "d", "c", "h", "cpp", "hpp", "s", "txt", "cmake", "json", "ninja", "bin",
    "hex", "py",
];

/// What the search found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// Linked files for 32-bit ARM processors.
    pub firmware: Vec<PathBuf>,
    pub usage: Vec<PathBuf>,
    /// Map files of the linker.
    pub maps: Vec<PathBuf>,
    /// Programs for other processors, such as tools that run on the PC.
    pub other: usize,
    /// Firmware that is not named like any.
    pub renamed: Vec<PathBuf>,
    files: usize,
}

/// One firmware file and all results.
#[derive(Debug)]
pub struct Checked {
    pub path: String,
    /// Other files with the same contents.
    pub same: Vec<String>,
    /// How many `.su` files were used.
    pub usage: usize,
    pub stack_usage: Option<StackUsage>,
    pub need: Option<Need>,
    /// Flash and RAM of each function and variable.
    pub sizes: builds::Sizes,
    pub fits: Option<(Mcu, Verdict, Vec<String>)>,
    /// `None` without FreeRTOS or Zephyr.
    pub tasks: Option<Vec<tasks::Row>>,
    pub interrupts: Option<Interrupts>,
    pub dma: Option<dma::Dma>,
    pub startup: Option<startup::Startup>,
    pub heap: Option<heap::Heap>,
    /// Calls through pointers: known, partly known and open.
    pub pointers: [usize; 3],
    pub notes: Vec<String>,
    /// Checks that could not run, and why.
    pub failed: Vec<String>,
    /// Problems that the user accepts. They are not in the lists above.
    pub accepted: Vec<Covered>,
}

/// The name of what has the problems, the problems and the notes.
type IssueList<'a> = (String, &'a mut Vec<Issue>, Option<&'a mut Vec<String>>);

impl Checked {
    /// Every problem, with the name of what has it.
    pub fn issues(&self) -> Vec<(String, &Issue)> {
        let mut all = Vec::new();
        for row in self.tasks.iter().flatten() {
            all.extend(row.issues.iter().map(|i| (row.name(), i)));
        }
        if let Some(found) = &self.interrupts {
            for row in &found.rows {
                all.extend(row.issues.iter().map(|i| (row.handler.clone(), i)));
            }
            let main = found.stack.issues.iter();
            all.extend(main.map(|i| ("Main stack".to_owned(), i)));
        }
        if let Some(found) = &self.heap {
            let what = || "FreeRTOS heap".to_owned();
            all.extend(found.issues.iter().map(|i| (what(), i)));
        }
        for row in self.startup.iter().flat_map(|found| &found.rows) {
            all.extend(row.issues.iter().map(|i| (row.function.clone(), i)));
        }
        for row in self.dma.iter().flat_map(|found| &found.rows) {
            all.extend(row.issues.iter().map(|i| (row.function.clone(), i)));
        }
        all
    }

    /// The lists behind [`Checked::issues`].
    pub(crate) fn issue_lists(&mut self) -> Vec<IssueList<'_>> {
        let mut all: Vec<IssueList<'_>> = Vec::new();
        for row in self.tasks.iter_mut().flatten() {
            all.push((row.name(), &mut row.issues, Some(&mut row.notes)));
        }
        if let Some(found) = &mut self.interrupts {
            for row in &mut found.rows {
                let name = row.handler.clone();
                all.push((name, &mut row.issues, Some(&mut row.notes)));
            }
            let main = &mut found.stack;
            let name = "Main stack".to_owned();
            all.push((name, &mut main.issues, Some(&mut main.notes)));
        }
        if let Some(found) = &mut self.heap {
            let name = "FreeRTOS heap".to_owned();
            all.push((name, &mut found.issues, Some(&mut found.notes)));
        }
        for row in self.startup.iter_mut().flat_map(|found| &mut found.rows) {
            all.push((row.function.clone(), &mut row.issues, None));
        }
        for row in self.dma.iter_mut().flat_map(|found| &mut found.rows) {
            let name = row.function.clone();
            all.push((name, &mut row.issues, Some(&mut row.notes)));
        }
        all
    }

    pub fn fits(&self) -> bool {
        self.fits.as_ref().map_or(true, |f| f.1 == Verdict::Fits)
    }

    pub fn has_problems(&self) -> bool {
        !self.fits() || !self.issues().is_empty()
    }

    pub fn code(&self) -> &'static str {
        match (self.has_problems(), self.failed.is_empty()) {
            (true, _) => "FAIL",
            (false, false) => "NOT_CHECKED",
            (false, true) => "PASS",
        }
    }
}

#[derive(Debug, Default)]
pub struct Checks {
    pub firmware: Vec<Checked>,
    /// Files that were not checked on purpose.
    pub left_out: Vec<String>,
    /// Entries in the user's list that no result is like.
    pub not_accepted: Vec<String>,
}

impl Checks {
    /// Problems count more than checks that could not run.
    pub fn exit_code(&self) -> u8 {
        if self.firmware.iter().any(Checked::has_problems) {
            1
        } else if self.firmware.iter().any(|f| !f.failed.is_empty()) {
            2
        } else {
            0
        }
    }
}

/// Checks a folder with everything in it, or one firmware file.
pub fn check(path: &str, options: &Options) -> Result<Checks> {
    let given = Path::new(path);
    let kind = std::fs::metadata(given).map_err(|e| failed(given, &e))?;
    let one = !kind.is_dir();
    let root = match given.parent() {
        Some(parent) if one && parent.as_os_str().is_empty() => Path::new("."),
        Some(parent) if one => parent,
        _ => given,
    };
    let mut found = Found::default();
    // One file with its own `.su` files needs no search.
    if !one || options.su_dir.is_none() {
        search(root, 0, &mut found)?;
    }
    let mut checks = Checks::default();
    if !one {
        let (unfinished, firmware) = found.firmware.into_iter().partition(|f| is_unfinished(f));
        found.firmware = firmware;
        let unfinished: Vec<PathBuf> = unfinished;
        for path in unfinished {
            let text = format!("{}: Zephyr's first link step", shown(&path));
            checks.left_out.push(text);
        }
    }
    if one {
        let path = root.join(given.file_name().unwrap_or_default());
        // The user's word that this is firmware counts more than its name.
        found.firmware.retain(|f| *f != path);
        found.firmware.insert(0, path);
    }
    let mut groups = copies(&found.firmware)?;
    if one {
        groups.truncate(1);
    }
    for paths in &groups {
        let path = &paths[0];
        let elf = Elf::parse(std::fs::read(path).map_err(|e| failed(path, &e))?);
        if !one && elf.as_ref().is_ok_and(|elf| !elf.is_cortex_m()) {
            let text = format!("{}: not for a Cortex-M processor", shown(path));
            checks.left_out.push(text);
            continue;
        }
        if checks.firmware.len() >= MAX_FIRMWARE {
            return err(format!(
                "more than {MAX_FIRMWARE} different firmware files; choose a smaller folder"
            ));
        }
        checks.firmware.push(firmware(paths, elf, &found, options));
    }
    if !one {
        checks.left_out.extend(found.renamed.iter().map(|path| {
            format!(
                "{}: firmware with an unusual name; check it by itself",
                shown(path)
            )
        }));
    }
    if found.other > 0 && !one {
        let text = format!("{} programs for other processors", found.other);
        checks.left_out.push(text);
    }
    if checks.firmware.is_empty() {
        let mut text = format!(
            "no firmware for a Cortex-M processor found in {path}; build it first, and give the folder with the linked .elf file"
        );
        if !found.maps.is_empty() {
            text += &format!(
                "\nIf it was too big to be linked, see what takes the space: stackcheck map {path}"
            );
        }
        for reason in &checks.left_out {
            text += &format!("\nLeft out {reason}");
        }
        return err(text);
    }
    if let Some(accepted) = &options.accepted {
        accepted.apply(&mut checks);
    }
    Ok(checks)
}

/// With the same separators everywhere, also on Windows.
fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text
    }
}

/// All map files in a folder, or the one that `path` names.
pub fn maps(path: &str) -> Result<Vec<String>> {
    if !Path::new(path).is_dir() {
        return Ok(vec![path.to_owned()]);
    }
    let mut found = Found::default();
    search(Path::new(path), 0, &mut found)?;
    if found.maps.is_empty() {
        return err(format!(
            "no .map file found in {path}; add -Wl,-Map=firmware.map when you link"
        ));
    }
    Ok(found.maps.iter().map(|p| shown(p)).collect())
}

/// Whether `path` is a folder or an ELF file, and not a report.
pub fn is_build(path: &str) -> Result<bool> {
    let path = Path::new(path);
    if path.is_dir() {
        return Ok(true);
    }
    let mut start = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(4).read_to_end(&mut start))
        .map_err(|e| failed(path, &e))?;
    Ok(start == *b"\x7fELF")
}

fn failed(path: &Path, error: &std::io::Error) -> Error {
    Error(format!("cannot read {}: {error}", shown(path)))
}

/// `zephyr_pre0.elf` and the like lie next to the finished `zephyr.elf`.
fn is_unfinished(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str());
    name.is_some_and(|n| n.starts_with("zephyr_pre")) && path.with_file_name("zephyr.elf").is_file()
}

/// Collects firmware and `.su` files. Links are not followed, so a loop of
/// links cannot trap it.
pub fn search(folder: &Path, depth: usize, found: &mut Found) -> Result<()> {
    if depth > MAX_DEPTH {
        return err(format!("{}: too many nested folders", shown(folder)));
    }
    let items = std::fs::read_dir(folder).map_err(|e| failed(folder, &e))?;
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for item in items {
        let item = item.map_err(|e| failed(folder, &e))?;
        found.files += 1;
        if found.files > MAX_FILES {
            return err(format!(
                "more than {MAX_FILES} files; give the folder of the build only"
            ));
        }
        let path = item.path();
        let kind = item.file_type().map_err(|e| failed(&path, &e))?;
        if kind.is_dir() {
            folders.push(path);
        } else if kind.is_file() {
            files.push(path);
        }
    }
    files.sort();
    folders.sort();
    for path in files {
        let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase());
        match extension.as_deref() {
            Some("su") => found.usage.push(path),
            Some("map") => found.maps.push(path),
            None | Some("elf" | "axf" | "out") => match processor(&path)? {
                Some(true) => found.firmware.push(path),
                Some(false) => found.other += 1,
                // Left by a link that was interrupted.
                None if extension.is_some_and(|e| e != "out") => found.firmware.push(path),
                None => {}
            },
            Some(extension) if USUAL.contains(&extension) => {}
            Some(_) => {
                if let Ok(Some(true)) = processor(&path) {
                    found.renamed.push(path);
                }
            }
        }
    }
    for path in folders {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if !IGNORED.contains(&name.as_ref()) {
            search(&path, depth + 1, found)?;
        }
    }
    Ok(())
}

/// Whether a file is a linked program, and if so, for a 32-bit ARM processor.
fn processor(path: &Path) -> Result<Option<bool>> {
    let mut start = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(20).read_to_end(&mut start))
        .map_err(|e| failed(path, &e))?;
    Ok(match start[..] {
        // e_type in bytes 16 and 17 (2: program, 3: also libraries), then
        // e_machine, where 40 is ARM.
        [0x7f, b'E', b'L', b'F', 1, 1, .., 2, 0, 40, 0] => Some(true),
        [0x7f, b'E', b'L', b'F', .., 2 | 3, 0, _, _]
        | [0x7f, b'E', b'L', b'F', .., 0, 2 | 3, _, _] => Some(false),
        _ => None,
    })
}

/// Groups files with the same contents: Cargo and others keep a second copy of
/// the finished firmware.
fn copies(firmware: &[PathBuf]) -> Result<Vec<Vec<PathBuf>>> {
    let mut groups: Vec<Vec<PathBuf>> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for path in firmware {
        let data = std::fs::read(path).map_err(|e| failed(path, &e))?;
        let group = *seen.entry(digest::sha256(&data)).or_insert(groups.len());
        match groups.get_mut(group) {
            Some(group) => group.push(path.clone()),
            None => groups.push(vec![path.clone()]),
        }
    }
    Ok(groups)
}

/// The `.su` files of the firmware `paths`, and other firmware that they may
/// belong to. A file belongs to the firmware in the nearest folder around it
/// that holds any, and there not to firmware in folders further in. So builds
/// in folders of their own are never mixed.
fn own_files<'a>(paths: &[PathBuf], found: &'a Found) -> (Vec<&'a PathBuf>, Vec<&'a PathBuf>) {
    let mut directly: HashMap<&Path, Vec<&PathBuf>> = HashMap::new();
    let mut below: HashMap<&Path, Vec<&PathBuf>> = HashMap::new();
    for one in &found.firmware {
        for (level, folder) in one.ancestors().skip(1).enumerate() {
            let owners = if level == 0 {
                &mut directly
            } else {
                &mut below
            };
            owners.entry(folder).or_default().push(one);
        }
    }
    let mut files = Vec::new();
    let mut shared: Vec<&PathBuf> = Vec::new();
    for file in &found.usage {
        let mut around = file.ancestors().skip(1);
        let owners = around.find_map(|f| directly.get(f).or_else(|| below.get(f)));
        let Some(all) = owners.filter(|all| all.iter().any(|f| paths.contains(f))) else {
            continue;
        };
        files.push(file);
        for other in all.iter().filter(|f| !paths.contains(f)) {
            if !shared.contains(other) {
                shared.push(other);
            }
        }
    }
    (files, shared)
}

fn firmware(paths: &[PathBuf], elf: Result<Elf>, found: &Found, options: &Options) -> Checked {
    let mut checked = Checked {
        path: shown(&paths[0]),
        same: paths[1..].iter().map(|p| shown(p)).collect(),
        usage: 0,
        stack_usage: None,
        need: None,
        sizes: builds::Sizes::new(),
        fits: None,
        tasks: None,
        interrupts: None,
        dma: None,
        startup: None,
        heap: None,
        pointers: [0; 3],
        notes: Vec::new(),
        failed: Vec::new(),
        accepted: Vec::new(),
    };
    let elf = match elf {
        Ok(elf) => elf,
        Err(Error(reason)) => {
            checked.failed.push(reason);
            return checked;
        }
    };
    if let Err(Error(reason)) = run(&elf, paths, found, options, &mut checked) {
        checked.failed.push(reason);
    }
    let places = Places::new(&elf, &checked.path);
    if let Some(rows) = &mut checked.tasks {
        places.tasks(rows);
    }
    if let Some(found) = &mut checked.interrupts {
        places.interrupts(found);
    }
    if let Some(found) = &mut checked.startup {
        places.startup(found);
    }
    if let Some(found) = &mut checked.dma {
        places.dma(found);
    }
    checked
}

/// Fills in `checked` as far as possible.
fn run(
    elf: &Elf,
    paths: &[PathBuf],
    found: &Found,
    options: &Options,
    checked: &mut Checked,
) -> Result<()> {
    let need = mcu::need(elf);
    checked.fits = options.mcu.as_ref().map(|mcu| {
        let (verdict, reasons) = mcu::check(elf, &need, mcu);
        (mcu.clone(), verdict, reasons)
    });
    checked.need = Some(need);
    checked.sizes = builds::sizes(elf);

    let own = match &options.su_dir {
        Some(folder) => {
            let usage = StackUsage::read_dir(folder)?;
            checked.usage = usage.files();
            Some(usage)
        }
        None => own_usage(paths, found, checked)?,
    };
    let usage = own.as_ref();

    let given: &[Given] = &options.interrupts.calls;
    let pointers = pointers::find(elf, given)?;
    for call in &pointers.calls {
        let kind = match (call.complete, call.targets.is_empty()) {
            (true, _) => 0,
            (false, false) => 1,
            (false, true) => 2,
        };
        checked.pointers[kind] += 1;
    }

    // `--skip` names handlers, functions that create tasks, or functions that
    // give a buffer to a DMA. Only the checks know which are which.
    let mut chosen = options.interrupts.clone();
    let skipped = std::mem::take(&mut chosen.skipped);
    let chip = options.mcu.as_ref().map(|mcu| mcu.name.as_str());
    let mut buffers = dma::check(elf, chip.filter(|c| dma::Family::of(c).is_some()), &[])?;
    let mut left_out = BTreeSet::new();
    buffers.rows.retain(|r| {
        let skip = skipped.contains(&r.function);
        if skip {
            left_out.insert(r.function.clone());
        }
        !skip
    });
    for name in &left_out {
        let text = format!("--skip {name} leaves out the DMA buffers of this function.");
        checked.notes.push(text);
    }
    let asking = startup::asking(elf);
    let quiet: Vec<String> = skipped
        .iter()
        .filter(|s| asking.contains(s))
        .cloned()
        .collect();
    for name in &quiet {
        left_out.insert(name.clone());
        let text = format!("--skip {name} leaves out the semihosting of this function.");
        checked.notes.push(text);
    }
    let mut starting = startup::check(elf, &pointers, &quiet)?;
    let mcu = options.mcu.as_ref();
    starting
        .rows
        .extend(mcu.and_then(|mcu| startup::outside(elf, mcu)));
    checked.startup = Some(starting);
    let is_function = |name: &&String| elf.functions.iter().any(|f| f.name == **name);
    let named: Vec<String> = skipped.iter().filter(is_function).cloned().collect();
    checked.heap = heap::check(elf, &named)?;
    if buffers.is_open() {
        checked.failed.push(format!(
            "{} buffers for DMA were not checked. Name the microcontroller with --mcu, or use stackcheck dma.",
            buffers.rows.len()
        ));
    }
    checked.dma = Some(buffers);
    let mut result = interrupts::check(elf, usage, &chosen);
    let mut creators = skipped.clone();
    if let Ok(first) = &result {
        let handles = |name: &String| first.rows.iter().any(|r| r.handler == *name);
        (chosen.skipped, creators) = skipped.into_iter().partition(handles);
        if !chosen.skipped.is_empty() {
            result = interrupts::check(elf, usage, &chosen);
        }
    }
    match result {
        Ok(found) => {
            // Both checks can find the same loop. That of interrupts knows more.
            let issues = found.rows.iter().flat_map(|r| &r.issues);
            let told: BTreeSet<u32> = issues
                .filter(|i| i.status == Status::MissingVolatile)
                .flat_map(|i| i.calls.iter().copied())
                .collect();
            if let Some(starting) = &mut checked.startup {
                starting.rows.retain(|r| {
                    let same = |i: &Issue| {
                        i.status == Status::MissingVolatile
                            && i.calls.iter().any(|at| told.contains(at))
                    };
                    !r.issues.iter().any(same)
                });
            }
            checked.interrupts = Some(found);
        }
        Err(Error(reason)) => checked.failed.push(format!("Interrupts: {reason}")),
    }

    if tasks::has_rtos(elf) {
        let rows = tasks::find(elf, &creators).map(|tasks| {
            tasks::calculate(elf, &tasks, usage, &pointers, options.interrupts.strict)
        });
        match rows {
            Ok(rows) => checked.tasks = Some(rows),
            Err(Error(reason)) => checked.failed.push(format!("Tasks: {reason}")),
        }
    } else if let Some(name) = creators.iter().find(|name| !left_out.contains(*name)) {
        return err(format!(
            "--skip {name}: not an interrupt handler, and it gives no buffer to a DMA"
        ));
    }
    checked.stack_usage = own;
    Ok(())
}

fn own_usage(
    paths: &[PathBuf],
    found: &Found,
    checked: &mut Checked,
) -> Result<Option<StackUsage>> {
    let (files, shared) = own_files(paths, found);
    if files.is_empty() {
        return Ok(None);
    }
    let changed = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let newest: Option<SystemTime> = files.iter().filter_map(|f| changed(f)).max();
    let linked = paths.iter().filter_map(|p| changed(p)).max();
    if let (Some(linked), Some(newest)) = (linked, newest) {
        if newest > linked + Duration::from_secs(2) {
            checked.notes.push(
                "Some .su files are newer than the firmware. If the code changed, build it again."
                    .into(),
            );
        }
    }
    if let Some(other) = shared.first() {
        checked.notes.push(format!(
            "Its .su files may also belong to {}. Of several sizes, the largest counts. Separate folders are more exact.",
            shown(other)
        ));
    }
    let usage = StackUsage::read_files(&files)?;
    checked.usage = files.len();
    Ok(Some(usage))
}
