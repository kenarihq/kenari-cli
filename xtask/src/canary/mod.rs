//! `cargo xtask canary` (DESIGN.md §10, docs/m5-spec.md D5).

#![allow(dead_code)] // until the engine (run.rs) uses every part

mod args;
mod prefix;
mod recipe;
mod report;
mod verdict;
mod watch;

use std::process::ExitCode;

pub fn run(argv: impl Iterator<Item = String>) -> ExitCode {
    match args::parse(argv) {
        Ok(_) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("xtask: {why}");
            eprintln!("{}", args::USAGE);
            ExitCode::from(2)
        }
    }
}
