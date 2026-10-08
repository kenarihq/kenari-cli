#!/bin/bash
# R91 with the real Goose: the normal Linux layout (no KENARI_HOME), kenari's config at
# ~/.config/kenari beside Goose's. While Goose runs, list the mirror kenari made.
#
#   P=<scratch prefix on disk>    goose installed as $P/inst/goose/bin/goose (the release tarball)
#   REPO=<checkout built with cargo build -p kenari -p kenari-fakegw>
#   FAKEGW=<copy of target/debug/kenari-fakegw under a unique name>
set -u
: "${P:?}" "${REPO:?}" "${FAKEGW:?}"
export TMPDIR=${TMPDIR:-$P/tmp}
mkdir -p $P/smoke
T=$(mktemp -d $P/smoke/run.XXXXXX); mkdir -p $T/home/.config/goose $T/home/.config/other
echo "x: 1" > $T/home/.config/other/a
KEY=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
setsid $FAKEGW --fixture $REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
  --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
GW=$!
trap 'kill $GW 2>/dev/null' EXIT
for i in $(seq 1 100); do grep -q listening $T/gw.out && break; sleep 0.1; done
PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
E=(env -i PATH="$P/inst/goose/bin:/usr/bin:/bin" HOME=$T/home KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file)
printf '%s\n' "$KEY" | "${E[@]}" $REPO/target/debug/kenari login --api-key >/dev/null
echo "kenari's own directory: $(ls -d $T/home/.config/kenari) holds: $(ls $T/home/.config/kenari)"
( "${E[@]}" timeout -k 5 90 $REPO/target/debug/kenari run goose --model glm-5-2 -- run -t "say hi" --no-session --no-profile > $T/goose.out 2>&1 ) &
RUNNER=$!
# wait for the shadow home, then list it while Goose runs
for i in $(seq 1 200); do
  S=$(ls -d $T/home/.local/state/kenari/run/*/shadow-home 2>/dev/null | head -1)
  [ -n "$S" ] && [ -d "$S/goose" ] && break
  sleep 0.05
done
echo "== the mirror of ~/.config that Goose got (XDG_CONFIG_HOME), while it runs"
ls -lA "$S" | sed "s#$T#<scratch>#g"
echo "== any link in it that leads into kenari's directory?"
find "$S" -type l | while read -r l; do t=$(readlink -f "$l"); case $t in $T/home/.config/kenari*) echo "LEAK: $l -> $t";; esac; done
echo "(none above means none)"
wait $RUNNER
echo "== goose said: $(tail -c 200 $T/goose.out | tr '\n' ' ')"
echo "== fake gateway record"
python3 $REPO/docs/smoke/r90-record.py $T/rec.jsonl 2>/dev/null | head -5
echo "== kenari's credentials still there and unchanged: $(grep -c "$KEY" $T/home/.config/kenari/credentials) line holds the key"
echo "(scratch: $T)"
