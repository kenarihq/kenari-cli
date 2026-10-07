# The common preamble of the smokes (README.md). `source` it with P (the throwaway prefix)
# set; it starts a fake gateway, logs kenari in with a fake key and exports the variables.
# FIXTURE (optional) is the /v1/models body the fake gateway serves. FAKEGW (optional) is a
# copy of kenari-fakegw under another name, for a host where something else kills processes
# of that name.
P=${P:-/tmp/m3d}
REPO=${REPO:-$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)}
mkdir -p $P/smoke
T=$(mktemp -d $P/smoke/run.XXXXXX)
mkdir -p $T/home $T/kenari $T/work
KEY=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
setsid ${FAKEGW:-$REPO/target/debug/kenari-fakegw} \
  --fixture ${FIXTURE:-$REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json} \
  --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
until grep -q listening $T/gw.out; do sleep 0.1; done
PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
export HOME=$T/home KENARI_HOME=$T/kenari KENARI_BASE_URL=http://127.0.0.1:$PORT \
  KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file
unset KENARI_API_KEY OPENAI_API_KEY OPENAI_API_BASE
K=$REPO/target/debug/kenari
printf '%s\n' "$KEY" | $K login --api-key
