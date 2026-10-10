//! `kenari doctor` (placeholder while the other commands compile).
use kenari_core::Result;

use crate::cli::DoctorArgs;
use crate::ctx::Ctx;

pub fn doctor(_ctx: &Ctx, _args: &DoctorArgs) -> Result<i32> {
    Ok(0)
}
