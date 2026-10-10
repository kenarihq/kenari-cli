#!/bin/bash
# M4 fix round, merged state (platform m4/fix-plat + targets m4/fix-targ): the interactions
# neither half could test alone. The real `kenari` binary against `kenari-fakegw` (a separate
# process), in a throwaway HOME, stand-in apps only. No production gateway: every URL is 127.0.0.1.
#   SMOKE=<dir on disk> KBIN=<copy of target/debug/kenari> GWBIN=<copy of target/debug/kenari-fakegw
#   under a unique name> FIXTURE=crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
#     bash docs/smoke/m4f-merged.sh
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/m4b-lib.sh"
SM_HOME=$SMOKE/h-m4fm; SM_PORT=33481
LOGIN=kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911   # not a secret: the fake gateway's login
THEIRS=kn-0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0wn0
rm -rf "$SM_HOME" "$SMOKE/bin-m4fm" "$SMOKE/ccr-old"
mkdir -p "$SM_HOME/.config/kilo" "$SM_HOME/.cline/data/settings" "$SM_HOME/.vscode/extensions" "$SMOKE/bin-m4fm"
for tool in kilo:"7.8.8" ; do
  printf '#!/bin/sh\nif [ "$1" = "--version" ]; then echo "%s"; exit 0; fi\nexit 1\n' "${tool#*:}" >"$SMOKE/bin-m4fm/${tool%%:*}"
  chmod +x "$SMOKE/bin-m4fm/${tool%%:*}"
done
# CCR 2.0.0 from npm: a package whose .bin/ccr links into it.
mkdir -p "$SMOKE/ccr-old/lib/node_modules/@musistudio/claude-code-router/dist/main" "$SMOKE/ccr-old/bin"
printf '{"name":"@musistudio/claude-code-router","version":"2.0.0"}\n' >"$SMOKE/ccr-old/lib/node_modules/@musistudio/claude-code-router/package.json"
printf '#!/bin/sh\nexit 0\n' >"$SMOKE/ccr-old/lib/node_modules/@musistudio/claude-code-router/dist/main/cli.js"
chmod +x "$SMOKE/ccr-old/lib/node_modules/@musistudio/claude-code-router/dist/main/cli.js"
ln -s ../lib/node_modules/@musistudio/claude-code-router/dist/main/cli.js "$SMOKE/ccr-old/bin/ccr"
cp -a "$HERE/../../crates/kenari-harnesses/fixtures/canary/cline-vscode/earlier-kenari-model/home/." "$SM_HOME/"
python3 -I - "$SM_HOME/.cline/data/settings/providers.json" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["providers"]["kenari"]["settings"]["headers"] = {"X-Org": "acme", "X-Team": {"id": 7}}
open(p, "w").write(json.dumps(d, indent=2) + "\n")
PY
cat >"$SM_HOME/.config/kilo/kilo.jsonc" <<JSON
{
  "provider": { "kenari": { "options": { "apiKey": "$THEIRS" } } },
  "permission": { "bash": "ask" }
}
JSON
SM_PATH="$SMOKE/bin-m4fm:$SMOKE/ccr-old/bin:/usr/local/bin:/usr/bin:/bin"
SM_SKIP='^\./\.kenari-home/'
gw_start gwm $SM_PORT || exit 1
trap 'gw_stop gwm' EXIT
count_children() { curl -s -H "Authorization: Bearer $LOGIN" "http://127.0.0.1:$SM_PORT/v1/account/keys" |
  python3 -I -c "import json,sys; print(len(json.load(sys.stdin).get('data', [])))"; }
echo "## before"; tree "$SM_HOME" >"$SMOKE/run/m4fm.before"; wc -l <"$SMOKE/run/m4fm.before"
printf '%s\n' "$LOGIN" | k login --api-key >/dev/null

echo; echo "## Cline: a model chosen, the person's key held (M4-13), a structured setting kept (M4-19 x M4-33)"
k configure cline-vscode --model glm-5-2 --yes 2>&1 | tail -1 | cut -c1-120
k setup cline-vscode --yes 2>&1 | grep -E "^ok|^error|refus" | cut -c1-200
python3 -I - "$SM_HOME/.cline/data/settings/providers.json" <<'PY'
import json, sys
s = json.load(open(sys.argv[1]))["providers"]["kenari"]["settings"]
print("model", s.get("model"), "| limits kept from the earlier model:", [k for k in ("maxTokens", "contextWindow", "reasoning") if k in s], "| headers", s.get("headers"))
PY
echo "manifest holds their key? $(grep -c "$THEIRS" "$SM_HOME/.kenari-home/state/manifest.json") (0 expected)"
echo "Cline rewrites a header value (not drift):"
sed -i 's/"acme"/"acme2"/' "$SM_HOME/.cline/data/settings/providers.json"
k sync cline-vscode 2>&1 | grep -E "up to date|changed|yours|not synced" | cut -c1-160
k doctor cline-vscode 2>&1 | grep -E "held-key|drift" | cut -c1-160
k remove cline-vscode 2>&1 | grep -E "^ok|yours" | cut -c1-140
python3 -I - "$SM_HOME/.cline/data/settings/providers.json" <<'PY'
import json, sys
s = json.load(open(sys.argv[1]))["providers"]["kenari"]["settings"]
print("after remove: apiKey", s["apiKey"], "| maxTokens", s.get("maxTokens"), "| headers", s.get("headers"))
PY

echo; echo "## Kilo: options.apiKey the person had is replaced by the child key, held out of the manifest, and given back"
k setup kilo --persist --yes 2>&1 | grep -E "^ok|^error|refus|yours" | cut -c1-200
echo "kilo.jsonc apiKey now: $(python3 -I -c "import json,re,sys; t=open(sys.argv[1]).read(); print(re.findall(r'\"apiKey\": *\"([^\"]*)\"', t))" "$SM_HOME/.config/kilo/kilo.jsonc" | sed -E 's/kn-[0-9a-f]{40,}/kn-<CHILD>/')"
echo "manifest holds their key? $(grep -c "$THEIRS" "$SM_HOME/.kenari-home/state/manifest.json") (0 expected)"
k sync kilo 2>&1 | grep -E "up to date|changed|yours|not synced" | cut -c1-160
k remove kilo 2>&1 | grep -E "^ok|yours|error" | cut -c1-140
echo "kilo.jsonc apiKey after remove: $(grep -o "$THEIRS" "$SM_HOME/.config/kilo/kilo.jsonc" | head -1) (theirs expected)"
echo "children left on the server: $(count_children) (0 expected)"

echo; echo "## CCR 2.0.0 (npm), against a local http gateway: refused before any key is made"
# The version gate (M4-21, a manual step and no key) sits after the https gate, and a local
# gateway cannot be https, so this run shows only the order of the two refusals and that nothing
# is minted. The manual-step plan and its delivery None are pinned by the harness tests
# (an_older_or_unknown_version_gets_a_manual_step_and_no_key) and the executor and `setup` accept a
# plan that needs no key (KeyDelivery::None).
n0=$(count_children)
k setup claude-code-router --yes 2>&1 | grep -E "^error" | cut -c1-120
echo "children made: $(( $(count_children) - n0 )) (0 expected)"

echo; echo "## remove everything; what is left of HOME"
k remove --all >/dev/null 2>&1
tree "$SM_HOME" >"$SMOKE/run/m4fm.after"
diff "$SMOKE/run/m4fm.before" "$SMOKE/run/m4fm.after" | head -10
echo "(the Kilo and Cline files differ only by what kenari or the app writes itself, if at all)"
echo "children left on the server: $(count_children)"
