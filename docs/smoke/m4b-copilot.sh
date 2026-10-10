#!/bin/bash
# Copilot in VS Code file-level smoke (docs/smoke/copilot-vscode.md). VS Code was not run; this
# runs the real kenari binary against the fake gateway with a stand-in `code` that only answers
# --version, checks the written group against the schema VS Code publishes for the Custom
# Endpoint vendor, and plays what VS Code does when a key is pasted.
#   SMOKE=... KBIN=... GWBIN=... FIXTURE=... [VSCODE_SRC=<checkout of microsoft/vscode>] [SCENARIO=existing-both] \
#     bash docs/smoke/m4b-copilot.sh
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/m4b-lib.sh"
ROOT=$(cd "$HERE/../.." && pwd)
SM_HOME=$SMOKE/h-copilot; SM_PORT=33462
SCEN=${SCENARIO:-existing-both}
rm -rf "$SM_HOME"; mkdir -p "$SM_HOME" "$SMOKE/vscode-standin/bin"
cp -a "$ROOT/crates/kenari-harnesses/fixtures/canary/copilot-vscode/$SCEN/home/." "$SM_HOME/"
printf '#!/bin/sh\nif [ "$1" = "--version" ]; then printf "1.141.0\\nabcdef0123456789abcdef0123456789abcdef01\\nx64\\n"; exit 0; fi\nexit 1\n' >"$SMOKE/vscode-standin/bin/code"; chmod +x "$SMOKE/vscode-standin/bin/code"
# M4-16: VS Code 1.141 ships Copilot Chat inside the application. VSCODE_APP is the unpacked official
# tarball (only resources/app/extensions/copilot/package.json is needed); the stand-in `code` sits in
# <root>/bin/code like the real one, so `detect` finds the built-in extension beside it.
if [ -n "${VSCODE_APP:-}" ]; then
  mkdir -p "$SMOKE/vscode-standin/resources/app/extensions/copilot"
  cp "$VSCODE_APP/resources/app/extensions/copilot/package.json" "$SMOKE/vscode-standin/resources/app/extensions/copilot/package.json"
fi
SM_PATH="$SMOKE/vscode-standin/bin:/usr/local/bin:/usr/bin:/bin"
SM_SKIP='^\./\.kenari-home/'
CODE_FILE=".config/Code/User/chatLanguageModels.json"

validate() {   # FILE: the Kenari group against the Custom Endpoint schema of package.json
  [ -n "${VSCODE_SRC:-}" ] || { echo "(VSCODE_SRC not set: schema check skipped)"; return; }
  python3 -I - "$1" "$VSCODE_SRC/extensions/copilot/package.json" <<'PY'
import json, re, sys
import jsonschema
t = open(sys.argv[1]).read()
t = re.sub(r'(?m)^\s*//.*$|(?<=[,\[{\s"\d])//[^\n"]*$', '', t)
t = re.sub(r',(\s*[}\]])', r'\1', t)
groups = json.loads(t)
pkg = json.load(open(sys.argv[2]))
vendor = next(v for v in pkg["contributes"]["languageModelChatProviders"] if v["vendor"] == "customendpoint")
schema = vendor["configuration"]
group = next(g for g in groups if g["name"] == "Kenari CLI")
config = {k: v for k, v in group.items() if k not in ("name", "vendor")}
jsonschema.validate(config, schema)
required = schema["properties"]["models"]["items"]["required"]
assert all(all(r in m for r in required) for m in group["models"]), "a model lacks a required property"
print("valid against the customendpoint schema:", len(group["models"]), "models, required", required)
PY
}

gw_start gw $SM_PORT || exit 1
trap 'gw_stop gw' EXIT
echo "## before"; tree "$SM_HOME" >"$SMOKE/run/copilot.before"; cat "$SMOKE/run/copilot.before"
# The kn-1091a... key below is not a secret: it is the login the fake gateway accepts (to it any kn- string is a login key), and it exists nowhere else.
printf 'kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911\n' | k login --api-key >/dev/null
echo "## harnesses"; k harnesses 2>&1 | grep -E "^copilot|^ID"
echo "## setup --persist copilot-vscode --yes (a plain-text copy, agreed with --yes)"
k setup copilot-vscode --persist --yes 2>&1 | grep -v -E "^    " | cut -c1-210
echo "## files and modes"; (cd "$SM_HOME" && find .config -name 'chatLanguageModels.json' -exec stat -c '%a %n' {} \;)
echo "## the schema check"; validate "$SM_HOME/$CODE_FILE"
echo "## the key is in the models files and nowhere else"
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home | sed "s#$SM_HOME/##"
echo "## the first model, as written"
python3 -I - "$SM_HOME/$CODE_FILE" <<'PY'
import json, re, sys
t = open(sys.argv[1]).read()
t = re.sub(r'(?m)^\s*//.*$|(?<=[,\[{\s"\d])//[^\n"]*$', '', t); t = re.sub(r',(\s*[}\]])', r'\1', t)
g = next(g for g in json.loads(t) if g["name"] == "Kenari CLI")
m = g["models"][0]; m["requestHeaders"] = {k: v[:10] + "<key>" for k, v in m["requestHeaders"].items()}
print(json.dumps({"name": g["name"], "vendor": g["vendor"], "models": [m, "..."]}, indent=2))
PY
echo "## the server's view of the child"
curl -s -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" "http://127.0.0.1:$SM_PORT/v1/account/keys" | python3 -I -c "import json,sys; [print(c['id'], c['label'], 'active' if c.get('active', True) else 'revoked') for c in json.load(sys.stdin)['data']]"
echo "## the request VS Code sends for a Chat model, made by hand with the header from the file (the request reaches the gateway with the child key)"
KEYV=$(python3 -I -c "
import json,re,sys
t=open('$SM_HOME/$CODE_FILE').read(); t=re.sub(r'(?m)^\s*//.*\$|(?<=[,\[{\s\"\d])//[^\n\"]*\$','',t); t=re.sub(r',(\s*[}\]])',r'\1',t)
g=next(g for g in json.loads(t) if g['name']=='Kenari CLI'); m=next(m for m in g['models'] if m['apiType']=='chat-completions')
print(m['url']+' '+m['id']+' '+m['requestHeaders']['Authorization'])")
set -- $KEYV
curl -s -o /dev/null -X POST "$1" -H "Authorization: $3 $4" -H 'content-type: application/json' -d "{\"model\":\"$2\",\"messages\":[{\"role\":\"user\",\"content\":\"hi\"}]}" -w 'HTTP %{http_code}\n'
last_requests gw 1
echo "## doctor"; k doctor copilot-vscode 2>&1 | grep -E "copilot|failed"
echo "## sync after the catalog shrinks to the rich fixture"
gw_stop gw; gw_start gw $SM_PORT "$ROOT/crates/kenari-core/fixtures/catalog/rich.json" || exit 1
curl -s -X POST -H "Authorization: Bearer kn-1091a1091a1091a1091a1091a1091a1091a1091a1091a10911" -H 'content-type: application/json' \
  -d '{"tool":"dummy","host":"smokehost"}' "http://127.0.0.1:$SM_PORT/v1/account/keys" >/dev/null
k sync copilot-vscode 2>&1 | grep -v -E "^    " | cut -c1-170 | tail -4
echo "## remove"; k remove copilot-vscode 2>&1 | tail -2
echo "## after: byte for byte"; tree "$SM_HOME" >"$SMOKE/run/copilot.after"; diff "$SMOKE/run/copilot.before" "$SMOKE/run/copilot.after" && echo IDENTICAL

echo; echo "## the paste placement: decline the plain-text copy on a terminal"
script -qec "env -i PATH='$SM_PATH' HOME='$SM_HOME' TMPDIR='$SMOKE/tmp' KENARI_HOME='$SM_HOME/.kenari-home' KENARI_CREDENTIAL_STORE=file KENARI_ALLOW_HTTP=1 KENARI_BASE_URL=http://127.0.0.1:$SM_PORT HOSTNAME=smokehost NO_COLOR=1 '$KBIN' setup copilot-vscode --persist" /dev/null <<<$'n\ny\ny\n' 2>&1 |
  sed -E 's/kn-[0-9a-f]{40,}/kn-<THE-NEW-KEY>/' | grep -E "plain text|Paste|paste|warning|setup finished|Declined|declin" | cut -c1-260 | head -8
grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home | sed "s#$SM_HOME/##"; echo "(no file holds a key)"
echo "## now VS Code's Update API Key: it writes an apiKey reference into the group"
python3 - "$SM_HOME/$CODE_FILE" <<'PY'
import sys
p = sys.argv[1]; t = open(p).read()
t = t.replace('"vendor": "customendpoint",\n    "models"', '"vendor": "customendpoint",\n    "apiKey": "${input:chat.lm.secret.9c0ffee1}",\n    "models"', 1) \
    if '"vendor": "customendpoint",\n    "models"' in t else t.replace('"vendor": "customendpoint",', '"vendor": "customendpoint",\n    "apiKey": "${input:chat.lm.secret.9c0ffee1}",', 1)
open(p, 'w').write(t)
PY
k sync copilot-vscode 2>&1 | head -9 | cut -c1-200
echo "## cleanup: remove (--force), as the notice says"
k remove copilot-vscode --force 2>&1 | tail -2
tree "$SM_HOME" >"$SMOKE/run/copilot.after2"; diff "$SMOKE/run/copilot.before" "$SMOKE/run/copilot.after2" && echo IDENTICAL

echo; echo "## M4-45: a build whose Copilot Chat was uninstalled is skipped (Insiders keeps its globalStorage and chatLanguageModels.json, loses its extensions.json entry)"
rm -rf "$SM_HOME/.vscode-insiders"
k setup copilot-vscode --persist --yes 2>&1 | grep -E "Edit|Create|Insiders|stored|key is" | cut -c1-230
echo "files that hold a key:"; grep -rla "kn-" "$SM_HOME" --exclude-dir=.kenari-home | sed "s#$SM_HOME/##"
test -e "$SM_HOME/.config/Code - Insiders/User/chatLanguageModels.json" && echo "Insiders file exists (WRONG)" || echo "no chatLanguageModels.json was made for Insiders"
k remove copilot-vscode 2>&1 | tail -1
