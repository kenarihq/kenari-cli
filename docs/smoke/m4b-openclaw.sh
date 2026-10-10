#!/bin/bash
# OpenClaw smoke (docs/smoke/openclaw.md): setup --persist, a plain `openclaw agent --local`
# on two wires, sync, remove.
#   SMOKE=... KBIN=... GWBIN=... FIXTURE=... OPENCLAW=<node_modules/.bin/openclaw> NODE_BIN=<dir of node 24> \
#     bash docs/smoke/m4b-openclaw.sh
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/m4b-lib.sh"
: "${OPENCLAW:?the openclaw launcher (npm install openclaw)}" "${NODE_BIN:?directory holding node >= 24.16}"
ROOT=$(cd "$HERE/../.." && pwd)
SM_HOME=$SMOKE/h-openclaw; SM_PORT=33442
rm -rf "$SM_HOME"; mkdir -p "$SM_HOME" "$SMOKE/bin-openclaw"
cp -a "$ROOT/crates/kenari-harnesses/fixtures/canary/${SCENARIO:-existing}/home/." "$SM_HOME/" 2>/dev/null ||
  cp -a "$ROOT/crates/kenari-harnesses/fixtures/canary/openclaw/${SCENARIO:-existing}/home/." "$SM_HOME/"
ln -sf "$OPENCLAW" "$SMOKE/bin-openclaw/openclaw"
SM_PATH="$SMOKE/bin-openclaw:$NODE_BIN:/usr/local/bin:/usr/bin:/bin"
# What OpenClaw writes by itself while it runs is not kenari's to restore.
SM_SKIP='^\./\.openclaw/(agents|state|tmp|plugin-skills|logs|config-journal-fingerprint\.key)(/|$)|^\./\.openclaw/workspace/|^\./\.kenari-home/'

gw_start gw $SM_PORT || exit 1
trap 'gw_stop gw' EXIT
echo "## before"; tree "$SM_HOME" >"$SMOKE/run/openclaw.before"; cat "$SMOKE/run/openclaw.before"
# The kn-1091a... key below is not a secret: it is the login the fake gateway accepts (to it any kn- string is a login key), and it exists nowhere else.
printf 'kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911\n' | k login --api-key >/dev/null
echo "## harnesses"; k harnesses 2>&1 | grep -E "^openclaw|^ID"
echo "## setup --persist openclaw --yes"
k setup openclaw --persist --yes 2>&1 | grep -v -E "^    |^  created" | cut -c1-400
if [ "${PIPESTATUS[0]}" != 0 ]; then
  echo "## setup was refused; the tree is what it was"
  tree "$SM_HOME" >"$SMOKE/run/openclaw.after"; diff "$SMOKE/run/openclaw.before" "$SMOKE/run/openclaw.after" && echo IDENTICAL
  exit 0
fi
ls -l "$SM_HOME/.openclaw/"
echo "## the user's file now (the include lines only)"; grep -n -B1 -A1 'include' "$SM_HOME/.openclaw/openclaw.json"
echo "## a plain openclaw, one model per wire"
run_oc() {   # model
  (cd "$SM_HOME" && env -i PATH="$SM_PATH" HOME="$SM_HOME" TMPDIR="$SMOKE/tmp" \
    timeout 180 openclaw agent --local --agent main -m "say hi" --model "kenari/$1" 2>&1 | grep -E "hello from|rror" | head -2)
  last_requests gw 1
}
run_oc glm-5-2
run_oc claude-sonnet-5
echo "## openclaw's own view of the models"
(cd "$SM_HOME" && env -i PATH="$SM_PATH" HOME="$SM_HOME" openclaw models list --provider kenari 2>&1 | head -4)
echo "## the server's view of the child"
curl -s -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" "http://127.0.0.1:$SM_PORT/v1/account/keys" | python3 -I -c "import json,sys; [print(c['id'], c['label'], 'active' if c.get('active', True) else 'revoked') for c in json.load(sys.stdin)['data']]"
echo "## doctor openclaw"; k doctor openclaw 2>&1 | grep -E "openclaw|failed"
echo "## the key is in the provider files only"
grep -rl "kn-" "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null | sed "s#$SM_HOME/##"
echo "## sync after the catalog shrinks to the rich fixture"
gw_stop gw; gw_start gw $SM_PORT "$ROOT/crates/kenari-core/fixtures/catalog/rich.json" || exit 1
curl -s -X POST -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" -H 'content-type: application/json' \
  -d '{"tool":"dummy","host":"smokehost"}' "http://127.0.0.1:$SM_PORT/v1/account/keys" >/dev/null
k sync openclaw 2>&1 | grep -v -E "^    " | cut -c1-170 | tail -6
ls "$SM_HOME/.openclaw/" | grep kenari; grep -c include "$SM_HOME/.openclaw/openclaw.json"
echo "## remove openclaw"; k remove openclaw 2>&1 | tail -3
echo "## after: byte for byte"; tree "$SM_HOME" >"$SMOKE/run/openclaw.after"; diff "$SMOKE/run/openclaw.before" "$SMOKE/run/openclaw.after" && echo IDENTICAL
echo "## any kn- key left in HOME outside kenari's own directory"
grep -rl "kn-" "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null | head; echo "(end of list)"

echo; echo "## the variable placement: decline the plain-text copy on a terminal"
script -qec "env -i PATH='$SM_PATH' HOME='$SM_HOME' TMPDIR='$SMOKE/tmp' KENARI_HOME='$SM_HOME/.kenari-home' KENARI_CREDENTIAL_STORE=file KENARI_ALLOW_HTTP=1 KENARI_BASE_URL=http://127.0.0.1:$SM_PORT HOSTNAME=smokehost NO_COLOR=1 '$KBIN' setup openclaw --persist" /dev/null <<<$'n\ny\ny\n' 2>&1 |
  grep -E "reads its key|setup finished" | cut -c1-200
grep -rl "kn-" "$SM_HOME" --exclude-dir=.kenari-home --exclude-dir=agents --exclude-dir=state; echo "(no file holds a key)"
grep -o '"apiKey": "[^"]*"' "$SM_HOME/.openclaw/kenari-provider.json"
KEYV=$(k env --harness openclaw | sed -n "s/^export KENARI_OPENCLAW_KEY='\(.*\)'\$/\1/p")
echo "## openclaw with the variable in its environment"
(cd "$SM_HOME" && env -i PATH="$SM_PATH" HOME="$SM_HOME" TMPDIR="$SMOKE/tmp" KENARI_OPENCLAW_KEY="$KEYV" \
  timeout 180 openclaw agent --local --agent main -m "say hi" --model "kenari/claude-fable-5" 2>&1 | grep -E "hello from|rror" | head -2)
last_requests gw 1
echo "## ... and with the variable in ~/.openclaw/.env instead (what a gateway service reads)"
printf 'KENARI_OPENCLAW_KEY=%s\n' "$KEYV" >>"$SM_HOME/.openclaw/.env"
(cd "$SM_HOME" && env -i PATH="$SM_PATH" HOME="$SM_HOME" TMPDIR="$SMOKE/tmp" \
  timeout 180 openclaw agent --local --agent main -m "say hi" --model "kenari/claude-fable-5" 2>&1 | grep -E "hello from|rror" | head -2)
last_requests gw 1
cp "$ROOT/crates/kenari-harnesses/fixtures/canary/openclaw/${SCENARIO:-existing}/home/.openclaw/.env" "$SM_HOME/.openclaw/.env" 2>/dev/null || rm -f "$SM_HOME/.openclaw/.env"
echo "## remove"; k remove openclaw 2>&1 | tail -2
tree "$SM_HOME" >"$SMOKE/run/openclaw.after2"; diff "$SMOKE/run/openclaw.before" "$SMOKE/run/openclaw.after2" && echo IDENTICAL
