use std::collections::{BTreeMap, BTreeSet};

use super::parse::{parse, placeholders, render, sections, Section};
use super::scan::{self, Piece};
use super::*;

fn lang_of(pairs: &[(&str, &str)]) -> Lang {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Lang::detect(&|name| {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    })
}

#[test]
fn kenari_lang_picks_the_language() {
    assert_eq!(lang_of(&[("KENARI_LANG", "id")]), Lang::Id);
    assert_eq!(lang_of(&[("KENARI_LANG", "en")]), Lang::En);
    assert_eq!(lang_of(&[("KENARI_LANG", " ID ")]), Lang::Id);
}

#[test]
fn kenari_lang_beats_the_locale_in_both_directions() {
    assert_eq!(
        lang_of(&[("KENARI_LANG", "en"), ("LANG", "id_ID.UTF-8")]),
        Lang::En
    );
    assert_eq!(
        lang_of(&[("KENARI_LANG", "id"), ("LC_ALL", "en_US.UTF-8")]),
        Lang::Id
    );
}

#[test]
fn the_locale_variables_are_read_in_posix_order() {
    assert_eq!(lang_of(&[("LANG", "id_ID.UTF-8")]), Lang::Id);
    assert_eq!(lang_of(&[("LC_MESSAGES", "id_ID")]), Lang::Id);
    assert_eq!(lang_of(&[("LC_ALL", "id")]), Lang::Id);
    // The first one that is set decides, as in POSIX: LC_ALL=C is English whatever LANG says.
    assert_eq!(
        lang_of(&[("LC_ALL", "C"), ("LANG", "id_ID.UTF-8")]),
        Lang::En
    );
    assert_eq!(
        lang_of(&[("LC_MESSAGES", "en_US"), ("LANG", "id_ID")]),
        Lang::En
    );
    // An empty variable counts as unset.
    assert_eq!(lang_of(&[("LC_ALL", ""), ("LANG", "id_ID")]), Lang::Id);
}

#[test]
fn only_a_locale_that_is_indonesian_counts() {
    for id in ["id", "id_ID", "id_ID.UTF-8", "id@euro", "ID_ID", "id.UTF-8"] {
        assert_eq!(lang_of(&[("LANG", id)]), Lang::Id, "{id}");
    }
    for other in [
        "ido", "idx_XX", "in_ID", "en_ID", "C", "POSIX", "de_DE", "i",
    ] {
        assert_eq!(lang_of(&[("LANG", other)]), Lang::En, "{other}");
    }
}

#[test]
fn an_unknown_kenari_lang_falls_back_to_the_locale() {
    assert_eq!(
        lang_of(&[("KENARI_LANG", "fr"), ("LANG", "id_ID")]),
        Lang::Id
    );
    assert_eq!(lang_of(&[("KENARI_LANG", ""), ("LANG", "id_ID")]), Lang::Id);
    assert_eq!(lang_of(&[("KENARI_LANG", "fr")]), Lang::En);
}

#[test]
fn nothing_set_is_english() {
    assert_eq!(lang_of(&[]), Lang::En);
}

#[test]
fn a_catalog_file_is_read_line_by_line() {
    let text = "# a comment\n\nsetup.title = Set up {tool}\nsetup.two = one\\ntwo \\\\ end\n";
    let entries = parse(text).unwrap();
    assert_eq!(
        entries,
        vec![
            ("setup.title".to_string(), "Set up {tool}".to_string()),
            ("setup.two".to_string(), "one\ntwo \\ end".to_string()),
        ]
    );
}

#[test]
fn a_bad_catalog_line_names_its_line_number() {
    let err = parse("a.b = ok\nnot an entry\n").unwrap_err();
    assert!(err.contains("line 2"), "{err}");
    let err = parse("a.b = ok\na.b = again\n").unwrap_err();
    assert!(err.contains("line 2") && err.contains("a.b"), "{err}");
    let err = parse("Bad Key = x\n").unwrap_err();
    assert!(err.contains("line 1"), "{err}");
}

#[test]
fn placeholders_are_the_names_in_braces_and_doubled_braces_are_text() {
    let names = placeholders("{a} and {b_2} and {a}, {{not}} one").unwrap();
    assert_eq!(
        names.into_iter().collect::<Vec<_>>(),
        vec!["a".to_string(), "b_2".to_string()]
    );
    assert!(placeholders("open { brace").is_err());
    assert!(placeholders("close } brace").is_err());
    assert!(placeholders("{Bad Name}").is_err());
}

#[test]
fn rendering_fills_named_placeholders_and_unescapes_braces() {
    let lookup = |name: &str| match name {
        "n" => Some("3".to_string()),
        "who" => Some("Ana".to_string()),
        _ => None,
    };
    assert_eq!(
        render("{who} has {n} {{items}}", &lookup).unwrap(),
        "Ana has 3 {items}"
    );
    assert!(render("{missing}", &lookup).is_err());
}

#[test]
fn a_key_is_looked_up_in_the_current_language() {
    assert_eq!(with_lang(Lang::En, || tr("label.warning", &[])), "warning:");
    assert_eq!(
        with_lang(Lang::Id, || tr("label.warning", &[])),
        "peringatan:"
    );
}

#[test]
fn unit_tests_print_english_unless_a_test_asks_otherwise() {
    assert_eq!(lang(), Lang::En);
    assert_eq!(with_lang(Lang::Id, lang), Lang::Id);
    assert_eq!(lang(), Lang::En);
}

#[test]
fn placeholders_take_the_named_values() {
    let args: [(&str, &dyn std::fmt::Display); 2] = [("age", &"2d"), ("error", &"timed out")];
    assert_eq!(
        with_lang(Lang::En, || tr("catalog_source.stale", &args)),
        "stale cache, 2d old (refresh failed: timed out)"
    );
    assert_eq!(
        with_lang(Lang::Id, || tr("catalog_source.stale", &args)),
        "cache kedaluwarsa, berumur 2d (pembaruan gagal: timed out)"
    );
}

#[test]
fn a_key_missing_from_indonesian_prints_the_english_text() {
    let en: Entries = [("only.here".to_string(), "English only".to_string())].into();
    let id = Entries::new();
    assert_eq!(find(&id, &en, "only.here").unwrap(), "English only");
    assert_eq!(find(&id, &en, "nowhere"), None);
}

#[test]
fn an_english_scope_wins_over_the_language_and_then_ends() {
    with_lang(Lang::Id, || {
        assert_eq!(tr("label.warning", &[]), "peringatan:");
        assert_eq!(english(|| tr("label.warning", &[])), "warning:");
        assert_eq!(tr("label.warning", &[]), "peringatan:");
    });
}

#[test]
fn an_english_scope_ends_even_when_the_code_inside_panics() {
    with_lang(Lang::Id, || {
        let result = std::panic::catch_unwind(|| english(|| panic!("inside")));
        assert!(result.is_err());
        assert_eq!(tr("label.warning", &[]), "peringatan:");
    });
}

// ---- the catalogs as a whole ----

fn catalog(text: &str) -> BTreeMap<String, String> {
    parse(text).unwrap().into_iter().collect()
}

fn en_catalog() -> BTreeMap<String, String> {
    catalog(EN_TEXT)
}

fn id_catalog() -> BTreeMap<String, String> {
    catalog(ID_TEXT)
}

#[test]
fn both_catalogs_have_exactly_the_same_keys() {
    let (en, id) = (en_catalog(), id_catalog());
    let only_en: Vec<&String> = en.keys().filter(|k| !id.contains_key(*k)).collect();
    let only_id: Vec<&String> = id.keys().filter(|k| !en.contains_key(*k)).collect();
    assert!(only_en.is_empty(), "keys only in English: {only_en:?}");
    assert!(only_id.is_empty(), "keys only in Indonesian: {only_id:?}");
    assert!(en.len() > 100, "the catalog looks empty: {} keys", en.len());
}

#[test]
fn every_key_has_the_same_placeholders_in_both_languages() {
    let (en, id) = (en_catalog(), id_catalog());
    let mut wrong = Vec::new();
    for (key, text) in &en {
        let Some(other) = id.get(key) else { continue };
        let a = placeholders(text).unwrap_or_else(|why| panic!("{key} (en): {why}"));
        let b = placeholders(other).unwrap_or_else(|why| panic!("{key} (id): {why}"));
        if a != b {
            wrong.push(format!("{key}: en {a:?}, id {b:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "placeholders differ:\n{}",
        wrong.join("\n")
    );
}

#[test]
fn a_translation_is_never_empty_and_no_line_ends_in_a_space() {
    for (name, text) in [("en", EN_TEXT), ("id", ID_TEXT)] {
        for (number, line) in text.lines().enumerate() {
            assert!(
                !line.ends_with(' '),
                "{name}.cat line {}: trailing space (an editor would strip it)",
                number + 1
            );
        }
    }
    for (key, text) in en_catalog().iter().chain(id_catalog().iter()) {
        assert!(!text.trim().is_empty(), "{key} is empty");
    }
}

/// How the crate's source calls the catalog: key, the names it passes, and where.
struct Use {
    file: String,
    key: String,
    plural: bool,
    names: BTreeSet<String>,
}

fn catalog_uses() -> Vec<Use> {
    let mut uses = Vec::new();
    for path in scan::rust_files(&scan::src_dir()) {
        let file = scan::short(&path);
        // The scanner and the tests quote keys that do not exist.
        if matches!(
            file.as_str(),
            "i18n/tests.rs" | "i18n/scan.rs" | "i18n/parse.rs"
        ) {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        for call in scan::macro_calls(&scan::pieces(&source), &["t", "tn"]) {
            let plural = call.name == "tn";
            let key = match call.args.first().map(Vec::as_slice) {
                Some([Piece::Str(key)]) => key.clone(),
                other => panic!(
                    "{file}: {}! needs a literal key first, got {other:?}",
                    call.name
                ),
            };
            let named = &call.args[if plural { 2 } else { 1 }.min(call.args.len())..];
            let mut names = BTreeSet::new();
            for arg in named {
                let Some(Piece::Code(head)) = arg.first() else {
                    if arg.is_empty() {
                        continue; // a trailing comma
                    }
                    panic!("{file}: `{key}`: an argument must be `name = value`: {arg:?}");
                };
                let head = head.trim_start();
                let name: String = head
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                let after = head[name.len()..].trim_start();
                assert!(
                    !name.is_empty() && after.starts_with('=') && !after.starts_with("=="),
                    "{file}: `{key}`: an argument must be `name = value`, got `{head}`"
                );
                names.insert(name);
            }
            uses.push(Use {
                file: file.clone(),
                key,
                plural,
                names,
            });
        }
    }
    uses
}

#[test]
fn every_catalog_call_names_a_real_key_and_passes_exactly_its_placeholders() {
    let en = en_catalog();
    let uses = catalog_uses();
    assert!(uses.len() > 50, "the scan found only {} calls", uses.len());
    let mut wrong = Vec::new();
    for u in &uses {
        let keys = if u.plural {
            vec![format!("{}.one", u.key), format!("{}.other", u.key)]
        } else {
            vec![u.key.clone()]
        };
        for key in keys {
            let Some(text) = en.get(&key) else {
                wrong.push(format!("{}: no entry `{key}`", u.file));
                continue;
            };
            let mut wanted = placeholders(text).unwrap();
            if u.plural {
                wanted.remove("n");
            }
            if wanted != u.names {
                wrong.push(format!(
                    "{}: `{key}` takes {wanted:?} but the call passes {:?}",
                    u.file, u.names
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn every_key_is_used_by_some_call() {
    let mut used: BTreeSet<String> = BTreeSet::new();
    for u in catalog_uses() {
        if u.plural {
            used.insert(format!("{}.one", u.key));
            used.insert(format!("{}.other", u.key));
        } else {
            used.insert(u.key);
        }
    }
    // The help of a command or flag is looked up by the walk over clap's definition, which a
    // test of `cli.rs` holds to the catalog in both directions.
    let unused: Vec<String> = en_catalog()
        .into_keys()
        .filter(|k| !k.starts_with("help.") && !used.contains(k))
        .collect();
    assert!(unused.is_empty(), "keys no call uses: {unused:?}");
}

#[test]
fn a_plural_entry_always_has_both_forms() {
    let en = en_catalog();
    for key in en.keys() {
        for (form, other) in [(".one", ".other"), (".other", ".one")] {
            if let Some(base) = key.strip_suffix(form) {
                assert!(
                    en.contains_key(&format!("{base}{other}")),
                    "`{key}` has no `{base}{other}`"
                );
            }
        }
    }
}

// ---- the register of the Indonesian text (M5-11) ----

/// The lower-case words of a catalog text: placeholders left out, split on anything that is not
/// a letter.
fn lower_words(text: &str) -> Vec<String> {
    let mut plain = String::new();
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
    }
    plain
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[test]
fn indonesian_addresses_the_reader_as_kamu_and_never_as_anda() {
    let found: Vec<String> = id_catalog()
        .into_iter()
        .filter(|(_, text)| lower_words(text).iter().any(|w| w == "anda"))
        .map(|(key, text)| format!("{key} = {text}"))
        .collect();
    assert!(
        found.is_empty(),
        "`Anda` in {}:\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
fn indonesian_text_has_no_semicolon_and_no_dash_for_a_pause() {
    let found: Vec<String> = id_catalog()
        .into_iter()
        .filter(|(_, text)| text.contains([';', '\u{2014}', '\u{2013}']))
        .map(|(key, text)| format!("{key} = {text}"))
        .collect();
    assert!(
        found.is_empty(),
        "{} with `;` or a dash:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// The docs glossary (kenarihq/docs WRITING.md) where it overlaps the CLI: `key` and never
/// `kunci`, `request` and `response` and never `respons`, `provider` and never `upstream`,
/// `backend`, `lane` or `wire` in prose.
#[test]
fn indonesian_text_uses_the_docs_glossary_words() {
    const BANNED: [&str; 5] = ["kunci", "upstream", "backend", "lane", "wire"];
    let found: Vec<String> = id_catalog()
        .into_iter()
        .filter(|(_, text)| {
            lower_words(text).iter().any(|w| {
                BANNED.contains(&w.as_str()) || w.ends_with("respons") || w.ends_with("responsnya")
            })
        })
        .map(|(key, text)| format!("{key} = {text}"))
        .collect();
    assert!(
        found.is_empty(),
        "{} with a word the glossary bans:\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
fn the_english_singular_is_not_written_with_an_optional_s() {
    let found: Vec<String> = en_catalog()
        .into_iter()
        .filter(|(_, text)| text.contains("(s)"))
        .map(|(key, text)| format!("{key} = {text}"))
        .collect();
    assert!(
        found.is_empty(),
        "plural spelled `(s)` in:\n{}",
        found.join("\n")
    );
}

/// A line's `ok:`, `warning:` or `error:` label is `Out`'s to print, so that colour, `--quiet`
/// and the language apply to it; a sentence that spells the label itself escapes all three.
#[test]
fn no_sentence_spells_a_label_into_its_text() {
    let labels: Vec<String> = ["label.ok", "label.warning", "label.error"]
        .iter()
        .flat_map(|k| [en_catalog()[*k].clone(), id_catalog()[*k].clone()])
        .collect();
    for (name, catalog) in [("en", en_catalog()), ("id", id_catalog())] {
        for (key, text) in catalog {
            if key.starts_with("label.") {
                continue;
            }
            assert!(
                !labels.iter().any(|label| text.starts_with(label.as_str())),
                "{name} `{key}` starts with a label: {text}"
            );
        }
    }
}

#[test]
fn a_list_of_items_is_joined_without_a_semicolon_in_indonesian() {
    let items = ["a (x, y)", "b"];
    assert_eq!(with_lang(Lang::En, || join_items(&items)), "a (x, y); b");
    assert_eq!(with_lang(Lang::Id, || join_items(&items)), "a (x, y), b");
    assert_eq!(
        with_lang(Lang::En, || join_steps(&["one", "two"])),
        "one; two"
    );
    assert_eq!(
        with_lang(Lang::Id, || join_steps(&["one", "two", "three"])),
        "one, lalu two, lalu three"
    );
    assert_eq!(with_lang(Lang::Id, || join_items::<&str>(&[])), "");
    assert_eq!(with_lang(Lang::Id, || join_items(&["only"])), "only");
}

// ---- the scanner itself ----

#[test]
fn the_scanner_reads_calls_across_lines_strings_and_comments() {
    let source = r#"
        // t!("in a comment")
        let a = t!("one.key", x = 1, y = format!("{}, {}", a, b));
        let b = tn!(
            "two.key", // trailing
            items.len(),
            list = vec![1, 2].len(),
        );
        let c = format!("not t!(\"this\")");
    "#;
    let calls = scan::macro_calls(&scan::pieces(source), &["t", "tn"]);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0].name, "t");
    assert_eq!(calls[0].args[0], vec![Piece::Str("one.key".into())]);
    assert_eq!(calls[0].args.len(), 3);
    assert_eq!(calls[1].name, "tn");
    assert_eq!(calls[1].args.len(), 4); // key, count, one named, and the empty one after the trailing comma
}

// ---- nothing the CLI prints goes around the catalog ----

/// A string literal of the crate's own code that reads as words for a person: it has a letter
/// and either a space or a sentence's last mark. Names of variables, paths, flags and
/// identifiers have neither.
fn reads_as_prose(text: &str) -> bool {
    // What is inside `{...}` is a placeholder of a format string, not words.
    let mut words = String::new();
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => words.push(c),
            _ => {}
        }
    }
    let has_letters = words.chars().any(|c| c.is_alphabetic());
    has_letters && (words.trim().contains(' ') || words.trim_end().ends_with(['.', ':', '!', '?']))
}

/// The source of `path` without its unit tests (the `#[cfg(test)] mod` at the end).
fn code_without_tests(source: &str) -> &str {
    [
        "\n#[cfg(test)]\nmod ",
        "\n#[cfg(test)]\n#[allow(clippy::module_inception)]\nmod ",
    ]
    .iter()
    .filter_map(|marker| source.find(marker))
    .min()
    .map_or(source, |at| &source[..at])
}

/// Every string literal that is words and is not a catalog key, as `file: literal`.
fn literals_that_bypass_the_catalog() -> Vec<String> {
    let mut found = Vec::new();
    for path in scan::rust_files(&scan::src_dir()) {
        let file = scan::short(&path);
        if file.starts_with("i18n/") || file.ends_with("/tests.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let pieces = scan::pieces(code_without_tests(&source));
        for (at, piece) in pieces.iter().enumerate() {
            let Piece::Str(text) = piece else { continue };
            // The key of a catalog call is the one literal that is allowed to be a bare word.
            let is_key = at > 0
                && matches!(&pieces[at - 1], Piece::Code(code)
                    if code.trim_end().ends_with("t!(") || code.trim_end().ends_with("tn!("));
            if is_key || !reads_as_prose(text) {
                continue;
            }
            found.push(format!("{file}: {text:?}"));
        }
    }
    found
}

/// The literals that are words and may stay: each says why. A new one needs a reason.
const JUSTIFIED: &[(&str, &str, &str)] = &[
    (
        "cmd/update.rs",
        "curl --proto",
        "the installer's shell command, copied by the person into a shell: it is code, not a sentence",
    ),
    (
        "cmd/account.rs",
        "this machine",
        "the host label sent to Kenari when no hostname can be found; it names the key in the dashboard and is never printed",
    ),
    (
        "cmd/doctor.rs",
        "Reply with: ok",
        "the prompt of a probe request, data sent to a model and not text for the person",
    ),
    (
        "cmd/doctor.rs",
        "kenari-cli",
        "the prefix of the label the server gives a child key, parsed to tell which keys belong to this host",
    ),
    (
        "cmd/routing.rs",
        "roles.",
        "the prefix of an option key in a harness module's schema",
    ),
    (
        "cmd/configure.rs",
        "a model was required",
        "the message of an unreachable arm: a bug in kenari would panic with it, nothing a person reaches",
    ),
    (
        "cmd/setup.rs",
        "a registered harness",
        "the message of an expect on a registry invariant, a bug in kenari and never the person's doing",
    ),
    (
        "cmd/setup.rs",
        "every harness has a row",
        "the message of an expect on a registry invariant, a bug in kenari and never the person's doing",
    ),
    (
        "cmd/update.rs",
        "the crate version is semver",
        "the message of an expect on the crate's own version",
    ),
    (
        "cmd/update.rs",
        "refused above",
        "the message of an unreachable arm",
    ),
    (
        "cmd/update.rs",
        "powershell -ExecutionPolicy",
        "the Windows install command a person copies, the same in every language",
    ),
    (
        "fmt.rs",
        "plain data always serializes",
        "the message of an expect on serde_json over plain data",
    ),
    (
        "main.rs",
        "handled above",
        "the message of an unreachable arm",
    ),
    (
        "cli.rs",
        "Run and configure every coding agent",
        "the English help of clap; the help.* entries translate it and a test in cli.rs holds the two equal",
    ),
    (
        "cli.rs",
        "Run `kenari <harness>",
        "the English help of clap; the help.* entries translate it and a test in cli.rs holds the two equal",
    ),
    (
        "cli.rs",
        "Exit codes: 0 ok",
        "the English help of clap; the help.* entries translate it and a test in cli.rs holds the two equal",
    ),
];

#[test]
fn nothing_the_cli_prints_goes_around_the_catalog() {
    let unjustified: Vec<String> = literals_that_bypass_the_catalog()
        .into_iter()
        .filter(|line| {
            !JUSTIFIED
                .iter()
                .any(|(file, start, _)| line.starts_with(&format!("{file}: \"{start}")))
        })
        .collect();
    assert!(
        unjustified.is_empty(),
        "string literals that read as words and are not in the catalog:\n{}\n\
         Put each in en.cat and id.cat and print it with t!, or add it to JUSTIFIED with a reason.",
        unjustified.join("\n")
    );
}

#[test]
fn every_justified_literal_is_still_there() {
    let found = literals_that_bypass_the_catalog();
    for (file, start, why) in JUSTIFIED {
        assert!(!why.is_empty());
        assert!(
            found
                .iter()
                .any(|line| line.starts_with(&format!("{file}: \"{start}"))),
            "{file}: \"{start}...\" is justified but no longer in the code; remove it from JUSTIFIED"
        );
    }
}

#[test]
fn the_words_a_label_or_a_status_can_be_are_not_repeated_outside_the_catalog() {
    // A single word has no space, so the test above cannot see it. Any literal that is exactly
    // the English text of a catalog entry is a word that was left behind.
    let en = en_catalog();
    let texts: BTreeSet<&str> = en
        .values()
        .map(String::as_str)
        .filter(|t| t.chars().any(|c| c.is_alphabetic()) && !t.contains('{'))
        .collect();
    let mut left_behind = Vec::new();
    for path in scan::rust_files(&scan::src_dir()) {
        let file = scan::short(&path);
        // The English help of clap is written in `cli.rs` and held equal to the `help.*`
        // entries by a test there.
        if file.starts_with("i18n/") || file.ends_with("/tests.rs") || file == "cli.rs" {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        for piece in scan::pieces(code_without_tests(&source)) {
            if let Piece::Str(text) = piece {
                if texts.contains(text.as_str()) {
                    left_behind.push(format!("{file}: {text:?}"));
                }
            }
        }
    }
    // Words that are also values the program compares or writes (a config value, an id)
    // and not text it prints.
    const VALUES: &[&str] = &[
        // Values of the config file, ids of checks and keys of the JSON documents.
        "native",
        "picker",
        "inherit",
        "none",
        "model",
        "effort",
        "key",
        "gateway",
        "login",
        "config",
        "kenari",
        "ok",
        "id",
        "ID",
        "STATUS",
        "INPUT",
        "TOOLS",
        "REASONING",
        "TIER",
        "plan",
        "harnesses",
        "balance",
        "coupon",
        "week",
        "month",
        "catalog",
        "skipped",
        "check",
        // An answer the person may type, in either language.
        "yes",
    ];
    left_behind.retain(|line| !VALUES.iter().any(|v| line.ends_with(&format!("{v:?}"))));
    assert!(
        left_behind.is_empty(),
        "words that are in the catalog and are also written in the code:\n{}",
        left_behind.join("\n")
    );
}

#[test]
fn entries_are_grouped_by_the_comment_above_them() {
    let text = "# the file header\n# Labels\na.b = one\n\n# Prompts\nc.d = two\nc.e = three\n";
    assert_eq!(
        sections(text).unwrap(),
        vec![
            Section {
                heading: "Labels".into(),
                entries: vec![("a.b".into(), "one".into())],
            },
            Section {
                heading: "Prompts".into(),
                entries: vec![("c.d".into(), "two".into()), ("c.e".into(), "three".into())],
            },
        ]
    );
}

#[test]
fn every_key_of_both_catalogs_is_in_a_section() {
    for text in [EN_TEXT, ID_TEXT] {
        let in_sections: usize = sections(text)
            .unwrap()
            .iter()
            .map(|s| s.entries.len())
            .sum();
        assert_eq!(in_sections, parse(text).unwrap().len());
    }
}

// ---- the one place where a translation is also shell syntax ----

#[test]
fn the_comment_lines_of_env_are_comments_in_every_language() {
    // `eval "$(kenari env)"` runs what `kenari env` prints: a translation that lost its `#`
    // would be a command.
    for (name, entries) in [("en", en_catalog()), ("id", id_catalog())] {
        let mut seen = 0;
        for (key, text) in &entries {
            if key.starts_with("env.comment.") || key == "env.key_comment" {
                seen += 1;
                assert!(text.starts_with("# "), "{name} {key}: {text}");
                assert!(!text.contains('\n'), "{name} {key}");
            }
        }
        assert_eq!(seen, 4, "{name}");
    }
}

#[test]
fn what_is_in_backticks_is_a_command_or_a_name_and_is_not_translated() {
    let spans = |text: &str| -> Vec<String> {
        let mut found: Vec<String> = text
            .split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect();
        found.sort();
        found
    };
    let (en, id) = (en_catalog(), id_catalog());
    let mut changed = Vec::new();
    for (key, english) in &en {
        let (a, b) = (spans(english), spans(&id[key]));
        if a != b {
            changed.push(format!("{key}: en {a:?}, id {b:?}"));
        }
    }
    assert!(changed.is_empty(), "\n{}", changed.join("\n"));
}

#[test]
fn flags_and_variable_names_are_the_same_in_both_languages() {
    // `--yes`, `--plan`, `KENARI_API_KEY`: what a person types or sets is not translated.
    let tokens = |text: &str| -> Vec<String> {
        let mut found: Vec<String> = text
            .split(|c: char| c.is_whitespace() || "(),;:`\"'[]".contains(c))
            .map(|w| w.trim_end_matches(['.', '?']))
            .filter(|w| {
                w.starts_with("--")
                    || (w.len() > 4
                        && w.contains('_')
                        && w.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
            })
            .map(str::to_string)
            .collect();
        found.sort();
        // A translation may name a flag again where English says "with one".
        found.dedup();
        found
    };
    let (en, id) = (en_catalog(), id_catalog());
    let mut changed = Vec::new();
    for (key, english) in &en {
        let (a, b) = (tokens(english), tokens(&id[key]));
        if a != b {
            changed.push(format!("{key}: en {a:?}, id {b:?}"));
        }
    }
    assert!(changed.is_empty(), "\n{}", changed.join("\n"));
}
