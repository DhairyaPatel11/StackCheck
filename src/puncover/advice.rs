//! Looks for places where the firmware could use less memory.
//!
//! These are leads, not orders: every size is measured, but only somebody who
//! reads the source can tell whether a change is right.

use super::collector::{Collector, Symbol};
use super::export;
use crate::elf::Elf;
use crate::json::{object, Value};
use crate::pointers;
use crate::render::clean;
use crate::report::Report;
use crate::verify::Status;
use crate::{tasks, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// How many leads of one kind to show, largest first.
const MOST: usize = 10;
const SMALLEST_TABLE: u64 = 32;
const SMALLEST_BUFFER: u64 = 1024;
const SMALLEST_FRAME: u64 = 256;
/// Smaller functions are not worth the trouble.
const SMALLEST_CODE: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Memory {
    /// Something is wrong; comes first.
    Danger,
    Ram,
    Flash,
    Stack,
}

impl Memory {
    pub fn name(self) -> &'static str {
        match self {
            Memory::Danger => "Fix first",
            Memory::Ram => "RAM",
            Memory::Flash => "Flash",
            Memory::Stack => "Stack",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lead {
    pub memory: Memory,
    /// Short name of the rule, for programs that read the JSON.
    pub rule: &'static str,
    /// Bytes involved. The most that can be saved, not a promise.
    pub bytes: Option<u64>,
    /// Functions or variables, as places in `Collector::symbols`.
    pub symbols: Vec<usize>,
    pub text: String,
}

struct Search<'a> {
    collector: &'a Collector,
    elf: &'a Elf,
    leads: Vec<Lead>,
}

/// All leads, most useful first. Needs firmware that StackCheck can read.
pub fn find(collector: &Collector) -> Vec<Lead> {
    let Some(elf) = &collector.memory else {
        return Vec::new();
    };
    let mut search = Search {
        collector,
        elf,
        leads: Vec::new(),
    };
    search.tasks();
    search.variables();
    search.build_options();
    search.libraries();
    search.unused();
    search.copies();
    search.frames();
    let mut leads = search.leads;
    leads.sort_by_key(|l| (l.memory, l.bytes.map_or(0, |b| u64::MAX - b)));
    leads
}

impl Search<'_> {
    fn add(
        &mut self,
        memory: Memory,
        rule: &'static str,
        bytes: Option<u64>,
        symbols: Vec<usize>,
        text: impl Into<String>,
    ) {
        self.leads.push(Lead {
            memory,
            rule,
            bytes,
            symbols,
            text: text.into(),
        });
    }

    fn functions(&self) -> impl Iterator<Item = (usize, &Symbol)> {
        let all = self.collector.symbols.iter().enumerate();
        all.filter(|(_, s)| s.is_function())
    }

    fn largest(mut found: Vec<(u64, usize)>) -> Vec<(u64, usize)> {
        found.sort_by_key(|(bytes, id)| (std::cmp::Reverse(*bytes), *id));
        found.truncate(MOST);
        found
    }

    /// Compares the stack of every RTOS task with what it needs.
    fn tasks(&mut self) {
        let Ok(rows) = self.task_rows() else {
            return; // not an RTOS, or not a Cortex-M
        };
        for (row, task) in &rows {
            let symbols: Vec<usize> = self
                .collector
                .at_address(u64::from(task.address))
                .into_iter()
                .collect();
            let (Some(stack), Some(needs)) = (row.stack, row.needs()) else {
                continue;
            };
            let created = clean(&row.created_by);
            if row.status() == Status::StackTooSmall {
                self.add(
                    Memory::Danger,
                    "task-stack-too-small",
                    Some(needs.saturating_sub(stack)),
                    symbols,
                    format!("This task has {stack} B of stack and needs {needs} B. Make it larger where {created} creates it."),
                );
            } else if row.status() == Status::Ok {
                // A quarter spare, but at least 64 bytes, in steps of 8.
                let enough = (needs + (needs / 4).max(64)).div_ceil(8) * 8;
                let heap = match task.rtos {
                    tasks::Rtos::FreeRtos => " With xTaskCreate this frees heap; make configTOTAL_HEAP_SIZE smaller to gain RAM.",
                    tasks::Rtos::Zephyr => "",
                };
                if stack >= enough + 128 {
                    self.add(
                        Memory::Ram,
                        "task-stack-too-large",
                        Some(stack - enough),
                        symbols,
                        format!("This task has {stack} B of stack and needs {needs} B. {enough} B would leave {} B spare; {created} creates it.{heap}", enough - needs),
                    );
                }
            }
        }
    }

    fn task_rows(&self) -> Result<Vec<(tasks::Row, tasks::Task)>> {
        let found = tasks::find(self.elf, &[])?;
        let (report, _) = export::stack_report(self.collector, &[], &found.found)?;
        let report = object([(
            "tag",
            object([("timestamp", "now".into()), ("stack_report", report)]),
        )]);
        let report = Report::parse(report.to_string().as_bytes(), None)?;
        // Strict, so that a task with unknown calls is never called too large.
        let pointers = pointers::find(self.elf, &[])?;
        let rows = tasks::check(self.elf, &found, Some(&report), None, &pointers, true)?;
        Ok(rows.into_iter().zip(found.found).collect())
    }

    fn variables(&mut self) {
        let parts = self.elf.memory_parts();
        let mut tables = Vec::new();
        let mut buffers = Vec::new();
        for (id, symbol) in self.collector.symbols.iter().enumerate() {
            let size = symbol.size.unwrap_or(0);
            let part = parts.iter().find(|p| {
                let offset = symbol.address.checked_sub(u64::from(p.address));
                offset.is_some_and(|o| o < p.size)
            });
            let (false, Some(part)) = (symbol.is_function() || size == 0, part) else {
                continue;
            };
            if part.ram && part.flash {
                // The C library's own data cannot be changed.
                let library = symbol.name.starts_with('_') || symbol.name == "impure_data";
                if size >= SMALLEST_TABLE && !library {
                    tables.push((size, id));
                }
            } else if part.ram && size >= SMALLEST_BUFFER {
                buffers.push((size, id));
            }
        }
        for (size, id) in Self::largest(tables) {
            self.add(
                Memory::Ram,
                "maybe-const",
                Some(size),
                vec![id],
                "Has start values, so it takes this much flash and RAM. If nothing writes to it, `const` keeps it out of RAM.",
            );
        }
        let stacks =
            tasks::find(self.elf, &[]).map_or(0, |t| t.found.iter().map(|t| t.stack).sum());
        for (size, id) in Self::largest(buffers) {
            let heap = self.collector.symbols[id].name == "ucHeap";
            let text = if heap {
                format!("The FreeRTOS heap. The stacks of the tasks found add up to {stacks} B; queues and task records come on top. xPortGetMinimumEverFreeHeapSize() tells how much was never used.")
            } else {
                "One of the largest variables. Check whether all of it is needed.".to_owned()
            };
            self.add(Memory::Ram, "large-buffer", Some(size), vec![id], text);
        }
    }

    fn build_options(&mut self) {
        let options = self.elf.compiler_options();
        let ours: Vec<&String> = options.iter().filter(|o| o.contains(" -m")).collect();
        let slow = |o: &&&String| !o.contains(" -O") || o.contains(" -O0");
        if ours.iter().any(|o| slow(&o)) {
            self.add(
                Memory::Flash,
                "not-optimised",
                None,
                Vec::new(),
                "Some files were compiled without optimisation. `-Os` usually makes code much smaller, and stacks too.",
            );
        }
        if ours.iter().any(|o| !o.contains(" -ffunction-sections")) {
            self.add(
                Memory::Flash,
                "no-function-sections",
                None,
                Vec::new(),
                "Some files were compiled without `-ffunction-sections`. With it, `-fdata-sections` and the linker option `-Wl,--gc-sections`, unused functions are left out.",
            );
        }
    }

    /// Library code that is easy to pull in by accident.
    fn libraries(&mut self) {
        const DOUBLE: [&str; 18] = [
            "__aeabi_dadd",
            "__aeabi_dsub",
            "__aeabi_dmul",
            "__aeabi_ddiv",
            "__aeabi_f2d",
            "__aeabi_d2f",
            "__aeabi_i2d",
            "__aeabi_ui2d",
            "__aeabi_d2iz",
            "__adddf3",
            "__subdf3",
            "__muldf3",
            "__divdf3",
            "__extendsfdf2",
            "__truncdfsf2",
            "__floatsidf",
            "__floatunsidf",
            "__fixdfsi",
        ];
        const PRINT: [&str; 8] = [
            "_vfprintf_r",
            "_svfprintf_r",
            "_vfiprintf_r",
            "_svfiprintf_r",
            "_printf_float",
            "_printf_i",
            "_dtoa_r",
            "_vfprintf_internal_r",
        ];
        for (rule, names, text) in [
            (
                "double-arithmetic",
                &DOUBLE[..],
                "Calculates in `double` with library code. If `float` is precise enough, write `1.0f` instead of `1.0` and `sinf` instead of `sin`.",
            ),
            (
                "printf",
                &PRINT[..],
                "The printf family. `--specs=nano.specs` links a smaller one; without `%f` it is smaller again.",
            ),
        ] {
            let library = |s: &Symbol| names.contains(&s.name.as_str());
            let found: Vec<usize> = self
                .functions()
                .filter(|(_, s)| library(s))
                .map(|(id, _)| id)
                .collect();
            if found.is_empty() {
                continue;
            }
            let bytes = found.iter().filter_map(|id| self.collector.symbols[*id].size);
            let bytes: u64 = bytes.sum();
            // Name the code that uses it, not the library.
            let callers: BTreeSet<usize> = found
                .iter()
                .flat_map(|id| &self.collector.symbols[*id].callers)
                .copied()
                .filter(|id| {
                    let caller = &self.collector.symbols[*id];
                    !library(caller) && !caller.name.starts_with("__")
                })
                .collect();
            let shown = if callers.is_empty() {
                found
            } else {
                callers.into_iter().take(MOST).collect()
            };
            self.add(Memory::Flash, rule, Some(bytes), shown, text);
        }
    }

    /// Functions that nothing calls and whose address is stored nowhere.
    fn unused(&mut self) {
        let stored = self.elf.stored_code_addresses();
        let (low, high) = self.elf.immediate_halves();
        let mentioned = |address: u32| {
            let value = address | 1;
            stored.contains(&address)
                || low.contains(&(value as u16)) && high.contains(&((value >> 16) as u16))
        };
        let functions = self.elf.functions.iter();
        let functions = functions.filter(|f| f.size >= SMALLEST_CODE);
        let functions: BTreeMap<u32, u64> =
            functions.map(|f| (f.address, u64::from(f.size))).collect();
        let found = self.functions().filter_map(|(id, s)| {
            let address = u32::try_from(s.address).ok()? & !1;
            // Library code cannot be changed, and one part may run into the next.
            s.raw_path.as_ref()?;
            let quiet = s.callers.iter().all(|caller| *caller == id)
                && address != self.elf.entry
                && s.name != "main"
                && !mentioned(address);
            // Tables of addresses are not functions, though Puncover lists them.
            let size = *functions.get(&address).filter(|_| quiet)?;
            Some((size, id))
        });
        let found = Self::largest(found.collect());
        for (size, id) in found {
            self.add(
                Memory::Flash,
                "maybe-unused",
                Some(size),
                vec![id],
                "Nothing seems to call this function. Remove it if that is right, or let the linker do it.",
            );
        }
    }

    /// Functions made of exactly the same bytes.
    fn copies(&mut self) {
        let mut groups: BTreeMap<(&[u8], Vec<usize>), Vec<usize>> = BTreeMap::new();
        for function in &self.elf.functions {
            let id = self.collector.at_address(u64::from(function.address));
            let (Some(id), Some(code)) = (id, self.elf.code(function)) else {
                continue;
            };
            if function.size < SMALLEST_CODE {
                continue;
            }
            // The same call instruction leads elsewhere from another address.
            let mut calls = self.collector.symbols[id].callees.clone();
            calls.sort_unstable();
            let group = groups.entry((code, calls)).or_default();
            if !group.contains(&id) {
                group.push(id);
            }
        }
        let mut found: Vec<(u64, Vec<usize>)> = groups
            .into_iter()
            .filter(|(_, ids)| {
                let known = |id: &&usize| self.collector.symbols[**id].raw_path.is_some();
                ids.iter().filter(known).count() > 1
            })
            .map(|((code, _), ids)| (code.len() as u64 * (ids.len() as u64 - 1), ids))
            .collect();
        found.sort_by_key(|(bytes, ids)| (std::cmp::Reverse(*bytes), ids.clone()));
        for (bytes, mut ids) in found.into_iter().take(MOST) {
            ids.truncate(MOST);
            self.add(
                Memory::Flash,
                "identical-code",
                Some(bytes),
                ids,
                "These functions have the same machine code. One shared function is enough.",
            );
        }
    }

    fn frames(&mut self) {
        let large = self.functions().filter_map(|(id, s)| {
            let size = s.stack_size.filter(|size| *size >= SMALLEST_FRAME)?;
            Some((size, id))
        });
        let large = Self::largest(large.collect());
        for (size, id) in large {
            self.add(
                Memory::Stack,
                "large-frame",
                Some(size),
                vec![id],
                "Keeps this much on the stack, so every task that calls it needs a larger one. Try a smaller buffer or work in pieces. A `static` buffer moves it to RAM, but then only one task may use the function.",
            );
        }
    }
}

/// `src/sensor.c:12`, or nothing if the file is not known.
pub fn place(symbol: &Symbol) -> Option<String> {
    if symbol.path.is_empty() || symbol.path.contains("<unknown>") {
        return None;
    }
    Some(match symbol.line {
        Some(line) => format!("{}:{line}", symbol.path),
        None => symbol.path.clone(),
    })
}

pub fn text(collector: &Collector, leads: &[Lead]) -> String {
    let mut out = String::new();
    if leads.is_empty() {
        out += "Nothing found that could use less memory.\n";
        return out;
    }
    for (index, lead) in leads.iter().enumerate() {
        let bytes = lead.bytes.map_or(String::new(), |b| format!(" {b} B"));
        let _ = write!(out, "[{}{bytes}]", lead.memory.name());
        let names = lead.symbols.iter().map(|id| {
            let symbol = &collector.symbols[*id];
            let place = place(symbol).map_or(String::new(), |p| format!(" ({p})"));
            clean(&format!("{}{place}", symbol.display_name))
        });
        let names: Vec<String> = names.collect();
        let _ = writeln!(out, " {}", names.join(", "));
        // Explain once below several leads of the same kind.
        let next = leads.get(index + 1);
        if !next.is_some_and(|n| (n.rule, &n.text) == (lead.rule, &lead.text)) {
            let _ = writeln!(out, "  {}\n", lead.text);
        }
    }
    out += "These are places to look at. Sizes are the most that a change can save.\n";
    out
}

pub fn value(collector: &Collector, leads: &[Lead]) -> Value {
    let leads = leads.iter().map(|lead| {
        let symbols = lead.symbols.iter().map(|id| {
            let symbol = &collector.symbols[*id];
            object([
                ("name", clean(&symbol.display_name).into()),
                ("place", place(symbol).map(|p| clean(&p)).into()),
                ("bytes", symbol.size.into()),
                ("stack_bytes", symbol.stack_size.into()),
            ])
        });
        object([
            ("memory", lead.memory.name().into()),
            ("rule", lead.rule.into()),
            ("bytes", lead.bytes.into()),
            ("symbols", symbols.collect::<Vec<_>>().into()),
            ("text", lead.text.clone().into()),
        ])
    });
    object([("leads", leads.collect::<Vec<_>>().into())])
}
