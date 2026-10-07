use super::*;

fn rec(model: &str, at: i64) -> EffortRecord {
    EffortRecord {
        model: model.into(),
        requested: Some("max".into()),
        gated: Some("high".into()),
        status: 200,
        pinned: false,
        at,
    }
}

#[test]
fn no_file_means_no_records() {
    let dir = tempfile::tempdir().unwrap();
    assert!(load(dir.path()).is_empty());
}

// Keyed by model: one global record could not answer what the pre-launch banner raises,
// since that banner lists every fixed slot and a session routes to more than one model.
// Two sessions on different models must both survive.
#[test]
fn two_models_both_keep_their_record_and_the_newest_comes_first() {
    let dir = tempfile::tempdir().unwrap();
    record(dir.path(), rec("glm-5-2", 100)).unwrap();
    record(dir.path(), rec("deepseek-v4-1-flash", 200)).unwrap();
    let all = load(dir.path());
    assert_eq!(
        all.iter().map(|r| r.model.as_str()).collect::<Vec<_>>(),
        ["deepseek-v4-1-flash", "glm-5-2"]
    );
}

#[test]
fn the_same_model_again_replaces_its_record() {
    let dir = tempfile::tempdir().unwrap();
    record(dir.path(), rec("glm-5-2", 100)).unwrap();
    let mut later = rec("glm-5-2", 300);
    later.gated = None;
    later.requested = None;
    record(dir.path(), later.clone()).unwrap();
    // `None` stays `None` through the file: "unset" and "unreported" are not `none`.
    assert_eq!(load(dir.path()), vec![later]);
}

#[test]
fn only_the_newest_eight_models_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    for n in 0..12 {
        record(dir.path(), rec(&format!("m{n:02}"), i64::from(n))).unwrap();
    }
    let all = load(dir.path());
    assert_eq!(all.len(), KEEP);
    assert_eq!(all[0].model, "m11");
    assert_eq!(all[KEEP - 1].model, "m04");
}

#[cfg(unix)]
#[test]
fn the_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    record(dir.path(), rec("glm-5-2", 1)).unwrap();
    let mode = std::fs::metadata(effort_file(dir.path()))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

// A diagnostic that breaks `kenari status` is worse than no diagnostic.
#[test]
fn a_damaged_file_reads_as_empty_and_one_bad_entry_does_not_hide_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let path = effort_file(dir.path());
    std::fs::write(&path, "{ not json").unwrap();
    assert!(load(dir.path()).is_empty());
    std::fs::write(
        &path,
        r#"{"version":1,"records":{"a":{"model":"a","requested":null,"gated":null,"status":200,"pinned":false,"at":5},"b":{"model":7}}}"#,
    )
    .unwrap();
    let all = load(dir.path());
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].model, "a");
    // And recording over a damaged file replaces it with a good one.
    std::fs::write(&path, "garbage").unwrap();
    record(dir.path(), rec("c", 9)).unwrap();
    assert_eq!(load(dir.path()).len(), 1);
}

// R36 / F2: the gateway's `x-kenari-gated-effort` and the client's effort field are
// text we did not write. A key that ends up in either is never stored and never shown.
#[test]
fn a_key_shaped_effort_is_not_stored_and_not_loaded() {
    const LEAK: &str = "kn-testkey1234abcdWXYZ";
    let dir = tempfile::tempdir().unwrap();
    let mut leaky = rec("glm-5-2", 100);
    leaky.requested = Some(LEAK.into());
    leaky.gated = Some(format!("high {LEAK}"));
    record(dir.path(), leaky).unwrap();
    let on_disk = std::fs::read_to_string(effort_file(dir.path())).unwrap();
    assert!(!on_disk.contains(LEAK), "{on_disk}");

    // A file written by an older build (or by hand) is redacted on the way out too.
    let old = serde_json::json!({"version": 1, "records": {"m": {
        "model": "m", "requested": LEAK, "gated": LEAK, "status": 200,
        "pinned": false, "at": 1}}});
    std::fs::write(effort_file(dir.path()), old.to_string()).unwrap();
    let loaded = load(dir.path());
    assert_eq!(loaded[0].requested.as_deref(), Some("kn-****"));
    assert_eq!(loaded[0].gated.as_deref(), Some("kn-****"));
}
