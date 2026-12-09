//! End-to-end tests for `kenari topup`, `kenari plan`, `kenari pack` and `kenari payment`
//! against `kenari-fakegw` (no terminal, no real network calls).

mod common;

use common::*;
use kenari_fakegw::SERVER_SECRET_MESSAGE;
use serde_json::Value;

fn logged_in(gw: &kenari_fakegw::Handle) -> Home {
    let home = Home::with_gateway(&gw.url());
    home.login();
    home
}

#[test]
fn topup_prints_qr_and_pay_url_waits_and_ends_paid_with_new_balance() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let out = home.kenari(&["topup", "50.000"]).assert().success();
    let text = stdout(&out);
    assert!(
        text.chars()
            .any(|c| matches!(c, '\u{2580}' | '\u{2584}' | '\u{2588}')),
        "expected Unicode half-block QR in output:\n{text}"
    );
    contains(&text, "https://kenari.id/pay/");
    contains(&text, "Rp50,350");
    contains(&text, "Rp100,000");

    let reqs = gw.requests();
    let topups: Vec<_> = reqs
        .iter()
        .filter(|r| r.method == "POST" && r.path == "/v1/account/topup")
        .collect();
    assert_eq!(topups.len(), 1);
    assert_eq!(topups[0].body_json["amount_idr"], 50_000);
    let polls: Vec<_> = reqs
        .iter()
        .filter(|r| r.method == "GET" && r.path.starts_with("/v1/account/payments/"))
        .collect();
    assert_eq!(polls.len(), 2);
}

#[test]
fn topup_json_prints_invoice_and_does_not_poll() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let out = home
        .kenari(&["topup", "50,000", "--json"])
        .assert()
        .success();
    let doc: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(doc["amount_idr"], 50_000);
    assert_eq!(doc["total_paid_idr"], 50_350);
    assert_eq!(doc["status"], "pending");
    assert!(doc["pay_url"]
        .as_str()
        .unwrap()
        .contains("https://kenari.id/pay/"));
    assert!(!doc["qris"].as_str().unwrap().is_empty());

    let polls: Vec<_> = gw
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/v1/account/payments/"))
        .collect();
    assert!(polls.is_empty(), "expected no polls with --json: {polls:?}");
}

#[test]
fn topup_exits_one_when_payment_expires_or_fails() {
    for (status, needle) in [("expired", "expired"), ("failed", "failed")] {
        let gw = fake_gateway();
        gw.set_payment_polls_before_done(1);
        gw.set_payment_terminal_status(status);
        let home = logged_in(&gw);

        let out = home.kenari(&["topup", "10000"]).assert().code(1);
        contains(&stderr(&out), needle);
    }
}

#[test]
fn topup_amount_parsing_checks_separators_and_bounds_locally() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    for (raw, needle) in [
        ("999", "at least"),
        ("0", "at least"),
        ("9.900.001", "at most"),
        ("10000000", "at most"),
        ("abc", "invalid amount"),
        ("50.00", "invalid amount"),
        ("50.000,00", "invalid amount"),
    ] {
        let out = home.kenari(&["topup", raw]).assert().code(1);
        contains(&stderr(&out), needle);
    }
    assert!(
        gw.requests().is_empty(),
        "invalid amounts must fail locally before calling the gateway"
    );

    for (raw, want) in [("1.000", 1_000_i64), ("9,900,000", 9_900_000_i64)] {
        let out = home.kenari(&["topup", raw, "--json"]).assert().success();
        let doc: Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(doc["amount_idr"], want);
    }
}

#[test]
fn plan_lists_table_and_json_and_qris_buy_matches_case_insensitively() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let out = home.kenari(&["plan"]).assert().success();
    let table = stdout(&out);
    contains(&table, "starter");
    contains(&table, "Starter");
    contains(&table, "Rp49,000");
    contains(&table, "current");
    contains(&table, "indie");
    contains(&table, "Indie");
    contains(&table, "Rp150,000");
    contains(&table, "Rp101,000");

    let out_id = home
        .kenari(&["plan"])
        .env("KENARI_LANG", "id")
        .assert()
        .success();
    let table_id = stdout(&out_id);
    contains(&table_id, "Rp49.000");
    contains(&table_id, "Rp101.000");
    contains(&table_id, "aktif");

    let out_json = home.kenari(&["plan", "--json"]).assert().success();
    let doc: Value = serde_json::from_str(&stdout(&out_json)).unwrap();
    assert_eq!(doc["plans"].as_array().unwrap().len(), 2);

    let inv = home
        .kenari(&["plan", "buy", "INDIE", "--json"])
        .assert()
        .success();
    let inv_doc: Value = serde_json::from_str(&stdout(&inv)).unwrap();
    assert_eq!(inv_doc["plan_id"], "indie");
    assert_eq!(inv_doc["amount_idr"], 101_000);

    gw.set_payment_polls_before_done(1);
    let qris_wait = home.kenari(&["plan", "buy", "indie"]).assert().success();
    contains(&stdout(&qris_wait), "https://kenari.id/pay/");
}

#[test]
fn plan_buy_saldo_and_pack_buy_without_terminal_refuse_exit_two_and_send_nothing() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let plan_out = home
        .kenari(&["plan", "buy", "indie", "--from-balance"])
        .assert()
        .code(2);
    contains(&stderr(&plan_out), "terminal");

    let pack_out = home
        .kenari(&["pack", "buy", "pack-glm-1m"])
        .assert()
        .code(2);
    contains(&stderr(&pack_out), "terminal");

    // There is deliberately no --yes bypass on saldo purchases.
    home.kenari(&["plan", "buy", "indie", "--from-balance", "--yes"])
        .assert()
        .code(2);
    home.kenari(&["pack", "buy", "pack-glm-1m", "--yes"])
        .assert()
        .code(2);

    assert!(
        gw.requests().is_empty(),
        "fake gateway must record no purchase request without a terminal: {:?}",
        gw.requests()
    );
}

#[test]
fn pack_lists_table_and_json() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let out = home.kenari(&["pack"]).assert().success();
    let table = stdout(&out);
    contains(&table, "pack-glm-1m");
    contains(&table, "GLM 5.2 1M Pack");
    contains(&table, "glm-5-2");
    contains(&table, "1M in / 250k out");
    contains(&table, "30d");
    contains(&table, "Rp25,000");

    let out_id = home
        .kenari(&["pack"])
        .env("KENARI_LANG", "id")
        .assert()
        .success();
    contains(&stdout(&out_id), "Rp25.000");
    contains(&stdout(&out_id), "1M masuk / 250k keluar");

    let out_json = home.kenari(&["pack", "--json"]).assert().success();
    let doc: Value = serde_json::from_str(&stdout(&out_json)).unwrap();
    assert_eq!(doc["packs"][0]["id"], "pack-glm-1m");
}

#[test]
fn payment_prints_status_once_json_and_wait() {
    let gw = fake_gateway();
    gw.seed_payment("pay_done", "paid", 50_000);
    gw.seed_payment("pay_pending", "pending", 50_000);
    let home = logged_in(&gw);

    let once = home.kenari(&["payment", "pay_done"]).assert().success();
    let text = stdout(&once);
    contains(&text, "pay_done");
    contains(&text, "paid");
    contains(&text, "Rp50,000");

    let doc_out = home
        .kenari(&["payment", "pay_done", "--json"])
        .assert()
        .success();
    let doc: Value = serde_json::from_str(&stdout(&doc_out)).unwrap();
    assert_eq!(doc["id"], "pay_done");
    assert_eq!(doc["status"], "paid");

    gw.set_payment_polls_before_done(1);
    let waited = home
        .kenari(&["payment", "pay_pending", "--wait"])
        .assert()
        .success();
    contains(&stdout(&waited), "pay_pending");
    contains(&stdout(&waited), "Rp100,000");
}

#[test]
fn every_error_code_maps_to_catalog_message_without_server_message() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let cases = [
        (400_u16, "invalid_amount", "Rp1,000"),
        (402, "insufficient_balance", "kenari topup"),
        (403, "balance_needs_login_key", "login key"),
        (403, "role_required", "role"),
        (403, "key_not_allowed", "not allowed"),
        (404, "not_found", "not found"),
        (400, "not_on_sale", "not currently on sale"),
        (400, "below_minimum", "--from-balance"),
        (409, "terms_changed", "changed"),
        (409, "sold_out", "sold out"),
        (409, "seat_mode", "seat mode"),
        (400, "downgrade_refused", "cheaper than your current"),
        (403, "account_inactive", "not active"),
        (409, "duplicate", "duplicate"),
        (503, "unavailable", "unavailable"),
    ];
    for (status, code, needle) in cases {
        gw.fail_payments_with(Some((status, code)));
        let out = home.kenari(&["topup", "50000", "--json"]).assert().code(1);
        let err = stderr(&out);
        contains(&err, needle);
        lacks(&err, SERVER_SECRET_MESSAGE);
    }

    gw.fail_payments_with_retry_after(429, "rate_limited", 7);
    let out = home.kenari(&["topup", "50000", "--json"]).assert().code(1);
    let err = stderr(&out);
    contains(&err, "7 seconds");
    lacks(&err, SERVER_SECRET_MESSAGE);
}
