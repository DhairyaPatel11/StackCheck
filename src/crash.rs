//! Explains a crash: what the registers that a fault handler printed mean for
//! this firmware.
//!
//! Only what the values prove is said as a fact. An address counts only if the
//! processor marked it as valid, and the PC is not blamed for a fault that came
//! later than its instruction.

pub mod access;
mod registers;
pub mod stack;

pub use registers::{parse, Register, Registers};

use crate::calls::{self, Branch};
use crate::elf::{Elf, Function};
use crate::interrupts;
use crate::lines::{self, Line};
use access::Access;
use stack::Chain;
use Register::*;

/// A place in the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub address: u32,
    pub function: String,
    pub offset: u32,
    pub line: Option<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cause {
    /// Name of the bit in the manual, or empty if the instruction shows it.
    pub bit: &'static str,
    pub text: String,
    pub action: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Crash {
    pub place: Option<Place>,
    /// The PC is only close to the cause.
    pub place_is_late: bool,
    pub caller: Option<Place>,
    /// The calls that led there, if the text has a dump of the stack.
    pub chain: Option<Chain>,
    /// Task or interrupt
    pub context: Option<String>,
    pub causes: Vec<Cause>,
    /// What the instruction did, with the values of its registers.
    pub details: Vec<String>,
    pub notes: Vec<String>,
}

const NULL: &str = "Find out where this pointer comes from: something was not set, not found or \
                    not created. Check it before it is used.";
const OVERFLOW: &str = "Check the stacks with `stackcheck check`, and give the task or the main \
                        stack more room. If they are large enough, look for an array on the stack \
                        that is written past its end.";
const JUMP: &str =
    "Look for a function pointer that is not set, or was overwritten. If the caller \
                    is a callback, check where it is registered.";

/// Bits of the CFSR, those that explain the others first.
const BITS: [(u32, &str, &str, &str); 18] = [
    (20, "STKOF", "A stack pointer went below its limit: the stack is too small.", OVERFLOW),
    (4, "MSTKERR", "The processor could not save registers on the stack when an interrupt came. The stack pointer is outside the allowed memory, which nearly always means that a stack overflowed.", OVERFLOW),
    (12, "STKERR", "The processor could not save registers on the stack when an interrupt came. The stack pointer points outside the RAM, which nearly always means that a stack overflowed.", OVERFLOW),
    (25, "DIVBYZERO", "A division by zero.", "Check the divisor before the division."),
    (24, "UNALIGNED", "An address that is not a multiple of the size of the access.", "Do not cast a byte pointer to a larger type; copy the value with memcpy. Packed structures need the packed attribute at every access."),
    (19, "NOCP", "An instruction for the FPU, but the FPU is switched off, or the chip has none.", "Set CP10 and CP11 in SCB->CPACR first thing in the reset handler; SystemInit does it in CMSIS. Check the -mcpu and -mfpu options against the chip."),
    (18, "INVPC", "The return from an interrupt failed, because the value that says how to return was damaged.", "Usually the stack was overwritten: by an overflow, or by an array that is written past its end. In assembly handlers, check that LR is kept."),
    (17, "INVSTATE", "A jump to an address without the Thumb bit. Usually a function pointer that is 0 or was overwritten, or a return address that was overwritten on the stack.", JUMP),
    (16, "UNDEFINSTR", "An instruction that the processor does not know.", "Check that the flash holds this firmware, and that the -mcpu option fits the chip. A wrong function pointer can also lead into data."),
    (0, "IACCVIOL", "The processor tried to run code from an address where that is not allowed.", JUMP),
    (8, "IBUSERR", "The processor tried to run code from an address where there is no memory.", JUMP),
    (1, "DACCVIOL", "A read or write at an address that is not allowed.", NULL),
    (9, "PRECISERR", "A read or write at an address where nothing answers.", "If the address belongs to a peripheral, switch its clock on first. Otherwise find out where the pointer comes from."),
    (10, "IMPRECISERR", "A write to an address where nothing answers. The processor went on before it noticed, so the cause is a little before the PC.", "On Cortex-M3 and M4, set bit DISDEFWBUF in SCnSCB->ACTLR while you look for it: then the PC is exact. Common causes are a peripheral without its clock, and a wrong pointer."),
    (3, "MUNSTKERR", "The processor could not take registers back from the stack after an interrupt: the stack pointer was changed or its memory is not allowed.", OVERFLOW),
    (11, "UNSTKERR", "The processor could not take registers back from the stack after an interrupt: the stack pointer was changed.", OVERFLOW),
    (5, "MLSPERR", "Saving the FPU's registers on the stack failed. The place was chosen earlier, when the interrupt came.", OVERFLOW),
    (13, "LSPERR", "Saving the FPU's registers on the stack failed. The place was chosen earlier, when the interrupt came.", OVERFLOW),
];

/// What unused memory is filled with
const FILLS: [(u32, &str); 3] = [
    (
        0xa5a5_a5a5,
        "FreeRTOS fills new stacks with it, so the value was never set, or a stack overflowed",
    ),
    (
        0xaaaa_aaaa,
        "Zephyr fills new stacks with it, so the value was never set, or a stack overflowed",
    ),
    (
        0xffff_ffff,
        "empty flash reads like this, and -1 is often an error code",
    ),
];

/// The four characters, if a value is one.
fn readable(value: u32) -> Option<String> {
    let bytes = value.to_le_bytes();
    let is_text = bytes.iter().all(|b| (0x20..0x7f).contains(b));
    is_text.then(|| String::from_utf8_lossy(&bytes).into_owned())
}

struct Finder<'a> {
    elf: &'a Elf,
    registers: &'a Registers,
}

/// Explains `registers`. `Err` only if the firmware is not for a Cortex-M.
pub fn explain(elf: &Elf, registers: &Registers) -> crate::Result<Crash> {
    if !elf.is_cortex_m() {
        return crate::err("crash needs firmware for a Cortex-M processor");
    }
    let finder = Finder { elf, registers };
    let mut crash = Crash {
        notes: registers.notes.clone(),
        ..Crash::default()
    };
    let cfsr = registers.get(Cfsr);
    let set = |bit: u32| cfsr.is_some_and(|value| value >> bit & 1 == 1);
    for (bit, name, text, action) in BITS {
        if set(bit) {
            crash.causes.push(Cause {
                bit: name,
                text: text.into(),
                action,
            });
        }
    }
    finder.other_causes(&mut crash, cfsr.is_some());
    let stack_failed = [20, 4, 12].into_iter().any(set);
    crash.place_is_late = set(10);

    let pc = registers.get(Pc).map(|pc| pc & !1);
    let function = pc.and_then(|pc| finder.function(pc));
    if let (Some(pc), Some(function)) = (pc, function) {
        crash.place = Some(finder.place(pc, function));
        if ["Fault", "Default_Handler"]
            .iter()
            .any(|n| function.name.contains(n))
        {
            crash.notes.push(
                "The PC lies in the fault handler itself. The handler must print the PC and LR \
                 that the processor saved on the stack, not its own."
                    .into(),
            );
        }
    }
    if let Some(pc) = pc.filter(|_| !stack_failed) {
        finder.instruction(&mut crash, pc, function, &set);
    } else if stack_failed {
        crash
            .notes
            .push("The other values may be wrong, because they could not be saved.".into());
    }
    let valid = [(7, Mmfar), (15, Bfar)];
    for (bit, register) in valid {
        let Some(address) = registers.get(register) else {
            continue;
        };
        if set(bit) {
            let name = register.name();
            let what = finder.describe(address);
            crash.details.insert(
                0,
                format!("The address was 0x{address:08x} ({name}): {what}."),
            );
        } else if cfsr.is_none() {
            crash.notes.push(format!(
                "{} is 0x{address:08x}, but without the CFSR nothing says whether it counts.",
                register.name()
            ));
        }
    }
    if !stack_failed {
        crash.chain = stack::chain(&finder);
    }
    let above = crash.chain.as_ref().and_then(|c| c.steps.get(1));
    match above.filter(|step| !step.interrupted && function.is_some()) {
        Some(step) => crash.caller = Some(step.place.clone()),
        None => finder.caller(&mut crash, function),
    }
    crash.context = finder.context(&mut crash.notes);

    // Lines last, all at once.
    let mut places: Vec<&mut Place> = Vec::new();
    places.extend(crash.place.as_mut());
    places.extend(crash.caller.as_mut());
    if let Some(chain) = &mut crash.chain {
        places.extend(chain.steps.iter_mut().map(|s| &mut s.place));
        places.extend(&mut chain.possible);
    }
    // The return address may already belong to the next line.
    let wanted: Vec<u32> = places.iter().map(|p| p.address).collect();
    for (place, line) in places.iter_mut().zip(lines::find(elf, &wanted)) {
        place.line = line;
    }
    if crash.place.as_ref().is_some_and(|p| p.line.is_none()) {
        crash
            .notes
            .push("Compile with -g to see the file and line.".into());
    }
    Ok(crash)
}

impl Finder<'_> {
    fn get(&self, register: Register) -> Option<u32> {
        self.registers.get(register)
    }

    fn function(&self, address: u32) -> Option<&Function> {
        let inside = |f: &&Function| address.checked_sub(f.address).is_some_and(|o| o < f.size);
        let mut all = self.elf.functions.iter().filter(inside);
        all.next().filter(|_| self.elf.is_code(address))
    }

    fn place(&self, address: u32, function: &Function) -> Place {
        Place {
            address,
            function: function.name.clone(),
            offset: address - function.address,
            line: None,
        }
    }

    fn half(&self, address: u32) -> Option<u16> {
        let word = self.elf.word(address & !3)?;
        Some((word >> (8 * (address & 2))) as u16)
    }

    /// Causes that are not in the CFSR.
    fn other_causes(&self, crash: &mut Crash, has_cfsr: bool) {
        let mut add = |bit, text: &str, action| {
            crash.causes.push(Cause {
                bit,
                text: text.into(),
                action,
            });
        };
        let hfsr = self.get(Hfsr).unwrap_or(0);
        if hfsr >> 1 & 1 == 1 {
            add(
                "VECTTBL",
                "The address of an interrupt handler could not be read from the vector table.",
                "Check SCB->VTOR: after a bootloader it must be the start of this firmware.",
            );
        }
        if hfsr >> 31 & 1 == 1 {
            add(
                "DEBUGEVT",
                "A breakpoint instruction, and no debugger is connected.",
                "Look for __BKPT, a failed assert, or semihosting: `stackcheck startup` finds the last.",
            );
        }
        let secure = self.get(Sfsr).unwrap_or(0);
        for (bit, name, text) in [
            (0, "INVEP", "Code that is not secure called secure code at a place that is not an entry (SG instruction)."),
            (1, "INVIS", "The secure registers on the stack were damaged."),
            (2, "INVER", "The value for returning from a secure interrupt was wrong."),
            (3, "AUVIOL", "Code that is not secure used an address that belongs to the secure side."),
            (4, "INVTRAN", "A jump from secure to other code that was not marked as one."),
            (5, "LSPERR", "Saving the FPU's registers failed on the border between secure and not secure."),
        ] {
            if secure >> bit & 1 == 1 {
                add(name, text, "Check how SAU, IDAU and the veneers divide the memory between the two sides.");
            }
        }
        if has_cfsr && crash.causes.is_empty() {
            crash.notes.push(
                "The CFSR names no cause. Either it was cleared before, or this was no fault: many \
                 projects use the same endless loop for every interrupt without a handler."
                    .into(),
            );
        } else if crash.causes.len() > 1 {
            crash.notes.push(
                "These bits stay set until they are cleared, so some may be from an earlier fault."
                    .into(),
            );
        }
    }

    /// What an address is, for the end of a sentence.
    fn describe(&self, address: u32) -> String {
        // Reading the vector table is no fault, so there it was a null pointer.
        let fixed = self.elf.constant(address & !3).is_some();
        let variable = self.elf.variable_at(address);
        if address < 0x1000 && (fixed || variable.is_none()) {
            return "close to 0, so this was probably a null pointer".into();
        }
        if let Some((start, size)) = variable {
            let name = self.elf.variables.get(&start).map_or("?", |(_, name)| name);
            return match address - start {
                0 => format!("the variable {name}"),
                offset => format!("{offset} B into {name}, which has {size} B"),
            };
        }
        if let Some(function) = self.function(address & !1) {
            return format!("code of {}", function.name);
        }
        for (value, meaning) in FILLS {
            if address.wrapping_sub(value).wrapping_add(0x800) < 0x1000 {
                return format!("close to 0x{value:08x}; {meaning}");
            }
        }
        if let Some(text) = readable(address) {
            return format!(
                "it looks like the text \"{text}\", so a text was probably written over the pointer"
            );
        }
        if self.registers.stack.contains_key(&(address & !3)) {
            return "on the stack".into();
        }
        match address {
            0x2000_0000..=0x3fff_ffff => "in the area of the RAM, but not in any variable",
            0x4000_0000..=0x5fff_ffff => {
                "in the area of the peripherals: this one may not exist on the chip, or its clock \
                 is off"
            }
            0xe000_0000..=0xe00f_ffff => "a register of the processor",
            _ => "not a place that this firmware uses",
        }
        .into()
    }

    /// Looks at the instruction that the PC names.
    fn instruction(
        &self,
        crash: &mut Crash,
        pc: u32,
        function: Option<&Function>,
        set: &dyn Fn(u32) -> bool,
    ) {
        let jumped = set(0) || set(8) || set(17);
        let Some(function) = function else {
            let what = match pc {
                0 => "a call through a function pointer that is 0".to_owned(),
                _ => self.describe(pc),
            };
            crash.details.push(format!(
                "The PC is 0x{pc:08x}, where there is no function: {what}."
            ));
            if !jumped && crash.causes.is_empty() {
                crash.causes.push(Cause {
                    bit: "",
                    text: "The processor jumped to a place without code.".into(),
                    action: JUMP,
                });
            }
            return;
        };
        let Some(first) = self.half(pc) else { return };
        let second = self.half(pc.wrapping_add(2)).unwrap_or(0);
        if set(17) {
            crash.details.push(format!(
                "The jump led to {}. A function pointer needs the lowest bit set, as in 0x{:08x}.",
                function.name,
                pc | 1
            ));
            return;
        }
        // The address is that of the handler, or the stack is broken.
        if jumped || set(10) || set(18) {
            return;
        }
        let trap = first & 0xff00 == 0xde00;
        let breakpoint = first & 0xff00 == 0xbe00;
        if trap && (set(16) || self.get(Cfsr).is_none()) {
            crash.causes.retain(|c| c.bit != "UNDEFINSTR");
            crash.causes.insert(0, Cause {
                bit: if set(16) { "UNDEFINSTR" } else { "" },
                text: "A trap that the compiler put there on purpose (udf).".into(),
                action: "GCC does this where the code would do something undefined, such as using a \
                         null pointer, or after __builtin_trap and __builtin_unreachable. Look at \
                         this line and the warnings of the compiler.",
            });
            return;
        }
        if set(16) {
            crash.notes.push(
                "The firmware file has a normal instruction at this place. Is this the file that \
                 is in the flash?"
                    .into(),
            );
        }
        if breakpoint && crash.causes.is_empty() {
            crash.causes.push(Cause {
                bit: "",
                text: "A breakpoint instruction (bkpt). Without a debugger it is a fault.".into(),
                action: "Look for __BKPT, a failed assert, or semihosting: `stackcheck startup` finds the last.",
            });
            return;
        }
        if set(25) {
            match access::divisor(first, second) {
                Some(register) => {
                    let value = self.get(R(register));
                    crash.details.push(match value {
                        Some(0) => format!("The divisor is in r{register}, which is 0."),
                        Some(value) => {
                            crash.notes.push(OTHER_FILE.into());
                            format!("The divisor is in r{register}, but that is {value}.")
                        }
                        None => format!("The divisor is in r{register}."),
                    });
                }
                None => crash.notes.push(OTHER_FILE.into()),
            }
            return;
        }
        let data = set(1) || set(9) || set(24);
        if !data && self.get(Cfsr).is_some() {
            return;
        }
        match access::decode(first, second) {
            Some(access) => self.memory(crash, &access, data, set),
            None if data => crash.notes.push(OTHER_FILE.into()),
            None => {}
        }
    }

    /// An instruction that reads or writes memory.
    fn memory(&self, crash: &mut Crash, access: &Access, data: bool, set: &dyn Fn(u32) -> bool) {
        let register = |number: u8| match number {
            13 => Sp,
            14 => Lr,
            15 => Pc,
            number => R(number),
        };
        let verb = if access.store { "writes" } else { "reads" };
        let base = register(access.base);
        let mut place = base.name().to_lowercase();
        if let Some((index, shift)) = access.index {
            place += &format!(" + {}", register(index).name().to_lowercase());
            if shift > 0 {
                place += &format!(" * {}", 1 << shift);
            }
        }
        match access.offset {
            0 => {}
            offset if offset < 0 => place += &format!(" - {}", offset.unsigned_abs()),
            offset => place += &format!(" + {offset}"),
        }
        let mut text = format!("The instruction {verb} {} B at {place}", access.bytes);
        let value = self.get(base);
        let index = access.index.map(|(index, shift)| {
            let value = self.get(register(index))?;
            Some(value.wrapping_shl(shift.into()))
        });
        let address = value.and_then(|value| {
            let index = index.unwrap_or(Some(0))?;
            Some(value.wrapping_add(index).wrapping_add_signed(access.offset))
        });
        if let Some(value) = value {
            text += &format!(", and {} is 0x{value:08x}", base.name().to_lowercase());
        }
        let fault = [(7, Mmfar), (15, Bfar)]
            .into_iter()
            .find_map(|(bit, r)| self.get(r).filter(|_| set(bit)));
        if let (Some(address), Some(fault)) = (address, fault) {
            // Several registers are read one after the other.
            if fault.wrapping_sub(address) >= access.bytes.max(1) {
                crash.notes.push(OTHER_FILE.into());
            } else if let Some(value) = value {
                // The start of a structure says more than the member.
                if value != address && (value < 0x1000 || readable(value).is_some()) {
                    let what = self.describe(value);
                    if what != self.describe(fault) {
                        text += &format!(": {what}");
                    }
                }
            }
        } else if let Some(address) = address {
            text += &format!(
                ". That is address 0x{address:08x}: {}",
                self.describe(address)
            );
        }
        crash.details.push(text + ".");
        if data {
            return;
        }
        // Without the CFSR, only an address that no processor accepts is sure.
        let old = matches!(self.elf.build.architecture, 11 | 12);
        let size = if access.aligned {
            4
        } else {
            access.bytes.max(1)
        };
        let wrong = address.filter(|a| (old || access.aligned) && a % size != 0);
        if let Some(address) = wrong {
            crash.causes.push(Cause {
                bit: "",
                text: format!(
                    "0x{address:08x} is not a multiple of {size}, which this instruction needs."
                ),
                action: "Do not cast a byte pointer to a larger type; copy the value with memcpy.",
            });
        } else if address
            .is_some_and(|a| a < 0x1000 && access.store && self.elf.variable_at(a).is_none())
        {
            crash.causes.push(Cause {
                bit: "",
                text: "Probably a write through a null pointer.".into(),
                action: NULL,
            });
        }
    }

    fn caller(&self, crash: &mut Crash, function: Option<&Function>) {
        let Some(lr) = self.get(Lr) else { return };
        if lr >= 0xffff_ff00 {
            let inside = self.get(Xpsr).is_some_and(|x| x & 0x1ff != 0);
            crash.notes.push(match inside {
                true => "LR says how to return from an interrupt, so the crash was in the handler \
                         itself, not in a function that it called."
                    .into(),
                false => "LR says how to return from an interrupt, so it names no caller. If the \
                          handler printed its own LR, print the one that was saved on the stack."
                    .into(),
            });
            return;
        }
        let back = lr & !1;
        let Some(at) = self.call_before(back) else {
            let known = self.function(back).is_some();
            if crash.place.is_none() || !known {
                crash.notes.push(match known {
                    true => OTHER_FILE.into(),
                    false => format!("LR is 0x{lr:08x}, which is not in this firmware's code."),
                });
            } else {
                crash
                    .notes
                    .push("LR holds something else here, so it names no caller.".into());
            }
            return;
        };
        let Some(caller) = self.function(at) else {
            return;
        };
        if function.is_some_and(|f| f.address == caller.address) {
            let called = match self.target(at) {
                Some(to) => format!("the call of {}", self.name(to)),
                None => "a call through a pointer".into(),
            };
            crash.notes.push(format!(
                "LR points into {} itself, after {called}, so it does not say who called {0}.",
                caller.name
            ));
            return;
        }
        // The call must lead to where the crash was, or into something that
        // passed it on with a jump.
        let direct = self.target(at);
        if let (Some(to), Some(function)) = (direct, function) {
            if to != function.address {
                crash.notes.push(format!(
                    "The call goes to {}, which must have gone on to {}.",
                    self.name(to),
                    function.name
                ));
            }
        }
        crash.caller = Some(self.place(at, caller));
    }

    fn name(&self, address: u32) -> &str {
        let mut all = self.elf.functions.iter();
        all.find(|f| f.address == address).map_or("?", |f| &f.name)
    }

    /// Address of the call instruction that returns to `back`.
    fn call_before(&self, back: u32) -> Option<u32> {
        let long = back.checked_sub(4)?;
        if self.target(long).is_some() {
            return Some(long);
        }
        // blx, and blxns of ARMv8-M
        let short = back.checked_sub(2)?;
        let instruction = self.half(short).filter(|_| self.elf.is_code(short))?;
        (instruction & 0xff80 == 0x4780).then_some(short)
    }

    /// Where the `bl` at `address` goes.
    fn target(&self, address: u32) -> Option<u32> {
        let first = self.half(address).filter(|_| self.elf.is_code(address))?;
        let second = self.half(address.checked_add(2)?);
        match calls::decode(address, first, second) {
            (4, Some(Branch::Call(to))) => Some(to),
            _ => None,
        }
    }

    fn context(&self, notes: &mut Vec<String>) -> Option<String> {
        let inside = self.get(Xpsr).map(|xpsr| xpsr & 0x1ff);
        if let Some(number @ 1..) = inside {
            let handler = interrupts::table(self.elf)
                .and_then(|table| self.elf.word(table.checked_add(number * 4)?))
                .and_then(|entry| self.function(entry & !1));
            let kind = match number {
                2 => "NMI".to_owned(),
                3 => "HardFault".into(),
                4 => "MemManage".into(),
                5 => "BusFault".into(),
                6 => "UsageFault".into(),
                7 => "SecureFault".into(),
                11 => "SVCall".into(),
                12 => "DebugMonitor".into(),
                14 => "PendSV".into(),
                15 => "SysTick".into(),
                16.. => format!("IRQ {}", number - 16),
                _ => format!("exception {number}"),
            };
            if (3..=7).contains(&number) {
                notes.push(
                    "The saved registers are from a fault handler, so there were two faults, or the \
                     handler read the wrong place."
                        .into(),
                );
            }
            return Some(match handler {
                Some(f) => format!("in an interrupt: {kind}, {}", f.name),
                None => format!("in an interrupt: {kind}"),
            });
        }
        let exit = self
            .get(ExcReturn)
            .or(self.get(Lr))
            .filter(|v| *v >= 0xffff_ff00)?;
        if exit >> 3 & 1 == 0 {
            return Some("in an interrupt".into());
        }
        Some(match exit >> 2 & 1 {
            1 => "in a task (it used the PSP)".into(),
            _ => "outside of tasks, on the main stack".into(),
        })
    }
}

const OTHER_FILE: &str = "The instruction at this place does not fit the registers. Is this the \
                          firmware file that is in the flash?";
