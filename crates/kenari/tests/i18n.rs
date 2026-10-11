//! Bahasa Indonesia through the real binary and the fake gateway (docs/m5-spec.md D3):
//! how the language is chosen, that the words of a command follow it, that `--json` does not,
//! and snapshots of `setup --plan` and `doctor` in both languages.
//!
//! Snapshots live in `tests/snapshots/`. `KENARI_UPDATE_SNAPSHOTS=1 cargo test -p kenari --test
//! i18n` rewrites them; read the diff before committing it.

mod common;

use std::path::Path;

use common::persist::Rig;
use common::{contains, gateway_with_models, lacks, live_fixture, stderr, stdout};
use serde_json::Value;

const UNCHANGED: &str = ".config/fake-literal/settings.jsonc";

/// Three models of the live catalog: enough to read, short enough to read in a snapshot.
fn rig_in(lang: Option<&str>) -> Rig {
    let all = live_fixture()["data"].clone();
    let few: Vec<Value> = ["glm-5-2", "claude-opus-4-7", "agnes-2-0-flash:free"]
        .iter()
        .filter_map(|id| {
            all.as_array()
                .unwrap()
                .iter()
                .find(|m| m["id"] == *id)
                .cloned()
        })
        .collect();
    assert_eq!(few.len(), 3, "the fixture lost a model this test names");
    let mut rig = Rig::with_gateway(gateway_with_models(Value::Array(few)));
    if let Some(lang) = lang {
        rig.extra_env.push(("KENARI_LANG".into(), lang.into()));
    }
    rig
}

fn rig_with_setup(lang: Option<&str>) -> Rig {
    let rig = rig_in(lang);
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    rig
}

/// A path below `<TMP>` written with `/`, whichever separator (or doubled backslash, in JSON)
/// the system used, so one snapshot serves every system.
fn slash_below_tmp(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("<TMP>") {
        out.push_str(&rest[..at + 5]);
        let tail = &rest[at + 5..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | ')' | ','))
            .unwrap_or(tail.len());
        out.push_str(&tail[..end].replace("\\\\", "/").replace('\\', "/"));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// What varies between runs, made constant: the temporary directory, the fake gateway's port
/// and the milliseconds a request took.
fn scrub(rig: &Rig, text: &str) -> String {
    let tmp = rig.dir.path().display().to_string();
    // The directory as JSON writes it too: a Windows path has its backslashes doubled there.
    let mut text = text
        .replace(&tmp.replace('\\', "\\\\"), "<TMP>")
        .replace(&tmp, "<TMP>");
    text = slash_below_tmp(&text);
    text = text.replace(&rig.gw.url(), "<GATEWAY>");
    // The prefix of a key the fake gateway made differs between two runs.
    let mut keys = String::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find("kn-") {
        keys.push_str(&rest[..at]);
        let tail = &rest[at + 3..];
        let hex: String = tail
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if hex.len() == 4 && tail[hex.len()..].starts_with('…') {
            keys.push_str("kn-<P>");
            rest = &tail[hex.len()..];
        } else {
            keys.push_str("kn-");
            rest = tail;
        }
    }
    keys.push_str(rest);
    let text = keys;
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() && (i == 0 || !chars[i - 1].is_ascii_alphanumeric()) {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let after: String = chars[j..].iter().take(7).collect();
            let before: String = chars[..i]
                .iter()
                .rev()
                .take(8)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            // Milliseconds, and the age of the cached model list ("1s old", "berumur 1s").
            if after.starts_with(" ms") {
                out.push_str("<N>");
                i = j;
                continue;
            }
            let unit = chars.get(j).copied().unwrap_or(' ');
            if "smhd".contains(unit)
                && (after[1..].starts_with(" old") || before.ends_with("berumur "))
            {
                out.push_str("<AGE>");
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn assert_snapshot(name: &str, text: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("{name}.txt"));
    if std::env::var("KENARI_UPDATE_SNAPSHOTS").as_deref() == Ok("1") {
        std::fs::write(&path, text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!("no snapshot {name}: run with KENARI_UPDATE_SNAPSHOTS=1 and read what it wrote")
    });
    assert_eq!(text, want, "snapshot {name} differs");
}

// ---- how the language is chosen ----

fn status_login_line(rig: &Rig) -> String {
    let out = rig.kenari(&["status"]).assert().success();
    stdout(&out)
        .lines()
        .find(|l| l.starts_with("login"))
        .unwrap_or_else(|| panic!("no login row in {}", stdout(&out)))
        .to_string()
}

#[test]
fn kenari_lang_chooses_the_language_of_a_command() {
    let id = status_login_line(&rig_in(Some("id")));
    assert!(id.contains("belum login"), "{id}");
    let en = status_login_line(&rig_in(Some("en")));
    assert!(en.contains("not logged in"), "{en}");
    let default = status_login_line(&rig_in(None));
    assert!(default.contains("not logged in"), "{default}");
}

#[test]
fn the_locale_variables_choose_it_when_kenari_lang_is_not_set() {
    let mut rig = rig_in(None);
    rig.extra_env.push(("LANG".into(), "id_ID.UTF-8".into()));
    assert!(status_login_line(&rig).contains("belum login"));

    let mut rig = rig_in(None);
    rig.extra_env.push(("LC_MESSAGES".into(), "id_ID".into()));
    assert!(status_login_line(&rig).contains("belum login"));

    // The first locale variable that is set decides, as in POSIX.
    let mut rig = rig_in(None);
    rig.extra_env.push(("LC_ALL".into(), "C".into()));
    rig.extra_env.push(("LANG".into(), "id_ID.UTF-8".into()));
    assert!(status_login_line(&rig).contains("not logged in"));

    // KENARI_LANG beats the locale, either way.
    let mut rig = rig_in(Some("en"));
    rig.extra_env.push(("LANG".into(), "id_ID.UTF-8".into()));
    assert!(status_login_line(&rig).contains("not logged in"));
    let mut rig = rig_in(Some("id"));
    rig.extra_env.push(("LC_ALL".into(), "en_US.UTF-8".into()));
    assert!(status_login_line(&rig).contains("belum login"));
}

// ---- the words follow the language ----

#[test]
fn the_common_errors_and_refusals_are_indonesian() {
    let rig = rig_in(Some("id"));
    let out = rig.kenari(&["whoami"]).assert().code(1);
    assert_eq!(
        stderr(&out).trim(),
        "error: Perlu login ke Kenari. Jalankan: kenari login"
    );

    let out = rig.kenari(&["nosuchtool"]).assert().code(1);
    let text = stderr(&out);
    contains(
        &text,
        "error: perintah atau harness `nosuchtool` tidak dikenal.",
    );
    lacks(&text, "unknown command");

    // An unsupported tool: the sentence is Indonesian, the module's reason stays English.
    let out = rig.kenari(&["gemini"]).assert().code(1);
    let text = stderr(&out);
    contains(&text, "Gemini CLI tidak dapat digunakan dengan kenari: ");
    lacks(&text, "cannot be used");

    let out = rig.kenari(&["setup", "--yes"]).assert().code(1);
    contains(&stderr(&out), "Perlu login ke Kenari");
}

#[test]
fn a_harness_that_cannot_start_without_a_model_refuses_in_indonesian() {
    for (lang, want) in [
        (
            Some("id"),
            "error: Zoo Code membutuhkan model Kenari. Berikan --model <id> (kenari models menampilkan daftarnya), atau atur model di [harness.zoo-code] atau [defaults] pada config kenari",
        ),
        (
            None,
            "error: Zoo Code needs a Kenari model. Pass --model <id> (kenari models lists them), or set model under [harness.zoo-code] or [defaults] in the kenari config",
        ),
    ] {
        let rig = rig_in(lang);
        rig.login();
        rig.use_fixture("zoo-code", "existing");
        let out = rig.kenari(&["setup", "zoo-code", "--yes"]).assert().code(1);
        assert_eq!(stderr(&out).lines().last().unwrap_or(""), want, "{}", stderr(&out));
    }
}

#[test]
fn login_and_logout_speak_indonesian() {
    let rig = rig_in(Some("id"));
    let out = rig
        .kenari(&["login", "--api-key"])
        .write_stdin("\n")
        .assert()
        .code(1);
    contains(&stderr(&out), "tidak ada API key yang dimasukkan");
    let out = rig.kenari(&["login", "--paste"]).assert().code(1);
    contains(&stderr(&out), "--paste sudah dihapus");
    rig.login();
    let out = rig.kenari(&["logout"]).assert().success();
    contains(&stdout(&out), "ok: berhasil logout");
}

#[test]
fn the_labels_in_front_of_a_line_follow_the_language() {
    let rig = rig_in(Some("id"));
    let out = rig.kenari(&["whoami"]).assert().code(1);
    assert!(stderr(&out).starts_with("error: "), "{}", stderr(&out));
    rig.login();
    let out = rig.kenari(&["logout"]).assert().success();
    assert!(stdout(&out).starts_with("ok: "), "{}", stdout(&out));
    // A warning: KENARI_API_KEY in the environment survives the logout.
    let mut rig = rig_in(Some("id"));
    rig.extra_env
        .push(("KENARI_API_KEY".into(), common::persist::LOGIN.into()));
    let out = rig.kenari(&["logout"]).assert().success();
    contains(&stderr(&out), "peringatan: KENARI_API_KEY masih diatur");
}

#[test]
fn the_sentence_about_text_that_stays_english_is_said_only_in_indonesian() {
    let rig = rig_in(Some("id"));
    let out = rig.kenari(&["harnesses"]).assert().success();
    let text = stderr(&out);
    contains(&text, "ditampilkan dalam bahasa Inggris pada versi ini");
    // The module's reasons are still English, in an Indonesian sentence.
    contains(&stdout(&out), "tidak dapat digunakan dengan kenari: ");

    let rig = rig_in(None);
    let out = rig.kenari(&["harnesses"]).assert().success();
    lacks(&stderr(&out), "bahasa Inggris");
    lacks(&stderr(&out), "shown in English");
}

#[test]
fn the_table_of_harnesses_and_models_is_translated_in_its_header_and_its_words() {
    let rig = rig_in(Some("id"));
    rig.login();
    let out = rig.kenari(&["harnesses"]).assert().success();
    let header = stdout(&out).lines().next().unwrap().to_string();
    assert!(
        header.contains("SIKLUS") && header.contains("NAMA"),
        "{header}"
    );
    contains(&stdout(&out), "tidak didukung");
    let out = rig.kenari(&["models"]).assert().success();
    let header = stdout(&out).lines().next().unwrap().to_string();
    assert!(
        header.contains("KONTEKS") && header.contains("MAKS KELUAR"),
        "{header}"
    );
}

// ---- --json is for programs ----

fn json_of(rig: &Rig, args: &[&str]) -> String {
    let out = rig.kenari(args).output().unwrap();
    scrub(rig, &String::from_utf8_lossy(&out.stdout))
}

#[test]
fn json_is_the_same_in_every_language() {
    for args in [
        vec!["doctor", "--json"],
        vec!["status", "--json"],
        vec!["harnesses", "--json"],
        vec!["models", "--json"],
        vec!["whoami", "--json"],
    ] {
        let english = rig_with_setup(None);
        let indonesian = rig_with_setup(Some("id"));
        let en = json_of(&english, &args);
        let id = json_of(&indonesian, &args);
        // Each rig is its own temporary directory and port; scrub made them equal.
        let en: Value = serde_json::from_str(&en).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        let id: Value = serde_json::from_str(&id).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        // Times and ages differ between two runs of one language too.
        fn strip(v: &mut Value) {
            match v {
                Value::Object(map) => {
                    for key in ["fetched_at", "age_secs", "at", "created_at", "last_used_at"] {
                        map.remove(key);
                    }
                    map.values_mut().for_each(strip);
                }
                Value::Array(items) => items.iter_mut().for_each(strip),
                _ => {}
            }
        }
        let (mut en, mut id) = (en, id);
        strip(&mut en);
        strip(&mut id);
        assert_eq!(en, id, "{args:?}");
    }
}

#[test]
fn the_summaries_of_doctor_json_stay_english_in_indonesian() {
    let rig = rig_in(Some("id"));
    let out = rig.kenari(&["doctor", "--json"]).output().unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let login = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "login")
        .unwrap();
    assert_eq!(login["summary"], "not logged in");
    assert_eq!(login["advice"], "run: kenari login");
}

#[test]
fn a_support_bundle_made_in_indonesian_holds_english_json_and_says_so_in_indonesian() {
    let rig = rig_with_setup(Some("id"));
    let bundle = rig.dir.path().join("support.tar.gz");
    let out = rig
        .kenari(&["trace", "--bundle", "--out", bundle.to_str().unwrap()])
        .assert()
        .success();
    contains(&stdout(&out), "ok: menulis ");
    contains(&stdout(&out), "Isinya:");
    let doctor = std::process::Command::new("tar")
        .args(["-xzOf"])
        .arg(&bundle)
        .arg("kenari-support/doctor.json")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&doctor.stdout).to_string();
    contains(&text, "\"summary\"");
    contains(&text, "logged in with");
    lacks(&text, "sudah login");
}

#[test]
fn the_line_a_trace_ends_with_is_in_the_language_too() {
    for (lang, want) in [
        (Some("id"), "catatan: trace sesi ini (disamarkan, privat): "),
        (None, "note: trace of this session (redacted, private): "),
    ] {
        let rig = rig_in(lang);
        rig.login();
        rig.fake_binary("opencode", "1.2.3");
        rig.kenari(&["configure", "opencode", "--model", "glm-5-2"])
            .assert()
            .success();
        let out = rig.kenari(&["trace", "opencode"]).assert().success();
        contains(&stderr(&out), want);
    }
}

#[test]
fn help_is_indonesian_when_asked_and_english_otherwise() {
    let id = rig_in(Some("id"));
    let out = id.kenari(&["--help"]).assert().success();
    let text = stdout(&out);
    contains(
        &text,
        "Jalankan dan konfigurasi setiap coding agent lewat Kenari.",
    );
    contains(&text, "Login jika perlu, cari yang terpasang");
    contains(&text, "Buat `opencode` biasa berjalan lewat kenari");
    contains(
        &text,
        "Jalankan `kenari <harness> [args...]` untuk menjalankan",
    );
    let out = id.kenari(&["setup", "--help"]).assert().success();
    contains(&stdout(&out), "Tampilkan plan lalu berhenti");
    contains(&stdout(&out), "--use-login-key");

    let en = rig_in(None);
    let out = en.kenari(&["--help"]).assert().success();
    contains(
        &stdout(&out),
        "Run and configure every coding agent on Kenari.",
    );
    lacks(&stdout(&out), "Jalankan");
}

#[test]
fn a_mistyped_flag_still_gets_clap_usage_error_and_exit_code_two() {
    let rig = rig_in(Some("id"));
    let out = rig.kenari(&["status", "--nope"]).assert().code(2);
    contains(&stderr(&out), "--nope");
}

// ---- snapshots ----

fn plan_args() -> Vec<&'static str> {
    vec![
        "setup",
        "fake-literal",
        "opencode",
        "jetbrains-ai",
        "--plan",
    ]
}

fn rig_for_the_plan(lang: Option<&str>) -> Rig {
    let rig = rig_in(lang);
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    rig.fake_binary("opencode", "1.2.3");
    let ide = common::app_config_dir(&rig.home()).join("JetBrains/IntelliJIdea2026.2/options");
    std::fs::create_dir_all(&ide).unwrap();
    std::fs::write(ide.join("ide.general.xml"), "<application/>").unwrap();
    rig
}

fn plan_text(lang: Option<&str>) -> String {
    let rig = rig_for_the_plan(lang);
    let out = rig.kenari(&plan_args()).assert().success();
    scrub(
        &rig,
        &format!("{}--- stderr ---\n{}", stdout(&out), stderr(&out)),
    )
}

fn doctor_text(lang: Option<&str>) -> String {
    let rig = rig_with_setup(lang);
    let out = rig.kenari(&["doctor"]).assert().success();
    scrub(
        &rig,
        &format!("{}--- stderr ---\n{}", stdout(&out), stderr(&out)),
    )
}

#[test]
fn snapshot_of_setup_plan_in_english() {
    assert_snapshot("setup_plan_en", &plan_text(None));
}

#[test]
fn snapshot_of_setup_plan_in_indonesian() {
    let text = plan_text(Some("id"));
    assert_snapshot("setup_plan_id", &text);
    for english in [
        "will run through kenari",
        "will be configured in place",
        "needs a manual step",
        "Create ",
        "Your key is stored",
        "nothing was changed",
    ] {
        lacks(&text, english);
    }
    for indonesian in [
        "akan dijalankan lewat kenari",
        "akan dikonfigurasi di tempat",
        "perlu langkah manual",
        "tidak ada yang diubah (--plan)",
    ] {
        contains(&text, indonesian);
    }
}

#[test]
fn snapshot_of_doctor_in_english() {
    assert_snapshot("doctor_en", &doctor_text(None));
}

#[test]
fn snapshot_of_doctor_in_indonesian() {
    let text = doctor_text(Some("id"));
    assert_snapshot("doctor_id", &text);
    for english in ["logged in with", "unchanged since", "to look at"] {
        lacks(&text, english);
    }
    contains(&text, "sudah login dengan");
    contains(&text, "perlu diperiksa");
}

#[test]
fn the_two_snapshots_of_one_command_have_the_same_lines_in_the_same_order() {
    // A translation changes words, not the shape: same number of lines, same ids.
    let (en, id) = (doctor_text(None), doctor_text(Some("id")));
    let ids = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|l| l.split_whitespace().nth(1).map(str::to_string))
            .collect()
    };
    assert_eq!(ids(&en), ids(&id));
    let _ = UNCHANGED;
}

#[test]
fn a_word_after_bundle_is_refused_in_indonesian_with_the_form() {
    let rig = rig_with_setup(Some("id"));
    let out = rig.kenari(&["trace", "--bundle", "pi"]).assert().failure();
    contains(&stderr(&out), "tidak bisa mengikuti --bundle");
    contains(&stderr(&out), "kenari trace --bundle --out <file>");
    assert!(!rig.dir.path().join("pi").exists());
}
