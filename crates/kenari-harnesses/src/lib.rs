//! Every supported coding tool. DESIGN.md §13. Harness modules are pure: see
//! `kenari_plan::Harness`.

use kenari_plan::Harness;

pub mod claude;
pub mod codex;
pub mod grok;

mod common;
mod roles;
#[cfg(test)]
mod testkit;

/// All harnesses, in the order `kenari harnesses` lists them.
pub fn all() -> &'static [&'static dyn Harness] {
    &[&claude::Claude, &codex::Codex, &grok::Grok]
}

pub fn find(id_or_alias: &str) -> Option<&'static dyn Harness> {
    let needle = id_or_alias.to_ascii_lowercase();
    all()
        .iter()
        .copied()
        .find(|h| h.meta().id == needle || h.meta().aliases.contains(&needle.as_str()))
}
