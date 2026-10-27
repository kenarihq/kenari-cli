#!/bin/sh
# The `canary-linux` and `canary-macos` nightly jobs (DESIGN.md §10, docs/m5-spec.md D5):
# `cargo xtask canary`, with the report printed into the job log and kept as artifacts
# (canary.json, canary.md). Arguments pass through: `sh ci/canary.sh --harness vibe,kilo`.
set -eu
. ci/common.sh
use_target_dir canary

status=0
cargo xtask canary "$@" --json canary.json --report canary.md || status=$?
if [ -f canary.md ]; then
    echo
    cat canary.md
fi
exit "$status"
