//! `kenari trace <harness> [args...]` and `kenari trace --bundle [--out <file>]` (docs/m5-spec.md
//! D2, M5-9: the file is `--out`, never a word after `--bundle`).
//!
//! `trace <harness>` is `kenari run <harness> --trace -- args...`: the router's redacted trace
//! (no header, no body, no key, no stand-in; R90) goes to `<state>/traces/<utc timestamp>-<h>.jsonl`,
//! mode 0600, and its path is printed when the session ends. Old traces are removed when a new one
//! is made (14 days, 20 files; `kenari_exec::trace`).
//!
//! `trace --bundle` writes what a person sends to support, as one private tar.gz: the newest
//! trace, `kenari doctor --json`, `kenari harnesses --json`, kenari's version and this OS. Each
//! text goes through the redaction again on the way in, whatever wrote it, so a trace file from
//! an older kenari, or one edited by hand, cannot carry a key or a stand-in out. Nothing is
//! uploaded: kenari only says where the file is and what is in it.

use std::path::PathBuf;

use kenari_core::redact::redact_secrets;
use kenari_core::{Error, Result};
use kenari_exec::archive::{self, Entry};
use kenari_exec::trace;
use time::format_description::FormatItem;
use time::macros::format_description;
use time::OffsetDateTime;

use crate::cli::TraceArgs;
use crate::cmd::{doctor, harnesses, run};
use crate::ctx::{say, Ctx};
use crate::i18n::t;

/// The folder every file of the bundle unpacks into.
const FOLDER: &str = "kenari-support";
/// Most of a trace that goes into a bundle. A trace is a line per request, so this is a
/// session of tens of thousands of requests; a longer one keeps its end, where the failure is.
const TRACE_LIMIT: usize = 8 * 1024 * 1024;

const STAMP: &[FormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]-[minute]-[second]Z");

pub fn trace(ctx: &Ctx, args: &TraceArgs) -> Result<i32> {
    match (args.bundle, &args.harness) {
        // `--bundle pi` would have been a file named `pi`, and a harness id is the likeliest
        // word to follow it: refuse with the right form (M5-9) before anything is written.
        (true, Some(word)) => Err(Error::msg(t!("trace.bundle_form", word = word))),
        (true, None) => bundle(ctx, args.out.as_deref().unwrap_or("")),
        (false, Some(harness)) => run::traced(ctx, harness, &args.args),
        // clap requires one of the two.
        (false, None) => Err(Error::msg(t!("trace.nothing_given"))),
    }
}

/// The text of a trace for the bundle: redacted, and cut to its end when it is huge.
fn trace_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let text = if text.len() > TRACE_LIMIT {
        let mut from = text.len() - TRACE_LIMIT;
        while !text.is_char_boundary(from) {
            from += 1;
        }
        // From the start of a line: a half line is not JSON.
        let tail = &text[from..];
        match tail.find('\n') {
            Some(line) => tail[line + 1..].to_string(),
            None => String::new(),
        }
    } else {
        text.into_owned()
    };
    redact_secrets(&text)
}

fn bundle(ctx: &Ctx, file: &str) -> Result<i32> {
    let now = OffsetDateTime::now_utc();
    let stamp = now
        .format(STAMP)
        .map_err(|e| Error::msg(t!("trace.cannot_name", why = e)))?;
    let path = if file.is_empty() {
        PathBuf::from(format!("kenari-support-{stamp}.tar.gz"))
    } else {
        PathBuf::from(file)
    };

    let mut entries: Vec<Entry> = Vec::new();
    let mut add = |name: &str, text: &str| {
        entries.push(Entry {
            name: format!("{FOLDER}/{name}"),
            data: redact_secrets(text).into_bytes(),
        });
    };
    let newest = trace::list(&ctx.paths.state).into_iter().next();
    let mut trace_name = None;
    if let Some(file) = &newest {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match std::fs::read(file) {
            Ok(bytes) => {
                add(&format!("trace-{name}"), &trace_text(&bytes));
                trace_name = Some(name);
            }
            Err(e) => ctx
                .out
                .warn(&t!("trace.cannot_read", path = file.display(), why = e)),
        }
    }
    add("doctor.json", &doctor::json_text(ctx)?);
    add("harnesses.json", &harnesses::json_text(ctx));
    add(
        "about.txt",
        &format!(
            "kenari {}\nos {} {}\ngateway {}\nmade {}\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            ctx.gateway.origin(),
            now.format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
        ),
    );

    let bytes = archive::tar_gz(&entries, now.unix_timestamp().max(0) as u64)?;
    archive::write_new(&path, &bytes)?;

    ctx.out.ok(&t!("trace.wrote", path = path.display()));
    say!("{}", t!("trace.contains"));
    for entry in &entries {
        say!(
            "  {:<48} {}",
            entry.name.trim_start_matches(&format!("{FOLDER}/")),
            t!("trace.bytes", n = entry.data.len())
        );
    }
    match trace_name {
        Some(name) => say!("{}", t!("trace.newest", name = name)),
        None => say!("{}", t!("trace.none_yet")),
    }
    say!("{}", t!("trace.masked"));
    Ok(0)
}
