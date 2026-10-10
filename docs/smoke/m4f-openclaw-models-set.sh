#!/bin/bash
# M4-20: what does `openclaw models set kenari/<id>` (the advice the old plan gave) do to the
# `$include` kenari wrote, and does the key end up in openclaw.json?
#   SMOKE=... KBIN=... GWBIN=... FIXTURE=... OPENCLAW=<node_modules/.bin/openclaw> NODE_BIN=<dir of node 24> \
#     bash docs/smoke/m4f-openclaw-models-set.sh
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/m4b-lib.sh"
: "${OPENCLAW:?}" "${NODE_BIN:?}"
ROOT=$(cd "$HERE/../.." && pwd)
SM_HOME=$SMOKE/h-openclaw-f; SM_PORT=33472
rm -rf "$SM_HOME"; mkdir -p "$SM_HOME" "$SMOKE/bin-openclaw"
cp -a "$ROOT/crates/kenari-harnesses/fixtures/canary/openclaw/${SCENARIO:-existing}/home/." "$SM_HOME/"
ln -sf "$OPENCLAW" "$SMOKE/bin-openclaw/openclaw"
SM_PATH="$SMOKE/bin-openclaw:$NODE_BIN:/usr/local/bin:/usr/bin:/bin"
SM_SKIP='^\./\.openclaw/(agents|state|tmp|plugin-skills|logs|config-journal-fingerprint\.key)(/|$)|^\./\.openclaw/workspace/|^\./\.kenari-home/'
oc() { (cd "$SM_HOME" && env -i PATH="$SM_PATH" HOME="$SM_HOME" TMPDIR="$SMOKE/tmp" timeout 120 openclaw "$@" 2>&1); }

gw_start gw $SM_PORT || exit 1
trap 'gw_stop gw' EXIT
tree "$SM_HOME" >"$SMOKE/run/ocf.before"
printf 'kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911\n' | k login --api-key >/dev/null
echo "## setup --persist openclaw --yes"
k setup openclaw --persist --yes 2>&1 | grep -E "choose a Kenari model|model|setup finished" | cut -c1-330
cp "$SM_HOME/.openclaw/openclaw.json" "$SMOKE/run/ocf.json.after-setup"
echo "## openclaw.json after setup"; cat "$SM_HOME/.openclaw/openclaw.json"
echo "## openclaw models set kenari/glm-5-2   (what the plan told the person to run)"
oc models set kenari/glm-5-2 | grep -v -E "Warning|trace-warnings|unsupported Node" | head -5
echo "## openclaw.json afterwards (diff against the file kenari wrote)"
diff "$SMOKE/run/ocf.json.after-setup" "$SM_HOME/.openclaw/openclaw.json" && echo "(unchanged)"
echo "## files holding a kenari key anywhere under HOME (kenari's own directory aside)"
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null | sed "s#$SM_HOME/##"
echo "## the other way to choose the model: openclaw config set agents.defaults.model.primary"
oc config set agents.defaults.model.primary kenari/glm-5-2 | grep -v -E "Warning|trace-warnings|unsupported Node" | head -3
diff "$SMOKE/run/ocf.json.after-setup" "$SM_HOME/.openclaw/openclaw.json"
echo "## kenari sync, remove"
k sync openclaw 2>&1 | grep -v -E "^    " | cut -c1-250 | head -5
k remove openclaw 2>&1 | grep -v -E "^    " | cut -c1-250 | tail -4
tree "$SM_HOME" >"$SMOKE/run/ocf.after"; diff "$SMOKE/run/ocf.before" "$SMOKE/run/ocf.after" && echo IDENTICAL
echo "## any kn- key left"; grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home 2>/dev/null | sed "s#$SM_HOME/##"; echo "(end of list)"
