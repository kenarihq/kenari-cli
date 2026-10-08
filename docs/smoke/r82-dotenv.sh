#!/bin/bash
# R82 smoke: the real kenari binary and real files, with stub vibe and hermes programs (only the
# plan and its refusal are exercised, hence --dry-run). Shows what the 1 MiB read limit, a
# non-regular file, a NUL byte and .op.env do to a launch.
#
#   P=<scratch prefix on disk>  REPO=<this checkout, built>  FAKEGW=<a uniquely named copy of kenari-fakegw>
: "${P:?}" "${REPO:?}" "${FAKEGW:?}"
source "$REPO/docs/smoke/env.sh"
mkdir -p $P/stubs
printf '#!/bin/sh\ncase "$1" in --version) echo "vibe 2.26.0";; *) echo STARTED;; esac\n' > $P/stubs/vibe
printf '#!/bin/sh\ncase "$1" in --version) echo "Hermes Agent v2026.9.24";; *) echo STARTED;; esac\n' > $P/stubs/hermes
chmod +x $P/stubs/*
export PATH=$P/stubs:$PATH
run() { echo "\$ kenari run $1 --model glm-5-2 --dry-run  ($2)"; nice -n 19 ionice -c3 $K run $1 --model glm-5-2 --dry-run 2>&1 | head -6 | cut -c1-330; echo "exit=${PIPESTATUS[0]}"; echo; }
echo "### Vibe, a 1.5 MiB .env with the N2 pattern past the 1 MiB read limit"
mkdir -p $HOME/.vibe
{ python3 -c "print('# pad\n' * 200000, end='')"; printf 'KENARI_API_KEY=old-value\nMISTRAL_API_KEY="${KENARI_API_KEY}"\n'; } > $HOME/.vibe/.env
ls -l $HOME/.vibe/.env | awk '{print "  .env is", $5, "bytes"}'
run vibe "oversized .env"
rm $HOME/.vibe/.env
echo "### Vibe, no .env at all"; run vibe "absent .env"
echo "### Vibe, an unreadable .env (a directory in its place)"
mkdir $HOME/.vibe/.env; run vibe ".env is a directory"; rmdir $HOME/.vibe/.env
echo "### Hermes, a NUL inside the reference"
mkdir -p $HOME/.hermes
python3 -c "import sys; sys.stdout.buffer.write(b'CARRIER_KEY=\${KENARI_API_\x00KEY}\n')" > $HOME/.hermes/.env
run hermes "NUL-split reference in .env"
echo "### Hermes, a reference in .op.env"
printf 'OTHER=1\n' > $HOME/.hermes/.env
printf 'CARRIER_KEY=${KENARI_API_KEY}\n' > $HOME/.hermes/.op.env
run hermes "reference in .op.env"
echo "### Hermes, nothing to find"
rm $HOME/.hermes/.op.env; run hermes "clean"
kill $(pgrep -x "$(basename $FAKEGW)") 2>/dev/null
