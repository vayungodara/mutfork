//! Mutation testing on live VM forks.
//!
//! mutfork boots one VM, builds the project in it, captures it once, and then
//! tests every mutant in its own fork of that running VM.

pub mod html;
pub mod mock;
pub mod mutate;
pub mod project;
pub mod report;
pub mod runner;
pub mod sdk;
pub mod settings;
pub mod virtax;
