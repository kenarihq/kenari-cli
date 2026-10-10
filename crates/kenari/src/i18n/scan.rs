//! Reading the crate's own source in tests: where the catalog is used, and whether anything
//! the CLI prints went around it (docs/m5-spec.md D3).

use std::path::{Path, PathBuf};

/// Every `.rs` file under `dir`, sorted.
pub fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The crate's `src` directory.
pub fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// `path` relative to `src`, with `/` separators.
pub fn short(path: &Path) -> String {
    path.strip_prefix(src_dir())
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

/// One token of Rust source that matters here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// A string literal, escapes resolved only for `\"` and `\\` (enough to read its words).
    Str(String),
    /// Anything else, comments removed.
    Code(String),
}

/// Splits `source` into string literals and the code between them, dropping comments. Raw
/// strings and char literals are handled well enough for this crate's sources.
pub fn pieces(source: &str) -> Vec<Piece> {
    let bytes: Vec<char> = source.chars().collect();
    let mut out: Vec<Piece> = Vec::new();
    let mut code = String::new();
    let mut i = 0;
    let flush = |code: &mut String, out: &mut Vec<Piece>| {
        if !code.is_empty() {
            out.push(Piece::Code(std::mem::take(code)));
        }
    };
    while i < bytes.len() {
        let c = bytes[i];
        let next = bytes.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            while i < bytes.len() && bytes[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == '*' && bytes[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if c == 'r' && matches!(next, Some('"') | Some('#')) && is_raw_start(&bytes, i) {
            let mut j = i + 1;
            let mut hashes = 0;
            while bytes[j] == '#' {
                hashes += 1;
                j += 1;
            }
            j += 1; // the opening quote
            let mut text = String::new();
            while j < bytes.len() {
                if bytes[j] == '"' && (0..hashes).all(|k| bytes.get(j + 1 + k) == Some(&'#')) {
                    break;
                }
                text.push(bytes[j]);
                j += 1;
            }
            flush(&mut code, &mut out);
            out.push(Piece::Str(text));
            i = j + 1 + hashes;
        } else if c == '"' {
            let mut j = i + 1;
            let mut text = String::new();
            while j < bytes.len() && bytes[j] != '"' {
                if bytes[j] == '\\' {
                    j += 1;
                    match bytes.get(j) {
                        Some('n') => text.push('\n'),
                        Some('\n') => {
                            // A line continuation: the next line's indentation is not text.
                            while bytes.get(j + 1).is_some_and(|c| c.is_whitespace()) {
                                j += 1;
                            }
                        }
                        Some(other) => text.push(*other),
                        None => {}
                    }
                } else {
                    text.push(bytes[j]);
                }
                j += 1;
            }
            flush(&mut code, &mut out);
            out.push(Piece::Str(text));
            i = j + 1;
        } else if c == '\'' && is_char_literal(&bytes, i) {
            // 'x', '\n', '\'' : keep as code, but do not let a quote inside open a string.
            let mut j = i + 1;
            if bytes[j] == '\\' {
                j += 1;
            }
            j += 1;
            while j < bytes.len() && bytes[j] != '\'' {
                j += 1;
            }
            code.push_str("'c'");
            i = j + 1;
        } else {
            code.push(c);
            i += 1;
        }
    }
    flush(&mut code, &mut out);
    out
}

fn is_raw_start(bytes: &[char], i: usize) -> bool {
    if i > 0 && (bytes[i - 1].is_alphanumeric() || bytes[i - 1] == '_') {
        return false;
    }
    let mut j = i + 1;
    while bytes.get(j) == Some(&'#') {
        j += 1;
    }
    bytes.get(j) == Some(&'"')
}

fn is_char_literal(bytes: &[char], i: usize) -> bool {
    matches!(
        (bytes.get(i + 1), bytes.get(i + 2)),
        (Some('\\'), _) | (Some(_), Some('\''))
    )
}

/// A macro call found in the source: its name and its top-level arguments, each as pieces.
#[derive(Debug)]
pub struct Call {
    pub name: String,
    pub args: Vec<Vec<Piece>>,
}

/// Every `name!(...)`, `name!{...}` or `name!` call of the macros in `names`, in `pieces`.
pub fn macro_calls(pieces: &[Piece], names: &[&str]) -> Vec<Call> {
    // Flatten into one char stream where a string literal is a single placeholder char, so
    // parentheses inside strings do not count, and keep the pieces to rebuild the arguments.
    let mut calls = Vec::new();
    for (index, piece) in pieces.iter().enumerate() {
        let Piece::Code(code) = piece else { continue };
        for name in names {
            let needle = format!("{name}!");
            let mut from = 0;
            while let Some(found) = code[from..].find(&needle) {
                let at = from + found;
                from = at + needle.len();
                let before = code[..at].chars().next_back();
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let rest = &code[from..];
                let trimmed = rest.trim_start();
                let Some(open) = trimmed
                    .chars()
                    .next()
                    .filter(|c| matches!(c, '(' | '[' | '{'))
                else {
                    continue;
                };
                let offset = from + (rest.len() - trimmed.len()) + 1;
                if let Some(args) = collect_args(pieces, index, offset, open) {
                    calls.push(Call {
                        name: (*name).to_string(),
                        args,
                    });
                }
            }
        }
    }
    calls
}

fn collect_args(
    pieces: &[Piece],
    start: usize,
    offset: usize,
    open: char,
) -> Option<Vec<Vec<Piece>>> {
    let close = match open {
        '(' => ')',
        '[' => ']',
        _ => '}',
    };
    let mut depth = 1;
    let mut args: Vec<Vec<Piece>> = vec![Vec::new()];
    let mut index = start;
    let mut skip = offset;
    while index < pieces.len() {
        match &pieces[index] {
            Piece::Str(text) => args.last_mut().unwrap().push(Piece::Str(text.clone())),
            Piece::Code(code) => {
                let mut current = String::new();
                for c in code.chars().skip(skip) {
                    match c {
                        '(' | '[' | '{' => {
                            depth += 1;
                            current.push(c);
                        }
                        ')' | ']' | '}' => {
                            depth -= 1;
                            if depth == 0 {
                                if !current.trim().is_empty() {
                                    args.last_mut().unwrap().push(Piece::Code(current));
                                }
                                let _ = close;
                                return Some(args);
                            }
                            current.push(c);
                        }
                        ',' if depth == 1 => {
                            if !current.trim().is_empty() {
                                args.last_mut()
                                    .unwrap()
                                    .push(Piece::Code(std::mem::take(&mut current)));
                            }
                            args.push(Vec::new());
                        }
                        _ => current.push(c),
                    }
                }
                if !current.trim().is_empty() {
                    args.last_mut().unwrap().push(Piece::Code(current));
                }
            }
        }
        index += 1;
        skip = 0;
    }
    None
}
