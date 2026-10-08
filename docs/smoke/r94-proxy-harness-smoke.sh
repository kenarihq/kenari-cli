#!/bin/bash
# R94 with real harnesses: the shell exports HTTP_PROXY, HTTPS_PROXY and ALL_PROXY (a CONNECT
# proxy, spy/r90f-connect-proxy.py), and `kenari run <harness>` is still told apart on both
# hops: the harness reaches the router directly (the proxy never sees a request for the
# router's address), and the router reaches the fake gateway through the proxy (a CONNECT).
#
#   P=<scratch prefix on disk>  REPO=<checkout, cargo build -p kenari -p kenari-fakegw>
#   FAKEGW=<copy of target/debug/kenari-fakegw under a unique name>
#   tools: aider under $P/aider/bin, opencode under $P/opencode/node_modules/.bin
#   usage: r94-proxy-harness-smoke.sh aider|opencode|control-aider|control-opencode
#
# The control modes run the harness WITHOUT kenari, pointed straight at the fake gateway on
# loopback with the same proxy variables, to show the proxy variables do capture a loopback
# request of that harness (which is why kenari adds the loopback names to NO_PROXY).
set -u
: "${P:?}" "${REPO:?}" "${FAKEGW:?}"
MODE=${1:?aider|opencode|control-aider|control-opencode}
export TMPDIR=${TMPDIR:-$P/tmp}
SPY=$REPO/docs/smoke/spy
source $REPO/docs/smoke/env.sh >/dev/null
PIDS=($(pgrep -x "$(basename $FAKEGW)" | tail -1))
cleanup() { for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done; }
trap cleanup EXIT
export XDG_DATA_HOME=$T/data XDG_CACHE_HOME=$T/cache XDG_STATE_HOME=$T/state XDG_CONFIG_HOME=$T/home/.config

setsid python3 $SPY/r90f-connect-proxy.py --port 0 --log $T/proxy.jsonl > $T/proxy.out 2>&1 &
PIDS+=($!)
for i in $(seq 1 100); do grep -q listening $T/proxy.out && break; sleep 0.1; done
PPORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/proxy.out)
export HTTP_PROXY=http://127.0.0.1:$PPORT HTTPS_PROXY=http://127.0.0.1:$PPORT ALL_PROXY=http://127.0.0.1:$PPORT
export http_proxy=$HTTP_PROXY https_proxy=$HTTPS_PROXY all_proxy=$ALL_PROXY
unset NO_PROXY no_proxy

case $MODE in
  aider|control-aider)
    export PATH=$P/aider/bin:$PATH AIDER_ANALYTICS=0
    H=aider; ARGS=(--message "say hi" --yes-always --no-git --no-check-update --no-analytics --exit);;
  opencode|control-opencode)
    export PATH=$P/opencode/node_modules/.bin:$PATH OPENCODE_DISABLE_MODELS_FETCH=1 OPENCODE_DISABLE_AUTOUPDATE=1
    H=opencode; ARGS=(run "say hi");;
  *) echo "unknown mode $MODE"; exit 2;;
esac
echo "### $MODE  $($H --version 2>&1 | tail -1)   HTTP_PROXY=HTTPS_PROXY=ALL_PROXY=$HTTP_PROXY (proxy), NO_PROXY unset"
echo "### fake gateway: 127.0.0.1:$PORT"
cd $T/work
case $MODE in
  control-aider)
    OPENAI_API_BASE=http://127.0.0.1:$PORT/v1 OPENAI_API_KEY=kn-control \
      timeout -k 5 90 aider --model openai/glm-5-2 "${ARGS[@]}" < /dev/null > $T/out.txt 2>&1;;
  control-opencode)
    mkdir -p $T/oc; cat > $T/oc/opencode.json <<JSON
{"provider":{"ctl":{"npm":"@ai-sdk/openai-compatible","options":{"baseURL":"http://127.0.0.1:$PORT/v1","apiKey":"kn-control"},"models":{"glm-5-2":{"name":"glm"}}}},"model":"ctl/glm-5-2"}
JSON
    OPENCODE_CONFIG=$T/oc/opencode.json timeout -k 5 90 opencode "${ARGS[@]}" < /dev/null > $T/out.txt 2>&1;;
  *)
    $K configure $H --model glm-5-2 --yes >/dev/null 2>&1
    $K run $H --model glm-5-2 -- "${ARGS[@]}" < /dev/null > $T/out.txt 2>&1 &
    KP=$!
    # The router's port, read from the kernel while the harness runs.
    RPORT=""
    for i in $(seq 1 300); do
      RPORT=$(ss -ltnHp 2>/dev/null | grep "pid=$KP," | sed -n 's/.*127.0.0.1:\([0-9]*\) .*/\1/p' | head -1)
      [ -n "$RPORT" ] && break; sleep 0.1
    done
    echo "### router: 127.0.0.1:${RPORT:-?}"
    wait $KP; echo "### kenari exit: $?";;
esac
echo "### harness output (first 5 lines):"; head -c 1200 $T/out.txt | head -5
echo "### gateway record (masked):"
python3 - $T/rec.jsonl <<'PY'
import json, sys
try: rows = [json.loads(l) for l in open(sys.argv[1])]
except FileNotFoundError: rows = []
for r in rows:
    if r["method"] == "POST":
        h = dict(r["headers"])
        print(f'  POST {r["path"]} status={r.get("status")} credential={ {k: h[k] for k in ("authorization","x-api-key") if k in h} } x-kenari-client={h.get("x-kenari-client")!r}')
print(f'  ({sum(1 for r in rows if r["method"] == "POST")} POST, {sum(1 for r in rows if r["method"] == "GET")} GET)')
PY
echo "### proxy log (every line; targets only):"
cat $T/proxy.jsonl 2>/dev/null | sed 's/^/  /'
python3 - $T/proxy.jsonl "$PORT" "${RPORT:-}" <<'PY'
import json, sys
try: rows = [json.loads(l) for l in open(sys.argv[1])]
except FileNotFoundError: rows = []
gw, router = sys.argv[2], sys.argv[3]
def port(t): return t.rsplit(":", 1)[-1].split("/")[0]
connects = [r["connect"] for r in rows if "connect" in r]
refused = [r for r in rows if "refused" in r]
to_router = [r for r in rows if router and ((("connect" in r) and port(r["connect"]) == router) or (("target" in r) and f":{router}/" in r["target"]))]
via = [c for c in connects if port(c) == gw]
print(f"### proxy saw: {len(connects)} CONNECT, {len(refused)} plain proxied request(s) it refused")
print(f"###   requests for the router's address (127.0.0.1:{router or '-'}): {len(to_router)}")
print(f"###   CONNECT to the gateway (127.0.0.1:{gw}): {len(via)}")
PY
echo "T=$T"
