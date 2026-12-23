//! FreeRTOS tasks whose function can return. There is nothing to return to:
//! the kernel sends such a task to `prvTaskExitError`, which switches the
//! interrupts off and stops everything.

use crate::calls::CallGraph;
use crate::constants::{self, Known};
use crate::elf::{puncover_name, Elf, Function};
use crate::pointers::Pointers;
use crate::tasks::{Row, Rtos, Tasks};
use crate::verify::{Issue, Status};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Deletes the task that is given, or itself with 0.
const DELETE: [&str; 3] = ["vTaskDelete", "MPU_vTaskDelete", "osThreadTerminate"];
/// Come back somewhere else, which the machine code does not show.
const ELSEWHERE: [&str; 2] = ["longjmp", "_longjmp"];
/// Where a returning task ends up in FreeRTOS's code for Cortex-M.
const ERROR: &str = "prvTaskExitError";
/// Rounds until it is settled which functions return.
const ROUNDS: usize = 30;

struct Firmware<'a> {
    elf: &'a Elf,
    functions: BTreeMap<u32, Function>,
    stored: BTreeSet<u32>,
    /// Calls that delete a task: whether it is certainly the running one.
    deletes: HashMap<u32, Option<bool>>,
    /// Targets of calls through pointers, if all are known.
    known: HashMap<u32, &'a BTreeSet<u32>>,
    /// Calls to a constant address in a register
    far: HashMap<u32, u32>,
}

impl Firmware<'_> {
    /// Where `function` returns to its caller. `returning` are the functions
    /// known to do so. If something is not known, `doubt` is the answer.
    fn exit(&self, function: u32, returning: &BTreeSet<u32>, doubt: bool) -> Option<u32> {
        let Some(code) = self.functions.get(&function).filter(|f| f.size > 0) else {
            return doubt.then_some(function);
        };
        let comes_back = |at: u32, to: Option<u32>| {
            if let Some(itself) = self.deletes.get(&at) {
                return itself.map_or(doubt, |itself| !itself);
            }
            match to.or_else(|| self.far.get(&at).copied()) {
                Some(to) => returning.contains(&to),
                None => match self.known.get(&at) {
                    Some(targets) => targets.iter().any(|to| returning.contains(to)),
                    None => doubt,
                },
            }
        };
        let table = |to: u32| {
            let name = &self.functions.get(&to)?.name;
            name.strip_prefix("__gnu_thumb1_case_").map(str::to_owned)
        };
        constants::exit(self.elf, code, &self.stored, &comes_back, &table, doubt)
    }

    /// All of `wanted` that can return.
    fn returning(&self, wanted: &BTreeSet<u32>, doubt: bool) -> BTreeSet<u32> {
        let mut found = BTreeSet::new();
        for round in 0.. {
            let open: Vec<u32> = wanted.difference(&found).copied().collect();
            if doubt && round == ROUNDS {
                found.extend(open);
                break;
            }
            let before = found.len();
            for function in open {
                if self.exit(function, &found, doubt).is_some() {
                    found.insert(function);
                }
            }
            if found.len() == before || round == ROUNDS {
                break;
            }
        }
        found
    }
}

/// Adds a result to `rows`, which belong to `tasks.found` in the same order.
pub fn check(
    elf: &Elf,
    tasks: &Tasks,
    graph: &CallGraph<'_>,
    pointers: &Pointers,
    rows: &mut [Row],
) {
    let of_freertos = || tasks.found.iter().filter(|t| t.rtos == Rtos::FreeRtos);
    let mut wanted = BTreeSet::new();
    for task in of_freertos() {
        wanted.extend(graph.reachable(task.address).0);
    }
    if wanted.is_empty() {
        return;
    }
    let sizes = elf.code_sizes();
    let mut functions: BTreeMap<u32, Function> = BTreeMap::new();
    for function in &elf.functions {
        functions
            .entry(function.address)
            .or_insert_with(|| Function {
                size: sizes.get(&function.address).copied().unwrap_or(0),
                ..function.clone()
            });
    }
    let named = |wanted: &[&str]| -> BTreeSet<u32> {
        let is = |f: &&Function| wanted.contains(&puncover_name(&f.name));
        elf.functions.iter().filter(is).map(|f| f.address).collect()
    };
    let (delete, elsewhere) = (named(&DELETE), named(&ELSEWHERE));
    let stored = elf.stored_code_addresses();
    let (mut deletes, mut far) = (HashMap::new(), HashMap::new());
    for function in wanted.iter().filter_map(|at| functions.get(at)) {
        for site in constants::sites(elf, function, &stored, &|_| false) {
            if site.through_register {
                far.insert(site.address, site.to);
            }
            if delete.contains(&site.to) {
                let itself = match site.arguments[0] {
                    Known::Const(value) => Some(value == 0),
                    _ => None,
                };
                deletes.insert(site.address, itself);
            } else if elsewhere.contains(&site.to) {
                deletes.insert(site.address, Some(true));
            }
        }
    }
    let calls = pointers.calls.iter().filter(|call| call.complete);
    let firmware = Firmware {
        elf,
        functions,
        stored,
        deletes,
        known: calls.map(|call| (call.address, &call.targets)).collect(),
        far,
    };
    let certain = firmware.returning(&wanted, false);
    let possible = firmware.returning(&wanted, true);
    let stops = elf.functions.iter().any(|f| f.name.starts_with(ERROR));
    for (task, row) in tasks.found.iter().zip(rows) {
        if task.rtos != Rtos::FreeRtos {
            continue;
        }
        let name = &task.entry;
        if let Some(at) = firmware.exit(task.address, &certain, false) {
            let message = if stops {
                format!(
                    "{name} can return, which FreeRTOS does not allow: it then calls {ERROR}, \
                     which stops the whole firmware. End it with vTaskDelete(NULL)."
                )
            } else {
                format!(
                    "{name} can return, which FreeRTOS does not allow. End it with \
                     vTaskDelete(NULL)."
                )
            };
            if stops {
                let issue = Issue::new(Status::TaskReturns, message);
                row.issues.push(issue.after(vec![at]));
            } else {
                row.notes.push(message);
            }
        } else if firmware.exit(task.address, &possible, true).is_some() {
            row.notes.push(format!(
                "It could not be settled whether {name} can return, which FreeRTOS does not allow."
            ));
        }
    }
}
