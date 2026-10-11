#!/usr/bin/env bash
# M4 targets A, Zoo Code: Zoo Code is a VS Code extension and cannot run on this host, so the
# check is file-level: `kenari setup zoo-code` through the real binary against the fake gateway,
# then the import file it wrote is run through the extension's own zod schemas
# (docs/smoke/spy/zoo-import-check.cjs), then `remove` (docs/smoke/zoo-code.md).
#
# VALIDATE is a directory with `types.cjs` (Zoo's packages/types bundled with esbuild, recipe in the page).
set -u
P=${P:?set P to a scratch directory on disk}
REPO=${REPO:-$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)}
VALIDATE=${VALIDATE:-$P/zoo-validate}
SCENARIO=${SCENARIO:-existing}
export TMPDIR=$P/tmp; mkdir -p $TMPDIR
T=$(mktemp -d $P/run-zoo.XXXXXX)
FAKEGW=$T/fakegw-m4a-zoo-$$
cp $REPO/target/debug/kenari-fakegw $FAKEGW
cleanup() { [ -n "${GWPID:-}" ] && kill $GWPID 2>/dev/null; rm -rf $T; }
trap cleanup EXIT
mkdir -p $T/home $T/kenari $T/work
cp -a $REPO/crates/kenari-harnesses/fixtures/canary/zoo-code/$SCENARIO/home/. $T/home/
setsid $FAKEGW --fixture $REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
  --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
GWPID=$!
until grep -q listening $T/gw.out; do sleep 0.1; done
PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
K=$REPO/target/debug/kenari
kenari() { env -i PATH=/usr/local/bin:/usr/bin:/bin HOME=$T/home KENARI_HOME=$T/kenari \
  KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
  HOSTNAME=smokehost NO_COLOR=1 $K "$@"; }
LOGIN=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
printf '%s\n' "$LOGIN" | kenari login --api-key
(cd $T/home && find . -type f | sort | xargs sha256sum) > $T/before.sums
echo "== before"; cat $T/before.sums
kenari configure zoo-code --model glm-5-2
echo "== setup zoo-code --yes (the gateway is not the production one, so the openai-compatible profile)"
kenari setup zoo-code --yes 2>&1 | grep -v '^       [+-]' | grep -v '^     '
echo "== the import file (key masked) and the setting"
sed 's/kn-[0-9a-f]\{16,\}/kn-<child key>/' $T/home/.config/zoo-code/kenari-import.json
ls -l $T/home/.config/zoo-code/kenari-import.json
grep -n 'autoImportSettingsPath' $T/home/.config/Code/User/settings.json
echo "== Zoo Code's own schemas on the file"
node $REPO/docs/smoke/spy/zoo-import-check.cjs $VALIDATE/types.cjs $T/home/.config/zoo-code/kenari-import.json
echo "== children on the server"
curl -s -H "Authorization: Bearer $LOGIN" http://127.0.0.1:$PORT/v1/account/keys | python3 -I -c 'import json,sys; [print(c["id"], c["label"], c.get("active", c.get("revoked_at") is None)) for c in json.load(sys.stdin).get("data", [])]'
echo "== remove"
kenari remove zoo-code 2>&1 | grep -v '^       [+-]'
(cd $T/home && awk '{print $2}' $T/before.sums | xargs sha256sum) > $T/after.sums
diff $T/before.sums $T/after.sums && echo "IDENTICAL: sha256 of each of the $(wc -l < $T/before.sums) files that existed before"
test -e $T/home/.config/zoo-code/kenari-import.json && echo "IMPORT FILE LEFT" || echo "import file gone"
echo "== key-shaped strings left in HOME or kenari's directories (credentials aside)"
grep -rla 'kn-[0-9a-f]\{16,\}' $T/home $T/kenari --exclude=credentials 2>/dev/null || echo none   # -a: binary files (databases) too (M4-23)
