//! Repo automation: `cargo xtask docs` (the harness table in `docs/harnesses.md`, and with
//! `--site` the integration pages of the docs site), `i18n-review` (`docs/i18n-review.md`, the
//! string catalog side by side), `canary` (DESIGN.md §10), `drift`
//! (upstream schema watch), `fixtures` (refresh the catalog fixtures from the live gateway).
//! `docs` and `canary` exist so far.

mod canary;
mod docs;
mod i18n_review;
mod release_doc;
mod site;

use std::path::PathBuf;
use std::process::ExitCode;

/// What `cargo xtask docs ...` was asked to do.
#[derive(Debug, PartialEq, Eq)]
enum Docs {
    /// Rewrite `docs/harnesses.md`.
    Table,
    /// Compare `docs/harnesses.md` with the registry.
    CheckTable,
    /// Write the integration pages of the docs repository at `path`, or with `check` only
    /// compare them with the registry.
    Site { path: PathBuf, check: bool },
}

fn parse_docs(args: impl IntoIterator<Item = String>) -> Result<Docs, String> {
    let mut path: Option<PathBuf> = None;
    let mut check = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--check" if check => return Err("`--check` given twice".to_string()),
            "--check" => check = true,
            "--site" if path.is_some() => return Err("`--site` given twice".to_string()),
            "--site" => match args.next() {
                Some(value) if !value.starts_with("--") => path = Some(PathBuf::from(value)),
                _ => return Err("`--site` needs the path of the docs repository".to_string()),
            },
            other => return Err(format!("unknown option `{other}` for `docs`")),
        }
    }
    Ok(match (path, check) {
        (Some(path), check) => Docs::Site { path, check },
        (None, true) => Docs::CheckTable,
        (None, false) => Docs::Table,
    })
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("docs") => match parse_docs(args) {
            Ok(Docs::Table) => docs::write(),
            Ok(Docs::CheckTable) => docs::check(),
            Ok(Docs::Site { path, check }) => docs::site(&path, check),
            Err(why) => usage(&why),
        },
        Some("i18n-review") => match args.next().as_deref() {
            None => i18n_review::write(),
            Some("--check") => i18n_review::check(),
            Some(other) => usage(&format!("unknown option `{other}` for `i18n-review`")),
        },
        Some("canary") => canary::run(args),
        Some(other) => usage(&format!("`{other}` is not implemented yet")),
        None => usage("no task given"),
    }
}

fn usage(why: &str) -> ExitCode {
    eprintln!("xtask: {why}");
    eprintln!("usage: cargo xtask docs [--check]");
    eprintln!("       cargo xtask i18n-review [--check]");
    eprintln!("       cargo xtask docs --site <path to kenarihq/docs> [--check]");
    eprintln!(
        "       cargo xtask canary [--harness <id>]... [--prefix <dir>] [--json <file>] [--keep]"
    );
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Docs, String> {
        parse_docs(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn docs_without_options_writes_the_table_and_check_compares_it() {
        assert_eq!(parse(&[]), Ok(Docs::Table));
        assert_eq!(parse(&["--check"]), Ok(Docs::CheckTable));
    }

    #[test]
    fn site_takes_a_path_and_an_optional_check_in_either_order() {
        let site = |check| Docs::Site {
            path: PathBuf::from("/d"),
            check,
        };
        assert_eq!(parse(&["--site", "/d"]), Ok(site(false)));
        assert_eq!(parse(&["--site", "/d", "--check"]), Ok(site(true)));
        assert_eq!(parse(&["--check", "--site", "/d"]), Ok(site(true)));
    }

    #[test]
    fn a_bad_command_line_is_a_usage_error_that_says_what_is_wrong() {
        for (args, why) in [
            (vec!["--site"], "needs the path"),
            (vec!["--site", "--check"], "needs the path"),
            (vec!["--site", "a", "--site", "b"], "twice"),
            (vec!["--check", "--check"], "twice"),
            (vec!["--bogus"], "unknown option `--bogus`"),
            (vec!["extra"], "unknown option `extra`"),
        ] {
            let e = parse(&args).expect_err(&format!("{args:?}"));
            assert!(e.contains(why), "{args:?}: {e}");
        }
    }
}
