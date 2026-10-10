# Shared by the M4 targets-b smokes (docs/smoke/m4b-*.sh). Source it; do not run it.
#
# A smoke runs the real `kenari` binary in an isolated HOME against `kenari-fakegw`, with
# the real app (Junie, OpenClaw, Goose) installed in a throwaway prefix. Nothing global is
# touched and the production gateway is never called: every URL is 127.0.0.1.
#
# Required before sourcing:
#   SMOKE   a directory on disk (never /tmp: it is RAM-backed on the production host)
#   KBIN    a copy of target/debug/kenari          (cargo build -j 4 -p kenari)
#   GWBIN   a copy of target/debug/kenari-fakegw   under a UNIQUE file name
#   FIXTURE crates/kenari-core/fixtures/catalog/live-2026-10-07.json

: "${SMOKE:?}" "${KBIN:?}" "${GWBIN:?}" "${FIXTURE:?}"
mkdir -p "$SMOKE/run" "$SMOKE/tmp"

# gw_start NAME PORT [FIXTURE]: the fake gateway, recording every request to
# $SMOKE/run/NAME.jsonl (credentials masked; a child key's requests carry key_id).
gw_start() {
  local name=$1 port=$2 fixture=${3:-$FIXTURE}
  : >"$SMOKE/run/$name.jsonl"
  nice -n 19 "$GWBIN" --port "$port" --fixture "$fixture" --record "$SMOKE/run/$name.jsonl" \
    --script 'text:hello from fakegw' >"$SMOKE/run/$name.out" 2>&1 &
  echo $! >"$SMOKE/run/$name.pid"
  for _ in 1 2 3 4 5 6 7 8 9 10; do grep -q listening "$SMOKE/run/$name.out" && return 0; sleep 0.3; done
  echo "gateway $name did not start" >&2; return 1
}
gw_stop() { [ -f "$SMOKE/run/$1.pid" ] && kill "$(cat "$SMOKE/run/$1.pid")" 2>/dev/null; rm -f "$SMOKE/run/$1.pid"; }

# k ARGS...: kenari in HOME=$SM_HOME against the gateway on $SM_PORT. Extra variables for
# the app go in SM_ENV (space separated NAME=value). PATH is $SM_PATH.
k() {
  env -i PATH="${SM_PATH:-/usr/local/bin:/usr/bin:/bin}" HOME="$SM_HOME" TMPDIR="$SMOKE/tmp" \
    KENARI_HOME="$SM_HOME/.kenari-home" KENARI_CREDENTIAL_STORE=file KENARI_ALLOW_HTTP=1 \
    KENARI_BASE_URL="http://127.0.0.1:$SM_PORT" HOSTNAME=smokehost NO_COLOR=1 ${SM_ENV:-} \
    nice -n 19 "$KBIN" "$@"
}

# tree DIR: every file under DIR with mode and sha256, sorted, skipping what the app writes
# by itself (SM_SKIP is a grep -v pattern).
tree() {
  (cd "$1" && find . \( -type f -o -type l \) | grep -v -E "${SM_SKIP:-^$}" | LC_ALL=C sort |
    while read -r f; do printf '%s %s %s\n' "$(stat -c %a "$f")" "$(sha256sum <"$f" | cut -c1-16)" "$f"; done)
}

# last_requests NAME N: the last N recorded requests, one line each.
last_requests() {
  python3 -I - "$SMOKE/run/$1.jsonl" "$2" <<'PY'
import json, sys
lines = open(sys.argv[1]).read().splitlines()[-int(sys.argv[2]):]
for l in lines:
    r = json.loads(l)
    body = r.get("body_json")
    model = body.get("model") if isinstance(body, dict) else ""
    auth = [h[1] for h in r["headers"] if h[0] in ("authorization", "x-api-key")]
    print(r["method"], r["path"], r.get("status"), "key_id=" + str(r.get("key_id")), auth, model)
PY
}
