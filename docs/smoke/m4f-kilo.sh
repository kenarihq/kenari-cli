#!/usr/bin/env bash
# M4-15 (branch m4/fix-targ): after `kenari setup --persist kilo`, Kilo uses the child key and
# nothing else, on the real CLI. The person's shell exports KENARI_API_KEY (kenari's login key) and
# their kilo.jsonc names it (`"apiKey": "{env:KENARI_API_KEY}"`, what the pre-M4 guide said to write).
#
#   P     the throwaway prefix on disk; KILO the real CLI's bin directory (npm install --prefix
#         $P/prefix-kilo @kilocode/cli@7.8.8)
#   REPO  checkout built with: cargo build -p kenari -p kenari-fakegw
#
# Steps: setup (Literal), plain kilo (child key),
# `kenari kilo` launch with the persistent files in place (the router has the key, Kilo a stand-in),
# remove (byte-identical). The gateway is a copy of kenari-fakegw under a unique name; everything is
# killed and deleted by the trap.
set -u
P=${P:?set P to a scratch directory on disk}
REPO=${REPO:-$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)}
KILO=${KILO:-$P/prefix-kilo/node_modules/.bin}
export TMPDIR=$P/tmp; mkdir -p $TMPDIR
T=$(mktemp -d $P/run-kilo-f.XXXXXX)
FAKEGW=$T/fakegw-m4f-kilo-$$
cp $REPO/target/debug/kenari-fakegw $FAKEGW
cleanup() { [ -n "${GWPID:-}" ] && kill $GWPID 2>/dev/null; rm -rf $T; }
trap cleanup EXIT
mkdir -p $T/home/.config/kilo $T/kenari $T/work
cat > $T/home/.config/kilo/kilo.jsonc <<'J'
{
  "$schema": "https://app.kilo.ai/config.json",
  "provider": {
    "kenari": {
      "options": {
        "apiKey": "{env:KENARI_API_KEY}", // the login key, from my shell
        "timeout": 600000
      }
    }
  }
}
J
cp -a $T/home $T/orig
setsid $FAKEGW --fixture $REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
  --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
GWPID=$!
until grep -q listening $T/gw.out; do sleep 0.1; done
PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
K=$REPO/target/debug/kenari
LOGIN=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
kenari() { timeout 120 env -i PATH=$KILO:/usr/local/bin:/usr/bin:/bin HOME=$T/home KENARI_HOME=$T/kenari \
  KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
  HOSTNAME=smokehost NO_COLOR=1 $K "$@"; }
# Kilo as the person starts it: their shell has the login key exported.
shellkilo() { (cd $T/work && env -i PATH=$KILO:/usr/local/bin:/usr/bin:/bin HOME=$T/home KENARI_API_KEY=$LOGIN \
  timeout 90 kilo "$@" 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | tail -3); }
last() { python3 -I - $T/rec.jsonl <<'PY'
import json, sys
rows = [json.loads(l) for l in open(sys.argv[1])]
rows = [r for r in rows if r["path"] == "/v1/chat/completions"]
r = rows[-1]; h = dict(r["headers"])
print("   gateway:", r["method"], r["path"], r["status"], "key_id=%s" % r.get("key_id"), "auth=%s" % h.get("authorization"))
PY
}
printf '%s\n' "$LOGIN" | kenari login --api-key
(cd $T/home && find . -type f -path './.config/*' | sort | xargs sha256sum) > $T/before.sums
echo "== setup --persist kilo --yes"
kenari setup --persist kilo --yes 2>&1 | grep -v '^ *[+-]'
echo "== kilo.jsonc provider.kenari after setup (the key is shown only as its shape)"
sed 's/kn-[0-9a-f]\{8\}[0-9a-f]*/kn-<child key>/' $T/home/.config/kilo/kilo.jsonc | sed -n '1,/"whitelist"/p' | grep -v '^$' | head -24
echo "== files that hold the child key: $(grep -rl 'kn-' $T/home --exclude-dir=.cache 2>/dev/null | sed "s|$T/||" | tr '\n' ' ')"
echo "== plain kilo, same shell (KENARI_API_KEY=login exported)"
shellkilo run -m kenari/glm-5-2 "say hi" | tail -1; last
echo "== kenari kilo launch with the persistent files in place (router holds the key; Kilo gets a stand-in)"
mkdir -p $T/home/.local/state   # Kilo resolves its state directory at start-up and fails if it is absent
(cd $T/work && kenari run kilo --model glm-5-2 -- run "say hi" < /dev/null 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | tail -2); last
echo "== children on the server"
curl -s -H "Authorization: Bearer $LOGIN" http://127.0.0.1:$PORT/v1/account/keys | python3 -I -c 'import json,sys; [print(" ", c["id"], c["label"]) for c in json.load(sys.stdin).get("data", [])]'
echo "== remove"
kenari remove kilo 2>&1 | grep -v '^ *[+-]'
(cd $T/home && awk '{print $2}' $T/before.sums | xargs sha256sum) > $T/after.sums
diff $T/before.sums $T/after.sums && echo "IDENTICAL: sha256 of each of the $(wc -l < $T/before.sums) files under .config"
# Kilo added permission.bash to kilo.jsonc itself when it ran (docs/smoke/kilo-persistent.md); that is
# Kilo's change, so the proof of kenari's round trip is a second cycle on what Kilo left.
diff $T/orig/.config/kilo/kilo.jsonc $T/home/.config/kilo/kilo.jsonc | grep -v '^[0-9,]*a' | grep -v '^> *[}"]' | head -3
cp $T/home/.config/kilo/kilo.jsonc $T/mid.jsonc
kenari setup --persist kilo --yes > /dev/null; kenari remove kilo > /dev/null
cmp $T/mid.jsonc $T/home/.config/kilo/kilo.jsonc && echo "IDENTICAL: setup then remove on what Kilo left restores kilo.jsonc byte for byte"
