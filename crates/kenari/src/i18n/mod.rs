//! The string catalog: every sentence the CLI prints, in English and Bahasa Indonesia,
//! under a stable key (docs/m5-spec.md D3).

#[cfg(test)]
mod scan;
#[cfg(test)]
mod tests;

pub mod parse;

/// A language the CLI can print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Id,
}

impl Lang {
    /// `KENARI_LANG` (`en`, `id`), else the first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is
    /// set and not empty, else English.
    pub fn detect(var: &dyn Fn(&str) -> Option<String>) -> Lang {
        let set = |name: &str| {
            var(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        if let Some(lang) = set("KENARI_LANG").and_then(|v| from_tag(&v)) {
            return lang;
        }
        // The first locale variable that is set decides, as in POSIX: `LC_ALL=C` is English
        // whatever `LANG` says.
        for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Some(value) = set(name) {
                return if is_indonesian(&value) {
                    Lang::Id
                } else {
                    Lang::En
                };
            }
        }
        Lang::En
    }
}

/// `en` or `id` (or a locale of either), for `KENARI_LANG`; anything else is not an answer.
fn from_tag(tag: &str) -> Option<Lang> {
    let tag = tag.to_ascii_lowercase();
    if is_indonesian(&tag) {
        Some(Lang::Id)
    } else if tag.split(['_', '-', '.', '@']).next() == Some("en") {
        Some(Lang::En)
    } else {
        None
    }
}

/// `id`, `id_ID`, `id_ID.UTF-8`, `id@euro`: the language code is exactly `id`.
fn is_indonesian(locale: &str) -> bool {
    let code = locale.split(['_', '-', '.', '@']).next().unwrap_or("");
    code.eq_ignore_ascii_case("id")
}

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

const EN_TEXT: &str = include_str!("en.cat");
const ID_TEXT: &str = include_str!("id.cat");

type Entries = HashMap<String, String>;

fn load(text: &str, name: &str) -> Entries {
    // The catalogs are compiled in and a test parses both, so this cannot fail in a release.
    parse::parse(text)
        .unwrap_or_else(|why| panic!("the {name} catalog is malformed: {why}"))
        .into_iter()
        .collect()
}

fn entries(lang: Lang) -> &'static Entries {
    static EN: OnceLock<Entries> = OnceLock::new();
    static ID: OnceLock<Entries> = OnceLock::new();
    match lang {
        Lang::En => EN.get_or_init(|| load(EN_TEXT, "English")),
        Lang::Id => ID.get_or_init(|| load(ID_TEXT, "Indonesian")),
    }
}

/// How many English scopes are open. The binary counts them process-wide (a probe thread
/// builds sentences too); a unit test counts its own thread's, so tests do not meet each other's.
#[cfg(not(test))]
static ENGLISH_SCOPES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    static ENGLISH_SCOPES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn english_scopes(change: isize) -> usize {
    #[cfg(not(test))]
    {
        use std::sync::atomic::Ordering::SeqCst;
        match change {
            1 => ENGLISH_SCOPES.fetch_add(1, SeqCst) + 1,
            -1 => ENGLISH_SCOPES.fetch_sub(1, SeqCst) - 1,
            _ => ENGLISH_SCOPES.load(SeqCst),
        }
    }
    #[cfg(test)]
    {
        ENGLISH_SCOPES.with(|n| {
            n.set(n.get().saturating_add_signed(change));
            n.get()
        })
    }
}

/// Closes an English scope, also when the code inside it panics.
struct EnglishScope;

impl EnglishScope {
    fn open() -> EnglishScope {
        english_scopes(1);
        EnglishScope
    }
}

impl Drop for EnglishScope {
    fn drop(&mut self) {
        english_scopes(-1);
    }
}

/// English from here to the end of the process: the whole of a `--json` command.
pub fn force_english() {
    std::mem::forget(EnglishScope::open());
}

/// Run `f` with every sentence in English whatever the language is: the words of a `--json`
/// document are for programs and do not change with the person's language.
pub fn english<R>(f: impl FnOnce() -> R) -> R {
    let _scope = EnglishScope::open();
    f()
}

/// The language this process prints: decided once, from the environment.
#[cfg(not(test))]
pub fn lang() -> Lang {
    static LANG: OnceLock<Lang> = OnceLock::new();
    if english_scopes(0) > 0 {
        return Lang::En;
    }
    *LANG.get_or_init(|| Lang::detect(&|name| std::env::var(name).ok()))
}

#[cfg(test)]
thread_local! {
    static TEST_LANG: std::cell::Cell<Lang> = const { std::cell::Cell::new(Lang::En) };
}

/// Unit tests print English unless one asks for [`with_lang`]: a developer's own `LANG` must
/// not change what they assert.
#[cfg(test)]
pub fn lang() -> Lang {
    if english_scopes(0) > 0 {
        return Lang::En;
    }
    TEST_LANG.with(std::cell::Cell::get)
}

/// Run `f` as if the process language were `lang` (unit tests only; the binary reads the
/// environment once).
#[cfg(test)]
pub fn with_lang<R>(lang: Lang, f: impl FnOnce() -> R) -> R {
    let before = TEST_LANG.with(|cell| cell.replace(lang));
    let result = f();
    TEST_LANG.with(|cell| cell.set(before));
    result
}

/// `key` in `first`, else in `second`.
fn find<'a>(first: &'a Entries, second: &'a Entries, key: &str) -> Option<&'a String> {
    first.get(key).or_else(|| second.get(key))
}

/// Every entry of a language, for tests outside this module.
#[cfg(test)]
pub fn catalog_for_tests(lang: Lang) -> HashMap<String, String> {
    entries(lang).clone()
}

/// The text under `key` in the current language, with `{name}` replaced by the matching value
/// of `args`. A key the Indonesian catalog lacks prints in English; one neither has prints as
/// itself (a test fails on both, so a release never shows either).
pub fn tr(key: &str, args: &[(&str, &dyn Display)]) -> String {
    let text = find(entries(lang()), entries(Lang::En), key);
    let Some(text) = text else {
        debug_assert!(false, "no catalog entry `{key}`");
        return key.to_string();
    };
    let looked_up = |name: &str| {
        let found = args.iter().find(|(n, _)| *n == name);
        debug_assert!(found.is_some(), "`{key}` needs `{{{name}}}`");
        Some(found.map_or_else(|| format!("{{{name}}}"), |(_, value)| value.to_string()))
    };
    parse::render(text, &looked_up).unwrap_or_else(|_| text.clone())
}

/// `tr`, with a count: the entry `key.one` when `n` is 1, else `key.other`. `{n}` is filled in.
pub fn tr_n(key: &str, n: usize, args: &[(&str, &dyn Display)]) -> String {
    let key = format!("{key}.{}", if n == 1 { "one" } else { "other" });
    let mut all: Vec<(&str, &dyn Display)> = vec![("n", &n)];
    all.extend_from_slice(args);
    tr(&key, &all)
}

/// `t!("key", name = value, ...)`: the catalog text for `key`, in the language of the process.
macro_rules! t {
    ($key:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::tr(
            $key,
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),*],
        )
    };
}

/// `tn!("key", count, name = value, ...)`: `t!` for a sentence with a singular and a plural,
/// kept as the entries `key.one` and `key.other`; `{n}` is the count.
macro_rules! tn {
    ($key:literal, $n:expr $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::tr_n(
            $key,
            $n,
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),*],
        )
    };
}

pub(crate) use {t, tn};

/// `a, b and c`: the items joined with the language's "and".
pub fn join_and<S: AsRef<str>>(items: &[S]) -> String {
    items
        .iter()
        .map(|item| item.as_ref().to_string())
        .reduce(|a, b| t!("list.and", a = a, b = b))
        .unwrap_or_default()
}

/// The items joined with the language's "or".
pub fn join_or<S: AsRef<str>>(items: &[S]) -> String {
    items
        .iter()
        .map(|item| item.as_ref().to_string())
        .reduce(|a, b| t!("list.or", a = a, b = b))
        .unwrap_or_default()
}

/// The items of a list whose items hold commas and parentheses of their own, in the language's
/// separator: `; ` in English, a comma in Indonesian (which keeps no semicolons, M5-11).
pub fn join_items<S: AsRef<str>>(items: &[S]) -> String {
    items
        .iter()
        .map(|item| item.as_ref().to_string())
        .reduce(|a, b| t!("list.item", a = a, b = b))
        .unwrap_or_default()
}

/// Steps to do one after the other: `; ` in English, ", lalu" in Indonesian.
pub fn join_steps<S: AsRef<str>>(items: &[S]) -> String {
    items
        .iter()
        .map(|item| item.as_ref().to_string())
        .reduce(|a, b| t!("list.step", a = a, b = b))
        .unwrap_or_default()
}

/// An error as the person reads it. The errors the CLI raises are built from catalog text where
/// they are made; the three the core library raises on its own and every command can meet (no
/// login, a rejected credential, an invalid config) are translated here. A cause that came from
/// a library or the operating system keeps its own wording inside the sentence around it.
pub fn error_text(error: &kenari_core::Error) -> String {
    use kenari_core::Error;
    match error {
        Error::LoginRequired => t!("error.login_required"),
        Error::Unauthorized { status } => t!("error.unauthorized", status = status),
        Error::Config(why) => t!("error.invalid_config", why = why),
        other => other.to_string(),
    }
}

/// Tell an Indonesian reader, once, that the harness modules' own words are English
/// (docs/m5-spec.md D3). Nothing is said in English.
pub fn note_module_text(ctx: &crate::ctx::Ctx) {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if lang() == Lang::Id && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
        ctx.out.note(&t!("lang.module_text_english"));
    }
}
