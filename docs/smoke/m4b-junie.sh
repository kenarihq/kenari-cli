#!/bin/bash
# Junie CLI smoke (docs/smoke/junie.md): setup --persist, a plain `junie`, sync, remove.
#   SMOKE=/root/wt/m4-tb-smoke KBIN=... GWBIN=... FIXTURE=... JUNIE_DATA=<where Junie is installed> \
#     bash docs/smoke/m4b-junie.sh
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/m4b-lib.sh"
: "${JUNIE_DATA:?the directory install.sh made, e.g. \$HOME/.local/share/junie}"
ROOT=$(cd "$HERE/../.." && pwd)
SM_HOME=$SMOKE/h-junie; SM_PORT=33422
rm -rf "$SM_HOME"; mkdir -p "$SM_HOME" "$SM_HOME/proj"
cp -a "$ROOT/crates/kenari-harnesses/fixtures/canary/junie/existing/home/." "$SM_HOME/"   # the canary's own providers
# Junie is a JVM program: it takes ~/.junie from the account database, not from $HOME.
SM_ENV="JUNIE_HOME=$SM_HOME/.junie JUNIE_DATA=$JUNIE_DATA"
SM_PATH="$JUNIE_DATA/../../bin:/usr/local/bin:/usr/bin:/bin"
# The shim install.sh wrote; it runs $JUNIE_DATA/current/bin/junie.
mkdir -p "$SM_HOME/bin"; cp "$JUNIE_DATA/../../bin/junie" "$SM_HOME/bin/junie"; SM_PATH="$SM_HOME/bin:/usr/local/bin:/usr/bin:/bin"
# What Junie writes by itself while it runs is not kenari's to restore.
SM_SKIP='^\./\.junie/(logs|sessions|misc|versions)/|^\./\.junie/(history\.jsonl|settings\.json)$|^\./\.kenari-home/|^\./proj/|^\./bin/'

gw_start gw 33422 || exit 1
trap 'gw_stop gw' EXIT
echo "## before"; tree "$SM_HOME" >"$SMOKE/run/junie.before"; cat "$SMOKE/run/junie.before"
echo "## login (the fake gateway takes any unknown kn- key as a browser login key)"
# The kn-1091a... key below is not a secret: it is the login the fake gateway accepts (to it any kn- string is a login key), and it exists nowhere else.
printf 'kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911\n' | k login --api-key
echo "## setup --persist junie --yes"; k setup junie --persist --yes 2>&1 | grep -v -E "^  created |Your key is stored|^    " | cut -c1-160
echo "## a plain junie, one model per wire"
for m in glm-5-2 claude-sonnet-5 gpt-5-4-mini; do
  (cd "$SM_HOME/proj" && env -i PATH="$SM_PATH" HOME="$SM_HOME" JUNIE_HOME="$SM_HOME/.junie" JUNIE_DATA="$JUNIE_DATA" \
    timeout 120 junie --skip-update-check --model "custom:kenari-$m" "say hi" >/dev/null 2>&1)
  last_requests gw 1
done
echo "## M4-23: every file under HOME that holds a key while the setup is in place, after three Junie runs (logs and sessions too; -a reads binary files)"
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null | sed "s#$SM_HOME/##" | sed 's#kenari-[a-z0-9.:-]*\.json#kenari-<model>.json#' | sort | uniq -c
echo "## the server's view of the child"
curl -s -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" "http://127.0.0.1:$SM_PORT/v1/account/keys" | python3 -I -c "import json,sys; [print(c['id'], c['label'], 'active' if c.get('active', True) else 'revoked') for c in json.load(sys.stdin)['data']]"
echo "## doctor junie"; k doctor junie
echo "## sync after the catalog shrinks to the rich fixture"
gw_stop gw; gw_start gw 33422 "$ROOT/crates/kenari-core/fixtures/catalog/rich.json" || exit 1
# A restarted fake gateway has forgotten the child key, so sync mints a new one, exactly as it
# does after a revoke. The fake numbers keys from 1 again, so mint a dummy first to keep the
# new child's id different from the forgotten one.
curl -s -X POST -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" \
  -H 'content-type: application/json' -d '{"tool":"dummy","host":"smokehost"}' "http://127.0.0.1:$SM_PORT/v1/account/keys" >/dev/null
k sync junie 2>&1 | cut -c1-200 | tail -8
ls "$SM_HOME/.junie/models"
echo "## remove junie"; k remove junie 2>&1 | tail -3
echo "## after: byte for byte"; tree "$SM_HOME" >"$SMOKE/run/junie.after"; diff "$SMOKE/run/junie.before" "$SMOKE/run/junie.after" && echo IDENTICAL
echo "## any kn- key left in HOME outside kenari's own directory"
# M4-23: logs and sessions included, binary files included (-a)
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null | sed "s#$SM_HOME/##" | head; echo "(end of list)"

echo; echo "## the variable placement: decline the plain-text copy on a terminal"
script -qec "env -i PATH='$SM_PATH' HOME='$SM_HOME' TMPDIR='$SMOKE/tmp' JUNIE_HOME='$SM_HOME/.junie' JUNIE_DATA='$JUNIE_DATA' KENARI_HOME='$SM_HOME/.kenari-home' KENARI_CREDENTIAL_STORE=file KENARI_ALLOW_HTTP=1 KENARI_BASE_URL=http://127.0.0.1:$SM_PORT HOSTNAME=smokehost NO_COLOR=1 '$KBIN' setup junie --persist" /dev/null <<<$'n\ny\ny\n' 2>&1 |
  grep -E "reads its key|setup finished" | cut -c1-200
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home | sed "s#$SM_HOME/##"; echo "(no file holds a key)"
grep -o '"apiKey": "[^"]*"' "$SM_HOME/.junie/models/kenari-claude-fable-5.json"
KEYV=$(k env --harness junie | sed -n "s/^export KENARI_JUNIE_KEY='\(.*\)'\$/\1/p")
echo "## kenari env --harness junie prints the export of the child key: ${KEYV:0:6}... (${#KEYV} characters)"
echo "## junie with the variable set"
(cd "$SM_HOME/proj" && env -i PATH="$SM_PATH" HOME="$SM_HOME" JUNIE_HOME="$SM_HOME/.junie" JUNIE_DATA="$JUNIE_DATA" KENARI_JUNIE_KEY="$KEYV" \
  timeout 120 junie --skip-update-check --model custom:kenari-claude-fable-5 "say hi" >/dev/null 2>&1)
last_requests gw 1
echo "## junie without it: only that profile fails to load"
(cd "$SM_HOME/proj" && env -i PATH="$SM_PATH" HOME="$SM_HOME" JUNIE_HOME="$SM_HOME/.junie" JUNIE_DATA="$JUNIE_DATA" \
  timeout 120 junie --skip-update-check --model custom:kenari-claude-fable-5 "say hi" 2>&1 | grep -o "Failed to load custom model profile.*" | cut -c1-230)
echo "## remove"; k remove junie 2>&1 | tail -2
tree "$SM_HOME" >"$SMOKE/run/junie.after2"; diff "$SMOKE/run/junie.before" "$SMOKE/run/junie.after2" && echo IDENTICAL
