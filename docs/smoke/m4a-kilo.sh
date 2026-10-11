#!/usr/bin/env bash
# M4 targets A, Kilo: after `kenari setup --persist kilo --yes` a plain `kilo run` reaches the
# fake gateway with the child key (docs/smoke/kilo-persistent.md).
#
# P is the throwaway prefix (on disk), KILO the real CLI's directory (npm install --prefix
# $P/prefix-kilo @kilocode/cli@7.8.8). The fake gateway is a copy of kenari-fakegw under a
# unique name. Everything started here is killed by the trap; the scratch is deleted.
set -u
P=${P:?set P to a scratch directory on disk}
REPO=${REPO:-$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)}
KILO=${KILO:-$P/prefix-kilo/node_modules/.bin}
SCENARIO=${SCENARIO:-existing}
export TMPDIR=$P/tmp; mkdir -p $TMPDIR
T=$(mktemp -d $P/run-kilo.XXXXXX)
FAKEGW=$T/fakegw-m4a-kilo-$$
cp $REPO/target/debug/kenari-fakegw $FAKEGW
cleanup() { [ -n "${GWPID:-}" ] && kill $GWPID 2>/dev/null; rm -rf $T; }
trap cleanup EXIT
mkdir -p $T/home $T/kenari $T/work
cp -a $REPO/crates/kenari-harnesses/fixtures/canary/kilo/$SCENARIO/home/. $T/home/
setsid $FAKEGW --fixture $REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
  --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
GWPID=$!
until grep -q listening $T/gw.out; do sleep 0.1; done
PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
K=$REPO/target/debug/kenari
kenari() { env -i PATH=$KILO:/usr/local/bin:/usr/bin:/bin HOME=$T/home KENARI_HOME=$T/kenari \
  KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
  HOSTNAME=smokehost NO_COLOR=1 $K "$@"; }
LOGIN=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$LOGIN" | kenari login --api-key
cp -a $T/home $T/orig
echo "== before"; (cd $T/home && find . -type f | sort | xargs sha256sum) > $T/before.sums; cat $T/before.sums
echo "== setup --persist kilo --yes"
kenari setup --persist kilo --yes
echo "== files"
ls -l $T/home/.local/share/kilo/auth.json
echo "== kilo providers list (plain, no kenari env)"
(cd $T/work && env -i PATH=$KILO:/usr/local/bin:/usr/bin:/bin HOME=$T/home kilo providers list 2>&1 | sed 's/\x1b\[[0-9;]*m//g')
echo "== kilo models kenari (plain)"
(cd $T/work && env -i PATH=$KILO:/usr/local/bin:/usr/bin:/bin HOME=$T/home kilo models kenari 2>&1 | head -8)
echo "== plain kilo run"
(cd $T/work && env -i PATH=$KILO:/usr/local/bin:/usr/bin:/bin HOME=$T/home timeout 90 kilo run -m kenari/glm-5-2 "say hi" 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | tail -5)
echo "== what the gateway recorded"
python3 -I - $T/rec.jsonl <<'PY'
import json, sys
for line in open(sys.argv[1]):
    r = json.loads(line)
    h = dict(r.get("headers", []))
    body = r.get("body_json") or {}
    print(r["method"], r["path"], r["status"], "key_id=%s" % r.get("key_id"), "model=%s" % body.get("model"), "auth=%s" % h.get("authorization", h.get("x-api-key")), "x-kenari-client=%s" % h.get("x-kenari-client"))
PY
echo "== children on the server"
curl -s -H "Authorization: Bearer $LOGIN" http://127.0.0.1:$PORT/v1/account/keys | python3 -I -c 'import json,sys; [print(c["id"], c["label"], c.get("active", c.get("revoked_at") is None)) for c in json.load(sys.stdin).get("data", [])]'
echo "== remove"
kenari remove kilo
# Kilo makes files of its own when it runs (cache, database, logs, .gitignore); the files that
# were there before are the ones to compare.
(cd $T/home && awk '{print $2}' $T/before.sums | xargs sha256sum) > $T/after.sums
if diff $T/before.sums $T/after.sums; then echo "IDENTICAL: sha256 of each of the $(wc -l < $T/before.sums) files that existed before"; else
  echo "DIFFERENT:"; for f in $(awk '{print $2}' $T/before.sums); do cmp -s $T/orig/$f $T/home/$f || { echo "--- $f"; diff $T/orig/$f $T/home/$f; }; done; fi
echo "== key-shaped strings left in HOME or kenari's directories (credentials aside)"
grep -rla 'kn-[0-9a-f]\{16,\}' $T/home $T/kenari --exclude=credentials 2>/dev/null || echo none   # -a: binary files (databases) too (M4-23)
# M4-23: if Kilo's own database holds a copy, say where (table and column) without printing the key.
python3 -I - $T/home/.local/share/kilo/kilo.db <<'PY'
import re, sqlite3, sys
try:
    db = sqlite3.connect("file:%s?mode=ro" % sys.argv[1], uri=True)
except Exception as e:
    print("(no kilo.db to look in:", e, ")"); sys.exit()
for (table,) in db.execute("select name from sqlite_master where type='table'"):
    cols = [c[1] for c in db.execute('pragma table_info("%s")' % table)]
    for col in cols:
        try:
            n = db.execute('select count(*) from "%s" where cast("%s" as text) like ?' % (table, col), ("%kn-%",)).fetchone()[0]
        except Exception:
            continue
        if n:
            print("kilo.db: table %s column %s holds a kn- string in %d row(s)" % (table, col, n))
PY
echo "== a second cycle on what Kilo left (setup, remove) is byte-identical, whatever Kilo itself changed while it ran"
(cd $T/home && find . -type f -not -path './.cache/*' -not -path './.local/share/kilo/log/*' -not -name 'kilo.db*' | sort | xargs sha256sum) > $T/cycle1.sums
kenari setup --persist kilo --yes > /dev/null
kenari remove kilo > /dev/null
(cd $T/home && find . -type f -not -path './.cache/*' -not -path './.local/share/kilo/log/*' -not -name 'kilo.db*' | sort | xargs sha256sum) > $T/cycle2.sums
diff $T/cycle1.sums $T/cycle2.sums && echo "IDENTICAL: $(wc -l < $T/cycle1.sums) files"
