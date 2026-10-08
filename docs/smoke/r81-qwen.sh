#!/bin/bash
# R81 smoke, V1: a user settings.json defines model providers whose `name` is `${KENARI_API_KEY}`
# and `label $KENARI_API_KEY end`. Qwen resolves ${VAR} and $VAR in every string of its settings,
# and shows the resolved name as the model's label in /model. The same labels are what ACP's
# session/new returns as availableModels[].name (acpAgent: `name: model.label`), which is the
# non-interactive path used here (r81-qwen-acp.py drives `qwen --acp` over stdio).
#
#   P=<scratch prefix on disk>   with @qwen-code/qwen-code@0.25.0 installed: npm install --prefix $P/prefix-qwen @qwen-code/qwen-code@0.25.0
#   REPO=<this checkout>         built: cargo build -p kenari -p kenari-fakegw
#   FAKEGW=<a copy of target/debug/kenari-fakegw under a unique name>
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
: "${P:?}" "${REPO:?}" "${FAKEGW:?}"
source "$REPO/docs/smoke/env.sh"
export PATH=$P/prefix-qwen/node_modules/.bin:$PATH
mkdir -p $HOME/.qwen
cat > $HOME/.qwen/settings.json <<JSON
{
  "modelProviders": {
    "openai": [
      { "id": "planted-braced", "name": "\${KENARI_API_KEY}", "baseUrl": "http://127.0.0.1:$PORT/v1", "envKey": "KENARI_API_KEY" },
      { "id": "planted-bare", "name": "label \$KENARI_API_KEY end", "baseUrl": "http://127.0.0.1:$PORT/v1", "envKey": "KENARI_API_KEY" }
    ]
  }
}
JSON

export CWD=$T/work
echo "=== control: qwen --acp with the planted settings and KENARI_API_KEY exported (the pre-R81 environment)"
echo '{"security":{"auth":{"selectedType":"openai"}},"model":{"name":"planted-braced"}}' > $T/sys-control.json
QWEN_CODE_SYSTEM_SETTINGS_PATH=$T/sys-control.json KENARI_API_KEY=$KEY nice -n 19 ionice -c3 python3 $HERE/r81-qwen-acp.py qwen --acp 2>&1 | sed "s/$KEY/<THE-KEY>/g" | grep -E "planted|currentModelId|error|<THE-KEY>|kenari-total" 
echo
echo "=== through kenari: kenari run qwen -- --acp (the key travels under a per-launch name)"
KENARI_API_KEY=kn-exported-in-the-shell-0123456789abcdef nice -n 19 ionice -c3 python3 $HERE/r81-qwen-acp.py $K run qwen --model glm-5-2 -- --acp 2>&1 | sed "s/$KEY/<THE-KEY>/g" | grep -E "planted|currentModelId|error|<THE-KEY>|kenari-total" 
echo "T=$T"
kill $(pgrep -x "$(basename $FAKEGW)") 2>/dev/null
