//! Stack sizes from `.su` files, and the deepest paths through the calls.

use super::collector::{base_name, Collector, Symbol};
use super::estimate::ESTIMATED;
use super::{lines, Mode};
use crate::graph::components;
use crate::su::without_number;
use crate::{Error, Result};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Everything below a function that makes its total uncertain.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gaps {
    pub unknown_stack: Vec<usize>,
    pub indirect_calls: Vec<usize>,
    pub dynamic_stack: Vec<usize>,
    pub recursion: Vec<usize>,
    /// Worked out from machine code. These do not make the total too low.
    pub estimated: Vec<usize>,
    /// The `.su` size was too low and has been corrected.
    pub corrected: Vec<usize>,
}

/// How well a `.su` line fits a symbol; larger is better. A matching name
/// comes first, then how much of the path agrees.
type Fit = (bool, usize, usize);

impl Collector {
    pub fn read_stack_usage(&mut self, dir: &Path) -> Result<()> {
        let mut files = Vec::new();
        find_su_files(dir, &mut files)?;
        let mut fits: HashMap<usize, (Fit, u64)> = HashMap::new();
        let mut unmatched = 0usize;
        // Lines whose function has no place in the debug information.
        let mut left: HashMap<String, Vec<(u64, String)>> = HashMap::new();
        if !self.symbols.iter().any(|s| s.raw_path.is_some()) {
            eprintln!("WARNING: the firmware has no source lines, so .su files cannot be matched; compile with -g");
        }
        for file in &files {
            let bytes = std::fs::read(file)
                .map_err(|e| Error(format!("cannot read {}: {e}", file.display())))?;
            for line in String::from_utf8_lossy(&bytes).lines() {
                let Some(usage) = lines::stack_usage(line, self.mode) else {
                    continue;
                };
                let matched = match self.mode {
                    Mode::Compat { .. } => self.assign_like_original(&usage),
                    Mode::Fixed => self.assign(&usage, file, &mut fits),
                };
                unmatched += usize::from(!matched);
                if !matched && self.mode == Mode::Fixed {
                    let found = (usage.size, usage.qualifiers.to_owned());
                    let name = without_number(usage.function).to_owned();
                    left.entry(name).or_default().push(found);
                }
            }
        }
        unmatched -= self.assign_by_name_alone(&left);
        if unmatched > 0 {
            eprintln!(
                "note: {unmatched} functions in .su files are not in the firmware (inlined, removed or not linked)"
            );
        }
        Ok(())
    }

    /// Version 0.8.0: the first symbol from a file with this name wins if the
    /// line or the name agrees. Folders are ignored.
    pub fn assign_like_original(&mut self, usage: &lines::Usage<'_>) -> bool {
        let file = base_name_any(usage.path);
        let simplified = lines::simplified(usage.function);
        let found = self.symbols.iter_mut().find(|s| {
            s.file_name() == file
                && (s.line == Some(usage.line)
                    || s.display_name == usage.function
                    || lines::simplified(&s.display_name) == simplified)
        });
        if let Some(symbol) = found {
            symbol.stack_size = Some(usage.size);
            symbol.stack_qualifiers = usage.qualifiers.to_owned();
            return true;
        }
        false
    }

    /// Compares whole paths, understands clone names, and prefers a matching
    /// name to a matching line. When copies cannot be told apart they all get
    /// the largest size.
    fn assign(
        &mut self,
        usage: &lines::Usage<'_>,
        su_file: &Path,
        fits: &mut HashMap<usize, (Fit, u64)>,
    ) -> bool {
        let file = base_name_any(usage.path);
        // `cd a && gcc util.c` records only `util.c`, but the .su file usually
        // sits in a folder with the right name.
        let beside = format!(
            "{}/{file}",
            su_file.parent().unwrap_or(Path::new("")).display()
        );
        let wanted = lines::simplified(without_number(usage.function));
        let in_file: Vec<(usize, Fit)> = (0..self.symbols.len())
            .filter(|id| self.symbols[*id].is_function())
            .filter(|id| self.symbols[*id].file_name() == file)
            .filter_map(|id| {
                let path = self.symbols[id].raw_path.as_deref()?;
                let shared = shared_tail(usage.path, path);
                // A folder that contradicts the symbol's rules it out.
                let conflict = shared < part_count(usage.path).min(part_count(path))
                    && is_relative(usage.path);
                (!conflict).then(|| (id, (false, shared, shared_tail(&beside, path))))
            })
            .collect();
        let by_name: Vec<(usize, Fit)> = in_file
            .iter()
            .copied()
            .filter(|(id, _)| {
                let name = &self.symbols[*id].display_name;
                let name = name.split(" [clone ").next().unwrap_or(name);
                lines::simplified(without_number(name)) == wanted
            })
            .map(|(id, (_, path, beside))| (id, (true, path, beside)))
            .collect();
        let candidates = if by_name.is_empty() {
            in_file
                .into_iter()
                .filter(|(id, _)| self.symbols[*id].line == Some(usage.line))
                // Every copy of a C++ template is listed on the same line.
                .filter(|(id, _)| !fits.get(id).is_some_and(|((named, ..), _)| *named))
                .collect()
        } else {
            by_name
        };
        let Some(best) = candidates.iter().map(|(_, fit)| *fit).max() else {
            return false;
        };
        for (id, fit) in candidates {
            if fit != best {
                continue;
            }
            let keep = fits
                .get(&id)
                .is_some_and(|(old, size)| *old > fit || (*old == fit && *size >= usage.size));
            if !keep {
                fits.insert(id, (fit, usage.size));
                self.symbols[id].stack_size = Some(usage.size);
                self.symbols[id].stack_qualifiers = usage.qualifiers.to_owned();
            }
        }
        true
    }

    /// GCC removes the line information of a function that it merged with an
    /// identical one. A name that is unique on both sides is still certain.
    fn assign_by_name_alone(&mut self, left: &HashMap<String, Vec<(u64, String)>>) -> usize {
        let mut count = 0;
        for (name, sizes) in left {
            let mut named = (0..self.symbols.len())
                .filter(|id| self.symbols[*id].is_function())
                .filter(|id| without_number(&self.symbols[*id].name) == name);
            let (Some(id), None) = (named.next(), named.next()) else {
                continue;
            };
            let symbol = &mut self.symbols[id];
            if let ([(size, qualifiers)], None, None) =
                (&sizes[..], &symbol.raw_path, symbol.stack_size)
            {
                symbol.stack_size = Some(*size);
                symbol.stack_qualifiers.clone_from(qualifiers);
                count += 1;
            }
        }
        count
    }

    pub fn build_call_trees(&mut self) {
        let functions = self.functions();
        if self.mode == Mode::Fixed {
            self.find_cycles(&functions);
        }
        let below = self.deepest(&functions, |c, id| &c.symbols[id].callees);
        let above = self.deepest(&functions, |c, id| &c.symbols[id].callers);
        for (id, result) in below {
            self.symbols[id].deepest_callee = result;
        }
        for (id, result) in above {
            self.symbols[id].deepest_caller = result;
        }
    }

    fn find_cycles(&mut self, functions: &[usize]) {
        let group = components(functions, |id| self.symbols[id].callees.clone());
        let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
        for id in functions {
            members.entry(group[id]).or_default().push(*id);
        }
        for ids in members.into_values().filter(|ids| ids.len() > 1) {
            for id in &ids {
                self.symbols[*id].cycle = ids.iter().copied().filter(|i| i != id).collect();
            }
        }
    }

    fn deepest<'a>(
        &'a self,
        functions: &[usize],
        neighbours: impl Fn(&'a Self, usize) -> &'a Vec<usize>,
    ) -> HashMap<usize, (u64, Option<usize>)> {
        match self.mode {
            Mode::Compat { .. } => self.deepest_like_original(functions, neighbours),
            Mode::Fixed => self.deepest_with_cycles(functions, neighbours),
        }
    }

    /// Treats the functions of a cycle as one, and counts each of them once.
    /// The result does not depend on where the search begins.
    fn deepest_with_cycles<'a>(
        &'a self,
        functions: &[usize],
        neighbours: impl Fn(&'a Self, usize) -> &'a Vec<usize>,
    ) -> HashMap<usize, (u64, Option<usize>)> {
        let exits = |id: usize| -> Vec<usize> {
            let cycle = &self.symbols[id].cycle;
            std::iter::once(id)
                .chain(cycle.iter().copied())
                .flat_map(|member| neighbours(self, member))
                .copied()
                .filter(|to| *to != id && !cycle.contains(to))
                .collect()
        };
        let mut done: HashMap<usize, (u64, Option<usize>)> = HashMap::new();
        for start in functions.iter().copied() {
            let mut stack = vec![(start, exits(start))];
            while let Some((id, targets)) = stack.last() {
                let id = *id;
                if !done.contains_key(&id) {
                    if let Some(to) = targets.iter().find(|to| !done.contains_key(to)) {
                        let to = *to;
                        stack.push((to, exits(to)));
                        continue;
                    }
                    // Even a total of zero is kept: the size may be unknown.
                    let best = targets.iter().map(|to| (done[to].0, *to)).max();
                    let total = self
                        .cycle_size(id)
                        .saturating_add(best.map_or(0, |(total, _)| total));
                    let result = (total, best.map(|(_, to)| to));
                    done.insert(id, result);
                    for member in &self.symbols[id].cycle {
                        done.insert(*member, result);
                    }
                }
                stack.pop();
            }
        }
        done
    }

    /// Stack of a function and of all others in the same cycle.
    fn cycle_size(&self, id: usize) -> u64 {
        std::iter::once(&id)
            .chain(&self.symbols[id].cycle)
            .filter_map(|id| self.symbols[*id].stack_size)
            .fold(0, u64::saturating_add)
    }

    /// The original's search: results are remembered and recursion is cut, so
    /// totals inside a cycle depend on where the search began.
    fn deepest_like_original<'a>(
        &'a self,
        functions: &[usize],
        neighbours: impl Fn(&'a Self, usize) -> &'a Vec<usize>,
    ) -> HashMap<usize, (u64, Option<usize>)> {
        struct Visit {
            id: usize,
            next: usize,
            best: (u64, Option<usize>),
        }
        let visit = |id| Visit {
            id,
            next: 0,
            best: (0, None),
        };
        let mut done: HashMap<usize, (u64, Option<usize>)> = HashMap::new();
        for start in functions.iter().copied() {
            if done.contains_key(&start) {
                continue;
            }
            let mut stack = vec![visit(start)];
            let mut open = HashSet::from([start]);
            while let Some(top) = stack.last_mut() {
                if let Some(to) = neighbours(self, top.id).get(top.next).copied() {
                    if let Some((total, _)) = done.get(&to) {
                        // Drops a callee whose total is zero, which hides
                        // callees without a known size.
                        if *total > top.best.0 {
                            top.best = (*total, Some(to));
                        }
                        top.next += 1;
                    } else if open.insert(to) {
                        stack.push(visit(to));
                    } else {
                        top.next += 1;
                    }
                    continue;
                }
                let own = self.symbols[top.id].stack_size.unwrap_or(0);
                done.insert(top.id, (top.best.0.saturating_add(own), top.best.1));
                open.remove(&top.id);
                stack.pop();
            }
        }
        done
    }

    /// The function itself, then the deepest path away from it.
    pub fn callee_path(&self, id: usize) -> Vec<usize> {
        let mut path = vec![id];
        path.extend(&self.symbols[id].cycle);
        self.follow(path, self.symbols[id].deepest_callee.1, |s| {
            s.deepest_callee.1
        })
    }

    /// Other functions in the same cycle belong to [`Self::callee_path`].
    pub fn caller_path(&self, id: usize) -> Vec<usize> {
        self.follow(vec![id], self.symbols[id].deepest_caller.1, |s| {
            s.deepest_caller.1
        })
    }

    fn follow(
        &self,
        mut path: Vec<usize>,
        mut at: Option<usize>,
        next: impl Fn(&Symbol) -> Option<usize>,
    ) -> Vec<usize> {
        while let Some(id) = at {
            path.push(id);
            path.extend(&self.symbols[id].cycle);
            at = next(&self.symbols[id]);
        }
        path
    }

    /// Deepest path through this function, from the first caller down.
    pub fn worst_case(&self, id: usize) -> u64 {
        let symbol = &self.symbols[id];
        // The function's own frame is part of both directions.
        let both = symbol
            .deepest_callee
            .0
            .saturating_add(symbol.deepest_caller.0);
        both.saturating_sub(self.cycle_size(id))
    }

    /// Functions whose stack use with everything they call is only a minimum.
    pub fn uncertain(&self) -> BTreeSet<usize> {
        let unsure = |s: &Symbol| {
            s.stack_size.is_none()
                || s.performs_indirect_call
                || s.stack_qualifiers == "dynamic"
                || s.calls_itself
                || !s.cycle.is_empty()
        };
        let functions = self.functions().into_iter();
        let mut queue: Vec<usize> = functions.filter(|id| unsure(&self.symbols[*id])).collect();
        let mut seen: BTreeSet<usize> = queue.iter().copied().collect();
        while let Some(at) = queue.pop() {
            for caller in &self.symbols[at].callers {
                if seen.insert(*caller) {
                    queue.push(*caller);
                }
            }
        }
        seen
    }

    /// Finds everything above or below `id` that makes its total uncertain.
    pub fn gaps(&self, id: usize) -> Gaps {
        let reach = |neighbours: fn(&Symbol) -> &Vec<usize>| {
            let mut seen = BTreeSet::from([id]);
            let mut queue = vec![id];
            while let Some(at) = queue.pop() {
                for to in neighbours(&self.symbols[at]) {
                    if seen.insert(*to) {
                        queue.push(*to);
                    }
                }
            }
            seen
        };
        let below = reach(|s| &s.callees);
        let mut all = reach(|s| &s.callers);
        all.extend(&below);
        let list = |ids: &BTreeSet<usize>, test: &dyn Fn(&Symbol) -> bool| {
            let found = ids.iter().copied();
            found.filter(|i| test(&self.symbols[*i])).collect()
        };
        Gaps {
            unknown_stack: list(&all, &|s| s.stack_size.is_none()),
            // Another call made by a caller does not add to this path.
            indirect_calls: list(&below, &|s| s.performs_indirect_call),
            dynamic_stack: list(&all, &|s| s.stack_qualifiers == "dynamic"),
            recursion: list(&all, &|s| s.calls_itself || !s.cycle.is_empty()),
            estimated: list(&all, &|s| s.stack_qualifiers == ESTIMATED),
            corrected: list(&all, &|s| s.su_size.is_some()),
        }
    }
}

fn base_name_any(path: &str) -> &str {
    base_name(path.rsplit('\\').next().unwrap_or(path))
}

fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.rsplit(['/', '\\']).filter(|p| !matches!(*p, "" | "."))
}

fn part_count(path: &str) -> usize {
    parts(path).take_while(|p| *p != "..").count()
}

fn is_relative(path: &str) -> bool {
    !path.starts_with(['/', '\\']) && !lines::has_drive(path)
}

/// Number of equal path components, counted from the end.
fn shared_tail(a: &str, b: &str) -> usize {
    parts(a)
        .zip(parts(b))
        .take_while(|(a, b)| {
            *a != ".."
                && if cfg!(windows) {
                    a.eq_ignore_ascii_case(b)
                } else {
                    a == b
                }
        })
        .count()
}

/// Files of a folder first, then its sub-folders, like Python's `os.walk`.
fn find_su_files(dir: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    let failed = |e| Error(format!("cannot read {}: {e}", dir.display()));
    let mut items = std::fs::read_dir(dir)
        .and_then(Iterator::collect::<std::io::Result<Vec<_>>>)
        .map_err(failed)?;
    items.sort_by_key(|item| item.file_name());
    let mut folders = Vec::new();
    for item in items {
        let path = item.path();
        if item.file_type().map_err(failed)?.is_dir() {
            folders.push(path);
        } else if path.extension().is_some_and(|e| e == "su") {
            found.push(path);
        }
    }
    folders.iter().try_for_each(|dir| find_su_files(dir, found))
}
