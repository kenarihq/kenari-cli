#!/usr/bin/env bash
# M4 targets A, Cline for VS Code: after `kenari setup cline-vscode --yes`, a plain `cline`
# (the CLI shares providers.json with the extension) reaches the fake gateway with the child key
# (docs/smoke/cline-vscode.md).
#
# CLINE is a directory holding a `cline` wrapper: npm links no bin for a prefix install of the
# package, so it is `exec node $P/prefix-cline/node_modules/cline/bin/cline "$@"`.
set -u
P=${P:?set P to a scratch directory on disk}
REPO=${REPO:-$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)}
CLINE=${CLINE:-$P/wrapper-cline}
SCENARIO=${SCENARIO:-existing}
export TMPDIR=$P/tmp; mkdir -p $TMPDIR
T=$(mktemp -d $P/run-cline.XXXXXX)
FAKEGW=$T/fakegw-m4a-cline-$$
cp $REPO/target/debug/kenari-fakegw $FAKEGW
HUBPORT=$((20000 + RANDOM % 20000))
cleanup() {
  [ -n "${GWPID:-}" ] && kill $GWPID 2>/dev/null
  pkill -f "cline-hub-daemon.*$HUBPORT" 2>/dev/null
  pkill -f -- "--port $HUBPORT" 2>/dev/null
  rm -rf $T
}
trap cleanup EXIT
mkdir -p $T/home $T/kenari $T/work
cp -a $REPO/crates/kenari-harnesses/fixtures/canary/cline-vscode/$SCENARIO/home/. $T/home/
setsid $FAKEGW --fixture $REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
  --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
GWPID=$!
until grep -q listening $T/gw.out; do sleep 0.1; done
PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
K=$REPO/target/debug/kenari
BASEENV="PATH=$CLINE:/usr/local/bin:/usr/bin:/bin HOME=$T/home"
kenari() { env -i $BASEENV KENARI_HOME=$T/kenari KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 \
  KENARI_CREDENTIAL_STORE=file HOSTNAME=smokehost NO_COLOR=1 $K "$@"; }
plain_cline() { (cd $T/work && env -i $BASEENV CLINE_HUB_PORT=$HUBPORT "$@" timeout 120 cline --json "say hi" 2>&1); }
LOGIN=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$LOGIN" | kenari login --api-key
cp -a $T/home $T/orig
echo "== before"; (cd $T/home && find . -type f | sort | xargs sha256sum) > $T/before.sums; cat $T/before.sums
echo "== setup cline-vscode --yes"
kenari setup cline-vscode --yes 2>&1 | grep -v '^       [+-]'
echo "== providers.json (key masked)"
sed 's/kn-[0-9a-f]\{16,\}/kn-<child key>/' $T/home/.cline/data/settings/providers.json
ls -l $T/home/.cline/data/settings/providers.json
echo "== plain cline --json 'say hi' (local session backend: no hub)"
plain_cline CLINE_SESSION_BACKEND_MODE=local | tail -3
echo "== plain cline --json 'say hi' (default: a hub is started on port $HUBPORT)"
plain_cline | tail -3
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
pkill -f -- "--port $HUBPORT" 2>/dev/null; sleep 1
echo "== remove (the CLI re-stamped updatedAt in the entry while it ran: volatile since M4-1, so remove goes through)"
kenari remove cline-vscode 2>&1 | head -12
echo "== remove --force (a backup is kept)"
kenari remove cline-vscode --force
(cd $T/home && awk '{print $2}' $T/before.sums | xargs sha256sum) > $T/after.sums
if diff $T/before.sums $T/after.sums; then echo "IDENTICAL: sha256 of each of the $(wc -l < $T/before.sums) files that existed before"; else
  echo "DIFFERENT:"; for f in $(awk '{print $2}' $T/before.sums); do cmp -s $T/orig/$f $T/home/$f || { echo "--- $f"; diff $T/orig/$f $T/home/$f; }; done; fi
echo "== key-shaped strings left in HOME or kenari's directories (credentials aside)"
grep -rla 'kn-[0-9a-f]\{16,\}' $T/home $T/kenari --exclude=credentials 2>/dev/null || echo none   # -a: binary files (databases) too (M4-23)
echo "== hubs left running on $HUBPORT"; pgrep -f -- "--port $HUBPORT" | wc -l
echo "== a second cycle with no Cline run in between: setup, remove, no --force needed"
(cd $T/home && find . -type f -not -path './.cline/data/settings/*.bak*' | sort | xargs sha256sum) > $T/cycle1.sums
kenari setup cline-vscode --yes > /dev/null 2>&1
kenari remove cline-vscode > /dev/null 2>&1
(cd $T/home && find . -type f -not -path './.cline/data/settings/*.bak*' | sort | xargs sha256sum) > $T/cycle2.sums
diff $T/cycle1.sums $T/cycle2.sums && echo "IDENTICAL: $(wc -l < $T/cycle1.sums) files"
