//! Reads firmware without any GCC tool, for `stackcheck ui` and `advise`.
//! There is no disassembly then, and C++ names stay as they are in the file.

use super::collector::{Collector, Kind, Symbol};
use super::estimate::ESTIMATED;
use super::tools::GccTools;
use super::Mode;
use crate::calls::{self, CallGraph};
use crate::elf::Elf;
use crate::su::StackUsage;
use crate::Result;
use std::path::Path;

impl Collector {
    pub fn from_elf(elf: Elf, usage: Option<StackUsage>) -> Result<Self> {
        Self::with_tools(elf, usage, None)
    }

    /// With tools, functions also have their instructions, and C++ names are
    /// readable.
    pub fn with_tools(
        elf: Elf,
        usage: Option<StackUsage>,
        tools: Option<(&GccTools, &Path)>,
    ) -> Result<Self> {
        let mut collector = Self::new(Mode::Fixed, false);
        if let Some((tools, path)) = tools {
            collector.parse_assembly(&tools.assembly(path)?);
        }
        let nothing = StackUsage::default();
        let compiler = usage.as_ref().unwrap_or(&nothing);
        let sizes = elf.code_sizes();
        for function in &elf.functions {
            let name = crate::su::without_number(&function.name);
            let same = |u: &&crate::su::Usage| {
                crate::su::without_number(&u.function) == name
                    && function.source.as_ref().map_or(true, |s| *s == u.file)
            };
            let mut lines = compiler.entries.iter().filter(same);
            // Two files with this function: nobody can tell which it is.
            let line = lines.next().filter(|_| lines.next().is_none());
            let source = function.source.clone().or(line.map(|l| l.file.clone()));
            let digits = format!("{:08x}", function.address);
            let symbol = collector.entry(&function.name, u64::from(function.address), &digits);
            if symbol.kind.is_some() && symbol.asm.is_empty() {
                continue;
            }
            let size = sizes.get(&function.address).copied();
            symbol.kind = Some(Kind::Function);
            symbol.size = size.map(u64::from).filter(|s| *s > 0);
            symbol.declared_size = Some(u64::from(function.size)).filter(|s| *s > 0);
            symbol.raw_path = symbol.raw_path.take().or(source);
            symbol.line = symbol.line.or(line.map(|l| l.line));
        }
        for (address, (size, name)) in &elf.variables {
            let digits = format!("{address:08x}");
            let symbol = collector.entry(name, u64::from(*address), &digits);
            if symbol.kind.is_none() {
                symbol.kind = Some(Kind::Variable);
                symbol.size = Some(u64::from(*size)).filter(|s| *s > 0);
            }
        }
        if let Some((tools, _)) = tools {
            let names: Vec<String> = collector.symbols.iter().map(|s| s.name.clone()).collect();
            for (symbol, name) in collector.symbols.iter_mut().zip(tools.demangle(&names)?) {
                symbol.display_name = name;
            }
        }
        // Two folders above the firmware, as the original does it.
        let root = tools.and_then(|(_, path)| path.parent()?.parent());
        let root = root.filter(|r| !r.as_os_str().is_empty());
        collector.enhance(root.unwrap_or(Path::new(".")))?;

        let graph = CallGraph::with_estimates(&elf, compiler);
        for function in &elf.functions {
            let Some(id) = collector.at_address(u64::from(function.address)) else {
                continue;
            };
            let callees = graph.callees(function.address);
            let symbol: &mut Symbol = &mut collector.symbols[id];
            symbol.stack_size = graph.known_frame(function.address);
            symbol.stack_qualifiers = match compiler.frame(function) {
                Some(_) if compiler.is_unbounded(function) => "dynamic".into(),
                Some(_) => "static".into(),
                None => ESTIMATED.into(),
            };
            symbol.performs_indirect_call |= !calls::pointer_sites(&elf, function).is_empty();
            symbol.calls_itself |= graph.calls_itself(function.address);
            for callee in callees {
                if let Some(callee) = collector.at_address(u64::from(callee)) {
                    collector.add_call(id, callee);
                }
            }
        }
        collector.flag_float_functions();
        collector.build_call_trees();
        collector.tree = Some(crate::sizes::tree(&elf));
        collector.why = crate::why::Why::new(&elf).ok();
        collector.memory = Some(elf);
        collector.usage = usage;
        Ok(collector)
    }
}
