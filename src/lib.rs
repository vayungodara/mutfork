//! Mutation testing on live VM forks.
//!
//! mutfork boots one VM, builds the project in it, captures it once, and then
//! tests every mutant in its own fork of that running VM.

mod agent;
pub mod bench;
pub mod html;
mod midtest;
pub mod mock;
pub mod mutate;
pub mod project;
pub mod report;
pub mod runner;
pub mod schemata;
pub mod sdk;
pub mod settings;
mod template;
pub mod virtax;
