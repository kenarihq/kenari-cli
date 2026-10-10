#!/bin/bash
# Goose desktop provider smoke (docs/smoke/goose-desktop.md): setup --persist, the CLI reading
# the same provider files on every wire, sync, remove.
#   SMOKE=... KBIN=... GWBIN=... FIXTURE=... GOOSE=<path of the goose CLI> bash docs/smoke/m4b-goose.sh
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/m4b-lib.sh"
: "${GOOSE:?the goose CLI binary (release tarball goose-x86_64-unknown-linux-musl)}"
ROOT=$(cd "$HERE/../.." && pwd)
SM_HOME=$SMOKE/h-goose; SM_PORT=33432
rm -rf "$SM_HOME"; mkdir -p "$SM_HOME/work" "$SMOKE/bin-goose"
cp -a "$ROOT/crates/kenari-harnesses/fixtures/canary/goose/existing/home/." "$SM_HOME/"   # the canary's own provider, config and secrets
ln -sf "$GOOSE" "$SMOKE/bin-goose/goose"
SM_PATH="$SMOKE/bin-goose:/usr/local/bin:/usr/bin:/bin"
# What Goose writes by itself while it runs (sessions, logs) is not kenari's to restore.
SM_SKIP='^\./\.local/|^\./\.kenari-home/|^\./work/'

gw_start gw $SM_PORT || exit 1
trap 'gw_stop gw' EXIT
echo "## before"; tree "$SM_HOME" >"$SMOKE/run/goose.before"; cat "$SMOKE/run/goose.before"
# The kn-1091a... key below is not a secret: it is the login the fake gateway accepts (to it any kn- string is a login key), and it exists nowhere else.
printf 'kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911\n' | k login --api-key >/dev/null
echo "## harnesses"; k harnesses 2>&1 | grep -E "^goose|^ID"
echo "## setup --persist goose --yes"
k setup goose --persist --yes 2>&1 | grep -v -E "^    |^  created" | cut -c1-170
ls -l "$SM_HOME/.config/goose/custom_providers/"
echo "## the CLI reads the same files: one run per wire"
run_goose() {   # provider model
  (cd "$SM_HOME/work" && env -i PATH="$SM_PATH" HOME="$SM_HOME" TMPDIR="$SMOKE/tmp" GOOSE_PROVIDER=$1 GOOSE_MODEL=$2 \
    timeout 120 goose run -t "say hi" --no-session --no-profile 2>&1 | tail -1)
  last_requests gw 1
}
run_goose kenari glm-5-2
run_goose kenari-responses gpt-5-4-mini
run_goose kenari-messages claude-sonnet-5
echo "## M4-23: every file under HOME that holds the key while the setup is in place, after three Goose runs (logs, data, state; -a reads binary files too)"
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null | sed "s#$SM_HOME/##"
echo "## the server's view of the child"
curl -s -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" "http://127.0.0.1:$SM_PORT/v1/account/keys" | python3 -I -c "import json,sys; [print(c['id'], c['label'], 'active' if c.get('active', True) else 'revoked') for c in json.load(sys.stdin)['data']]"
echo "## doctor goose"; k doctor goose 2>&1 | grep -E "goose|failed"
echo "## the user's own secrets and provider were not touched"
diff <(tree "$SM_HOME" | grep -E "secrets.yaml|custom_ollama|config.yaml") <(grep -E "secrets.yaml|custom_ollama|config.yaml" "$SMOKE/run/goose.before") && echo SAME
echo "## sync after the catalog shrinks to the rich fixture"
gw_stop gw; gw_start gw $SM_PORT "$ROOT/crates/kenari-core/fixtures/catalog/rich.json" || exit 1
curl -s -X POST -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" -H 'content-type: application/json' \
  -d '{"tool":"dummy","host":"smokehost"}' "http://127.0.0.1:$SM_PORT/v1/account/keys" >/dev/null
k sync goose 2>&1 | grep -v -E "^    " | cut -c1-170 | tail -6
ls "$SM_HOME/.config/goose/custom_providers/"
echo "## remove goose"; k remove goose 2>&1 | tail -3
echo "## after: byte for byte"; tree "$SM_HOME" >"$SMOKE/run/goose.after"; diff "$SMOKE/run/goose.before" "$SMOKE/run/goose.after" && echo IDENTICAL
echo "## any kn- key left in HOME outside kenari's own directory"
# M4-23: every file under HOME that Goose may write (logs, data, state, sessions), binary ones included (-a)
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null | sed "s#$SM_HOME/##" | head; echo "(end of list)"

echo; echo "## the paste placement: decline the plain-text copy on a terminal; the key is shown once"
OUT=$(script -qec "env -i PATH='$SM_PATH' HOME='$SM_HOME' TMPDIR='$SMOKE/tmp' KENARI_HOME='$SM_HOME/.kenari-home' KENARI_CREDENTIAL_STORE=file KENARI_ALLOW_HTTP=1 KENARI_BASE_URL=http://127.0.0.1:$SM_PORT HOSTNAME=smokehost NO_COLOR=1 '$KBIN' setup goose --persist" /dev/null <<<$'n\ny\ny\n' 2>&1)
echo "$OUT" | sed -E 's/kn-[0-9a-f]{40,}/kn-<THE-NEW-KEY>/' | grep -E "Paste|paste|setup finished" | cut -c1-230 | head -5
PASTED=$(echo "$OUT" | grep -o -E 'kn-[0-9a-f]{40,}' | head -1)
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home | sed "s#$SM_HOME/##"; echo "(no file holds a key)"
python3 -I -c "import json; v=json.load(open('$SM_HOME/.config/goose/custom_providers/kenari-messages.json')); print({k: v[k] for k in ('api_key_env','requires_auth')}, 'headers' in v)"
echo "## the secret the person pastes into the desktop app is, for the CLI, the variable (or the keyring); a run with it set"
(cd "$SM_HOME/work" && env -i PATH="$SM_PATH" HOME="$SM_HOME" TMPDIR="$SMOKE/tmp" KENARI_GOOSE_KEY="$PASTED" GOOSE_PROVIDER=kenari-messages GOOSE_MODEL=claude-fable-5 \
  timeout 120 goose run -t "say hi" --no-session --no-profile 2>&1 | tail -1)
last_requests gw 1
echo "## the same run with no secret set: Goose asks for the keyring"
(cd "$SM_HOME/work" && env -i PATH="$SM_PATH" HOME="$SM_HOME" TMPDIR="$SMOKE/tmp" GOOSE_PROVIDER=kenari-messages GOOSE_MODEL=claude-fable-5 \
  timeout 120 goose run -t "say hi" --no-session --no-profile 2>&1 | grep -i -E "keyring|secret|environment" | head -2)
echo "## remove"; k remove goose 2>&1 | tail -2
tree "$SM_HOME" >"$SMOKE/run/goose.after2"; diff "$SMOKE/run/goose.before" "$SMOKE/run/goose.after2" && echo IDENTICAL
