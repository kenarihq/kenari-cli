# Shared by qwen-trust-smoke and oc-variants-smoke: source it with P (the throwaway prefix),
# REPO (a kenari checkout built with cargo build -p kenari -p kenari-fakegw) and FAKEGW (a copy
# of target/debug/kenari-fakegw under another name) set.
#   setup [fixture]  starts a fake gateway: T (run dir), KEY (fake key), PORT, GW1 (its pid)
#   gw2              a second one (the "project's own provider"): PORT2, GW2
#   login BIN        logs BIN in with the fake key;  envrun BIN args...  runs it in the fake world
#   posts REC        prints the POSTs a gateway recorded;  done_  stops both gateways
FIXD=$REPO/crates/kenari-core/fixtures/catalog
setup() {
  FIX=${1:-$FIXD/live-2026-10-07.json}
  mkdir -p $P/smoke; T=$(mktemp -d $P/smoke/run.XXXXXX); mkdir -p $T/home $T/kenari $T/work
  KEY=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
  setsid $FAKEGW --fixture $FIX --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
  GW1=$!
  for i in $(seq 1 100); do grep -q listening $T/gw.out && break; sleep 0.1; done
  PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
}
gw2() {
  setsid $FAKEGW --fixture ${FIX} --port 0 --record $T/rec2.jsonl --script text:pong2 > $T/gw2.out 2>&1 &
  GW2=$!
  for i in $(seq 1 100); do grep -q listening $T/gw2.out && break; sleep 0.1; done
  PORT2=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw2.out)
}
# runs kenari ($1 binary) in the fake world
envrun() {
  K=$1; shift
  env -i PATH="$SPYDIR:/usr/local/bin:/usr/bin:/bin" HOME=$T/home KENARI_HOME=$T/kenari \
    KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file "${EXTRA_ENV[@]}" timeout -k 5 ${RUN_TIMEOUT:-100} "$K" "$@"
}
login() { printf '%s\n' "$KEY" | envrun $1 login --api-key >/dev/null 2>&1; }
done_() { kill $GW1 $GW2 2>/dev/null; }
posts() { python3 $REPO/docs/smoke/showbody.py $1 2>/dev/null; }
