//! Reader for JSON stack reports, from `stackcheck-pages` or the original.

use crate::json::{self, Value};
use crate::{err, Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Display name (demangled for C++).
    pub function: String,
    /// Raw symbol name.
    pub name: String,
    /// `None` when the original printed `???`.
    pub size: Option<u64>,
    /// Written by stackcheck-pages, not by the original.
    pub address: Option<u32>,
    pub file: Option<String>,
    /// The size is an upper limit that stackcheck-pages read from machine code.
    pub estimated: bool,
    /// The compiler's size, where stackcheck-pages corrected it upwards.
    pub su_size: Option<u64>,
}

impl Frame {
    /// The size to look for in `.su` files.
    pub fn compiler_size(&self) -> Option<u64> {
        self.su_size.or(self.size)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub total: u64,
    pub limit: Option<u64>,
    /// Deepest path, outermost caller first.
    pub frames: Vec<Frame>,
    /// Position of `name` within `frames`.
    pub position: usize,
    /// Set when the report says exactly which code it describes.
    pub address: Option<u32>,
    /// What stackcheck-pages says the total leaves out. The original says nothing.
    pub gaps: Option<Gaps>,
    /// Addresses of all functions that the name could mean.
    pub others: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Gaps {
    pub unknown_stack: Vec<String>,
    pub dynamic_stack: Vec<String>,
    pub indirect_calls: Vec<String>,
    pub recursion: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub tag: String,
    pub entries: Vec<Entry>,
    /// `(name, address)` of every function. Version 0.8.0 of the original omits this list;
    /// later versions include it.
    pub addresses: Option<Vec<(String, u32)>>,
}

impl Report {
    pub fn read(path: &str, tag: Option<&str>) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| Error(format!("cannot read {path}: {e}")))?;
        Self::parse(&bytes, tag).map_err(|e| Error(format!("{path}: {e}")))
    }

    pub fn parse(bytes: &[u8], tag: Option<&str>) -> Result<Self> {
        let root = json::parse(bytes)?;
        let Some(tags) = root.as_object() else {
            return err("not a stack report: expected an object of tags");
        };
        let names = || {
            let names: Vec<&str> = tags.iter().map(|(name, _)| name.as_str()).collect();
            names.join(", ")
        };
        let (tag, body) = match (tag, tags) {
            (_, []) => return err("the report contains no tags"),
            (Some(wanted), _) => match tags.iter().find(|(name, _)| name == wanted) {
                Some(found) => found,
                None => return err(format!("no tag {wanted:?}; available: {}", names())),
            },
            (None, [only]) => only,
            (None, _) => {
                return err(format!("several tags; choose one with --tag: {}", names()));
            }
        };
        let Some(stack) = body.get("stack_report") else {
            return err(format!(
                "tag {tag:?} has no stack_report; make the report with --report-max-static-stack-usage"
            ));
        };
        let Some(stack) = stack.as_object() else {
            return err("stack_report must be an object");
        };
        let entries = stack
            .iter()
            .map(|(name, value)| {
                entry(name, value).map_err(|e| Error(format!("stack_report[{name:?}]: {e}")))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            tag: tag.clone(),
            entries,
            addresses: body.get("functions").map(addresses).transpose()?,
        })
    }

    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }
}

fn entry(name: &str, value: &Value) -> Result<Entry> {
    let bytes = |key: &str| match value.get(key).map(Value::as_u64) {
        Some(Some(n)) => Ok(Some(n)),
        Some(None) => err(format!("{key} must be a non-negative integer")),
        None => Ok(None),
    };
    let Some(total) = bytes("max_static_stack_size")? else {
        return err("max_static_stack_size is missing");
    };
    let limit = bytes("max_stack_size")?;
    let Some(stack) = value.get("call_stack").and_then(Value::as_array) else {
        return err("call_stack must be an array");
    };
    let frames: Vec<Frame> = stack.iter().map(frame).collect::<Result<_>>()?;
    let address = address(value)?;
    let described = |f: &Frame| match address {
        Some(_) => f.address == address,
        None => f.function == name,
    };
    let Some(position) = frames.iter().position(described) else {
        return err("the function does not appear in its own call_stack");
    };
    let known = frames
        .iter()
        .filter_map(|f| f.size)
        .try_fold(0u64, u64::checked_add);
    if known != Some(total) {
        return err(format!(
            "max_static_stack_size is {total} but its frames do not add up to that"
        ));
    }
    Ok(Entry {
        name: name.to_owned(),
        total,
        limit,
        frames,
        position,
        address,
        gaps: value.get("gaps").map(gaps).transpose()?,
        others: value
            .get("candidates")
            .map(candidates)
            .transpose()?
            .unwrap_or_default(),
    })
}

fn candidates(value: &Value) -> Result<Vec<u32>> {
    let addresses = value.as_array().map(|list| {
        let each = list.iter().map(|one| address(one).ok().flatten());
        each.collect::<Option<Vec<_>>>()
    });
    match addresses {
        Some(Some(addresses)) => Ok(addresses),
        _ => err("candidates must be a list of functions with an address"),
    }
}

fn gaps(value: &Value) -> Result<Gaps> {
    let list = |key: &str| -> Result<Vec<String>> {
        let names = value.get(key).and_then(Value::as_array).map(|names| {
            let names = names.iter().map(|n| n.as_str().map(str::to_owned));
            names.collect::<Option<Vec<_>>>()
        });
        match names {
            Some(Some(names)) => Ok(names),
            _ => err(format!("gaps.{key} must be a list of names")),
        }
    };
    Ok(Gaps {
        unknown_stack: list("unknown_stack")?,
        dynamic_stack: list("dynamic_stack")?,
        indirect_calls: list("indirect_calls")?,
        recursion: list("recursion")?,
    })
}

fn frame(value: &Value) -> Result<Frame> {
    let text = |key: &str| match value.get(key).and_then(Value::as_str) {
        Some(text) => Ok(text.to_owned()),
        None => err(format!("a call_stack frame has no {key:?} string")),
    };
    let size = match value.get("stack_size") {
        Some(Value::Str(unknown)) if unknown == "???" => None,
        Some(size) if size.as_u64().is_some() => size.as_u64(),
        _ => return err("a frame's stack_size must be a non-negative integer or \"???\""),
    };
    let su_size = match value.get("su_size").map(Value::as_u64) {
        None => None,
        Some(Some(su)) if size.is_some_and(|size| su < size) => Some(su),
        Some(_) => return err("a frame's su_size must be a number below its stack_size"),
    };
    Ok(Frame {
        su_size,
        function: text("function")?,
        name: text("name")?,
        size,
        address: address(value)?,
        file: value.get("file").and_then(Value::as_str).map(str::to_owned),
        estimated: matches!(value.get("estimated"), Some(Value::Bool(true))),
    })
}

fn address(value: &Value) -> Result<Option<u32>> {
    match value.get("address").map(Value::as_u64) {
        None => Ok(None),
        Some(address) => match address.and_then(|a| u32::try_from(a).ok()) {
            Some(address) => Ok(Some(address & !1)),
            None => err("address must be a 32-bit number"),
        },
    }
}

fn addresses(value: &Value) -> Result<Vec<(String, u32)>> {
    let Some(functions) = value.as_array() else {
        return err("functions must be an array");
    };
    functions
        .iter()
        .map(|function| {
            let name = function.get("name").and_then(Value::as_str);
            let address = function
                .get("address")
                .and_then(Value::as_u64)
                .and_then(|a| u32::try_from(a).ok());
            match (name, address) {
                (Some(name), Some(address)) => Ok((name.to_owned(), address & !1)),
                _ => err("a functions entry needs a name and a 32-bit address"),
            }
        })
        .collect()
}
