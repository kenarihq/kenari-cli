//! Property tests. Random documents (with random styles and comments) and random edit
//! lists, checked against a plain `serde_json::Value` model of what the edits mean and
//! against the contract in the crate docs: idempotency, byte-identical revert, bytes
//! outside the edits preserved, drift detection.

use kenari_edit::{apply, apply_value, drifted, parse, render, revert, Applied};
use kenari_plan::{Edit, Format};
use proptest::prelude::*;
use serde_json::{json, Map, Value};

// ---- the model: what the edits mean, on plain JSON ------------------------------------
//
// The persistent contract: a pointer is a chain of object keys (anything that would step
// into an array is refused), `Set` needs a key, `Remove` does not exist, and an upsert
// matches by its identity field.

fn unescape(p: &str) -> Vec<String> {
    if p.is_empty() {
        return vec![];
    }
    p[1..]
        .split('/')
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect()
}

fn escape(segs: &[String]) -> String {
    segs.iter()
        .map(|s| format!("/{}", s.replace('~', "~0").replace('/', "~1")))
        .collect()
}

/// The object at `segs`, creating missing ones as objects. Arrays are never entered.
fn walk_create<'a>(mut cur: &'a mut Value, segs: &[String]) -> Result<&'a mut Value, ()> {
    for seg in segs {
        cur = match cur {
            Value::Object(m) => m
                .entry(seg.clone())
                .or_insert_with(|| Value::Object(Map::new())),
            _ => return Err(()),
        };
    }
    match cur {
        Value::Object(_) => Ok(cur),
        _ => Err(()),
    }
}

fn m_set(doc: &mut Value, segs: &[String], v: Value) -> Result<(), ()> {
    let Some((last, parent)) = segs.split_last() else {
        return Err(());
    };
    let Value::Object(m) = walk_create(doc, parent)? else {
        return Err(());
    };
    m.insert(last.clone(), v);
    Ok(())
}

fn m_merge_obj(target: &mut Map<String, Value>, obj: &Map<String, Value>) {
    for (k, v) in obj {
        match v {
            Value::Object(sub) => match target.get_mut(k) {
                Some(Value::Object(t)) => m_merge_obj(t, sub),
                Some(other) => *other = v.clone(),
                None => {
                    let mut t = Map::new();
                    m_merge_obj(&mut t, sub);
                    target.insert(k.clone(), Value::Object(t));
                }
            },
            _ => {
                target.insert(k.clone(), v.clone());
            }
        }
    }
}

fn model(doc: &mut Value, edits: &[Edit]) -> Result<(), ()> {
    for e in edits {
        match e {
            Edit::Set { pointer, value } => m_set(doc, &unescape(pointer), value.clone())?,
            Edit::Merge { pointer, value } => {
                let Value::Object(obj) = value else {
                    return Err(());
                };
                let segs = unescape(pointer);
                let target = match segs.split_last() {
                    None => &mut *doc,
                    Some((last, parent)) => {
                        let Value::Object(m) = walk_create(doc, parent)? else {
                            return Err(());
                        };
                        m.entry(last.clone())
                            .or_insert_with(|| Value::Object(Map::new()))
                    }
                };
                let Value::Object(t) = target else {
                    return Err(());
                };
                m_merge_obj(t, obj);
            }
            Edit::Remove { .. } => return Err(()),
            Edit::Upsert {
                pointer,
                key,
                value,
            } => {
                let id = value.get(*key).cloned().ok_or(())?;
                let segs = unescape(pointer);
                let Some((last, parent)) = segs.split_last() else {
                    return Err(());
                };
                let Value::Object(m) = walk_create(doc, parent)? else {
                    return Err(());
                };
                match m.get_mut(last) {
                    Some(Value::Array(a)) => upsert_into(a, key, &id, value),
                    Some(_) => return Err(()),
                    None => {
                        m.insert(last.clone(), Value::Array(vec![value.clone()]));
                    }
                }
            }
        }
    }
    Ok(())
}

fn upsert_into(a: &mut Vec<Value>, key: &str, id: &Value, value: &Value) {
    match a.iter().position(|e| e.get(key) == Some(id)) {
        Some(i) => a[i] = value.clone(),
        None => a.push(value.clone()),
    }
}

// ---- generators -----------------------------------------------------------------------

const KEYS: &[&str] = &["a", "b", "c", "models", "x/y", "k~", "0", "é", "name"];

fn key() -> impl Strategy<Value = String> {
    prop::sample::select(KEYS.to_vec()).prop_map(String::from)
}

fn scalar(allow_null: bool) -> BoxedStrategy<Value> {
    let base = prop_oneof![
        any::<bool>().prop_map(Value::Bool),
        (-5i64..5000).prop_map(|n| json!(n)),
        prop::sample::select(vec![1.5f64, -0.25, 1000.5]).prop_map(|f| json!(f)),
        "[a-z \"\\\\é/]{0,7}".prop_map(Value::String),
    ];
    if allow_null {
        prop_oneof![Just(Value::Null), base].boxed()
    } else {
        base.boxed()
    }
}

fn value(allow_null: bool, depth: u32) -> BoxedStrategy<Value> {
    scalar(allow_null)
        .prop_recursive(depth, 12, 3, move |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
                prop::collection::vec((key(), inner), 0..4)
                    .prop_map(|kv| Value::Object(kv.into_iter().collect())),
            ]
        })
        .boxed()
}

fn object(allow_null: bool) -> BoxedStrategy<Value> {
    prop::collection::vec((key(), value(allow_null, 3)), 0..5)
        .prop_map(|kv| Value::Object(kv.into_iter().collect()))
        .boxed()
}

fn paths(v: &Value) -> Vec<Vec<String>> {
    fn go(v: &Value, at: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        out.push(at.clone());
        match v {
            Value::Object(m) => {
                for (k, c) in m {
                    at.push(k.clone());
                    go(c, at, out);
                    at.pop();
                }
            }
            Value::Array(a) => {
                for (i, c) in a.iter().enumerate() {
                    at.push(i.to_string());
                    go(c, at, out);
                    at.pop();
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    go(v, &mut Vec::new(), &mut out);
    out
}

fn pointer_for(doc: &Value) -> BoxedStrategy<String> {
    pointer_in(doc)
        .prop_filter("not the root", |p| !p.is_empty())
        .boxed()
}

fn pointer_in(doc: &Value) -> BoxedStrategy<String> {
    let existing = paths(doc);
    (
        prop::sample::select(existing),
        prop::collection::vec(
            prop_oneof![key(), Just("0".to_string()), Just("1".to_string())],
            0..3,
        ),
    )
        .prop_map(|(mut base, extra)| {
            base.extend(extra);
            escape(&base)
        })
        .boxed()
}

fn edit_for(doc: &Value, allow_null: bool) -> BoxedStrategy<Edit> {
    let set = (pointer_for(doc), value(allow_null, 2))
        .prop_map(|(pointer, value)| Edit::Set { pointer, value });
    let merge = (pointer_in(doc), object(allow_null))
        .prop_map(|(pointer, value)| Edit::Merge { pointer, value });
    let upsert = (
        pointer_for(doc),
        scalar(false),
        prop::collection::vec((key(), scalar(allow_null)), 0..2),
    )
        .prop_map(|(pointer, id, extra)| {
            let mut m: Map<String, Value> = extra.into_iter().collect();
            m.insert("id".into(), id);
            Edit::Upsert {
                pointer,
                key: "id",
                value: Value::Object(m),
            }
        });
    prop_oneof![4 => set, 3 => merge, 2 => upsert].boxed()
}

// ---- JSONC printer with random style --------------------------------------------------

#[derive(Debug, Clone)]
struct JStyle {
    unit: &'static str,
    crlf: bool,
    tc: bool,
    inline: bool,
    comments: bool,
    tight: bool,
    final_newline: bool,
}

fn jstyle() -> impl Strategy<Value = JStyle> {
    (
        prop::sample::select(vec!["  ", "    ", "\t"]),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(unit, crlf, tc, inline, comments, tight, final_newline)| JStyle {
                unit,
                crlf,
                tc,
                inline,
                comments,
                tight,
                final_newline,
            },
        )
}

struct Flags(Vec<u8>, usize);
impl Flags {
    fn next(&mut self) -> u8 {
        let v = self.0.get(self.1).copied().unwrap_or(1);
        self.1 += 1;
        v
    }
}

fn jprint(v: &Value, st: &JStyle, depth: usize, f: &mut Flags) -> String {
    let eol = if st.crlf { "\r\n" } else { "\n" };
    fn scalars<'a>(mut items: impl Iterator<Item = &'a Value>) -> bool {
        items.all(|c| !c.is_object() && !c.is_array())
    }
    match v {
        Value::Object(m) if !m.is_empty() => {
            if st.inline && scalars(m.values()) && f.next().is_multiple_of(2) {
                let sep = if st.tight { "" } else { " " };
                let colon = if st.tight { ":" } else { ": " };
                let body: Vec<String> = m
                    .iter()
                    .map(|(k, c)| format!("{}{colon}{c}", serde_json::to_string(k).unwrap()))
                    .collect();
                return format!(
                    "{{{sep}{}{sep}}}",
                    body.join(if st.tight { "," } else { ", " })
                );
            }
            let inner = st.unit.repeat(depth + 1);
            let mut out = String::from("{");
            out.push_str(eol);
            let n = m.len();
            for (i, (k, c)) in m.iter().enumerate() {
                let mut lead = "";
                if st.comments {
                    match f.next() % 6 {
                        0 => out.push_str(&format!("{inner}// about {k}{eol}")),
                        1 => lead = "/* block */ ",
                        _ => {}
                    }
                }
                out.push_str(&format!(
                    "{inner}{lead}{}: {}",
                    serde_json::to_string(k).unwrap(),
                    jprint(c, st, depth + 1, f)
                ));
                if i + 1 < n || st.tc {
                    out.push(',');
                }
                if st.comments && f.next().is_multiple_of(5) {
                    out.push_str(" // trailing");
                }
                out.push_str(eol);
            }
            out.push_str(&st.unit.repeat(depth));
            out.push('}');
            out
        }
        Value::Object(_) => "{}".into(),
        Value::Array(a) if !a.is_empty() => {
            if st.inline && scalars(a.iter()) && f.next().is_multiple_of(2) {
                let body: Vec<String> = a.iter().map(Value::to_string).collect();
                return format!("[{}]", body.join(if st.tight { "," } else { ", " }));
            }
            let inner = st.unit.repeat(depth + 1);
            let mut out = String::from("[");
            out.push_str(eol);
            for (i, c) in a.iter().enumerate() {
                out.push_str(&format!("{inner}{}", jprint(c, st, depth + 1, f)));
                if i + 1 < a.len() || st.tc {
                    out.push(',');
                }
                if st.comments && f.next().is_multiple_of(5) {
                    out.push_str(" /* e */");
                }
                out.push_str(eol);
            }
            out.push_str(&st.unit.repeat(depth));
            out.push(']');
            out
        }
        Value::Array(_) => "[]".into(),
        other => other.to_string(),
    }
}

fn jdoc(v: &Value, st: &JStyle, flags: Vec<u8>) -> String {
    let eol = if st.crlf { "\r\n" } else { "\n" };
    let mut f = Flags(flags, 0);
    let mut out = String::new();
    if st.comments {
        out.push_str(&format!("// header comment{eol}"));
    }
    out.push_str(&jprint(v, st, 0, &mut f));
    if st.comments && f.next().is_multiple_of(3) {
        out.push_str(" // after the document");
    }
    if st.final_newline {
        out.push_str(eol);
    }
    out
}

// ---- TOML printer with random style ---------------------------------------------------

fn tkey(k: &str) -> String {
    if !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        k.to_string()
    } else {
        serde_json::to_string(k).unwrap()
    }
}

fn tinline(v: &Value) -> String {
    match v {
        Value::Array(a) => format!("[{}]", a.iter().map(tinline).collect::<Vec<_>>().join(", ")),
        Value::Object(m) if m.is_empty() => "{}".to_string(),
        Value::Object(m) => format!(
            "{{ {} }}",
            m.iter()
                .map(|(k, c)| format!("{} = {}", tkey(k), tinline(c)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => other.to_string(),
    }
}

struct TStyle {
    crlf: bool,
    comments: bool,
    final_newline: bool,
    spaced: bool,
}

fn tprint(
    m: &Map<String, Value>,
    path: &mut Vec<String>,
    st: &TStyle,
    f: &mut Flags,
    out: &mut String,
    eol: &str,
) {
    let eq = if st.spaced { "   =   " } else { " = " };
    let mut tables = Vec::new();
    for (k, v) in m {
        let is_table = v.is_object() && !f.next().is_multiple_of(3);
        let is_aot = v
            .as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_object));
        if is_table || is_aot {
            tables.push((k, v));
            continue;
        }
        if st.comments && f.next().is_multiple_of(4) {
            out.push_str(&format!("# about key{eol}"));
        }
        out.push_str(&format!("{}{eq}{}", tkey(k), tinline(v)));
        if st.comments && f.next().is_multiple_of(4) {
            out.push_str("  # trailing");
        }
        out.push_str(eol);
    }
    for (k, v) in tables {
        path.push(k.clone());
        let header = path.iter().map(|s| tkey(s)).collect::<Vec<_>>().join(".");
        match v {
            Value::Object(sub) => {
                out.push_str(eol);
                if st.comments && f.next().is_multiple_of(3) {
                    out.push_str(&format!("# table comment{eol}"));
                }
                out.push_str(&format!("[{header}]{eol}"));
                tprint(sub, path, st, f, out, eol);
            }
            Value::Array(items) => {
                for it in items {
                    out.push_str(eol);
                    out.push_str(&format!("[[{header}]]{eol}"));
                    if let Value::Object(sub) = it {
                        tprint_flat(sub, st, out, eol);
                    }
                }
            }
            _ => {}
        }
        path.pop();
    }
}

/// Array-of-tables bodies: scalars and inline values only, so sub-tables cannot
/// interleave with later `[[...]]` headers.
fn tprint_flat(m: &Map<String, Value>, st: &TStyle, out: &mut String, eol: &str) {
    let eq = if st.spaced { "   =   " } else { " = " };
    for (k, v) in m {
        out.push_str(&format!("{}{eq}{}{eol}", tkey(k), tinline(v)));
    }
}

fn tdoc(v: &Value, st: &TStyle, flags: Vec<u8>) -> String {
    let eol = if st.crlf { "\r\n" } else { "\n" };
    let mut f = Flags(flags, 0);
    let mut out = String::new();
    if st.comments {
        out.push_str(&format!("# header comment{eol}"));
    }
    if let Value::Object(m) = v {
        tprint(m, &mut Vec::new(), st, &mut f, &mut out, eol);
    }
    // A leading blank line (from the first table) is fine; trim a trailing one.
    if !st.final_newline {
        let t = out.trim_end_matches(['\r', '\n']).len();
        out.truncate(t);
    }
    out
}

// ---- the properties -------------------------------------------------------------------

fn comments(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        match b[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'/' if !in_str && b.get(i + 1) == Some(&b'/') => {
                let end = text[i..].find(['\n', '\r']).map_or(text.len(), |e| i + e);
                out.push(text[i..end].to_string());
                i = end;
                continue;
            }
            b'/' if !in_str && b.get(i + 1) == Some(&b'*') => {
                let end = text[i + 2..]
                    .find("*/")
                    .map_or(text.len(), |e| i + 2 + e + 2);
                out.push(text[i..end].to_string());
                i = end;
                continue;
            }
            b'\n' => in_str = false,
            _ => {}
        }
        i += 1;
    }
    out
}

fn is_subsequence(needle: &str, hay: &str) -> bool {
    let mut it = hay.bytes();
    needle.bytes().all(|b| it.any(|h| h == b))
}

/// The refusals only TOML has, which the plain model cannot know: they are the
/// narrowed contract's answer to shapes that revert could not give back exactly.
fn toml_refusal(e: &kenari_edit::EditError) -> bool {
    let msg = e.to_string();
    [
        "array of tables can only hold tables",
        "is a TOML table",
        "[[table]] entry",
        "dotted-key table",
    ]
    .iter()
    .any(|m| msg.contains(m))
}

fn check(format: Format, text: &str, doc: &Value, edits: &[Edit]) -> Result<(), TestCaseError> {
    let mut want = doc.clone();
    let expected = model(&mut want, edits);
    let got = apply(format, text, edits);
    let (out, applied) = match (expected, got) {
        (Err(()), Err(_)) => return Ok(()),
        (Ok(()), Ok(r)) => r,
        (Ok(()), Err(e)) if format == Format::Toml && toml_refusal(&e) => return Ok(()),
        (Ok(()), Err(e)) => {
            return Err(TestCaseError::fail(format!(
                "model accepts, editor says: {e}\ninput:\n{text}\nedits: {edits:?}"
            )))
        }
        (Err(()), Ok((out, _))) => {
            return Err(TestCaseError::fail(format!(
                "model rejects, editor accepted:\n{out}\ninput:\n{text}\nedits: {edits:?}"
            )))
        }
    };
    let ctx = || format!("input:\n{text:?}\nedits: {edits:?}\noutput:\n{out:?}");

    // 1. The result means what the edits say, and the plain-value engine that serves
    //    temporary copies agrees with it.
    let parsed = parse(format, &out).map_err(|e| TestCaseError::fail(format!("{e}\n{}", ctx())))?;
    prop_assert_eq!(&parsed, &want, "{}", ctx());
    let mut plain = parse(format, text).unwrap();
    apply_value(&mut plain, edits)
        .map_err(|e| TestCaseError::fail(format!("apply_value: {e}\n{}", ctx())))?;
    prop_assert_eq!(&plain, &want, "apply_value disagrees\n{}", ctx());

    // 2. Idempotent: the same edits on the output change nothing. Edit lists that
    //    contradict themselves (a merge into /a, then /a set to a string) cannot be
    //    replayed on their own result, so only lists whose replay the model accepts
    //    and leaves unchanged are held to this. Stable means every single edit already
    //    holds in the result: a later edit that rewrites what an earlier one set up
    //    (set /a {} then merge into it) would redo that work on every replay.
    let mut replay = want.clone();
    let stable = edits.iter().all(|e| {
        let before = replay.clone();
        model(&mut replay, std::slice::from_ref(e)).is_ok() && replay == before
    });
    if stable {
        match apply(format, &out, edits) {
            Ok((again, _)) => prop_assert_eq!(&again, &out, "not idempotent\n{}", ctx()),
            Err(e) if format == Format::Toml && toml_refusal(&e) => {}
            Err(e) => return Err(TestCaseError::fail(format!("re-apply: {e}\n{}", ctx()))),
        }
    }

    // 3. Revert is byte-identical, and revert-then-apply (what `sync` does) gives the
    //    same file back. Reverting twice is harmless.
    let back = revert(format, &out, &applied)
        .map_err(|e| TestCaseError::fail(format!("revert: {e}\n{}", ctx())))?;
    prop_assert_eq!(&back, text, "revert not byte-identical\n{}", ctx());
    let again = revert(format, &back, &applied)
        .map_err(|e| TestCaseError::fail(format!("second revert: {e}\n{}", ctx())))?;
    prop_assert_eq!(&again, &back, "second revert changed the file\n{}", ctx());
    let (resynced, _) = apply(format, &back, edits)
        .map_err(|e| TestCaseError::fail(format!("sync: {e}\n{}", ctx())))?;
    prop_assert_eq!(&resynced, &out, "revert then apply differs\n{}", ctx());

    // 4. Nothing the user wrote is lost: comments survive unless they sat inside a
    //    value the edits replaced; and with additions only, every input byte is still
    //    there, in order.
    if format != Format::Toml {
        for c in comments(text) {
            let replaced = applied
                .changes
                .iter()
                .any(|ch| ch.previous_raw.as_deref().is_some_and(|r| r.contains(&c)));
            prop_assert!(
                replaced || out.contains(&c),
                "comment {c:?} lost\n{}",
                ctx()
            );
        }
    }
    let additive = applied.changes.iter().all(|c| c.previous.is_none());
    if additive && format != Format::Toml {
        prop_assert!(
            is_subsequence(text, &out),
            "bytes of the original were changed\n{}",
            ctx()
        );
    }

    // 5. Drift: none right after applying; a user edit to anything we claim shows up,
    //    one elsewhere does not.
    let d = drifted(format, &out, &applied).unwrap();
    prop_assert!(d.is_empty(), "false drift {d:?}\n{}", ctx());
    drift_probe(format, &out, &applied)?;
    Ok(())
}

/// The user's hands on the file: parse, change the value, write it back.
fn tampered(format: Format, out: &str, segs: &[String], how: Tamper) -> Option<String> {
    let mut v = parse(format, out).ok()?;
    let (last, parent) = segs.split_last()?;
    let mut cur = &mut v;
    for s in parent {
        cur = cur.as_object_mut()?.get_mut(s)?;
    }
    let map = cur.as_object_mut()?;
    match how {
        Tamper::Overwrite => {
            *map.get_mut(last)? = json!("tampered by the user");
        }
        Tamper::Delete => {
            map.shift_remove(last)?;
        }
    }
    render(format, &v).ok()
}

#[derive(Clone, Copy)]
enum Tamper {
    Overwrite,
    Delete,
}

fn drift_probe(format: Format, out: &str, applied: &Applied) -> Result<(), TestCaseError> {
    // An unrelated user key does not count as drift.
    let mut v = parse(format, out).unwrap();
    apply_value(
        &mut v,
        &[Edit::Set {
            pointer: "/zz_user".into(),
            value: json!("mine"),
        }],
    )
    .unwrap();
    let edited = render(format, &v).unwrap();
    let d = drifted(format, &edited, applied).unwrap();
    prop_assert!(d.is_empty(), "unrelated key reported as drift {d:?}");

    // Whatever kenari claims, replaced or created, scalar or container, array element or
    // key: overwriting or deleting it must be reported (on it, or on the value around it).
    for (i, ch) in applied.changes.iter().enumerate() {
        if ch.created_parent {
            continue;
        }
        let segs = kenari_edit::pointer::parse(&ch.pointer).unwrap();
        // A later change to the same place or one around it took over the claim.
        let taken_over = applied.changes[i + 1..].iter().any(|c| {
            let later = kenari_edit::pointer::parse(&c.pointer).unwrap();
            match (&c.element, &ch.element) {
                (None, _) => segs.starts_with(&later),
                (Some(a), Some(b)) => later == segs && a == b,
                (Some(_), None) => false,
            }
        });
        if taken_over {
            continue;
        }
        let hit = |d: &[kenari_edit::Drift]| {
            d.iter().any(|x| {
                x.pointer == ch.pointer
                    || ch.pointer.starts_with(&format!("{}/", x.pointer))
                    || x.pointer.starts_with(&format!("{}[", ch.pointer))
            })
        };
        match &ch.element {
            None => {
                for how in [Tamper::Overwrite, Tamper::Delete] {
                    let Some(edited) = tampered(format, out, &segs, how) else {
                        continue;
                    };
                    let d = drifted(format, &edited, applied).unwrap();
                    prop_assert!(
                        hit(&d),
                        "tampering with {} not detected\n{edited:?}\n{applied:?}",
                        ch.pointer
                    );
                }
            }
            Some(el) => {
                // Take our element away, or change its content.
                let mut v = parse(format, out).unwrap();
                let Some(Value::Array(items)) = segs
                    .iter()
                    .try_fold(&mut v, |cur, s| cur.as_object_mut()?.get_mut(s))
                else {
                    continue;
                };
                let Some(at) = items.iter().position(|it| it.get(&el.key) == Some(&el.id)) else {
                    continue;
                };
                items[at]["tampered"] = json!("by the user");
                let edited = render(format, &v).unwrap();
                let d = drifted(format, &edited, applied).unwrap();
                prop_assert!(
                    hit(&d),
                    "tampering with element {:?} of {} not detected\n{edited:?}",
                    el.id,
                    ch.pointer
                );
            }
        }
    }
    Ok(())
}

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: std::env::var("PROPTEST_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(256),
        max_shrink_iters: 4000,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

fn jsonc_case() -> impl Strategy<Value = (String, Value, Vec<Edit>)> {
    (
        object(true),
        jstyle(),
        prop::collection::vec(any::<u8>(), 64),
    )
        .prop_flat_map(move |(doc, st, flags)| {
            let text = jdoc(&doc, &st, flags);
            let edits = prop::collection::vec(edit_for(&doc, true), 1..4);
            edits.prop_map(move |e| (text.clone(), doc.clone(), e))
        })
}

fn toml_case() -> impl Strategy<Value = (String, Value, Vec<Edit>)> {
    (
        object(false),
        (any::<bool>(), any::<bool>(), any::<bool>(), any::<bool>()),
        prop::collection::vec(any::<u8>(), 64),
    )
        .prop_flat_map(
            move |(doc, (crlf, comments, final_newline, spaced), flags)| {
                let st = TStyle {
                    crlf,
                    comments,
                    final_newline,
                    spaced,
                };
                let text = tdoc(&doc, &st, flags);
                let edits = prop::collection::vec(edit_for(&doc, false), 1..4);
                edits.prop_map(move |e| (text.clone(), doc.clone(), e))
            },
        )
}

/// Documents whose containers are empty but spelled in every whitespace layout, with
/// edits that fill them (R29): revert must give back every byte of the spelling.
fn empty_container_case() -> impl Strategy<Value = (String, Value, Vec<Edit>)> {
    let set = |p: &str, value: Value| Edit::Set {
        pointer: p.into(),
        value,
    };
    let merge = |p: &str, value: Value| Edit::Merge {
        pointer: p.into(),
        value,
    };
    let upsert = |p: &str, value: Value| Edit::Upsert {
        pointer: p.into(),
        key: "id",
        value,
    };
    let ws = || {
        prop::sample::select(vec![
            "", " ", "  ", "\n", "\r\n", "\n\n", " \r\n  ", "\t", "\r\n\t", "\n    ", "\r\n\r\n",
        ])
    };
    let leaf = || {
        prop_oneof![
            Just(json!(1)),
            Just(json!("v")),
            Just(json!(null)),
            Just(json!([1, 2])),
            Just(json!({"k": {"z": true}})),
        ]
    };
    (
        any::<bool>(),
        (ws(), ws(), ws(), ws()),
        any::<bool>(),
        any::<bool>(),
        prop::collection::vec((0usize..9, leaf()), 1..4),
    )
        .prop_map(move |(root_empty, (w0, w1, w2, w3), crlf, final_newline, picks)| {
            let eol = if crlf { "\r\n" } else { "\n" };
            let end = if final_newline { eol } else { "" };
            let (text, doc) = if root_empty {
                (format!("{{{w0}}}{end}"), json!({}))
            } else {
                (
                    format!(
                        "{{{eol}  \"o\": {{{w0}}},{eol}  \"m\": [{w1}],{eol}  \"n\": {{\"i\": {{{w2}}}, \"j\": [{w3}]}}{eol}}}{end}"
                    ),
                    json!({"o": {}, "m": [], "n": {"i": {}, "j": []}}),
                )
            };
            let edits = picks
                .into_iter()
                .map(|(which, v)| {
                    match (root_empty, which) {
                        (true, 0..=2) => set("/a", v),
                        (true, 3..=4) => set("/a/b/c", v),
                        (true, 5..=6) => merge("", json!({"a": {"b": v}})),
                        (true, _) => upsert("/m", json!({"id": 1})),
                        (false, 0) => set("/o/x", v),
                        (false, 1) => merge("/o", json!({"x": v, "y": {"z": 2}})),
                        (false, 2) => upsert("/m", json!({"id": 1})),
                        (false, 3) => set("/n/i/k", v),
                        (false, 4) => upsert("/n/j", json!({"id": 2, "v": v})),
                        (false, 5) => set("/o/p/q", v),
                        (false, 6) => merge("/n", json!({"i": {"w": v}})),
                        (false, _) => set("/top", v),
                    }
                })
                .collect();
            (text, doc, edits)
        })
}

/// Filling an empty container rewrites the whitespace inside it, so `check`'s "every
/// input byte is still there" does not apply; what must hold is the meaning of the
/// result and the byte-identical way back.
fn empty_container_roundtrip(
    format: Format,
    text: &str,
    doc: &Value,
    edits: &[Edit],
) -> Result<(), TestCaseError> {
    let mut want = doc.clone();
    let accepted = model(&mut want, edits);
    let got = apply(format, text, edits);
    let (out, applied) = match (accepted, got) {
        (Err(()), Err(_)) => return Ok(()),
        (Ok(()), Ok(r)) => r,
        (a, g) => {
            return Err(TestCaseError::fail(format!(
                "model {a:?}, editor {:?}\ninput: {text:?}\nedits: {edits:?}",
                g.map(|r| r.0)
            )))
        }
    };
    let ctx = || format!("input: {text:?}\nedits: {edits:?}\noutput: {out:?}");
    prop_assert_eq!(&parse(format, &out).unwrap(), &want, "{}", ctx());
    let back = revert(format, &out, &applied)
        .map_err(|e| TestCaseError::fail(format!("revert: {e}\n{}", ctx())))?;
    prop_assert_eq!(&back, text, "revert not byte-identical\n{}", ctx());
    let again = revert(format, &back, &applied).unwrap();
    prop_assert_eq!(&again, &back, "second revert changed the file\n{}", ctx());
    let (resynced, _) = apply(format, &back, edits).unwrap();
    prop_assert_eq!(&resynced, &out, "revert then apply differs\n{}", ctx());
    let d = drifted(format, &out, &applied).unwrap();
    prop_assert!(d.is_empty(), "false drift {d:?}\n{}", ctx());
    Ok(())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn jsonc_roundtrip((text, doc, edits) in jsonc_case()) {
        prop_assert_eq!(&parse(Format::Jsonc, &text).unwrap(), &doc, "generator bug: {:?}", text);
        check(Format::Jsonc, &text, &doc, &edits)?;
    }

    #[test]
    fn inserting_into_empty_containers_reverts_byte_for_byte((text, doc, edits) in empty_container_case()) {
        prop_assert_eq!(&parse(Format::Jsonc, &text).unwrap(), &doc, "generator bug: {:?}", text);
        for format in [Format::Jsonc, Format::Json] {
            empty_container_roundtrip(format, &text, &doc, &edits)?;
        }
    }

    #[test]
    fn plain_json_never_gets_comments_or_trailing_commas((text, doc, edits) in
        (object(true), any::<bool>(), prop::sample::select(vec!["  ", "\t"])).prop_flat_map(|(doc, crlf, unit)| {
            let st = JStyle { unit, crlf, tc: false, inline: true, comments: false, tight: false, final_newline: true };
            let text = jdoc(&doc, &st, vec![0; 64]);
            prop::collection::vec(edit_for(&doc, true), 1..4)
                .prop_map(move |e| (text.clone(), doc.clone(), e))
        })) {
        check(Format::Json, &text, &doc, &edits)?;
        if let Ok((out, _)) = apply(Format::Json, &text, &edits) {
            prop_assert!(serde_json::from_str::<Value>(&out).is_ok(), "{}", out);
        }
    }

    #[test]
    fn toml_roundtrip((text, doc, edits) in toml_case()) {
        prop_assert_eq!(&parse(Format::Toml, &text).unwrap(), &doc, "generator bug: {:?}", text);
        check(Format::Toml, &text, &doc, &edits)?;
    }

    /// Any Unicode text at all: reading and editing never panic (offsets stay on
    /// character boundaries) in any format.
    #[test]
    fn arbitrary_unicode_never_panics(text in "\\PC{0,50}") {
        for f in [Format::Json, Format::Jsonc, Format::Toml, Format::Yaml, Format::DotEnv] {
            let _ = parse(f, &text);
        }
        let edits = [Edit::Set { pointer: "/é/b".into(), value: json!("ü") }];
        for f in [Format::Json, Format::Jsonc, Format::Toml] {
            if let Ok((out, applied)) = apply(f, &text, &edits) {
                prop_assert!(parse(f, &out).is_ok());
                let _ = revert(f, &out, &applied);
                let _ = drifted(f, &out, &applied);
            }
        }
    }

    /// Whatever the input, the editors either edit it or say why not; they never panic
    /// and never hand back text that does not parse.
    #[test]
    fn arbitrary_text_never_panics(text in "[ -~\n\t{}\\[\\]\",:/*#=a-c0-9]{0,60}") {
        for f in [Format::Json, Format::Jsonc, Format::Toml] {
            let edits = [Edit::Set { pointer: "/a/b".into(), value: json!(1) }];
            if let Ok((out, _)) = apply(f, &text, &edits) {
                prop_assert!(parse(f, &out).is_ok(), "{f:?} produced unparsable text {out:?} from {text:?}");
            }
        }
    }
}

/// The generators must produce edit lists the editors accept often enough, and
/// including every operation, or the properties above would pass vacuously.
#[test]
fn generators_are_not_vacuous() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    for (format, toml) in [(Format::Jsonc, false), (Format::Toml, true)] {
        let (mut ok, mut by_op, total) = (0, [0usize; 3], 300);
        for _ in 0..total {
            let (text, _, edits) = if toml {
                toml_case().new_tree(&mut runner).unwrap().current()
            } else {
                jsonc_case().new_tree(&mut runner).unwrap().current()
            };
            if apply(format, &text, &edits).is_ok() {
                ok += 1;
                for e in &edits {
                    by_op[match e {
                        Edit::Set { .. } => 0,
                        Edit::Merge { .. } => 1,
                        Edit::Upsert { .. } => 2,
                        Edit::Remove { .. } => unreachable!("never generated"),
                    }] += 1;
                }
            }
        }
        assert!(
            ok * 100 >= total * 30,
            "{format:?}: only {ok}/{total} edit lists were accepted"
        );
        assert!(
            by_op.iter().all(|n| *n >= 30),
            "{format:?}: operations seen {by_op:?}"
        );
    }
}
