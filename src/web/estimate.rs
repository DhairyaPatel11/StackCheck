//! Stack size of functions that have no `.su` line, such as `memcpy`, taken
//! from their ARM machine code.
//!
//! The result is an upper limit: the deepest the stack pointer can go on any
//! path through the function. Where no limit can be proven, the size stays
//! unknown.

use super::collector::{Collector, Symbol};
use super::lines;
use std::collections::{HashMap, HashSet};

pub const ESTIMATED: &str = "estimated";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Estimate {
    pub size: u64,
    /// Functions it continues in without calling them: by falling through its
    /// end, or by a jump into their middle.
    pub continues_in: Vec<usize>,
    /// Leaves through an address in a register.
    pub indirect: bool,
}

/// What an instruction does to the stack pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Nothing,
    Grows(u64),
    Shrinks(u64),
    /// Moves it in a way that cannot be followed.
    Lost,
}

/// One instruction.
struct Step<'a> {
    at: u64,
    name: &'a str,
    operands: &'a str,
    line: &'a str,
    effect: Effect,
    jump: Jump,
    /// Destinations read from a jump table.
    table: Vec<u64>,
}

impl Collector {
    /// Fills in missing sizes. Compiler output always takes precedence.
    pub fn estimate_missing(&mut self) {
        let missing: Vec<(usize, Estimate)> = self
            .functions()
            .into_iter()
            .filter(|id| self.symbols[*id].stack_size.is_none())
            .filter_map(|id| Some((id, self.estimate(id)?)))
            .collect();
        for (id, estimate) in missing {
            let symbol = &mut self.symbols[id];
            symbol.stack_size = Some(estimate.size);
            symbol.stack_qualifiers = ESTIMATED.to_owned();
            symbol.performs_indirect_call |= estimate.indirect;
            for next in estimate.continues_in {
                self.add_call(id, next);
            }
        }
    }

    /// GCC's `.su` sizes leave out the argument registers that a function saves
    /// next to its stack arguments, such as those of `printf`.
    pub fn count_saved_arguments(&mut self) {
        if self.riscv {
            return;
        }
        for id in self.functions() {
            let Some(known) = self.symbols[id].stack_size else {
                continue;
            };
            let real = match self.estimate(id) {
                Some(estimate) => estimate.size,
                None => known.saturating_add(saved_arguments(&self.symbols[id].asm)),
            };
            if real > known {
                let symbol = &mut self.symbols[id];
                symbol.su_size = Some(known);
                symbol.stack_size = Some(real);
            }
        }
    }

    pub fn estimate(&self, id: usize) -> Option<Estimate> {
        if self.riscv {
            return None;
        }
        let symbol = &self.symbols[id];
        // Unnamed code may follow a function, and a name inside it splits it.
        let size = symbol.size?;
        let size = symbol.declared_size.map_or(size, |real| real.min(size));
        let end = symbol.address.checked_add(size)?;
        let mut out = Estimate::default();
        let words: HashMap<u64, i64> = symbol.asm.iter().filter_map(|l| word(l)).collect();
        let mut code: Vec<Step> = Vec::new();
        for line in &symbol.asm {
            let Some((at, name, operands)) = lines::decoded(line) else {
                if lines::has_address(line) {
                    return None;
                }
                continue;
            };
            if name.starts_with('.') || !(symbol.address..end).contains(&at) {
                continue;
            }
            let before = code.iter().rev().find(|s| !frees_stack(s.name, s.operands));
            let before = before.map(|s| (s.name, s.operands));
            let jump = jump(name, operands, before)?;
            if let Jump::To { target, base } = jump {
                // Jumps to the start of a function are known calls.
                if !(symbol.address..end).contains(&target) {
                    let to = self.function_at(base)?;
                    if base != target {
                        out.continues_in.push(to);
                    }
                }
            }
            out.indirect |= jump == Jump::Indirect;
            code.push(Step {
                at,
                name,
                operands,
                line,
                effect: effect(name, operands),
                jump,
                table: Vec::new(),
            });
        }
        self.resolve_tables(&mut code, &words)?;
        resolve_frames(&mut code, &words);
        out.size = deepest(&code)?;
        // Functions are padded with zeros, which decode as `movs r0, r0`.
        if !code.iter().rev().find(|s| !s.is_padding())?.is_end(true) {
            out.continues_in.push(self.function_at(end)?);
        }
        Some(out)
    }

    /// Reads where the jump tables lead. `None` if one is not understood.
    fn resolve_tables(&self, code: &mut [Step<'_>], words: &HashMap<u64, i64>) -> Option<()> {
        if !code.iter().any(|s| s.jump == Jump::Table) {
            return Some(());
        }
        let known: HashSet<u64> = code.iter().map(|s| s.at).collect();
        // The second pass confirms that no table leads into the middle of the
        // code that computes a table address.
        let mut found = Vec::new();
        for _ in 0..2 {
            let targets = Targets::of(code);
            let mut tables = Vec::new();
            for index in 0..code.len() {
                if code[index].jump == Jump::Table {
                    let base = table_address(code, index, words, &targets)?;
                    tables.push((index, self.table(base, &known)?));
                }
            }
            for (index, table) in &tables {
                code[*index].table.clone_from(table);
            }
            found.push(tables);
        }
        (found[0] == found[1]).then_some(())
    }

    /// Entries up to the first that is not an instruction of this function.
    fn table(&self, base: u64, known: &HashSet<u64>) -> Option<Vec<u64>> {
        let memory = self.memory.as_ref()?;
        let table: Vec<u64> = (0..4096)
            .map_while(|i| memory.word(u32::try_from(base + 4 * i).ok()?))
            .map(|word| u64::from(word & !1))
            .take_while(|target| known.contains(target))
            .collect();
        (!table.is_empty()).then_some(table)
    }

    fn function_at(&self, address: u64) -> Option<usize> {
        self.at_address(address)
            .filter(|id| Symbol::is_function(&self.symbols[*id]))
    }
}

/// Bytes of argument registers saved before the frame that GCC reports:
/// `push {r2, r3}`, or `sub sp, #8` followed by a push.
fn saved_arguments(asm: &[String]) -> u64 {
    let mut code = asm.iter().filter_map(|line| lines::decoded(line));
    let Some((_, name, operands)) = code.next() else {
        return 0;
    };
    let Effect::Grows(bytes) = effect(name, operands) else {
        return 0;
    };
    let registers = ["{r0, r1, r2, r3}", "{r1, r2, r3}", "{r2, r3}", "{r3}"];
    let pushed = plain(name) == "push" && registers.contains(&operands);
    let single = plain(name) == "str" && operands == "r3, [sp, #-4]!";
    let reserved = plain(name) == "sub"
        && bytes <= 16
        && code.next().is_some_and(|(_, name, operands)| {
            name.starts_with("push") || name.starts_with("stmdb") && operands.starts_with("sp!")
        });
    if pushed || single || reserved {
        bytes
    } else {
        0
    }
}

/// A constant between the code: `  98:\t00000930 \t.word\t0x00000930`
fn word(line: &str) -> Option<(u64, i64)> {
    let (at, name, value) = lines::decoded(line)?;
    let value = u32::from_str_radix(value.strip_prefix("0x")?, 16).ok()?;
    (name == ".word").then_some((at, i64::from(value as i32)))
}

/// Places inside a function that jumps lead to.
struct Targets {
    known: HashSet<u64>,
    /// There are others, which are not listed.
    hidden: bool,
}

impl Targets {
    fn of(code: &[Step<'_>]) -> Self {
        let mut known: HashSet<u64> = code.iter().flat_map(|s| s.table.clone()).collect();
        for step in code {
            if let Jump::To { target, .. } = step.jump {
                known.insert(target);
            }
        }
        Self {
            known,
            hidden: code.iter().any(Step::is_hidden_table),
        }
    }
}

/// The constant in a register just before `code[index]`. Only follows straight
/// code that nothing can jump into.
fn constant(
    code: &[Step<'_>],
    index: usize,
    register: &str,
    words: &HashMap<u64, i64>,
    targets: &Targets,
) -> Option<i64> {
    let mut shift = 0;
    let mut entered = targets.hidden || targets.known.contains(&code[index].at);
    for step in code[..index].iter().rev() {
        if entered || step.jump != Jump::None {
            return None;
        }
        entered = targets.known.contains(&step.at);
        let operands = step.operands;
        let Some(source) = operands.strip_prefix(&format!("{register}, ")) else {
            if step.may_change(register) {
                return None;
            }
            continue;
        };
        // The address that objdump works out: `; (980 <f+0x8>)`
        let noted = |before: &str| {
            let (_, note) = step.line.split_once(before)?;
            let digits = note.split([' ', ')']).next()?;
            u64::from_str_radix(digits, 16).ok()
        };
        let value = match plain(step.name) {
            "movw" | "mov" | "movs" => immediate(source)?,
            "ldr" if source.starts_with("[pc") => *words.get(&noted(" (")?)?,
            "add" | "addw" if source.starts_with("pc, #") => {
                i64::try_from(noted(&format!("(adr {register}, "))?).ok()?
            }
            "lsls" | "lsl" => {
                let by = immediate(source.strip_prefix(&format!("{register}, "))?)?;
                shift += u32::try_from(by).ok().filter(|by| *by < 32)?;
                continue;
            }
            // Comparisons and stores only read their first operand.
            "cmp" | "cmn" | "tst" | "teq" => continue,
            "str" | "strb" | "strh" if !step.may_change(register) => continue,
            _ => return None,
        };
        // Registers have 32 bits.
        let bits = u32::try_from(value & 0xffff_ffff).ok()?;
        let bits = bits.checked_shl(shift)?;
        return Some(i64::from(bits as i32));
    }
    None
}

/// Large frames go through a register: `ldr r4, [pc, #8]` then `add sp, r4`.
fn resolve_frames(code: &mut [Step<'_>], words: &HashMap<u64, i64>) {
    let targets = Targets::of(code);
    for index in 0..code.len() {
        let step = &code[index];
        let sign = match plain(step.name) {
            "add" => 1,
            "sub" => -1,
            _ => continue,
        };
        let Some(rest) = step.operands.strip_prefix("sp, ") else {
            continue;
        };
        let register = rest.strip_prefix("sp, ").unwrap_or(rest);
        if step.effect != Effect::Lost || !register.chars().all(char::is_alphanumeric) {
            continue;
        }
        if let Some(value) = constant(code, index, register, words, &targets) {
            code[index].effect = moves(sign * value);
        }
    }
}

/// Address of the table that `code[index]` jumps through.
fn table_address(
    code: &[Step<'_>],
    index: usize,
    words: &HashMap<u64, i64>,
    targets: &Targets,
) -> Option<u64> {
    let step = &code[index];
    let (_, source) = step.operands.split_once(", ")?;
    // `ldrls pc, [pc, r3, lsl #2]` in ARM code: the table is two words on.
    if step.name == "ldrls" && source.starts_with("[pc, ") && source.ends_with(", lsl #2]") {
        return Some(step.at + 8);
    }
    // `ldr r3, [r2, r3]` then `mov pc, r3`
    let (index, source) = if step.name == "mov" {
        let load = code.get(index.checked_sub(1)?)?;
        let from = load.operands.strip_prefix(&format!("{source}, "))?;
        let direct = plain(load.name) == "ldr" && !targets.known.contains(&step.at);
        (index - 1, direct.then_some(from)?)
    } else {
        // `ldr.w pc, [r0, r2, lsl #2]`
        (index, source.strip_suffix(", lsl #2]").map(|_| source)?)
    };
    let mut registers = source.strip_prefix('[')?.split([',', ']']);
    let (first, second) = (registers.next()?.trim(), registers.next()?.trim());
    let base = [first, second]
        .into_iter()
        .find_map(|r| constant(code, index, r, words, targets))?;
    // Addresses above 2 GB come out negative.
    Some(u64::from(base as u32))
}

/// Follows every path and returns the largest depth. `None` if the stack
/// pointer is lost, or a loop keeps growing the stack.
fn deepest(code: &[Step<'_>]) -> Option<u64> {
    let grown = |step: &Step<'_>| match step.effect {
        Effect::Grows(bytes) => Some(bytes),
        Effect::Lost => None,
        _ => Some(0),
    };
    // No path that ends can go deeper than everything together.
    let limit = code
        .iter()
        .map(grown)
        .try_fold(0u64, |sum, bytes| sum.checked_add(bytes?))?;
    let index: HashMap<u64, usize> = code.iter().enumerate().map(|(i, s)| (s.at, i)).collect();
    let mut depth: Vec<Option<u64>> = vec![None; code.len()];
    let mut queue = vec![(0, 0u64)];
    let mut result = 0;
    // The earliest hidden table and the depth there.
    let mut spread: Option<(usize, u64)> = None;
    while let Some((at, before)) = queue.pop() {
        let Some(step) = code.get(at) else {
            continue;
        };
        if depth[at].is_some_and(|known| known >= before) {
            continue;
        }
        depth[at] = Some(before);
        let after = match step.effect {
            Effect::Grows(bytes) => before + bytes,
            // `popne` may not happen.
            Effect::Shrinks(bytes) if step.is_certain() => before.saturating_sub(bytes),
            _ => before,
        };
        if after > limit {
            return None;
        }
        result = result.max(after);
        for target in &step.table {
            queue.push((*index.get(target)?, after));
        }
        if step.is_hidden_table() {
            // A jump table only leads forward; assume it leads everywhere.
            if !spread.is_some_and(|(from, depth)| from <= at && after <= depth) {
                spread = Some((at, after));
                queue.extend((at + 1..code.len()).map(|to| (to, after)));
            }
            continue;
        }
        if let Jump::To { target, .. } = step.jump {
            // Data or an unknown place inside the function gives no index.
            if (code[0].at..=code[code.len() - 1].at).contains(&target) {
                let recursion = target == code[0].at && lines::is_linking(step.line);
                if !recursion {
                    queue.push((*index.get(&target)?, after));
                }
            }
        }
        if !step.is_end(false) {
            queue.push((at + 1, after));
        }
    }
    // Code that no known path reaches may be entered from elsewhere, or a
    // table was not read to its end.
    let tables = code.iter().any(|s| !s.table.is_empty());
    let missed = code.iter().zip(&depth).any(|(step, depth)| {
        depth.is_none() && !step.is_padding() && (tables || grown(step) != Some(0))
    });
    (!missed).then_some(result)
}

/// Number after `#`. Hexadecimal is not used by objdump here.
fn immediate(text: &str) -> Option<i64> {
    text.trim().strip_prefix('#')?.parse().ok()
}

/// Effect of adding `change` to the stack pointer, which grows downwards.
fn moves(change: i64) -> Effect {
    match change {
        0 => Effect::Nothing,
        1.. => Effect::Shrinks(change.unsigned_abs()),
        _ => Effect::Grows(change.unsigned_abs()),
    }
}

fn plain(name: &str) -> &str {
    name.strip_suffix(".w")
        .or_else(|| name.strip_suffix(".n"))
        .unwrap_or(name)
}

/// Bytes in a register list such as `{r4, r5, lr}` or `{d8-d15}`.
fn list_size(operands: &str) -> Option<u64> {
    let list = operands.split_once('{')?.1.split_once('}')?.0;
    let mut total = 0;
    for item in list.split(',').map(str::trim) {
        let width = match item.chars().next()? {
            'q' => 16,
            'd' => 8,
            _ => 4,
        };
        let count = match item.split_once('-') {
            None => 1,
            Some((first, last)) => {
                let number = |r: &str| r.trim().get(1..)?.parse::<u64>().ok();
                number(last)?.checked_sub(number(first)?)? + 1
            }
        };
        total += width * count;
    }
    Some(total)
}

fn lists(operands: &str, register: &str) -> bool {
    let list = operands.split_once('{').map_or("", |(_, list)| list);
    list.split(|c: char| !c.is_alphanumeric())
        .any(|r| r == register)
}

fn effect(name: &str, operands: &str) -> Effect {
    let starts = |options: &[&str]| options.iter().any(|o| name.starts_with(o));
    let pushed = || list_size(operands).map_or(Effect::Lost, Effect::Grows);
    let popped = || list_size(operands).map_or(Effect::Lost, Effect::Shrinks);
    if starts(&["push", "vpush"]) {
        return pushed();
    }
    // Changes to the stack pointers of a Cortex-M, or a switch to another
    // stack. `CPSR_f` only sets the condition flags.
    if starts(&["msr"]) {
        let target = operands.split(',').next().unwrap_or("").to_uppercase();
        let special = ["MSP", "PSP", "CONTROL"];
        let mode = target.strip_prefix("CPSR").is_some_and(|f| f != "_F");
        if mode || special.iter().any(|s| target.contains(s)) {
            return Effect::Lost;
        }
    }
    if starts(&["cps"]) && operands.contains('#') {
        return Effect::Lost;
    }
    if starts(&["pop", "ldm"]) && lists(operands, "sp") {
        return Effect::Lost;
    }
    if starts(&["pop", "vpop"]) {
        return popped();
    }
    if operands.starts_with("sp!") {
        return if starts(&["stmdb", "stmfd", "vstmdb", "vstmfd"]) {
            pushed()
        } else if starts(&["ldmia", "ldmfd", "ldm.", "vldmia", "vldmfd"]) || name == "ldm" {
            popped()
        } else {
            Effect::Lost
        };
    }
    if let Some((_, address)) = operands.split_once("[sp") {
        // `[sp, #-8]!` and `[sp], #4` also move the stack pointer.
        let change = match address.split_once(']') {
            Some((offset, "!")) => offset.strip_prefix(',').and_then(immediate),
            Some(("", after)) if !after.is_empty() => after.strip_prefix(',').and_then(immediate),
            Some(_) => Some(0),
            None => None,
        };
        if change.is_none() {
            return Effect::Lost;
        }
        if !operands.starts_with("sp,") {
            return change.map_or(Effect::Lost, moves);
        }
    }
    let Some(rest) = operands.strip_prefix("sp,") else {
        return Effect::Nothing;
    };
    // `sp` as the first operand is the result, except in these.
    if starts(&["cmp", "cmn", "tst", "teq", "str", "stm"]) {
        return Effect::Nothing;
    }
    let rest = rest.trim();
    let value = immediate(rest.strip_prefix("sp,").unwrap_or(rest));
    match value {
        Some(value) if starts(&["sub"]) => moves(-value),
        Some(value) if starts(&["add"]) => moves(value),
        _ => Effect::Lost,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Jump {
    None,
    Return,
    Indirect,
    /// Through a table of addresses.
    Table,
    /// `base` is where the function at `target` starts.
    To {
        target: u64,
        base: u64,
    },
}

/// `add sp, #16`, which can stand between `pop {r3}` and `bx r3`.
fn frees_stack(name: &str, operands: &str) -> bool {
    name.starts_with("add") && operands.starts_with("sp, ")
}

/// Whether a function ends in a jump through a register other than a return:
/// a call through a function pointer that needs no frame of its own.
pub(super) fn leaves_through_pointer(asm: &[String]) -> bool {
    let mut before = None;
    for line in asm {
        let Some((_, name, operands)) = lines::decoded(line) else {
            continue;
        };
        // A long jump from the linker has one fixed destination.
        let fixed = operands.starts_with("pc, [pc, #");
        if !fixed && jump(name, operands, before) == Some(Jump::Indirect) {
            return true;
        }
        if !frees_stack(name, operands) {
            before = Some((name, operands));
        }
    }
    false
}

/// `None` when the destination cannot be known at all.
fn jump(name: &str, operands: &str, before: Option<(&str, &str)>) -> Option<Jump> {
    let register = operands.trim();
    if name.starts_with("bx") {
        // `pop {r3}` followed by `bx r3` is a return.
        let popped = before.is_some_and(|(name, operands)| {
            name.starts_with("pop") && lists(operands, register)
                || name.starts_with("ldr") && operands.starts_with(&format!("{register}, [sp]"))
        });
        return Some(if register == "lr" || popped {
            Jump::Return
        } else {
            Jump::Indirect
        });
    }
    if operands.starts_with("pc,") && !name.starts_with("cmp") {
        return match name {
            _ if name.starts_with("ldr") && operands.starts_with("pc, [sp]") => Some(Jump::Return),
            _ if name.starts_with("mov") && operands == "pc, lr" => Some(Jump::Return),
            // A long jump that the linker inserted: `ldr.w pc, [pc, #0]`
            _ if name.starts_with("ldr")
                && operands.starts_with("pc, [pc, #")
                && operands.ends_with(']') =>
            {
                Some(Jump::Indirect)
            }
            // `ldr.w pc, [r3, #4]` takes a function from a structure.
            "ldr" | "ldr.w" if !operands.contains("lsl") => Some(Jump::Indirect),
            "mov" | "ldrls" | "ldr" | "ldr.w" => Some(Jump::Table),
            _ => None,
        };
    }
    if !lines::is_direct_branch(name) {
        // Loop instructions such as `le`, or something objdump cannot decode.
        return (!operands.contains('<')).then_some(Jump::None);
    }
    // `8003450 <memcpy+0x94>`, after a register for cbz
    let Some((before, label)) = operands.split_once('<') else {
        // `blx r3` is found elsewhere.
        return name.starts_with("blx").then_some(Jump::None);
    };
    let digits = before.trim().rsplit([',', ' ']).next()?;
    let target = u64::from_str_radix(digits, 16).ok()?;
    let offset = match label.trim_end_matches('>').rsplit_once("+0x") {
        Some((_, offset)) => u64::from_str_radix(offset, 16).ok()?,
        None => 0,
    };
    Some(Jump::To {
        target,
        base: target.checked_sub(offset)?,
    })
}

impl Step<'_> {
    /// Filler between functions. Zeros decode as `movs r0, r0`.
    fn is_padding(&self) -> bool {
        self.name.starts_with("nop") || (self.name == "movs" && self.operands == "r0, r0")
    }

    /// Whether an instruction may write a register that is not its first
    /// operand: calls, `pop {r4}`, `ldr r0, [r4], #4`, `ldrd r3, r4, [r0]`.
    fn may_change(&self, register: &str) -> bool {
        let reads = ["ldr", "str", "mov", "add", "sub", "cmp", "lsl"];
        let two = ["ldrd", "ldrex", "strex"];
        let starts = |names: &[&str]| names.iter().any(|n| self.name.starts_with(n));
        let mut parts = self.operands.split(|c: char| !c.is_alphanumeric());
        starts(&["blx", "svc"])
            || self.operands.contains('{')
            || parts.any(|part| part == register)
                && (!starts(&reads)
                    || starts(&two)
                    || self.operands.contains('!')
                    || self.operands.contains("],"))
    }

    /// A table of offsets behind the instruction, which only leads forward.
    fn is_hidden_table(&self) -> bool {
        self.name.starts_with("tb") || self.operands.contains("<__gnu_thumb1_case_")
    }

    /// Whether the next instruction does not follow. The last call of a
    /// function counts: compilers end a function that way only if the callee
    /// does not return.
    fn is_end(&self, last: bool) -> bool {
        match plain(self.name) {
            "b" | "bx" | "udf" => true,
            "bl" | "blx" => last,
            "pop" | "ldmia" | "ldmfd" | "ldm" => lists(self.operands, "pc"),
            "ldr" | "mov" => self.operands.starts_with("pc,"),
            _ => false,
        }
    }

    /// Whether a shrinking instruction has no condition.
    fn is_certain(&self) -> bool {
        [
            "add", "addw", "sub", "subw", "pop", "vpop", "ldm", "ldmia", "ldmfd", "vldmia",
            "vldmfd", "ldr", "ldrd", "str", "strd",
        ]
        .contains(&plain(self.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_stack_pointer() {
        for (name, operands, expected) in [
            ("push", "{r4, r5, lr}", Effect::Grows(12)),
            ("vpush", "{d8-d15}", Effect::Grows(64)),
            ("vpush", "{s16}", Effect::Grows(4)),
            ("stmdb", "sp!, {r4, lr}", Effect::Grows(8)),
            ("sub", "sp, #12", Effect::Grows(12)),
            ("subw", "sp, sp, #1028", Effect::Grows(1028)),
            ("add", "sp, #-16", Effect::Grows(16)),
            ("str.w", "lr, [sp, #-4]!", Effect::Grows(4)),
            ("strd", "r0, r1, [sp, #-16]!", Effect::Grows(16)),
            ("str.w", "r0, [sp], #-8", Effect::Grows(8)),
            ("add", "sp, #12", Effect::Shrinks(12)),
            ("pop", "{r4, pc}", Effect::Shrinks(8)),
            ("ldr.w", "lr, [sp], #4", Effect::Shrinks(4)),
            ("ldmia.w", "sp!, {r4, pc}", Effect::Shrinks(8)),
            ("str", "r0, [sp, #4]", Effect::Nothing),
            ("add", "r7, sp, #8", Effect::Nothing),
            ("cmp", "sp, r3", Effect::Nothing),
            ("str", "sp, [r0, #4]", Effect::Nothing),
            ("stmia.w", "sp, {r0, r1}", Effect::Nothing),
            ("sub.w", "sp, sp, r3", Effect::Lost),
            ("add", "sp, r4", Effect::Lost),
            ("mov", "sp, r7", Effect::Lost),
            ("add.w", "sp, r7, #8", Effect::Lost),
            ("ldr", "sp, [r0, #0]", Effect::Lost),
            ("ldr.w", "sp, [sp, #4]", Effect::Lost),
            ("ldmia.w", "r0!, {r4, sp, lr}", Effect::Lost),
            ("bic.w", "sp, sp, #7", Effect::Lost),
            ("msr", "PSP, r0", Effect::Lost),
            ("msr", "CPSR_c, #211", Effect::Lost),
            ("cps", "#19", Effect::Lost),
            ("msr", "CPSR_f, r1", Effect::Nothing),
            ("msr", "BASEPRI, r3", Effect::Nothing),
            ("push", "{r4", Effect::Lost),
            ("str", "r0, [sp, r1]!", Effect::Lost),
        ] {
            assert_eq!(effect(name, operands), expected, "{name} {operands}");
        }
    }
}
