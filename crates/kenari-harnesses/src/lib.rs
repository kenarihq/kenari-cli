//! Every supported coding tool. DESIGN.md §13. Harness modules are pure: see
//! `kenari_plan::Harness`.

use kenari_plan::Harness;

/// All harnesses, in the order `kenari harnesses` lists them.
pub fn all() -> &'static [&'static dyn Harness] {
    &[]
}

pub fn find(id_or_alias: &str) -> Option<&'static dyn Harness> {
    let needle = id_or_alias.to_ascii_lowercase();
    all()
        .iter()
        .copied()
        .find(|h| h.meta().id == needle || h.meta().aliases.contains(&needle.as_str()))
}
