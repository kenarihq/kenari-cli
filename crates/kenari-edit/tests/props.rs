//! Property tests. Random documents (with random styles and comments) and random edit
//! lists, checked against a plain `serde_json::Value` model of what the edits mean and
//! against the contract in the crate docs: idempotency, byte-identical revert, bytes
//! outside the edits preserved, drift detection.

use kenari_edit::{apply, drifted, parse, revert, Applied};
use kenari_plan::{Edit, Format};
use proptest::prelude::*;
use serde_json::{json, Map, Value};

// ---- the model: what the edits mean, on plain JSON ------------------------------------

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

fn index(seg: &str) -> Option<usize> {
    if seg.is_empty()
        || (seg.len() > 1 && seg.starts_with('0'))
        || !seg.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    seg.parse().ok()
}

/// The container at `segs`, creating missing ones as objects.
fn walk_create<'a>(mut cur: &'a mut Value, segs: &[String]) -> Result<&'a mut Value, ()> {
    for seg in segs {
        cur = match cur {
            Value::Object(m) => m
                .entry(seg.clone())
                .or_insert_with(|| Value::Object(Map::new())),
            Value::Array(a) => {
                let i = index(seg).ok_or(())?;
                if i == a.len() {
                    a.push(Value::Object(Map::new()));
                } else if i > a.len() {
                    return Err(());
                }
                &mut a[i]
            }
            _ => return Err(()),
        };
    }
    match cur {
        Value::Object(_) | Value::Array(_) => Ok(cur),
        _ => Err(()),
    }
}

fn put(container: &mut Value, seg: &str, v: Value) -> Result<(), ()> {
    match container {
        Value::Object(m) => {
            m.insert(seg.to_string(), v);
            Ok(())
        }
        Value::Array(a) => {
            let i = index(seg).ok_or(())?;
            match i.cmp(&a.len()) {
                std::cmp::Ordering::Less => a[i] = v,
                std::cmp::Ordering::Equal => a.push(v),
                std::cmp::Ordering::Greater => return Err(()),
            }
            Ok(())
        }
        _ => Err(()),
    }
}

fn m_set(doc: &mut Value, segs: &[String], v: Value) -> Result<(), ()> {
    let Some((last, parent)) = segs.split_last() else {
        *doc = v;
        return Ok(());
    };
    let c = walk_create(doc, parent)?;
    put(c, last, v)
}

fn child_mut<'a>(c: &'a mut Value, seg: &str) -> Option<&'a mut Value> {
    match c {
        Value::Object(m) => m.get_mut(seg),
        Value::Array(a) => a.get_mut(index(seg)?),
        _ => None,
    }
}

fn find_mut<'a>(doc: &'a mut Value, segs: &[String]) -> Option<&'a mut Value> {
    segs.iter().try_fold(doc, |cur, s| child_mut(cur, s))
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
                        let c = walk_create(doc, parent)?;
                        if child_mut(c, last).is_none() {
                            put(c, last, Value::Object(Map::new()))?;
                        }
                        child_mut(c, last).ok_or(())?
                    }
                };
                let Value::Object(t) = target else {
                    return Err(());
                };
                m_merge_obj(t, obj);
            }
            Edit::Remove { pointer } => {
                let segs = unescape(pointer);
                let Some((last, parent)) = segs.split_last() else {
                    return Err(());
                };
                if let Some(cur) = find_mut(doc, parent) {
                    match cur {
                        Value::Object(m) => {
                            m.shift_remove(last);
                        }
                        Value::Array(a) => {
                            if let Some(i) = index(last).filter(|i| *i < a.len()) {
                                a.remove(i);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Edit::Upsert {
                pointer,
                key,
                value,
            } => {
                let id = value.get(*key).cloned().ok_or(())?;
                let segs = unescape(pointer);
                let new_array = Value::Array(vec![value.clone()]);
                match segs.split_last() {
                    None => {
                        let Value::Array(a) = &mut *doc else {
                            return Err(());
                        };
                        upsert_into(a, key, &id, value);
                    }
                    Some((last, parent)) => {
                        let c = walk_create(doc, parent)?;
                        match child_mut(c, last) {
                            Some(Value::Array(a)) => upsert_into(a, key, &id, value),
                            Some(_) => return Err(()),
                            None => put(c, last, new_array)?,
                        }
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

fn edit_for(doc: &Value, allow_null: bool, allow_remove: bool) -> BoxedStrategy<Edit> {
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
    if allow_remove {
        let remove = pointer_for(doc).prop_map(|pointer| Edit::Remove { pointer });
        prop_oneof![4 => set, 3 => merge, 2 => upsert, 2 => remove].boxed()
    } else {
        prop_oneof![4 => set, 3 => merge, 2 => upsert].boxed()
    }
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
            if st.inline && scalars(m.values()) && f.next() % 2 == 0 {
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
                if st.comments && f.next() % 5 == 0 {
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
            if st.inline && scalars(a.iter()) && f.next() % 2 == 0 {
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
                if st.comments && f.next() % 5 == 0 {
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
    if st.comments && f.next() % 3 == 0 {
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
        let is_table = v.is_object() && f.next() % 3 != 0;
        let is_aot = v
            .as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_object));
        if is_table || is_aot {
            tables.push((k, v));
            continue;
        }
        if st.comments && f.next() % 4 == 0 {
            out.push_str(&format!("# about key{eol}"));
        }
        out.push_str(&format!("{}{eq}{}", tkey(k), tinline(v)));
        if st.comments && f.next() % 4 == 0 {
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
                if st.comments && f.next() % 3 == 0 {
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

fn check(format: Format, text: &str, doc: &Value, edits: &[Edit]) -> Result<(), TestCaseError> {
    let mut want = doc.clone();
    let expected = model(&mut want, edits);
    let got = apply(format, text, edits);
    let (out, applied) = match (expected, got) {
        (Err(()), Err(_)) => return Ok(()),
        (Ok(()), Ok(r)) => r,
        // The one thing the model allows and TOML cannot spell: a non-table inside an
        // array of tables (`[[x]]`).
        (Ok(()), Err(e))
            if e.to_string()
                .contains("array of tables can only hold tables") =>
        {
            return Ok(())
        }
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

    // 1. The result means what the edits say.
    let parsed = parse(format, &out).map_err(|e| TestCaseError::fail(format!("{e}\n{}", ctx())))?;
    prop_assert_eq!(&parsed, &want, "{}", ctx());

    let has_remove = edits.iter().any(|e| matches!(e, Edit::Remove { .. }));

    // 2. Idempotent: the same edits on the output change nothing. Edit lists that
    //    contradict themselves (a merge into /a, then /a set to a string) cannot be
    //    replayed on their own result, so only lists whose replay the model accepts
    //    and leaves unchanged are held to this. Removals are excluded: remove-then-set
    //    moves a key on every replay.
    // Stable means every single edit already holds in the result: a later edit that
    // rewrites what an earlier one set up (set /a {} then merge into it) would redo
    // that work on every replay.
    let mut replay = want.clone();
    let stable = edits.iter().all(|e| {
        let before = replay.clone();
        model(&mut replay, std::slice::from_ref(e)).is_ok() && replay == before
    });
    if !has_remove && stable {
        match apply(format, &out, edits) {
            Ok((again, _)) => prop_assert_eq!(&again, &out, "not idempotent\n{}", ctx()),
            Err(e)
                if e.to_string()
                    .contains("array of tables can only hold tables") => {}
            Err(e) => return Err(TestCaseError::fail(format!("re-apply: {e}\n{}", ctx()))),
        }
    }

    // 3. Revert: byte-identical, except that a removed key returns at the end of its
    //    object, so with removals compare values.
    let back = revert(format, &out, &applied)
        .map_err(|e| TestCaseError::fail(format!("revert: {e}\n{}", ctx())))?;
    if has_remove {
        prop_assert_eq!(
            &parse(format, &back).unwrap(),
            doc,
            "revert changed meaning\n{}",
            ctx()
        );
    } else if format == Format::Toml && applied.changes.iter().any(changes_table_kind) {
        // Turning a `key = value` into a `[table]` (or back) rewrites the key's own
        // spacing, which cannot be restored from the value alone.
        prop_assert_eq!(
            &parse(format, &back).unwrap(),
            doc,
            "revert changed meaning\n{}",
            ctx()
        );
    } else {
        prop_assert_eq!(&back, text, "revert not byte-identical\n{}", ctx());
    }

    // 4. Nothing the user wrote is lost: comments survive unless they sat inside a
    //    value the edits replaced or removed; and with additions only, every input
    //    byte is still there, in order.
    // (A removal also takes the comment trailing the removed line.)
    if format != Format::Toml && !has_remove {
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

    // 5. Drift: none right after applying; a user edit to a value we wrote shows up,
    //    one elsewhere does not.
    let d = drifted(format, &out, &applied).unwrap();
    prop_assert!(d.is_empty(), "false drift {d:?}\n{}", ctx());
    drift_probe(format, &out, &applied)?;
    Ok(())
}

fn table_like(v: &Value) -> bool {
    v.is_object()
        || v.as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_object))
}

fn shape(v: &Value) -> u8 {
    match v {
        Value::Object(_) => 1,
        Value::Array(_) => 2,
        _ => 0,
    }
}

/// TOML restores a replaced table from its value, so comments and spacing inside it
/// do not come back (JSON restores the exact text), and turning a `key = value` into a
/// `[table]` or back rewrites the key's own spacing.
fn changes_table_kind(c: &kenari_edit::Change) -> bool {
    c.previous.as_ref().is_some_and(|p| {
        let containers = shape(p) != 0 || shape(&c.written) != 0;
        table_like(p)
            || (containers && shape(p) != shape(&c.written))
            || table_like(p) != table_like(&c.written)
    })
}

fn drift_probe(format: Format, out: &str, applied: &Applied) -> Result<(), TestCaseError> {
    // An unrelated user key does not count as drift.
    let unrelated = [Edit::Set {
        pointer: "/zz_user".into(),
        value: json!("mine"),
    }];
    if let Ok((edited, _)) = apply(format, out, &unrelated) {
        let d = drifted(format, &edited, applied).unwrap();
        prop_assert!(d.is_empty(), "unrelated key reported as drift {d:?}");
    }
    // Overwrite a scalar leaf we wrote: it must be reported.
    let related = |a: &str, b: &str| {
        a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
    };
    for (i, ch) in applied.changes.iter().enumerate() {
        let untouched_later = applied.changes[i + 1..]
            .iter()
            .all(|c| !related(&c.pointer, &ch.pointer));
        let scalar = !ch.written.is_object() && !ch.written.is_array() && ch.written != Value::Null;
        let indexed = ch.pointer.split('/').skip(1).any(|s| index(s).is_some());
        if !(untouched_later && scalar && ch.previous.is_none() && !indexed) {
            continue;
        }
        let tamper = [Edit::Set {
            pointer: ch.pointer.clone(),
            value: json!("tampered by the user"),
        }];
        let Ok((edited, _)) = apply(format, out, &tamper) else {
            continue;
        };
        let d = drifted(format, &edited, applied).unwrap();
        prop_assert!(
            d.iter()
                .any(|x| x.pointer == ch.pointer
                    || ch.pointer.starts_with(&format!("{}/", x.pointer))),
            "tampering with {} not detected\n{edited:?}",
            ch.pointer
        );
        break;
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

fn jsonc_case(allow_remove: bool) -> impl Strategy<Value = (String, Value, Vec<Edit>)> {
    (
        object(true),
        jstyle(),
        prop::collection::vec(any::<u8>(), 64),
    )
        .prop_flat_map(move |(doc, st, flags)| {
            let text = jdoc(&doc, &st, flags);
            let edits = prop::collection::vec(edit_for(&doc, true, allow_remove), 1..4);
            edits.prop_map(move |e| (text.clone(), doc.clone(), e))
        })
}

fn toml_case(allow_remove: bool) -> impl Strategy<Value = (String, Value, Vec<Edit>)> {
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
                let edits = prop::collection::vec(edit_for(&doc, false, allow_remove), 1..4);
                edits.prop_map(move |e| (text.clone(), doc.clone(), e))
            },
        )
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn jsonc_additions_roundtrip((text, doc, edits) in jsonc_case(false)) {
        prop_assert_eq!(&parse(Format::Jsonc, &text).unwrap(), &doc, "generator bug: {:?}", text);
        check(Format::Jsonc, &text, &doc, &edits)?;
    }

    #[test]
    fn jsonc_with_removals((text, doc, edits) in jsonc_case(true)) {
        check(Format::Jsonc, &text, &doc, &edits)?;
    }

    #[test]
    fn plain_json_never_gets_comments_or_trailing_commas((text, doc, edits) in
        (object(true), any::<bool>(), prop::sample::select(vec!["  ", "\t"])).prop_flat_map(|(doc, crlf, unit)| {
            let st = JStyle { unit, crlf, tc: false, inline: true, comments: false, tight: false, final_newline: true };
            let text = jdoc(&doc, &st, vec![0; 64]);
            prop::collection::vec(edit_for(&doc, true, false), 1..4)
                .prop_map(move |e| (text.clone(), doc.clone(), e))
        })) {
        check(Format::Json, &text, &doc, &edits)?;
        if let Ok((out, _)) = apply(Format::Json, &text, &edits) {
            prop_assert!(serde_json::from_str::<Value>(&out).is_ok(), "{}", out);
        }
    }

    #[test]
    fn toml_additions_roundtrip((text, doc, edits) in toml_case(false)) {
        prop_assert_eq!(&parse(Format::Toml, &text).unwrap(), &doc, "generator bug: {:?}", text);
        check(Format::Toml, &text, &doc, &edits)?;
    }

    #[test]
    fn toml_with_removals((text, doc, edits) in toml_case(true)) {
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
        let (mut ok, mut by_op, total) = (0, [0usize; 4], 300);
        for _ in 0..total {
            let (text, _, edits) = if toml {
                toml_case(true).new_tree(&mut runner).unwrap().current()
            } else {
                jsonc_case(true).new_tree(&mut runner).unwrap().current()
            };
            if apply(format, &text, &edits).is_ok() {
                ok += 1;
                for e in &edits {
                    by_op[match e {
                        Edit::Set { .. } => 0,
                        Edit::Merge { .. } => 1,
                        Edit::Remove { .. } => 2,
                        Edit::Upsert { .. } => 3,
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
