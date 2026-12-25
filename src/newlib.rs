//! The heap of newlib, the C library of ARM GCC. It calls `__malloc_lock`
//! around everything, but its own version of that does nothing: the project or
//! the RTOS must supply one, or two tasks destroy the heap for each other.

use crate::calls::CallGraph;
use crate::constants;
use crate::constants::growth;
pub use crate::constants::growth::{Growth, Limit};
use crate::elf::{puncover_name, Elf, Function};
use crate::places::along;
use crate::tasks::{Row, Rtos, Tasks};
use crate::verify::{Issue, Status};
use std::collections::{BTreeMap, HashMap, VecDeque};

/// What a project calls. The library itself uses `_malloc_r` and so on, often
/// only for cases that never happen, such as in `snprintf`.
const USES: [&str; 4] = ["malloc", "calloc", "realloc", "free"];
/// Memory for `%f` in `printf` and `scanf`
const FLOATS: &str = "_Balloc";
const NOTHING: u16 = 0x4770; // bx lr
const SWITCH_OFF: u16 = 0xb672; // cpsid i

/// Parts of the names of functions that lock something.
const LOCKS: [&str; 6] = [
    "mutex",
    "semaphore",
    "suspendall",
    "entercritical",
    "_lock",
    "disable_irq",
];

/// How a task gets to the heap.
struct Use {
    path: Vec<u32>,
    /// It goes through a function that also locks something.
    guarded: bool,
}

/// Only runs when an exception is thrown or the program ends.
fn rare(name: &str) -> bool {
    [
        "__cxa_",
        "_ZN9__gnu_cxx",
        "_ZN10__cxxabiv1",
        "_ZSt",
        "__register_exitproc",
        "abort",
    ]
    .iter()
    .any(|start| name.starts_with(start))
}

fn is_empty(elf: &Elf, function: &Function) -> bool {
    let code = elf.code(function).unwrap_or_default();
    code.get(..2) == Some(&NOTHING.to_le_bytes())
}

/// How `_sbrk` limits the heap. `None` without one, or if that is not clear.
pub fn growth(elf: &Elf) -> Option<Growth> {
    let function = elf.functions.iter().find(|f| f.name == "_sbrk")?;
    growth::growth(elf, function, &elf.stored_code_addresses())
}

/// In a task, the stack pointer is that of the task. Many versions of `_sbrk`
/// compare with it, and the stacks of tasks lie before the heap.
fn stuck(elf: &Elf, users: &[(usize, Use)], rows: &mut [Row], names: &str) {
    let Some((first, how)) = users.first() else {
        return;
    };
    let Some(growth) = growth(elf).filter(|g| g.limit == Limit::StackPointer) else {
        return;
    };
    let ram = 0x1000_0000..0x4000_0000;
    let mut variables = elf.objects.iter().filter(|(at, _)| ram.contains(at));
    let before = growth
        .start
        .is_some_and(|start| variables.all(|(at, size)| at.saturating_add(*size) <= start));
    // heap_5.c gets its memory as an address.
    let named = |name: &str| elf.functions.iter().any(|f| f.name == name);
    let verb = if users.len() > 1 { "use" } else { "uses" };
    if before && !named("vPortDefineHeapRegions") {
        let path = along(elf, &how.path);
        rows[*first].issues.push(
            Issue::new(
                Status::HeapStuck,
                format!(
                    "{names} {verb} malloc, but in a task it cannot get new memory and returns \
                     NULL. _sbrk only gives memory below the stack pointer, and the stack of a \
                     task lies before the heap. Compare with the end of the heap in _sbrk instead, \
                     or use pvPortMalloc."
                ),
            )
            .after(path),
        );
    } else {
        rows[*first].notes.push(format!(
            "{names} {verb} malloc, and _sbrk compares with the stack pointer. In a task that is \
             the wrong stack, so malloc may fail, or not notice that the memory is full."
        ));
    }
}

/// Adds a result to `rows`, which belong to `tasks.found` in the same order.
pub fn check(elf: &Elf, tasks: &Tasks, graph: &CallGraph<'_>, rows: &mut [Row]) {
    let functions: BTreeMap<u32, &Function> =
        elf.functions.iter().map(|f| (f.address, f)).collect();
    let name = |address: u32| functions.get(&address).map_or("?", |f| f.name.as_str());
    let locking = |address: u32| {
        let callees = graph.callees(address);
        let named = callees.iter().any(|to| {
            let name = name(*to).to_lowercase();
            LOCKS.iter().any(|lock| name.contains(lock))
        });
        let function = functions.get(&address);
        named || function.is_some_and(|f| constants::has(elf, f, SWITCH_OFF))
    };
    // The first way that is not guarded, or any.
    let using = |start: u32, wanted: &dyn Fn(&str) -> bool| {
        let mut before: HashMap<u32, Option<u32>> = HashMap::from([(start, None)]);
        let mut queue = VecDeque::from([start]);
        let mut found: Option<Use> = None;
        while let Some(at) = queue.pop_front() {
            for to in graph.callees(at) {
                let called = puncover_name(name(to));
                if wanted(called) {
                    let guarded = locking(at);
                    if found.is_none() || !guarded {
                        let mut path = vec![to, at];
                        while let Some(Some(caller)) = before.get(&path[path.len() - 1]) {
                            path.push(*caller);
                        }
                        path.reverse();
                        found = Some(Use { path, guarded });
                    }
                    if !guarded {
                        return found;
                    }
                } else if !rare(called) && !before.contains_key(&to) {
                    before.insert(to, Some(at));
                    queue.push_back(to);
                }
            }
        }
        found
    };
    let all = |wanted: &dyn Fn(&str) -> bool| -> Vec<(usize, Use)> {
        let tasks = tasks.found.iter().enumerate();
        tasks
            .filter_map(|(n, t)| Some((n, using(t.address, wanted)?)))
            .collect()
    };
    let names = |users: &[(usize, Use)]| -> String {
        let mut names: Vec<String> = users.iter().map(|(n, _)| tasks.found[*n].label()).collect();
        let last = names.pop().unwrap_or_default();
        match names.is_empty() {
            true => last,
            false => format!("{} and {last}", names.join(", ")),
        }
    };

    let users = all(&|name| USES.contains(&name));
    let freertos = |n: usize| tasks.found[n].rtos == Rtos::FreeRtos;
    if users.iter().all(|(n, _)| freertos(*n)) {
        stuck(elf, &users, rows, &names(&users));
    }
    let mut locks = functions.values().filter(|f| f.name == "__malloc_lock");
    let Some(lock) = locks.next() else { return };
    let unlocked = is_empty(elf, lock)
        || match graph.callees(lock.address)[..] {
            [only] => functions.get(&only).is_some_and(|f| is_empty(elf, f)),
            _ => false,
        };
    if !unlocked {
        return;
    }
    if let [_, _, ..] = users[..] {
        let open = users.iter().find(|(_, how)| !how.guarded);
        let Some((first, how)) = open else {
            // The function that locks is the last before the heap.
            let mut places = users.iter().map(|(_, u)| name(u.path[u.path.len() - 2]));
            // heap_3.c of FreeRTOS does it right.
            let Some(place) =
                places.find(|p| !["pvPort", "vPort"].iter().any(|s| p.starts_with(s)))
            else {
                return;
            };
            rows[users[0].0].notes.push(format!(
                "{} use the C library's heap, which has no lock. {place} seems to lock it; check \
                 that every use goes through there.",
                names(&users)
            ));
            return;
        };
        let path: Vec<&str> = how.path.iter().map(|a| name(*a)).collect();
        rows[*first].issues.push(Issue::new(Status::HeapNotLocked, format!(
                "{} use the C library's heap ({}), but __malloc_lock does nothing. If one interrupts \
                 the other there, the heap is destroyed. Write __malloc_lock and __malloc_unlock \
                 with vTaskSuspendAll and xTaskResumeAll, or use the heap of the RTOS everywhere.",
                names(&users),
                path.join(" -> ")
            )).after(along(elf, &how.path)));
        return;
    }
    let users = all(&|name| name == FLOATS);
    if let [_, _, ..] = users[..] {
        rows[users[0].0].notes.push(format!(
            "{} use functions such as printf. With %f these need the C library's heap, which has no \
             lock: __malloc_lock does nothing.",
            names(&users)
        ));
    }
}
