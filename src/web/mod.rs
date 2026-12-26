//! Reports and web pages. A Rust port of third-party work under the MIT
//! license, called "the original" in the comments here. Its name, copyright
//! and license are in `THIRD-PARTY.md` and `LICENSE-third-party.txt`.
//!
//! [`Mode::Compat`] reproduces version 0.8.0, including its mistakes, so the
//! port can be checked against the original. [`Mode::Fixed`] is the default.
//! Every difference between the two is a branch on [`Mode`].

pub mod advice;
mod calls;
pub mod cli;
pub mod collector;
pub mod estimate;
pub mod export;
pub mod html;
mod interrupts;
pub mod lines;
pub mod memory;
mod pages;
mod plain;
mod pointers;
pub mod save;
pub mod server;
mod sizes;
pub mod stack;
pub mod tools;
mod why;
mod words;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Behave like version 0.8.0 of the original. `windows` selects its Windows path rules.
    Compat {
        windows: bool,
    },
    Fixed,
}
