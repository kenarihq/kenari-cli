//! The command line of `cargo xtask canary`.

use std::path::PathBuf;

pub const USAGE: &str =
    "usage: cargo xtask canary [--harness <id>]... [--skip <id>]... [--prefix <dir>] [--json <file>] \
[--report <file>] [--keep] [--kenari <binary>] [--fakegw <binary>]";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// The harness ids to run; empty means every harness with a recipe.
    pub harnesses: Vec<String>,
    /// Harness ids to leave out of that set (the macOS runner leaves out Junie).
    pub skip: Vec<String>,
    /// Where installs and scratch worlds go. `None`: `target/canary` of the checkout.
    pub prefix: Option<PathBuf>,
    /// Where the machine-readable report is written.
    pub json: Option<PathBuf>,
    /// Where the markdown report is written.
    pub report: Option<PathBuf>,
    /// Keep the prefix when the run ends.
    pub keep: bool,
    /// A built `kenari` to test instead of building one.
    pub kenari: Option<PathBuf>,
    /// A built `kenari-fakegw` to copy instead of building one.
    pub fakegw: Option<PathBuf>,
}

pub fn parse(argv: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut args = Args::default();
    let mut argv = argv;
    while let Some(flag) = argv.next() {
        let mut value = |name: &str| argv.next().ok_or(format!("{name} needs a value"));
        match flag.as_str() {
            "--harness" | "--skip" => {
                let name = flag.clone();
                let v = value(&name)?;
                let ids: Vec<&str> = v.split(',').map(str::trim).collect();
                if ids.iter().any(|id| id.is_empty()) {
                    return Err(format!("{name} `{v}` has an empty harness id"));
                }
                let into = if name == "--skip" {
                    &mut args.skip
                } else {
                    &mut args.harnesses
                };
                into.extend(ids.into_iter().map(str::to_owned));
            }
            "--prefix" => args.prefix = Some(PathBuf::from(value("--prefix")?)),
            "--json" => args.json = Some(PathBuf::from(value("--json")?)),
            "--report" => args.report = Some(PathBuf::from(value("--report")?)),
            "--kenari" => args.kenari = Some(PathBuf::from(value("--kenari")?)),
            "--fakegw" => args.fakegw = Some(PathBuf::from(value("--fakegw")?)),
            "--keep" => args.keep = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}` for `canary`"))
            }
            other => {
                return Err(format!(
                    "unexpected argument `{other}` (harnesses go after --harness)"
                ))
            }
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(words: &[&str]) -> Result<Args, String> {
        parse(words.iter().map(|w| w.to_string()))
    }

    #[test]
    fn skip_takes_ids_like_harness() {
        let a = p(&["--skip", "junie", "--skip", "goose,kilo"]).unwrap();
        assert_eq!(a.skip, ["junie", "goose", "kilo"]);
        assert!(a.harnesses.is_empty());
        assert!(p(&["--skip", ""]).unwrap_err().contains("--skip"));
    }

    #[test]
    fn no_arguments_mean_every_harness_in_the_default_prefix() {
        assert_eq!(p(&[]).unwrap(), Args::default());
    }

    #[test]
    fn harness_may_repeat_and_take_a_comma_list() {
        let a = p(&["--harness", "aider", "--harness", "pi,kimi"]).unwrap();
        assert_eq!(a.harnesses, ["aider", "pi", "kimi"]);
    }

    #[test]
    fn every_flag_is_read() {
        let a = p(&[
            "--prefix", "/p", "--json", "out.json", "--report", "r.md", "--keep", "--kenari", "/k",
            "--fakegw", "/g",
        ])
        .unwrap();
        assert_eq!(a.prefix, Some(PathBuf::from("/p")));
        assert_eq!(a.json, Some(PathBuf::from("out.json")));
        assert_eq!(a.report, Some(PathBuf::from("r.md")));
        assert!(a.keep);
        assert_eq!(a.kenari, Some(PathBuf::from("/k")));
        assert_eq!(a.fakegw, Some(PathBuf::from("/g")));
    }

    #[test]
    fn an_unknown_flag_is_named() {
        let e = p(&["--frobnicate"]).unwrap_err();
        assert!(e.contains("--frobnicate"), "{e}");
    }

    #[test]
    fn a_flag_without_its_value_is_named() {
        let e = p(&["--prefix"]).unwrap_err();
        assert!(e.contains("--prefix needs a value"), "{e}");
        let e = p(&["--harness", ""]).unwrap_err();
        assert!(e.contains("--harness"), "{e}");
    }

    #[test]
    fn a_bare_word_is_refused() {
        let e = p(&["aider"]).unwrap_err();
        assert!(e.contains("aider"), "{e}");
    }
}
