//! The only crate that changes the machine. DESIGN.md §4–§5.
//!
//! - `describe(plan)`: human and `--json` rendering of a plan, with diffs for file
//!   edits and the key redacted everywhere.
//! - `launch(plan, key)`: per-process runtime dir (0700) under `Paths::runtime`, temp
//!   files (0600), shadow home, then spawn the harness with inherited stdio, forward
//!   signals, return its exit code, and clean up. Stale runtime dirs from dead pids are
//!   swept at start. The router arrives in M2: a plan that needs it is refused.
//! - `install(plan, key)` / `remove(harness)` / `sync(harness)`: atomic writes through
//!   `kenari_core::fsx` that refuse symlinks, per-file locks, timestamped backups (10 kept per file), the
//!   ownership manifest at `Paths::manifest_file()`, rollback of already-applied ops
//!   when a later op fails.
//! - The real `Probe` implementation (PATH resolution with Windows PATHEXT, version
//!   probing with a 5 s timeout).

pub mod describe;
pub mod install;
pub mod launch;
pub mod manifest;
pub mod probe;
pub mod shadow;
pub mod store;
