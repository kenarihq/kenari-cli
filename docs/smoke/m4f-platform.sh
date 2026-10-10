#!/bin/bash
# M4 fix round, platform half (docs/m4-review.md M4-8 to M4-14, M4-24 to M4-35): the real
# `kenari` binary against `kenari-fakegw` (a separate process), in a throwaway HOME. No
# production gateway is called: every URL is 127.0.0.1. Nothing is installed; the apps are
# stand-ins that answer --version.
#   SMOKE=<dir on disk> KBIN=<copy of target/debug/kenari> GWBIN=<copy of target/debug/kenari-fakegw
#   under a unique name> FIXTURE=crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
#     bash docs/smoke/m4f-platform.sh
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/m4b-lib.sh"
ROOT=$(cd "$HERE/../.." && pwd)
SM_HOME=$SMOKE/h-m4f; SM_PORT=33472
LOGIN=kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911   # not a secret: the fake gateway's login (any kn- string is one)
OTHER=kn-2222a2222a2222a2222a2222a2222a2222a2222a2222a22222
THEIRS=kn-0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0
rm -rf "$SM_HOME"; mkdir -p "$SM_HOME" "$SMOKE/bin-m4f"
cp -a "$ROOT/crates/kenari-harnesses/fixtures/canary/cline-vscode/existing/home/." "$SM_HOME/"
for tool in junie:"junie 26.10.5" zed:"Zed 1.23.2 - /usr/lib/zed.app"; do
  name=${tool%%:*}; out=${tool#*:}
  printf '#!/bin/sh\nif [ "$1" = "--version" ]; then echo "%s"; exit 0; fi\nexit 1\n' "$out" >"$SMOKE/bin-m4f/$name"
  chmod +x "$SMOKE/bin-m4f/$name"
done
SM_PATH="$SMOKE/bin-m4f:/usr/local/bin:/usr/bin:/bin"
SM_SKIP='^\./\.kenari-home/'
gw_start gw $SM_PORT || exit 1
trap 'gw_stop gw' EXIT
list_children() { curl -s -H "Authorization: Bearer ${1:-$LOGIN}" "http://127.0.0.1:$SM_PORT/v1/account/keys" |
  python3 -I -c "import json,sys; [print(' ', c['id'], c['label']) for c in json.load(sys.stdin).get('data', [])]"; }
pty() { script -qec "env -i PATH='$SM_PATH' HOME='$SM_HOME' TMPDIR='$SMOKE/tmp' KENARI_HOME='$SM_HOME/.kenari-home' KENARI_CREDENTIAL_STORE=file KENARI_ALLOW_HTTP=1 KENARI_BASE_URL=http://127.0.0.1:$SM_PORT HOSTNAME=smokehost NO_COLOR=1 '$KBIN' $*" /dev/null 2>&1 |
  sed -E 's/kn-[0-9a-f]{40,}/kn-<THE-NEW-KEY>/' | tr -d '\r'; }
echo "## before"; tree "$SM_HOME" >"$SMOKE/run/m4f.before"; wc -l <"$SMOKE/run/m4f.before"
printf '%s\n' "$LOGIN" | k login --api-key >/dev/null

echo; echo "## M4-13: the key the person already had in Cline's own Kenari entry"
k setup cline-vscode --yes 2>&1 | grep -E "^ok|^warning" | cut -c1-160
echo "manifest holds their key?        $(grep -c "$THEIRS" "$SM_HOME/.kenari-home/state/manifest.json") (0 expected)"
echo "manifest refers to it by id:     $(grep -o '{{kenari:held:[0-9a-f]*}}' "$SM_HOME/.kenari-home/state/manifest.json" | sort -u | head -1)"
echo "files holding it outside HOME's own files:"; grep -rl "$THEIRS" "$SM_HOME/.kenari-home" | sed "s#$SM_HOME/##" | sort
k doctor cline-vscode 2>&1 | grep -E "held-key" | cut -c1-210
echo "## M4-14: a key the person pastes into kenari's slot is theirs"
python3 -I - "$SM_HOME/.cline/data/settings/providers.json" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["providers"]["kenari"]["settings"]["apiKey"] = "kn-pasted0pasted0pasted0pasted0pasted0pasted0pasted"
open(p, "w").write(json.dumps(d, indent=2) + "\n")
PY
k sync cline-vscode 2>&1 | grep -E "is yours|was not synced" | cut -c1-200
k remove cline-vscode 2>&1 | grep -E "is yours|not removed" | cut -c1-200
echo "## M4-11 b and M4-26: an offline logout, with another key in KENARI_API_KEY"
SM_ENV="KENARI_BASE_URL=http://127.0.0.1:9 KENARI_API_KEY=$OTHER" k logout 2>&1 | grep -E "separate slot|could not revoke|logged out" | cut -c1-230
echo "login key kept apart, and used for nothing else:"; k whoami 2>&1 | head -1 | cut -c1-120
echo "children on the server (cline-vscode is still active, nothing could be reached):"; list_children
echo "any kenari command that may use the network finishes it:"; k status >/dev/null 2>&1
list_children; echo "(none listed = revoked)"; echo "login key still on disk? $(grep -rl "$LOGIN" "$SM_HOME/.kenari-home" 2>/dev/null | wc -l) files (0 expected)"
printf '%s\n' "$LOGIN" | k login --api-key >/dev/null
k remove cline-vscode --force 2>&1 | grep -E "^ok" | cut -c1-120
echo "files holding their key now:  $(grep -rl "$THEIRS" "$SM_HOME" 2>/dev/null | sed "s#$SM_HOME/##" | tr '\n' ' ')"

echo; echo "## M4-25: a new model of an app is written with a notice; a moved app is not"
printf 'version = 3\n[defaults]\npreset = "free"\n' >"$SM_HOME/.kenari-home/config/config.toml"
k setup junie --yes 2>&1 | grep -E "^ok" | cut -c1-140
before=$(ls "$SM_HOME/.junie/models" | wc -l)
printf 'version = 3\n[defaults]\npreset = "all"\n' >"$SM_HOME/.kenari-home/config/config.toml"
k sync junie 2>&1 | grep -E "new plain-text|created" | cut -c1-220
echo "profiles: $before -> $(ls "$SM_HOME/.junie/models" | wc -l)"
SM_ENV="JUNIE_HOME=$SM_HOME/other-junie" k sync junie 2>&1 | grep -E "was not synced" | cut -c1-260
echo "other-junie exists? $([ -e "$SM_HOME/other-junie" ] && echo yes || echo no)"

echo; echo "## M4-31: a key copy another user can read"
f=$(ls "$SM_HOME/.junie/models"/*.json | head -1); chmod 644 "$f"
k doctor junie 2>&1 | grep -E "key-copy" | cut -c1-200
k sync junie >/dev/null 2>&1; echo "mode after sync: $(stat -c %a "$f")"

echo; echo "## M4-8: a paste key is shown on a terminal and never to a pipe (Zed)"
pty setup zed --persist --yes | grep -E "Paste this key|kn-<THE" | cut -c1-120
echo "## M4-26: logout with another key in KENARI_API_KEY still revokes with the stored login key"
echo "children before:"; list_children
SM_ENV="KENARI_API_KEY=$OTHER" k logout 2>&1 | grep -E "revoked the key|dashboard" | cut -c1-160
echo "children after (none = all revoked):"; list_children
printf '%s\n' "$LOGIN" | k login --api-key >/dev/null
echo "sync of a paste target with stdout piped:"; k sync zed 2>&1 | tail -2 | cut -c1-200
echo "keys printed to the pipe: $(k sync zed 2>/dev/null | grep -c 'kn-[0-9a-f]\{20,\}')"

echo; echo "## M4-24: a key for this host that no record knows (a mint whose reply was lost)"
curl -s -X POST -H "Authorization: Bearer $LOGIN" -H 'content-type: application/json' \
  -d '{"tool":"lostmint","host":"smokehost"}' "http://127.0.0.1:$SM_PORT/v1/account/keys" >/dev/null
curl -s -X POST -H "Authorization: Bearer $LOGIN" -H 'content-type: application/json' \
  -d '{"tool":"other-machine","host":"elsewhere"}' "http://127.0.0.1:$SM_PORT/v1/account/keys" >/dev/null
list_children
mv "$SM_HOME/.kenari-home/state/manifest.json" "$SMOKE/run/manifest.json.aside"
k doctor 2>&1 | grep -E "unrecorded" | cut -c1-220
k doctor --revoke-unrecorded </dev/null 2>&1 | tail -1 | cut -c1-200
printf 'n\n' | pty doctor --revoke-unrecorded | grep -E "Revoke|nothing" | tail -2
pty doctor --revoke-unrecorded <<<'y' | grep -E "revoked" | head -3 | cut -c1-160
mv "$SMOKE/run/manifest.json.aside" "$SM_HOME/.kenari-home/state/manifest.json"

echo; echo "## M4-28: a manifest from a newer kenari is read, never written"
python3 -I - "$SM_HOME/.kenari-home/state/manifest.json" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p)); print("version on disk:", d["version"]); d["version"] = 99
open(p, "w").write(json.dumps(d, indent=2) + "\n")
PY
sum1=$(sha256sum "$SM_HOME/.kenari-home/state/manifest.json" | cut -c1-16)
k status 2>&1 | head -1 | cut -c1-100
k sync 2>&1 | tail -1 | cut -c1-200
k remove --all 2>&1 | tail -1 | cut -c1-200
echo "manifest unchanged: $([ "$sum1" = "$(sha256sum "$SM_HOME/.kenari-home/state/manifest.json" | cut -c1-16)" ] && echo yes || echo NO)"
python3 -I - "$SM_HOME/.kenari-home/state/manifest.json" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p)); d["version"] = 2
open(p, "w").write(json.dumps(d, indent=2) + "\n")
PY

echo; echo "## remove everything; what is left of HOME"
k remove --all 2>&1 | grep -E "^ok" | cut -c1-100
tree "$SM_HOME" >"$SMOKE/run/m4f.after"
diff <(grep -v -E "\.junie/(logs|sessions)" "$SMOKE/run/m4f.before") "$SMOKE/run/m4f.after" | head -10
echo "(no diff lines above = identical to the before state, apart from what Junie writes itself)"
echo "files with a kn- key in HOME outside kenari's directory (only the person's own key in Cline's providers.json, back as it was):"
grep -rl 'kn-' "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null | sed "s#$SM_HOME/##"
