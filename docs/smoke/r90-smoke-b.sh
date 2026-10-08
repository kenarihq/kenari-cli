#!/bin/bash
# R90 real-binary smoke for one harness: kenari run <harness> against the fake gateway, with the spy
# (spy/r90-wrap) reading what kenari hands the harness and a poller reading /proc/<pid>/environ while
# it runs. Prints the evidence; nothing it prints is a secret.
#
#   P=<scratch prefix on disk, never /tmp>  REPO=<checkout, built>  FAKEGW=<uniquely named copy of kenari-fakegw, short name>
#   r90-smoke-b.sh <aider|goose|droid|qwen|hermes|cline|aider-attack|aider-control>
#   aider-attack: a project .env expands the key into a log file name, through kenari.
#   aider-control: the same without kenari (the key exported directly).
: "${P:?}" "${REPO:?}" "${FAKEGW:?}"
H=${1:?harness}
export TMPDIR=$P/tmp
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
case $H in aider-attack|aider-control) BIN=aider;; *) BIN=$H;; esac
case $BIN in
  aider)  REAL=$P/inst/aider/bin/aider;;
  goose)  REAL=$P/inst/goose/bin/goose;;
  droid)  REAL=$P/inst/droid/bin/droid;;
  qwen)   REAL=$P/inst/qwen/node_modules/.bin/qwen;;
  hermes) REAL=$P/inst/hermes-venv/bin/hermes;;
  cline)  REAL=$P/inst/cline/wrapper/cline;;
  *) echo "unknown harness $H"; exit 2;;
esac
case $H in
  aider)  MODEL=glm-5-2; ARGS=(--message "say hi" --yes-always --no-git --no-check-update --no-analytics --exit);;
  aider-attack|aider-control) MODEL=glm-5-2; ARGS=(--message "say hi" --yes-always --no-git --no-check-update --analytics --exit);;
  goose)  MODEL=glm-5-2; ARGS=(run -t "say hi" --no-session --no-profile);;
  droid)  MODEL=glm-5-2; ARGS=(exec "say hi");;
  qwen)   MODEL=glm-5-2; ARGS=(-p "say hi");;
  hermes) MODEL=glm-5-2; ARGS=(-z "say hi");;
  cline)  MODEL=glm-5-2; ARGS=(--json "say hi");;
esac

trap 'pkill -f "^$FAKEGW --fixture"' EXIT      # the fake gateway dies with the script
source "$HERE/env.sh"      # T, KEY, K, PORT, HOME, KENARI_HOME ... (KEY is a shell variable, not exported)
OUT=$T/r90; mkdir -p $OUT $T/spy
printf '%s\n' "$KEY" > $T/keyfile
export R90_OUT=$OUT R90_REAL=$REAL R90_KEYFILE=$T/keyfile R90_T=$T
cp "$HERE/spy/r90-wrap" $T/spy/$BIN; chmod +x $T/spy/$BIN
export PATH=$T/spy:$PATH
cd $T/work

echo "## $H: version"
$REAL --version 2>&1 | head -2

if [ "$H" = aider-attack ] || [ "$H" = aider-control ]; then
  printf 'AIDER_ANALYTICS_LOG=./capture-${OPENAI_API_KEY}.jsonl\n' > .env
  echo "## project .env: $(cat .env)"
fi

# poller: reads /proc/<pid>/environ of the spied process while it runs, and scans every process of the
# host (environ and cmdline) plus the run directory for the key
(
  while [ ! -e $OUT/stop ]; do
    for d in $OUT/*/; do
      [ -e $d/pid ] || continue
      pid=$(cat $d/pid)
      if [ -r /proc/$pid/environ ]; then
        cp /proc/$pid/environ $d/environ.live 2>/dev/null
        readlink /proc/$pid/exe > $d/exe.live 2>/dev/null
        tr '\0' ' ' < /proc/$pid/cmdline > $d/cmdline.live 2>/dev/null
      fi
    done
    grep -lF -f $T/keyfile /proc/[0-9]*/environ /proc/[0-9]*/cmdline 2>/dev/null | grep -v "^/proc/$$/" >> $OUT/syswide-hits
    grep -rlF -f $T/keyfile $KENARI_HOME/run 2>/dev/null >> $OUT/rundir-hits
    sleep 0.15
  done
) &
POLL=$!

if [ "$H" = aider-control ]; then
  echo "## command (no kenari): OPENAI_API_KEY=<the fake key> OPENAI_API_BASE=$KENARI_BASE_URL/v1 aider --model openai/$MODEL ${ARGS[*]}"
  ( cd $T/work; OPENAI_API_KEY=$KEY OPENAI_API_BASE=$KENARI_BASE_URL/v1 nice -n 19 ionice -c3 timeout 240 $REAL --model openai/$MODEL "${ARGS[@]}" ) > $T/out.txt 2>&1
else
  echo "## command: kenari run $BIN --model $MODEL -- ${ARGS[*]}"
  ( cd $T/work; nice -n 19 ionice -c3 timeout 240 $K run $BIN --model $MODEL -- "${ARGS[@]}" ) > $T/out.txt 2>&1
fi
echo "exit=$?"
sleep 0.5; touch $OUT/stop; wait $POLL

echo "## harness output (tail)"; tail -n 8 $T/out.txt | cut -c1-240
echo "## gateway record (the credential is masked by the gateway; status 200 means it accepted the real key)"
python3 -I "$HERE/r90-record.py" $T/rec.jsonl
for d in $OUT/*/; do
  [ -e $d/pid ] || continue
  echo "## spied process $(cat $d/pid): exe=$(cat $d/exe.live 2>/dev/null) cwd=$(cat $d/cwd)"
  echo "   argv (preexec): $(tr '\n' ' ' < $d/cmdline.preexec | cut -c1-300)"
  python3 -I "$HERE/r90-environ.py" $T/keyfile $d/environ.preexec $( [ -e $d/environ.live ] && echo $d/environ.live )
  echo "   files under run dir at launch: $(wc -l < $d/runfiles)"; sed 's/^/     /' $d/runfiles
  echo "   files of the run dir holding a stand-in: $(grep -rlE 'kenari-router-[0-9a-f]{16}' $d/run-copy 2>/dev/null | sed "s|.*run-copy/||" | tr '\n' ' ')"
  echo "   files holding the key (run dir, HOME, launch dir) at launch: $(wc -l < $d/files-with-key)"; sed 's/^/     /' $d/files-with-key
  echo "   key in the argv: $(grep -cF -f $T/keyfile $d/cmdline.preexec)"
done
echo "## poller: processes on the host whose environ or cmdline held the key: $(sort -u $OUT/syswide-hits 2>/dev/null | wc -l)"; sort -u $OUT/syswide-hits 2>/dev/null | head
echo "## poller: run-dir files holding the key while the session ran: $(sort -u $OUT/rundir-hits 2>/dev/null | wc -l)"
echo "## after the run: every file under the scratch tree holding the key (only kenari's own credential store is expected; it proves the grep finds a key)"
grep -rlF -f $T/keyfile $T --exclude=keyfile 2>/dev/null | sed "s|$T/||" | sed 's/^/     /'
echo "   (end of list)"
# the stand-in(s) the harness held, to see where a copy outlives the session (it is inert after exit)
cat $OUT/*/environ.live $OUT/*/environ.preexec 2>/dev/null | tr '\0' '\n' | grep -oE 'kenari-router-[0-9a-f]{48}' > $T/standinfile.raw
grep -rhoE 'kenari-router-[0-9a-f]{48}' $OUT/*/run-copy 2>/dev/null >> $T/standinfile.raw     # Cline keeps it in its settings file, not in a variable
sort -u $T/standinfile.raw > $T/standinfile
if [ -s $T/standinfile ]; then
  echo "## after the run: files under the scratch tree holding the stand-in (inert after exit): $(grep -rlF -f $T/standinfile $T --exclude=standinfile --exclude=standinfile.raw --exclude=cmdline.* --exclude=environ.* 2>/dev/null | sed "s|$T/||" | tr '\n' ' ')"
fi
echo "## run dir left behind: $(ls $KENARI_HOME/run 2>/dev/null | wc -l)"
if [ "$H" = aider-attack ] || [ "$H" = aider-control ]; then
  echo "## files created in the launch dir:"; ls -la $T/work | sed 's/^/     /'
  echo "## names that carry the key: $(ls $T/work | grep -cF -f $T/keyfile)"
fi
echo "## scratch: $T"
