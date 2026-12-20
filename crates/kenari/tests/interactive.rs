//! The questions kenari asks on a terminal, answered over a pseudo-terminal: the consent
//! to a plain-text copy, the paste mode, the picker, the final "apply this?", and the bare
//! `kenari` that starts `setup` on a machine with nothing set up (docs/m4-spec.md D2, D4).

#![cfg(unix)]

mod common;

use common::persist::Rig;
use common::pty;

const CONSENT: &str = "Store it there? [y/N]: ";
const APPLY: &str = "Apply this? [Y/n]: ";

fn rig() -> Rig {
    let rig = Rig::new();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    rig
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

#[test]
fn a_plain_text_copy_is_asked_for_by_name_and_agreed_to_on_a_terminal() {
    let rig = rig();
    let session = pty::run(
        rig.std_command(&["setup", "fake-literal"]),
        &[(CONSENT, "y"), (APPLY, "y")],
    );
    assert!(session.status.success(), "{}", session.output);
    assert!(
        session.output.contains("plain text at"),
        "{}",
        session.output
    );
    assert!(session.output.contains("settings.jsonc"));
    let child = rig.gw.children().remove(0);
    assert_eq!(rig.literal_key().as_deref(), Some(child.key.as_str()));
    // The terminal never saw the key: it is in the file and the store, not on screen.
    assert_eq!(count(&session.output, &child.key), 0, "{}", session.output);
}

#[test]
fn declining_the_copy_falls_back_to_a_key_the_person_pastes_and_it_is_shown_once() {
    let rig = rig();
    let session = pty::run(
        rig.std_command(&["setup", "fake-literal"]),
        &[(CONSENT, "n"), (APPLY, "y")],
    );
    assert!(session.status.success(), "{}", session.output);
    let child = rig.gw.children().remove(0);
    assert_eq!(count(&session.output, &child.key), 1, "{}", session.output);
    assert!(session
        .output
        .contains("Paste this key for Fake Literal into:"));
    assert!(session
        .output
        .contains("Fake Literal > Settings > Providers > Kenari > API key"));
    // Nothing of the app's was written with the key; only kenari's own store has it.
    assert_eq!(rig.literal_key(), None);
    assert!(rig
        .files_holding(&child.key)
        .iter()
        .all(|p| !p.starts_with(rig.home())));
    assert_eq!(
        rig.manifest()["harnesses"]["fake-literal"]["placement"],
        "paste"
    );
    assert_eq!(
        rig.manifest()["harnesses"]["fake-literal"]["key_kind"],
        "child"
    );
}

#[test]
fn saying_no_to_apply_changes_nothing_and_mints_nothing() {
    let rig = rig();
    let before = rig.snapshot();
    let session = pty::run(
        rig.std_command(&["setup", "fake-literal"]),
        &[(CONSENT, "y"), (APPLY, "n")],
    );
    assert!(session.status.success(), "{}", session.output);
    assert!(session.output.contains("nothing was changed"));
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert!(rig.gw.children().is_empty());
}

#[test]
fn a_target_that_only_takes_a_paste_shows_the_key_once_and_writes_none_of_it() {
    let rig = Rig::new();
    rig.use_fixture("fake-paste", "fresh");
    rig.login();
    let session = pty::run(rig.std_command(&["setup", "fake-paste"]), &[(APPLY, "y")]);
    assert!(session.status.success(), "{}", session.output);
    let child = rig.gw.children().remove(0);
    assert_eq!(count(&session.output, &child.key), 1, "{}", session.output);
    assert!(rig
        .files_holding(&child.key)
        .iter()
        .all(|p| !p.starts_with(rig.home())));
    assert_eq!(
        rig.manifest()["harnesses"]["fake-paste"]["placement"],
        "paste"
    );

    // Without a terminal the key would go to a log or a pipe: refused, nothing minted.
    rig.kenari(&["remove", "fake-paste"]).assert().success();
    let out = rig
        .kenari(&["setup", "fake-paste", "--yes"])
        .assert()
        .code(1);
    assert!(
        common::stderr(&out).contains("only shows on a terminal"),
        "{}",
        common::stderr(&out)
    );
    assert_eq!(rig.gw.children().len(), 1, "no second key was made");
}

#[test]
fn a_paste_key_that_has_to_be_replaced_is_shown_again_on_sync() {
    let rig = Rig::new();
    rig.use_fixture("fake-paste", "fresh");
    rig.login();
    pty::run(rig.std_command(&["setup", "fake-paste"]), &[(APPLY, "y")]);
    let old = rig.gw.children().remove(0);
    rig.gw.revoke_child(&old.id);

    // Not on a terminal: it would have to print the new key into a pipe.
    let out = rig.kenari(&["sync", "fake-paste"]).assert().code(1);
    assert!(common::stderr(&out).contains("Run `kenari sync` there"));
    assert_eq!(rig.gw.children().len(), 1);

    let session = pty::run(rig.std_command(&["sync", "fake-paste"]), &[]);
    assert!(session.status.success(), "{}", session.output);
    let new = rig.gw.children().remove(1);
    assert_eq!(count(&session.output, &new.key), 1, "{}", session.output);
}

#[test]
fn with_nothing_named_the_picker_lists_what_was_found_and_enter_numbers_choose() {
    let rig = rig();
    rig.use_fixture("fake-env", "existing");
    let session = pty::run(
        rig.std_command(&["setup"]),
        &[("Set up which?", "1"), (CONSENT, "y"), (APPLY, "y")],
    );
    assert!(session.status.success(), "{}", session.output);
    assert!(
        session.output.contains("Found 2 harnesses"),
        "{}",
        session.output
    );
    let manifest = rig.manifest();
    assert!(manifest["harnesses"].get("fake-literal").is_some());
    assert!(
        manifest["harnesses"].get("fake-env").is_none(),
        "only the first was chosen"
    );
}

#[test]
fn bare_kenari_on_a_terminal_with_nothing_set_up_starts_setup() {
    let rig = rig();
    let session = pty::run(rig.std_command(&[]), &[(CONSENT, "y"), (APPLY, "n")]);
    assert!(session.status.success(), "{}", session.output);
    assert!(
        session
            .output
            .contains("will be configured in place: Fake Literal"),
        "{}",
        session.output
    );
}

#[test]
fn bare_kenari_once_something_is_set_up_shows_the_status() {
    let rig = rig();
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    let session = pty::run(rig.std_command(&[]), &[]);
    assert!(session.status.success(), "{}", session.output);
    assert!(
        !session.output.contains("Apply this?"),
        "{}",
        session.output
    );
    assert!(session.output.contains("gateway"), "{}", session.output);
}

#[test]
fn bare_kenari_without_a_terminal_prints_the_status_and_never_asks() {
    let rig = rig();
    let out = rig.kenari(&[]).assert().success();
    assert!(!common::stdout(&out).contains("Apply this?"));
}

#[test]
fn the_login_key_fallback_names_the_files_and_the_risk_and_needs_a_yes() {
    let rig = Rig::with_dashboard_key();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    let session = pty::run(
        rig.std_command(&["setup", "fake-literal", "--use-login-key"]),
        &[(CONSENT, "y"), (APPLY, "y")],
    );
    assert!(session.status.success(), "{}", session.output);
    assert!(
        session.output.contains("stores your login key"),
        "{}",
        session.output
    );
    assert!(session.output.contains("settings.jsonc"));
    assert!(session.output.contains("whole account"));
    assert_eq!(rig.literal_key().as_deref(), Some(common::persist::LOGIN));

    // Declined: nothing is written and nothing falls back to a paste of the login key.
    let rig = Rig::with_dashboard_key();
    rig.use_fixture("fake-literal", "existing");
    rig.login();
    let before = rig.snapshot();
    let session = pty::run(
        rig.std_command(&["setup", "fake-literal", "--use-login-key"]),
        &[(CONSENT, "n")],
    );
    assert_eq!(session.status.code(), Some(1), "{}", session.output);
    assert!(before.diff(&rig.snapshot()).is_empty());
    assert_eq!(rig.literal_key(), None);
}

// M4-2: a target skipped because the person declined is not an error.
#[test]
fn declining_one_targets_copy_skips_it_with_its_reason_and_the_exit_code_stays_zero() {
    let rig = Rig::new();
    // Cline for VS Code holds its key only as a plain-text copy; Fake Env needs no consent.
    rig.use_fixture("cline-vscode", "existing");
    rig.use_fixture("fake-env", "existing");
    rig.login();
    let session = pty::run(
        rig.std_command(&["setup"]),
        &[("Set up which?", ""), (CONSENT, "n"), (APPLY, "y")],
    );
    assert_eq!(session.status.code(), Some(0), "{}", session.output);
    assert!(
        session
            .output
            .contains("skipped Cline (VS Code): you declined"),
        "{}",
        session.output
    );
    let manifest = rig.manifest();
    assert!(manifest["harnesses"].get("fake-env").is_some());
    assert!(manifest["harnesses"].get("cline-vscode").is_none());
}

// M4-8: a key is printed only to a terminal, at one choke point. `logout` forgets every
// child but leaves the record of a paste-placed target, so after a new login `sync` finds
// no child for it: it must not mint one and print it into a pipe.
#[test]
fn sync_after_logout_and_login_never_prints_a_paste_key_to_a_pipe() {
    let rig = Rig::new();
    rig.use_fixture("fake-paste", "fresh");
    rig.login();
    pty::run(rig.std_command(&["setup", "fake-paste"]), &[(APPLY, "y")]);
    assert_eq!(rig.gw.children().len(), 1);
    rig.kenari(&["logout"]).assert().success();
    rig.login();

    let out = rig.kenari(&["sync", "fake-paste"]).assert().code(1);
    let (stdout, stderr) = (common::stdout(&out), common::stderr(&out));
    assert!(!stdout.contains("kn-"), "a key reached a pipe: {stdout}");
    assert!(
        stderr.contains("Run `kenari sync` there"),
        "it says where to run it: {stderr}"
    );
    assert_eq!(rig.gw.children().len(), 1, "no key was made for a pipe");
    assert!(rig.gw.children().iter().all(|c| !c.active));

    // On a terminal the same command makes the key and shows it once.
    let session = pty::run(rig.std_command(&["sync", "fake-paste"]), &[]);
    assert!(session.status.success(), "{}", session.output);
    let new = rig.gw.children().remove(1);
    assert_eq!(count(&session.output, &new.key), 1, "{}", session.output);
}

// M4-9: sync never widens consent. A setup that ran while the target needed no key (the
// catalog gave it nothing to write) still records the placement the person chose, so a
// later sync, which the setup's own notice tells them to run, does not fall back to the
// module's first placement and write a plain-text copy the person declined.
#[test]
fn a_declined_copy_stays_declined_when_a_later_sync_has_models_to_write() {
    use kenari_fakegw::{FakeGateway, Options, Script};
    let empty = FakeGateway::start(Options {
        models_fixture: serde_json::json!({"object": "list", "data": []}),
        script: Script::Text("ok".into()),
    });
    let mut rig = Rig::with_gateway(empty);
    rig.use_fixture("copilot-vscode", "existing");
    rig.login();
    let session = pty::run(
        rig.std_command(&["setup", "copilot-vscode"]),
        &[(CONSENT, "n"), (APPLY, "y")],
    );
    assert!(session.status.success(), "{}", session.output);
    assert_eq!(
        rig.manifest()["harnesses"]["copilot-vscode"]["placement"],
        "paste",
        "the answer is kept even though the plan wrote nothing: {}",
        session.output
    );

    // The catalog now has models.
    let live = common::fake_gateway();
    rig.extra_env.push(("KENARI_BASE_URL".into(), live.url()));
    rig.kenari(&["sync", "copilot-vscode"]).assert().code(1);
    assert!(
        live.children().is_empty(),
        "no key was made for a target whose person said no to a copy"
    );
    assert!(
        rig.files_holding("kn-")
            .iter()
            .all(|p| !p.starts_with(rig.home())),
        "a plain-text copy was written after the person declined one: {:?}",
        rig.files_holding("kn-")
    );
}

// M4-24: a key the server lists for this machine that no record knows (a mint whose reply
// was lost, a manifest that was deleted) is visible, and can be revoked after a
// confirmation that lists its label.
#[test]
fn doctor_lists_unrecorded_keys_for_this_host_and_revokes_them_after_a_confirmation() {
    let mut rig = rig();
    rig.kenari(&["setup", "fake-literal", "--yes"])
        .assert()
        .success();
    // A key made for another machine under the same login is none of this one's business.
    rig.use_fixture("fake-env", "existing");
    rig.extra_env.push(("HOSTNAME".into(), "otherbox".into()));
    rig.kenari(&["setup", "fake-env", "--yes"])
        .assert()
        .success();
    rig.extra_env.clear();
    // This machine loses its record of what it made.
    std::fs::write(
        rig.kenari_home().join("state/manifest.json"),
        "{\"version\": 1}\n",
    )
    .unwrap();

    let out = rig.kenari(&["doctor", "--json"]).assert();
    let doctor: serde_json::Value = serde_json::from_str(&common::stdout(&out)).unwrap();
    let check = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "unrecorded-keys")
        .unwrap_or_else(|| panic!("no unrecorded-keys check in {doctor}"));
    assert_eq!(check["status"], "warn");
    let summary = check["summary"].as_str().unwrap();
    assert!(
        summary.contains("fake-literal \u{b7} testhost"),
        "{summary}"
    );
    assert!(!summary.contains("otherbox"), "{summary}");
    assert!(check["advice"]
        .as_str()
        .unwrap()
        .contains("--revoke-unrecorded"));

    // Without a terminal it will not revoke anything.
    let out = rig
        .kenari(&["doctor", "--revoke-unrecorded"])
        .assert()
        .code(1);
    assert!(
        common::stderr(&out).contains("terminal"),
        "{}",
        common::stderr(&out)
    );
    assert!(rig.gw.children().iter().all(|c| c.active));

    // Declined: nothing changes.
    let session = pty::run(
        rig.std_command(&["doctor", "--revoke-unrecorded"]),
        &[("Revoke ", "n")],
    );
    assert!(
        session.output.contains("fake-literal \u{b7} testhost"),
        "{}",
        session.output
    );
    assert!(rig.gw.children().iter().all(|c| c.active));

    // Confirmed: only this host's key goes.
    let session = pty::run(
        rig.std_command(&["doctor", "--revoke-unrecorded"]),
        &[("Revoke ", "y")],
    );
    assert!(session.output.contains("revoked"), "{}", session.output);
    let children = rig.gw.children();
    assert!(!children[0].active, "{}", children[0].label);
    assert!(children[1].active, "the other machine's key is untouched");
}

#[test]
fn saldo_plan_and_pack_purchases_require_typing_yes_on_a_terminal() {
    let rig = Rig::new();
    rig.login();
    rig.gw.set_balance_idr(200_000);

    // Typing "y" instead of "yes" cancels plan purchase and sends no POST.
    let cancel_plan = pty::run(
        rig.std_command(&["plan", "buy", "indie", "--from-balance"]),
        &[("Type yes to confirm: ", "y")],
    );
    assert_eq!(cancel_plan.status.code(), Some(1), "{}", cancel_plan.output);
    assert!(
        cancel_plan.output.contains("cancelled"),
        "{}",
        cancel_plan.output
    );
    assert_eq!(rig.gw.balance_micro_idr(), 200_000_000_000);
    assert!(rig
        .gw
        .requests()
        .iter()
        .all(|r| !(r.method == "POST" && r.path.contains("/plans/"))));

    // Typing "yes" completes plan purchase and debits net_idr (Rp101,000 -> Rp99,000).
    let ok_plan = pty::run(
        rig.std_command(&["plan", "buy", "indie", "--from-balance"]),
        &[("Type yes to confirm: ", "yes")],
    );
    assert!(ok_plan.status.success(), "{}", ok_plan.output);
    assert!(ok_plan.output.contains("Rp101,000"), "{}", ok_plan.output);
    assert!(ok_plan.output.contains("Rp99,000"), "{}", ok_plan.output);
    assert_eq!(rig.gw.balance_micro_idr(), 99_000_000_000);

    // Typing "no" cancels pack purchase and sends no POST.
    let cancel_pack = pty::run(
        rig.std_command(&["pack", "buy", "pack-glm-1m"]),
        &[("Type yes to confirm: ", "no")],
    );
    assert_eq!(cancel_pack.status.code(), Some(1), "{}", cancel_pack.output);
    assert_eq!(rig.gw.balance_micro_idr(), 99_000_000_000);
    assert!(rig
        .gw
        .requests()
        .iter()
        .all(|r| !(r.method == "POST" && r.path.contains("/packs/"))));

    // Typing "yes" completes pack purchase, sends UUID idempotency_key + quantity + expected, and debits Rp25,000.
    let ok_pack = pty::run(
        rig.std_command(&["pack", "buy", "pack-glm-1m"]),
        &[("Type yes to confirm: ", "yes")],
    );
    assert!(ok_pack.status.success(), "{}", ok_pack.output);
    assert!(ok_pack.output.contains("1M tokens"), "{}", ok_pack.output);
    assert!(ok_pack.output.contains("2027-01-0"), "{}", ok_pack.output);
    assert!(ok_pack.output.contains("Rp74,000"), "{}", ok_pack.output);
    assert_eq!(rig.gw.balance_micro_idr(), 74_000_000_000);
    let pack_post = rig
        .gw
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == "/v1/account/packs/pack-glm-1m/buy")
        .expect("expected pack buy POST");
    assert_eq!(pack_post.body_json["quantity"], 1);
    assert_eq!(
        pack_post.body_json["expected"],
        serde_json::json!({
            "price_idr": 25_000,
            "models": ["glm-5-2", "glm-5-1"],
            "tokens": 1_000_000,
            "duration_secs": 2_592_000,
        })
    );
    let idem_key = pack_post.body_json["idempotency_key"].as_str().unwrap();
    assert_eq!(idem_key.len(), 36);
}

#[test]
fn pack_buy_handles_count_three_and_limits() {
    let rig = Rig::new();
    rig.login();
    rig.gw.set_balance_idr(200_000);

    // Match by name and buy 3 packs: confirmation shows count + total price, expected describes 1 pack.
    let bought = pty::run(
        rig.std_command(&["pack", "buy", "GLM 1M", "--count", "3"]),
        &[("Type yes to confirm: ", "yes")],
    );
    assert!(bought.status.success(), "{}", bought.output);
    assert!(bought.output.contains("3 x GLM 1M"), "{}", bought.output);
    assert!(bought.output.contains("Rp75,000"), "{}", bought.output);
    assert!(bought.output.contains("Rp125,000"), "{}", bought.output);
    assert!(bought.output.contains("3M tokens"), "{}", bought.output);
    assert!(bought.output.contains("2027-01-0"), "{}", bought.output);
    assert_eq!(rig.gw.balance_micro_idr(), 125_000_000_000);

    let buy_posts = |gw: &kenari_fakegw::Handle| {
        gw.requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/v1/account/packs/pack-glm-1m/buy")
            .collect::<Vec<_>>()
    };
    let posts = buy_posts(&rig.gw);
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].body_json["quantity"], 3);
    assert_eq!(
        posts[0].body_json["expected"],
        serde_json::json!({
            "price_idr": 25_000,
            "models": ["glm-5-2", "glm-5-1"],
            "tokens": 1_000_000,
            "duration_secs": 2_592_000,
        })
    );

    // After buying 3 of 5, asking for 3 stops before confirmation with one line (no retry time).
    let partial = pty::run(
        rig.std_command(&["pack", "buy", "pack-glm-1m", "--count", "3"]),
        &[],
    );
    assert_eq!(partial.status.code(), Some(1), "{}", partial.output);
    assert!(
        partial.output.contains("only buy 2 of GLM 1M"),
        "{}",
        partial.output
    );
    assert!(
        !partial.output.contains("Type yes to confirm"),
        "{}",
        partial.output
    );
    assert!(
        !partial.output.contains("Try again after"),
        "{}",
        partial.output
    );
    assert_eq!(partial.output.lines().count(), 1, "{}", partial.output);

    // With can_buy_again_at set, the partial-limit line names when buying opens again.
    rig.gw
        .set_pack_limit("pack-glm-1m", Some(2), Some(1_799_366_400));
    let partial_at = pty::run(
        rig.std_command(&["pack", "buy", "pack-glm-1m", "--count", "3"]),
        &[],
    );
    assert_eq!(partial_at.status.code(), Some(1), "{}", partial_at.output);
    assert!(
        partial_at.output.contains("only buy 2 of GLM 1M"),
        "{}",
        partial_at.output
    );
    assert!(
        partial_at.output.contains("2027-01-0"),
        "{}",
        partial_at.output
    );
    assert!(
        !partial_at.output.contains("Type yes to confirm"),
        "{}",
        partial_at.output
    );
    assert_eq!(
        partial_at.output.lines().count(),
        1,
        "{}",
        partial_at.output
    );

    // At can_buy = 0 with can_buy_again_at, it stops before confirmation and names the time.
    rig.gw
        .set_pack_limit("pack-glm-1m", Some(0), Some(1_799_366_400));
    let zero_at = pty::run(rig.std_command(&["pack", "buy", "pack-glm-1m"]), &[]);
    assert_eq!(zero_at.status.code(), Some(1), "{}", zero_at.output);
    assert!(
        zero_at.output.contains("limit reached"),
        "{}",
        zero_at.output
    );
    assert!(zero_at.output.contains("2027-01-0"), "{}", zero_at.output);
    assert!(
        !zero_at.output.contains("Type yes to confirm"),
        "{}",
        zero_at.output
    );
    assert_eq!(zero_at.output.lines().count(), 1, "{}", zero_at.output);

    // At can_buy = 0 without can_buy_again_at, it omits the retry time.
    rig.gw.set_pack_limit("pack-glm-1m", Some(0), None);
    let zero = pty::run(rig.std_command(&["pack", "buy", "pack-glm-1m"]), &[]);
    assert_eq!(zero.status.code(), Some(1), "{}", zero.output);
    assert!(zero.output.contains("limit reached"), "{}", zero.output);
    assert!(!zero.output.contains("Try again after"), "{}", zero.output);
    assert_eq!(zero.output.lines().count(), 1, "{}", zero.output);

    // None of the refused runs sent a buy POST or changed the balance.
    assert_eq!(buy_posts(&rig.gw).len(), 1);
    assert_eq!(rig.gw.balance_micro_idr(), 125_000_000_000);

    // When can_buy is null (unknown), kenari proceeds to confirmation.
    rig.gw.set_pack_limit("pack-glm-1m", None, None);
    let unknown = pty::run(
        rig.std_command(&["pack", "buy", "pack-glm-1m"]),
        &[("Type yes to confirm: ", "no")],
    );
    assert_eq!(unknown.status.code(), Some(1), "{}", unknown.output);
    assert!(unknown.output.contains("cancelled"), "{}", unknown.output);
    assert_eq!(buy_posts(&rig.gw).len(), 1);
}
