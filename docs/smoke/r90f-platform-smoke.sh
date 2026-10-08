#!/bin/bash
# R91 to R100 platform smoke (branch r90/fix-platform): the real `kenari` binary, a stand-in tool
# that is a shell script, a fake gateway, a CONNECT proxy and, once, the real https gateway.
#
#   P=<scratch prefix on disk>   REPO=<checkout built with cargo build -p kenari -p kenari-fakegw>
#   FAKEGW=<copy of target/debug/kenari-fakegw under a unique name>
#   usage: r90f-platform-smoke.sh limits|proxy|tls
#
#   limits  the router as a local program sees it: account paths, a spoofed attribution
#           header, a wrong stand-in, the header deadline, the connection cap, the body
#           budget, Expect: 100-continue (spy/r90f-router-probe.py, run as the "tool")
#   proxy   the shell sends everything through a CONNECT proxy: the tool still reaches the
#           router (NO_PROXY), the router reaches the gateway through the proxy; with
#           proxy credentials; and with a proxy that refuses
#   tls     the same against the real https gateway, with a throwaway key: the TLS handshake
#           is the router's own, inside the tunnel (the proxy log says tls)
set -u
: "${P:?}" "${REPO:?}" "${FAKEGW:?}"
MODE=${1:?limits|proxy|tls}
export TMPDIR=${TMPDIR:-$P/tmp}
SPY=$REPO/docs/smoke/spy
K=$REPO/target/debug/kenari
mkdir -p $P/smoke
T=$(mktemp -d $P/smoke/run.XXXXXX); mkdir -p $T/home $T/kenari $T/bin
PIDS=()
cleanup() { for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done; }
trap cleanup EXIT

start_gateway() {
  setsid $FAKEGW --fixture $REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
    --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
  PIDS+=($!)
  for i in $(seq 1 100); do grep -q listening $T/gw.out && break; sleep 0.1; done
  PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
}
start_proxy() { # extra args
  setsid python3 $SPY/r90f-connect-proxy.py --port 0 --log $T/proxy.jsonl "$@" > $T/proxy.out 2>&1 &
  PIDS+=($!)
  for i in $(seq 1 100); do grep -q listening $T/proxy.out && break; sleep 0.1; done
  PPORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/proxy.out)
}
gateway_record() {
  python3 - "$T/rec.jsonl" <<'PY'
import json, sys
try:
    lines = open(sys.argv[1]).read().splitlines()
except FileNotFoundError:
    lines = []
for l in lines:
    r = json.loads(l)
    hs = r.get("headers") or []
    attr = [v for k, v in hs if k == "x-kenari-client"]
    cred = [(k, v) for k, v in hs if k in ("authorization", "x-api-key", "api-key", "x-goog-api-key")]
    print(f'  {r.get("method","?"):5} {r.get("path","?"):26} status={r.get("status")} credential={cred} x-kenari-client x{len(attr)} {attr}')
PY
}
BASE=(env -i PATH="$T/bin:/usr/bin:/bin" HOME=$T/home KENARI_HOME=$T/kenari KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file)

case $MODE in
limits)
  start_gateway
  KEY=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
  cat > $T/bin/aider <<SH
#!/bin/sh
if [ "\$1" = "--version" ]; then echo 0.86.2; exit 0; fi
python3 $SPY/r90f-router-probe.py "\${OPENAI_API_BASE%/v1}" "\$OPENAI_API_KEY" glm-5-2
exit 0
SH
  chmod +x $T/bin/aider
  printf '%s\n' "$KEY" | "${BASE[@]}" KENARI_BASE_URL=http://127.0.0.1:$PORT $K login --api-key >/dev/null
  echo "# kenari $($K --version) ; router limits are the defaults"
  "${BASE[@]}" KENARI_BASE_URL=http://127.0.0.1:$PORT timeout -k 5 120 $K run aider --model glm-5-2
  echo "== what the gateway recorded (masked)"
  gateway_record
  ;;
proxy)
  start_gateway
  start_proxy
  KEY=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
  cat > $T/bin/aider <<'SH'
#!/bin/sh
if [ "$1" = "--version" ]; then echo 0.86.2; exit 0; fi
body='{"model":"glm-5-2","messages":[{"role":"user","content":"hi"}]}'
call() {
  "$@" curl -s -o /dev/null -w '%{http_code}' --max-time 10 \
    -H "Authorization: Bearer $OPENAI_API_KEY" -H 'Content-Type: application/json' \
    -d "$body" "$OPENAI_API_BASE/chat/completions"
}
echo "child NO_PROXY=[$NO_PROXY] no_proxy=[$no_proxy] HTTP_PROXY=[$HTTP_PROXY]"
echo "router url: $OPENAI_API_BASE"
echo "control (NO_PROXY removed, the proxy variables catch the request): http $(call env -u NO_PROXY -u no_proxy)"
echo "as launched: http $(call env)"
exit 0
SH
  chmod +x $T/bin/aider
  # The gateway is named `localhost` so the proxy sees a name; NO_PROXY is the person's own.
  GW=http://localhost:$PORT
  printf '%s\n' "$KEY" | "${BASE[@]}" KENARI_BASE_URL=$GW HTTP_PROXY=http://127.0.0.1:$PPORT $K login --api-key >/dev/null
  PH=${PHASES:-ABC}
  [[ $PH == *A* ]] && {
  echo "== A. proxy for everything, no NO_PROXY of the person's"
  "${BASE[@]}" KENARI_BASE_URL=$GW HTTP_PROXY=http://127.0.0.1:$PPORT http_proxy=http://127.0.0.1:$PPORT \
    timeout -k 5 60 $K run aider --model glm-5-2
  echo "-- proxy log (every tunnel, written when it closed)"; cat $T/proxy.jsonl
  echo "-- gateway record"; gateway_record
  }
  [[ $PH == *B* ]] && {
  echo
  echo "== B. the same, the person's NO_PROXY has an entry of its own (kept first)"
  : > $T/proxy.jsonl
  "${BASE[@]}" KENARI_BASE_URL=$GW HTTP_PROXY=http://127.0.0.1:$PPORT http_proxy=http://127.0.0.1:$PPORT NO_PROXY=.corp.example \
    timeout -k 5 60 $K run aider --model glm-5-2 | sed -n 1p
  echo "-- proxy log"; cat $T/proxy.jsonl
  }
  [[ $PH == *C* ]] && {
  echo
  echo "== C. a proxy that wants credentials: right, then wrong"
  kill ${PIDS[-1]} 2>/dev/null; start_proxy --require-auth alice:pw123
  : > $T/proxy.jsonl
  "${BASE[@]}" KENARI_BASE_URL=$GW HTTP_PROXY=http://alice:pw123@127.0.0.1:$PPORT http_proxy=http://alice:pw123@127.0.0.1:$PPORT \
    timeout -k 5 60 $K run aider --model glm-5-2 | tail -1
  echo "-- proxy log (auth=true: the router sent Proxy-Authorization to the proxy only)"; cat $T/proxy.jsonl
  echo "-- gateway record, cumulative over A, B and C: one chat request each, no proxy credential in any header"; gateway_record
  echo "-- with the wrong password the proxy answers 407 and the router says 502 (kenari's catalog is cached)"
  : > $T/proxy.jsonl
  "${BASE[@]}" KENARI_BASE_URL=$GW HTTP_PROXY=http://alice:wrong@127.0.0.1:$PPORT http_proxy=http://alice:wrong@127.0.0.1:$PPORT \
    timeout -k 5 60 $K run aider --model glm-5-2 2>&1 | tail -1
  echo "-- proxy log"; cat $T/proxy.jsonl
  }
  ;;
tls)
  start_proxy
  KEY=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
  cat > $T/bin/aider <<'SH'
#!/bin/sh
if [ "$1" = "--version" ]; then echo 0.86.2; exit 0; fi
echo "router url: $OPENAI_API_BASE"
echo "GET /models through the router -> the real gateway:"
curl -s -D - --max-time 20 -H "Authorization: Bearer $OPENAI_API_KEY" "$OPENAI_API_BASE/models" | head -c 600
echo
exit 0
SH
  chmod +x $T/bin/aider
  "${BASE[@]}" KENARI_BASE_URL=https://kenari.id KENARI_API_KEY=$KEY HTTPS_PROXY=http://127.0.0.1:$PPORT \
    timeout -k 5 90 $K run aider --model glm-5-2 2>&1 | sed "s/$KEY/<the throwaway key>/g"
  echo "-- proxy log"; cat $T/proxy.jsonl
  ;;
esac
echo "(scratch: $T)"
