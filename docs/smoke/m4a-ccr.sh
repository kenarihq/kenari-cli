#!/usr/bin/env bash
# M4 targets A, Claude Code Router: the desktop app cannot run on this host, so the link the plan
# carries is run through the app's own code (docs/smoke/claude-code-router.md): its deep-link parser,
# then its manifest fetcher against the live https://kenari.id/.well-known/ccr-provider.json (one
# GET of a public document; the production gateway's API is not touched), and its refusal of local
# hosts. The link is the one the unit test pins (`insta` snapshot of the plan).
#
# VALIDATE has ccr-app.cjs: esbuild --bundle of packages/core/src/{contracts/deep-link,providers/manifest-service}
# with --alias:@ccr/core=<repo>/packages/core/src (recipe in the page).
set -u
P=${P:?set P to a scratch directory on disk}
REPO=${REPO:-$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)}
VALIDATE=${VALIDATE:-$P/zoo-validate}
SNAP=$REPO/crates/kenari-harnesses/src/claude_code_router/snapshots/kenari_harnesses__claude_code_router__tests__paste_rich.snap
LINK=$(python3 -I - "$SNAP" <<'PY'
import json, sys
body = open(sys.argv[1]).read().split("---\n", 2)[2]
plan = json.loads(body)
print(next(op["url"] for op in plan["ops"] if op["kind"] == "open-url"))
PY
)
echo "link in the plan: $LINK"
NODE_OPTIONS=--no-network-family-autoselection node $REPO/docs/smoke/spy/ccr-check.cjs $VALIDATE/ccr-app.cjs "$LINK"
