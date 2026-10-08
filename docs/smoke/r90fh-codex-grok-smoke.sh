#!/bin/bash
# R93 harness side, real binaries: Codex 0.144.1 and Grok Build 1.0.50 through `kenari`
# against the fake gateway and a native stand-in upstream.
#
#   P=<scratch prefix on disk>  REPO=<checkout, cargo build -p kenari -p kenari-fakegw>
#   FAKEGW=<copy of target/debug/kenari-fakegw under a unique name>
#   CODEX=<dir holding the `codex` binary>   GROKBIN=<dir holding the `grok` binary>
#   usage: r90fh-codex-grok-smoke.sh codex|codex-native|grok
#
# Each run holds the harness's stdin (or a delay) so the router is up and its port can be read
# from `ss`; it then talks to the router as a local program would, with no authenticator and
# with a wrong one, before the harness is let go. Prints the router's answers, what the fake
# gateway recorded (credential masked) and what the native upstream recorded.
set -u
: "${P:?}" "${REPO:?}" "${FAKEGW:?}"
MODE=${1:?codex|codex-native|grok}
export TMPDIR=${TMPDIR:-$P/tmp}
SPY=$REPO/docs/smoke/spy
source $REPO/docs/smoke/env.sh >/dev/null
GWPID=$(pgrep -x "$(basename $FAKEGW)" | tail -1)
PIDS=($GWPID)
cleanup() { for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done; }
trap cleanup EXIT

# The native upstream: records every request's path and headers, answers 500.
python3 $SPY/r90fh-capture.py --port 0 --log $T/native.jsonl > $T/native.out 2>&1 &
PIDS+=($!)
for i in $(seq 1 100); do grep -q listening $T/native.out && break; sleep 0.1; done
NPORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/native.out)

router_port() { # pid of the kenari process
  for i in $(seq 1 150); do
    p=$(ss -ltnHp 2>/dev/null | grep "pid=$1," | sed -n 's/.*127.0.0.1:\([0-9]*\) .*/\1/p' | head -1)
    [ -n "$p" ] && { echo $p; return; }
    sleep 0.1
  done
}
probe() { # port, extra curl args...   -> "status body"
  local port=$1; shift
  rm -f $T/probe.body
  curl -s -o $T/probe.body -w '%{http_code}' -m 10 -X POST "$@" -H 'content-type: application/json' \
    -d '{"model":"kenari/glm-5-2","messages":[{"role":"user","content":"hi"}],"input":"hi"}' \
    http://127.0.0.1:$port$PROBE_PATH; echo " $(head -c 160 $T/probe.body 2>/dev/null)"
}
records() {
  python3 - "$T/rec.jsonl" "$T/native.jsonl" <<'PY'
import json, sys
def rows(path):
    try: return [json.loads(l) for l in open(path).read().splitlines()]
    except FileNotFoundError: return []
print("== fake gateway (Kenari side), masked")
for r in rows(sys.argv[1]):
    hs = r.get("headers") or []
    cred = [(k, v) for k, v in hs if k in ("authorization", "x-api-key")]
    cap = [v for k, v in hs if k == "x-kenari-capability"]
    print(f'  {r.get("method","?"):5} {r.get("path","?"):24} status={r.get("status")} credential={cred} capability-forwarded={bool(cap)}')
print("== native upstream")
for r in rows(sys.argv[2]):
    h = r["headers"]
    cred = h.get("authorization", "")
    print(f'  {r["method"]:5} {r["path"]:24} authorization={cred[:14]}... capability-header={"x-kenari-capability" in h}')
PY
}

echo "# kenari $($K --version)"
case $MODE in
codex|codex-native)
  export PATH=$CODEX:$PATH
  export CODEX_HOME=$HOME/.codex
  mkdir -p $CODEX_HOME
  printf 'sk-native-openai-0123\n' | codex login --with-api-key >/dev/null 2>&1
  export KENARI_CODEX_NATIVE_BASE_URL=http://127.0.0.1:$NPORT
  $K configure codex --main kenari/glm-5-2 --review inherit --subagents inherit --yes >/dev/null
  mkfifo $T/stdin
  if [ $MODE = codex ]; then ARGS=(exec --skip-git-repo-check -); else ARGS=(exec --skip-git-repo-check -m gpt-5 -); fi
  $K codex "${ARGS[@]}" < $T/stdin > $T/out.txt 2>&1 &
  KP=$!; PIDS+=($KP)
  exec 3> $T/stdin
  PORT=$(router_port $KP)
  echo "router on 127.0.0.1:$PORT"
  PROBE_PATH=/responses
  echo "-- no authenticator:      $(probe $PORT)"
  echo "-- wrong capability:      $(probe $PORT -H 'x-kenari-capability: nope')"
  echo "-- the harness's token, read from /proc/<codex>/environ, is a same-user residual (not shown)"
  echo "say hi" >&3; exec 3>&-
  wait $KP; echo "kenari exit=$?"
  tail -c 400 $T/out.txt | tr '\n' ' '; echo
  ;;
grok)
  # Every slot on Kenari: XAI_API_KEY holds the stand-in. (A native slot needs a grok.com
  # session to send a Kenari request through the router; there is none to use here.)
  export PATH=$GROKBIN:$PATH GROK_AUTO_UPDATE=0
  $K configure grok --main kenari/glm-5-2 --yes >/dev/null
  $K grok -p "say hi" < /dev/null > $T/out.txt 2>&1 &
  KP=$!; PIDS+=($KP)
  # Poller: keep the last copy of the environment of grok (a child of kenari) while it runs.
  ( while kill -0 $KP 2>/dev/null; do
      for c in $(pgrep -P $KP 2>/dev/null); do cp /proc/$c/environ $T/grok.environ 2>/dev/null; done
      sleep 0.05
    done ) &
  PIDS+=($!)
  PORT=$(router_port $KP)
  echo "router on 127.0.0.1:$PORT"
  PROBE_PATH=/v1/chat/completions
  echo "-- no authenticator:      $(probe $PORT)"
  echo "-- wrong stand-in:        $(probe $PORT -H 'authorization: Bearer kenari-router-wrong')"
  wait $KP; echo "kenari exit=$?"
  tail -c 300 $T/out.txt | tr '\n' ' '; echo
  printf '%s\n' "$KEY" > $T/keyfile
  echo "== the child's environment while it ran"
  [ -e $T/grok.environ ] && python3 -I $REPO/docs/smoke/r90-environ.py $T/keyfile $T/grok.environ || echo "  (not captured)"
  ;;
esac
echo "== gateway and native records"
records
