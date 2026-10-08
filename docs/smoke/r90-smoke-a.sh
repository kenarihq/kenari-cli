#!/bin/bash
# R90 real-binary smoke: one harness, one prompt, through `kenari run` against kenari-fakegw.
# Shows the request reached the gateway with the real key (masked) and the attribution header,
# and that the harness process never held the key (read from /proc while it runs) nor any file
# of the run directory / the harness's home.
#
#   P=<scratch prefix on disk>       tools installed under $P/inst/<name>/node_modules/.bin (npm) or $P/uv-bin (vibe)
#   REPO=<checkout built with: cargo build -p kenari -p kenari-fakegw>
#   FAKEGW=<copy of target/debug/kenari-fakegw under a unique name>
#   AMBIENT=1 also exports KENARI_API_KEY=<the key> in kenari's own environment (the child must still not get it)
#   usage: r90-smoke-a.sh opencode|kilo|crush|pi|kimi|vibe [model]
set -u
: "${P:?}" "${REPO:?}" "${FAKEGW:?}"
H=$1; MODEL=${2:-glm-5-2}
export TMPDIR=${TMPDIR:-$P/tmp}
source "$REPO/docs/smoke/env.sh" >/dev/null
[ "${AMBIENT:-}" = 1 ] && export KENARI_API_KEY=$KEY   # AMBIENT=1: the key is also exported in the shell that runs kenari
export XDG_DATA_HOME=$T/data XDG_CACHE_HOME=$T/cache XDG_STATE_HOME=$T/state XDG_CONFIG_HOME=$T/home/.config
case $H in
  opencode) export PATH=$P/inst/opencode/node_modules/.bin:$PATH OPENCODE_DISABLE_MODELS_FETCH=1 OPENCODE_DISABLE_AUTOUPDATE=1; ARGS=(run "say hi");;
  kilo)     export PATH=$P/inst/kilo/node_modules/.bin:$PATH KILO_DISABLE_MODELS_FETCH=1 OPENCODE_DISABLE_MODELS_FETCH=1; ARGS=(run "say hi");;
  crush)    export PATH=$P/inst/crush/node_modules/.bin:$PATH CRUSH_DISABLE_PROVIDER_AUTO_UPDATE=1 CRUSH_DISABLE_METRICS=1; ARGS=(run "say hi");;
  pi)       export PATH=$P/inst/pi/node_modules/.bin:$PATH PI_OFFLINE=1 PI_SKIP_VERSION_CHECK=1 PI_TELEMETRY=0; ARGS=(-p ping --no-session);;
  kimi)     export PATH=$P/inst/kimi/node_modules/.bin:$PATH KIMI_DISABLE_TELEMETRY=1; ARGS=(-p ping);;
  vibe)     export PATH=$P/uv-bin:$PATH; ARGS=(-p ping --trust);;
  *) echo "unknown harness $H"; exit 2;;
esac
BIN=$(command -v $( [ $H = kilo ] && echo kilo || echo $H ))
VER=$($BIN --version 2>&1 | tail -1)
CMD="kenari run $H --model $MODEL -- ${ARGS[*]}"
echo "### $H  version: $VER"
echo "### command: $CMD   (KENARI_BASE_URL=http://127.0.0.1:$PORT = the fake gateway, KENARI_HOME=$KENARI_HOME)"
cd $T/work
nice -n 19 ionice -c3 timeout -k 5 150 $K run $H --model $MODEL -- "${ARGS[@]}" < /dev/null > $T/out.txt 2>&1 &
KP=$!
R90_KEY=$KEY python3 $REPO/docs/smoke/spy/r90-watch.py $KP $KENARI_HOME/run $T/watch.json &
WP=$!
wait $KP; echo "### kenari exit: $?"; wait $WP
echo "### harness output (first 6 lines):"; head -c 1500 $T/out.txt | head -6
python3 - $T/rec.jsonl $T/watch.json <<'PY'
import json, sys
print("### gateway record (credentials masked by kenari-fakegw; the stand-in is not kn- shaped, so kn-**** can only be the real key):")
for l in open(sys.argv[1]):
    r = json.loads(l)
    if r["method"] != "POST": continue
    h = {k: v for k, v in r["headers"]}
    b = r["body_json"] if isinstance(r["body_json"], dict) else {}
    cred = {k: h[k] for k in ("authorization", "x-api-key") if k in h}
    print(f'  {r["method"]} {r["path"]} status={r.get("status")} model={b.get("model")} {cred} x-kenari-client={h.get("x-kenari-client")!r}')
w = json.load(open(sys.argv[2]))
print("### harness process tree read from /proc/<pid>/environ and cmdline while it ran:")
for p in w["processes"]:
    print(f'  pid {p["pid"]:>7} ppid {p["ppid"]:>7} {p["comm"]:<14} argv={" ".join(p["argv"])[:70]!r} env_vars={p["env_vars"]:<3} reads={p["environ_reads"]:<4} '
          f'key_in_env={p["key_in_vars"] or "none"} key_hex_in_env={p["tail_in_vars"] or "none"} key_in_argv={p["key_in_argv"] or p["tail_in_argv"]} '
          f'KENARI_API_KEY_set={p["has_KENARI_API_KEY"]}')
    print(f'      KENARI* variables (name: value length): {p["kenari_vars"] or "none"}   stand-in-shaped values in: {p["stand_in_vars"] or "none"}')
fs = w["run_dir_files"]
print(f'### run directory files seen while it ran: {len(fs)}; containing the key: {[f for f,v in fs.items() if v["key"] or v["tail"]] or "none"}')
items = sorted(fs.items())
for f, v in items[:10]:
    print(f'  {v["mode"]} {v["size"]:>7}B {f}' + ("   [stand-in]" if v["stand_in"] else ""))
if len(items) > 10: print(f"  ... {len(items) - 10} more files (none holds the key; {sum(1 for _, v in items if v['stand_in'])} hold the stand-in)")
bad = []
posts = [json.loads(l) for l in open(sys.argv[1])]
posts = [r for r in posts if r["method"] == "POST"]
if not posts or not all(r.get("status") == 200 and "kn-****" in json.dumps(r["headers"]) and dict(r["headers"]).get("x-kenari-client") for r in posts): bad.append("gateway did not see 200 + kn-**** + attribution on every POST")
kids = [p for p in w["processes"] if p["comm"] != "kenari"]
if not any(p["stand_in_vars"] for p in kids): bad.append("no harness process held a stand-in")
for p in kids:
    if p["key_in_vars"] or p["tail_in_vars"] or p["key_in_argv"] or p["tail_in_argv"] or p["has_KENARI_API_KEY"]: bad.append(f'process {p["pid"]} holds the key')
if any(v["key"] or v["tail"] for v in fs.values()): bad.append("a run dir file holds the key")
print("### VERDICT (gateway ok, a child held the stand-in, no child env/argv/run-dir file held the key): " + ("PASS" if not bad else "FAIL " + "; ".join(bad)))
PY
echo "### grep of the whole scratch world for the key value (-r, binary too), excluding kenari's own credential store and the gateway record:"
grep -rlaF -e "$KEY" $T --exclude-dir=kenari 2>/dev/null | sed "s|$T/||" | sed 's/^/  KEY FOUND IN /' ; echo "  (end of list; nothing above = none)"
echo "### hex part of the key:"; grep -rlaF -e "${KEY#kn-}" $T --exclude-dir=kenari 2>/dev/null | sed "s|$T/||" | sed 's/^/  HEX FOUND IN /'; echo "  (end of list)"
echo "### the key in kenari's own store (expected, it is the login): $(grep -rlaF -e "$KEY" $T/kenari 2>/dev/null | sed "s|$T/||" | tr '\n' ' ')"
echo "### run dir after exit: $(ls -A $KENARI_HOME/run 2>/dev/null | wc -l) entries"
kill $(pgrep -x "$(basename $FAKEGW)") 2>/dev/null
echo "T=$T"
