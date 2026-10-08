//! Core of the kenari client. Everything here is shared by every harness and every
//! command: how to reach the gateway (`endpoint`), what a model can do (`model`),
//! where the live list comes from (`catalog`), and the user's own state (`paths`,
//! `config`, `credentials`). Design: DESIGN.md §6 and §8–§9.

pub mod catalog;
pub mod childkeys;
pub mod config;
pub mod credentials;
pub mod endpoint;
pub mod error;
pub mod fsx;
pub mod gateway;
pub mod login;
pub mod model;
pub mod paths;
pub mod redact;

pub use endpoint::{AuthStyle, Endpoint, KeyRef, Protocol, UrlStyle};
pub use error::{Error, Result};
pub use model::{Effort, Modality, ModelSpec, Preset, Price, Reasoning};
