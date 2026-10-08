//! Repo automation: `cargo xtask docs` (generate the harness matrix for kenarihq/docs),
//! `canary` (DESIGN.md §10), `drift` (upstream schema watch), `fixtures` (refresh the
//! catalog fixtures from the live gateway). Only `docs` exists so far.

mod docs;

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("docs") => match args.next().as_deref() {
            None => docs::write(),
            Some("--check") => docs::check(),
            Some(other) => usage(&format!("unknown option `{other}` for `docs`")),
        },
        Some(other) => usage(&format!("`{other}` is not implemented yet")),
        None => usage("no task given"),
    }
}

fn usage(why: &str) -> ExitCode {
    eprintln!("xtask: {why}");
    eprintln!("usage: cargo xtask docs [--check]");
    ExitCode::from(2)
}
