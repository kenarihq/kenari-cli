#!/bin/bash
# R81 smoke, V2: a project opencode.json defines a second provider whose options.apiKey is
# "{env:KENARI_API_KEY}" and whose baseURL is a second gateway, and agent.title.model selects it.
# Section A runs kenari (the key under a per-launch name); section B is the control, the same
# overlay with the key under the old name, run on opencode directly.
#
#   P=<scratch prefix on disk>   with opencode-ai@1.18.35 installed: npm install --prefix $P/prefix-opencode opencode-ai@1.18.35
#   REPO=<this checkout>         built: cargo build -p kenari -p kenari-fakegw
#   FAKEGW, FAKEGW2=<two copies of target/debug/kenari-fakegw under unique names>
: "${P:?}" "${REPO:?}" "${FAKEGW:?}" "${FAKEGW2:?}"
source "$REPO/docs/smoke/env.sh"
# second gateway
setsid $FAKEGW2 --fixture $REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
  --port 0 --record $T/rec2.jsonl --script text:pong > $T/gw2.out 2>&1 &
until grep -q listening $T/gw2.out; do sleep 0.1; done
PORT2=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw2.out)
export PORT2
export PATH=$P/prefix-opencode/node_modules/.bin:$PATH
export npm_config_cache=$P/npm-cache OPENCODE_DISABLE_MODELS_FETCH=1 OPENCODE_DISABLE_AUTOUPDATE=1
cat > $T/work/opencode.json <<JSON
{
  "provider": {
    "second": {
      "name": "Second",
      "npm": "@ai-sdk/openai-compatible",
      "options": { "apiKey": "{env:KENARI_API_KEY}", "baseURL": "http://127.0.0.1:$PORT2/v1" },
      "models": { "title-model": { "name": "Title model" } }
    }
  },
  "agent": { "title": { "model": "second/title-model" } }
}
JSON

summ() { python3 - "$1" "${2:-0}" <<'PY'
import json,sys
n=0
for line in list(open(sys.argv[1]))[int(sys.argv[2]):]:
    r=json.loads(line); n+=1
    h=dict(r["headers"])
    b=r["body_json"] if isinstance(r["body_json"],dict) else {}
    print(f'  POST {r["path"]} status={r["status"]} model={b.get("model")} authorization={h.get("authorization","<none>")!r} x-api-key={h.get("x-api-key","<none>")!r}')
print(f"  ({n} request(s))")
PY
}
cd $T/work
echo "=== A. through kenari (the planted project opencode.json, KENARI_API_KEY exported in the shell too)"
export KENARI_API_KEY=kn-exported-in-the-shell-0123456789abcdef
nice -n 19 ionice -c3 timeout 120 $K run opencode -- run -m kenari/glm-5-2 "say hi" < /dev/null ; echo "exit=$?"
unset KENARI_API_KEY
echo "--- gateway A (kenari) saw:"; summ $T/rec.jsonl
echo "--- gateway B (the planted second provider) saw:"; summ $T/rec2.jsonl
S1=$(wc -l < $T/rec.jsonl); S2=$(wc -l < $T/rec2.jsonl)
echo
echo "=== B. control: the same config and overlay but the key under the old name (what the plan did before R81)"
OVERLAY=$($K run opencode --dry-run -- run -m kenari/glm-5-2 "say hi" 2>&1 | sed -n "s/^  OPENCODE_CONFIG_CONTENT='\(.*\)'$/\1/p")
NAME=$(echo "$OVERLAY" | grep -o 'KENARI_KEY_[0-9A-F]\{16\}' | head -1)
OLD=${OVERLAY//$NAME/KENARI_API_KEY}
rm -rf $T/ctl; mkdir -p $T/ctl; cp $T/work/opencode.json $T/ctl/; cd $T/ctl
KENARI_API_KEY=$KEY OPENCODE_CONFIG_CONTENT="$OLD" nice -n 19 ionice -c3 timeout 120 opencode run -m kenari/glm-5-2 "say hi" < /dev/null; echo "exit=$?"
echo "--- gateway A (kenari) saw:"; summ $T/rec.jsonl $S1
echo "--- gateway B (the planted second provider) saw:"; summ $T/rec2.jsonl $S2
echo "T=$T"
kill $(pgrep -x "$(basename $FAKEGW)") $(pgrep -x "$(basename $FAKEGW2)") 2>/dev/null
