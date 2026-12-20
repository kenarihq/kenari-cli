//! End-to-end tests for `kenari topup`, `kenari plan`, `kenari pack` and `kenari payment`
//! against `kenari-fakegw` (no terminal, no real network calls).

mod common;

use common::*;
use kenari_fakegw::{CRYPTO_MIN_MESSAGE, SAMPLE_EVM_ADDRESS, SERVER_SECRET_MESSAGE};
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
    contains(&table, "ID");
    contains(&table, "NAME");
    contains(&table, "MODELS");
    contains(&table, "TOKENS");
    contains(&table, "DURATION");
    contains(&table, "PRICE");
    contains(&table, "pack-glm-1m");
    contains(&table, "GLM 1M");
    contains(&table, "glm-5-2, glm-5-1");
    contains(&table, "1M");
    contains(&table, "30d");
    contains(&table, "Rp25,000");

    let out_id = home
        .kenari(&["pack"])
        .env("KENARI_LANG", "id")
        .assert()
        .success();
    let table_id = stdout(&out_id);
    contains(&table_id, "MODEL");
    contains(&table_id, "TOKEN");
    contains(&table_id, "DURASI");
    contains(&table_id, "Rp25.000");

    let out_json = home.kenari(&["pack", "--json"]).assert().success();
    let doc: Value = serde_json::from_str(&stdout(&out_json)).unwrap();
    let pack = &doc["packs"][0];
    assert_eq!(pack["id"], "pack-glm-1m");
    assert_eq!(pack["name"], "GLM 1M");
    assert_eq!(pack["tokens"], 1_000_000);
    assert_eq!(pack["models"][0]["model"], "glm-5-2");
    assert_eq!(pack["models"][1]["model"], "glm-5-1");
    assert_eq!(pack["models"][1]["display_name"], Value::Null);
    assert_eq!(pack["can_buy"], 5);
    assert_eq!(pack["can_buy_again_at"], Value::Null);
    assert!(pack.get("model").is_none());
    assert!(pack.get("display_name").is_none());
    assert!(pack.get("input_tokens").is_none());
    assert!(pack.get("output_tokens").is_none());
}

#[test]
fn pack_buy_rejects_count_outside_one_to_five() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    for bad in ["0", "6"] {
        home.kenari(&["pack", "buy", "pack-glm-1m", "--count", bad])
            .assert()
            .code(2);
    }
    assert!(
        gw.requests().is_empty(),
        "invalid --count must fail locally before calling the gateway: {:?}",
        gw.requests()
    );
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
        (409, "pack_limit_reached", "once one ends"),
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

fn deposit_posts(gw: &kenari_fakegw::Handle) -> usize {
    gw.requests()
        .iter()
        .filter(|r| r.method == "POST" && r.path == "/v1/account/crypto/deposit")
        .count()
}

#[test]
fn topup_crypto_allocates_once_and_prints_the_qr_address_and_terms() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let out = home.kenari(&["topup", "--crypto"]).assert().success();
    let text = stdout(&out);
    assert!(
        text.chars()
            .any(|c| matches!(c, '\u{2580}' | '\u{2584}' | '\u{2588}')),
        "expected Unicode half-block QR in output:\n{text}"
    );
    assert!(
        text.lines().any(|line| line == SAMPLE_EVM_ADDRESS),
        "the address on its own line:\n{text}"
    );
    contains(&text, "Deposit address on Base:");
    contains(&text, "Send USDC or USDT on Base only");
    contains(&text, "Minimum: 1 USDC, 1 USDT");
    contains(&text, "Rate: Rp17,500 per USD");
    contains(&text, "Recent deposits:");
    contains(&text, "Rp437,500");
    contains(&text, "credited");
    lacks(&text, "Pribadi");
    let heading = text.find("Deposit address on Base").unwrap();
    let address = text.find(SAMPLE_EVM_ADDRESS).unwrap();
    let send = text.find("Send USDC").unwrap();
    let rate = text.find("Rate:").unwrap();
    let recent = text.find("Recent deposits").unwrap();
    assert!(heading < address && address < send && send < rate && rate < recent);

    let posts: Vec<_> = gw
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/v1/account/crypto/deposit")
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].body_json["family"], "evm");

    let again = home.kenari(&["topup", "--crypto"]).assert().success();
    contains(&stdout(&again), SAMPLE_EVM_ADDRESS);
    assert_eq!(deposit_posts(&gw), 1, "the second run must not allocate");
    let polls = gw
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/v1/account/payments/"))
        .count();
    assert_eq!(polls, 0, "the deposit address does not wait");

    let id = home
        .kenari(&["topup", "--crypto"])
        .env("KENARI_LANG", "id")
        .assert()
        .success();
    let text_id = stdout(&id);
    contains(&text_id, "Kurs: Rp17.500 per USD");
    contains(&text_id, "Kirim USDC atau USDT hanya di jaringan Base");
    contains(&text_id, "Rp437.500");
}

#[test]
fn topup_crypto_network_picks_by_name_or_chain_and_lists_the_offer_on_a_miss() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let out = home
        .kenari(&["topup", "--crypto", "--network", "polygon"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "Deposit address on Polygon:");
    contains(&text, "Send USDC or USDT on Polygon only");
    contains(&text, SAMPLE_EVM_ADDRESS);

    let miss = home
        .kenari(&["topup", "--crypto", "--network", "btc"])
        .assert()
        .code(1);
    let err = stderr(&miss);
    contains(&err, "`btc`");
    contains(&err, "Base, Polygon");
    assert_eq!(
        deposit_posts(&gw),
        1,
        "an unknown network allocates nothing"
    );
}

#[test]
fn topup_crypto_says_personal_balance_only_when_acting_in_a_team() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let solo = home.kenari(&["topup", "--crypto"]).assert().success();
    lacks(&stdout(&solo), "personal (Pribadi)");

    gw.set_acting_in_team(true);
    let team = home.kenari(&["topup", "--crypto"]).assert().success();
    contains(
        &stdout(&team),
        "Deposits credit your personal (Pribadi) balance",
    );
    let team_id = home
        .kenari(&["topup", "--crypto"])
        .env("KENARI_LANG", "id")
        .assert()
        .success();
    contains(&stdout(&team_id), "saldo Pribadi kamu");
}

#[test]
fn topup_crypto_other_coin_prints_the_link_and_usd_waits_and_ends_paid() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let out = home
        .kenari(&["topup", "50000", "--crypto", "--other-coin"])
        .assert()
        .success();
    let text = stdout(&out);
    contains(&text, "https://kenari.id/pay/");
    contains(&text, "Rp50,000 (USD 2.86)");
    contains(&text, "any device signed in to kenari.id");
    contains(&text, "Rp100,000");
    assert!(
        !text
            .chars()
            .any(|c| matches!(c, '\u{2580}' | '\u{2584}' | '\u{2588}')),
        "a crypto invoice has no QR:\n{text}"
    );

    let reqs = gw.requests();
    let topups: Vec<_> = reqs
        .iter()
        .filter(|r| r.method == "POST" && r.path == "/v1/account/topup")
        .collect();
    assert_eq!(topups.len(), 1);
    assert_eq!(topups[0].body_json["amount_idr"], 50_000);
    assert_eq!(topups[0].body_json["method"], "crypto");
    let polls = reqs
        .iter()
        .filter(|r| r.method == "GET" && r.path.starts_with("/v1/account/payments/"))
        .count();
    assert_eq!(polls, 2);
}

#[test]
fn topup_crypto_flag_rules_are_usage_errors_that_send_nothing() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let amount_alone = home
        .kenari(&["topup", "50000", "--crypto"])
        .assert()
        .code(2);
    contains(&stderr(&amount_alone), "--other-coin");
    for words in [
        &["topup", "50000", "--other-coin"][..],
        &["topup", "--crypto", "--other-coin"][..],
        &[
            "topup",
            "50000",
            "--crypto",
            "--other-coin",
            "--network",
            "base",
        ][..],
        &["topup", "--network", "base"][..],
        &["topup"][..],
    ] {
        home.kenari(words).assert().code(2);
    }
    for (raw, needle) in [("100.000.001", "Rp100,000,000"), ("999", "at least")] {
        let out = home
            .kenari(&["topup", raw, "--crypto", "--other-coin"])
            .assert()
            .code(1);
        contains(&stderr(&out), needle);
    }
    assert!(
        gw.requests().is_empty(),
        "no request may reach the gateway: {:?}",
        gw.requests()
    );

    let top = home
        .kenari(&["topup", "100.000.000", "--crypto", "--other-coin", "--json"])
        .assert()
        .success();
    let doc: Value = serde_json::from_str(&stdout(&top)).unwrap();
    assert_eq!(doc["amount_idr"], 100_000_000);
}

#[test]
fn topup_crypto_below_minimum_and_invalid_request_map_to_their_catalog_messages() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let below = home
        .kenari(&["topup", "5000", "--crypto", "--other-coin"])
        .assert()
        .code(1);
    let err = stderr(&below);
    contains(&err, "the amount is below the crypto top-up minimum: ");
    contains(&err, CRYPTO_MIN_MESSAGE);

    gw.fail_payments_with(Some((400, "invalid_request")));
    for words in [
        &["topup", "--crypto"][..],
        &["topup", "50000", "--crypto", "--other-coin"][..],
    ] {
        let out = home.kenari(words).assert().code(1);
        let err = stderr(&out);
        contains(&err, "refused the payment request as invalid");
        lacks(&err, SERVER_SECRET_MESSAGE);
    }
    let id = home
        .kenari(&["topup", "--crypto"])
        .env("KENARI_LANG", "id")
        .assert()
        .code(1);
    contains(
        &stderr(&id),
        "Kenari menolak request pembayaran karena tidak valid",
    );

    // Every other code keeps its catalog wording and never the server's message.
    gw.fail_payments_with(Some((429, "rate_limited")));
    let limited = home.kenari(&["topup", "--crypto"]).assert().code(1);
    contains(&stderr(&limited), "too many payment requests");
    lacks(&stderr(&limited), SERVER_SECRET_MESSAGE);
}

#[test]
fn topup_crypto_json_prints_the_wire_shape_of_the_panel_and_the_invoice() {
    let gw = fake_gateway();
    let home = logged_in(&gw);

    let panel = home
        .kenari(&["topup", "--crypto", "--json"])
        .assert()
        .success();
    let doc: Value = serde_json::from_str(&stdout(&panel)).unwrap();
    assert_eq!(doc["credit_to"], "personal");
    assert_eq!(doc["acting_in_team"], false);
    assert_eq!(doc["rate_idr_per_usd"], serde_json::json!(17_500));
    assert_eq!(doc["networks"][0]["chain"], "base");
    assert_eq!(doc["networks"][0]["family"], "evm");
    assert_eq!(doc["networks"][0]["address"], SAMPLE_EVM_ADDRESS);
    assert_eq!(doc["networks"][1]["address"], SAMPLE_EVM_ADDRESS);
    assert_eq!(doc["networks"][0]["tokens"][0]["symbol"], "USDC");
    assert_eq!(doc["networks"][0]["tokens"][0]["min_amount"], "1");
    assert_eq!(doc["deposits"][0]["amount"], "25");
    assert_eq!(doc["deposits"][0]["amount_idr"], 437_500);
    assert_eq!(doc["deposits"][0]["state"], "credited");
    assert_eq!(deposit_posts(&gw), 1);

    let invoice = home
        .kenari(&["topup", "50000", "--crypto", "--other-coin", "--json"])
        .assert()
        .success();
    let doc: Value = serde_json::from_str(&stdout(&invoice)).unwrap();
    assert_eq!(doc["method"], "crypto");
    assert_eq!(doc["amount_idr"], 50_000);
    assert_eq!(doc["amount_usd"], "2.86");
    assert_eq!(doc["status"], "pending");
    assert_eq!(doc["qris"], Value::Null);
    assert!(doc["pay_url"]
        .as_str()
        .unwrap()
        .contains("https://kenari.id/pay/"));
    let polls = gw
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/v1/account/payments/"))
        .count();
    assert_eq!(polls, 0, "--json does not wait");
}
