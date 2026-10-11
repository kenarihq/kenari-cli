#!/usr/bin/env bash
# M4 targets A, Continue: the extension cannot run on this host, so the check is
#  1. the real binary against the fake gateway: `kenari setup continue`, then the block it wrote is
#     loaded the way the extension's core loads local blocks (docs/smoke/spy/continue-block-check.cjs,
#     `packages/config-yaml` built from the v2.0.0-vscode tag) on top of the person's own config.yaml;
#  2. the Continue CLI 1.5.47 (`cn`), which shares the entry format, is pointed at the block file with
#     --config, and a plain `cn -p` reaches the fake gateway with the child key;
#  3. `remove`: the home is byte-identical (docs/smoke/continue.md).
#
# CONFIGYAML is a directory with config-yaml.cjs (esbuild bundle) and node_modules/yaml; CN the directory
# with the `cn` binary (npm install --prefix $P/prefix-continue @continuedev/cli@1.5.47).
set -u
P=${P:?set P to a scratch directory on disk}
REPO=${REPO:-$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)}
CONFIGYAML=${CONFIGYAML:-$P/cfgyaml}
CN=${CN:-$P/prefix-continue/node_modules/.bin}
SCENARIO=${SCENARIO:-existing}
export TMPDIR=$P/tmp; mkdir -p $TMPDIR
T=$(mktemp -d $P/run-continue.XXXXXX)
FAKEGW=$T/fakegw-m4a-continue-$$
cp $REPO/target/debug/kenari-fakegw $FAKEGW
cleanup() { [ -n "${GWPID:-}" ] && kill $GWPID 2>/dev/null; rm -rf $T; }
trap cleanup EXIT
mkdir -p $T/home $T/kenari $T/work
cp -a $REPO/crates/kenari-harnesses/fixtures/canary/continue/$SCENARIO/home/. $T/home/
setsid $FAKEGW --fixture $REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
  --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
GWPID=$!
until grep -q listening $T/gw.out; do sleep 0.1; done
PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
K=$REPO/target/debug/kenari
kenari() { env -i PATH=/usr/local/bin:/usr/bin:/bin HOME=$T/home KENARI_HOME=$T/kenari \
  KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
  HOSTNAME=smokehost NO_COLOR=1 $K "$@"; }
LOGIN=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$LOGIN" | kenari login --api-key
(cd $T/home && find . -type f | sort | xargs sha256sum) > $T/before.sums
echo "== before"; cat $T/before.sums
kenari configure continue --model glm-5-2
echo "== setup continue --yes"
kenari setup continue --yes 2>&1 | grep -v '^       [+-]' | grep -v '^     ' | head -20
BLOCK=$T/home/.continue/models/kenari-cli.yaml
ls -l $BLOCK
echo "== the block's first model (key masked), $(grep -c '^- name' $BLOCK) models in all"
sed 's/kn-[0-9a-f]\{16,\}/kn-<child key>/' $BLOCK | sed -n 1,28p
echo "== the extension's own loader (config-yaml from v2.0.0-vscode) on the person's config.yaml plus the block"
node $REPO/docs/smoke/spy/continue-block-check.cjs $CONFIGYAML/config-yaml.cjs $T/home/.continue/config.yaml $BLOCK | cut -c1-230 | sed -n '1,6p;$p'
echo "== Continue CLI 1.5.47 (cn) with the block as its config: a plain invocation"
(cd $T/work && env -i PATH=$CN:/usr/local/bin:/usr/bin:/bin HOME=$T/home timeout 90 node $CN/cn --config $BLOCK -p "say hi" 2>&1 | tail -3 | cut -c1-200)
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
kenari remove continue 2>&1 | grep -v '^       [+-]'
(cd $T/home && awk '{print $2}' $T/before.sums | xargs sha256sum) > $T/after.sums
if diff $T/before.sums $T/after.sums; then echo "IDENTICAL: sha256 of each of the $(wc -l < $T/before.sums) files that existed before"; fi
echo "files Continue's CLI made: $(cd $T/home && find . -type f | wc -l) in all now, $(wc -l < $T/before.sums) before"
echo "== key-shaped strings left in HOME or kenari's directories (credentials aside)"
grep -rla 'kn-[0-9a-f]\{16,\}' $T/home $T/kenari --exclude=credentials 2>/dev/null || echo none   # -a: binary files (databases) too (M4-23)
