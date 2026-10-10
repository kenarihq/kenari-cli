//! The only crate that changes the machine. DESIGN.md §4–§5.
//!
//! - `describe(plan)`: human and `--json` rendering of a plan, with diffs for file
//!   edits and the key redacted everywhere.
//! - `launch(plan, key, paths, router)`: per-process runtime dir (0700) under
//!   `Paths::runtime`, temp files (0600), shadow home, the router when the plan has one
//!   (started in this process, stopped after the harness exits on every path), then
//!   spawn the harness with inherited stdio, forward signals, return its exit code, and
//!   clean up. Stale runtime dirs from dead pids are swept at start.
//! - `protect`: kenari's own directories, which no shadow links and no plan names (R91).
//! - `effort`: the effort levels the router observed, appended to the state dir for
//!   `kenari status`.
//! - `install(plan, key)` / `remove(harness)` / `sync(harness)`: atomic writes through
//!   `kenari_core::fsx` that refuse symlinks, per-file locks, timestamped backups (10 kept per file), the
//!   ownership manifest at `Paths::manifest_file()`, rollback of already-applied ops
//!   when a later op fails.
//! - The real `Probe` implementation (PATH resolution with Windows PATHEXT, version
//!   probing with a 5 s timeout).

pub mod archive;
pub mod children;
pub mod describe;
pub mod effort;
pub mod inspect;
pub mod install;
pub mod launch;
pub mod lock;
pub mod manifest;
pub mod probe;
pub mod protect;
pub mod shadow;
pub mod shim;
pub mod store;
#[cfg(feature = "targetkit")]
pub mod targetkit;
pub mod trace;
