//! Rendering of plans for `--dry-run` and `--json`. Neither half takes the key in a
//! form it could print: launch plans only say "the Kenari key goes here", and install
//! output masks every key-shaped value.

mod install_view;
mod launch_view;
pub mod paths;

pub use install_view::*;
pub use launch_view::*;
