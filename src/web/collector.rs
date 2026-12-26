//! Builds the model of a firmware image: symbols, files, folders and calls.

use super::tools::GccTools;
use super::{lines, Mode};
use crate::elf::Elf;
use crate::folder::Checked;
use crate::mcu::Mcu;
use crate::sizes::{self, Node};
use crate::su::StackUsage;
use crate::why::Why;
use crate::{Error, Result};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

pub const UNKNOWN: &str = "<unknown>/<unknown>";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Function,
    Variable,
}

#[derive(Debug, Clone, Default)]
pub struct Symbol {
    pub name: String,
    pub display_name: String,
    pub address: u64,
    /// The address as printed by the tools, with leading zeros.
    pub digits: String,
    pub size: Option<u64>,
    /// Size in the symbol table. `size` also counts unnamed code that follows.
    pub declared_size: Option<u64>,
    /// Path as recorded in the debug information.
    pub raw_path: Option<String>,
    /// Cleaned path, relative and with forward slashes.
    pub path: String,
    pub line: Option<u32>,
    pub asm: Vec<String>,
    pub kind: Option<Kind>,
    pub stack_size: Option<u64>,
    /// The `.su` size, if it leaves out part of `stack_size`.
    pub su_size: Option<u64>,
    pub stack_qualifiers: String,
    pub callers: Vec<usize>,
    pub callees: Vec<usize>,
    pub previous: Option<usize>,
    pub next: Option<usize>,
    pub file: usize,
    pub called_from_other_file: bool,
    pub calls_float_function: bool,
    pub performs_indirect_call: bool,
    pub calls_itself: bool,
    /// Other functions that this one reaches and that reach it again.
    pub cycle: Vec<usize>,
    /// Bytes and next function on the deepest path, in each direction.
    pub deepest_callee: (u64, Option<usize>),
    pub deepest_caller: (u64, Option<usize>),
}

impl Symbol {
    pub fn is_function(&self) -> bool {
        self.kind == Some(Kind::Function)
    }

    pub fn file_name(&self) -> &str {
        base_name(&self.path)
    }

    pub fn qualified_name(&self) -> String {
        format!("{}/{}", self.path, self.name)
    }
}

/// A source file or a folder.
#[derive(Debug, Clone, Default)]
pub struct Element {
    pub path: String,
    pub is_file: bool,
    pub parent: Option<usize>,
    pub folders: Vec<usize>,
    pub files: Vec<usize>,
    pub functions: Vec<usize>,
    pub variables: Vec<usize>,
    pub calls_float_function: bool,
}

impl Element {
    pub fn name(&self) -> &str {
        base_name(&self.path)
    }
}

#[derive(Debug)]
pub struct Collector {
    pub mode: Mode,
    pub riscv: bool,
    /// In the order the tools printed them.
    pub symbols: Vec<Symbol>,
    pub elements: Vec<Element>,
    /// The firmware itself, for reading constants.
    pub memory: Option<Elf>,
    /// The `.su` files, for the interrupts page.
    pub usage: Option<StackUsage>,
    /// Chosen with `--mcu`; the memory page starts with it.
    pub mcu: Option<Mcu>,
    /// What `stackcheck check` finds.
    pub checked: Option<Checked>,
    /// Where the flash and RAM went.
    pub tree: Option<Node>,
    /// What keeps each function and variable in the firmware.
    pub why: Option<Why>,
    /// Name of the file, its age and the like, for the first line.
    pub identity: Vec<String>,
    by_address: HashMap<u64, usize>,
    by_name: HashMap<String, usize>,
    by_qualified_name: HashMap<String, usize>,
    by_path: HashMap<String, usize>,
}

pub fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Collector {
    pub fn new(mode: Mode, riscv: bool) -> Self {
        Self {
            mode,
            riscv,
            symbols: Vec::new(),
            elements: Vec::new(),
            memory: None,
            usage: None,
            mcu: None,
            checked: None,
            tree: None,
            why: None,
            identity: Vec::new(),
            by_address: HashMap::new(),
            by_name: HashMap::new(),
            by_qualified_name: HashMap::new(),
            by_path: HashMap::new(),
        }
    }

    /// Analyses an ELF file, and stack usage files when `su_dir` is given.
    pub fn build(
        tools: &GccTools,
        elf: &Path,
        source_root: &Path,
        su_dir: Option<&str>,
        extra_calls: &[(String, String)],
        mode: Mode,
    ) -> Result<Self> {
        let mut collector = Self::new(mode, tools.is_riscv());
        // The two slow programs do not depend on each other.
        let (assembly, sizes) = std::thread::scope(|scope| {
            let sizes = scope.spawn(|| tools.sizes(elf));
            let assembly = tools.assembly(elf);
            let sizes = sizes
                .join()
                .unwrap_or_else(|_| Err(Error("nm reader panicked".into())));
            (assembly, sizes)
        });
        collector.parse_assembly(&assembly?);
        collector.parse_sizes(&sizes?);
        let names: Vec<String> = collector.symbols.iter().map(|s| s.name.clone()).collect();
        for (symbol, name) in collector.symbols.iter_mut().zip(tools.demangle(&names)?) {
            symbol.display_name = name;
        }
        collector.enhance(source_root)?;
        collector.add_extra_calls(extra_calls)?;
        if let Some(dir) = su_dir {
            collector.read_stack_usage(Path::new(dir))?;
        }
        if mode == Mode::Fixed {
            collector.memory = elf.to_str().and_then(|path| Elf::read(path).ok());
            collector.tree = collector.memory.as_ref().map(sizes::tree);
            let elf = collector.memory.as_ref();
            collector.why = elf.and_then(|elf| Why::new(elf).ok());
            // A folder without them was reported already.
            collector.usage = su_dir.and_then(|dir| StackUsage::read_dir(dir).ok());
            collector.count_saved_arguments();
            collector.estimate_missing();
        }
        collector.build_call_trees();
        Ok(collector)
    }

    pub(super) fn entry(&mut self, name: &str, address: u64, digits: &str) -> &mut Symbol {
        let next = self.symbols.len();
        let id = *self.by_address.entry(address).or_insert(next);
        if id == next {
            self.symbols.push(Symbol {
                name: name.to_owned(),
                display_name: name.to_owned(),
                address,
                ..Symbol::default()
            });
        }
        let symbol = &mut self.symbols[id];
        symbol.digits = digits.to_owned();
        symbol
    }

    pub fn parse_sizes(&mut self, text: &str) {
        for line in text.lines() {
            let Some(found) = lines::size(line, self.mode) else {
                continue;
            };
            let kind = match (found.kind.to_ascii_uppercase(), self.mode) {
                ('A' | 'T', _) | ('W', Mode::Fixed) => Some(Kind::Function),
                ('D' | 'B' | 'R', _) | ('V', Mode::Fixed) => Some(Kind::Variable),
                _ => None,
            };
            let symbol = self.entry(found.name, found.address, found.digits);
            if found.size > 0 {
                symbol.size = Some(found.size);
                symbol.declared_size = Some(found.size).max(symbol.declared_size);
            }
            if let Some((path, line)) = found.place {
                symbol.raw_path = Some(path.to_owned());
                symbol.line = Some(line).filter(|l| *l > 0).or(symbol.line);
            }
            symbol.kind = kind.or(symbol.kind);
        }
    }

    pub fn parse_assembly(&mut self, text: &str) {
        let mode = self.mode;
        let mut current: Option<(&str, u64, &str)> = None;
        let mut place: Option<(&str, Option<u32>)> = None;
        let mut code: Vec<String> = Vec::new();
        // The extra start line flushes the last function.
        for line in text.split('\n').map(Some).chain([None]) {
            let start = line.map(|l| lines::function_start(l, mode));
            if let Some(Some(_)) | None = start {
                if let Some((digits, address, name)) = current {
                    let code = lines::strip_common_indent(std::mem::take(&mut code));
                    let symbol = self.entry(name, address, digits);
                    if let Some((path, line)) = place.take() {
                        symbol.raw_path = Some(path.to_owned());
                        symbol.line = line.or(symbol.line);
                    }
                    if !code.is_empty() {
                        symbol.asm = code;
                        symbol.kind = Some(Kind::Function);
                    }
                }
                code.clear();
                place = None;
                current = start.flatten();
                continue;
            }
            let Some(line) = line else { break };
            match lines::source(line, mode) {
                Some(found) => {
                    place.get_or_insert(found);
                }
                None if line.trim().is_empty() => {}
                None if mode == Mode::Fixed && line.starts_with("Disassembly of section") => {}
                None => code.push(line.to_owned()),
            }
        }
    }

    /// Ids sorted by size, largest first; ties keep their order.
    fn sorted(&self, accept: impl Fn(&Symbol) -> bool) -> Vec<usize> {
        let mut ids: Vec<usize> = (0..self.symbols.len())
            .filter(|id| accept(&self.symbols[*id]))
            .collect();
        ids.sort_by_key(|id| std::cmp::Reverse(self.symbols[*id].size.unwrap_or(0)));
        ids
    }

    pub fn functions(&self) -> Vec<usize> {
        self.sorted(Symbol::is_function)
    }

    pub fn variables(&self) -> Vec<usize> {
        self.sorted(|s| s.kind == Some(Kind::Variable))
    }

    pub fn at_address(&self, address: u64) -> Option<usize> {
        self.by_address.get(&address).copied()
    }

    pub fn named(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    pub fn qualified(&self, name: &str) -> Option<usize> {
        self.by_qualified_name.get(name).copied()
    }

    pub fn element(&self, path: &str) -> Option<usize> {
        self.by_path.get(path).copied()
    }

    pub fn root_folders(&self) -> Vec<usize> {
        (0..self.elements.len())
            .filter(|id| !self.elements[*id].is_file && self.elements[*id].parent.is_none())
            .collect()
    }

    pub fn enhance(&mut self, source_root: &Path) -> Result<()> {
        let root = std::path::absolute(source_root)
            .map_err(|e| Error(format!("cannot resolve {}: {e}", source_root.display())))?;
        let mut roots = vec![root.to_string_lossy().replace('\\', "/")];
        if self.mode == Mode::Fixed {
            // `/home/me/project` for firmware that was built on another system
            roots.push(source_root.to_string_lossy().replace('\\', "/"));
        }
        for symbol in &mut self.symbols {
            symbol.path = match &symbol.raw_path {
                Some(path) => clean_path(path, &roots),
                None => UNKNOWN.to_owned(),
            };
            if !symbol.asm.is_empty() {
                symbol.size = Some(symbol.asm.iter().map(|l| lines::code_bytes(l)).sum());
            }
        }
        self.derive_folders();
        self.name_unnamed_calls();
        self.find_calls();
        self.find_siblings();
        self.flag_float_functions();
        for (id, symbol) in self.symbols.iter().enumerate() {
            self.by_name.insert(symbol.name.clone(), id);
            self.by_qualified_name.insert(symbol.qualified_name(), id);
        }
        Ok(())
    }

    fn element_at(&mut self, path: &str, is_file: bool) -> usize {
        // A name can be both a file and a folder only in odd inputs, where
        // The original crashes. Keeping the first is harmless.
        if let Some(id) = self.by_path.get(path) {
            return *id;
        }
        let parent = path
            .rsplit_once('/')
            .map(|(parent, _)| self.element_at(parent, false));
        self.elements.push(Element {
            path: path.to_owned(),
            is_file,
            parent,
            ..Element::default()
        });
        let id = self.elements.len() - 1;
        self.by_path.insert(path.to_owned(), id);
        id
    }

    fn derive_folders(&mut self) {
        for id in self.sorted(|_| true) {
            let path = self.symbols[id].path.clone();
            let file = self.element_at(&path, true);
            self.symbols[id].file = file;
            match self.symbols[id].kind {
                Some(Kind::Function) => self.elements[file].functions.push(id),
                Some(Kind::Variable) => self.elements[file].variables.push(id),
                None => {}
            }
        }
        for id in 0..self.elements.len() {
            if let Some(parent) = self.elements[id].parent {
                if self.elements[id].is_file {
                    self.elements[parent].files.push(id);
                } else {
                    self.elements[parent].folders.push(id);
                }
            }
        }
        let mut elements = std::mem::take(&mut self.elements);
        let names: Vec<String> = elements.iter().map(|e| e.name().to_owned()).collect();
        for element in &mut elements {
            element.files.sort_by_key(|id| &names[*id]);
            element.folders.sort_by_key(|id| &names[*id]);
            element.functions.sort_by_key(|id| &self.symbols[*id].name);
            element.variables.sort_by_key(|id| &self.symbols[*id].name);
        }
        self.elements = elements;
    }

    fn name_unnamed_calls(&mut self) {
        for id in 0..self.symbols.len() {
            for at in 0..self.symbols[id].asm.len() {
                let line = &self.symbols[id].asm[at];
                if let Some(target) = lines::unnamed_call(line).and_then(|a| self.at_address(a)) {
                    let named = format!("{line} <{}>", self.symbols[target].name);
                    self.symbols[id].asm[at] = named;
                }
            }
        }
    }

    fn find_calls(&mut self) {
        for caller in self.functions() {
            let mut targets = Vec::new();
            let mut indirect = false;
            let mut itself = false;
            for line in &self.symbols[caller].asm {
                let target = lines::branch_target(line, self.riscv, self.mode);
                itself |= target == Some(self.symbols[caller].address) && lines::is_linking(line);
                targets.extend(target);
                indirect |= lines::is_indirect_call(line, self.riscv, self.mode);
            }
            if self.mode == Mode::Fixed && !self.riscv {
                indirect |= super::estimate::leaves_through_pointer(&self.symbols[caller].asm);
            }
            self.symbols[caller].performs_indirect_call = indirect;
            self.symbols[caller].calls_itself = itself;
            for target in targets {
                if let Some(callee) = self.at_address(target) {
                    self.add_call(caller, callee);
                }
            }
        }
    }

    pub fn add_call(&mut self, caller: usize, callee: usize) {
        // The original crashes when a branch goes to something not a function.
        if caller == callee || !self.symbols[callee].is_function() {
            return;
        }
        if !self.symbols[caller].callees.contains(&callee) {
            self.symbols[caller].callees.push(callee);
            self.symbols[callee].callers.push(caller);
            if self.symbols[caller].file != self.symbols[callee].file {
                self.symbols[callee].called_from_other_file = true;
            }
        }
    }

    fn find_siblings(&mut self) {
        let functions = self.functions();
        for id in functions.iter().copied() {
            let symbol = &self.symbols[id];
            let end = symbol.size.and_then(|s| symbol.address.checked_add(s));
            self.symbols[id].next = end
                .and_then(|end| self.at_address(end))
                .filter(|next| self.symbols[*next].is_function());
        }
        for id in functions {
            if let Some(next) = self.symbols[id].next {
                self.symbols[next].previous = Some(id);
            }
        }
    }

    pub(super) fn flag_float_functions(&mut self) {
        let is_float = |name: &str| {
            name == "__addsf3"
                || name
                    .strip_prefix("__aeabi_")
                    .is_some_and(|rest| rest.starts_with('f') || rest.contains("2f"))
        };
        for id in 0..self.symbols.len() {
            let calls = self.symbols[id]
                .callees
                .iter()
                .any(|callee| is_float(&self.symbols[*callee].name));
            if calls && self.symbols[id].is_function() {
                self.symbols[id].calls_float_function = true;
                let mut at = Some(self.symbols[id].file);
                while let Some(element) = at {
                    self.elements[element].calls_float_function = true;
                    at = self.elements[element].parent;
                }
            }
        }
    }

    /// Functions a user can mean by `name` or `file.c:name`; exact names last.
    pub fn find_functions(&self, wanted: &str) -> Vec<usize> {
        let (file, name) = match wanted.split_once(':') {
            Some((file, rest)) if file.contains('.') && !rest.starts_with(':') => {
                (Some(file.replace('\\', "/")), rest)
            }
            _ => (None, wanted),
        };
        let in_file = |s: &Symbol| {
            file.as_ref().map_or(true, |file| {
                s.path == *file || s.path.ends_with(&format!("/{file}"))
            })
        };
        let matching = |test: &dyn Fn(&Symbol) -> bool| -> Vec<usize> {
            (0..self.symbols.len())
                .filter(|id| self.symbols[*id].is_function())
                .filter(|id| in_file(&self.symbols[*id]) && test(&self.symbols[*id]))
                .collect()
        };
        let is_exact = |s: &Symbol| s.display_name == name || s.name == name;
        // GCC may have made copies such as `work.constprop.0`, even when
        // another file has a plain `work`. They come first in the list.
        let mut found = matching(&|s| {
            !is_exact(s)
                && (crate::elf::plain_name(&s.name) == name
                    || s.display_name.split(" [clone ").next() == Some(name))
        });
        found.extend(matching(&is_exact));
        if !found.is_empty() {
            return found;
        }
        // `Motor::start` for `Motor::start(int)`
        matching(&|s| {
            s.display_name
                .split_once('(')
                .is_some_and(|(before, _)| before == name)
        })
    }

    fn add_extra_calls(&mut self, calls: &[(String, String)]) -> Result<()> {
        for (caller, callee) in calls {
            let mut ends = [0; 2];
            for (end, name) in ends.iter_mut().zip([caller, callee]) {
                let mut found = self.find_functions(name);
                let plain = name
                    .rsplit_once(".c:")
                    .map_or(name.as_str(), |(_, name)| name);
                if found.iter().any(|id| self.symbols[*id].name == plain) {
                    found.retain(|id| self.symbols[*id].name == plain);
                }
                *end = match found[..] {
                    [only] => only,
                    [] => return Err(Error(format!("dynamic call: no function {name:?}"))),
                    _ => {
                        return Err(Error(format!(
                            "dynamic call: several functions are called {name:?}; use file.c:{name}"
                        )))
                    }
                };
            }
            self.add_call(ends[0], ends[1]);
            self.symbols[ends[0]].performs_indirect_call = false;
        }
        Ok(())
    }

    /// Names used by more than one function.
    pub fn repeated_names(&self) -> BTreeMap<&str, Vec<usize>> {
        let mut names: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (id, symbol) in self.symbols.iter().enumerate() {
            if symbol.is_function() {
                names.entry(&symbol.display_name).or_default().push(id);
            }
        }
        names.retain(|_, ids| ids.len() > 1);
        names
    }
}

/// Makes a path relative to one of `roots` or, failing that, turns `/x` into `x` and
/// `C:/x` into `C_x`. Then removes `.` and `..`.
fn clean_path(path: &str, roots: &[String]) -> String {
    let path = path.replace('\\', "/");
    let inside = roots.iter().find_map(|root| {
        let root = root.trim_end_matches('/');
        let start = path.get(..root.len())?;
        let same = if cfg!(windows) {
            start.eq_ignore_ascii_case(root)
        } else {
            start == root
        };
        let absolute = root.starts_with('/') || lines::has_drive(root);
        path[root.len()..]
            .strip_prefix('/')
            .filter(|_| same && absolute)
    });
    let relative = match inside {
        Some(inside) => inside.to_owned(),
        None if lines::has_drive(&path) => {
            format!("{}_{}", &path[..1], path[2..].trim_start_matches('/'))
        }
        None => path.trim_start_matches('/').to_owned(),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return UNKNOWN.to_owned();
    }
    parts.join("/")
}
