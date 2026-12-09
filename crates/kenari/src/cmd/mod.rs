//! One module per command. Each takes the resolved [`crate::ctx::Ctx`] and returns the
//! process exit code, or an error that `main` prints as `error: <message>`.

pub mod account;
pub mod configure;
pub mod doctor;
pub mod env;
pub mod harnesses;
pub mod models;
pub mod pay;
pub mod persist;
pub mod remove;
pub mod routing;
pub mod run;
pub mod session_cost;
pub mod setup;
pub mod shim;
pub mod status;
pub mod statusline;
pub mod sync;
pub mod tool;
pub mod trace;
pub mod update;
