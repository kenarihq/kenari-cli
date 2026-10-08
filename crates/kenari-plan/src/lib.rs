//! Plans and the `Harness` trait. DESIGN.md §5–§6.3.
//!
//! The rule that keeps the codebase maintainable: **this crate and every harness
//! module do no I/O.** A harness receives a context and returns a plan, which is
//! plain data. The executor (`kenari-exec`) is the only thing that touches disk,
//! spawns processes or edits configs, so dry-run, diffs, backups, rollback and the
//! ownership manifest work the same for every harness, and every harness can be
//! snapshot-tested without a filesystem.

pub mod context;
pub mod harness;
pub mod install;
pub mod launch;
pub mod options;
pub mod probe;

pub use context::Choices;
pub use context::{InstallCx, LaunchCx, SharedCx};
pub use harness::{
    Depth, Detection, Guide, Harness, Kind, Lifecycle, Meta, PlanError, Strategy, Tier, UnreadFile,
};
pub use install::{
    Edit, EnvKey, Format, InstallPlan, KeyDelivery, KeyPlacement, Op, PasteKey, SecretCopy,
    KEY_PLACEHOLDER,
};
pub use launch::{
    count_key_slots, router_url_placeholder, Arg, CallerAuth, EnvValue, LaunchPlan, LockConvention,
    NativeLock, Notice, NoticeLevel, Part, Program, RouterSpec, ShadowContent, ShadowFile,
    ShadowId, ShadowSpec, TempFile, TempId, CAPABILITY_HEADER, ROUTER_URL_PLACEHOLDER,
    STAND_IN_PLACEHOLDER,
};
pub use options::{OptionSchema, OptionSpec, OptionValueKind};
pub use probe::{is_plain_relative, FileState, Probe, ProbeOutput, UnreadReason, SMALL_OUTPUT};
