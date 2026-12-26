//! StackCheck: finds faults in compiled ARM firmware.
//!
//! It also compares JSON stack reports with the firmware they describe, and
//! with the compiler's own `.su` files. The [`web`] module makes the reports
//! and web pages. It is based on third-party work; see `THIRD-PARTY.md`.
//!
//! This library is there for the two programs and the tests. Its functions can
//! change with every version; scripts should use the programs, whose stable
//! parts are listed in `docs/INTERFACE.md`.

pub mod accepted;
pub mod builds;
pub mod calls;
mod circles;
pub mod cli;
pub mod compare;
mod constants;
pub mod crash;
pub mod deepest;
pub mod digest;
pub mod dma;
pub mod elf;
mod ends;
pub mod explain;
pub mod folder;
mod formats;
pub mod graph;
pub mod heap;
pub mod interrupts;
pub mod json;
pub mod lines;
pub mod map;
pub mod mcp;
pub mod mcu;
mod names;
pub mod newlib;
mod overrun;
pub mod places;
pub mod pointers;
mod removed;
pub mod render;
pub mod report;
pub mod savings;
pub mod sizes;
pub mod startup;
pub mod su;
pub mod tasks;
mod units;
pub mod verify;
mod waits;
pub mod web;
pub mod why;

/// Invalid or unsupported input. The CLI turns this into exit code 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn err<T>(message: impl Into<String>) -> Result<T> {
    Err(Error(message.into()))
}
