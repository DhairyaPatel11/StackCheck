//! A Rust port of [Puncover](https://github.com/HBehrens/puncover) 0.8.0.
//!
//! Puncover is copyright (c) 2014-present Heiko Behrens and MIT licensed; see
//! `LICENSE-puncover.txt` next to this file.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Behave like Puncover 0.8.0. `windows` selects its Windows path rules.
    Compat {
        windows: bool,
    },
    Fixed,
}
