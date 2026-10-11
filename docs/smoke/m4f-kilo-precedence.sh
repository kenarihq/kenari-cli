#!/usr/bin/env bash
# M4-15: which key does the real Kilo send when the key can come from several places?
# usage: m4f-kilo-precedence.sh <case>   (cases below; the name lists what is present)
#   auth = auth.json entry AUTHKEY, opt = provider.kenari.options.apiKey OPTKEY, env = KENARI_API_KEY=ENVKEY
#   in the shell, envempty = provider.kenari.env set to [], optempty/optnull = options.apiKey "" / null,
#   envref = options.apiKey is "{env:KENARI_API_KEY}".
# A capture spy stands in for the gateway (no gateway of Kenari is called); prints the Authorization seen.
# S is the scratch prefix on disk (npm install --prefix $S/prefix-kilo @kilocode/cli@7.8.8).
set -u
S=${S:?set S to a scratch directory on disk}
export TMPDIR=$S/tmp
KILO=$S/prefix-kilo/node_modules/.bin
CASE=$1
T=$(mktemp -d $S/tmp/prec.XXXXXX)
python3 -I $(dirname "${BASH_SOURCE[0]}")/spy/r90fh-capture.py --port 0 --log $T/rec.jsonl > $T/spy.out 2>&1 &
SPY=$!
trap 'kill $SPY 2>/dev/null; rm -rf $T' EXIT
until grep -q listening $T/spy.out; do sleep 0.1; done
PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/spy.out)
mkdir -p $T/home/.config/kilo $T/home/.local/share/kilo $T/work
BASE=http://127.0.0.1:$PORT/v1
ENVLINE=""; OPT=""; AUTH=0; ENVEMPTY=0
case $CASE in
 auth+env) AUTH=1; ENVLINE=ENVKEY;;
 auth+opt) AUTH=1; OPT='"apiKey":"OPTKEY",';;
 opt+env) OPT='"apiKey":"OPTKEY",'; ENVLINE=ENVKEY;;
 auth+opt+env) AUTH=1; OPT='"apiKey":"OPTKEY",'; ENVLINE=ENVKEY;;
 env) ENVLINE=ENVKEY;;
 auth) AUTH=1;;
 auth+env+envempty) AUTH=1; ENVLINE=ENVKEY; ENVEMPTY=1;;
 env+envempty) ENVLINE=ENVKEY; ENVEMPTY=1;;
 opt+env+envempty) OPT='"apiKey":"OPTKEY",'; ENVLINE=ENVKEY; ENVEMPTY=1;;
 auth+opt+envref) AUTH=1; OPT='"apiKey":"{env:KENARI_API_KEY}",'; ENVLINE=ENVKEY;;
 auth+optempty) AUTH=1; OPT='"apiKey":"",';;
 auth+optnull) AUTH=1; OPT='"apiKey":null,';;
 auth+optempty+env) AUTH=1; OPT='"apiKey":"",'; ENVLINE=ENVKEY;;
 auth+opt+envref+envempty) AUTH=1; OPT='"apiKey":"{env:KENARI_API_KEY}",'; ENVLINE=ENVKEY; ENVEMPTY=1;;
esac
EXTRA=""; [ $ENVEMPTY = 1 ] && EXTRA='"env": [],'
cat > $T/home/.config/kilo/kilo.jsonc <<J
{ "provider": { "kenari": { $EXTRA "name":"Kenari","npm":"@ai-sdk/openai-compatible","api":"$BASE",
  "options": { $OPT "baseURL":"$BASE" }, "whitelist":["m1"],
  "models": {"m1": {"name":"m1","tool_call":true,"limit":{"context":1000,"output":100}}} } } }
J
[ $AUTH = 1 ] && printf '{"kenari":{"type":"api","key":"AUTHKEY"}}' > $T/home/.local/share/kilo/auth.json
ENVARGS=(); [ -n "$ENVLINE" ] && ENVARGS=(KENARI_API_KEY=$ENVLINE)
(cd $T/work && env -i PATH=$KILO:/usr/local/bin:/usr/bin:/bin HOME=$T/home "${ENVARGS[@]}" timeout 25 kilo run -m kenari/m1 "hi" >/dev/null 2>&1)
printf '%-28s ' "$CASE"
python3 -I - $T/rec.jsonl <<'PY'
import json,sys,os
seen=set()
try:
    for l in open(sys.argv[1]):
        r=json.loads(l); h=r["headers"]
        seen.add((r["path"], h.get("authorization") or h.get("x-api-key") or "NONE"))
except FileNotFoundError: pass
print(sorted(seen) if seen else "no request")
PY
