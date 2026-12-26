//! Finds the buffers that are handed to a DMA controller, and checks that the
//! controller can reach them.
//!
//! Some memory is connected to the processor only. A buffer there compiles and
//! links, but the transfer fails or never ends. The rules are for STM32
//! microcontrollers; their sources are listed in docs/FINDINGS.md.

use crate::constants::{self, Facts, Known};
use crate::elf::{puncover_name, Elf, Function};
use crate::tasks::has_rtos;
use crate::verify::{Issue, Status};
use crate::{err, mcu, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;

mod cache;
use cache::Cache;

/// Steps through callers. Real firmware needs a few.
const MAX_STEPS: usize = 200_000;

/// Microcontrollers with the same rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// CCM RAM is for the processor only. The F2 and F7 have none, and the
    /// same registers.
    F4,
    F3,
    /// As the F3, but the same RAM has a second address that works.
    G4,
    F7,
    H7,
    /// All RAM can be reached: F0, F1, G0 and L4.
    Plain,
}

const CCM: Range<u32> = 0x1000_0000..0x1001_0000;
/// 16 KB in most chips, and up to 256 KB in the H72 and H73.
const ITCM: Range<u32> = 0..0x4_0000;
const DTCM: Range<u32> = 0x2000_0000..0x2002_0000;
/// All that the BDMA of the H7 can reach: SRAM4 and the backup RAM.
const BDMA: [Range<u32>; 2] = [0x3800_0000..0x3801_0000, 0x3880_0000..0x3880_1000];

/// Beginnings of names.
const FAMILIES: [(&str, Family); 15] = [
    ("STM32F0", Family::Plain),
    ("STM32F1", Family::Plain),
    ("STM32G0", Family::Plain),
    ("STM32L4", Family::Plain),
    ("STM32F2", Family::F4),
    ("STM32F3", Family::F3),
    ("STM32F4", Family::F4),
    ("STM32G4", Family::G4),
    ("STM32F7", Family::F7),
    ("STM32H72", Family::H7),
    ("STM32H73", Family::H7),
    ("STM32H74", Family::H7),
    ("STM32H75", Family::H7),
    ("STM32H7A", Family::H7),
    ("STM32H7B", Family::H7),
];

impl Family {
    /// `None` for microcontrollers without rules.
    pub fn of(name: &str) -> Option<Self> {
        let name = name.to_ascii_uppercase();
        let mut all = FAMILIES.iter();
        all.find(|(start, _)| name.starts_with(start)).map(|f| f.1)
    }

    fn unreachable(self) -> &'static [(Range<u32>, &'static str)] {
        match self {
            Family::F3 | Family::G4 => &[(CCM, "CCM RAM")],
            // An F7 that was recognised by its registers counts as an F4.
            Family::F4 => &[(CCM, "CCM RAM"), (ITCM, "ITCM RAM")],
            Family::F7 => &[(ITCM, "ITCM RAM")],
            Family::H7 => &[(ITCM, "ITCM RAM"), (DTCM, "DTCM RAM")],
            Family::Plain => &[],
        }
    }

    fn advice(self) -> &'static str {
        match self {
            Family::H7 => "Move it to the RAM at 0x24000000 or 0x30000000",
            Family::G4 => {
                "Move it to the RAM at 0x20000000, or link the CCM RAM at its second address"
            }
            _ => "Move it to the RAM at 0x20000000",
        }
    }
}

/// One buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The function that names the buffer.
    pub function: String,
    /// What gets it, such as `HAL_UART_Receive_DMA`.
    pub user: String,
    pub buffer: String,
    pub address: Option<u32>,
    pub issues: Vec<Issue>,
    pub notes: Vec<String>,
}

impl Row {
    pub fn status(&self) -> Status {
        self.issues.first().map_or(Status::Ok, |i| i.status)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dma {
    /// `None`: not known, so nothing was judged.
    pub family: Option<Family>,
    /// Name of the microcontroller, or how it was recognised.
    pub chip: String,
    pub rows: Vec<Row>,
    pub notes: Vec<String>,
}

impl Dma {
    pub fn passed(&self) -> bool {
        self.rows.iter().all(|r| r.issues.is_empty())
    }

    /// Whether there is something that could not be judged at all.
    pub fn is_open(&self) -> bool {
        self.family.is_none() && !self.rows.is_empty()
    }
}

/// Functions of ST's HAL that start a transfer, without `HAL_`, and which of
/// their arguments are buffers.
const USERS: &[(&str, &[u8])] = &[
    ("DMA_Start", &[1, 2]),
    ("DMA_Start_IT", &[1, 2]),
    ("DMAEx_MultiBufferStart", &[1, 2, 3]),
    ("DMAEx_MultiBufferStart_IT", &[1, 2, 3]),
    ("DMAEx_ChangeMemory", &[1]),
    ("DMA2D_Start", &[1, 2]),
    ("DMA2D_BlendingStart", &[1, 2, 3]),
    ("DMA2D_BlendingStart_IT", &[1, 2, 3]),
    ("DMA2D_Start_IT", &[1, 2]),
    ("UART_Transmit_DMA", &[1]),
    ("UART_Receive_DMA", &[1]),
    ("UARTEx_ReceiveToIdle_DMA", &[1]),
    ("USART_Transmit_DMA", &[1]),
    ("USART_Receive_DMA", &[1]),
    ("USART_TransmitReceive_DMA", &[1, 2]),
    ("IRDA_Transmit_DMA", &[1]),
    ("IRDA_Receive_DMA", &[1]),
    ("SMARTCARD_Transmit_DMA", &[1]),
    ("SMARTCARD_Receive_DMA", &[1]),
    ("SPI_Transmit_DMA", &[1]),
    ("SPI_Receive_DMA", &[1]),
    ("SPI_TransmitReceive_DMA", &[1, 2]),
    ("I2S_Transmit_DMA", &[1]),
    ("I2S_Receive_DMA", &[1]),
    ("I2SEx_TransmitReceive_DMA", &[1, 2]),
    ("SAI_Transmit_DMA", &[1]),
    ("SAI_Receive_DMA", &[1]),
    ("SPDIFRX_ReceiveDataFlow_DMA", &[1]),
    ("SPDIFRX_ReceiveControlFlow_DMA", &[1]),
    ("ADC_Start_DMA", &[1]),
    ("ADCEx_MultiModeStart_DMA", &[1]),
    ("DFSDM_FilterRegularStart_DMA", &[1]),
    ("DFSDM_FilterInjectedStart_DMA", &[1]),
    ("DFSDM_FilterRegularMsbStart_DMA", &[1]),
    ("DFSDM_FilterInjectedMsbStart_DMA", &[1]),
    ("DAC_Start_DMA", &[2]),
    ("DACEx_DualStart_DMA", &[2]),
    ("DCMI_Start_DMA", &[2]),
    ("I2C_Master_Transmit_DMA", &[2]),
    ("I2C_Master_Receive_DMA", &[2]),
    ("I2C_Slave_Transmit_DMA", &[1]),
    ("I2C_Slave_Receive_DMA", &[1]),
    ("I2C_Master_Seq_Transmit_DMA", &[2]),
    ("I2C_Master_Seq_Receive_DMA", &[2]),
    ("I2C_Slave_Seq_Transmit_DMA", &[1]),
    ("I2C_Slave_Seq_Receive_DMA", &[1]),
    ("FMPI2C_Master_Transmit_DMA", &[2]),
    ("FMPI2C_Master_Receive_DMA", &[2]),
    ("FMPI2C_Slave_Transmit_DMA", &[1]),
    ("FMPI2C_Slave_Receive_DMA", &[1]),
    ("TIM_Base_Start_DMA", &[1]),
    ("TIM_PWM_Start_DMA", &[2]),
    ("TIM_OC_Start_DMA", &[2]),
    ("TIM_IC_Start_DMA", &[2]),
    ("TIM_Encoder_Start_DMA", &[2, 3]),
    ("TIMEx_PWMN_Start_DMA", &[2]),
    ("TIMEx_OCN_Start_DMA", &[2]),
    ("TIMEx_HallSensor_Start_DMA", &[1]),
    ("TIM_DMABurst_WriteStart", &[3]),
    ("TIM_DMABurst_ReadStart", &[3]),
    ("TIM_DMABurst_MultiWriteStart", &[3]),
    ("TIM_DMABurst_MultiReadStart", &[3]),
    ("SD_ReadBlocks_DMA", &[1]),
    ("SD_WriteBlocks_DMA", &[1]),
    ("MMC_ReadBlocks_DMA", &[1]),
    ("MMC_WriteBlocks_DMA", &[1]),
    ("QSPI_Transmit_DMA", &[1]),
    ("QSPI_Receive_DMA", &[1]),
    ("OSPI_Transmit_DMA", &[1]),
    ("OSPI_Receive_DMA", &[1]),
    ("SRAM_Read_DMA", &[1, 2]),
    ("SRAM_Write_DMA", &[1, 2]),
    ("SDRAM_Read_DMA", &[1, 2]),
    ("SDRAM_Write_DMA", &[1, 2]),
    // These get the buffer on the stack, which is not read.
    ("I2C_Mem_Write_DMA", &[]),
    ("I2C_Mem_Read_DMA", &[]),
    ("FMPI2C_Mem_Write_DMA", &[]),
    ("FMPI2C_Mem_Read_DMA", &[]),
    ("DMAEx_List_Start", &[]),
    ("DMAEx_List_Start_IT", &[]),
    ("CRYP_Encrypt_DMA", &[]),
    ("CRYP_Decrypt_DMA", &[]),
    ("SDEx_ConfigDMAMultiBuffer", &[1, 2]),
    ("MMCEx_ConfigDMAMultiBuffer", &[1, 2]),
    ("DMA2D_CLUTLoad", &[]),
    ("DMA2D_CLUTLoad_IT", &[]),
    ("DMA2D_CLUTStartLoad", &[]),
    ("DMA2D_CLUTStartLoad_IT", &[]),
];

/// ST's LL functions, if the compiler did not copy them into their callers.
const LOW_LEVEL: [(&str, &[u8]); 5] = [
    ("LL_DMA_Init", &[]),
    ("LL_DMA_SetMemoryAddress", &[2]),
    ("LL_DMA_SetMemory1Address", &[2]),
    ("LL_DMA_ConfigAddresses", &[2, 3]),
    ("LL_DMA_SetM2MDstAddress", &[2]),
];

/// The arguments with buffers of a function that starts a transfer. Empty if
/// they cannot be read.
fn user(name: &str, family: Option<Family>, old_library: bool) -> Option<&'static [u8]> {
    if name == "DMA_Init" && old_library {
        return Some(&[]);
    }
    if let Some((_, arguments)) = LOW_LEVEL.iter().find(|(n, _)| *n == name) {
        return Some(arguments);
    }
    let name = name.strip_prefix("HAL_")?;
    // The H7 has another controller for these, which reaches all memory.
    let master = ["QSPI_", "OSPI_", "JPEG_", "SRAM_", "SDRAM_"];
    if family == Some(Family::H7) && master.iter().any(|m| name.starts_with(m)) {
        return None;
    }
    if let Some((_, arguments)) = USERS.iter().find(|(n, _)| *n == name) {
        return Some(arguments);
    }
    let other = ["Stop", "ConfigCommutEvent"]
        .iter()
        .any(|n| name.contains(n));
    (name.ends_with("_DMA") && !other).then_some(&[])
}

/// What follows `HAL_` or `LL_` in the names of ST's drivers. Other names are
/// functions of the project that only look like it.
const DRIVERS: [&str; 76] = [
    "ADC",
    "ADCEx",
    "CAN",
    "CEC",
    "COMP",
    "CORDIC",
    "CORTEX",
    "CRC",
    "CRCEx",
    "CRYP",
    "CRYPEx",
    "DAC",
    "DACEx",
    "DCMI",
    "DCMIEx",
    "DFSDM",
    "DFSDMEx",
    "DMA",
    "DMA2D",
    "DMAEx",
    "DSI",
    "ETH",
    "EXTI",
    "FDCAN",
    "FLASH",
    "FLASHEx",
    "FMAC",
    "FMPI2C",
    "FMPI2CEx",
    "FMPSMBUS",
    "GPIO",
    "HASH",
    "HASHEx",
    "HCD",
    "HRTIM",
    "HSEM",
    "I2C",
    "I2CEx",
    "I2S",
    "I2SEx",
    "IRDA",
    "IWDG",
    "JPEG",
    "LPTIM",
    "LPUART",
    "LTDC",
    "LTDCEx",
    "MDIOS",
    "MDMA",
    "MMC",
    "MMCEx",
    "NAND",
    "NOR",
    "NVIC",
    "OPAMP",
    "OSPI",
    "PCD",
    "PWR",
    "PWREx",
    "QSPI",
    "RCC",
    "RCCEx",
    "RNG",
    "RTC",
    "SAI",
    "SAIEx",
    "SD",
    "SDEx",
    "SDRAM",
    "SMARTCARD",
    "SMBUS",
    "SPDIFRX",
    "SPI",
    "SRAM",
    "SWPMI",
    "SYSTICK",
];
const MORE_DRIVERS: [&str; 7] = ["TIM", "TIMEx", "UART", "UARTEx", "USART", "WWDG", "SPIEx"];

/// ST's own drivers pass buffers on from their structures. Only the calls to
/// them count.
fn is_driver(function: &Function) -> bool {
    let name = puncover_name(&function.name);
    if name.contains("Callback") || name.contains("Msp") {
        return false;
    }
    let file = function.source.as_deref().unwrap_or_default();
    let file = file.to_ascii_lowercase();
    let library = file.starts_with("stm32") && (file.contains("_hal") || file.contains("_ll_"));
    let own = name
        .strip_prefix("HAL_")
        .or_else(|| name.strip_prefix("LL_"));
    let driver = own.and_then(|rest| rest.split('_').next());
    let known = |d: &str| DRIVERS.contains(&d) || MORE_DRIVERS.contains(&d);
    library || driver.is_some_and(known)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Register {
    Memory,
    /// Usually a peripheral, but memory if one part is copied to another.
    Other,
    /// Memory of the BDMA.
    Basic,
}

/// Which address register of a DMA controller this is.
fn register(family: Family, address: u32) -> Option<Register> {
    let inside = |start: u32, first: u32, step: u32, count: u32| {
        let offset = address.checked_sub(start + first)?;
        (offset < step * count).then_some(offset % step)
    };
    let stream = |start| match inside(start, 0x10, 0x18, 8)? {
        8 => Some(Register::Other),
        12 | 16 => Some(Register::Memory),
        _ => None,
    };
    let channel = |start| match inside(start, 8, 0x14, 8)? {
        8 => Some(Register::Other),
        12 => Some(Register::Memory),
        _ => None,
    };
    match family {
        Family::F4 | Family::F7 => stream(0x4002_6000).or_else(|| stream(0x4002_6400)),
        Family::F3 | Family::G4 | Family::Plain => {
            channel(0x4002_0000).or_else(|| channel(0x4002_0400))
        }
        Family::H7 => {
            let basic = match inside(0x5802_5400, 8, 0x14, 8) {
                Some(12 | 16) => Some(Register::Basic),
                _ => None,
            };
            let first = stream(0x4002_0000).or_else(|| stream(0x4002_0400));
            first.or(basic)
        }
    }
}

/// The same for one of several channels. The compiler may have moved a part of
/// the index into the address.
fn some_register(family: Family, at: u32) -> Option<Register> {
    let step: i32 = match family {
        Family::F4 | Family::F7 => 0x18,
        Family::H7 if at < 0x5000_0000 => 0x18,
        _ => 0x14,
    };
    let mut places = (-8..=8).map(|n| at.wrapping_add_signed(n * step));
    places.find_map(|at| register(family, at))
}

/// Whether an address register is this far from the beginning of a channel or
/// of a whole controller.
fn is_offset(offset: u32) -> bool {
    let of = |first: u32, step: u32| {
        let inside = offset.checked_sub(first).filter(|o| *o < 8 * step);
        inside.is_some_and(|o| matches!(o % step, 8 | 12 | 16))
    };
    matches!(offset, 8 | 12 | 16) || of(0x10, 0x18) || of(8, 0x14)
}

/// Where in the firmware a buffer is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    At(u32),
    Stack,
    Unknown(String),
}

struct Firmware<'a> {
    elf: &'a Elf,
    functions: BTreeMap<u32, &'a Function>,
    facts: HashMap<u32, Facts>,
    /// Who calls a function, and with what.
    callers: HashMap<u32, Vec<(u32, [Known; 4])>>,
    stored: BTreeSet<u32>,
    steps: usize,
    /// Function, user, whether it is the BDMA, whether the DMA writes to it
    found: BTreeSet<(u32, String, bool, bool, Place)>,
}

/// A buffer whose address is not known yet.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Open {
    function: u32,
    value: Known,
    user: String,
    basic: bool,
    /// The DMA writes to it, as far as the name of the user says.
    receives: bool,
    /// Only matters if it turns out to be in the wrong memory.
    optional: bool,
    /// Address of the register that gets it, if that is still open too.
    register: Option<(Known, u32)>,
}

/// `chosen` is a microcontroller or board; without it, the family is read
/// from the firmware if possible.
pub fn check(elf: &Elf, chosen: Option<&str>, skipped: &[String]) -> Result<Dma> {
    if !elf.is_cortex_m() {
        return err("dma needs firmware for a Cortex-M processor");
    }
    let mut firmware = Firmware::read(elf);
    let (family, chip) = match chosen {
        Some(name) => {
            // `STM32F7` alone could be any of them, not only the one in the list.
            let whole = |mcu: &mcu::Mcu| {
                Family::of(name).is_none() || name.to_ascii_uppercase().starts_with(&mcu.name)
            };
            let known = mcu::find(name).ok().filter(whole);
            let known = known.map_or(name.to_owned(), |mcu| mcu.name);
            let Some(family) = Family::of(&known) else {
                return err(format!(
                    "{known}: which memory its DMA reaches is only known for STM32 F0, F1, F2, F3, F4, F7, G0, G4, H7 and L4"
                ));
            };
            (Some(family), known)
        }
        None => match firmware.family() {
            Some((family, name)) => (Some(family), format!("{name}, from its register addresses")),
            None => (None, String::new()),
        },
    };
    firmware.search(family);

    let mut rows: Vec<Row> = Vec::new();
    let judge = Judge::new(&firmware, family, &chip);
    for (function, user, basic, receives, place) in &firmware.found {
        let function = firmware.functions.get(function);
        let mut row = Row {
            function: function.map_or("?".into(), |f| f.name.clone()),
            user: user.clone(),
            buffer: String::new(),
            address: None,
            issues: Vec::new(),
            notes: Vec::new(),
        };
        judge.judge(&mut row, place, *basic);
        judge.cache(&mut row, place, *receives);
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    for name in skipped {
        if !rows.iter().any(|r| r.function == *name) {
            return err(format!("--skip {name}: it gives no buffer to a DMA"));
        }
    }
    rows.retain(|r| !skipped.contains(&r.function));
    rows.sort_by(|a, b| (&a.function, &a.user, a.address).cmp(&(&b.function, &b.user, b.address)));
    let mut notes = Vec::new();
    if !rows.is_empty() {
        match judge.cache {
            Some(Cache { regions: true, .. }) => notes.push("The data cache is on, and the memory protection unit is used, which can keep buffers out of the cache. Which ones was not checked.".to_owned()),
            Some(Cache { care: true, .. }) => notes.push("The data cache is on. Whether it is written back before a transfer and discarded after one was not checked for each buffer.".to_owned()),
            None if matches!(family, Some(Family::H7 | Family::F7)) => notes.push("This processor has a data cache, but no code that switches it on was found.".to_owned()),
            _ => {}
        }
        if family == Some(Family::H7) {
            notes.push("LPUART1, SPI6, I2C4 and others can use the BDMA, which only reaches the RAM at 0x38000000. For HAL functions, it is not known which controller they use.".to_owned());
        }
    }
    Ok(Dma {
        family,
        chip,
        rows,
        notes,
    })
}

impl<'a> Firmware<'a> {
    fn read(elf: &'a Elf) -> Self {
        let mut functions: BTreeMap<u32, &Function> = BTreeMap::new();
        for function in &elf.functions {
            functions.entry(function.address).or_insert(function);
        }
        let mut stored = elf.stored_code_addresses();
        let named = |a: u32| functions.get(&a).map_or("", |f| f.name.as_str());
        let is_switch = |to: u32| named(to).starts_with("__gnu_thumb1_case");
        let mut facts = HashMap::new();
        let mut callers: HashMap<u32, Vec<(u32, [Known; 4])>> = HashMap::new();
        for (address, function) in &functions {
            let one = constants::facts(elf, function, &stored, &is_switch);
            if !is_driver(function) {
                for site in &one.sites {
                    let calls = callers.entry(site.to).or_default();
                    calls.push((*address, site.arguments));
                }
            }
            // An address in two halves is stored nowhere. If it is not only
            // for a call right here, the function may be called elsewhere.
            let called: HashSet<u32> = {
                let through = one.sites.iter().filter(|s| s.through_register);
                through.map(|s| s.to).collect()
            };
            let kept = one.built.iter().filter(|a| *a & 1 == 1).map(|a| a & !1);
            let kept = kept.filter(|a| functions.contains_key(a) && !called.contains(a));
            stored.extend(kept.collect::<Vec<_>>());
            facts.insert(*address, one);
        }
        Self {
            elf,
            functions,
            facts,
            callers,
            stored,
            steps: 0,
            found: BTreeSet::new(),
        }
    }

    /// All numbers of the program that may be addresses.
    fn addresses(&self) -> BTreeSet<u32> {
        let mut all = BTreeSet::new();
        for (address, facts) in &self.facts {
            if !self.functions.get(address).is_some_and(|f| is_driver(f)) {
                all.extend(&facts.numbers);
            }
        }
        for (start, (size, _)) in &self.elf.variables {
            let words = (0..*size / 4).map(|n| start.saturating_add(n * 4));
            all.extend(words.map_while(|at| self.elf.word(at)));
        }
        all
    }

    /// Whether some code gives the processor a second stack, as kernels do.
    fn sets_task_stack(&self) -> bool {
        let sizes = self.elf.code_sizes();
        self.functions.values().any(|function| {
            let mut whole = (*function).clone();
            whole.size = sizes.get(&function.address).copied().unwrap_or(whole.size);
            let code = self.elf.code(&whole).unwrap_or_default();
            // msr psp, rN
            let mut pairs = code.windows(4).step_by(2);
            pairs.any(|b| b[0] & 0xf0 == 0x80 && b[1..] == [0xf3, 0x09, 0x88])
        })
    }

    /// The address of the clock registers tells some families apart.
    fn family(&self) -> Option<(Family, &'static str)> {
        let mut numbers: HashSet<u32> = HashSet::new();
        for function in self.functions.values() {
            let words = (function.address..function.address.saturating_add(function.size))
                .filter(|a| a % 4 == 0);
            numbers.extend(words.filter_map(|at| self.elf.word(at)));
        }
        for one in self.facts.values() {
            numbers.extend(&one.built);
            // The compiler may split an address into two parts.
            numbers.extend(one.stores.iter().filter_map(|s| match s.base {
                Known::Const(base) => Some(base.wrapping_add(s.offset)),
                _ => None,
            }));
        }
        let clock = |start: u32| numbers.iter().any(|n| (start..start + 0x90).contains(n));
        // Cortex-M4 and M7
        let large = self.elf.build.architecture == 13;
        // The STM32H7R and H7S have the same clock registers, but no such DMA.
        let streams = |n: &u32| {
            let offset = n.wrapping_sub(0x4002_0010);
            offset % 0x400 % 4 == 0 && offset % 0x400 < 0xc0 && offset < 0x800
        };
        if large && clock(0x5802_4400) && numbers.iter().any(streams) {
            Some((Family::H7, "STM32H7"))
        } else if large && clock(0x4002_3800) {
            Some((Family::F4, "STM32F4 or F7"))
        } else {
            None
        }
    }

    fn search(&mut self, family: Option<Family>) {
        let functions = self.functions.clone();
        let old_library = functions.values().any(|f| f.name == "DMA_Cmd");
        for (address, function) in &functions {
            let plain = puncover_name(&function.name);
            let Some(arguments) = user(plain, family, old_library) else {
                continue;
            };
            let calls = self.callers.get(address).cloned().unwrap_or_default();
            for (caller, given) in calls {
                let open = |value, argument| Open {
                    function: caller,
                    value,
                    user: plain.to_owned(),
                    basic: false,
                    receives: cache::receives(plain, argument),
                    optional: false,
                    register: None,
                };
                // A copy that the compiler made may take other arguments.
                if arguments.is_empty() || function.name != plain {
                    let reason = format!("how {} gets its buffer cannot be read", function.name);
                    self.found.insert((
                        caller,
                        plain.to_owned(),
                        false,
                        false,
                        Place::Unknown(reason),
                    ));
                    continue;
                }
                for argument in arguments {
                    self.follow(open(given[usize::from(argument & 3)], *argument), family);
                }
            }
            if self.stored.contains(address) {
                let reason = "its address is stored, so it may be called through a pointer";
                let place = Place::Unknown(reason.into());
                self.found
                    .insert((*address, plain.to_owned(), false, false, place));
            }
        }
        // Registers that are written without a library.
        for (address, function) in &functions {
            if is_driver(function) {
                continue;
            }
            let stores = self.facts.get(address).map(|f| f.stores.clone());
            for store in stores.unwrap_or_default() {
                let open = Open {
                    function: *address,
                    value: store.value,
                    user: "DMA register".into(),
                    basic: false,
                    receives: false,
                    optional: false,
                    register: Some((store.base, store.offset)),
                };
                self.follow(open, family);
            }
        }
    }

    /// Goes from a function to its callers until the address is known.
    fn follow(&mut self, open: Open, family: Option<Family>) {
        let mut queue = vec![open];
        let mut seen: HashSet<Open> = HashSet::new();
        while let Some(mut open) = queue.pop() {
            self.steps += 1;
            if self.steps > MAX_STEPS {
                let reason = "the firmware has too many calls to follow".to_owned();
                self.found.insert((
                    open.function,
                    open.user,
                    false,
                    false,
                    Place::Unknown(reason),
                ));
                return;
            }
            let mut passed_on = false;
            match open.register {
                Some((base @ (Known::Const(start) | Known::Near(start)), offset)) => {
                    let one = matches!(base, Known::Const(_));
                    let register = if one { register } else { some_register };
                    let at = start.wrapping_add(offset);
                    let kind = match family {
                        Some(family) => register(family, at),
                        // Without a name, only what is one for some family,
                        // and gets the address of something in RAM.
                        None => {
                            let ram = matches!(
                                open.value,
                                Known::Const(0x1000_0000..=0x3fff_ffff)
                                    | Known::Argument(_)
                                    | Known::Field { .. }
                            );
                            let all = [Family::F4, Family::F3, Family::H7].into_iter();
                            let mut all = all.filter_map(|f| register(f, at));
                            all.find(|kind| ram && *kind != Register::Other)
                        }
                    };
                    let Some(kind) = kind else { continue };
                    open.optional = kind == Register::Other;
                    open.basic = kind == Register::Basic;
                    open.register = None;
                }
                Some((Known::Argument(_) | Known::Field { .. }, offset)) if is_offset(offset) => {
                    passed_on = true;
                }
                Some(_) => continue,
                None => {}
            }
            let place = match open.value {
                _ if passed_on => None,
                Known::Argument(_) | Known::Field { .. } => None,
                Known::Const(at) => Some(Place::At(at)),
                // Only the beginning of a variable shows where the sum is.
                Known::Near(at) if in_variable(self.elf, at) => Some(Place::At(at)),
                Known::Near(at) => Some(Place::Unknown(format!(
                    "its address is calculated from 0x{at:X} and a value that is not known"
                ))),
                Known::Frame(_) | Known::Stack => Some(Place::Stack),
                Known::Memory { at, .. } => Some(Place::Unknown(format!(
                    "its address is read from {}",
                    variable(self.elf, at)
                ))),
                Known::System | Known::Unknown => {
                    Some(Place::Unknown("its address is not a constant".into()))
                }
            };
            if let Some(place) = place {
                let counts = match place {
                    // Address 0 means that there is no buffer, and the others
                    // are peripherals.
                    Place::At(0..=0xff | 0x4000_0000..=0x5fff_ffff) => false,
                    Place::At(at) if open.optional => {
                        let rules = family.map_or(&[][..], Family::unreachable);
                        rules.iter().any(|(range, _)| range.contains(&at))
                    }
                    _ => !open.optional,
                };
                if counts {
                    let found = (open.function, open.user, open.basic, open.receives, place);
                    self.found.insert(found);
                }
                continue;
            }
            let calls = self.callers.get(&open.function).cloned();
            let calls = calls.unwrap_or_default();
            let hidden = calls.is_empty() || self.stored.contains(&open.function);
            // A register that nobody names is probably no DMA register.
            if hidden && !open.optional && open.register.is_none() {
                let reason = "its caller gives it the buffer, and not all calls were found";
                let place = Place::Unknown(reason.into());
                self.found.insert((
                    open.function,
                    open.user.clone(),
                    open.basic,
                    open.receives,
                    place,
                ));
            }
            for (caller, given) in calls {
                let see = |value: Known| value.in_caller(self.elf, &given);
                let next = Open {
                    function: caller,
                    value: see(open.value),
                    register: open.register.map(|(base, offset)| (see(base), offset)),
                    ..open.clone()
                };
                if seen.insert(next.clone()) {
                    queue.push(next);
                }
            }
        }
    }
}

fn in_variable(elf: &Elf, at: u32) -> bool {
    let near = elf.variables.range(..=at).next_back();
    near.is_some_and(|(start, (size, _))| at - start < *size)
}

/// Name of the variable at an address, or the address.
fn variable(elf: &Elf, at: u32) -> String {
    let near = elf.variables.range(..=at).next_back();
    match near.filter(|(start, (size, _))| at - **start < (*size).max(1)) {
        Some((_, (_, name))) => name.clone(),
        None => format!("0x{at:X}"),
    }
}

struct Judge<'a> {
    elf: &'a Elf,
    family: Option<Family>,
    /// Where the main stack begins.
    stack: Option<u32>,
    /// There are tasks, of any kernel.
    other_stacks: bool,
    /// Memory that the DMA cannot reach holds something of this firmware.
    in_use: Option<String>,
    chip: String,
    /// `None`: no data cache that is on
    cache: Option<Cache>,
}

impl<'a> Judge<'a> {
    fn new(firmware: &Firmware<'a>, family: Option<Family>, chip: &str) -> Self {
        let elf = firmware.elf;
        let used = firmware.addresses();
        let parts = elf.memory_parts();
        // The vector table: the first stack address, then the start code.
        let stack = parts.iter().find_map(|part| {
            let stack = elf.word(part.address)?;
            let start = elf.word(part.address.checked_add(4)?)?;
            let is_start = start & 1 == 1 && start & !1 == elf.entry & !1;
            let is_ram = (0x1000_0000..0x4000_0000).contains(&stack) && stack % 4 == 0;
            (is_start && is_ram).then_some(stack)
        });
        let rules = family.map_or(&[][..], Family::unreachable);
        let mut in_use = None;
        for (range, name) in rules {
            let overlaps = |start: u32, size: u64| {
                start < range.end && u64::from(start) + size > u64::from(range.start)
            };
            let part = parts.iter().find(|p| overlaps(p.address, p.size));
            if let Some(part) = part {
                in_use = in_use.or(Some(format!("{name} holds {}", part.name)));
            }
            // Memory that no section describes, such as a pool at a fixed place.
            // Small numbers are mostly no addresses.
            let mut used = used.iter().filter(|_| range.start > 0);
            if let Some(at) = used.find(|a| range.contains(a)) {
                in_use = in_use.or(Some(format!("the code uses 0x{at:X} in the {name}")));
            }
            match stack {
                Some(stack) if overlaps(stack - 1, 1) => {
                    in_use = in_use.or(Some(format!("{name} holds the main stack")));
                }
                None => in_use = in_use.or(Some("the main stack was not found".into())),
                _ => {}
            }
        }
        Self {
            elf,
            family,
            stack,
            other_stacks: has_rtos(elf) || firmware.sets_task_stack(),
            in_use,
            chip: chip.to_owned(),
            cache: cache::find(firmware.facts.values()),
        }
    }

    /// Whether the DMA and the program can see different contents.
    fn cache(&self, row: &mut Row, place: &Place, receives: bool) {
        let (Some(family), Some(cache)) = (self.family, self.cache) else {
            return;
        };
        let at = match place {
            Place::At(at) => *at,
            Place::Stack => match self.stack.filter(|_| !self.other_stacks) {
                Some(stack) => stack - 1,
                None => return,
            },
            Place::Unknown(_) => return,
        };
        let cached = cache::is_cached(family, &self.chip, at);
        if cached == Some(false) || !row.issues.is_empty() {
            return;
        }
        // Then it is only a possibility.
        let open = match (cached, cache.regions) {
            (_, true) => Some("unless the memory protection unit keeps it out of the cache"),
            (None, _) => Some("if the microcontroller is not an STM32F76 or F77; --mcu settles it"),
            _ => None,
        };
        let (status, message) = if !cache.care {
            (
                Status::CacheNotHandled,
                format!("{} goes through the data cache, which is on, but no code writes the cache back or discards it. The DMA and the program then see different contents. Call SCB_CleanDCache_by_Addr before sending and SCB_InvalidateDCache_by_Addr before reading what was received, or keep the buffer out of the cache with the memory protection unit.", row.buffer),
            )
        } else if let (true, Place::At(_)) = (receives, place) {
            let Some(near) = cache::neighbours(self.elf, at) else {
                return;
            };
            let Some(first) = near.first() else { return };
            let more = match near.len() {
                1 => String::new(),
                n => format!(" and {} more", n - 1),
            };
            (
                Status::CacheLineShared,
                format!("{} shares a cache line of 32 bytes with {first}{more}. If the program writes there during a transfer, that value or the received data is lost. Put __attribute__((aligned(32))) before the buffer, and make its size a multiple of 32.", row.buffer),
            )
        } else {
            return;
        };
        match open {
            Some(open) => {
                let what = message.split(". ").next().unwrap_or_default();
                row.notes.push(format!("{what}, {open}."));
            }
            None => row.issues.push(Issue::new(status, message)),
        }
    }

    fn judge(&self, row: &mut Row, place: &Place, basic: bool) {
        let at = match place {
            Place::At(at) => {
                row.buffer = variable(self.elf, *at);
                row.address = Some(*at);
                Some(*at)
            }
            Place::Stack => {
                row.buffer = "a buffer on the stack".into();
                row.notes.push(format!(
                    "It is gone when {} returns, so the transfer must end before that.",
                    row.function
                ));
                // Tasks have stacks elsewhere.
                self.stack.filter(|_| !self.other_stacks).map(|s| s - 1)
            }
            Place::Unknown(_) => {
                row.buffer = "unknown".into();
                None
            }
        };
        let Some(family) = self.family else { return };
        let mut problem = |status, message| row.issues.push(Issue::new(status, message));
        if basic {
            match at {
                Some(at) if BDMA.iter().any(|r| r.contains(&at)) => {}
                Some(_) => problem(
                    Status::DmaUnreachable,
                    format!("{} is given to the BDMA, which only reaches the RAM at 0x38000000. Move it there.", row.buffer),
                ),
                None => problem(
                    Status::UnknownBuffer,
                    format!("The BDMA only reaches the RAM at 0x38000000, but {}.", reason(place)),
                ),
            }
            return;
        }
        let Some(at) = at else {
            match &self.in_use {
                Some(used) => problem(
                    Status::UnknownBuffer,
                    format!(
                        "The DMA cannot reach all memory in use ({used}), and it is not known where this buffer is: {}. After checking it by hand, add --skip {}.",
                        reason(place), row.function
                    ),
                ),
                None => row.notes.push(format!(
                    "Its place is not known: {}. The DMA can reach all memory that this firmware uses.",
                    reason(place)
                )),
            }
            return;
        };
        let rules = family.unreachable().iter();
        if let Some((_, memory)) = rules.clone().find(|(range, _)| range.contains(&at)) {
            problem(
                Status::DmaUnreachable,
                format!(
                    "{} is in the {memory} (0x{at:X}), which the DMA cannot reach. {}.",
                    row.buffer,
                    family.advice()
                ),
            );
        }
    }
}

fn reason(place: &Place) -> &str {
    match place {
        Place::Unknown(reason) => reason,
        _ => "it is on the stack of a task",
    }
}
