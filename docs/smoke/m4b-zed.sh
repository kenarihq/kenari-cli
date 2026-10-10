#!/bin/bash
# Zed file-level smoke (docs/smoke/zed.md). Zed is a windowed editor and was not run; this runs
# the real kenari binary against the fake gateway with a stand-in `zed` that only answers
# --version, on a pseudo-terminal (a pasted key is shown on a terminal only).
#   SMOKE=... KBIN=... GWBIN=... FIXTURE=... bash docs/smoke/m4b-zed.sh
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/m4b-lib.sh"
ROOT=$(cd "$HERE/../.." && pwd)
SM_HOME=$SMOKE/h-zed; SM_PORT=33452
rm -rf "$SM_HOME"; mkdir -p "$SM_HOME" "$SMOKE/bin-zed"
cp -a "$ROOT/crates/kenari-harnesses/fixtures/canary/zed/${SCENARIO:-existing}/home/." "$SM_HOME/"
printf '#!/bin/sh\nif [ "$1" = "--version" ]; then echo "Zed 1.23.2 - /usr/lib/zed.app"; exit 0; fi\nexit 1\n' >"$SMOKE/bin-zed/zed"; chmod +x "$SMOKE/bin-zed/zed"
SM_PATH="$SMOKE/bin-zed:/usr/local/bin:/usr/bin:/bin"
SM_SKIP='^\./\.kenari-home/'

gw_start gw $SM_PORT || exit 1
trap 'gw_stop gw' EXIT
echo "## before"; tree "$SM_HOME" >"$SMOKE/run/zed.before"; cat "$SMOKE/run/zed.before"
# The kn-1091a... key below is not a secret: it is the login the fake gateway accepts (to it any kn- string is a login key), and it exists nowhere else.
printf 'kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911\n' | k login --api-key >/dev/null
echo "## harnesses"; k harnesses 2>&1 | grep -E "^zed|^ID"
echo "## setup --persist zed, with no terminal: the key cannot be shown, so nothing is made"
k setup zed --persist --yes </dev/null 2>&1 | tail -3 | cut -c1-260
echo "## setup --persist zed, on a terminal"
script -qec "env -i PATH='$SM_PATH' HOME='$SM_HOME' TMPDIR='$SMOKE/tmp' KENARI_HOME='$SM_HOME/.kenari-home' KENARI_CREDENTIAL_STORE=file KENARI_ALLOW_HTTP=1 KENARI_BASE_URL=http://127.0.0.1:$SM_PORT HOSTNAME=smokehost NO_COLOR=1 '$KBIN' setup zed --persist --yes" /dev/null 2>&1 |
  sed -E 's/kn-[0-9a-f]{40,}/kn-<THE-NEW-KEY>/' | grep -v -E "^    |^$" | cut -c1-200 | tail -16
echo "## settings.json: what changed (the user's lines are intact; no key anywhere)"
diff <(cat "$ROOT/crates/kenari-harnesses/fixtures/canary/zed/${SCENARIO:-existing}/home/.config/zed/settings.json") "$SM_HOME/.config/zed/settings.json" | head -8
echo "..."
echo "## the file as Zed would parse it (comments and trailing commas dropped)"
python3 -I - "$SM_HOME/.config/zed/settings.json" <<'PY'
import json, re, sys
t = open(sys.argv[1]).read()
t = re.sub(r'(?m)^\s*//.*$|(?<=[,\[{\s"\d])//[^\n"]*$', '', t)
t = re.sub(r',(\s*[}\]])', r'\1', t)
d = json.loads(t)
lm = d["language_models"]
for kind in ("openai_compatible", "anthropic_compatible"):
    for name, p in lm.get(kind, {}).items():
        if not name.startswith("kenari-zed"):
            print(kind, name, "(the user's own, untouched)")
            continue
        m = p.get("available_models", [])
        print(kind, name, p["api_url"], len(m), "models;", "first:", m[0]["name"] if m else None, sorted(m[0]["capabilities"]) if m else None)
PY
echo "## any kn- key in HOME outside kenari's own directory (there must be none: the key is pasted, never written)"
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null; echo "(end of list)"
echo "## the server's view of the child"
curl -s -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" "http://127.0.0.1:$SM_PORT/v1/account/keys" | python3 -I -c "import json,sys; [print(c['id'], c['label'], 'active' if c.get('active', True) else 'revoked') for c in json.load(sys.stdin)['data']]"
echo "## doctor zed"; k doctor zed 2>&1 | grep -E "zed|failed"
echo "## sync after the catalog shrinks to the rich fixture"
gw_stop gw; gw_start gw $SM_PORT "$ROOT/crates/kenari-core/fixtures/catalog/rich.json" || exit 1
curl -s -X POST -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" -H 'content-type: application/json' \
  -d '{"tool":"dummy","host":"smokehost"}' "http://127.0.0.1:$SM_PORT/v1/account/keys" >/dev/null
k sync zed 2>&1 | grep -v -E "^    " | cut -c1-170 | tail -4
echo "## an edit inside kenari's keys stops sync"
# (the rich catalog left only the Messages provider, whose api_url is the origin)
sed -i 's#"api_url": "http://127.0.0.1:'$SM_PORT'"#"api_url": "https://my.gateway"#' "$SM_HOME/.config/zed/settings.json"
k sync zed 2>&1 | head -14 | cut -c1-200
echo "## ... and so does remove, which leaves the record in place"
k remove zed 2>&1 | head -6 | cut -c1-200
sed -i 's#"api_url": "https://my.gateway"#"api_url": "http://127.0.0.1:'$SM_PORT'"#' "$SM_HOME/.config/zed/settings.json"
echo "## remove zed"; k remove zed 2>&1 | tail -3
echo "## after: byte for byte"; tree "$SM_HOME" >"$SMOKE/run/zed.after"; diff "$SMOKE/run/zed.before" "$SMOKE/run/zed.after" && echo IDENTICAL
